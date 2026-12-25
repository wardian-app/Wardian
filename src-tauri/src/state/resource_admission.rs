//! Host adapter for durable provider-start capacity. Callers own their
//! existing conversation, lifecycle, workspace and provider authority gates.

use super::AppState;
use once_cell::sync::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::{sync::OwnedMutexGuard, time::Instant};
use wardian_core::automation_execution_lock::{
    acquire_headless_execution_guard, HeadlessExecutionGuard,
};
use wardian_core::conversation_lease::{
    try_acquire_lease_for_admission, ConversationLease, ConversationLeaseAcquireOutcome,
    PersistedConversationLeaseGuard,
};
use wardian_core::resource_admission::{
    admission_db_path, AdmissionEntry, AdmissionError, AdmissionRequest, AdmissionState,
    AdmissionStore, CapacityClosure, CapacityReceipt, Enrollment, Measurements, Reservation,
    ResourcePolicy, Selection, Submission, WaitingReason, MEASUREMENT_FRESHNESS_MS,
};

mod identity;
pub(crate) use identity::{StartIdentity, WorkflowPhase};

const MEASUREMENT_VALIDITY: Duration = Duration::from_millis(MEASUREMENT_FRESHNESS_MS as u64);

/// Only the desktop may dispatch or recover starts. Its existing per-home
/// DesktopOwner guard excludes other app processes before this ledger opens.
pub(crate) struct ResourceAdmission(Mutex<AdmissionStore>);

impl ResourceAdmission {
    fn open(home: &Path) -> Result<Self, AdmissionError> {
        let mut store = AdmissionStore::open(&admission_db_path(home))?;
        store.recover(now_ms())?;
        Ok(Self(Mutex::new(store)))
    }

    fn with_store<T>(
        &self,
        operation: impl FnOnce(&mut AdmissionStore) -> Result<T, AdmissionError>,
    ) -> Result<T, AdmissionError> {
        let mut store = self
            .0
            .lock()
            .map_err(|_| AdmissionError::Invalid("Resource admission lock is unavailable"))?;
        operation(&mut store)
    }

    /// Settle the durable reservation from the exact supervisor or its
    /// persisted closure receipt. Recovery needs no in-memory ticket.
    pub(crate) fn reconcile_closure(
        &self,
        receipt: &CapacityReceipt,
        closure: CapacityClosure,
        cancelled: bool,
    ) -> Result<(), AdmissionError> {
        self.with_store(|store| store.reconcile_terminal(receipt, closure, cancelled))
    }

    pub(crate) fn entry(&self, key: &str) -> Result<Option<AdmissionEntry>, AdmissionError> {
        self.with_store(|store| store.entry(key))
    }
}

impl AppState {
    pub(crate) async fn resource_admission_host(
        &self,
    ) -> Result<Arc<ResourceAdmission>, AdmissionError> {
        initialize_host(self.resource_admission.clone(), || {
            let home = crate::utils::fs::get_wardian_home().ok_or(AdmissionError::Invalid(
                "Resource admission requires a Wardian home",
            ))?;
            let host = ResourceAdmission::open(&home)?;
            if let Err(error) =
                crate::delivery::registered_process::capacity::recover_registered(&host)
            {
                crate::utils::logging::log_debug(&format!(
                    "[delivery] Registered capacity recovery remains pending: {error}"
                ));
            }
            Ok(host)
        })
        .await
    }
}

async fn initialize_host(
    host: Arc<OnceCell<Arc<ResourceAdmission>>>,
    open: impl FnOnce() -> Result<ResourceAdmission, AdmissionError> + Send + 'static,
) -> Result<Arc<ResourceAdmission>, AdmissionError> {
    if let Some(existing) = host.get() {
        return Ok(existing.clone());
    }
    // The worker owns the cell while it recovers and publishes the host.
    // Losing the waiting caller cannot leave an untracked recovery worker.
    tokio::task::spawn_blocking(move || host.get_or_try_init(|| open().map(Arc::new)).cloned())
        .await
        .map_err(|_| AdmissionError::Invalid("Resource admission startup did not complete"))?
}

#[derive(Debug)]
pub(crate) enum ResourceWaitError {
    Admission(AdmissionError),
    Waiting(WaitingReason),
    Existing(AdmissionState),
    StartGate(String),
    LeaseUncertain(String),
    Cancelled,
    Expired,
}

impl std::fmt::Display for ResourceWaitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admission(error) => write!(formatter, "{error}"),
            Self::Waiting(reason) => write!(
                formatter,
                "Provider start is waiting for resources ({reason:?})"
            ),
            Self::Existing(state) => write!(
                formatter,
                "This execution already has an admission record ({state:?})"
            ),
            Self::StartGate(reason) | Self::LeaseUncertain(reason) => formatter.write_str(reason),
            Self::Cancelled => {
                formatter.write_str("Provider start was cancelled while waiting for admission")
            }
            Self::Expired => {
                formatter.write_str("Provider start did not receive admission before its deadline")
            }
        }
    }
}

impl From<AdmissionError> for ResourceWaitError {
    fn from(error: AdmissionError) -> Self {
        Self::Admission(error)
    }
}

enum TicketState {
    Pending,
    Reserved {
        slot: Reservation,
        measurement: Measurements,
        measured_at: Instant,
    },
    Submitted {
        slot: Reservation,
        receipt: CapacityReceipt,
    },
    Closed,
}

/// Keep the same ticket across parks. A ticket holds no conversation lease.
/// A dropped submitted ticket becomes unknown and continues to count against capacity.
pub(crate) struct ResourceTicket {
    host: Arc<ResourceAdmission>,
    key: String,
    workspace: PathBuf,
    resolved_workspace: PathBuf,
    deadline: Option<Instant>,
    state: TicketState,
}

/// The registered route revalidates the selected incarnation under this
/// claim. Preserve its lease if a provider could still own the conversation.
pub(crate) struct RegisteredStartClaim {
    pub(crate) execution: HeadlessExecutionGuard,
    pub(crate) lease: PersistedConversationLeaseGuard,
    pub(crate) acquisition: ConversationLease,
    pub(crate) lifecycle: OwnedMutexGuard<()>,
}

impl ResourceTicket {
    pub(crate) fn enroll(
        host: Arc<ResourceAdmission>,
        request: &AdmissionRequest,
        workspace: PathBuf,
        deadline: Option<Instant>,
    ) -> Result<Self, ResourceWaitError> {
        Self::attach(host, request, workspace, deadline, false)
    }

    pub(crate) fn reattach(
        host: Arc<ResourceAdmission>,
        request: &AdmissionRequest,
        workspace: PathBuf,
        deadline: Option<Instant>,
    ) -> Result<Self, ResourceWaitError> {
        Self::attach(host, request, workspace, deadline, true)
    }

    fn attach(
        host: Arc<ResourceAdmission>,
        request: &AdmissionRequest,
        workspace: PathBuf,
        deadline: Option<Instant>,
        interrupted: bool,
    ) -> Result<Self, ResourceWaitError> {
        let resolved_workspace = current_workspace(&workspace)?;
        let now = now_ms();
        let deadline_at_ms = deadline.map(|end| {
            let remaining = end.saturating_duration_since(Instant::now()).as_millis();
            now.saturating_add(i64::try_from(remaining).unwrap_or(i64::MAX))
        });
        let enrollment = host.with_store(|store| {
            if interrupted {
                store.reattach(request, now)
            } else {
                store.enroll_until(request, now, deadline_at_ms)
            }
        })?;
        match enrollment {
            Enrollment::Existing(state) => Err(ResourceWaitError::Existing(state)),
            Enrollment::Attached => Ok(Self {
                host,
                key: request.key.clone(),
                workspace,
                resolved_workspace,
                deadline,
                state: TicketState::Pending,
            }),
        }
    }

    /// Reserve resources before trying the conversation and lifecycle gates.
    /// Return both guards before going back to the resource queue.
    pub(crate) async fn claim_registered(
        &mut self,
        state: &AppState,
        make_lease: impl Fn() -> Result<ConversationLease, String>,
        cancelled: impl Fn() -> bool,
    ) -> Result<RegisteredStartClaim, ResourceWaitError> {
        loop {
            self.reserve(&cancelled).await?;
            self.check_wait(self.deadline, &cancelled)?;
            let lease = match make_lease() {
                Ok(lease) => lease,
                Err(error) => {
                    self.reject_unsubmitted(WaitingReason::LeaseUnavailable)?;
                    return Err(ResourceWaitError::StartGate(error));
                }
            };
            // Resolve the mutex before acquiring the conversation lease.
            // The lifecycle acquisition itself is try-only while leased.
            let lifecycle_lock = state.agent_lifecycle_lock_for(&lease.agent_id).await;
            self.check_wait(self.deadline, &cancelled)?;
            let execution = match acquire_headless_execution_guard() {
                Ok(guard) => guard,
                Err(error) => {
                    self.reject_unsubmitted(WaitingReason::HeadlessExecutionBlocked)?;
                    return Err(ResourceWaitError::StartGate(error));
                }
            };
            match try_acquire_lease_for_admission(lease.clone(), &chrono::Utc::now().to_rfc3339()) {
                Ok(Some(ConversationLeaseAcquireOutcome::Acquired)) => {}
                Ok(None | Some(ConversationLeaseAcquireOutcome::Conflict(_))) => {
                    drop(execution);
                    self.contended(WaitingReason::ConversationBusy)?;
                    continue;
                }
                Err(error) => {
                    return Err(ResourceWaitError::LeaseUncertain(error));
                }
            }
            let mut lease_guard = PersistedConversationLeaseGuard::new(&lease);
            if let Ok(lifecycle) = lifecycle_lock.try_lock_owned() {
                return Ok(RegisteredStartClaim {
                    execution,
                    lease: lease_guard,
                    acquisition: lease,
                    lifecycle,
                });
            }
            if let Err(error) = lease_guard.release() {
                return Err(ResourceWaitError::LeaseUncertain(error));
            }
            drop(execution);
            self.contended(WaitingReason::LifecycleBusy)?;
        }
    }

    /// Decide resource capacity without holding a conversation or agent gate.
    /// With no deadline the caller retains its explicit one-shot Skip/Fail policy.
    pub(crate) async fn reserve(
        &mut self,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), ResourceWaitError> {
        if !matches!(self.state, TicketState::Pending) {
            return Err(AdmissionError::StaleAttempt.into());
        }
        let deadline = self.deadline;
        loop {
            self.check_wait(deadline, &cancelled)?;
            let measured_at = Instant::now();
            let measurement = self.measure(deadline).await?;
            self.check_wait(deadline, &cancelled)?;
            match self
                .host
                .with_store(|store| store.select(&self.key, now_ms(), measurement))?
            {
                Selection::Reserved(slot) => {
                    self.state = TicketState::Reserved {
                        slot,
                        measurement,
                        measured_at,
                    };
                    return Ok(());
                }
                Selection::Existing(state) => {
                    self.state = TicketState::Closed;
                    if state == AdmissionState::Cancelled {
                        return Err(ResourceWaitError::Cancelled);
                    }
                    return Err(ResourceWaitError::Existing(state));
                }
                Selection::Waiting(reason) => {
                    if reason == WaitingReason::DeadlineExpired {
                        self.state = TicketState::Closed;
                        return Err(ResourceWaitError::Expired);
                    }
                    if reason.unavailable() || deadline.is_none() {
                        self.reject_unsubmitted(reason)?;
                        return Err(ResourceWaitError::Waiting(reason));
                    }
                }
            }
            let next_check = Instant::now() + Duration::from_millis(100);
            tokio::time::sleep_until(deadline.map_or(next_check, |end| end.min(next_check))).await;
        }
    }

    /// A try-only conversation or lifecycle acquisition missed. Drop that
    /// guard before calling this. Only waiting routes return to the queue.
    pub(crate) fn contended(&mut self, reason: WaitingReason) -> Result<(), ResourceWaitError> {
        let TicketState::Reserved { slot, .. } = &self.state else {
            return Err(AdmissionError::StaleAttempt.into());
        };
        if reason == WaitingReason::DeadlineExpired {
            self.reject_unsubmitted(reason)?;
            return Err(ResourceWaitError::Expired);
        }
        if self.deadline.is_none() || reason.unavailable() {
            self.reject_unsubmitted(reason)?;
            return Err(ResourceWaitError::Waiting(reason));
        }
        self.host
            .with_store(|store| store.park(slot, reason, now_ms()))?;
        self.state = TicketState::Pending;
        Ok(())
    }

    /// Call after validating the current route authority and before the first
    /// possible provider effect. The caller releases the lease and parks on a
    /// returned reason. Expired samples require a new pre-lease measurement.
    pub(crate) fn submit(
        &mut self,
        dispatch_attempt_id: &str,
    ) -> Result<Submission, ResourceWaitError> {
        let TicketState::Reserved {
            slot,
            measurement,
            measured_at,
        } = &self.state
        else {
            return Err(AdmissionError::StaleAttempt.into());
        };
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            self.reject_unsubmitted(WaitingReason::DeadlineExpired)?;
            return Err(ResourceWaitError::Expired);
        }
        if current_workspace(&self.workspace)? != self.resolved_workspace {
            return Err(AdmissionError::Invalid("Provider workspace changed while waiting").into());
        }
        if *measurement != Measurements::default() && measured_at.elapsed() > MEASUREMENT_VALIDITY {
            return Ok(Submission::Waiting(WaitingReason::MeasurementStale));
        }
        let submitted = self
            .host
            .with_store(|store| store.submit(slot, dispatch_attempt_id, now_ms(), *measurement));
        let result = match submitted {
            Err(AdmissionError::StaleAttempt) if self.cancellation_requested()? => {
                self.state = TicketState::Closed;
                return Err(ResourceWaitError::Cancelled);
            }
            other => other?,
        };
        if let Submission::Admitted(receipt) = &result {
            let previous = std::mem::replace(&mut self.state, TicketState::Closed);
            if let TicketState::Reserved { slot, .. } = previous {
                self.state = TicketState::Submitted {
                    slot,
                    receipt: receipt.clone(),
                };
            }
        }
        Ok(result)
    }

    /// Run the exact dispatch journal's effect transition under the capacity
    /// write lock so operator cancellation has a definite ordering.
    pub(crate) fn with_effect_permission<T>(
        &self,
        begin_effect: impl FnOnce(&CapacityReceipt) -> T,
    ) -> Result<Option<T>, AdmissionError> {
        let TicketState::Submitted { receipt, .. } = &self.state else {
            return Ok(None);
        };
        self.host.with_store(|store| {
            store.with_effect_permission(receipt, now_ms, || begin_effect(receipt))
        })
    }

    pub(crate) fn begin_temporary_effect(&self) -> Result<bool, AdmissionError> {
        let TicketState::Submitted { receipt, .. } = &self.state else {
            return Ok(false);
        };
        self.host
            .with_store(|store| store.begin_temporary_effect(receipt, now_ms))
    }

    pub(crate) fn cancellation_requested(&self) -> Result<bool, AdmissionError> {
        self.host.with_store(|store| {
            store
                .entry(&self.key)?
                .map(|entry| entry.cancellation_requested)
                .ok_or(AdmissionError::StaleAttempt)
        })
    }

    /// The process supervisor has verified exact closure, or a pre-effect
    /// rejection proved there was no process to close.
    pub(crate) fn terminal(
        &mut self,
        closure: CapacityClosure,
        cancelled: bool,
    ) -> Result<(), AdmissionError> {
        let TicketState::Submitted { receipt, .. } = &self.state else {
            return Err(AdmissionError::StaleAttempt);
        };
        self.host.reconcile_closure(receipt, closure, cancelled)?;
        self.state = TicketState::Closed;
        Ok(())
    }

    pub(crate) fn cancel_unsubmitted(&mut self) -> Result<(), AdmissionError> {
        if matches!(self.state, TicketState::Submitted { .. }) {
            return Err(AdmissionError::StaleAttempt);
        }
        self.host.with_store(|store| store.cancel(&self.key))?;
        self.state = TicketState::Closed;
        Ok(())
    }

    pub(crate) fn reject_unsubmitted(
        &mut self,
        reason: WaitingReason,
    ) -> Result<(), ResourceWaitError> {
        let state = self
            .host
            .with_store(|store| store.reject(&self.key, reason))?;
        self.state = TicketState::Closed;
        if state == AdmissionState::Cancelled {
            return Err(ResourceWaitError::Cancelled);
        }
        Ok(())
    }

    fn check_wait(
        &mut self,
        deadline: Option<Instant>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), ResourceWaitError> {
        if cancelled() {
            self.cancel_unsubmitted()?;
            return Err(ResourceWaitError::Cancelled);
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            self.reject_unsubmitted(WaitingReason::DeadlineExpired)?;
            return Err(ResourceWaitError::Expired);
        }
        Ok(())
    }

    async fn measure(&self, deadline: Option<Instant>) -> Result<Measurements, AdmissionError> {
        let Some(policy) = self.host.with_store(|store| {
            let (policy, _) = store.current_policy()?;
            if policy.max_machine_processes.is_none()
                && policy.min_available_memory_bytes.is_none()
                && policy.min_workspace_free_bytes.is_none()
            {
                return Ok(None);
            }
            store.begin_measurement(&self.key);
            Ok(Some(policy))
        })?
        else {
            return Ok(Measurements::default());
        };
        let workspace = self.workspace.clone();
        let measurement = tokio::task::spawn_blocking(move || measurements(&policy, &workspace));
        let cutoff = Instant::now() + MEASUREMENT_VALIDITY;
        match tokio::time::timeout_at(deadline.map_or(cutoff, |end| end.min(cutoff)), measurement)
            .await
        {
            Ok(observation) => observation
                .map_err(|_| AdmissionError::Invalid("Resource measurement did not complete")),
            Err(_) => Ok(Measurements::default()),
        }
    }
}

impl Drop for ResourceTicket {
    fn drop(&mut self) {
        let result = match &self.state {
            TicketState::Pending => self.host.with_store(|store| store.detach(&self.key, None)),
            TicketState::Reserved { slot, .. } => self
                .host
                .with_store(|store| store.detach(&self.key, Some(slot))),
            TicketState::Submitted { slot, .. } => {
                self.host.with_store(|store| store.mark_unknown(slot))
            }
            TicketState::Closed => return,
        };
        if let Err(error) = result {
            if !matches!(error, AdmissionError::StaleAttempt) {
                crate::utils::logging::log_debug(&format!(
                    "[Wardian] Could not settle resource admission on drop: {error}"
                ));
            }
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn current_workspace(workspace: &Path) -> Result<PathBuf, AdmissionError> {
    let resolved = workspace.canonicalize()?;
    if !resolved.is_dir() {
        return Err(AdmissionError::Invalid("Provider workspace is unavailable"));
    }
    Ok(resolved)
}

fn measurements(policy: &ResourcePolicy, workspace: &Path) -> Measurements {
    let mut measured = Measurements::default();
    if policy.min_available_memory_bytes.is_some() || policy.max_machine_processes.is_some() {
        let mut system = sysinfo::System::new();
        if policy.min_available_memory_bytes.is_some() {
            system.refresh_memory();
            measured.available_memory_bytes =
                (system.total_memory() > 0).then(|| system.available_memory());
        }
        if policy.max_machine_processes.is_some() {
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::All,
                true,
                sysinfo::ProcessRefreshKind::nothing(),
            );
            measured.machine_processes = u32::try_from(system.processes().len())
                .ok()
                .filter(|count| *count > 0);
        }
    }
    if policy.min_workspace_free_bytes.is_some() {
        // Windows can resolve the containing volume for a missing leaf.
        // Require the candidate's actual directory before using that sample.
        measured.workspace_free_bytes = current_workspace(workspace)
            .ok()
            .and_then(|directory| fs2::available_space(directory).ok());
    }
    measured
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn losing_the_first_waiter_cannot_restart_host_recovery() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().to_owned();
        let host = Arc::new(OnceCell::new());
        let (entered, entered_receiver) = tokio::sync::oneshot::channel();
        let (release, release_receiver) = std::sync::mpsc::channel();
        let first = tokio::spawn(initialize_host(host.clone(), move || {
            entered.send(()).unwrap();
            release_receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            ResourceAdmission::open(&directory)
        }));
        entered_receiver.await.unwrap();
        first.abort();
        assert!(matches!(first.await, Err(error) if error.is_cancelled()));
        let second = tokio::spawn(initialize_host(host.clone(), || {
            panic!("host recovery repeated")
        }));
        release.send(()).unwrap();
        let published = second.await.unwrap().unwrap();
        assert!(Arc::ptr_eq(host.get().unwrap(), &published));
    }

    #[tokio::test]
    async fn registered_try_only_contention_does_not_retain_a_conversation_lease() {
        use wardian_core::conversation_lease::load_leases_checked;

        let home = crate::control::test_support::TestWardianHome::new_async().await;
        let state = AppState::new();
        let host = Arc::new(ResourceAdmission::open(home.path()).unwrap());
        let enroll = |interaction_id, target_id| {
            let request = StartIdentity::Direct {
                interaction_id,
                target_id,
            }
            .request(None, home.path(), "mock", b"synthetic")
            .unwrap();
            ResourceTicket::enroll(host.clone(), &request, home.path().to_owned(), None).unwrap()
        };
        let lease = |agent: &str, acquisition: &str| {
            let now = chrono::Utc::now();
            Ok(ConversationLease {
                agent_id: agent.into(),
                provider: "mock".into(),
                resume_session: format!("fixture-{agent}"),
                owner_kind: "message_delivery".into(),
                owner_id: acquisition.into(),
                acquisition_id: acquisition.into(),
                owner_node_id: None,
                mode: "background_resume".into(),
                started_at: now.to_rfc3339(),
                heartbeat_at: now.to_rfc3339(),
                expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
            })
        };

        let gate = state.lock_agent_lifecycle("first").await;
        let mut blocked = enroll("fixture-first", "first");
        assert!(matches!(
            blocked
                .claim_registered(&state, || lease("first", "one"), || false)
                .await,
            Err(ResourceWaitError::Waiting(WaitingReason::LifecycleBusy))
        ));
        assert!(load_leases_checked().unwrap().is_empty());
        drop(gate);

        let mut owner = enroll("fixture-owner", "second");
        let claim = owner
            .claim_registered(&state, || lease("second", "two"), || false)
            .await
            .unwrap();
        let mut competing = enroll("fixture-competing", "second");
        assert!(matches!(
            competing
                .claim_registered(&state, || lease("second", "three"), || false)
                .await,
            Err(ResourceWaitError::Waiting(WaitingReason::ConversationBusy))
        ));
        let held = load_leases_checked().unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].acquisition_id, "two");
        drop(claim);
        assert!(load_leases_checked().unwrap().is_empty());
    }

    #[tokio::test]
    async fn missing_workspace_measurement_rejects_only_its_own_host_ticket() {
        let home = tempfile::tempdir().unwrap();
        let host = Arc::new(ResourceAdmission::open(home.path()).unwrap());
        host.with_store(|store| {
            store.set_policy(&ResourcePolicy {
                min_workspace_free_bytes: Some(1),
                ..ResourcePolicy::default()
            })
        })
        .unwrap();
        let unavailable = home.path().join("unavailable");
        let healthy = home.path().join("healthy");
        let enroll = |id, workspace: &Path| {
            std::fs::create_dir(workspace).unwrap();
            let request = StartIdentity::Direct {
                interaction_id: "fixture",
                target_id: id,
            }
            .request(None, workspace, "mock", b"synthetic")
            .unwrap();
            ResourceTicket::enroll(host.clone(), &request, workspace.to_owned(), None).unwrap()
        };
        let mut first = enroll("first", &unavailable);
        let mut second = enroll("second", &healthy);
        std::fs::remove_dir(&unavailable).unwrap();

        // The first workspace has yet to report a usable measurement.
        second.reserve(|| false).await.unwrap();
        assert!(matches!(
            first.reserve(|| false).await,
            Err(ResourceWaitError::Waiting(WaitingReason::DiskUnavailable))
        ));
        let first_entry = host
            .with_store(|store| store.entry(&first.key))
            .unwrap()
            .unwrap();
        assert_eq!(first_entry.state, AdmissionState::Rejected);
        assert_eq!(first_entry.reason, Some(WaitingReason::DiskUnavailable));
    }

    #[tokio::test]
    async fn lost_ticket_keeps_possible_process_capacity_until_exact_closure() {
        let home = tempfile::tempdir().unwrap();
        let host = Arc::new(ResourceAdmission::open(home.path()).unwrap());
        let request = StartIdentity::Direct {
            interaction_id: "fixture",
            target_id: "agent",
        }
        .request(None, home.path(), "mock", b"synthetic")
        .unwrap();
        let mut ticket =
            ResourceTicket::enroll(host.clone(), &request, home.path().to_owned(), None).unwrap();
        ticket.reserve(|| false).await.unwrap();
        let Submission::Admitted(receipt) = ticket.submit("fixture-dispatch").unwrap() else {
            panic!("the fixture must record capacity before effect");
        };
        assert_eq!(
            ticket
                .with_effect_permission(|receipt| receipt.clone())
                .unwrap(),
            Some(receipt.clone())
        );
        drop(ticket);

        host.with_store(|store| {
            assert_eq!(
                store.entry(&request.key)?.unwrap().state,
                AdmissionState::Unknown
            );
            assert_eq!(store.with_effect_permission(&receipt, now_ms, || ())?, None);
            let wrong = CapacityReceipt {
                dispatch_attempt_id: "other-dispatch".into(),
                ..receipt.clone()
            };
            assert!(matches!(
                store.reconcile_terminal(&wrong, CapacityClosure::ProcessClosed, false),
                Err(AdmissionError::StaleAttempt)
            ));
            store.reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, false)?;
            assert_eq!(
                store.entry(&request.key)?.unwrap().state,
                AdmissionState::Completed
            );
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test]
    async fn expired_and_one_shot_requests_settle_without_parking() {
        let home = tempfile::tempdir().unwrap();
        let host = Arc::new(ResourceAdmission::open(home.path()).unwrap());
        let enroll = |target_id, deadline| {
            let request = StartIdentity::Direct {
                interaction_id: "synthetic-interaction",
                target_id,
            }
            .request(None, home.path(), "mock", b"synthetic")
            .unwrap();
            ResourceTicket::enroll(host.clone(), &request, home.path().to_owned(), deadline)
                .unwrap()
        };
        let entry = |ticket: &ResourceTicket| {
            host.with_store(|store| store.entry(&ticket.key))
                .unwrap()
                .unwrap()
        };

        let mut expired = enroll("expired", Some(Instant::now()));
        assert!(matches!(
            expired.reserve(|| false).await,
            Err(ResourceWaitError::Expired)
        ));
        assert_eq!(entry(&expired).reason, Some(WaitingReason::DeadlineExpired));

        let mut one_shot = enroll("one-shot", None);
        one_shot.reserve(|| false).await.unwrap();
        assert!(matches!(
            one_shot.contended(WaitingReason::ConversationBusy),
            Err(ResourceWaitError::Waiting(WaitingReason::ConversationBusy))
        ));
        assert_eq!(entry(&one_shot).state, AdmissionState::Rejected);

        let mut cancelled = enroll("cancelled-at-start", None);
        cancelled.reserve(|| false).await.unwrap();
        let path = admission_db_path(home.path());
        AdmissionStore::open(&path)
            .unwrap()
            .cancel(&cancelled.key)
            .unwrap();
        assert!(matches!(
            cancelled.submit("fixture-dispatch"),
            Err(ResourceWaitError::Cancelled)
        ));
        assert_eq!(entry(&cancelled).state, AdmissionState::Cancelled);
    }
}

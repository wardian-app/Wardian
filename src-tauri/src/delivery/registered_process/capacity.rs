//! Join a registered process to its exact reservation and dispatch journal.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::time::Instant;
use wardian_core::conversation_lease::{
    load_leases_checked, ConversationLease, PersistedConversationLeaseGuard,
};
use wardian_core::db::registered_dispatch::{
    cancel_coupled_prepared, list_closed_unreleased_coupled_dispatches, lookup_coupled_dispatch,
    record_coupled_closure, record_coupled_effect, release_coupled_dispatch, CapacityBinding,
    CoupledClosure, CoupledDispatch, CoupledDispatchIdentity, CoupledDispatchRecord,
    DispatchClosure, DispatchEffect, DispatchEffectEvidence, DispatchStopState,
    RegisteredInvocation,
};
use wardian_core::resource_admission::{
    AdmissionEntry, AdmissionError, AdmissionRequest, AdmissionState, CapacityClosure,
    CapacityReceipt, Submission,
};

use crate::manager::HeadlessRunError;
use crate::state::resource_admission::{ResourceAdmission, ResourceTicket, ResourceWaitError};
use crate::state::AppState;

use super::{require_current_revision, RegisteredProcessStart, RegisteredStartTarget};

pub(crate) struct CapacityStartRequest {
    pub(crate) admission: AdmissionRequest,
    pub(crate) interaction_id: String,
    pub(crate) attempt_id: Option<String>,
    pub(crate) lease: ConversationLease,
    pub(crate) workspace: PathBuf,
    pub(crate) deadline: Option<Instant>,
    pub(crate) interrupted: bool,
}

pub(crate) enum CapacityStartError {
    Wait(ResourceWaitError),
    Dispatch(HeadlessRunError),
}

impl CapacityStartError {
    pub(crate) fn into_headless(self) -> HeadlessRunError {
        match self {
            Self::Dispatch(error) => error,
            Self::Wait(ResourceWaitError::Cancelled) => {
                HeadlessRunError::cancelled("Registered provider admission was cancelled")
            }
            Self::Wait(error @ ResourceWaitError::LeaseUncertain(_)) => {
                HeadlessRunError::uncertain(error.to_string())
            }
            Self::Wait(error @ ResourceWaitError::Existing(state))
                if state != AdmissionState::Rejected =>
            {
                HeadlessRunError::uncertain(error.to_string())
            }
            Self::Wait(
                error @ ResourceWaitError::Admission(
                    AdmissionError::Storage(_)
                    | AdmissionError::Io(_)
                    | AdmissionError::Record(_)
                    | AdmissionError::KeyConflict
                    | AdmissionError::StaleAttempt,
                ),
            ) => HeadlessRunError::uncertain(error.to_string()),
            Self::Wait(error) => HeadlessRunError::definite(error.to_string()),
        }
    }
}

impl From<ResourceWaitError> for CapacityStartError {
    fn from(error: ResourceWaitError) -> Self {
        Self::Wait(error)
    }
}

impl From<HeadlessRunError> for CapacityStartError {
    fn from(error: HeadlessRunError) -> Self {
        Self::Dispatch(error)
    }
}

pub(super) struct CoupledOwner {
    identity: CoupledDispatchIdentity,
    dispatch: CoupledDispatch,
    host: Arc<ResourceAdmission>,
    ticket: ResourceTicket,
    lease: ConversationLease,
    lease_guard: PersistedConversationLeaseGuard,
    binding: CapacityBinding,
}

impl CoupledOwner {
    pub(super) fn attempt_id(&self) -> &str {
        &self.identity.attempt_id
    }

    pub(super) fn interaction_id(&self) -> &str {
        &self.identity.invocation.interaction_id
    }

    pub(super) fn lease(&self) -> &PersistedConversationLeaseGuard {
        &self.lease_guard
    }

    pub(super) fn begin_effect(&self, permitted: impl FnOnce() -> bool) -> Result<bool, String> {
        self.dispatch.begin_effect(
            &self.lease,
            &self.binding,
            &chrono::Utc::now().to_rfc3339(),
            |effect| {
                let _ = self
                    .ticket
                    .with_effect_permission(|receipt| {
                        if permitted() {
                            effect.commit(&binding(receipt))
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|error| error.to_string())?
                    .transpose()?;
                Ok(())
            },
        )
    }

    pub(super) fn stop_state(&self) -> Result<DispatchStopState, String> {
        let record = exact_record(&self.identity)?;
        if record.stop != DispatchStopState::Open {
            return Ok(record.stop);
        }
        let entry = self
            .host
            .entry(&self.binding.key)
            .map_err(|error| error.to_string())?
            .filter(|entry| {
                entry.attempt == self.binding.reservation_attempt
                    && entry.dispatch_attempt_id.as_deref() == Some(self.attempt_id())
            })
            .ok_or("Registered capacity ownership is unavailable")?;
        Ok(if entry.cancellation_requested {
            DispatchStopState::Requested
        } else {
            DispatchStopState::Open
        })
    }

    pub(super) fn record_closure(&self, proof: DispatchClosure) -> Result<(), String> {
        let record = exact_record(&self.identity)?;
        if matches!(proof, DispatchClosure::NoChild) {
            match record.effect {
                DispatchEffect::Prepared => {
                    // The original worker proved it did not spawn. Fence its
                    // exact pre-effect attempt before recording physical closure.
                    if fence_prepared(&self.identity, CoupledClosure::NoChild)?.is_some()
                        || exact_record(&self.identity)?.closure == Some(CoupledClosure::NoChild)
                    {
                        return Ok(());
                    }
                    return Err(
                        "Registered no-child proof could not fence the prepared attempt".into(),
                    );
                }
                DispatchEffect::Possible => {
                    record_coupled_effect(&record, DispatchEffectEvidence::NoEffect)?;
                }
                DispatchEffect::Fenced => {}
            }
        }
        let closure = match proof {
            DispatchClosure::NoChild => CoupledClosure::NoChild,
            DispatchClosure::ProcessClosed => CoupledClosure::ProcessClosed,
        };
        record_coupled_closure(&record, closure)
    }

    pub(super) fn record_acceptance(&self) -> Result<(), String> {
        record_coupled_effect(
            &exact_record(&self.identity)?,
            DispatchEffectEvidence::Accepted,
        )
    }
}

impl Drop for CoupledOwner {
    fn drop(&mut self) {
        self.finish_publication();
    }
}

impl CoupledOwner {
    pub(super) fn finish_publication(&self) {
        // A successful result retains this ownership through conversation
        // identity publication. Finish only after the caller publishes or
        // abandons the result.
        let closed = exact_record(&self.identity).and_then(|record| {
            if record.closure.is_some() {
                Ok(Some(record))
            } else {
                // A dropped caller proves no child only if the exact prepared
                // prefix can still be fenced.
                fence_prepared(&self.identity, CoupledClosure::NoChild)
            }
        });
        match closed {
            Ok(Some(record)) => reconcile_or_retry(&self.host, record),
            Ok(None) => {}
            Err(error) => log_hold(&error),
        }
    }
}

struct Preparation {
    identity: CoupledDispatchIdentity,
    dispatch: Option<CoupledDispatch>,
    host: Arc<ResourceAdmission>,
    ticket: Option<ResourceTicket>,
    // None holds uncertainty. An acquisition error may have persisted its
    // lease, so this caller cannot assert that no acquisition exists.
    proof: Option<CoupledClosure>,
}

impl Drop for Preparation {
    fn drop(&mut self) {
        drop(self.ticket.take());
        if let Some(proof) = self.proof {
            if let Err(error) = close_prepared(&self.host, &self.identity, proof) {
                log_hold(&error);
            }
        }
    }
}

impl RegisteredProcessStart {
    /// Reserve capacity before taking either agent exclusion. The route can
    /// use the returned lifecycle guard to publish its exact queued owner.
    pub(crate) async fn claim_capacity(
        state: &AppState,
        target: RegisteredStartTarget,
        prepared: &wardian_core::models::AgentConfig,
        request: CapacityStartRequest,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Self, tokio::sync::OwnedMutexGuard<()>), CapacityStartError> {
        let revision = target
            .revision
            .clone()
            .map_err(HeadlessRunError::definite)?;
        require_current_revision(&prepared.session_id, revision)?;
        if request.lease.agent_id != prepared.session_id
            || request.lease.provider != prepared.provider
        {
            return Err(HeadlessRunError::definite(
                "Registered capacity target does not match the lease",
            )
            .into());
        }
        let host = state
            .resource_admission_host()
            .await
            .map_err(ResourceWaitError::from)?;
        let lifecycle = state.agent_lifecycle_lock_for(&prepared.session_id).await;
        let mut next_ticket = if request.interrupted {
            ResourceTicket::reattach(
                host.clone(),
                &request.admission,
                request.workspace,
                request.deadline,
            )?
        } else {
            ResourceTicket::enroll(
                host.clone(),
                &request.admission,
                request.workspace,
                request.deadline,
            )?
        };
        let invocation = RegisteredInvocation {
            interaction_id: request.interaction_id,
            agent_id: request.lease.agent_id.clone(),
            provider: request.lease.provider.clone(),
            resume_session: request.lease.resume_session.clone(),
            node_id: request.lease.owner_node_id.clone(),
            lease_kind: request.lease.owner_kind.clone(),
            lease_owner: request.lease.owner_id.clone(),
        };
        loop {
            let identity = CoupledDispatchIdentity {
                attempt_id: request
                    .attempt_id
                    .clone()
                    .unwrap_or_else(|| format!("att_{}", uuid::Uuid::new_v4().simple())),
                invocation: invocation.clone(),
                capacity_key: request.admission.key.clone(),
                owner_incarnation: crate::commands::agent::host_incarnation(),
                lifecycle_revision: revision,
            };
            let dispatch =
                CoupledDispatch::prepare(identity.clone()).map_err(HeadlessRunError::uncertain)?;
            let mut preparing = Preparation {
                identity,
                dispatch: Some(dispatch),
                host: host.clone(),
                ticket: Some(next_ticket),
                proof: Some(CoupledClosure::NoResource),
            };
            let ticket = preparing.ticket.as_mut().expect("prepared ticket");
            let claim = ticket
                .claim_registered(
                    state,
                    || {
                        let mut lease = request.lease.clone();
                        lease.acquisition_id = uuid::Uuid::new_v4().to_string();
                        let now = chrono::Utc::now();
                        let lifetime = chrono::DateTime::parse_from_rfc3339(&lease.expires_at)
                            .and_then(|end| {
                                chrono::DateTime::parse_from_rfc3339(&lease.started_at)
                                    .map(|start| end - start)
                            })
                            .map_err(|error| error.to_string())?;
                        lease.started_at = now.to_rfc3339();
                        lease.heartbeat_at = lease.started_at.clone();
                        lease.expires_at = (now + lifetime).to_rfc3339();
                        Ok(lease)
                    },
                    || {
                        cancelled()
                            || require_current_revision(&prepared.session_id, revision).is_err()
                    },
                )
                .await;
            let mut claim = match claim {
                Err(error @ ResourceWaitError::LeaseUncertain(_)) => {
                    preparing.proof = None;
                    return Err(error.into());
                }
                result => result?,
            };
            claim.lease.retain_on_drop();
            preparing.proof = None;
            let dispatch = preparing.dispatch.as_ref().expect("prepared dispatch");
            dispatch
                .bind_lease(&claim.acquisition)
                .map_err(HeadlessRunError::uncertain)?;
            preparing.proof = Some(CoupledClosure::NoChild);
            require_current_revision(&prepared.session_id, revision)?;
            let receipt = match ticket.submit(&preparing.identity.attempt_id)? {
                Submission::Admitted(receipt) => receipt,
                Submission::Waiting(reason) => {
                    // The W02 fence excludes effect. Release the ordinary
                    // acquisition before returning the reservation to the queue.
                    let record = fence_prepared(&preparing.identity, CoupledClosure::NoChild)
                        .map_err(HeadlessRunError::uncertain)?
                        .ok_or_else(|| {
                            HeadlessRunError::uncertain(
                                "Registered attempt could not be fenced before parking",
                            )
                        })?;
                    claim.lease.release().map_err(HeadlessRunError::uncertain)?;
                    drop(claim.lifecycle);
                    drop(claim.execution);
                    let parked = if request.attempt_id.is_some() {
                        ticket
                            .reject_unsubmitted(reason)
                            .and(Err(ResourceWaitError::Waiting(reason)))
                    } else {
                        ticket.contended(reason)
                    };
                    reconcile(&host, &record).map_err(HeadlessRunError::uncertain)?;
                    preparing.proof = None;
                    parked?;
                    next_ticket = preparing.ticket.take().expect("parked ticket");
                    continue;
                }
            };
            let binding = binding(&receipt);
            dispatch
                .bind_submitted_capacity(&binding)
                .map_err(HeadlessRunError::uncertain)?;
            let coupled = CoupledOwner {
                identity: preparing.identity.clone(),
                dispatch: preparing.dispatch.take().expect("prepared dispatch"),
                host,
                ticket: preparing.ticket.take().expect("submitted ticket"),
                lease: claim.acquisition,
                lease_guard: claim.lease,
                binding,
            };
            preparing.proof = None;
            return Ok((
                Self::from_coupled(
                    state,
                    target.config,
                    prepared,
                    revision,
                    lifecycle,
                    claim.execution,
                    coupled,
                )?,
                claim.lifecycle,
            ));
        }
    }
}

fn binding(receipt: &CapacityReceipt) -> CapacityBinding {
    CapacityBinding {
        key: receipt.key.clone(),
        reservation_attempt: receipt.reservation_attempt,
        dispatch_attempt_id: receipt.dispatch_attempt_id.clone(),
    }
}

fn exact_record(identity: &CoupledDispatchIdentity) -> Result<CoupledDispatchRecord, String> {
    lookup_coupled_dispatch(&identity.invocation, &identity.attempt_id)?
        .filter(|record| record.identity == *identity)
        .ok_or_else(|| "Exact registered dispatch ownership is unavailable".into())
}

fn close_prepared(
    host: &ResourceAdmission,
    identity: &CoupledDispatchIdentity,
    proof: CoupledClosure,
) -> Result<(), String> {
    if let Some(record) = fence_prepared(identity, proof)? {
        reconcile(host, &record)?;
    }
    Ok(())
}

fn fence_prepared(
    identity: &CoupledDispatchIdentity,
    proof: CoupledClosure,
) -> Result<Option<CoupledDispatchRecord>, String> {
    let record = exact_record(identity)?;
    if record.released || !cancel_coupled_prepared(&record)? {
        return Ok(None);
    }
    record_coupled_closure(&exact_record(identity)?, proof)?;
    exact_record(identity).map(Some)
}

/// With the desktop owner replaced exclusively, finish closed receipts and
/// fence a prepared attempt only with exact evidence about its acquisition.
pub(crate) fn recover_registered(host: &ResourceAdmission) -> Result<(), String> {
    const PAGE_SIZE: usize = 64;
    let mut closed_cursor = None;
    loop {
        let page =
            match list_closed_unreleased_coupled_dispatches(closed_cursor.as_deref(), PAGE_SIZE) {
                Ok(page) => page,
                Err(error) => {
                    // Unreadable closure evidence stays held. It does not invalidate
                    // a separate attempt's positive pre-effect proof.
                    log_hold(&error);
                    break;
                }
            };
        for record in &page {
            if let Err(error) = reconcile(host, record) {
                log_hold(&error);
            }
        }
        if page.len() < PAGE_SIZE {
            break;
        }
        closed_cursor = page.last().map(|record| record.identity.attempt_id.clone());
    }
    let mut cursor = String::new();
    loop {
        let page = pre_effect_recovery_candidates(&cursor, PAGE_SIZE as u32)?;
        for (attempt_id, invocation) in &page {
            match lookup_coupled_dispatch(invocation, attempt_id) {
                Ok(Some(record)) => {
                    if let Err(error) = recover_attempt(host, &record) {
                        log_hold(&error);
                    }
                }
                Ok(None) => log_hold("A recovery candidate could not be matched exactly"),
                Err(error) => log_hold(&error),
            }
        }
        if page.len() < PAGE_SIZE {
            return Ok(());
        }
        cursor = page.last().expect("full recovery page").0.clone();
    }
}

fn pre_effect_recovery_candidates(
    after_attempt_id: &str,
    page_size: u32,
) -> Result<Vec<(String, RegisteredInvocation)>, String> {
    // The scheduler checks its own evidence for pre-effect candidates. Exact
    // prefix, effect and release authority come from the W02 journal operations.
    wardian_core::db::get_db_conn(|conn| {
        let mut statement = conn.prepare(
            "SELECT id, interaction_id, agent_id, provider, resume_session, node_id, lease_kind, lease_owner
             FROM registered_dispatch_attempts
             WHERE mode = 'coupled' AND released = 0 AND id > ?1
               AND closure IS NULL AND effect IN ('prepared', 'fenced')
             ORDER BY id LIMIT ?2",
        )?;
        let rows = statement.query_map(rusqlite::params![after_attempt_id, page_size], |row| {
            Ok((row.get(0)?, RegisteredInvocation {
                interaction_id: row.get(1)?,
                agent_id: row.get(2)?,
                provider: row.get(3)?,
                resume_session: row.get(4)?,
                node_id: row.get(5)?,
                lease_kind: row.get(6)?,
                lease_owner: row.get(7)?,
            }))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }).map_err(|error| error.to_string())
}

fn recover_attempt(host: &ResourceAdmission, record: &CoupledDispatchRecord) -> Result<(), String> {
    if record.closure.is_some() {
        return reconcile(host, record);
    }
    if record.identity.owner_incarnation == crate::commands::agent::host_incarnation()
        || !matches!(
            record.effect,
            DispatchEffect::Prepared | DispatchEffect::Fenced
        )
    {
        return Ok(());
    }
    let Some(entry) = host
        .entry(&record.identity.capacity_key)
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let without_submission = entry.dispatch_attempt_id.is_none()
        && entry.submitted_at_ms.is_none()
        && record.capacity.is_none()
        && matches!(
            entry.state,
            AdmissionState::Pending | AdmissionState::Cancelled | AdmissionState::Rejected
        );
    if let Some(acquisition_id) = &record.lease_acquisition {
        let with_submission = entry.dispatch_attempt_id.as_deref()
            == Some(record.identity.attempt_id.as_str())
            && entry.submitted_at_ms.is_some()
            && matches!(
                entry.state,
                AdmissionState::Submitted | AdmissionState::Unknown
            )
            && record
                .capacity
                .as_ref()
                .is_none_or(|receipt| receipt.reservation_attempt == entry.attempt);
        let invocation = &record.identity.invocation;
        if (without_submission || with_submission)
            && load_leases_checked()?.iter().any(|lease| {
                lease.acquisition_id == *acquisition_id
                    && lease.agent_id == invocation.agent_id
                    && lease.provider == invocation.provider
                    && lease.resume_session == invocation.resume_session
                    && lease.owner_kind == invocation.lease_kind
                    && lease.owner_id == invocation.lease_owner
                    && lease.owner_node_id == invocation.node_id
            })
        {
            close_prepared(host, &record.identity, CoupledClosure::NoChild)?;
        }
    } else if entry.attempt == 0 && without_submission {
        close_prepared(host, &record.identity, CoupledClosure::NoResource)?;
    }
    Ok(())
}

/// Prove a still-pending task's exact admission ended before any provider input.
pub(crate) fn task_admission_closed_before_effect(
    entry: &AdmissionEntry,
    agent_id: &str,
    interaction_id: &str,
) -> Result<bool, String> {
    let Some(attempt_id) = entry.dispatch_attempt_id.as_deref() else {
        return Ok(matches!(
            entry.state,
            AdmissionState::Rejected | AdmissionState::Cancelled
        ));
    };
    if entry.closure != Some(CapacityClosure::NoProcess) {
        return Ok(false);
    }
    let invocation = wardian_core::db::get_db_conn(|conn| {
        use rusqlite::OptionalExtension;
        Ok(conn
            .query_row(
                "SELECT provider, resume_session FROM registered_dispatch_attempts
             WHERE id = ?1 AND interaction_id = ?2 AND agent_id = ?3
               AND mode = 'coupled' AND lease_kind = 'message_delivery' AND lease_owner = ?2",
                rusqlite::params![attempt_id, interaction_id, agent_id],
                |row| {
                    Ok(RegisteredInvocation {
                        interaction_id: interaction_id.to_owned(),
                        agent_id: agent_id.to_owned(),
                        provider: row.get(0)?,
                        resume_session: row.get(1)?,
                        node_id: None,
                        lease_kind: "message_delivery".into(),
                        lease_owner: interaction_id.to_owned(),
                    })
                },
            )
            .optional()?)
    })
    .map_err(|error| error.to_string())?;
    let Some(invocation) = invocation else {
        return Ok(false);
    };
    let record = lookup_coupled_dispatch(&invocation, attempt_id)?;
    Ok(record.is_some_and(|record| {
        record.released
            && record.identity.capacity_key == entry.request.key
            && record
                .identity
                .invocation
                .provider
                .eq_ignore_ascii_case(&entry.request.provider)
            && record
                .capacity
                .as_ref()
                .is_none_or(|receipt| receipt.reservation_attempt == entry.attempt)
            && record.closure == Some(CoupledClosure::NoChild)
            && (record.effect == DispatchEffect::Fenced
                || record.effect_evidence == Some(DispatchEffectEvidence::NoEffect))
    }))
}

/// Release only the exact capacity receipt belonging to a positively closed
/// prefix. The W05 commit may precede the corresponding W02 binding.
pub(crate) fn reconcile(
    host: &ResourceAdmission,
    record: &CoupledDispatchRecord,
) -> Result<(), String> {
    release_coupled_dispatch(record, |record| {
        let Some(entry) = host
            .entry(&record.identity.capacity_key)
            .map_err(|error| error.to_string())?
        else {
            return Ok(false);
        };
        let Some(dispatch_attempt_id) = entry.dispatch_attempt_id else {
            return Ok(record.capacity.is_none()
                && record.effect == DispatchEffect::Fenced
                && matches!(
                    entry.state,
                    AdmissionState::Pending | AdmissionState::Rejected | AdmissionState::Cancelled
                ));
        };
        let receipt = CapacityReceipt {
            key: entry.request.key,
            reservation_attempt: entry.attempt,
            dispatch_attempt_id,
        };
        if receipt.dispatch_attempt_id != record.identity.attempt_id
            || record
                .capacity
                .as_ref()
                .is_some_and(|expected| *expected != binding(&receipt))
        {
            return Ok(false);
        }
        let closure = match record.closure {
            Some(CoupledClosure::NoChild) => CapacityClosure::NoProcess,
            Some(CoupledClosure::ProcessClosed) => CapacityClosure::ProcessClosed,
            Some(CoupledClosure::NoResource) | None => return Ok(false),
        };
        host.reconcile_closure(
            &receipt,
            closure,
            entry.cancellation_requested || record.pause_requested,
        )
        .map_err(|error| error.to_string())?;
        Ok(true)
    })
}

fn log_hold(error: &str) {
    crate::utils::logging::log_debug(&format!(
        "[delivery] Coupled dispatch ownership remains fenced: {error}"
    ));
}

fn reconcile_or_retry(host: &Arc<ResourceAdmission>, record: CoupledDispatchRecord) {
    let Err(error) = reconcile(host, &record) else {
        return;
    };
    log_hold(&error);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let host = host.clone();
        runtime.spawn(async move {
            for _ in 0..5 {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if reconcile(&host, &record).is_ok() {
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::test_support::TestWardianHome;
    use crate::state::resource_admission::StartIdentity;

    fn fixture_admission(
        agent: &str,
        home: &std::path::Path,
    ) -> (AdmissionRequest, CoupledDispatchIdentity) {
        let interaction_id = format!("request-{agent}");
        let admission = StartIdentity::Direct {
            interaction_id: &interaction_id,
            target_id: agent,
        }
        .request(None, home, "mock", b"synthetic")
        .unwrap();
        let identity = CoupledDispatchIdentity {
            attempt_id: format!("attempt-{agent}"),
            invocation: RegisteredInvocation {
                interaction_id,
                agent_id: agent.into(),
                provider: "mock".into(),
                resume_session: String::new(),
                node_id: None,
                lease_kind: "message_delivery".into(),
                lease_owner: format!("request-{agent}"),
            },
            capacity_key: admission.key.clone(),
            owner_incarnation: [8; 16],
            lifecycle_revision: None,
        };
        (admission, identity)
    }

    #[tokio::test]
    async fn unreadable_closed_receipt_does_not_block_pre_effect_recovery() {
        let home = TestWardianHome::new_async().await;
        let state = AppState::new();
        let host = state.resource_admission_host().await.unwrap();
        let (_, unreadable) = fixture_admission("unreadable", home.path());
        CoupledDispatch::prepare(unreadable.clone()).unwrap();
        let prepared = exact_record(&unreadable).unwrap();
        assert!(cancel_coupled_prepared(&prepared).unwrap());
        record_coupled_closure(
            &exact_record(&unreadable).unwrap(),
            CoupledClosure::NoResource,
        )
        .unwrap();
        wardian_core::db::get_db_conn(|conn| {
            conn.execute(
                "UPDATE registered_dispatch_attempts SET provider = X'00' WHERE id = ?1",
                [&unreadable.attempt_id],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(list_closed_unreleased_coupled_dispatches(None, 64).is_err());

        let (admission, waiter) = fixture_admission("waiting", home.path());
        let ticket =
            ResourceTicket::enroll(host.clone(), &admission, home.path().to_owned(), None).unwrap();
        CoupledDispatch::prepare(waiter.clone()).unwrap();
        drop(ticket);

        recover_registered(&host).unwrap();
        let recovered = exact_record(&waiter).unwrap();
        assert_eq!(recovered.closure, Some(CoupledClosure::NoResource));
        assert!(recovered.released);
        let released = wardian_core::db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT released FROM registered_dispatch_attempts WHERE id = ?1",
                [&unreadable.attempt_id],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .unwrap();
        assert!(!released);
    }

    #[tokio::test]
    async fn restart_recovers_proved_closure_and_never_reserved_work() {
        let home = TestWardianHome::new_async().await;
        let state = AppState::new();
        let host = state.resource_admission_host().await.unwrap();
        let mut attempts = Vec::new();
        for (agent, effect, proved) in [
            ("expired-gate", false, false),
            ("closed", true, true),
            ("held", true, false),
            ("before-effect", false, false),
        ] {
            let (admission, identity) = fixture_admission(agent, home.path());
            let dispatch = CoupledDispatch::prepare(identity.clone()).unwrap();
            let mut ticket =
                ResourceTicket::enroll(host.clone(), &admission, home.path().to_owned(), None)
                    .unwrap();
            let now = chrono::Utc::now();
            let mut claim = ticket
                .claim_registered(
                    &state,
                    || {
                        Ok(ConversationLease {
                            agent_id: agent.into(),
                            provider: "mock".into(),
                            resume_session: String::new(),
                            owner_kind: "message_delivery".into(),
                            owner_id: identity.invocation.lease_owner.clone(),
                            acquisition_id: format!("lease-{agent}"),
                            owner_node_id: None,
                            mode: "background_fresh".into(),
                            started_at: now.to_rfc3339(),
                            heartbeat_at: now.to_rfc3339(),
                            expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
                        })
                    },
                    || false,
                )
                .await
                .unwrap();
            dispatch.bind_lease(&claim.acquisition).unwrap();
            let Submission::Admitted(receipt) = ticket.submit(&identity.attempt_id).unwrap() else {
                panic!("fixture capacity was unavailable")
            };
            if agent == "expired-gate" {
                let capacity = binding(&receipt);
                dispatch.bind_submitted_capacity(&capacity).unwrap();
                claim.lease.retain_on_drop();
                let owner = CoupledOwner {
                    identity: identity.clone(),
                    dispatch,
                    host: host.clone(),
                    ticket,
                    lease: claim.acquisition,
                    lease_guard: claim.lease,
                    binding: capacity,
                };
                let competing_writer = rusqlite::Connection::open(
                    wardian_core::resource_admission::admission_db_path(home.path()),
                )
                .unwrap();
                competing_writer
                    .busy_timeout(std::time::Duration::ZERO)
                    .unwrap();
                let mut checked_inside_writer = false;
                assert!(!owner
                    .begin_effect(|| {
                        let error = competing_writer
                            .execute_batch("BEGIN IMMEDIATE")
                            .unwrap_err();
                        assert_eq!(
                            error.sqlite_error_code(),
                            Some(rusqlite::ErrorCode::DatabaseBusy)
                        );
                        checked_inside_writer = true;
                        false
                    })
                    .unwrap());
                assert!(checked_inside_writer);
                assert_eq!(
                    exact_record(&identity).unwrap().effect,
                    DispatchEffect::Prepared
                );
                owner.record_closure(DispatchClosure::NoChild).unwrap();
                let closed = exact_record(&identity).unwrap();
                assert_eq!(closed.effect, DispatchEffect::Fenced);
                assert_eq!(closed.closure, Some(CoupledClosure::NoChild));
                owner.finish_publication();
                assert!(exact_record(&identity).unwrap().released);
                continue;
            }
            if effect {
                let capacity = binding(&receipt);
                dispatch.bind_submitted_capacity(&capacity).unwrap();
                assert!(dispatch
                    .begin_effect(&claim.acquisition, &capacity, &now.to_rfc3339(), |effect| {
                        ticket
                            .with_effect_permission(|current| effect.commit(&binding(current)))
                            .unwrap()
                            .unwrap()
                    })
                    .unwrap());
            }
            if proved {
                record_coupled_closure(
                    &exact_record(&identity).unwrap(),
                    CoupledClosure::ProcessClosed,
                )
                .unwrap();
            }
            attempts.push(identity);
            claim.lease.retain_on_drop();
            drop(claim);
            drop(ticket);
        }
        for (agent, reserve) in [
            ("detached-waiter", false),
            ("uncertain-reservation", true),
            ("interrupted-fence", false),
        ] {
            let (admission, identity) = fixture_admission(agent, home.path());
            let mut ticket =
                ResourceTicket::enroll(host.clone(), &admission, home.path().to_owned(), None)
                    .unwrap();
            CoupledDispatch::prepare(identity.clone()).unwrap();
            if reserve {
                ticket.reserve(|| false).await.unwrap();
            }
            if agent == "interrupted-fence" {
                assert!(cancel_coupled_prepared(&exact_record(&identity).unwrap()).unwrap());
            }
            drop(ticket);
            attempts.push(identity);
        }
        drop(host);
        drop(state);

        let restarted = AppState::new();
        let host = restarted.resource_admission_host().await.unwrap();
        let closed = exact_record(&attempts[0]).unwrap();
        let held = exact_record(&attempts[1]).unwrap();
        assert_eq!(
            host.entry(&closed.identity.capacity_key)
                .unwrap()
                .unwrap()
                .state,
            AdmissionState::Completed
        );
        reconcile(&host, &closed).unwrap();
        reconcile(&host, &closed).unwrap();
        assert!(reconcile(&host, &held).is_err());
        assert!(exact_record(&closed.identity).unwrap().released);
        assert!(!exact_record(&held.identity).unwrap().released);
        let before_effect = exact_record(&attempts[2]).unwrap();
        assert_eq!(before_effect.effect, DispatchEffect::Fenced);
        assert_eq!(before_effect.closure, Some(CoupledClosure::NoChild));
        assert!(before_effect.released);
        assert_eq!(
            host.entry(&before_effect.identity.capacity_key)
                .unwrap()
                .unwrap()
                .closure,
            Some(CapacityClosure::NoProcess)
        );
        let waiter = exact_record(&attempts[3]).unwrap();
        assert!(waiter.released);
        assert_eq!(waiter.effect, DispatchEffect::Fenced);
        assert_eq!(waiter.closure, Some(CoupledClosure::NoResource));
        assert_eq!(
            host.entry(&waiter.identity.capacity_key)
                .unwrap()
                .unwrap()
                .state,
            AdmissionState::Pending
        );
        let (request, _) = fixture_admission("detached-waiter", home.path());
        let mut reattached =
            ResourceTicket::reattach(host.clone(), &request, home.path().to_owned(), None).unwrap();
        let mut retry = waiter.identity.clone();
        retry.attempt_id = "replacement-waiter-attempt".into();
        retry.owner_incarnation = crate::commands::agent::host_incarnation();
        CoupledDispatch::prepare(retry).unwrap();
        reattached.reserve(|| false).await.unwrap();

        let uncertain = exact_record(&attempts[4]).unwrap();
        assert!(!uncertain.released);
        assert_eq!(uncertain.effect, DispatchEffect::Prepared);
        assert!(uncertain.closure.is_none());
        let fenced = exact_record(&attempts[5]).unwrap();
        assert_eq!(fenced.closure, Some(CoupledClosure::NoResource));
        assert!(fenced.released);
        let leases = wardian_core::conversation_lease::load_leases_checked().unwrap();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].agent_id, "held");
        assert_eq!(
            host.entry(&held.identity.capacity_key)
                .unwrap()
                .unwrap()
                .state,
            AdmissionState::Unknown
        );
    }
}

//! Host-side ownership of a registered provider dispatch.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use wardian_core::agent_lifecycle_intent::{
    load_agent_lifecycle_intent, registered_start_revision,
};
use wardian_core::agent_replacement::AgentRosterBarrier;
use wardian_core::automation_execution_lock::HeadlessExecutionGuard;
#[cfg(test)]
use wardian_core::conversation_lease::ConversationLease;
use wardian_core::conversation_lease::ConversationLeaseOwner;
#[cfg(test)]
use wardian_core::db::registered_dispatch::StandaloneDispatch;
use wardian_core::db::registered_dispatch::{DispatchClosure, DispatchStopState};
use wardian_core::models::AgentConfig;

use super::{admission::AgentAdmission, native_broker::NativeDeliveryBroker};
use crate::manager::HeadlessRunError;
use crate::state::{ActiveAgent, AppState};

pub(crate) mod capacity;
use capacity::CoupledOwner;

#[derive(Clone)]
pub(crate) struct RegisteredProcessStart {
    agents: Arc<tokio::sync::Mutex<HashMap<String, ActiveAgent>>>,
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    broker: Arc<NativeDeliveryBroker>,
    config_identity: Arc<Mutex<AgentConfig>>,
    prepared: AgentConfig,
    revision: Option<i64>,
    launch: RegisteredLaunch,
    client_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    controller: Option<Arc<crate::control::automation_reservation::ControllerDispatch>>,
    pub(crate) ownership: Arc<RegisteredProcessOwnership>,
}

/// The original roster incarnation and durable lifecycle authority for one
/// registered launch. Capture before dropping the route's lifecycle gate.
#[derive(Clone)]
pub(crate) struct RegisteredStartTarget {
    pub(crate) config: Arc<Mutex<AgentConfig>>,
    pub(crate) revision: Result<Option<i64>, String>,
}

impl RegisteredStartTarget {
    pub(crate) fn capture(agent_id: &str, config: Arc<Mutex<AgentConfig>>) -> Self {
        Self {
            config,
            revision: registered_start_revision(agent_id).map_err(|error| error.to_string()),
        }
    }
}

/// The lifecycle exclusion must live through effect and supervisor handoff.
/// A caller cannot begin effect with only a prepared request.
pub(crate) struct RegisteredSpawnGuard<'a> {
    start: &'a RegisteredProcessStart,
    _lifecycle: tokio::sync::OwnedMutexGuard<()>,
}

/// Keep the live config and grant pinned through synchronous child handoff.
/// Saved roster changes are fenced by the lifetime of the roster barrier.
pub(crate) struct ControllerSpawnPermit<'a> {
    config: MutexGuard<'a, AgentConfig>,
    authority: wardian_core::controllers::ControllerCommitAuthority,
}

impl ControllerSpawnPermit<'_> {
    pub(crate) fn is_current(&self) -> bool {
        self.authority
            .principal
            .authorize(
                wardian_core::controllers::ControllerScope::AutomationLaunch,
                Some(&self.config.session_id),
            )
            .is_ok()
    }
}

#[derive(Clone, Copy)]
enum RegisteredLaunch {
    ExplicitDelivery,
    Automation,
}

/// Shared by the preparing caller and the exact child supervisor. Losing a
/// caller cannot free ownership while the child might still hold it.
pub(crate) struct RegisteredProcessOwnership {
    dispatch: RegisteredDispatch,
    agent_id: String,
    revision: Option<i64>,
    _workspace: HeadlessExecutionGuard,
}

enum RegisteredDispatch {
    #[cfg(test)]
    Standalone(Box<StandaloneFixture>),
    Coupled(Box<CoupledOwner>),
}

#[cfg(test)]
struct StandaloneFixture {
    dispatch: StandaloneDispatch,
    lease: ConversationLease,
}

impl RegisteredDispatch {
    fn pause_stop_state(&self) -> Result<DispatchStopState, String> {
        match self {
            #[cfg(test)]
            Self::Standalone(fixture) => fixture.dispatch.pause_stop_state(),
            Self::Coupled(owner) => owner.stop_state(),
        }
    }

    fn begin_effect(&self, permitted: impl FnOnce() -> bool) -> Result<bool, String> {
        match self {
            #[cfg(test)]
            Self::Standalone(fixture) => {
                if !permitted() {
                    return Ok(false);
                }
                fixture
                    .dispatch
                    .begin_effect(&fixture.lease, &chrono::Utc::now().to_rfc3339())
            }
            Self::Coupled(owner) => owner.begin_effect(permitted),
        }
    }

    fn record_closure(&self, closure: DispatchClosure) -> Result<(), String> {
        match self {
            #[cfg(test)]
            Self::Standalone(fixture) => fixture.dispatch.record_closure(closure),
            Self::Coupled(owner) => owner.record_closure(closure),
        }
    }
}

impl std::fmt::Debug for RegisteredProcessOwnership {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RegisteredProcessOwnership")
    }
}

impl RegisteredProcessOwnership {
    pub(crate) fn validate_lifecycle(&self) -> Result<(), HeadlessRunError> {
        require_current_revision(&self.agent_id, self.revision)
    }

    pub(crate) fn validate_write(&self) -> Result<(), HeadlessRunError> {
        self.validate_lifecycle()?;
        match self
            .dispatch
            .pause_stop_state()
            .map_err(HeadlessRunError::definite)?
        {
            DispatchStopState::Open => Ok(()),
            DispatchStopState::Requested => Err(HeadlessRunError::cancelled(
                "Registered process stopped before provider write",
            )),
            DispatchStopState::Closed => Err(HeadlessRunError::definite(
                "Registered process no longer owns provider writes",
            )),
        }
    }

    /// Publish an initialized owner's binding without taking the lifecycle
    /// mutex from inside the native owner gate.
    pub(crate) fn publish_native_binding(
        &self,
        binding: &wardian_core::native_transport::NativeSessionBinding,
    ) -> Result<(), HeadlessRunError> {
        if binding.target_agent_id != self.agent_id {
            return Err(HeadlessRunError::definite(
                "Native binding does not match its registered owner",
            ));
        }
        let published =
            wardian_core::db::upsert_registered_native_session_binding(binding, self.revision)
                .map_err(|error| HeadlessRunError::definite(error.to_string()))?;
        if !published {
            return Err(HeadlessRunError::cancelled(
                "Registered agent lifecycle changed before native binding",
            ));
        }
        Ok(())
    }

    /// A failed read gives no authority to keep a registered process running.
    /// A completed attempt lets a detached stop observer retire naturally.
    pub(crate) async fn wait_for_stop(&self) -> Result<bool, String> {
        loop {
            match self.dispatch.pause_stop_state()? {
                DispatchStopState::Closed => return Ok(false),
                DispatchStopState::Requested => return Ok(true),
                DispatchStopState::Open => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
    }

    pub(crate) fn record_closure(&self, proof: DispatchClosure) -> Result<(), HeadlessRunError> {
        self.dispatch
            .record_closure(proof)
            .map_err(HeadlessRunError::uncertain)
    }

    /// Record positive provider evidence independently of process closure.
    pub(crate) fn record_provider_acceptance(&self) -> Result<(), HeadlessRunError> {
        match &self.dispatch {
            #[cfg(test)]
            RegisteredDispatch::Standalone(_) => Ok(()),
            RegisteredDispatch::Coupled(owner) => owner
                .record_acceptance()
                .map_err(HeadlessRunError::uncertain),
        }
    }

    /// Information sent through a retained owner has its own interaction and
    /// cannot supply acceptance for the original queued message.
    pub(crate) fn record_acceptance_for_interaction(
        &self,
        interaction_id: &str,
    ) -> Result<(), HeadlessRunError> {
        match &self.dispatch {
            RegisteredDispatch::Coupled(owner) if owner.interaction_id() == interaction_id => {
                self.record_provider_acceptance()
            }
            _ => Ok(()),
        }
    }

    /// The exact result has been published and cannot need the retained lease.
    pub(crate) fn finish_publication(&self) {
        match &self.dispatch {
            #[cfg(test)]
            RegisteredDispatch::Standalone(_) => {}
            RegisteredDispatch::Coupled(owner) => owner.finish_publication(),
        }
    }

    /// A setup or process supervisor may exit after proving physical closure.
    /// Transfer that exact evidence to a short accounting retry on failure.
    pub(crate) fn record_closure_and_retry(
        self: &Arc<Self>,
        proof: DispatchClosure,
    ) -> Result<(), HeadlessRunError> {
        let result = self.record_closure(proof);
        if result.is_err() && matches!(&self.dispatch, RegisteredDispatch::Coupled(_)) {
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let owner = self.clone();
                runtime.spawn(async move {
                    let mut delay = std::time::Duration::from_millis(250);
                    for _ in 0..8 {
                        tokio::time::sleep(delay).await;
                        if owner.record_closure(proof).is_ok() {
                            return;
                        }
                        delay = delay
                            .saturating_mul(2)
                            .min(std::time::Duration::from_secs(5));
                    }
                    crate::utils::logging::log_debug(
                        "[delivery] Registered capacity still awaits closure reconciliation",
                    );
                });
            }
        }
        result
    }
}

#[cfg(test)]
impl Drop for RegisteredProcessOwnership {
    fn drop(&mut self) {
        if let RegisteredDispatch::Standalone(fixture) = &self.dispatch {
            if let Err(error) = fixture.dispatch.cancel_prepared() {
                crate::utils::logging::log_debug(&format!(
                    "[delivery] Registered dispatch ownership remains fenced: {error}"
                ));
            }
        }
    }
}

fn require_current_revision(agent_id: &str, expected: Option<i64>) -> Result<(), HeadlessRunError> {
    let record = load_agent_lifecycle_intent(agent_id)
        .map_err(|error| HeadlessRunError::definite(error.to_string()))?;
    if record.map(|record| record.revision) != expected
        || record.is_some_and(|record| !record.permits_regular_activation())
    {
        return Err(HeadlessRunError::cancelled(
            "Registered agent lifecycle changed before provider effect",
        ));
    }
    Ok(())
}

impl RegisteredProcessStart {
    fn from_coupled(
        state: &AppState,
        config_identity: Arc<Mutex<AgentConfig>>,
        prepared: &AgentConfig,
        revision: Option<i64>,
        lifecycle: Arc<tokio::sync::Mutex<()>>,
        workspace: HeadlessExecutionGuard,
        owner: CoupledOwner,
    ) -> Result<Self, HeadlessRunError> {
        let launch = match owner.lease().owner().owner_kind.as_str() {
            "message_delivery" => RegisteredLaunch::ExplicitDelivery,
            "automation_run" => RegisteredLaunch::Automation,
            _ => {
                return Err(HeadlessRunError::definite(
                    "Unrecognized registered launch authority",
                ))
            }
        };
        Ok(Self {
            agents: state.agents.clone(),
            lifecycle,
            broker: state.native_delivery.clone(),
            config_identity,
            prepared: prepared.clone(),
            revision,
            launch,
            client_authority: None,
            controller: None,
            ownership: Arc::new(RegisteredProcessOwnership {
                dispatch: RegisteredDispatch::Coupled(Box::new(owner)),
                agent_id: prepared.session_id.clone(),
                revision,
                _workspace: workspace,
            }),
        })
    }

    pub(crate) fn coupled_attempt_id(&self) -> Option<&str> {
        match &self.ownership.dispatch {
            #[cfg(test)]
            RegisteredDispatch::Standalone(_) => None,
            RegisteredDispatch::Coupled(owner) => Some(owner.attempt_id()),
        }
    }

    pub(crate) fn coupled_lease_owner(&self) -> Option<&ConversationLeaseOwner> {
        match &self.ownership.dispatch {
            #[cfg(test)]
            RegisteredDispatch::Standalone(_) => None,
            RegisteredDispatch::Coupled(owner) => Some(owner.lease().owner()),
        }
    }

    pub(crate) fn coupled_matches(
        &self,
        interaction_id: &str,
        config: &AgentConfig,
        lease: &ConversationLeaseOwner,
    ) -> bool {
        matches!(&self.ownership.dispatch, RegisteredDispatch::Coupled(owner)
            if owner.interaction_id() == interaction_id
                && owner.lease().owner() == lease
                && serde_json::to_value(&self.prepared).ok().zip(serde_json::to_value(config).ok())
                    .is_some_and(|(prepared, current)| prepared == current))
    }

    pub(crate) fn with_controller_dispatch(
        mut self,
        controller: Option<Arc<crate::control::automation_reservation::ControllerDispatch>>,
    ) -> Self {
        self.controller = controller;
        self
    }

    /// Acquire under the existing lifecycle guard, in the same order as
    /// owner roster revalidation. Ordinary registered launches do not take
    /// this additional fence.
    pub(crate) async fn hold_controller_roster(
        &self,
    ) -> Result<Option<AgentRosterBarrier>, HeadlessRunError> {
        if self.controller.is_none() {
            return Ok(None);
        }
        crate::manager::roster_io::acquire_roster_barrier_with_timeout(Duration::from_secs(2))
            .await
            .map(Some)
            .map_err(HeadlessRunError::definite)
    }

    pub(crate) fn acquire_controller_authority<'a>(
        &'a self,
        roster: Option<&'a AgentRosterBarrier>,
    ) -> Result<Option<ControllerSpawnPermit<'a>>, HeadlessRunError> {
        let Some(controller) = &self.controller else {
            return Ok(None);
        };
        roster.ok_or_else(|| HeadlessRunError::definite("Owner roster guard is unavailable"))?;
        // Watchers update the live config before acquiring the save barrier.
        // Hold its mutex too so neither half of publication can cross spawn.
        let config = self
            .config_identity
            .try_lock()
            .map_err(|_| HeadlessRunError::definite("Registered agent config is unavailable"))?;
        let snapshot = serde_json::to_value(&self.prepared)
            .map_err(|error| HeadlessRunError::definite(error.to_string()))?;
        let current = serde_json::to_value(&*config)
            .map_err(|error| HeadlessRunError::definite(error.to_string()))?;
        if snapshot != current {
            return Err(HeadlessRunError::definite(
                "Registered agent config changed",
            ));
        }
        let authority = controller
            .authorize_spawn(&config)
            .map_err(HeadlessRunError::definite)?;
        Ok(Some(ControllerSpawnPermit { config, authority }))
    }

    pub(crate) fn with_client_authority(
        mut self,
        authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    ) -> Self {
        self.client_authority = authority;
        self
    }

    pub(crate) async fn acquire_client_authority(
        &self,
    ) -> Result<Option<crate::remote::client_messages::ClientSendAuthorityPermit>, &'static str>
    {
        match &self.client_authority {
            Some(authority) => authority.acquire().await.map(Some),
            None => Ok(None),
        }
    }

    /// Check the same registered incarnation and launch settings under the
    /// exclusion used by lifecycle mutations. Hold the returned guard only
    /// through durable effect admission and transfer to the child supervisor.
    pub(crate) async fn lock_for_spawn(
        &self,
        outside_native_broker: bool,
    ) -> Result<RegisteredSpawnGuard<'_>, HeadlessRunError> {
        let Ok(guard) = self.lifecycle.clone().try_lock_owned() else {
            require_current_revision(&self.prepared.session_id, self.revision)?;
            return Err(HeadlessRunError::definite(
                "Registered agent lifecycle is busy",
            ));
        };
        require_current_revision(&self.prepared.session_id, self.revision)?;
        if outside_native_broker
            && (self.prepared.is_off || matches!(self.launch, RegisteredLaunch::ExplicitDelivery))
            && self
                .broker
                .has_agent_owner(&self.prepared.session_id)
                .await
                .map_err(HeadlessRunError::definite)?
        {
            return Err(HeadlessRunError::definite(
                "A native owner still holds the saved agent",
            ));
        }
        let agents = self.agents.lock().await;
        let agent = agents
            .get(&self.prepared.session_id)
            .filter(|agent| Arc::ptr_eq(&agent.config, &self.config_identity))
            .ok_or_else(|| HeadlessRunError::definite("Registered agent was replaced"))?;
        let current = agent
            .config
            .lock()
            .map_err(|_| HeadlessRunError::definite("Registered agent config is unavailable"))?;
        let snapshot = serde_json::to_value(&self.prepared).map_err(|error| {
            HeadlessRunError::definite(format!("Could not read prepared launch settings: {error}"))
        })?;
        let current_snapshot = serde_json::to_value(&*current).map_err(|error| {
            HeadlessRunError::definite(format!(
                "Could not read registered launch settings: {error}"
            ))
        })?;
        let status = agent
            .current_status
            .lock()
            .map_err(|_| HeadlessRunError::definite("Registered agent status is unavailable"))?;
        let status = wardian_core::identity::normalize_status(&status);
        let admission = AgentAdmission::decide(&status, false, false);
        // The already admitted explicit route may target an observed Off
        // agent. An automation selecting a live agent may only start its
        // separate fresh process while that agent still has a live status.
        let eligible = current.is_off
            || match self.launch {
                RegisteredLaunch::ExplicitDelivery => admission == AgentAdmission::Dormant,
                RegisteredLaunch::Automation => {
                    matches!(admission, AgentAdmission::Ready | AgentAdmission::Busy)
                }
            };
        if current_snapshot != snapshot || admission == AgentAdmission::Failed || !eligible {
            return Err(HeadlessRunError::definite(
                "Registered identity, settings or readiness changed before launch",
            ));
        }
        Ok(RegisteredSpawnGuard {
            start: self,
            _lifecycle: guard,
        })
    }
}

impl RegisteredSpawnGuard<'_> {
    pub(crate) fn begin_effect(&self) -> Result<(), HeadlessRunError> {
        self.begin_effect_if(|| true)
    }

    pub(crate) fn begin_effect_if(
        &self,
        permitted: impl FnOnce() -> bool,
    ) -> Result<(), HeadlessRunError> {
        require_current_revision(&self.start.prepared.session_id, self.start.revision)?;
        if self
            .start
            .ownership
            .dispatch
            .begin_effect(permitted)
            .map_err(HeadlessRunError::uncertain)?
        {
            Ok(())
        } else {
            Err(HeadlessRunError::cancelled(
                "Registered dispatch was fenced before provider effect",
            ))
        }
    }
}

/// If a Codex operation is dropped, continue exact-generation shutdown under
/// the retained acquisition. The owner records closure after joining its job.
pub(crate) struct CodexDispatchCleanup {
    owner: Option<CodexDispatchOwner>,
}

struct CodexDispatchOwner {
    broker: Arc<NativeDeliveryBroker>,
    agent_id: String,
    generation: u64,
    _ownership: Arc<RegisteredProcessOwnership>,
}

impl CodexDispatchCleanup {
    pub(crate) fn new(
        broker: Arc<NativeDeliveryBroker>,
        agent_id: String,
        generation: u64,
        ownership: Arc<RegisteredProcessOwnership>,
    ) -> Self {
        Self {
            owner: Some(CodexDispatchOwner {
                broker,
                agent_id,
                generation,
                _ownership: ownership,
            }),
        }
    }

    pub(crate) fn joined(&mut self) {
        self.owner.take();
    }
}

impl Drop for CodexDispatchCleanup {
    fn drop(&mut self) {
        if let (Some(owner), Ok(runtime)) =
            (self.owner.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(async move {
                while owner
                    .broker
                    .dispose_codex_generation(&owner.agent_id, owner.generation)
                    .await
                    .is_err()
                {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            });
        }
    }
}

#[cfg(test)]
mod test_support {
    use super::*;
    use wardian_core::automation_execution_lock::acquire_headless_execution_guard;
    use wardian_core::conversation_lease::load_leases_checked;

    impl RegisteredProcessStart {
        pub(crate) async fn prepare(
            state: &AppState,
            target: RegisteredStartTarget,
            prepared: &AgentConfig,
            owner: &ConversationLeaseOwner,
            attempt_id: String,
            interaction_id: &str,
        ) -> Result<Self, HeadlessRunError> {
            let revision = target.revision.map_err(HeadlessRunError::definite)?;
            require_current_revision(&prepared.session_id, revision)?;
            let workspace =
                acquire_headless_execution_guard().map_err(HeadlessRunError::definite)?;
            let lease = load_leases_checked()
                .map_err(HeadlessRunError::definite)?
                .into_iter()
                .find(|lease| {
                    lease.owner() == *owner
                        && lease.agent_id == prepared.session_id
                        && lease.provider == prepared.provider
                        && (lease.resume_session.is_empty()
                            || prepared.resume_session.as_deref().map(str::trim)
                                == Some(lease.resume_session.as_str()))
                })
                .ok_or_else(|| {
                    HeadlessRunError::definite("Exact registered lease is unavailable")
                })?;
            let launch = match lease.owner_kind.as_str() {
                "message_delivery" => RegisteredLaunch::ExplicitDelivery,
                "automation_run" => RegisteredLaunch::Automation,
                _ => {
                    return Err(HeadlessRunError::definite(
                        "Unrecognized registered launch authority",
                    ))
                }
            };
            let dispatch = StandaloneDispatch::prepare(
                attempt_id,
                interaction_id,
                &lease,
                crate::commands::agent::host_incarnation(),
                revision,
            )
            .map_err(HeadlessRunError::uncertain)?;
            Ok(Self {
                agents: state.agents.clone(),
                lifecycle: state.agent_lifecycle_lock_for(&prepared.session_id).await,
                broker: state.native_delivery.clone(),
                config_identity: target.config,
                prepared: prepared.clone(),
                revision,
                launch,
                client_authority: None,
                controller: None,
                ownership: Arc::new(RegisteredProcessOwnership {
                    dispatch: RegisteredDispatch::Standalone(Box::new(StandaloneFixture {
                        dispatch,
                        lease,
                    })),
                    agent_id: prepared.session_id.clone(),
                    revision,
                    _workspace: workspace,
                }),
            })
        }
    }
}

//! Host-side ownership of a standalone provider dispatch.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use wardian_core::agent_lifecycle_intent::{
    load_agent_lifecycle_intent, registered_start_revision,
};
use wardian_core::automation_execution_lock::{
    acquire_headless_execution_guard, HeadlessExecutionGuard,
};
use wardian_core::conversation_lease::{load_leases_checked, ConversationLeaseOwner};
use wardian_core::db::registered_dispatch::{
    DispatchClosure, DispatchStopState, StandaloneDispatch,
};
use wardian_core::models::AgentConfig;

use super::{admission::AgentAdmission, native_broker::NativeDeliveryBroker};
use crate::manager::HeadlessRunError;
use crate::state::{ActiveAgent, AppState};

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

#[derive(Clone, Copy)]
enum RegisteredLaunch {
    ExplicitDelivery,
    Automation,
}

/// Shared by the preparing caller and the exact child supervisor. Losing a
/// caller cannot free ownership while the child might still hold it.
pub(crate) struct RegisteredProcessOwnership {
    dispatch: StandaloneDispatch,
    agent_id: String,
    revision: Option<i64>,
    _workspace: HeadlessExecutionGuard,
}

impl std::fmt::Debug for RegisteredProcessOwnership {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RegisteredProcessOwnership")
    }
}

impl RegisteredProcessOwnership {
    pub(crate) fn validate_write(&self) -> Result<(), HeadlessRunError> {
        require_current_revision(&self.agent_id, self.revision)?;
        match self
            .dispatch
            .pause_stop_state()
            .map_err(HeadlessRunError::definite)?
        {
            DispatchStopState::Open => Ok(()),
            DispatchStopState::Requested => Err(HeadlessRunError::cancelled(
                "Registered process stopped for Pause before provider write",
            )),
            DispatchStopState::Closed => Err(HeadlessRunError::definite(
                "Registered process no longer owns provider writes",
            )),
        }
    }

    /// A failed read gives no authority to keep a registered process running.
    /// A completed attempt lets a detached stop observer retire naturally.
    pub(crate) async fn wait_for_pause_stop(&self) -> bool {
        loop {
            match self.dispatch.pause_stop_state() {
                Ok(DispatchStopState::Closed) => return false,
                Ok(DispatchStopState::Requested) | Err(_) => return true,
                Ok(DispatchStopState::Open) => {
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
}

impl Drop for RegisteredProcessOwnership {
    fn drop(&mut self) {
        if let Err(error) = self.dispatch.cancel_prepared() {
            crate::utils::logging::log_debug(&format!(
                "[delivery] Registered dispatch ownership remains fenced: {error}"
            ));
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
        let workspace = acquire_headless_execution_guard().map_err(HeadlessRunError::definite)?;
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
            .ok_or_else(|| HeadlessRunError::definite("Exact registered lease is unavailable"))?;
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
            lease,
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
            ownership: Arc::new(RegisteredProcessOwnership {
                dispatch,
                agent_id: prepared.session_id.clone(),
                revision,
                _workspace: workspace,
            }),
        })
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
        require_current_revision(&self.start.prepared.session_id, self.start.revision)?;
        if self
            .start
            .ownership
            .dispatch
            .begin_effect(&chrono::Utc::now().to_rfc3339())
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

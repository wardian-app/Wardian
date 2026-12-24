//! Host-side ownership of a standalone provider dispatch.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use wardian_core::automation_execution_lock::{
    acquire_headless_execution_guard, HeadlessExecutionGuard,
};
use wardian_core::conversation_lease::{load_leases_checked, ConversationLeaseOwner};
use wardian_core::db::registered_dispatch::{DispatchClosure, StandaloneDispatch};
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
    launch: RegisteredLaunch,
    client_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    pub(crate) ownership: Arc<RegisteredProcessOwnership>,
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
    _workspace: HeadlessExecutionGuard,
}

impl std::fmt::Debug for RegisteredProcessOwnership {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RegisteredProcessOwnership")
    }
}

impl RegisteredProcessOwnership {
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

impl RegisteredProcessStart {
    pub(crate) async fn prepare(
        state: &AppState,
        config_identity: Arc<Mutex<AgentConfig>>,
        prepared: &AgentConfig,
        owner: &ConversationLeaseOwner,
        attempt_id: String,
        interaction_id: &str,
    ) -> Result<Self, HeadlessRunError> {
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
        let dispatch = StandaloneDispatch::prepare(attempt_id, interaction_id, lease)
            .map_err(HeadlessRunError::uncertain)?;
        Ok(Self {
            agents: state.agents.clone(),
            lifecycle: state.agent_lifecycle_lock_for(&prepared.session_id).await,
            broker: state.native_delivery.clone(),
            config_identity,
            prepared: prepared.clone(),
            launch,
            client_authority: None,
            ownership: Arc::new(RegisteredProcessOwnership {
                dispatch,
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
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, HeadlessRunError> {
        let guard = self
            .lifecycle
            .clone()
            .try_lock_owned()
            .map_err(|_| HeadlessRunError::definite("Registered agent lifecycle is busy"))?;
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
        Ok(guard)
    }

    pub(crate) fn begin_effect(&self) -> Result<(), HeadlessRunError> {
        if self
            .ownership
            .dispatch
            .begin_effect(&chrono::Utc::now().to_rfc3339())
            .map_err(HeadlessRunError::uncertain)?
        {
            Ok(())
        } else {
            Err(HeadlessRunError::uncertain(
                "Registered dispatch no longer owns provider effect",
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

//! Bind a live automation visit to the registered conversation seen at selection.
use super::{
    delivery_target_admission, delivery_target_info, provider_input_has_known_not_ready_state,
};
use crate::delivery::admission::AgentAdmission;
use crate::state::AppState;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use wardian_core::models::AgentConfig;

type LiveRoster = tokio::sync::Mutex<std::collections::HashMap<String, crate::state::ActiveAgent>>;

/// Keep the exact recipient and generation pinned until the worker has
/// handed the request to its sink. Never carry these into turn observation.
pub(crate) struct LiveWritePermit {
    _lifecycle: Option<tokio::sync::OwnedMutexGuard<()>>,
    _generation: Option<tokio::sync::OwnedMutexGuard<Option<u64>>>,
}

/// Identity observed with a live route. A reused session ID must not
/// transfer a pending automation to another conversation or incarnation.
#[derive(Clone, Debug)]
pub(crate) struct LiveConversation {
    recipient: String,
    roster: Weak<LiveRoster>,
    config: Weak<Mutex<AgentConfig>>,
    pub(crate) revision: Result<Option<i64>, String>,
    runtime_generation: Option<u64>,
    status: Weak<Mutex<String>>,
    generation_cell: Weak<tokio::sync::Mutex<Option<u64>>>,
    lifecycle: Weak<tokio::sync::Mutex<()>>,
    provider: String,
    conversation: Option<String>,
    pub(crate) generation: Option<u64>,
}

impl LiveConversation {
    /// The provider can publish a new conversation ID while the live
    /// incarnation persists. Keep the accepted identity stable through insert.
    pub(crate) fn lock_current<'a>(
        &self,
        config: &'a Arc<Mutex<AgentConfig>>,
    ) -> Result<Option<MutexGuard<'a, AgentConfig>>, &'static str> {
        let guard = match config.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => return Err("agent config lock poisoned"),
        };
        if !self.config.ptr_eq(&Arc::downgrade(config))
            || guard.is_off
            || guard.provider != self.provider
            || guard.resume_session != self.conversation
        {
            return Err("Agent conversation changed before live automation admission");
        }
        Ok(Some(guard))
    }

    /// Recheck the selected registration and conversation on the worker's
    /// final permit check. Never wait for the roster or configuration while
    /// holding delivery authority. Contention grants no write permission.
    pub(crate) fn current(&self) -> Result<bool, &'static str> {
        let changed = "Agent conversation changed before live automation handoff";
        let roster = self.roster.upgrade().ok_or(changed)?;
        let config = {
            let Ok(agents) = roster.try_lock() else {
                return Ok(false);
            };
            let agent = agents.get(&self.recipient).ok_or(changed)?;
            if agent.runtime_generation != self.runtime_generation
                || !self.status.ptr_eq(&Arc::downgrade(&agent.current_status))
            {
                return Err(changed);
            }
            agent.config.clone()
        };
        let current = self.lock_current(&config)?.is_some();
        Ok(current)
    }

    pub(crate) fn lifecycle_current(&self) -> bool {
        self.revision.is_ok()
            && wardian_core::agent_lifecycle_intent::registered_start_revision(&self.recipient)
                .is_ok_and(|revision| Ok(revision) == self.revision)
    }

    /// Native workers release the dispatcher's lifecycle guard before RPC.
    /// Reacquire at the last admission point. Never wait behind Pause, which
    /// can itself be draining this worker. The surface path still owns its guard.
    pub(crate) fn acquire_write(
        &self,
        detached: bool,
        fenced_generation: Option<u64>,
    ) -> Result<LiveWritePermit, &'static str> {
        let closed = "automation_task_closed";
        let busy = "automation_task_contended";
        let lifecycle = if detached {
            Some(
                self.lifecycle
                    .upgrade()
                    .ok_or(closed)?
                    .try_lock_owned()
                    .map_err(|_| busy)?,
            )
        } else {
            None
        };
        let cell = self.generation_cell.upgrade().ok_or(closed)?;
        let generation = if let Some(held) = fenced_generation {
            if Some(held) != self.generation {
                return Err(closed);
            }
            None
        } else {
            let guard = cell.try_lock_owned().map_err(|_| busy)?;
            if *guard != self.generation {
                return Err(closed);
            }
            Some(guard)
        };
        if !self.lifecycle_current() {
            return Err(closed);
        }
        if !self.current().map_err(|_| closed)? {
            return Err(busy);
        }
        Ok(LiveWritePermit {
            _lifecycle: lifecycle,
            _generation: generation,
        })
    }

    pub(crate) fn matches(&self, current: &Self) -> bool {
        self.recipient == current.recipient
            && self.roster.ptr_eq(&current.roster)
            && self.config.ptr_eq(&current.config)
            && self.runtime_generation == current.runtime_generation
            && self.status.ptr_eq(&current.status)
            && self.generation_cell.ptr_eq(&current.generation_cell)
            && self.lifecycle.ptr_eq(&current.lifecycle)
            && self.revision.is_ok()
            && self.revision == current.revision
            && self.provider == current.provider
            && self.conversation == current.conversation
            && self.generation == current.generation
    }
}

/// Observe the same admission inputs used by direct delivery. Execution
/// callers revalidate under the relevant lifecycle or conversation owner.
pub(crate) async fn registered_agent_admission(
    state: &AppState,
    session_id: &str,
) -> Result<(AgentAdmission, LiveConversation), String> {
    let generation_cell = state
        .interactions
        .provider_generation_cell(session_id, true)
        .await
        .ok_or("Missing provider generation")?;
    let generation = *generation_cell.lock().await;
    let lifecycle = state.agent_lifecycle_lock_for(session_id).await;
    let info = delivery_target_info(state, session_id)
        .await
        .map_err(|error| error.message)?;
    let admission = delivery_target_admission(
        &info,
        provider_input_has_known_not_ready_state(state, session_id).await,
    );
    Ok((
        admission,
        LiveConversation {
            recipient: session_id.to_owned(),
            roster: Arc::downgrade(&state.agents),
            config: Arc::downgrade(&info.config_identity),
            revision: info.lifecycle_revision,
            runtime_generation: info.runtime_generation,
            status: Arc::downgrade(&info.status_identity),
            generation_cell: Arc::downgrade(&generation_cell),
            lifecycle: Arc::downgrade(&lifecycle),
            provider: info.provider,
            conversation: info.resume_session,
            generation,
        },
    ))
}

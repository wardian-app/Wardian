//! Per-agent lifecycle exclusion and awaited native-owner shutdown.
use crate::state::AppState;

/// Worktree mutation has committed before reset begins. The reset may fail at
/// any stage, so describe the saved assignment without asserting runtime state.
pub(super) fn worktree_reset_error(error: String) -> String {
    format!("Workspace assignment was saved, but the session reset did not complete: {error}")
}

/// Explain a durable conflict without implying that missing exit evidence can
/// be reconstructed by retrying an old, unbound hold.
pub(super) fn lease_conflict_message(
    name: &str,
    operation: &str,
    conflict: &wardian_core::conversation_lease::ConversationLease,
) -> String {
    let recovery = if conflict.mode == "uncertain_previous_provider" {
        "; exact old-provider exit evidence is unavailable for online release; retain this hold until verified recovery"
    } else {
        ""
    };
    format!(
        "cannot {operation} agent {name} while its saved conversation is in use by {} {} ({}){recovery}",
        conflict.owner_kind, conflict.owner_id, conflict.mode
    )
}

/// Retry only a stop already bound to retained handles before ordinary lease
/// acquisition. Persisted legacy holds without that binding remain untouched.
pub(super) async fn recover_prior_hold_for_config(
    config: &wardian_core::models::AgentConfig,
) -> Result<(), String> {
    if config.provider == "codex" {
        let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
        crate::manager::codex_stop::recover_prior_hold(&home, &config.session_id).await?;
    }
    Ok(())
}

/// Fence the previous conversation before stop. Only a later verified runtime
/// receipt or explicit recovery may release this exact hold acquisition.
pub(super) fn hold_previous_provider_before_rotation(
    agent: &crate::state::ActiveAgent,
    lease: &wardian_core::conversation_lease::PersistedConversationLeaseGuard,
) -> Result<Option<wardian_core::conversation_lease::ConversationLeaseOwner>, String> {
    let config = agent.config.lock().unwrap().clone();
    let Some(previous_session) = config
        .resume_session
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Ok(None);
    };
    if !super::agent_has_running_process(agent) {
        return Ok(None);
    }
    let owner = wardian_core::conversation_lease::hold_previous_provider_session_persisted(
        lease.owner(),
        &config.session_id,
        &config.provider,
        previous_session,
        &chrono::Utc::now().to_rfc3339(),
    )?;
    crate::manager::log_debug(&format!(
        "[WARDIAN] Prior provider session held pending verified exit for {}: acquisition {}",
        config.session_id, owner.acquisition_id
    ));
    Ok(Some(owner))
}

#[cfg(test)]
#[path = "agent/lifecycle_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "agent/rename_tests.rs"]
mod rename_tests;

#[cfg(test)]
#[path = "agent/roster_io_tests.rs"]
mod roster_io_tests;

#[cfg(test)]
#[path = "agent/removal_persistence_tests.rs"]
mod removal_persistence_tests;

#[cfg(test)]
use crate::manager::roster_io::ROSTER_BARRIER_ATTEMPT as RENAME_ROSTER_ATTEMPT;

pub(super) fn fresh_provider_session_for_initial_capture(
    config: &wardian_core::models::AgentConfig,
    actual_resume: Option<&str>,
) -> Option<String> {
    if !matches!(config.provider.as_str(), "claude" | "codex" | "pi" | "mock") {
        return None;
    }
    let fresh_provider_session_id = config
        .fresh_provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let actual_resume = actual_resume
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if fresh_provider_session_id != actual_resume {
        return None;
    }
    match config.resume_session.as_deref() {
        None => Some(actual_resume.to_string()),
        Some(resume) if !resume.trim().is_empty() && resume.trim() == actual_resume => {
            Some(actual_resume.to_string())
        }
        Some(_) => None,
    }
}

pub(super) fn sync_registered_provider_session(
    config: &mut wardian_core::models::AgentConfig,
    active_config: &mut wardian_core::models::AgentConfig,
    actual_resume: Option<String>,
) {
    if config.pending_pi_session_id().is_some() {
        active_config.resume_session = None;
        active_config.fresh_provider_session_id = config.fresh_provider_session_id.clone();
        return;
    }
    let persisted_resume = super::persisted_resume_session_for_provider(actual_resume);
    let fresh_provider_session =
        fresh_provider_session_for_initial_capture(config, persisted_resume.as_deref());
    config.resume_session = persisted_resume.clone();
    config.fresh_provider_session_id = fresh_provider_session.clone();
    active_config.resume_session = persisted_resume;
    active_config.fresh_provider_session_id = fresh_provider_session;
}

pub(super) fn promote_fresh_provider_session_fields(
    provider: &str,
    config: &mut wardian_core::models::AgentConfig,
) -> bool {
    if config.pending_pi_session_id().is_some() {
        return false;
    }
    let Some(fresh_provider_session_id) = config
        .fresh_provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        return false;
    };
    if !matches!(provider, "claude" | "codex" | "pi" | "mock") {
        config.resume_session = Some(fresh_provider_session_id);
        config.fresh_provider_session_id = None;
        return true;
    }
    if config.resume_session.as_deref().is_some_and(|resume| {
        let resume = resume.trim();
        resume.is_empty() || resume != fresh_provider_session_id
    }) {
        return false;
    }
    config.resume_session = Some(fresh_provider_session_id.clone());
    // Keep the exact launch-owned identity paired with its promoted resume
    // identity. Serialization omits this runtime-only field.
    config.fresh_provider_session_id = Some(fresh_provider_session_id);
    true
}

/// Clear reserves a Pi identity; it does not establish resumable history.
/// Other manual providers retain their existing clear-finalization behavior.
pub(super) fn finalize_clear_provider_session_fields(
    provider: &str,
    config: &mut wardian_core::models::AgentConfig,
) {
    if super::provider_uses_manual_session_id(provider) && config.pending_pi_session_id().is_none()
    {
        if let Some(fresh) = config.fresh_provider_session_id.take() {
            config.resume_session = Some(fresh);
        }
    }
}

pub(super) async fn lock_agent_lifecycle(
    state: &AppState,
    session_id: &str,
) -> tokio::sync::OwnedMutexGuard<()> {
    state.lock_agent_lifecycle(session_id).await
}

pub(super) async fn lock_rename_mutation(
    state: &AppState,
    session_id: &str,
) -> Result<
    (
        tokio::sync::OwnedMutexGuard<()>,
        wardian_core::agent_replacement::AgentRosterBarrier,
    ),
    String,
> {
    let lifecycle = lock_agent_lifecycle(state, session_id).await;
    let roster = acquire_agent_roster_barrier_async().await?;
    Ok((lifecycle, roster))
}

/// Acquire persistence exclusion before taking the agent map or order locks.
/// The file-lock wait runs outside the async executor so unrelated commands progress.
pub(super) async fn acquire_agent_roster_barrier_async(
) -> Result<wardian_core::agent_replacement::AgentRosterBarrier, String> {
    crate::manager::roster_io::acquire_roster_barrier().await
}

/// Field order releases the order/map locks before the cross-process barrier.
pub(super) struct AgentRosterWriteGuard<'a> {
    pub(super) order: tokio::sync::MutexGuard<'a, Vec<String>>,
    pub(super) agents:
        tokio::sync::MutexGuard<'a, std::collections::HashMap<String, crate::state::ActiveAgent>>,
    pub(super) barrier: Option<wardian_core::agent_replacement::AgentRosterBarrier>,
}

impl AgentRosterWriteGuard<'_> {
    /// Capture under durable exclusion, then release global reads before I/O.
    /// Lifecycle context travels through the worker and back to its caller.
    pub(super) async fn save<C: Send + 'static>(self, context: C) -> Result<C, String> {
        let configs = crate::manager::state_configs_snapshot(&self.agents, &self.order);
        let Self {
            order,
            agents,
            barrier,
        } = self;
        drop(order);
        drop(agents);
        match barrier {
            Some(barrier) => {
                crate::manager::roster_io::save_snapshot(barrier, configs, context).await
            }
            None => Ok(context),
        }
    }
}

/// Wait for durable exclusion before acquiring either global roster lock.
pub(super) async fn lock_agent_roster_for_save(
    state: &AppState,
) -> Result<AgentRosterWriteGuard<'_>, String> {
    let barrier = acquire_agent_roster_barrier_async().await?;
    Ok(lock_agent_roster_after_admission(state, Some(barrier)).await)
}

/// Pause preserves its best-effort persistence errors, but waits for admission
/// before changing local state so cancellation cannot discard an unqueued save.
pub(super) async fn lock_agent_roster_for_best_effort_save(
    state: &AppState,
) -> AgentRosterWriteGuard<'_> {
    let barrier = match acquire_agent_roster_barrier_async().await {
        Ok(barrier) => Some(barrier),
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] Failed to persist state snapshot: {error}"
            ));
            None
        }
    };
    lock_agent_roster_after_admission(state, barrier).await
}

async fn lock_agent_roster_after_admission(
    state: &AppState,
    barrier: Option<wardian_core::agent_replacement::AgentRosterBarrier>,
) -> AgentRosterWriteGuard<'_> {
    let agents = state.agents.lock().await;
    let order = state.agent_order.lock().await;
    AgentRosterWriteGuard {
        order,
        agents,
        barrier,
    }
}

pub(super) async fn acquire_agent_lifecycle_guard(
    state: &AppState,
    session_id: &str,
    existing: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> tokio::sync::OwnedMutexGuard<()> {
    match existing {
        Some(guard) => guard,
        None => lock_agent_lifecycle(state, session_id).await,
    }
}

/// Stop the closing conversation's native delivery owner before clear preflight.
///
/// The caller retains lifecycle exclusion. The callback binds the existing
/// prior-session hold to Codex's captured runtime; archive and replacement
/// spawning remain in the caller. Return the provider branch and closing config
/// only after native disposal and canonical conversation-context retirement.
pub(crate) async fn reset_agent_session_delivery<F>(
    state: &AppState,
    session_id: &str,
    before_capture: F,
) -> Result<(bool, wardian_core::models::AgentConfig), String>
where
    F: FnOnce(
        &crate::state::ActiveAgent,
    )
        -> Result<Option<wardian_core::conversation_lease::ConversationLeaseOwner>, String>,
{
    let codex_stops_before_preflight = super::lifecycle_config_for_session(state, session_id)
        .await?
        .provider
        == "codex";
    if codex_stops_before_preflight {
        stop_native_owner_with_before_capture(state, session_id, false, before_capture).await?;
    } else {
        stop_native_owner(state, session_id, false).await?;
    }
    // Join native writers before retiring their context. Normal spawn owns the
    // next provider-input generation; a clear must not advance it early.
    state
        .interactions
        .fence_agent_conversation_deliveries(session_id)
        .await
        .map_err(|error| error.to_string())?;
    let original_config = {
        let agents = state.agents.lock().await;
        let agent = agents
            .get(session_id)
            .ok_or_else(|| format!("Agent {} not found", session_id))?;
        let config = agent.config.lock().unwrap().clone();
        config
    };
    Ok((codex_stops_before_preflight, original_config))
}

/// Caller already holds lifecycle exclusion. A failed stop must block the
/// pause/replacement rather than release the registry's still-owned process.
pub(super) async fn stop_native_owner(
    state: &AppState,
    session_id: &str,
    remove_terminal: bool,
) -> Result<(), String> {
    stop_native_owner_with_before_capture(state, session_id, remove_terminal, |_| Ok(None))
        .await
        .map(|_| ())
}

/// Run an exact-owner action under the roster lock just before Codex runtime
/// capture. A failed native preflight never reaches the action or detaches it.
/// The returned hold travels with those handles through cancellation and retry.
pub(super) async fn stop_native_owner_with_before_capture<F>(
    state: &AppState,
    session_id: &str,
    remove_terminal: bool,
    before_capture: F,
) -> Result<crate::manager::RuntimeStopEvidence, String>
where
    F: FnOnce(
        &crate::state::ActiveAgent,
    )
        -> Result<Option<wardian_core::conversation_lease::ConversationLeaseOwner>, String>,
{
    stop_native_owner_with_pause_confirmation(
        state,
        session_id,
        remove_terminal,
        None,
        before_capture,
    )
    .await
}

/// Persist closure for the same Pause revision before the last exact hold is released.
pub(super) async fn stop_native_owner_with_pause_confirmation<F>(
    state: &AppState,
    session_id: &str,
    remove_terminal: bool,
    pause: Option<(i64, wardian_core::agent_lifecycle_intent::PauseTarget)>,
    before_capture: F,
) -> Result<crate::manager::RuntimeStopEvidence, String>
where
    F: FnOnce(
        &crate::state::ActiveAgent,
    )
        -> Result<Option<wardian_core::conversation_lease::ConversationLeaseOwner>, String>,
{
    // Codex capture now retains its native owner until the TUI tree is joined.
    // Cancellation after capture is handled by the retained stop worker.
    let evidence =
        stop_codex_runtime(state, session_id, remove_terminal, pause, before_capture).await?;
    state
        .native_delivery
        .dispose_agent(session_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(evidence)
}

/// Explicit lifecycle operations may retry the same retained children. Native
/// startup only awaits quiescence; it must never retry a failed stop itself.
/// Finish this before clear/resume bootstrap, even when the roster looks Off.
async fn stop_codex_runtime<F>(
    state: &AppState,
    session_id: &str,
    remove_terminal: bool,
    pause: Option<(i64, wardian_core::agent_lifecycle_intent::PauseTarget)>,
    before_capture: F,
) -> Result<crate::manager::RuntimeStopEvidence, String>
where
    F: FnOnce(
        &crate::state::ActiveAgent,
    )
        -> Result<Option<wardian_core::conversation_lease::ConversationLeaseOwner>, String>,
{
    use crate::manager::RuntimeStopEvidence;
    let (config, captured_generation, had_runtime) = {
        let agents = state.agents.lock().await;
        let agent = agents
            .get(session_id)
            .ok_or_else(|| format!("Agent {session_id} not found"))?;
        (
            agent.config.clone(),
            agent.runtime_generation,
            super::agent_has_running_process(agent),
        )
    };
    let is_codex = config
        .lock()
        .map_err(|_| "Agent configuration lock poisoned")?
        .provider
        == "codex";
    if !is_codex {
        return Ok(RuntimeStopEvidence::Verified);
    }
    let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
    crate::manager::codex_stop::retry_stop(&home, session_id)?;
    crate::manager::codex_stop::await_quiescent(&home, session_id).await?;
    // Validate while the roster still owns the runtime. Lifecycle exclusion
    // covers the interval until capture; this token does not fence owner startup.
    let owner = state
        .native_delivery
        .capture_codex_stop(session_id, captured_generation)
        .await
        .map_err(|error| error.to_string())?;
    let registration = crate::manager::codex_stop::prepare_stop(&home, session_id)?
        .with_codex_owner(owner)?
        .with_pause_confirmation(pause);
    let (guard, generation) = {
        let mut agents = state.agents.lock().await;
        let agent = agents
            .get_mut(session_id)
            .ok_or_else(|| format!("Agent {session_id} not found"))?;
        if agent.runtime_generation != captured_generation
            || !std::sync::Arc::ptr_eq(&agent.config, &config)
        {
            return Err("Codex runtime changed before stop capture".into());
        }
        let hold = before_capture(agent)?;
        let generation = agent.runtime_generation;
        let guard = registration
            .with_prior_hold(hold)
            .capture(super::take_agent_runtime_for_termination(agent));
        (guard, generation)
    };
    // From capture onward neither cancellation nor a later rollback can restore
    // an unjoined runtime. Keep config/status in the roster; the fence, rather
    // than empty fields or Off, is the authority for subsequent startup.
    if let Some(generation) = generation {
        let result = if remove_terminal {
            state
                .terminal_sessions
                .terminate_and_remove_runtime(session_id, generation)
                .await
        } else {
            state
                .terminal_sessions
                .pause_runtime(session_id, generation)
                .await
                .map(|_| ())
        };
        if let Err(error) = result {
            crate::manager::log_debug(&format!(
                "[WARDIAN] Codex terminal shutdown for {session_id}: {error}"
            ));
        }
    }
    // No roster/config/order/preparation lock is held by this waiter. The guard
    // also starts the retained worker if the broker await above is cancelled.
    let writer_exited = guard.begin_stop().wait_for_writer_exit().await?;
    Ok(if had_runtime && !writer_exited {
        RuntimeStopEvidence::Unverified
    } else {
        RuntimeStopEvidence::Verified
    })
}

/// Finite launch/registration guard: uncommitted Codex and Pi runtimes transfer their
/// child handles and exact terminal generation into retained cancellation cleanup.
/// Installed ActiveAgent Drop is unchanged.
pub(super) struct PendingRuntime {
    runtime: Option<crate::state::ActiveAgent>,
    registration: Option<crate::manager::codex_stop::StopRegistration>,
}

/// Inputs retained across roster admission and replacement commit.
pub(super) struct PendingRuntimeAdmissionContext<'a> {
    pub(super) state: &'a AppState,
    pub(super) app: &'a tauri::AppHandle,
    pub(super) session_id: &'a str,
    pub(super) heartbeat: &'a super::LifecycleLeaseHeartbeat,
    pub(super) unpublished_failure: &'a std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) operation: &'a str,
}

impl<'a> PendingRuntimeAdmissionContext<'a> {
    pub(super) fn new(
        request: (&'a AppState, &'a tauri::AppHandle, &'a str),
        lifecycle: (
            &'a super::LifecycleLeaseHeartbeat,
            &'a std::sync::Arc<std::sync::atomic::AtomicBool>,
        ),
        operation: &'a str,
    ) -> Self {
        let (state, app, session_id) = request;
        let (heartbeat, unpublished_failure) = lifecycle;
        Self {
            state,
            app,
            session_id,
            heartbeat,
            unpublished_failure,
            operation,
        }
    }
}

impl PendingRuntime {
    /// Validate cleanup before spawn; the token itself does not block startup.
    pub(super) fn prepare(
        config: &wardian_core::models::AgentConfig,
        terminal_sessions: &std::sync::Arc<crate::state::terminal_session::TerminalSessionBroker>,
    ) -> Result<Self, String> {
        let registration = if matches!(config.provider.as_str(), "codex" | "pi") {
            let home =
                crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
            let registration = if config.provider == "pi" {
                crate::manager::codex_stop::prepare_pi_stop(&home, &config.session_id)?
            } else {
                crate::manager::codex_stop::prepare_stop(&home, &config.session_id)?
            };
            Some(registration.with_terminal_cleanup(terminal_sessions.clone())?)
        } else {
            None
        };
        Ok(Self {
            runtime: None,
            registration,
        })
    }

    /// Call in the same expression that receives a successful spawn result.
    pub(super) fn attach(mut self, runtime: crate::state::ActiveAgent) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// Only synchronous commit code may take this slot and install the runtime.
    pub(super) fn slot(&mut self) -> &mut Option<crate::state::ActiveAgent> {
        &mut self.runtime
    }

    pub(super) fn take_registration(
        &mut self,
    ) -> Option<crate::manager::codex_stop::StopRegistration> {
        self.registration.take()
    }

    /// Report this runtime's exact exit to its cancellable launch attempt.
    pub(super) fn retain_startup(
        &mut self,
        startup: std::sync::Arc<crate::spawn_operations::startup::StartupAttempt>,
    ) {
        self.registration = self
            .registration
            .take()
            .map(|registration| registration.with_startup(startup));
    }

    pub(super) fn retain_recovery_owner(
        &mut self,
        broker: std::sync::Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
        generation: u64,
    ) {
        let registration = self
            .registration
            .take()
            .expect("prepared Codex stop registration");
        self.registration = Some(registration.with_recovery_owner(broker, generation));
    }

    pub(super) fn take_runtime(&mut self) -> crate::state::ActiveAgent {
        self.runtime.take().expect("pending runtime installed once")
    }

    pub(super) fn begin_stop(mut self) -> PendingStop {
        match (self.registration.take(), self.runtime.take()) {
            (Some(registration), Some(runtime)) => {
                PendingStop(Some(registration.capture(runtime).begin_stop()))
            }
            (Some(_registration), None) => PendingStop(None),
            (None, Some(mut runtime)) => {
                crate::manager::terminate_active_agent_process(&mut runtime);
                PendingStop(None)
            }
            (None, None) => PendingStop(None),
        }
    }

    pub(super) async fn stop_after_failure(self, error: String) -> String {
        self.begin_stop().failure(error).await
    }

    /// Admit and commit one replacement while retaining its cleanup registration.
    /// The durable roster barrier is acquired before either shared roster mutex.
    pub(super) async fn commit_after_roster_admission<T>(
        mut self,
        context: PendingRuntimeAdmissionContext<'_>,
        commit: impl FnOnce(
            &mut Self,
            &mut std::collections::HashMap<String, crate::state::ActiveAgent>,
            &Vec<String>,
            wardian_core::agent_replacement::AgentRosterBarrier,
        ) -> Result<T, String>,
    ) -> Result<(Self, T), String> {
        let result = async {
            let barrier = crate::manager::roster_io::acquire_roster_barrier_with_timeout(
                std::time::Duration::from_secs(30),
            )
            .await?;
            context.heartbeat.ensure_active(context.operation)?;
            let mut agents = context.state.agents.lock().await;
            let order = context.state.agent_order.lock().await;
            context.heartbeat.ensure_active(context.operation)?;
            commit(&mut self, &mut agents, &order, barrier)
        }
        .await;

        match result {
            Ok(result) => {
                debug_assert!(
                    self.runtime.is_none(),
                    "successful replacement commit must transfer the pending runtime"
                );
                Ok((self, result))
            }
            Err(error) => {
                let error = self.stop_after_failure(error).await;
                let error = super::retain_uncertain_replacement_until_expiry(
                    context.unpublished_failure,
                    error,
                );
                super::restore_agent_status_after_failed_runtime_start(
                    context.state,
                    context.app,
                    context.session_id,
                    "Error",
                )
                .await;
                Err(error)
            }
        }
    }
}

impl std::ops::Deref for PendingRuntime {
    type Target = crate::state::ActiveAgent;
    fn deref(&self) -> &Self::Target {
        self.runtime.as_ref().expect("pending runtime")
    }
}

impl std::ops::DerefMut for PendingRuntime {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.runtime.as_mut().expect("pending runtime")
    }
}

impl Drop for PendingRuntime {
    fn drop(&mut self) {
        if self.runtime.is_some() {
            if let Some(registration) = self.registration.take() {
                // No await or fallible operation between take and registry capture.
                drop(registration.capture(self.runtime.take().expect("checked runtime")));
            }
            // Other providers retain ActiveAgent's existing Drop behavior.
        }
    }
}

pub(super) struct PendingStop(Option<crate::manager::codex_stop::StopHandle>);

impl PendingStop {
    pub(super) async fn failure(self, error: String) -> String {
        if let Some(handle) = self.0 {
            if let Err(stop_error) = handle.wait().await {
                return format!(
                    "{error}; {} cleanup retained: {stop_error}",
                    handle.provider_label()
                );
            }
        }
        error
    }
}

pub(super) fn prepare_resume_config_in_place(
    config: &mut wardian_core::models::AgentConfig,
) -> Result<(), String> {
    crate::manager::validate_config_for_launch(config)?;

    let resolved_persistence = super::resolved_session_persistence(config);

    // Waking an unwritten Pi session preserves its reserved identity even when
    // the ordinary persistence policy asks for resume or a fresh conversation.
    if config.pending_pi_session_id().is_some() {
        let native_id = config.pending_pi_session_id().unwrap().to_owned();
        let directory = crate::providers::pi::PiProvider::session_dir(&config.session_id)
            .ok_or("Pi pending history directory unavailable")?;
        if let Some(binding) =
            crate::providers::pi::history::inspect_owned_history(&directory, &native_id)?.complete
        {
            binding.revalidate()?;
            // Pause can join the watcher before its first post-flush poll. This
            // positive owned history recovers the canonical identity; ordinary
            // prepared-config publication still owns the durable transition.
            config.resume_session = Some(native_id);
        }
        config.is_off = false;
        return Ok(());
    }
    config.fresh_provider_session_id = None;
    if resolved_persistence == super::AgentSessionPersistence::Fresh {
        config.is_off = false;
        config.resume_session = None;
        if super::provider_uses_manual_session_id(&config.provider) {
            config.fresh_provider_session_id = Some(uuid::Uuid::new_v4().to_string());
        }
        return Ok(());
    }

    super::restore_antigravity_workspace_conversation(config)?;

    let Some(resume_session) = config
        .resume_session
        .clone()
        .filter(|value| !value.trim().is_empty())
    else {
        if super::provider_allows_deferred_session_identity(&config.provider) {
            config.is_off = false;
            return Ok(());
        }
        return Err(format!(
            "{} cannot resume without an exact provider session identity",
            config.provider
        ));
    };
    let provider = config.provider.clone();
    crate::manager::apply_provider_identity(&provider, config, &resume_session)?;
    config.is_off = false;

    Ok(())
}

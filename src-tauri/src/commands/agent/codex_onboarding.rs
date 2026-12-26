use super::agent_lifecycle::PendingRuntime;
use crate::manager;
use crate::manager::codex_onboarding::CapturedRecoveryRuntime;
use crate::state::{ActiveAgent, AppState};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use wardian_core::models::AgentConfig;

#[cfg(test)]
#[path = "codex_onboarding_tests.rs"]
mod tests;

struct RegistrationPublicationAttempt(Arc<manager::RegistrationPublicationState>);

/// The exact runtime that completed normal registration, retained until the
/// durable operation commits its result under lifecycle exclusion.
pub(crate) struct RegisteredAgentSpawn {
    pub(crate) config: AgentConfig,
    pub(crate) config_handle: Arc<std::sync::Mutex<AgentConfig>>,
    pub(crate) runtime_generation: Option<u64>,
    pub(crate) recovery: Option<RecoveryPendingRegistration>,
}

pub(crate) struct RecoveryPendingRegistration {
    publication: RegistrationPublicationAttempt,
    completion: Option<manager::CodexAttachmentCompletion>,
    #[cfg(test)]
    fixture_capture: Option<(
        manager::codex_onboarding::RecoveryRuntimeCleanup<tauri::test::MockRuntime>,
        Arc<std::sync::atomic::AtomicBool>,
    )>,
}

impl RecoveryPendingRegistration {
    pub(crate) fn publication(&self) -> &Arc<manager::RegistrationPublicationState> {
        &self.publication.0
    }

    pub(crate) async fn publish_input_after_commit(self) {
        if let Some(mut completion) = self.completion {
            if let Err(error) = completion
                .publish_recovery_input_after_commit(&self.publication.0)
                .await
            {
                let error = completion.rollback_after_failure(error, true).await;
                manager::log_debug(&format!(
                    "[WARDIAN] Codex recovery input activation failed: {error}"
                ));
            }
        }
        #[cfg(test)]
        if let Some((cleanup, reader_alive)) = self.fixture_capture {
            match self.publication.0.with_recovery_activation(|| {
                manager::codex_onboarding::require_recovery_reader_alive(&reader_alive)
            }) {
                Ok(()) => cleanup.disarm(),
                Err(error) => {
                    cleanup.finish(error).await;
                }
            }
        }
    }

    pub(crate) async fn cleanup_after_failed_registration(self) {
        let failure = if self.publication().recovery_lease_lost() {
            "Codex recovery lost its exact registration lease"
        } else {
            "Codex recovery did not commit durable registration"
        };
        if let Some(completion) = self.completion {
            let error = completion
                .rollback_after_failure(failure.into(), true)
                .await;
            manager::log_debug(&format!("[WARDIAN] {error}"));
        }
        #[cfg(test)]
        if let Some((cleanup, _)) = self.fixture_capture {
            cleanup.finish(failure.into()).await;
        }
    }
}

#[cfg(test)]
impl RecoveryPendingRegistration {
    pub(crate) fn fixture(publication: Arc<manager::RegistrationPublicationState>) -> Self {
        Self {
            publication: RegistrationPublicationAttempt(publication),
            completion: None,
            fixture_capture: None,
        }
    }

    pub(crate) fn with_fixture_capture(
        mut self,
        cleanup: manager::codex_onboarding::RecoveryRuntimeCleanup<tauri::test::MockRuntime>,
        reader_alive: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.fixture_capture = Some((cleanup, reader_alive));
        self
    }
}

impl RegisteredAgentSpawn {
    pub(crate) fn matches(&self, active: &ActiveAgent) -> bool {
        Arc::ptr_eq(&active.config, &self.config_handle)
            && active.runtime_generation == self.runtime_generation
            && active.config.lock().is_ok_and(|config| {
                config.session_name == self.config.session_name
                    && config.provider == self.config.provider
                    && config.agent_class == self.config.agent_class
                    && config.folder == self.config.folder
                    && ((config.resume_session == self.config.resume_session
                        && config.fresh_provider_session_id
                            == self.config.fresh_provider_session_id)
                        || (matches!(config.provider.as_str(), "opencode" | "antigravity")
                            && self.config.resume_session.is_none()
                            && self.config.fresh_provider_session_id.is_none()
                            && config.fresh_provider_session_id.is_none()
                            && config
                                .resume_session
                                .as_deref()
                                .zip(self.runtime_generation)
                                .is_some_and(|(native, generation)| {
                                    wardian_core::agent_spawn::first_native_binding_matches(
                                        &config.session_id,
                                        native,
                                        generation,
                                    )
                                    .unwrap_or(false)
                                })))
            })
    }
}

impl Drop for RegistrationPublicationAttempt {
    fn drop(&mut self) {
        self.0.fail();
    }
}

pub(super) struct AgentRegistrationOptions<'a> {
    pub(super) clone_name_base: Option<&'a str>,
    pub(super) reserved_session_name: Option<&'a str>,
    pub(super) name_claim_owner_id: Option<&'a str>,
    pub(super) placement: super::AgentOrderPlacement<'a>,
    pub(super) emit_roster_update: bool,
    /// Present when a durable operation can cancel this registration.
    pub(super) startup: Option<Arc<crate::spawn_operations::startup::StartupAttempt>>,
}

pub(super) async fn register_new_agent(
    mut config: AgentConfig,
    actual_resume: Option<String>,
    state: &AppState,
    app: &AppHandle,
    options: AgentRegistrationOptions<'_>,
    codex_launch_context: Option<Arc<crate::utils::codex_home::CodexLaunchContext>>,
    inherited_lease: Option<super::RecoveryRegistrationLease>,
) -> Result<RegisteredAgentSpawn, String> {
    let session_id = config.session_id.clone();
    config.system_include_directories = Some(crate::utils::fs::resolve_system_include_directories(
        &config.agent_class,
        &session_id,
    ));
    let mut pending = PendingRuntime::prepare(&config, &state.terminal_sessions)?;
    let startup = options.startup.filter(|_| config.provider == "codex");
    if let Some(startup) = &startup {
        pending.retain_startup(startup.clone());
    }
    let mut publication = if let Some(lease) = &inherited_lease {
        let native_id = config
            .resume_session
            .clone()
            .filter(|id| !id.is_empty())
            .ok_or("Codex recovery registration needs an exact native identity")?;
        manager::RegistrationPublicationState::for_recovery(
            lease.lease.owner().clone(),
            session_id.clone(),
            native_id,
        )
    } else {
        manager::RegistrationPublicationState::default()
    };
    publication.startup = startup.clone();
    let publication = RegistrationPublicationAttempt(Arc::new(publication));
    let (mut active_agent, mut completion) = spawn_for_registration(
        pending,
        app,
        &config,
        publication.0.clone(),
        codex_launch_context,
        inherited_lease,
    )
    .await?;
    if publication.0.is_recovery() {
        let Some(completion) = completion.as_mut() else {
            publication.0.fail();
            return Err(stop_uncommitted_agent(
                None,
                active_agent,
                "Codex recovery has no captured attachment".into(),
            )
            .await);
        };
        completion.retain_recovery_publication(publication.0.clone());
        active_agent.retain_recovery_owner(
            state.native_delivery.clone(),
            completion.transfer_recovery_owner_to_stop(),
        );
    }
    let registered_config = active_agent.config.clone();
    let registered_generation = active_agent.runtime_generation;
    // Propagate any fields that spawn_agent may have auto-assigned (e.g. opencode_port).

    {
        let mut cfg = active_agent.config.lock().unwrap();
        if config.provider == "opencode" {
            let opencode = cfg.opencode_config();
            config.opencode_port = opencode.port;
            if let wardian_core::models::ProviderConfig::OpenCode(target) =
                &mut config.provider_config
            {
                target.port = opencode.port;
            }
        }
        super::agent_lifecycle::sync_registered_provider_session(
            &mut config,
            &mut cfg,
            actual_resume,
        );
    }

    {
        let agents = state.agents.lock().await;
        if agents.contains_key(&session_id) {
            let error = format!("An agent with session ID '{session_id}' already exists.");
            publication.0.fail();
            return Err(stop_uncommitted_agent(completion, active_agent, error).await);
        }
    }
    let existing_names = {
        let agents = state.agents.lock().await;
        agents
            .values()
            .map(|agent| agent.config.lock().unwrap().session_name.clone())
            .collect::<std::collections::HashSet<_>>()
    };
    if let Some(reserved_session_name) = options.reserved_session_name {
        if config.session_name != reserved_session_name
            || existing_names.contains(reserved_session_name)
        {
            let error = format!(
                "Reserved agent name '{}' is no longer available.",
                reserved_session_name
            );
            publication.0.fail();
            return Err(stop_uncommitted_agent(completion, active_agent, error).await);
        }
        config.session_name = reserved_session_name.to_string();
    } else {
        match super::resolve_registered_session_name(
            &config.session_name,
            options.clone_name_base,
            &existing_names,
        ) {
            Ok(session_name) => config.session_name = session_name,
            Err(error) => {
                publication.0.fail();
                return Err(stop_uncommitted_agent(completion, active_agent, error).await);
            }
        }
    }
    if let Some(reserved_session_name) = options.reserved_session_name {
        let mut reservations = state.agent_name_reservations.lock().await;
        reservations.remove(reserved_session_name);
    }
    {
        let mut cfg = active_agent.config.lock().unwrap();
        cfg.session_name = config.session_name.clone();
    }
    // From here the roster owns this runtime, and Pause stops it. A cancelled
    // attempt never enters the roster.
    if let Some(startup) = &startup {
        if let Err(error) = startup.claim_publication().await {
            publication.0.fail();
            return Err(stop_uncommitted_agent(completion, active_agent, error).await);
        }
    }
    if let Err((pending, error)) = commit_registered_agent(
        state,
        &session_id,
        active_agent,
        &mut completion,
        options.placement,
    )
    .await
    {
        publication.0.fail();
        return Err(stop_uncommitted_agent(
            completion.take(),
            pending,
            format!("Failed to publish provisional agent: {error}"),
        )
        .await);
    }
    state.interactions.clear_deleted_session(&session_id).await;
    if options.emit_roster_update {
        let _ = app.emit("agents-updated", ());
    }

    let completion = await_completion(
        start_completion(completion, publication.0.clone()),
        state,
        &session_id,
        &mut config,
        &publication.0,
    )
    .await?;

    let recovery = if publication.0.is_recovery() {
        Some(RecoveryPendingRegistration {
            publication,
            completion,
            #[cfg(test)]
            fixture_capture: None,
        })
    } else {
        publication.0.commit();
        None
    };
    if let Some(owner_id) = options.name_claim_owner_id {
        finish_name_ownership(
            state,
            &config,
            owner_id,
            &registered_config,
            registered_generation,
        )
        .await
        .map_err(|error| ownership_pending(&session_id, owner_id, &error))?;
    }
    Ok(RegisteredAgentSpawn {
        config,
        config_handle: registered_config,
        runtime_generation: registered_generation,
        recovery,
    })
}

const OWNERSHIP_PENDING: &str = "[agent-name-ownership-pending]";

pub(super) fn ownership_pending(agent_id: &str, attempt_id: &str, detail: &str) -> String {
    format!("{OWNERSHIP_PENDING} Agent {agent_id}, attempt {attempt_id}, was committed with name ownership pending. Preserve this identity for metadata repair. {detail}")
}

pub(super) fn is_ownership_pending(error: &str) -> bool {
    error.starts_with(OWNERSHIP_PENDING)
}

async fn finish_name_ownership(
    state: &AppState,
    config: &AgentConfig,
    owner_id: &str,
    expected: &Arc<std::sync::Mutex<AgentConfig>>,
    generation: Option<u64>,
) -> Result<(), String> {
    let _lifecycle = state.lock_agent_lifecycle(&config.session_id).await;
    let barrier = manager::roster_io::acquire_roster_barrier().await?;
    let current = state
        .agents
        .lock()
        .await
        .get(&config.session_id)
        .is_some_and(|agent| {
            Arc::ptr_eq(&agent.config, expected)
                && agent.runtime_generation == generation
                && agent
                    .config
                    .lock()
                    .is_ok_and(|current| current.session_name == config.session_name)
        });
    if !current {
        return Err("Published incarnation changed before ownership completion".into());
    }
    let owner_id = owner_id.to_string();
    let agent_id = config.session_id.clone();
    manager::roster_io::run_roster_io(barrier, move || {
        let _lifecycle = _lifecycle;
        let roster = crate::spawn_operations::persisted_roster()?;
        wardian_core::agent_spawn::complete_legacy_name(&owner_id, &agent_id, &roster)?;
        match wardian_core::agent_spawn::finalize_legacy_name(&owner_id, &agent_id, &roster)? {
            wardian_core::agent_spawn::LegacyNameFinalization::Committed
            | wardian_core::agent_spawn::LegacyNameFinalization::AlreadyCommitted => Ok(()),
            wardian_core::agent_spawn::LegacyNameFinalization::Conflict => {
                Err("Name ownership conflicts with the published incarnation".into())
            }
        }
    })
    .await
}

pub(super) async fn spawn_for_registration(
    pending: PendingRuntime,
    app: &AppHandle,
    config: &AgentConfig,
    publication: Arc<manager::RegistrationPublicationState>,
    codex_launch_context: Option<Arc<crate::utils::codex_home::CodexLaunchContext>>,
    inherited_lease: Option<super::RecoveryRegistrationLease>,
) -> Result<(PendingRuntime, Option<manager::CodexAttachmentCompletion>), String> {
    if manager::should_publish_provisionally(&config.provider, false) {
        let spawned = manager::spawn::spawn_agent_provisionally_with_codex_context(
            app.clone(),
            config.clone(),
            false,
            None,
            publication,
            codex_launch_context,
            inherited_lease,
        )
        .await?;
        Ok((pending.attach(spawned.active), spawned.completion))
    } else {
        if inherited_lease.is_some() {
            return Err("A recovery lease requires provisional Codex registration".into());
        }
        let active = manager::spawn::spawn_agent_for_registration_with_codex_context(
            app.clone(),
            config.clone(),
            publication,
            codex_launch_context,
        )
        .await?;
        Ok((pending.attach(active), None))
    }
}

#[allow(clippy::result_large_err)]
pub(super) async fn commit_registered_agent(
    state: &AppState,
    session_id: &str,
    pending: PendingRuntime,
    completion: &mut Option<manager::CodexAttachmentCompletion>,
    placement: super::AgentOrderPlacement<'_>,
) -> Result<(), (PendingRuntime, String)> {
    let codex_runtime_generation = pending
        .config
        .lock()
        .ok()
        .filter(|config| config.provider == "codex")
        .map(|_| pending.runtime_generation);
    let lifecycle = state.lock_agent_lifecycle(session_id).await;
    let mut agents = state.agents.lock().await;
    let mut order = state.agent_order.lock().await;
    let mut pending =
        install_registered_agent(&mut agents, &mut order, session_id, pending, placement);
    let recovery = completion
        .as_ref()
        .is_some_and(|completion| completion.recovery_is_pending());
    if let Some(completion) = completion.as_mut().filter(|_| recovery) {
        // The roster now owns the TUI. Its cleanup token must survive even
        // if the first persistence attempt fails or the future is dropped.
        completion.set_stop_registration(pending.take_registration());
    }
    drop(order);
    drop(agents);

    let persisted = if let Some(runtime_generation) = codex_runtime_generation {
        drop(lifecycle);
        persist_provisional_codex_roster(state, session_id, runtime_generation).await
    } else {
        persist_current_provisional_roster(state).await
    };
    let mut pending = match persisted {
        Ok(()) => pending,
        Err(error) if recovery => return Err((pending, error)),
        Err(error) => {
            let pending = if let Some(runtime_generation) = codex_runtime_generation {
                rollback_failed_provisional_codex_install(
                    state,
                    session_id,
                    runtime_generation,
                    pending,
                )
                .await
            } else {
                rollback_failed_provisional_install(state, session_id, pending).await
            };
            return match pending {
                Ok(pending) => Err((pending, error)),
                Err((pending, repair_error)) => Err((
                    pending,
                    format!("{error}; failed to repair provisional roster: {repair_error}"),
                )),
            };
        }
    };
    if let Some(runtime_generation) = codex_runtime_generation {
        let lifecycle = state.lock_agent_lifecycle(session_id).await;
        let current = state
            .agents
            .lock()
            .await
            .get(session_id)
            .is_some_and(|agent| agent.runtime_generation == runtime_generation);
        if !current {
            return Err((
                pending,
                "provisional Codex runtime became stale before publication".into(),
            ));
        }
        if let Some(completion) = completion.as_mut().filter(|_| !recovery) {
            completion.set_stop_registration(pending.take_registration());
        }
        drop(lifecycle);
    } else if let Some(completion) = completion.as_mut() {
        completion.set_stop_registration(pending.take_registration());
    }
    drop(pending);
    Ok(())
}

#[allow(clippy::result_large_err)]
async fn rollback_failed_provisional_install(
    state: &AppState,
    session_id: &str,
    pending: PendingRuntime,
) -> Result<PendingRuntime, (PendingRuntime, String)> {
    let active = {
        let mut agents = state.agents.lock().await;
        let mut order = state.agent_order.lock().await;
        let active = agents
            .remove(session_id)
            .expect("provisional install remains current during commit rollback");
        order.retain(|id| id != session_id);
        active
    };
    let pending = pending.attach(active);
    match persist_current_provisional_roster(state).await {
        Ok(()) => Ok(pending),
        Err(error) => Err((pending, error)),
    }
}

#[allow(clippy::result_large_err)]
async fn rollback_failed_provisional_codex_install(
    state: &AppState,
    session_id: &str,
    runtime_generation: Option<u64>,
    pending: PendingRuntime,
) -> Result<PendingRuntime, (PendingRuntime, String)> {
    let active = {
        let _lifecycle = state.lock_agent_lifecycle(session_id).await;
        let mut agents = state.agents.lock().await;
        let mut order = state.agent_order.lock().await;
        let Some(current) = agents.get(session_id) else {
            return Err((
                pending,
                "provisional Codex runtime disappeared before rollback".into(),
            ));
        };
        if current.runtime_generation != runtime_generation {
            return Err((
                pending,
                "provisional Codex runtime became stale before rollback".into(),
            ));
        }
        let active = agents
            .remove(session_id)
            .expect("checked provisional Codex runtime");
        order.retain(|id| id != session_id);
        active
    };
    let pending = pending.attach(active);
    match persist_current_provisional_roster(state).await {
        Ok(()) => Ok(pending),
        Err(error) => Err((pending, error)),
    }
}

pub(super) fn install_registered_agent(
    agents: &mut HashMap<String, ActiveAgent>,
    order: &mut Vec<String>,
    session_id: &str,
    mut pending: PendingRuntime,
    placement: super::AgentOrderPlacement<'_>,
) -> PendingRuntime {
    agents.insert(session_id.to_string(), pending.take_runtime());
    super::insert_new_agent_order(order, session_id, placement);
    pending
}

pub(super) fn start_completion(
    completion: Option<manager::CodexAttachmentCompletion>,
    publication: Arc<manager::RegistrationPublicationState>,
) -> Option<tauri::async_runtime::JoinHandle<Result<manager::CodexAttachmentCompletion, String>>> {
    completion.map(|completion| tauri::async_runtime::spawn(completion.run(publication)))
}

pub(super) async fn await_completion(
    completion: Option<
        tauri::async_runtime::JoinHandle<Result<manager::CodexAttachmentCompletion, String>>,
    >,
    state: &AppState,
    session_id: &str,
    config: &mut AgentConfig,
    publication: &manager::RegistrationPublicationState,
) -> Result<Option<manager::CodexAttachmentCompletion>, String> {
    let Some(completion) = completion else {
        return Ok(None);
    };
    let completed = completion
        .await
        .map_err(|error| format!("Codex attachment task failed: {error}"))??;
    if let Err(error) = publication.with_recovery_publication(|| ()) {
        return Err(completed.rollback_after_failure(error, true).await);
    }
    *config = {
        let agents = state.agents.lock().await;
        let cloned = agents
            .get(session_id)
            .ok_or_else(|| "Codex agent disappeared after attachment".to_string())?
            .config
            .lock()
            .map_err(|_| "Agent configuration lock poisoned".to_string())?
            .clone();
        cloned
    };
    Ok(Some(completed))
}

pub(super) async fn stop_uncommitted_agent(
    completion: Option<manager::CodexAttachmentCompletion>,
    pending: PendingRuntime,
    error: String,
) -> String {
    let error = if let Some(completion) = completion {
        match completion.cancel().await {
            Ok(()) => error,
            Err(cleanup) => format!("{error}; Codex attachment cleanup retained: {cleanup}"),
        }
    } else {
        error
    };
    pending.stop_after_failure(error).await
}

pub(crate) async fn rollback_provisional_codex(
    app: &AppHandle,
    session_id: &str,
    provider_generation: u64,
    runtime_generation: u64,
    registration: Option<crate::manager::codex_stop::StopRegistration>,
    failure: &str,
    captured_only: bool,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let Some(registration) = registration else {
        return Err("provisional Codex stop registration was not retained".to_string());
    };

    let detached = match detach_provisional_codex(
        &state,
        session_id,
        runtime_generation,
        registration,
    )
    .await
    {
        Ok(Some(detached)) => detached,
        Ok(None) => return Ok(()),
        Err(DetachProvisionalError::Persistence { detached, error }) => {
            return retain_failed_detached_codex(
                app,
                &state,
                session_id,
                provider_generation,
                format!("{failure}; failed to persist provisional rollback: {error}"),
                detached,
            )
            .await;
        }
        Err(DetachProvisionalError::Infrastructure {
            registration,
            error,
        }) => {
            return retain_failed_provisional_codex(
                app,
                &state,
                session_id,
                provider_generation,
                runtime_generation,
                registration,
                format!("{failure}; failed to prepare provisional rollback: {error}"),
            )
            .await;
        }
    };

    // Recovery can have lost authoritativeness for this Wardian identity.
    // Stop only the captured generation and preserve session-wide evidence.
    if !captured_only {
        if let Err(error) = state
            .interactions
            .delete_agent_durable_state(session_id)
            .await
        {
            return retain_failed_detached_codex(
                app,
                &state,
                session_id,
                provider_generation,
                format!("{failure}; failed to delete provisional interaction state: {error}"),
                detached,
            )
            .await;
        }
        state.remove_agent_delivery_state(session_id).await;
    }
    let terminal_error = if let Some(generation) = detached.generation {
        state
            .terminal_sessions
            .terminate_and_remove_runtime(session_id, generation)
            .await
            .err()
            .map(|error| error.to_string())
    } else {
        None
    };
    if let Some(error) = terminal_error {
        return retain_failed_detached_codex(
            app,
            &state,
            session_id,
            provider_generation,
            format!("{failure}; terminal cleanup failed: {error}"),
            detached,
        )
        .await;
    }
    let stop_error = detached.stop_guard.begin_stop().wait().await.err();
    let _ = app.emit("agents-updated", ());
    match stop_error {
        None => Ok(()),
        Some(stop) => Err(manager::codex_onboarding::format_cleanup_errors(
            failure,
            None,
            None,
            Some(stop),
        )),
    }
}

struct DetachedProvisionalCodex {
    shell: Option<ActiveAgent>,
    stop_guard: crate::manager::codex_stop::StopGuard,
    generation: Option<u64>,
    order_index: usize,
}

enum DetachProvisionalError {
    Persistence {
        detached: DetachedProvisionalCodex,
        error: String,
    },
    Infrastructure {
        registration: crate::manager::codex_stop::StopRegistration,
        error: String,
    },
}

#[allow(clippy::result_large_err)]
async fn detach_provisional_codex(
    state: &AppState,
    session_id: &str,
    runtime_generation: u64,
    registration: crate::manager::codex_stop::StopRegistration,
) -> Result<Option<DetachedProvisionalCodex>, DetachProvisionalError> {
    detach_matching_codex(state, session_id, runtime_generation, registration, None).await
}

#[allow(clippy::result_large_err)]
async fn detach_matching_codex(
    state: &AppState,
    session_id: &str,
    runtime_generation: u64,
    registration: crate::manager::codex_stop::StopRegistration,
    recovery: Option<&CapturedRecoveryRuntime>,
) -> Result<Option<DetachedProvisionalCodex>, DetachProvisionalError> {
    let mut registration = Some(registration);
    loop {
        let lifecycle = state.lock_agent_lifecycle(session_id).await;
        let (barrier_busy, result) = {
            let agents = state.agents.lock().await;
            let order = state.agent_order.lock().await;
            let barrier = match wardian_core::agent_replacement::acquire_agent_roster_barrier(false)
            {
                Ok(barrier) => barrier,
                Err(error) => {
                    return Err(DetachProvisionalError::Infrastructure {
                        registration: registration
                            .take()
                            .expect("rollback registration retained before detach"),
                        error: error.to_string(),
                    });
                }
            };
            match barrier {
                Some(_barrier) => {
                    let current = agents.get(session_id).is_some_and(|agent| {
                        manager::codex_onboarding::exact_runtime_generation_matches(
                            agent.runtime_generation,
                            runtime_generation,
                        ) && recovery
                            .is_none_or(|capture| Arc::ptr_eq(&agent.config, &capture.config))
                    });
                    if !current {
                        (false, Ok(None))
                    } else if recovery.is_some_and(|capture| {
                        capture
                            .publication
                            .committed_recovery_native_id(session_id)
                            .is_ok()
                    }) {
                        // The operation and saved identity are already durable.
                        // Retain that identity and fence late status from the
                        // stopped runtime by replacing its status incarnation.
                        let mut agents = agents;
                        let agent = agents
                            .get_mut(session_id)
                            .expect("checked captured recovery");
                        let runtime = super::take_agent_runtime_for_termination(agent);
                        super::replace_agent_status_incarnation(agent, "Error");
                        let generation = runtime.runtime_generation;
                        (
                            false,
                            Ok(Some(DetachedProvisionalCodex {
                                shell: None,
                                stop_guard: registration
                                    .take()
                                    .expect("retained captured stop")
                                    .capture(runtime),
                                generation,
                                order_index: 0,
                            })),
                        )
                    } else {
                        let mut agents = agents;
                        let mut order = order;
                        let mut agent = agents
                            .remove(session_id)
                            .expect("checked provisional agent");
                        let order_index = order
                            .iter()
                            .position(|id| id == session_id)
                            .unwrap_or(order.len());
                        order.retain(|id| id != session_id);
                        let generation = agent.runtime_generation;
                        let stop_guard = registration
                            .take()
                            .expect("rollback registration retained for current runtime")
                            .capture(super::take_agent_runtime_for_termination(&mut agent));
                        let detached = DetachedProvisionalCodex {
                            shell: Some(agent),
                            stop_guard,
                            generation,
                            order_index,
                        };
                        let snapshot = manager::state_configs_snapshot(&agents, &order);
                        if let Err(error) = manager::try_save_state_snapshot_unlocked(&snapshot) {
                            return Err(DetachProvisionalError::Persistence { detached, error });
                        }
                        (false, Ok(Some(detached)))
                    }
                }
                None => (true, Ok(None)),
            }
        };
        drop(lifecycle);
        if !barrier_busy {
            return result;
        }
        if let Err(error) = tokio::task::spawn_blocking(|| {
            wardian_core::agent_replacement::acquire_agent_roster_barrier(true).map(drop)
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
        {
            return Err(DetachProvisionalError::Infrastructure {
                registration: registration
                    .take()
                    .expect("rollback registration retained while waiting for roster barrier"),
                error,
            });
        }
    }
}

pub(crate) async fn rollback_captured_recovery<R: Runtime>(
    app: &AppHandle<R>,
    capture: &CapturedRecoveryRuntime,
    registration: crate::manager::codex_stop::StopRegistration,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let id = &capture.session_id;
    let (stop, roster_error) = match detach_matching_codex(
        &state,
        id,
        capture.runtime_generation,
        registration.without_terminal_cleanup(),
        Some(capture),
    )
    .await
    {
        Ok(detached) => (
            detached.map(|detached| detached.stop_guard.begin_stop()),
            None,
        ),
        Err(DetachProvisionalError::Persistence { detached, error }) => {
            let DetachedProvisionalCodex {
                mut shell,
                stop_guard,
                order_index,
                ..
            } = detached;
            let stop = stop_guard.begin_stop();
            if let Some(shell) = shell.as_mut() {
                super::replace_agent_status_incarnation(shell, "Error");
            }
            let retained = retain_failed_detached_roster(&state, id, &mut shell, order_index)
                .await
                .err();
            let error = retained.map_or(error.clone(), |retained| format!("{error}; {retained}"));
            (Some(stop), Some(error))
        }
        Err(DetachProvisionalError::Infrastructure {
            registration,
            error,
        }) => {
            let _lifecycle = state.lock_agent_lifecycle(id).await;
            let mut agents = state.agents.lock().await;
            let stop = agents
                .get_mut(id)
                .filter(|agent| {
                    agent.runtime_generation == Some(capture.runtime_generation)
                        && Arc::ptr_eq(&agent.config, &capture.config)
                })
                .map(|agent| {
                    let runtime = super::take_agent_runtime_for_termination(agent);
                    super::replace_agent_status_incarnation(agent, "Error");
                    registration.capture(runtime).begin_stop()
                });
            (stop, Some(error))
        }
    };
    let (terminal_error, stop_error) =
        finish_captured_recovery_stop(app, &state, id, capture.runtime_generation, stop).await;
    if roster_error.is_none() && terminal_error.is_none() && stop_error.is_none() {
        Ok(())
    } else {
        Err(manager::codex_onboarding::format_cleanup_errors(
            "Codex recovery runtime cleanup",
            roster_error,
            terminal_error,
            stop_error,
        ))
    }
}

async fn finish_captured_recovery_stop<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    id: &str,
    generation: u64,
    stop: Option<crate::manager::codex_stop::StopHandle>,
) -> (Option<String>, Option<String>) {
    // Pause can hold lifecycle while awaiting this stop. Start the retained
    // worker before taking lifecycle again to remove only our terminal.
    use crate::state::terminal_session::TerminalBrokerError;
    let terminal_error = {
        let _lifecycle = state.lock_agent_lifecycle(id).await;
        match state
            .terminal_sessions
            .terminate_and_remove_runtime(id, generation)
            .await
        {
            Ok(())
            | Err(
                TerminalBrokerError::SessionNotFound
                | TerminalBrokerError::StaleRuntimeGeneration { .. },
            ) => None,
            Err(error) => Some(error.to_string()),
        }
    };
    let stop_error = if let Some(stop) = stop {
        let result = stop.wait().await.err();
        let _ = app.emit("agents-updated", ());
        result
    } else {
        None
    };
    (terminal_error, stop_error)
}

async fn persist_current_provisional_roster(state: &AppState) -> Result<(), String> {
    loop {
        let (barrier_busy, result) = {
            let agents = state.agents.lock().await;
            let order = state.agent_order.lock().await;
            match wardian_core::agent_replacement::acquire_agent_roster_barrier(false)
                .map_err(|error| error.to_string())?
            {
                Some(_barrier) => {
                    let snapshot = manager::state_configs_snapshot(&agents, &order);
                    (false, manager::try_save_state_snapshot_unlocked(&snapshot))
                }
                None => (true, Ok(())),
            }
        };
        if !barrier_busy {
            return result;
        }
        tokio::task::spawn_blocking(|| {
            wardian_core::agent_replacement::acquire_agent_roster_barrier(true).map(drop)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    }
}

async fn persist_provisional_codex_roster(
    state: &AppState,
    session_id: &str,
    runtime_generation: Option<u64>,
) -> Result<(), String> {
    loop {
        let lifecycle = state.lock_agent_lifecycle(session_id).await;
        let (barrier_busy, result) = {
            match wardian_core::agent_replacement::acquire_agent_roster_barrier(false)
                .map_err(|error| error.to_string())?
            {
                Some(_barrier) => {
                    let agents = state.agents.lock().await;
                    let order = state.agent_order.lock().await;
                    let current = agents
                        .get(session_id)
                        .is_some_and(|agent| agent.runtime_generation == runtime_generation);
                    if !current {
                        (
                            false,
                            Err("provisional Codex runtime became stale before persistence".into()),
                        )
                    } else {
                        let snapshot = manager::state_configs_snapshot(&agents, &order);
                        (false, manager::try_save_state_snapshot_unlocked(&snapshot))
                    }
                }
                None => (true, Ok(())),
            }
        };
        drop(lifecycle);
        if !barrier_busy {
            return result;
        }
        tokio::task::spawn_blocking(|| {
            wardian_core::agent_replacement::acquire_agent_roster_barrier(true).map(drop)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    }
}

async fn retain_failed_detached_codex(
    app: &AppHandle,
    state: &AppState,
    session_id: &str,
    provider_generation: u64,
    failure: String,
    mut detached: DetachedProvisionalCodex,
) -> Result<(), String> {
    let status = detached
        .shell
        .as_ref()
        .map(|shell| shell.current_status.clone())
        .ok_or_else(|| "failed Codex roster shell was already retained".to_string())?;
    manager::set_agent_status(app, session_id, &status, "Error");
    let roster_error =
        retain_failed_detached_roster(state, session_id, &mut detached.shell, detached.order_index)
            .await
            .err();
    state
        .interactions
        .record_provider_input_state(
            session_id,
            provider_generation,
            wardian_core::control::ProviderInputReadiness::Unavailable,
            None,
        )
        .await;
    let terminal_error = if let Some(generation) = detached.generation {
        state
            .terminal_sessions
            .terminate_and_remove_runtime(session_id, generation)
            .await
            .err()
            .map(|error| error.to_string())
    } else {
        None
    };
    let stop_error = detached.stop_guard.begin_stop().wait().await.err();
    let _ = app.emit("agents-updated", ());
    match (roster_error, terminal_error, stop_error) {
        (None, None, None) => Err(failure),
        (roster, terminal, stop) => Err(manager::codex_onboarding::format_cleanup_errors(
            &failure, roster, terminal, stop,
        )),
    }
}

async fn retain_failed_detached_roster(
    state: &AppState,
    session_id: &str,
    shell: &mut Option<ActiveAgent>,
    order_index: usize,
) -> Result<(), String> {
    loop {
        let _lifecycle = state.lock_agent_lifecycle(session_id).await;
        let (barrier_busy, result) = {
            match wardian_core::agent_replacement::acquire_agent_roster_barrier(false)
                .map_err(|error| error.to_string())?
            {
                Some(_barrier) => {
                    let mut agents = state.agents.lock().await;
                    let mut order = state.agent_order.lock().await;
                    if !agents.contains_key(session_id) {
                        let shell = shell.take().expect("checked detached provisional shell");
                        agents.insert(session_id.to_string(), shell);
                        let index = order_index.min(order.len());
                        order.insert(index, session_id.to_string());
                    }
                    let snapshot = manager::state_configs_snapshot(&agents, &order);
                    (false, manager::try_save_state_snapshot_unlocked(&snapshot))
                }
                None => (true, Ok(())),
            }
        };
        drop(_lifecycle);
        if !barrier_busy {
            return result;
        }
        tokio::task::spawn_blocking(|| {
            wardian_core::agent_replacement::acquire_agent_roster_barrier(true).map(drop)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    }
}

async fn retain_failed_provisional_codex(
    app: &AppHandle,
    state: &AppState,
    session_id: &str,
    provider_generation: u64,
    runtime_generation: u64,
    registration: crate::manager::codex_stop::StopRegistration,
    failure: String,
) -> Result<(), String> {
    let (stop_guard, generation, status) = {
        let _lifecycle = state.lock_agent_lifecycle(session_id).await;
        let mut agents = state.agents.lock().await;
        let Some(agent) = agents.get_mut(session_id) else {
            return Ok(());
        };
        if !manager::codex_onboarding::exact_runtime_generation_matches(
            agent.runtime_generation,
            runtime_generation,
        ) {
            return Ok(());
        }
        let status = agent.current_status.clone();
        manager::set_agent_status(app, session_id, &status, "Error");
        let generation = agent.runtime_generation;
        let detached = super::take_agent_runtime_for_termination(agent);
        let stop_guard = registration.capture(detached);
        (stop_guard, generation, status)
    };

    let roster_error = persist_current_provisional_roster(state).await.err();
    state
        .interactions
        .record_provider_input_state(
            session_id,
            provider_generation,
            wardian_core::control::ProviderInputReadiness::Unavailable,
            None,
        )
        .await;
    let terminal_error = if let Some(generation) = generation {
        state
            .terminal_sessions
            .terminate_and_remove_runtime(session_id, generation)
            .await
            .err()
            .map(|error| error.to_string())
    } else {
        None
    };
    let stop_error = stop_guard.begin_stop().wait().await.err();
    manager::set_agent_status(app, session_id, &status, "Error");
    let _ = app.emit("agents-updated", ());
    if roster_error.is_none() && terminal_error.is_none() && stop_error.is_none() {
        Ok(())
    } else {
        Err(manager::codex_onboarding::format_cleanup_errors(
            &failure,
            roster_error,
            terminal_error,
            stop_error,
        ))
    }
}

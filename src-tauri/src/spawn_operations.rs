use crate::commands::agent::{PreparedAgentSpawn, RecoveryBootstrap, RegisteredAgentSpawn};
use crate::state::AppState;
use tauri::{AppHandle, Manager};

pub(crate) mod recovery;
pub(crate) mod startup;

const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) fn recover_after_owner_acquired() -> Result<(), String> {
    wardian_core::agent_spawn::recover_after_owner_acquired()?;
    // A sealed deletion is metadata-only and precedes ordinary name repair or
    // restore. Unsealed dispositions retain their exclusion without replay.
    if let Err(error) = crate::commands::agent::recover_bound_removals() {
        crate::manager::log_debug(&format!(
            "[WARDIAN] bound deletion recovery retained: {error}"
        ));
    }
    let recovered = persisted_roster().and_then(|roster| {
        wardian_core::agent_spawn::recover_legacy_names(&roster)?;
        wardian_core::agent_spawn::recover_first_native_bindings(&roster)
    });
    if let Err(error) = recovered {
        // Each repair transaction is atomic. Its pending owner link already
        // excludes restore, including when the stores cannot be read/repaired.
        crate::manager::log_debug(&format!("[WARDIAN] legacy name recovery retained: {error}"));
    }
    if let Err(error) = recovery::saved::reconcile_before_restore() {
        crate::manager::log_debug(&format!(
            "[WARDIAN] saved Codex registrations retained: {}",
            error.code
        ));
    }
    Ok(())
}

/// Read the actual separately published roster. An unreadable or malformed
/// roster cannot supply name-ownership recovery evidence.
pub(crate) fn persisted_roster() -> Result<Vec<wardian_core::models::AgentConfig>, String> {
    let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
    match std::fs::read(home.join("settings/state.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Could not decode persisted agent roster".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err("Could not read persisted agent roster".to_string()),
    }
}

pub(crate) fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let queued = tokio::task::spawn_blocking(wardian_core::agent_spawn::queued_operation_ids)
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result);
        match queued {
            Ok(operation_ids) => {
                for operation_id in operation_ids {
                    schedule(app.clone(), operation_id);
                }
            }
            Err(error) => crate::manager::log_debug(&format!(
                "[WARDIAN] durable spawn queue recovery failed: {error}"
            )),
        }
    });
}

pub(crate) fn schedule(app: AppHandle, operation_id: String) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Ok(_permit) = state.spawn_operation_slots.clone().acquire_owned().await else {
            return;
        };
        run_operation(app, operation_id).await;
    });
}

/// Detach authorization and dispatch together from the control request. A
/// lost response must not cancel a committed attempt or authorize another.
pub(crate) async fn recover_launch(
    app: AppHandle,
    request: wardian_core::agent_spawn::recovery::Request,
) -> Result<
    wardian_core::agent_spawn::recovery::LaunchAccepted,
    wardian_core::agent_spawn::recovery::Blocker,
> {
    use wardian_core::agent_spawn::recovery::Blocker;
    tauri::async_runtime::spawn(async move {
        let slots = app.state::<AppState>().spawn_operation_slots.clone();
        recovery::replay_or_admit_launch(slots, request, |permit, request| async move {
            let state = app.state::<AppState>();
            let (receipt, prepared, bootstrap) = recovery::admit_launch(&state, request).await?;
            let outcome =
                WorkerOutcomeGuard::new(&receipt.operation_id, &receipt.accepted_attempt_id);
            tauri::async_runtime::spawn(async move {
                let _permit = permit;
                launch_operation(app, outcome, prepared, Some(bootstrap)).await;
            });
            Ok(receipt)
        })
        .await
    })
    .await
    .map_err(|_| {
        Blocker::new(
            "spawn_recovery_worker_unavailable",
            "The guarded spawn worker could not be reached.",
        )
    })?
}

pub(crate) async fn wait_for_operation(
    operation_id: &str,
    timeout_ms: u64,
) -> Result<
    (
        wardian_core::agent_spawn::AgentSpawnOperation,
        bool,
        tokio::time::Instant,
    ),
    crate::control::ControlError,
> {
    if timeout_ms > wardian_core::agent_spawn::MAX_OBSERVER_WAIT_MS {
        return Err(crate::control::ControlError::bad_request(format!(
            "spawn observer wait is limited to {} ms",
            wardian_core::agent_spawn::MAX_OBSERVER_WAIT_MS
        )));
    }
    let operation_id = operation_id.to_string();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let id = operation_id.clone();
        let operation = observe_before_deadline(
            deadline,
            tokio::task::spawn_blocking(move || wardian_core::agent_spawn::get(&id)),
        )
        .await?
        .map_err(|error| {
            crate::control::ControlError::request_failed(format!(
                "spawn operation lookup failed: {error}"
            ))
        })?
        .map_err(crate::control::ControlError::request_failed)?
        .ok_or_else(|| crate::control::ControlError::not_found("spawn operation not found"))?;
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok((operation, true, deadline));
        }
        if operation.state.is_terminal() {
            return Ok((operation, false, deadline));
        }
        tokio::time::sleep(POLL_INTERVAL.min(deadline - now)).await;
        if tokio::time::Instant::now() >= deadline {
            return Ok((operation, true, deadline));
        }
    }
}

/// How long one request observes closure. The cancellation itself has no limit.
const CANCEL_OBSERVATION: std::time::Duration = std::time::Duration::from_secs(15);

/// Forbid publication of one exact starting attempt, then stop its processes.
/// The returned operation shows closure only when it was positively observed.
pub(crate) async fn cancel_starting(
    operation_id: String,
    expected_attempt: String,
) -> Result<wardian_core::agent_spawn::AgentSpawnOperation, crate::control::ControlError> {
    use crate::control::ControlError;
    use wardian_core::agent_spawn::startup::{request_cancellation, CancelDecision};
    let (id, attempt) = (operation_id.clone(), expected_attempt.clone());
    let decision = tokio::task::spawn_blocking(move || request_cancellation(&id, &attempt))
        .await
        .map_err(|error| ControlError::request_failed(error.to_string()))?
        .map_err(ControlError::request_failed)?
        .ok_or_else(|| ControlError::not_found("spawn operation not found"))?;
    let refuse = |code: &'static str, message: &str| Err(ControlError::coded(code, message));
    match decision {
        CancelDecision::Cancelled => {}
        CancelDecision::Published => {
            return refuse(
                "spawn_already_published",
                "The agent was already published. Pause the agent to stop it.",
            )
        }
        CancelDecision::AttemptChanged => {
            return refuse(
                "spawn_attempt_changed",
                "The spawn operation is not on the expected attempt.",
            )
        }
        CancelDecision::NotLaunching => {
            return refuse("spawn_not_starting", "The attempt is not starting.")
        }
        CancelDecision::UnsupportedProvider => {
            return refuse(
                "spawn_cancel_unsupported",
                "Only a starting Codex agent can be cancelled.",
            )
        }
    }
    if let Some(recorded) = startup::signal_cancelled(operation_id.clone(), expected_attempt) {
        // Dropping this observer leaves the recorder and the cleanup running.
        let _ = tokio::time::timeout(CANCEL_OBSERVATION, recorded).await;
    }
    tokio::task::spawn_blocking(move || wardian_core::agent_spawn::get(&operation_id))
        .await
        .map_err(|error| ControlError::request_failed(error.to_string()))?
        .map_err(ControlError::request_failed)?
        .ok_or_else(|| ControlError::not_found("spawn operation not found"))
}

/// An observer budget never cancels or replays the admitted spawn worker.
pub(crate) async fn observe_before_deadline<T>(
    deadline: tokio::time::Instant,
    observation: impl std::future::Future<Output = T>,
) -> Result<T, crate::control::ControlError> {
    tokio::time::timeout_at(deadline, observation)
        .await
        .map_err(|_| {
            crate::control::ControlError::coded(
                "wait_timeout",
                "spawn observation deadline expired",
            )
        })
}

struct WorkerOutcomeGuard {
    operation_id: String,
    attempt_id: String,
    terminal: bool,
    startup: std::sync::Arc<startup::StartupAttempt>,
}

impl WorkerOutcomeGuard {
    fn new(operation_id: &str, attempt_id: &str) -> Self {
        Self {
            operation_id: operation_id.into(),
            attempt_id: attempt_id.into(),
            terminal: false,
            startup: startup::StartupAttempt::register(operation_id, attempt_id),
        }
    }
}

impl Drop for WorkerOutcomeGuard {
    fn drop(&mut self) {
        if !self.terminal {
            let _ = wardian_core::agent_spawn::mark_outcome_unknown(
                &self.operation_id,
                &self.attempt_id,
            );
        }
        self.startup.close();
    }
}

async fn run_operation(app: AppHandle, operation_id: String) {
    let operation_key = operation_id.clone();
    let claimed = tokio::task::spawn_blocking(move || {
        wardian_core::agent_spawn::claim_queued(&operation_key)
    })
    .await;
    let plan = match claimed {
        Ok(Ok(Some(plan))) => plan,
        Ok(Ok(None)) => return,
        Ok(Err(error)) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation claim failed for {operation_id}: {error}"
            ));
            return;
        }
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation claim worker failed for {operation_id}: {error}"
            ));
            return;
        }
    };
    let Some(attempt_id) = plan.attempt_id.clone() else {
        crate::manager::log_debug(&format!(
            "[WARDIAN] claimed spawn operation {operation_id} has no attempt id"
        ));
        let _ = tokio::task::spawn_blocking(move || {
            wardian_core::agent_spawn::mark_orphaned_claim_unknown(&operation_id)
        })
        .await;
        return;
    };
    let mut outcome_guard = WorkerOutcomeGuard::new(&operation_id, &attempt_id);

    let preparation_plan = plan.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        crate::commands::agent::prepare_durable_agent_spawn(
            preparation_plan.request.clone(),
            preparation_plan,
        )
    })
    .await;
    let prepared = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(error)) => {
            let (code, message) = safe_preflight_error(&error);
            let operation_key = operation_id.clone();
            let attempt_key = attempt_id.clone();
            let result = tokio::task::spawn_blocking(move || {
                wardian_core::agent_spawn::fail_before_launch(
                    &operation_key,
                    &attempt_key,
                    code,
                    message,
                )
            })
            .await;
            if matches!(result, Ok(Ok(true))) {
                outcome_guard.terminal = true;
            }
            return;
        }
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation preparation worker failed for {operation_id}: {error}"
            ));
            return;
        }
    };
    launch_operation(app, outcome_guard, prepared, None).await;
}

async fn launch_operation(
    app: AppHandle,
    outcome: WorkerOutcomeGuard,
    prepared: PreparedAgentSpawn,
    recovery: Option<RecoveryBootstrap>,
) {
    let state = app.state::<AppState>();
    finish_prepared_operation(
        state.inner(),
        outcome,
        prepared,
        recovery,
        |prepared, recovery, startup| {
            crate::commands::agent::launch_prepared_agent_spawn(
                prepared,
                state.inner(),
                &app,
                None,
                Some(startup),
                recovery,
            )
        },
    )
    .await;
}

async fn finish_prepared_operation<F>(
    state: &AppState,
    mut outcome_guard: WorkerOutcomeGuard,
    prepared: PreparedAgentSpawn,
    recovery: Option<RecoveryBootstrap>,
    launch: impl FnOnce(
        PreparedAgentSpawn,
        Option<RecoveryBootstrap>,
        std::sync::Arc<startup::StartupAttempt>,
    ) -> F,
) where
    F: std::future::Future<Output = Result<RegisteredAgentSpawn, String>>,
{
    let operation_id = &outcome_guard.operation_id;
    let attempt_id = &outcome_guard.attempt_id;
    let guarded = recovery.is_some();
    let recovery_model = recovery.as_ref().and(prepared.config.model.clone());
    let operation_key = operation_id.clone();
    let attempt_key = attempt_id.clone();
    match tokio::task::spawn_blocking(move || {
        wardian_core::agent_spawn::mark_launching(&operation_key, &attempt_key)
    })
    .await
    {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return,
        Ok(Err(error)) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation launch fence failed for {operation_id}: {error}"
            ));
            return;
        }
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation launch fence worker failed for {operation_id}: {error}"
            ));
            return;
        }
    }

    let agent = launch(prepared, recovery, outcome_guard.startup.clone()).await;
    let registration = match agent {
        Ok(agent) => agent,
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] spawn operation {operation_id} outcome is unconfirmed: {}",
                safe_launch_error(&error)
            ));
            let operation_key = operation_id.clone();
            let attempt_key = attempt_id.clone();
            if matches!(
                tokio::task::spawn_blocking(move || {
                    wardian_core::agent_spawn::mark_outcome_unknown(&operation_key, &attempt_key)
                })
                .await,
                Ok(Ok(true))
            ) {
                outcome_guard.terminal = true;
            }
            return;
        }
    };
    if guarded == registration.recovery.is_some()
        && commit_spawn_registration(
            state,
            &registration,
            recovery_model,
            operation_id,
            attempt_id,
        )
        .await
    {
        outcome_guard.terminal = true;
        if let Some(recovery) = registration.recovery {
            recovery.publish_input_after_commit().await;
        }
    } else if let Some(recovery) = registration.recovery {
        // Registration verification releases the lifecycle and roster guards
        // before exact rollback can reacquire them.
        recovery.cleanup_after_failed_registration().await;
    }
}

async fn commit_spawn_registration(
    state: &AppState,
    registration: &RegisteredAgentSpawn,
    recovery_model: Option<String>,
    operation_id: &str,
    attempt_id: &str,
) -> bool {
    let agent = &registration.config;

    let _lifecycle = state.lock_agent_lifecycle(&agent.session_id).await;
    let _roster = match crate::manager::roster_io::acquire_roster_barrier().await {
        Ok(barrier) => barrier,
        Err(_) => return false,
    };
    let agent = {
        let agents = state.agents.lock().await;
        let Some(active) = agents.get(&agent.session_id) else {
            return false;
        };
        if !registration.matches(active) {
            return false;
        }
        let config = active
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        drop(agents);
        config
    };
    if recovery_model.as_ref().is_some_and(|model| {
        agent.model.as_ref() != Some(model) || registration.config.model.as_ref() != Some(model)
    }) {
        return false;
    }
    let Some(home) = crate::utils::fs::get_wardian_home() else {
        return false;
    };
    let state_path = home.join("settings").join("state.json");
    let expected_session_id = agent.session_id.clone();
    let expected_session_name = agent.session_name.clone();
    let expected_provider = agent.provider.clone();
    let expected_class = agent.agent_class.clone();
    let expected_folder = agent.folder.clone();
    let expected_resume = agent.resume_session.clone();
    let expected_pending_pi = agent.pending_pi_session_id().map(str::to_owned);
    let saved_model = recovery_model.clone();
    let saved = tokio::task::spawn_blocking(move || {
        std::fs::read_to_string(state_path)
            .ok()
            .and_then(|text| {
                serde_json::from_str::<Vec<wardian_core::models::AgentConfig>>(&text).ok()
            })
            .is_some_and(|configs| {
                configs.iter().any(|config| {
                    config.session_id == expected_session_id
                        && config.session_name == expected_session_name
                        && config.provider == expected_provider
                        && config.agent_class == expected_class
                        && config.folder == expected_folder
                        && config.resume_session == expected_resume
                        // The roster persists a pending Pi reservation. For other
                        // launches the fresh marker belongs to live capture provenance.
                        && config.pending_pi_session_id() == expected_pending_pi.as_deref()
                        && saved_model
                            .as_ref()
                            .is_none_or(|model| config.model.as_ref() == Some(model))
                })
            })
    })
    .await
    .unwrap_or(false);
    if !saved {
        return false;
    }
    let current = {
        let agents = state.agents.lock().await;
        agents.get(&agent.session_id).is_some_and(|active| {
            registration.matches(active)
                && recovery_model.as_ref().is_none_or(|model| {
                    active
                        .config
                        .lock()
                        .is_ok_and(|config| config.model.as_ref() == Some(model))
                })
        })
    };
    if !current {
        return false;
    }
    let operation_key = operation_id.to_owned();
    let attempt_key = attempt_id.to_owned();
    let provider_session_id = agent
        .resume_session
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(agent.fresh_provider_session_id.as_deref())
        .map(str::to_string);
    let recovery_publication = registration
        .recovery
        .as_ref()
        .map(|recovery| recovery.publication().clone());
    match tokio::task::spawn_blocking(move || {
        let _lifecycle = _lifecycle;
        let _roster = _roster;
        if let Some(publication) = recovery_publication {
            publication.commit_recovery_registration(
                &operation_key,
                &attempt_key,
                provider_session_id.as_deref(),
            )
        } else {
            wardian_core::agent_spawn::mark_registered(
                &operation_key,
                &attempt_key,
                provider_session_id.as_deref(),
            )
        }
    })
    .await
    {
        Ok(Ok(true)) => return true,
        Ok(Ok(false)) => crate::manager::log_debug(&format!(
            "[WARDIAN] spawn operation {operation_id} registration did not match its durable plan"
        )),
        Ok(Err(error)) => crate::manager::log_debug(&format!(
            "[WARDIAN] spawn operation {operation_id} registration commit failed: {error}"
        )),
        Err(error) => crate::manager::log_debug(&format!(
            "[WARDIAN] spawn operation {operation_id} registration worker failed: {error}"
        )),
    }
    false
}

fn safe_preflight_error(error: &str) -> (&'static str, &'static str) {
    let lower = error.to_ascii_lowercase();
    if lower.contains("class") {
        (
            "invalid_class",
            "Agent class validation failed before launch.",
        )
    } else if lower.contains("workspace") || lower.contains("folder") {
        (
            "invalid_workspace",
            "Workspace validation failed before launch.",
        )
    } else if lower.contains("provider") {
        (
            "provider_unavailable",
            "Provider validation failed before launch.",
        )
    } else {
        (
            "spawn_validation_failed",
            "Spawn request validation failed before launch.",
        )
    }
}

fn safe_launch_error(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("bootstrap") || lower.contains("session") {
        "provider bootstrap did not produce a verified registration"
    } else if lower.contains("roster") || lower.contains("persist") {
        "normal roster publication did not complete"
    } else {
        "provider launch or registration did not complete"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wardian_core::agent_spawn::AgentSpawnState;

    #[tokio::test]
    async fn ordinary_codex_spawn_registers_after_the_observer_expires() {
        use crate::control::test_support::TestWardianHome;
        use wardian_core::{
            agent_spawn::{self, AgentSpawnRequest},
            db::{self, AgentUpsert},
            models::AgentConfig,
        };

        let home = TestWardianHome::new_async().await;
        let state = AppState::new();
        let agent_id = agent_spawn::new_operation_id();
        let native_id = agent_spawn::new_operation_id();
        let operation_id = agent_spawn::new_operation_id();
        let config = AgentConfig {
            session_id: agent_id.clone(),
            session_name: "late-codex-fixture".into(),
            agent_class: "Coder".into(),
            provider: "codex".into(),
            folder: home.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let request = AgentSpawnRequest {
            name: Some(config.session_name.clone()),
            class: config.agent_class.clone(),
            provider: config.provider.clone(),
            workspace: Some(config.folder.clone()),
            model: None,
            reasoning_effort: None,
        };
        agent_spawn::admit(&operation_id, &request, &agent_id, None).unwrap();
        let attempt = agent_spawn::claim_queued(&operation_id)
            .unwrap()
            .unwrap()
            .attempt_id
            .unwrap();
        assert!(agent_spawn::set_prepared_identity(
            &operation_id,
            &attempt,
            &config.agent_class,
            &config.folder,
        )
        .unwrap());
        assert!(agent_spawn::mark_launching(&operation_id, &attempt).unwrap());
        assert!(
            agent_spawn::record_provider_session_id(&operation_id, &attempt, &native_id).unwrap()
        );

        assert_eq!(
            observe_before_deadline(tokio::time::Instant::now(), std::future::pending::<()>())
                .await
                .unwrap_err()
                .code(),
            "wait_timeout"
        );
        let launching = agent_spawn::get(&operation_id).unwrap().unwrap();
        assert_eq!(launching.state, AgentSpawnState::Launching);
        assert_eq!(launching.attempt_id.as_deref(), Some(attempt.as_str()));

        let mut config = config;
        crate::manager::apply_provider_identity("codex", &mut config, &native_id).unwrap();
        assert_eq!(
            config.fresh_provider_session_id.as_deref(),
            Some(native_id.as_str())
        );
        let mut active = crate::restored_agent_without_process(
            config.clone(),
            "Idle",
            String::new(),
            None,
            None,
        );
        active.runtime_generation = Some(42);
        let registration = RegisteredAgentSpawn {
            config: config.clone(),
            config_handle: active.config.clone(),
            runtime_generation: active.runtime_generation,
            recovery: None,
        };
        state.agents.lock().await.insert(agent_id.clone(), active);
        db::upsert_agent(&AgentUpsert {
            session_id: &agent_id,
            session_name: &config.session_name,
            description: "",
            agent_class: &config.agent_class,
            provider: &config.provider,
            workspace: Some(&config.folder),
            project: None,
            is_off: false,
            created_at: None,
        })
        .unwrap();

        let mut wrong = config.clone();
        wrong.resume_session = Some(agent_spawn::new_operation_id());
        crate::manager::try_save_state_snapshot(&[wrong]).unwrap();
        assert!(
            !commit_spawn_registration(&state, &registration, None, &operation_id, &attempt).await
        );
        crate::manager::try_save_state_snapshot(std::slice::from_ref(&config)).unwrap();
        let saved = persisted_roster().unwrap().pop().unwrap();
        assert_eq!(saved.resume_session.as_deref(), Some(native_id.as_str()));
        assert_eq!(saved.fresh_provider_session_id, None);
        assert!(
            commit_spawn_registration(&state, &registration, None, &operation_id, &attempt).await
        );

        let (registered, timed_out, _) = wait_for_operation(&operation_id, 5_000).await.unwrap();
        assert!(!timed_out);
        assert_eq!(registered.state, AgentSpawnState::Registered);
        assert_eq!(registered.attempt_id.as_deref(), Some(attempt.as_str()));
        assert_eq!(
            registered.provider_session_id.as_deref(),
            Some(native_id.as_str())
        );
        assert_eq!(registered.error_code, None);
        let claim: (String, String) = db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT owner_kind,owner_id FROM agent_name_claims WHERE session_name=?1",
                [&config.session_name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();
        assert_eq!(claim, ("agent".into(), agent_id));
    }

    #[test]
    fn preflight_diagnostics_never_persist_paths_or_provider_output() {
        assert_eq!(
            safe_preflight_error("workspace not found at C:/private/project"),
            (
                "invalid_workspace",
                "Workspace validation failed before launch."
            )
        );
        assert_eq!(
            safe_launch_error("provider emitted token at C:/private/provider.log"),
            "provider launch or registration did not complete"
        );
    }

    #[test]
    fn interrupted_worker_outcome_is_not_reported_as_registered() {
        let state = AgentSpawnState::OutcomeUnknown;
        assert!(state.is_terminal());
        assert_ne!(state, AgentSpawnState::Registered);
    }
}

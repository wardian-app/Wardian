//! The automation schedule invoker: a periodic tick loop that fires due schedules
//! through the 6a run path with the live executor.

use crate::automation::runs;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use wardian_core::automation::Blueprint;
use wardian_core::engine::{
    store::{append_event, read_checkpoint, read_events, write_checkpoint},
    Engine, EngineError, Event, EventKind, RunState, RunStatus,
};
use wardian_core::models::InvocationKind;
use wardian_core::schedule::{
    current_scheduled_runs, persist_tick, prepare_pending_fire, publish_prepared_schedule_run,
    reconcile_persisted_startup, schedule_preparation_directory, settle_scheduled_run, FireRequest,
};

const TICK_SECS: u64 = 5;

fn resolve_provider(req: &FireRequest) -> String {
    req.provider.clone().unwrap_or_else(|| {
        crate::utils::load_shell_settings()
            .map(|settings| settings.default_provider)
            .unwrap_or_else(|_| "codex".to_string())
    })
}

/// Everything needed to launch one scheduled run, resolved from a `FireRequest`.
pub struct ResolvedFire {
    pub blueprint: Blueprint,
    pub run_id: String,
    pub run_root: PathBuf,
    pub provider: String,
    pub workspace: PathBuf,
    pub input: serde_json::Value,
    pub bindings: HashMap<String, String>,
    pub assignments: wardian_core::models::AutomationAssignments,
}

/// Resolve a `FireRequest` into launch parameters without touching Tauri state.
///
/// Blueprint lookup uses the same recursive-by-id resolver as the manual run
/// path (`commands::automation::resolve_blueprint_path`, backed by
/// `wardian_core::automation::resolve_blueprint_path`), so a scheduled run can
/// find a blueprint nested in a library subfolder, not just one that sits
/// flat in `library/automations` with a filename matching its id.
pub fn resolve_fire(req: &FireRequest) -> Result<ResolvedFire, String> {
    let path = wardian_core::automation::resolve_blueprint_path(&req.blueprint_id)
        .ok_or_else(|| format!("could not resolve blueprint path for {}", req.blueprint_id))?;
    let blueprint = wardian_core::automation::parse_file(&path)
        .map_err(|err| format!("parse failed: {err}"))?;
    let report = wardian_core::automation::validate(&blueprint);
    if !report.is_valid() {
        let diagnostics = serde_json::to_string(&report.diagnostics)
            .map_err(|error| format!("could not serialize validation diagnostics: {error}"))?;
        return Err(format!(
            "blueprint {} is invalid: {diagnostics}",
            req.blueprint_id
        ));
    }
    let run_id = req.run_id.clone();
    let run_root = wardian_core::paths::automation_run_dir(&blueprint.id, &run_id)
        .ok_or_else(|| "could not resolve run directory".to_string())?;
    let provider = resolve_provider(req);
    let workspace = req
        .workspace
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| run_root.clone());
    Ok(ResolvedFire {
        blueprint,
        run_id,
        run_root,
        provider,
        workspace,
        input: req.input.clone(),
        bindings: req.bindings.clone(),
        assignments: wardian_core::automation::assignment::normalize_assignments(
            Some(req.assignments.clone()),
            &req.bindings,
            InvocationKind::Scheduled,
        ),
    })
}

enum PreparedFire {
    Launch(Box<PreparedLaunch>),
    Settled,
}

struct PreparedLaunch {
    request: FireRequest,
    resolved: ResolvedFire,
    state: RunState,
    /// Held from before the run is published until its driver returns, also
    /// while a failed handoff waits for the next tick.
    driver: wardian_core::RunDriverGuard,
}

const WITHHELD_LAUNCH: &str = "scheduled occurrence ended before dispatch";

/// Resolve an abandoned in-process publication without touching any run that
/// has since advanced. A failed metadata write can be retried without appending
/// another failure event.
fn settle_withheld_launch(launch: &PreparedLaunch) -> std::io::Result<bool> {
    let root = &launch.resolved.run_root;
    let Some(state) = read_checkpoint(root).map_err(std::io::Error::other)? else {
        return Ok(false);
    };
    if state == launch.state {
        runs::mark_run_failed(root, WITHHELD_LAUNCH).map_err(std::io::Error::other)?;
    } else if state.run_id != launch.request.run_id
        || state.blueprint_id != launch.request.blueprint_id
        || state.status != RunStatus::Failed
        || state.failure.as_deref() != Some(WITHHELD_LAUNCH)
    {
        return Ok(false);
    }
    settle_scheduled_run(
        &launch.request.schedule_id,
        &launch.request.run_id,
        "failed".into(),
        Some(WITHHELD_LAUNCH.into()),
    )?;
    Ok(true)
}

/// Prepare the checkpoint while the persisted occurrence is exclusively held.
/// The driver is only called after the schedule file commits intent removal.
fn prepare_fire(
    request: &FireRequest,
    run_root: &std::path::Path,
    resolved: Result<ResolvedFire, String>,
    retry: &mut Option<PreparedLaunch>,
) -> std::io::Result<Option<PreparedFire>> {
    let claimed = prepare_pending_fire(&request.run_id, |request| {
        // This also creates the directory that the run and its lock go into.
        let failed = staged_failure_root(request, run_root)?;
        // Without a launch to retry, another driver can only be a resume. Leave
        // the occurrence pending until that resume has settled the run.
        let owned = if retry.is_some() {
            None
        } else {
            Some(runs::acquire_run_driver(run_root).map_err(std::io::Error::other)?)
        };
        if failed.try_exists()? {
            // Keep a waiting launch's lock until its run has been replaced.
            let _settled = retry.take();
            publish_staged_failure(request, run_root, &failed)?;
            return Ok(());
        }

        if let Some(state) = read_checkpoint(run_root).map_err(std::io::Error::other)? {
            if state.run_id != request.run_id || state.blueprint_id != request.blueprint_id {
                return Err(std::io::Error::other(
                    "scheduled checkpoint has a different identity",
                ));
            }
            if state.status == RunStatus::Running {
                let complete = match read_events(run_root) {
                    Ok(events) => {
                        let complete = Engine::validate_event_sequence(&events)
                            .is_ok_and(|next_seq| next_seq >= state.next_seq);
                        if complete
                            && events.len() == 1
                            && matches!(&events[0].kind, EventKind::RunStarted { .. })
                            && retry.as_ref().is_some_and(|launch| {
                                &launch.request == request && launch.state == state
                            })
                        {
                            // This scheduler published the exact initial checkpoint
                            // but could not retire the intent. It still owes the handoff.
                            return Ok(());
                        }
                        complete
                    }
                    Err(EngineError::Serde(error)) if !error.is_io() => false,
                    Err(error) => return Err(std::io::Error::other(error)),
                };
                if complete {
                    runs::mark_run_failed(run_root, "scheduled launch interrupted before dispatch")
                        .map_err(std::io::Error::other)?;
                } else {
                    let failed = stage_schedule_launch_failure(
                        request,
                        run_root,
                        "scheduled launch interrupted with an incomplete startup journal",
                    )?;
                    publish_staged_failure(request, run_root, &failed)?;
                }
            }
            *retry = None;
            return Ok(());
        }

        let driver = match retry.take().map(|launch| launch.driver).or(owned) {
            Some(driver) => driver,
            None => runs::acquire_run_driver(run_root).map_err(std::io::Error::other)?,
        };
        // The persisted intent has not crossed the driver boundary. Preserve
        // any incomplete directory from an earlier prepare, even a torn journal.
        if run_root.try_exists()? {
            std::fs::rename(run_root, staging_run_root(run_root)?)?;
        }
        let staged = staging_run_root(run_root)?;
        let result = resolved.and_then(|resolved| {
            let state = runs::prepare_new_scheduled_run_with_assignments(
                &resolved.blueprint,
                &resolved.run_id,
                &staged,
                &resolved.workspace,
                &resolved.provider,
                &resolved.bindings,
                &resolved.assignments,
                &request.schedule_id,
                resolved.input.clone(),
            )?;
            Ok((resolved, state))
        });

        match result {
            Ok((resolved, state)) => {
                publish_prepared_schedule_run(&staged, run_root)?;
                *retry = Some(PreparedLaunch {
                    request: request.clone(),
                    resolved,
                    state,
                    driver,
                });
            }
            Err(message) => {
                let failed = stage_schedule_launch_failure(request, run_root, &message)?;
                publish_staged_failure(request, run_root, &failed)?;
            }
        }
        Ok(())
    })?;
    Ok(claimed.map(|()| {
        retry.take().map_or(PreparedFire::Settled, |launch| {
            PreparedFire::Launch(Box::new(launch))
        })
    }))
}

fn stage_schedule_launch_failure(
    request: &FireRequest,
    run_root: &std::path::Path,
    message: &str,
) -> std::io::Result<PathBuf> {
    let staged = staging_run_root(run_root)?;
    record_schedule_launch_failure(request, run_root, &staged, message)
        .map_err(std::io::Error::other)?;
    // Record the terminal disposition before moving any canonical evidence.
    // A restart can find it by occurrence even if the canonical root is absent.
    let failed = staged_failure_root(request, run_root)?;
    publish_prepared_schedule_run(&staged, &failed)?;
    Ok(failed)
}

fn publish_staged_failure(
    request: &FireRequest,
    run_root: &std::path::Path,
    failed: &std::path::Path,
) -> std::io::Result<()> {
    let state = read_checkpoint(failed)
        .map_err(std::io::Error::other)?
        .filter(|state| {
            state.run_id == request.run_id
                && state.blueprint_id == request.blueprint_id
                && state.status == RunStatus::Failed
        })
        .ok_or_else(|| std::io::Error::other("invalid staged schedule failure"))?;
    // Do not move the original evidence if the replacement journal cannot be read.
    let events = read_events(failed).map_err(std::io::Error::other)?;
    if Engine::validate_event_sequence(&events).map_err(std::io::Error::other)? != state.next_seq
        || !matches!(
            events.last().map(|event| &event.kind),
            Some(EventKind::RunFailed { .. })
        )
    {
        return Err(std::io::Error::other("incomplete staged schedule failure"));
    }
    if run_root.try_exists()? {
        std::fs::rename(run_root, staging_run_root(run_root)?)?;
    }
    publish_prepared_schedule_run(failed, run_root)
}

fn staging_run_root(run_root: &std::path::Path) -> std::io::Result<PathBuf> {
    Ok(schedule_preparation_directory(run_root)?.join(uuid::Uuid::new_v4().simple().to_string()))
}

fn staged_failure_root(
    request: &FireRequest,
    run_root: &std::path::Path,
) -> std::io::Result<PathBuf> {
    Ok(schedule_preparation_directory(run_root)?.join(format!("{}-failed", request.run_id)))
}

async fn fire_request(
    app: &AppHandle,
    req: &FireRequest,
    prepared: &mut HashMap<String, PreparedLaunch>,
) {
    let Some(run_root) = wardian_core::paths::automation_run_dir(&req.blueprint_id, &req.run_id)
    else {
        return;
    };
    let mut retry = prepared.remove(&req.run_id);
    let outcome = prepare_fire(req, &run_root, resolve_fire(req), &mut retry);
    if let Some(launch) = retry {
        prepared.insert(req.run_id.clone(), launch);
    }
    let PreparedLaunch {
        resolved,
        state: run_state,
        driver,
        ..
    } = match outcome {
        Ok(Some(PreparedFire::Launch(launch))) => *launch,
        Ok(Some(PreparedFire::Settled)) => {
            mark_finished_from_checkpoint(&req.schedule_id, &req.run_id, &run_root);
            runs::emit_automation_inbox_update_with_name(app, &req.name, &run_root);
            let _ = app.emit("schedules-updated", ());
            return;
        }
        Ok(None) => return,
        Err(error) => {
            crate::utils::logging::log_debug(&format!(
                "[automation] scheduled occurrence remains pending: {error}"
            ));
            return;
        }
    };
    crate::utils::logging::log_debug(&format!(
        "[automation] scheduler firing '{}' -> blueprint {} run {}",
        req.name, resolved.blueprint.id, resolved.run_id
    ));

    let state = app.state::<crate::state::AppState>();
    let agent_catalog = runs::agent_catalog_from_state_with_assignments(
        &state,
        &resolved.bindings,
        &resolved.assignments,
        &resolved.workspace,
        &resolved.provider,
    )
    .await;

    let app_for_run = app.clone();
    let app_for_emit = app.clone();
    let schedule_id = req.schedule_id.clone();
    let run_id = req.run_id.clone();
    let blueprint_for_inbox = resolved.blueprint.clone();
    tokio::spawn(async move {
        let result = runs::drive_started_run_with_catalog_and_assignments(
            Some(app_for_run),
            resolved.blueprint,
            run_state,
            resolved.run_root,
            resolved.workspace,
            resolved.provider,
            resolved.bindings,
            resolved.assignments,
            agent_catalog,
        )
        .await;
        drop(driver);

        match result {
            Ok(()) => mark_finished_from_checkpoint(&schedule_id, &run_id, &run_root),
            Err(error) => {
                crate::utils::logging::log_debug(&format!(
                    "[automation] scheduled run failed: {error}"
                ));
                mark_run_status(&schedule_id, &run_id, "failed", Some(error));
            }
        }
        runs::emit_automation_inbox_update(&app_for_emit, &blueprint_for_inbox, &run_root);
        let _ = app_for_emit.emit("schedules-updated", ());
    });
}
fn record_schedule_launch_failure(
    request: &FireRequest,
    run_root: &std::path::Path,
    staged: &std::path::Path,
    message: &str,
) -> Result<(), String> {
    let provider = resolve_provider(request);
    let workspace = request
        .workspace
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| run_root.to_path_buf());
    let assignments = wardian_core::automation::assignment::normalize_assignments(
        Some(request.assignments.clone()),
        &request.bindings,
        InvocationKind::Scheduled,
    );

    runs::write_run_invocation_with_schedule_id(
        staged,
        &provider,
        &workspace,
        &request.bindings,
        &assignments,
        Some(request.schedule_id.clone()),
    )?;
    let event = Event::new(
        0,
        EventKind::RunFailed {
            error: message.to_string(),
        },
    );
    append_event(staged, &event).map_err(|error| error.to_string())?;
    let mut state = RunState::new(&request.run_id, &request.blueprint_id);
    state.status = RunStatus::Failed;
    state.failure = Some(message.to_string());
    state.next_seq = event.seq + 1;
    write_checkpoint(staged, &state).map_err(|error| error.to_string())?;
    Ok(())
}

fn mark_finished_from_checkpoint(schedule_id: &str, run_id: &str, run_root: &std::path::Path) {
    let (status, error) = match read_checkpoint(run_root) {
        Ok(Some(state)) => match state.status {
            RunStatus::Completed => ("completed", None),
            RunStatus::AwaitingApproval => ("awaiting_approval", None),
            RunStatus::Running => ("running", None),
            RunStatus::Failed => ("failed", state.failure),
        },
        Ok(None) => ("failed", Some("run completed without a checkpoint".into())),
        Err(error) => (
            "failed",
            Some(format!("could not read scheduled run checkpoint: {error}")),
        ),
    };
    mark_run_status(schedule_id, run_id, status, error);
}

fn mark_run_status(schedule_id: &str, run_id: &str, status: &str, error: Option<String>) {
    if let Err(persist_error) = settle_scheduled_run(schedule_id, run_id, status.into(), error) {
        crate::utils::logging::log_debug(&format!(
            "[automation] scheduler could not persist run status: {persist_error}"
        ));
    }
}
pub async fn start_scheduler(app: AppHandle) {
    let startup_cutoff_ms = chrono::Utc::now().timestamp_millis() as u64;
    // The app reconciles interrupted run checkpoints before enabling the scheduler.
    let mut recovered = false;
    if let Ok(running) = current_scheduled_runs() {
        for (schedule_id, run) in running {
            if let Some(root) =
                wardian_core::paths::automation_run_dir(&run.blueprint_id, &run.run_id)
            {
                if root.join("state.json").is_file() {
                    mark_finished_from_checkpoint(&schedule_id, &run.run_id, &root);
                    recovered = true;
                }
            }
        }
    }
    let changed = match reconcile_persisted_startup(startup_cutoff_ms) {
        Ok(changed) => changed,
        Err(error) => {
            crate::utils::logging::log_debug(&format!(
                "[automation] scheduler withheld because startup schedule reconciliation could not be persisted: {error}"
            ));
            return;
        }
    };
    if changed || recovered {
        let _ = app.emit("schedules-updated", ());
    }

    let state = app.state::<crate::state::AppState>();
    {
        let mut handle = state.automation_scheduler_handle.lock().await;
        if let Some(existing) = handle.take() {
            existing.abort();
        }
    }

    let app_clone = app.clone();
    let handle = tokio::spawn(async move {
        let mut prepared = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(TICK_SECS)).await;
            let state = app_clone.state::<crate::state::AppState>();
            if state.automation_schedules_paused.load(Ordering::SeqCst) {
                continue;
            }

            let now_ms = chrono::Utc::now().timestamp_millis() as u64;
            let (fires, changed) = match persist_tick(now_ms) {
                Ok(result) => result,
                Err(error) => {
                    crate::utils::logging::log_debug(&format!(
                        "[automation] scheduler tick skipped because schedules could not be persisted: {error}"
                    ));
                    continue;
                }
            };
            let mut withheld = false;
            prepared.retain(|run_id, launch| {
                if fires.iter().any(|request| &request.run_id == run_id) {
                    return true;
                }
                match settle_withheld_launch(launch) {
                    Ok(published) => {
                        if published {
                            withheld = true;
                            runs::emit_automation_inbox_update_with_name(
                                &app_clone,
                                &launch.request.name,
                                &launch.resolved.run_root,
                            );
                        }
                        false
                    }
                    Err(error) => {
                        crate::utils::logging::log_debug(&format!(
                            "[automation] withheld schedule launch still needs settlement: {error}"
                        ));
                        true
                    }
                }
            });
            for req in &fires {
                fire_request(&app_clone, req, &mut prepared).await;
            }
            if changed || withheld {
                let _ = app_clone.emit("schedules-updated", ());
            }
        }
    });

    let mut slot = state.automation_scheduler_handle.lock().await;
    *slot = Some(handle);
}

#[cfg(test)]
mod tests {
    use super::*;
    use wardian_core::engine::{
        driver::new_run_id,
        event::EventKind,
        store::{read_checkpoint, read_events},
        RunStatus,
    };
    use wardian_core::schedule::mutate_schedules;

    const BLUEPRINT: &str = r#"---
schema: 2
id: sched-normalize
name: Scheduled Normalize
nodes:
  - id: trigger
    type: manual_trigger
    fields: {}
  - id: analyze
    type: task
    fields:
      agent: role:analyst
      prompt: hi
edges:
  - from: trigger
    to: analyze
---

# Scheduled Normalize
"#;

    const SCHEDULED_BLUEPRINT: &str = r#"---
schema: 2
id: sched-test
name: Scheduled Test
nodes:
  - id: trigger
    type: manual_trigger
    fields:
      input_schema: '{"type":"object","properties":{"symbol":{"type":"string"}}}'
  - id: analyze
    type: task
    fields:
      agent: role:analyst
      prompt: Scheduled analysis for {{trigger.output.symbol}}
edges:
  - from: trigger
    to: analyze
---

# Scheduled Test
"#;

    struct EnvGuard {
        _lock: tokio::sync::MutexGuard<'static, ()>,
        previous_home: Option<std::ffi::OsString>,
        previous_session_id: Option<std::ffi::OsString>,
        previous_mock_scenario: Option<std::ffi::OsString>,
        previous_mock_delay: Option<std::ffi::OsString>,
        previous_mock_script: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(home: &std::path::Path, mock_script: &std::path::Path) -> Self {
            Self::from_guard(home, mock_script, crate::utils::wardian_test_env_lock())
        }

        async fn set_async(home: &std::path::Path, mock_script: &std::path::Path) -> Self {
            Self::from_guard(
                home,
                mock_script,
                crate::utils::wardian_test_env_lock_async().await,
            )
        }

        fn from_guard(
            home: &std::path::Path,
            mock_script: &std::path::Path,
            lock: tokio::sync::MutexGuard<'static, ()>,
        ) -> Self {
            let guard = Self {
                _lock: lock,
                previous_home: std::env::var_os("WARDIAN_HOME"),
                previous_session_id: std::env::var_os("WARDIAN_SESSION_ID"),
                previous_mock_scenario: std::env::var_os("WARDIAN_MOCK_SCENARIO"),
                previous_mock_delay: std::env::var_os("WARDIAN_MOCK_DELAY_MS"),
                previous_mock_script: std::env::var_os("WARDIAN_MOCK_SCRIPT"),
            };

            std::env::set_var("WARDIAN_HOME", home);
            std::env::remove_var("WARDIAN_SESSION_ID");
            std::env::set_var("WARDIAN_MOCK_SCENARIO", "basic");
            std::env::set_var("WARDIAN_MOCK_DELAY_MS", "0");
            std::env::set_var("WARDIAN_MOCK_SCRIPT", mock_script);
            wardian_core::db::init_db_at_path(&home.join("state.db"))
                .expect("initialize automation schedule database");

            guard
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            restore_env("WARDIAN_HOME", self.previous_home.take());
            restore_env("WARDIAN_SESSION_ID", self.previous_session_id.take());
            restore_env("WARDIAN_MOCK_SCENARIO", self.previous_mock_scenario.take());
            restore_env("WARDIAN_MOCK_DELAY_MS", self.previous_mock_delay.take());
            restore_env("WARDIAN_MOCK_SCRIPT", self.previous_mock_script.take());
        }
    }

    fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }

    fn mock_script_path() -> std::path::PathBuf {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("scripts")
            .join("mock-agent.cjs");
        assert!(script.exists(), "mock-agent.cjs not found at {:?}", script);
        script
    }

    fn seed_blueprint(home: &std::path::Path, id: &str, text: &str) -> std::path::PathBuf {
        let automations_dir = home.join("library").join("automations");
        std::fs::create_dir_all(&automations_dir).unwrap();
        let path = automations_dir.join(format!("{id}.md"));
        std::fs::write(&path, text).unwrap();
        path
    }

    fn schedule(paused: bool, due_at: u64) -> wardian_core::models::AutomationSchedule {
        wardian_core::models::AutomationSchedule {
            id: "s1".into(),
            blueprint_id: "sched-test".into(),
            name: "Sched".into(),
            provider: Some("mock".into()),
            workspace: None,
            input: serde_json::json!({ "symbol": "SPY" }),
            bindings: Default::default(),
            assignments: Default::default(),
            schedule: wardian_core::models::ScheduleDefinition {
                schedule_type: "interval".into(),
                interval_minutes: Some(60),
                active: true,
                ..Default::default()
            },
            next_run_epoch_ms: Some(due_at),
            paused_remaining_ms: None,
            is_paused: paused,
            last_run_status: None,
            last_run_error: None,
            last_run_epoch_ms: None,
        }
    }

    fn fire_request_for(id: &str, provider: Option<&str>) -> FireRequest {
        FireRequest {
            run_id: new_run_id(),
            due_at_epoch_ms: 0,
            schedule_id: "s1".into(),
            blueprint_id: id.into(),
            name: "Sched".into(),
            provider: provider.map(str::to_string),
            workspace: None,
            input: serde_json::json!({ "symbol": "SPY" }),
            bindings: Default::default(),
            assignments: Default::default(),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn due_schedule_fires_and_writes_a_run() {
        let home = tempfile::tempdir().unwrap();
        let blueprint_path = seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);
        let _env = EnvGuard::set_async(home.path(), &mock_script_path()).await;

        let blueprint = wardian_core::automation::parse_file(&blueprint_path).unwrap();
        let report = wardian_core::automation::validate(&blueprint);
        assert!(report.is_valid(), "diagnostics: {:?}", report.diagnostics);

        let now = chrono::Utc::now().timestamp_millis() as u64;
        mutate_schedules(|schedules| {
            schedules.push(schedule(false, now.saturating_sub(1_000)));
            Ok(((), true))
        })
        .unwrap();
        let (fires, _) = persist_tick(now).unwrap();
        assert_eq!(fires.len(), 1, "schedule should be due");
        assert_eq!(fires[0].blueprint_id, "sched-test");
        assert_eq!(fires[0].provider.as_deref(), Some("mock"));

        // Drop the first tick's result before any run exists, as on host exit.
        let original_id = fires[0].run_id.clone();
        drop(fires);
        reconcile_persisted_startup(now + 1).unwrap();
        let (recovered, _) = persist_tick(now + 1).unwrap();
        assert_eq!(recovered.len(), 1);
        let request = &recovered[0];
        assert_eq!(request.run_id, original_id);
        let resolved = resolve_fire(request).unwrap();
        let run_root = resolved.run_root.clone();

        // While another driver has the run, the occurrence stays pending.
        std::fs::create_dir_all(run_root.parent().unwrap()).unwrap();
        let other = wardian_core::acquire_run_driver_guard(&run_root)
            .unwrap()
            .unwrap();
        assert!(prepare_fire(request, &run_root, resolve_fire(request), &mut None).is_err());
        assert!(!run_root.exists());
        drop(other);
        let Some(PreparedFire::Launch(launch)) =
            prepare_fire(request, &run_root, Ok(resolved), &mut None).unwrap()
        else {
            panic!("recovered occurrence should prepare its original checkpoint");
        };
        assert!(
            prepare_fire(request, &run_root, resolve_fire(request), &mut None)
                .unwrap()
                .is_none()
        );
        let PreparedLaunch {
            resolved,
            state: run_state,
            driver,
            ..
        } = *launch;
        assert!(wardian_core::acquire_run_driver_guard(&run_root)
            .unwrap()
            .is_none());
        runs::drive_started_run_with_catalog_and_assignments(
            None,
            resolved.blueprint,
            run_state,
            resolved.run_root,
            resolved.workspace,
            resolved.provider,
            resolved.bindings,
            resolved.assignments,
            Default::default(),
        )
        .await
        .unwrap();
        drop(driver);
        assert!(wardian_core::acquire_run_driver_guard(&run_root)
            .unwrap()
            .is_some());

        let state = read_checkpoint(&run_root).unwrap().unwrap();
        assert_eq!(state.status, RunStatus::Completed);
        assert_eq!(state.registry["trigger"]["output"]["symbol"], "SPY");
        assert!(state.node_output("analyze").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_intent_replacement_can_retry_the_same_published_start() {
        assert_failed_intent_replacement(false);
    }

    #[cfg(windows)]
    #[test]
    fn removing_an_unhanded_occurrence_settles_its_published_checkpoint() {
        assert_failed_intent_replacement(true);
    }

    #[cfg(windows)]
    fn assert_failed_intent_replacement(remove: bool) {
        use std::os::windows::fs::OpenOptionsExt;
        use winapi::um::winnt::FILE_SHARE_READ;

        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        let blueprint = seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let mut once = schedule(false, now);
        once.schedule.schedule_type = "one_time".into();
        mutate_schedules(|schedules| {
            schedules.push(once);
            Ok(((), true))
        })
        .unwrap();
        let (fires, _) = persist_tick(now).unwrap();
        let request = &fires[0];
        let resolved = resolve_fire(request).unwrap();
        let root = resolved.run_root.clone();
        let schedules = wardian_core::paths::schedules_path().unwrap();
        // Deny delete sharing so only the final replacement fails.
        let open_store = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(schedules)
            .unwrap();
        let mut retry = None;
        assert!(prepare_fire(request, &root, Ok(resolved), &mut retry).is_err());
        drop(open_store);
        let initial = read_checkpoint(&root).unwrap().unwrap();
        assert_eq!(initial.status, RunStatus::Running);
        assert!(retry.is_some());
        // The run is already visible, so its waiting launch keeps resumes out.
        assert!(wardian_core::acquire_run_driver_guard(&root)
            .unwrap()
            .is_none());
        assert_eq!(persist_tick(now + 1).unwrap().0, fires);

        if remove {
            assert_eq!(
                wardian_core::schedule::remove_schedule(&request.schedule_id).unwrap(),
                1
            );
            assert!(
                prepare_fire(request, &root, resolve_fire(request), &mut retry)
                    .unwrap()
                    .is_none()
            );
            let launch = retry.unwrap();
            assert!(settle_withheld_launch(&launch).unwrap());
            assert!(settle_withheld_launch(&launch).unwrap());
            let terminal = read_checkpoint(&root).unwrap().unwrap();
            assert_eq!(terminal.run_id, request.run_id);
            assert_eq!(terminal.status, RunStatus::Failed);
            assert_eq!(terminal.failure.as_deref(), Some(WITHHELD_LAUNCH));
            assert!(matches!(
                read_events(&root).unwrap().as_slice(),
                [
                    Event { kind: EventKind::RunStarted { .. }, .. },
                    Event { kind: EventKind::RunFailed { error }, .. },
                ] if error == WITHHELD_LAUNCH
            ));
            assert!(persist_tick(now + 2).unwrap().0.is_empty());
            return;
        }

        std::fs::remove_file(blueprint).unwrap();
        let Some(PreparedFire::Launch(launch)) =
            prepare_fire(request, &root, resolve_fire(request), &mut retry).unwrap()
        else {
            panic!("the exact published start should still be eligible");
        };
        assert_eq!(launch.state, initial);
        assert_eq!(launch.resolved.provider, "mock");
        assert_eq!(launch.resolved.blueprint.id, "sched-test");
        assert!(retry.is_none());
        assert_eq!(read_events(&root).unwrap().len(), 1);
        assert!(persist_tick(now + 2).unwrap().0.is_empty());
    }

    #[test]
    fn a_torn_pre_dispatch_journal_recovers_the_same_occurrence() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let mut once = schedule(false, now);
        once.schedule.schedule_type = "one_time".into();
        mutate_schedules(|schedules| {
            schedules.push(once);
            Ok(((), true))
        })
        .unwrap();
        let (fires, _) = persist_tick(now).unwrap();
        assert!(wardian_core::schedule::load_schedules().is_empty());
        let request = &fires[0];
        let resolved = resolve_fire(request).unwrap();
        let root = &resolved.run_root;
        std::fs::create_dir_all(root).unwrap();
        let fragment = "{\"seq\":0,";
        std::fs::write(root.join("events.jsonl"), fragment).unwrap();

        reconcile_persisted_startup(now + 1).unwrap();
        let Some(PreparedFire::Launch(launch)) =
            prepare_fire(request, root, resolve_fire(request), &mut None).unwrap()
        else {
            panic!("pre-dispatch intent should still be recoverable");
        };
        assert_eq!(launch.state.run_id, request.run_id);
        let events = read_events(root).unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0].kind, EventKind::RunStarted { .. }));
        let quarantined = std::fs::read_dir(root.parent().unwrap().join(".schedule-preparations"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read_to_string(quarantined.join("events.jsonl")).unwrap(),
            fragment
        );
        assert!(
            prepare_fire(request, root, resolve_fire(request), &mut None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_torn_pre_dispatch_journal_with_a_checkpoint_settles_without_replaying() {
        assert_torn_checkpoint_settles(false);
    }

    #[test]
    fn a_staged_terminal_failure_survives_a_crash_after_quarantine() {
        assert_torn_checkpoint_settles(true);
    }

    fn assert_torn_checkpoint_settles(interrupt_publication: bool) {
        use std::io::Write;

        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);
        let now = chrono::Utc::now().timestamp_millis() as u64;
        mutate_schedules(|schedules| {
            schedules.push(schedule(false, now));
            Ok(((), true))
        })
        .unwrap();
        let (fires, _) = persist_tick(now).unwrap();
        let request = &fires[0];
        let resolved = resolve_fire(request).unwrap();
        let root = &resolved.run_root;
        runs::prepare_new_scheduled_run_with_assignments(
            &resolved.blueprint,
            &resolved.run_id,
            root,
            &resolved.workspace,
            &resolved.provider,
            &resolved.bindings,
            &resolved.assignments,
            &request.schedule_id,
            resolved.input.clone(),
        )
        .unwrap();
        let fragment = b"{\"seq\":1,";
        std::fs::OpenOptions::new()
            .append(true)
            .open(root.join("events.jsonl"))
            .unwrap()
            .write_all(fragment)
            .unwrap();

        if interrupt_publication {
            stage_schedule_launch_failure(request, root, "synthetic interrupted recovery").unwrap();
            std::fs::rename(root, staging_run_root(root).unwrap()).unwrap();
            assert!(
                !root.exists(),
                "crash cut before publishing the replacement"
            );
            reconcile_persisted_startup(now + 1).unwrap();
        }
        assert!(matches!(
            prepare_fire(request, root, resolve_fire(request), &mut None).unwrap(),
            Some(PreparedFire::Settled)
        ));
        let state = read_checkpoint(root).unwrap().unwrap();
        assert_eq!(state.run_id, request.run_id);
        assert_eq!(state.status, RunStatus::Failed);
        assert!(matches!(
            &read_events(root).unwrap()[0].kind,
            EventKind::RunFailed { .. }
        ));
        let quarantined = std::fs::read_dir(root.parent().unwrap().join(".schedule-preparations"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(std::fs::read(quarantined.join("events.jsonl"))
            .unwrap()
            .ends_with(fragment));
        assert!(
            prepare_fire(request, root, resolve_fire(request), &mut None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn paused_schedule_is_not_due() {
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let mut schedules = vec![schedule(true, now.saturating_sub(1_000))];
        assert!(wardian_core::schedule::plan_tick(&mut schedules, now).is_empty());
    }

    #[test]
    fn idle_scheduler_tick_does_not_rewrite_schedules() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let schedules = vec![schedule(false, now + 60_000)];
        wardian_core::schedule::mutate_schedules(|stored| {
            stored.extend(schedules);
            Ok(((), true))
        })
        .unwrap();

        let path = home.path().join("library").join("schedules.json");
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let (fires, changed) = persist_tick(now).unwrap();
        assert!(fires.is_empty());
        assert!(!changed);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn resolve_fire_resolves_blueprint_run_root_and_provider() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);

        let resolved = resolve_fire(&fire_request_for("sched-test", Some("mock")))
            .expect("resolve_fire should succeed for a seeded blueprint");

        assert_eq!(resolved.blueprint.id, "sched-test");
        assert_eq!(resolved.provider, "mock");
        assert_eq!(resolved.workspace, resolved.run_root);
        assert!(resolved
            .run_root
            .ends_with(std::path::Path::new(&resolved.run_id)));
        assert_eq!(resolved.input["symbol"], "SPY");
    }

    #[test]
    fn resolve_fire_normalizes_legacy_bindings_as_scheduled_assignments() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-normalize", BLUEPRINT);
        let mut bindings = HashMap::new();
        bindings.insert("analyst".to_string(), "agent-123".to_string());
        let req = FireRequest {
            run_id: new_run_id(),
            due_at_epoch_ms: 0,
            schedule_id: "s1".to_string(),
            blueprint_id: "sched-normalize".to_string(),
            name: "Schedule".to_string(),
            provider: Some("mock".to_string()),
            workspace: None,
            input: serde_json::json!({}),
            bindings,
            assignments: Default::default(),
        };

        let resolved = resolve_fire(&req).unwrap();

        assert_eq!(
            resolved.assignments.get("analyst"),
            Some(&wardian_core::models::AutomationRoleAssignment::Agent {
                agent_id: "agent-123".to_string(),
                conversation: wardian_core::models::AgentConversationMode::Current,
                busy_policy: wardian_core::models::BusyPolicy::Skip,
            })
        );
    }

    #[test]
    fn resolve_fire_finds_a_blueprint_nested_in_a_library_subfolder() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());

        // The library redesign made nested automation folders first-class:
        // seed the blueprint several levels deep, under a filename that
        // deliberately does not match its declared `id`, to prove
        // resolution happens by frontmatter id, not by path/filename
        // guessing.
        let nested_dir = home
            .path()
            .join("library")
            .join("automations")
            .join("finance")
            .join("reports");
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::write(nested_dir.join("quarterly.md"), SCHEDULED_BLUEPRINT).unwrap();

        let resolved = resolve_fire(&fire_request_for("sched-test", Some("mock")))
            .expect("resolve_fire should find a blueprint nested in a library subfolder");

        assert_eq!(resolved.blueprint.id, "sched-test");
    }

    #[test]
    fn resolve_fire_still_resolves_a_flat_blueprint() {
        // Backward compat: existing flat blueprints (filename == id, no
        // subfolder) must keep resolving after the switch to the shared
        // recursive resolver.
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);

        let resolved = resolve_fire(&fire_request_for("sched-test", Some("mock")))
            .expect("resolve_fire should still resolve a flat blueprint");

        assert_eq!(resolved.blueprint.id, "sched-test");
    }

    #[test]
    fn resolve_fire_errors_for_a_missing_blueprint() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());

        let result = resolve_fire(&fire_request_for("does-not-exist", Some("mock")));
        assert!(
            result.is_err(),
            "missing blueprint must resolve to an error, not a panic"
        );
    }

    #[test]
    fn resolve_fire_revalidates_a_blueprint_after_it_is_edited() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        let path = seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);
        let invalid =
            SCHEDULED_BLUEPRINT.replace("    to: analyze", "    to: analyze\n    from_port: typo");
        std::fs::write(path, invalid).unwrap();

        let result = resolve_fire(&fire_request_for("sched-test", Some("mock")));

        assert!(
            result.is_err(),
            "edited invalid blueprint must not be scheduled"
        );
        let error = result.err().unwrap();
        assert!(
            error.contains("unknown output port"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn schedule_launch_failure_writes_a_failed_run_artifact() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        let req = fire_request_for("missing-automation", Some("mock"));

        let run_root =
            wardian_core::paths::automation_run_dir(&req.blueprint_id, &req.run_id).unwrap();
        let staged = staging_run_root(&run_root).unwrap();
        record_schedule_launch_failure(
            &req,
            &run_root,
            &staged,
            "parse failed: io error: The system cannot find the file specified.",
        )
        .expect("schedule launch failure should be durable");
        publish_prepared_schedule_run(&staged, &run_root).unwrap();

        let state = read_checkpoint(&run_root).unwrap().unwrap();
        assert_eq!(state.blueprint_id, "missing-automation");
        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(
            state.failure.as_deref(),
            Some("parse failed: io error: The system cannot find the file specified.")
        );

        let invocation = runs::read_run_invocation(&run_root).unwrap().unwrap();
        assert_eq!(invocation.schedule_id.as_deref(), Some("s1"));
        assert_eq!(invocation.provider, "mock");

        let events = read_events(&run_root).unwrap();
        assert!(matches!(
            events.last().map(|event| &event.kind),
            Some(EventKind::RunFailed { error })
                if error == "parse failed: io error: The system cannot find the file specified."
        ));
        let replayed =
            wardian_core::engine::Engine::replay_launch_failure(&req.blueprint_id, &run_root)
                .unwrap();
        assert_eq!(replayed.status, RunStatus::Failed);
        assert_eq!(replayed.run_id, state.run_id);

        let update = runs::automation_inbox_update_with_name(&req.blueprint_id, &run_root).unwrap();
        assert_eq!(update.status, "failed");
        assert_eq!(update.automation_name, "missing-automation");
    }

    #[test]
    fn resolve_fire_falls_back_to_settings_provider_when_request_has_none() {
        let home = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(home.path(), &mock_script_path());
        seed_blueprint(home.path(), "sched-test", SCHEDULED_BLUEPRINT);

        let resolved = resolve_fire(&fire_request_for("sched-test", None))
            .expect("resolve_fire should succeed");
        assert!(
            !resolved.provider.is_empty(),
            "provider fallback must not be empty"
        );
    }
}

pub mod artifact_service;
pub mod automation;
mod chat_cache_admin;
pub mod commands;
pub mod control;
pub mod delivery;
#[cfg(target_os = "macos")]
mod macos_window;
pub mod manager;
pub mod providers;
pub mod remote;
mod spawn_operations;
mod startup_restore;
pub mod state;
mod topology_audit;
mod topology_watch;
pub mod utils;
pub use wardian_core::models;

// Tauri's Windows resource contains the Common Controls v6 manifest required by
// wry/tao imports such as TaskDialogIndirect. Cargo links it for app binaries,
// but the library unit-test harness needs the same resource explicitly.
#[cfg(all(test, windows))]
#[link(name = "resource", kind = "static")]
extern "C" {}

use crate::state::AppState;
use tauri::{AppHandle, Emitter, Manager};
use wardian_core::models::AgentConfig;

/// Compare an offline copy of legacy Chat data with its conversation archive.
pub fn run_chat_cache_admin(arguments: &[String]) -> Result<(serde_json::Value, bool), String> {
    chat_cache_admin::dispatch(arguments)
}

const TELEMETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
const TELEMETRY_TICK_SLOW_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(30);

// Keep one macro expansion in the library: macOS embeds a process-wide plist symbol.
fn app_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

async fn publish_restored_agent(
    app: &AppHandle,
    publication: &startup_restore::RestorePublication,
    session_id: &str,
    agent: crate::state::ActiveAgent,
) {
    let state = app.state::<AppState>();
    let status = publication.publish(&state, agent).await;
    manager::publish_agent_status(app, session_id, &status);
    if matches!(
        wardian_core::agent_lifecycle_intent::load_agent_lifecycle_intent(session_id),
        Ok(None)
            | Ok(Some(
                wardian_core::agent_lifecycle_intent::AgentLifecycleRecord {
                    intent: wardian_core::agent_lifecycle_intent::AgentLifecycleIntent::Active,
                    dormant: false,
                    ..
                }
            ))
    ) {
        crate::control::spawn_agent_messaging_after_restore(app, session_id);
    }
    let _ = app.emit("agents-updated", ());
}

fn schedule_restored_agent_archive_sync(app_handle: AppHandle, session_id: String) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
        let state = app_handle.state::<AppState>();
        if let Err(error) = crate::commands::background_capture::capture_background_for_state(
            state.inner(),
            &session_id,
        )
        .await
        {
            crate::manager::log_debug(&format!(
                "[WARDIAN] conversation archive restored-agent sync failed for {session_id}: {error}"
            ));
        }
    });
}

struct StartupConflictRestoreRetry {
    expected_lease: wardian_core::conversation_lease::ConversationLease,
    kind: startup_restore::StartupRestoreRetryKind,
}

fn schedule_startup_conflict_restore_retry(
    app_handle: AppHandle,
    expected_saved_configs: Vec<AgentConfig>,
    config: AgentConfig,
    expected_status: std::sync::Arc<std::sync::Mutex<String>>,
    initial_timestamp: Option<String>,
    retry: StartupConflictRestoreRetry,
    restore_slots: std::sync::Arc<tokio::sync::Semaphore>,
) {
    tauri::async_runtime::spawn(async move {
        let state = app_handle.state::<AppState>();
        let wait_config = config.clone();
        let wait_lease = retry.expected_lease.clone();
        let retry_kind = retry.kind;
        let retry_slots = restore_slots.clone();
        let retry_app_handle = app_handle.clone();
        let retry_saved_configs = expected_saved_configs.clone();
        let retry_config = config.clone();
        let retry_timestamp = initial_timestamp.clone();
        let expected_config = config.clone();
        match retry_kind {
            startup_restore::StartupRestoreRetryKind::LifecycleLease => {
                let _ = startup_restore::retry_once_after_lifecycle_lease_clear(
                    &state,
                    &expected_config,
                    &expected_status,
                    move || async move {
                        wait_for_startup_restore_lease(retry_kind, &wait_config, &wait_lease).await
                    },
                    move || async move { retry_slots.acquire_owned().await.ok() },
                    move |publication, _permit| async move {
                        retry_startup_conflict_restore(
                            retry_app_handle,
                            retry_saved_configs,
                            retry_config,
                            retry_timestamp,
                            retry,
                            publication,
                        )
                        .await;
                    },
                )
                .await;
            }
            startup_restore::StartupRestoreRetryKind::HeadlessExecutionLease => {
                let _ = startup_restore::retry_once_after_headless_execution_lease_clear(
                    &state,
                    &expected_config,
                    &expected_status,
                    move || async move {
                        wait_for_startup_restore_lease(retry_kind, &wait_config, &wait_lease).await
                    },
                    move || async move { retry_slots.acquire_owned().await.ok() },
                    move |publication, _permit| async move {
                        retry_startup_conflict_restore(
                            retry_app_handle,
                            retry_saved_configs,
                            retry_config,
                            retry_timestamp,
                            retry,
                            publication,
                        )
                        .await;
                    },
                )
                .await;
            }
        }
    });
}

async fn wait_for_startup_restore_lease(
    retry_kind: startup_restore::StartupRestoreRetryKind,
    config: &AgentConfig,
    lease: &wardian_core::conversation_lease::ConversationLease,
) -> bool {
    let result = match retry_kind {
        startup_restore::StartupRestoreRetryKind::LifecycleLease => {
            startup_restore::wait_for_lifecycle_restore_lease(
                config,
                lease,
                wardian_core::conversation_lease::load_leases_checked,
                chrono::Utc::now,
            )
            .await
        }
        startup_restore::StartupRestoreRetryKind::HeadlessExecutionLease => {
            startup_restore::wait_for_headless_execution_restore_lease(
                config,
                lease,
                wardian_core::conversation_lease::load_leases_checked,
                chrono::Utc::now,
            )
            .await
        }
    };
    match result {
        Ok(clear) => clear,
        Err(error) => {
            manager::log_debug(&format!(
                "[Wardian] Automatic restore retry stopped because conversation ownership could not be verified for {}: {error}",
                config.session_id
            ));
            false
        }
    }
}

async fn retry_startup_conflict_restore(
    app_handle: AppHandle,
    expected_saved_configs: Vec<AgentConfig>,
    config: AgentConfig,
    initial_timestamp: Option<String>,
    retry: StartupConflictRestoreRetry,
    publication: startup_restore::RestorePublication,
) {
    if let Some(agent) = restore_without_authorized_start(config.clone(), initial_timestamp.clone())
    {
        publish_restored_agent(&app_handle, &publication, &config.session_id, agent).await;
        return;
    }
    let mut publication_disposition = manager::SpawnPublicationDisposition::new();
    let saved_configs_for_check = expected_saved_configs.clone();
    let launch_config_for_check = config.clone();
    let retry_kind = retry.kind;
    let follows_clear = startup_restore::is_clear_restore_owner(&retry.expected_lease);
    let spawn_lease = match tokio::task::spawn_blocking(move || {
        manager::spawn::acquire_restore_retry_spawn_lease_for_startup(
            &saved_configs_for_check,
            &launch_config_for_check,
            follows_clear.then_some(&retry.expected_lease),
        )
    })
    .await
    {
        Ok(Ok(Some(lease))) => Ok(lease),
        Ok(Ok(None)) => {
            manager::log_debug(&format!(
                "[Wardian] Automatic restore retry cancelled because the saved intent could not be confirmed for {}",
                config.session_id
            ));
            drop(publication);
            return;
        }
        Ok(Err(error)) => Err(error),
        Err(error) => Err(manager::spawn::StartupRestoreSpawnError::Other(format!(
            "restore lease task failed: {error}"
        ))),
    };
    let lease = match spawn_lease {
        Ok(lease) => Ok(lease),
        Err(error) => {
            if (follows_clear
                || retry_kind == startup_restore::StartupRestoreRetryKind::HeadlessExecutionLease)
                && error.conflict_lease().is_some()
            {
                manager::log_debug(&format!(
                    "[Wardian] Automatic restore retry stopped because conversation ownership changed for {}",
                    config.session_id
                ));
                publication_disposition.fail();
                drop(publication);
                return;
            }
            Err(error)
        }
    };
    let spawn_result = match lease {
        Ok(lease) => {
            manager::spawn::spawn_agent_with_lease_for_startup_restore(
                app_handle.clone(),
                config.clone(),
                true,
                initial_timestamp.clone(),
                lease,
                publication_disposition.failure_signal(),
            )
            .await
        }
        Err(error) => Err(error),
    };
    if spawn_result.is_err() {
        publication_disposition.fail();
    }
    let (agent, spawned, restored_config) = match spawn_result {
        Ok(agent) => {
            let restored_config = agent
                .config
                .lock()
                .map(|config| config.clone())
                .unwrap_or_else(|_| config.clone());
            (agent, true, Some(restored_config))
        }
        Err(error) => {
            manager::log_debug(&format!(
                "[Wardian] Automatic restore retry failed for {}: {error}",
                config.session_id
            ));
            if retry_kind == startup_restore::StartupRestoreRetryKind::HeadlessExecutionLease
                && error.conflict_lease().is_some()
            {
                // A different owner won after the wait. Keep the original
                // Headless placeholder and leave that owner's lease untouched.
                publication_disposition.fail();
                drop(publication);
                return;
            }
            let current_leases = wardian_core::conversation_lease::load_leases_checked();
            let lease_now = chrono::Utc::now().to_rfc3339();
            let active_headless = error
                .conflict_lease()
                .and_then(|lease| {
                    startup_restore::retryable_headless_execution_restore_lease(&config, lease)
                })
                .is_some()
                || current_leases.as_ref().is_ok_and(|leases| {
                    startup_restore::has_active_headless_execution_lease(
                        &config, leases, &lease_now,
                    )
                });
            if active_headless {
                let _ = wardian_core::db::update_agent_status(&config.session_id, "Headless", None);
                (
                    restored_agent_without_process(
                        config.clone(),
                        "Headless",
                        String::new(),
                        None,
                        initial_timestamp,
                    ),
                    false,
                    None,
                )
            } else {
                let _ = wardian_core::db::update_agent_status(&config.session_id, "Error", None);
                (
                    restored_agent_without_process(
                        config.clone(),
                        "Error",
                        format!(
                            "Wardian withheld provider restore to avoid a duplicate writer.\r\n{}\r\n",
                            error
                        ),
                        None,
                        initial_timestamp,
                    ),
                    false,
                    None,
                )
            }
        }
    };

    let state = app_handle.state::<AppState>();
    let status = if spawned {
        publication
            .publish_spawned(&state, agent, publication_disposition)
            .await
    } else {
        publication.publish(&state, agent).await
    };
    manager::publish_agent_status(&app_handle, &config.session_id, &status);
    crate::control::spawn_agent_messaging_after_restore(&app_handle, &config.session_id);
    let _ = app_handle.emit("agents-updated", ());
    if let Some(restored_config) = restored_config {
        let expected_saved_configs = expected_saved_configs.clone();
        let session_id = config.session_id.clone();
        match tokio::task::spawn_blocking(move || {
            manager::spawn::persist_restore_retry_config_if_unchanged(
                &expected_saved_configs,
                &restored_config,
            )
        })
        .await
        {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => manager::log_debug(&format!(
                "[Wardian] Successful restore config was not persisted because the saved entry changed for {session_id}"
            )),
            Ok(Err(error)) => manager::log_debug(&format!(
                "[Wardian] Failed to persist successful restore config for {session_id}: {error}"
            )),
            Err(error) => manager::log_debug(&format!(
                "[Wardian] Restore config persistence task failed for {session_id}: {error}"
            )),
        }
    }
    schedule_restored_agent_archive_sync(app_handle, config.session_id);
}

/// Durable retirement takes precedence over the saved launch configuration,
/// including when a previous desktop exited before confirming the stop.
fn restore_without_authorized_start(
    mut config: AgentConfig,
    born: Option<String>,
) -> Option<crate::state::ActiveAgent> {
    use wardian_core::agent_lifecycle_intent::{load_agent_lifecycle_intent, AgentLifecycleIntent};

    let (status, explanation) = match load_agent_lifecycle_intent(&config.session_id) {
        Ok(None) => return None,
        Ok(Some(record)) if record.dormant && record.pause_stop_confirmed => ("Dormant", ""),
        Ok(Some(record)) if record.dormant => (
            "Stop unconfirmed",
            "Wardian could not confirm the previous runtime stopped before sleep.",
        ),
        Ok(Some(record)) => match record.intent {
            AgentLifecycleIntent::Active => return None,
            AgentLifecycleIntent::Paused if record.pause_stop_confirmed => ("Paused", ""),
            AgentLifecycleIntent::Paused => (
                "Stop unconfirmed",
                "Wardian could not confirm the previous runtime stopped.",
            ),
            AgentLifecycleIntent::Off | AgentLifecycleIntent::Retired => ("Off", ""),
        },
        Err(_) => (
            "Error",
            "Wardian could not read the agent's lifecycle intent.",
        ),
    };
    config.is_off = true;
    Some(restored_agent_without_process(
        config,
        status,
        explanation.to_string(),
        None,
        born,
    ))
}

fn restored_agent_without_process(
    config: AgentConfig,
    status: &str,
    output: String,
    process_id: Option<u32>,
    born: Option<String>,
) -> crate::state::ActiveAgent {
    let observed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut watch_state =
        crate::state::AgentWatchState::new(config.session_id.clone(), 4096, 262_144);
    if !output.is_empty() {
        watch_state.push_output(output.as_bytes());
    }
    watch_state.push_event(
        "status",
        serde_json::json!({
            "status": wardian_core::identity::normalize_status(status),
            "observed_at": observed_at,
        }),
    );

    crate::state::ActiveAgent {
        config: std::sync::Arc::new(std::sync::Mutex::new(config)),
        child_process: None,
        background_processes: Vec::new(),
        memory_capability: None,
        runtime_generation: None,
        process_id,
        query_count: std::sync::Arc::new(std::sync::Mutex::new(0)),
        init_timestamp: std::sync::Arc::new(std::sync::Mutex::new(born)),
        last_query_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
        current_status: std::sync::Arc::new(std::sync::Mutex::new(status.to_string())),
        last_status_at: std::sync::Arc::new(std::sync::Mutex::new(Some(observed_at))),
        watch_state: std::sync::Arc::new(std::sync::Mutex::new(watch_state)),
        terminal_title: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
        last_output_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        log_path: std::sync::Arc::new(std::sync::Mutex::new(None)),
        log_last_modified: std::sync::Arc::new(std::sync::Mutex::new(None)),
        #[cfg(windows)]
        job_object: None,
    }
}

pub async fn reconcile_headless_agents(
    leases: &[wardian_core::conversation_lease::ConversationLease],
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let lease_now = chrono::Utc::now().to_rfc3339();
    let agents = wardian_core::db::get_all_agents()?;
    for agent in agents {
        if agent.is_off {
            continue;
        }

        if wardian_core::conversation_lease::find_active_execution_conflict(
            leases,
            &agent.session_id,
            "",
            &lease_now,
        )
        .is_some()
        {
            wardian_core::db::update_agent_status(&agent.session_id, "Headless", None)?;
        } else if agent.last_status.as_deref() != Some("Off") || agent.last_pid.is_some() {
            wardian_core::db::update_agent_status(&agent.session_id, "Off", None)?;
        }
    }
    Ok(())
}

async fn emit_metrics_tick(metrics_handle: tauri::AppHandle) {
    let profile = crate::utils::runtime_profile::RuntimeProfileSpan::wall(
        crate::utils::runtime_profile::RuntimeMetric::MetricsTick,
    );
    let state = metrics_handle.state::<AppState>();
    let metrics = manager::get_all_metrics(&state, &metrics_handle).await;
    let app_metrics_started = std::time::Instant::now();
    let app_metrics = manager::get_app_metrics(&state).await;
    crate::utils::runtime_profile::record_wall_time(
        crate::utils::runtime_profile::RuntimeMetric::AppMetrics,
        1,
        app_metrics_started.elapsed(),
    );
    let _ = metrics_handle.emit("agent-metrics", &metrics);
    let _ = metrics_handle.emit("app-metrics", &app_metrics);
    profile.finish(metrics.len() as u64);
}

fn start_metrics_supervisor(metrics_handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(TELEMETRY_INTERVAL).await;
            let started = std::time::Instant::now();
            // Do not abort a future that owns spawn_blocking work. Tokio cannot
            // cancel a blocking task after it starts, so aborting here detached
            // the old scan and allowed another one to start on the next tick.
            // Awaiting the tick in this supervisor keeps the work single-flight:
            // a slow sample delays the next sample, but can never multiply it.
            emit_metrics_tick(metrics_handle.clone()).await;
            let elapsed = started.elapsed();
            if elapsed >= TELEMETRY_TICK_SLOW_THRESHOLD {
                crate::utils::logging::log_debug(&format!(
                    "[Wardian] Telemetry tick took {}s; next sample deferred until it completed",
                    elapsed.as_secs()
                ));
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
        let aumid: Vec<u16> = "org.wardian.desktop"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR::from_raw(aumid.as_ptr()));
        }
    }

    crate::utils::fs::ensure_process_wardian_home_env();
    let _desktop_owner = match crate::utils::fs::get_wardian_home()
        .ok_or_else(|| "Could not resolve Wardian home".to_string())
        .and_then(|home| crate::utils::desktop_owner::DesktopOwner::acquire(&home))
    {
        Ok(owner) => owner,
        Err(error) => {
            eprintln!("Wardian desktop startup withheld: {error}");
            crate::utils::logging::log_debug(&format!("Wardian desktop startup withheld: {error}"));
            return;
        }
    };
    crate::utils::runtime_profile::start_reporter();

    crate::utils::migration::migrate_home_layout();
    if let Err(error) = wardian_core::automation_migration::migrate_current_home() {
        eprintln!(
            "Wardian cannot start until legacy automation storage migration succeeds: {error}"
        );
        return;
    }

    let db_init_result = crate::utils::fs::get_wardian_home()
        .map(|home| home.join("state.db"))
        .ok_or_else(|| "Could not resolve Wardian home".to_string())
        .and_then(|path| wardian_core::db::init_db_at_path(&path).map_err(|err| err.to_string()));
    if let Err(e) = db_init_result {
        eprintln!("Failed to initialize database: {}", e);
    }
    let (replacement_recovery_error, recovered_replacements) =
        match wardian_core::agent_replacement::recover_pending_replacements(true) {
            Ok(wardian_core::agent_replacement::RecoveryStatus::Recovered(recovered)) => {
                eprintln!(
                    "Recovered interrupted agent replacement state for: {}",
                    recovered
                        .iter()
                        .map(|record| record.session_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                (None, recovered)
            }
            Ok(_) => (None, Vec::new()),
            Err(error) => {
                eprintln!("Failed to recover interrupted agent replacement state: {error}");
                (Some(error.to_string()), Vec::new())
            }
        };

    // One-time topology migration: seed team cliques as manual edges.
    if let Some(home) = crate::utils::fs::get_wardian_home() {
        let mut topology = wardian_core::topology::load_topology(&home);
        let teams = wardian_core::topology::load_team_memberships(&home);
        // Home-aware check: a missing topology.json loads as a default carrying
        // the CURRENT schema version, but machines with pre-existing teams and
        // no file still need their one-time seed.
        if wardian_core::topology::needs_team_seed_migration_for_home(&home, &topology) {
            let now = chrono::Utc::now().to_rfc3339();
            for team in teams {
                wardian_core::topology::seed_team_clique(&mut topology, &team.agent_ids, &now);
            }
            topology.version = wardian_core::topology::TOPOLOGY_SCHEMA_VERSION;
            if let Err(e) = wardian_core::topology::save_topology(&home, &topology) {
                crate::manager::log_debug(&format!(
                    "[Wardian] topology migration save failed: {e}"
                ));
            } else {
                crate::manager::log_debug("[Wardian] topology migrated with seeded team cliques");
            }
        } else if wardian_core::topology::needs_seed_suppression_migration(&topology) {
            let suppressed =
                wardian_core::topology::suppress_missing_team_seed_pairs(&mut topology, &teams);
            topology.version = wardian_core::topology::TOPOLOGY_SCHEMA_VERSION;
            if let Err(e) = wardian_core::topology::save_topology(&home, &topology) {
                crate::manager::log_debug(&format!(
                    "[Wardian] topology seed-suppression migration save failed: {e}"
                ));
            } else {
                crate::manager::log_debug(&format!(
                    "[Wardian] topology migrated with {suppressed} suppressed team-seed pair(s)"
                ));
            }
        }
    }

    #[cfg(windows)]
    if let Err(e) = crate::utils::process::init_app_process_supervisor() {
        eprintln!("Failed to initialize process supervisor: {}", e);
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .register_asynchronous_uri_scheme_protocol(
            "wardian-resource",
            |context, request, responder| {
                let app_handle = context.app_handle().clone();
                let webview_label = context.webview_label().to_string();
                tauri::async_runtime::spawn(async move {
                    let state = app_handle.state::<AppState>();
                    let response = crate::commands::files::file_resource_protocol_response(
                        &state.file_resources,
                        &webview_label,
                        request,
                    )
                    .await;
                    responder.respond(response);
                });
            },
        );

    let builder = register_update_plugins(builder);

    let app = builder
        .manage(AppState::new())
        .setup(move |app| {
            if let Some(error) = replacement_recovery_error.as_deref() {
                return Err(std::io::Error::other(format!(
                    "Wardian cannot safely restore agents until replacement recovery succeeds: {error}"
                ))
                .into());
            }
            #[cfg(target_os = "macos")]
            crate::macos_window::configure_main_window(app)?;

            {
                let state = app.state::<AppState>();
                state.file_resources.attach_app_handle(app.handle().clone());
                tauri::async_runtime::block_on(async {
                    state.interactions.hydrate_from_persistence().await;
                });
                crate::commands::terminal_session::start_terminal_session_event_bridge(
                    app.handle().clone(),
                    state.terminal_sessions.clone(),
                );
                crate::commands::browser::start_browser_session_event_bridge(
                    app.handle().clone(),
                    state.browser_sessions.clone(),
                );
            }

            let control_endpoint_claim = control::claim_control_endpoint().map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("Wardian control endpoint is already owned for this WARDIAN_HOME: {error}"),
                )
            })?;
            crate::spawn_operations::recover_after_owner_acquired()
                .map_err(std::io::Error::other)?;

            if let Ok(resource_dir) = app.path().resource_dir() {
                if let Some(app_home) = crate::utils::fs::get_wardian_home() {
                    if let Err(err) = crate::utils::cli_install::install_cli_from_resources_to_home(
                        &resource_dir,
                        &app_home,
                    ) {
                        crate::utils::logging::log_debug(&format!(
                            "[Wardian] CLI install skipped: {err}"
                        ));
                    }
                }
            }

            // Forward external topology.json edits (CLI writes, hand edits) to the
            // frontend as topology-changed so an open GraphView refreshes live.
            if let Some(home) = crate::utils::fs::get_wardian_home() {
                let app_handle = app.handle().clone();
                match crate::topology_watch::spawn_topology_watcher(home, move || {
                    let _ = app_handle.emit("topology-changed", ());
                }) {
                    Ok(watcher) => {
                        app.manage(crate::topology_watch::TopologyWatcherHandle(
                            std::sync::Mutex::new(watcher),
                        ));
                    }
                    Err(error) => crate::utils::logging::log_debug(&format!(
                        "[Wardian] topology watcher not started: {error}"
                    )),
                }
            }

            let app_handle = app.handle().clone();
            manager::init_agent_classes(&app_handle);
            if let Err(error) = wardian_core::db::registered_dispatch::recover_standalone_dispatches() {
                crate::utils::logging::log_debug(&format!(
                    "[delivery] Registered dispatch recovery remains pending: {error}"
                ));
            }
            control::spawn_control_server(app_handle.clone(), control_endpoint_claim);
            remote::gateway::spawn_remote_gateway(app_handle.clone());

            let mut changes = app.state::<AppState>().conversation_archive.subscribe_changes();
            let desktop = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match changes.recv().await {
                        Ok(id) => { let _ = desktop.emit("chat-archive-changed", id); }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            start_metrics_supervisor(app.handle().clone());
            // Deliberately its own loop rather than work added to the metrics
            // tick: that tick drives live status and readiness. This loop also
            // owns the due-only telemetry retention opportunity after ingest,
            // so no second database-maintenance timer contends with it.
            state::telemetry_ingest::start_telemetry_ingest(app.handle().clone());

            if let Some(runs_dir) = wardian_core::paths::automation_runs_dir() {
                let interrupted = crate::automation::runs::fail_interrupted_runs(&runs_dir);
                if !interrupted.is_empty() {
                    crate::utils::logging::log_debug(&format!(
                        "[automation] marked {} interrupted run(s) failed on startup: {:?}",
                        interrupted.len(),
                        interrupted
                    ));
                }
            }

            tauri::async_runtime::spawn(async move {
                let state = app_handle.state::<AppState>();
                // Reconcile proved resource closure before taking the lease
                // snapshot used for roster restoration.
                if let Err(error) = state.resource_admission_host().await {
                    crate::utils::logging::log_debug(&format!(
                        "[delivery] Provider-start admission unavailable: {error}"
                    ));
                }
                let wardian_home = manager::get_wardian_home();
                let saved_roster_was_absent = commands::agent_roster::saved_roster_absent(
                    wardian_home.as_deref(),
                );
                let mut roster_restore_persisted = false;
                let startup_leases = wardian_core::conversation_lease::prune_expired_leases_persisted(
                    &chrono::Utc::now().to_rfc3339(),
                )
                .map(|removed| {
                    if removed > 0 {
                        manager::log_debug(&format!(
                            "[Wardian] Pruned {removed} expired conversation lease(s) during startup"
                        ));
                    }
                })
                .and_then(|()| wardian_core::conversation_lease::load_leases_checked());

                match &startup_leases {
                    Ok(leases) => {
                        if let Err(error) = reconcile_headless_agents(leases).await {
                            eprintln!("Failed to reconcile headless agents: {}", error);
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "Failed to verify conversation ownership during startup recovery: {}",
                            error
                        );
                    }
                }
                if let Some(app_dir) = wardian_home.as_ref() {
                    let state_path = app_dir.join("settings/state.json");
                    if let Ok(data) = std::fs::read_to_string(state_path) {
                        if let Ok(configs) = serde_json::from_str::<Vec<AgentConfig>>(&data) {
                            let selected_configs = configs.clone();
                            if let Ok(leases) = &startup_leases {
                                startup_restore::prior_holds::report_unverified_holds(
                                    &app_handle, &state, &selected_configs, leases,
                                ).await;
                            }
                            let mut seen_names = std::collections::HashSet::new();
                            // Fetch latest status from DB for all agents
                            let db_agents = wardian_core::db::get_all_agents().unwrap_or_default();
                            let db_created_at_map: std::collections::HashMap<String, Option<String>> =
                                db_agents
                                    .into_iter()
                                    .map(|agent| (agent.session_id, agent.created_at))
                                    .collect();

                            // Pass 1: prepare every config and publish the full roster
                            // immediately. Saved agents appear as inert "Restoring"
                            // placeholders until the provider-spawn boundary makes a
                            // fresh cross-process ownership decision.
                            type PendingSpawn = (
                                startup_restore::RestorePublication,
                                AgentConfig,
                                AgentConfig,
                                Option<String>,
                            );
                            let mut pending_spawns: Vec<PendingSpawn> = Vec::new();
                            let mut seen_ids = std::collections::HashSet::new();
                            for saved_config in configs {
                                // A duplicate saved ID must not wait on a claim
                                // this same pass already carries into pass 2.
                                if !seen_ids.insert(saved_config.session_id.clone()) {
                                    continue;
                                }
                                let exclusion_session_id = saved_config.session_id.clone();
                                let spawn_excluded = match tokio::task::spawn_blocking(move || {
                                    wardian_core::agent_spawn::restore_is_excluded(
                                        &exclusion_session_id,
                                    )
                                })
                                .await
                                {
                                    Ok(Ok(excluded)) => excluded,
                                    _ => true,
                                };
                                if spawn_excluded {
                                    let _ = wardian_core::registry_reconciliation::record_quarantine(
                                        app_dir,
                                        &saved_config.session_id,
                                        Some(&saved_config.session_name),
                                        "Durable spawn recovery excludes automatic restore; inspect the spawn operation before retrying.",
                                    );
                                    continue;
                                }
                                let Some(publication) = startup_restore::RestorePublication::begin(
                                    &state,
                                    &saved_config.session_id,
                                ).await else {
                                    continue;
                                };
                                let expected_saved_config = saved_config.clone();
                                // Only an unregistered agent may select the
                                // startup snapshot, while holding its claim.
                                let mut config = saved_config;
                                // Sanitize name
                                let mut sanitized_name = config
                                    .session_name
                                    .chars()
                                    .map(|c| {
                                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                                            c
                                        } else {
                                            '-'
                                        }
                                    })
                                    .collect::<String>();
                                if sanitized_name.is_empty() {
                                    sanitized_name = "agent".to_string();
                                }
                                let base_name = sanitized_name.clone();
                                let mut counter = 1;
                                while seen_names.contains(&sanitized_name) {
                                    sanitized_name = format!("{}-{}", base_name, counter);
                                    counter += 1;
                                }
                                seen_names.insert(sanitized_name.clone());
                                config.session_name = sanitized_name;
                                let last_born = db_created_at_map
                                    .get(&config.session_id)
                                    .cloned()
                                    .flatten();

                                if let Some(agent) = restore_without_authorized_start(
                                    config.clone(), last_born.clone(),
                                ) {
                                    publish_restored_agent(
                                        &app_handle, &publication, &config.session_id, agent,
                                    ).await;
                                    continue;
                                }

                                config.system_include_directories =
                                    Some(utils::fs::resolve_system_include_directories(
                                        &config.agent_class,
                                        &config.session_id,
                                    ));
                                if let Err(error) =
                                    commands::agent::prepare_restored_config_for_spawn(&mut config)
                                {
                                    let _ = wardian_core::registry_reconciliation::record_quarantine(
                                        app_dir,
                                        &config.session_id,
                                        Some(&config.session_name),
                                        &format!("agent restoration was skipped: {error}"),
                                    );
                                    eprintln!(
                                        "Failed to prepare restored agent {}: {}",
                                        config.session_id, error
                                    );
                                    let agent = restored_agent_without_process(
                                        config.clone(),
                                        "Error",
                                        format!(
                                            "Wardian could not restore this agent because its configuration could not be prepared.\r\n{}\r\n",
                                            error
                                        ),
                                        None,
                                        None,
                                    );
                                    publish_restored_agent(
                                        &app_handle, &publication, &config.session_id, agent,
                                    ).await;
                                    continue;
                                }
                                let placeholder = restored_agent_without_process(
                                    config.clone(),
                                    "Restoring",
                                    String::new(),
                                    None,
                                    last_born.clone(),
                                );
                                publish_restored_agent(
                                    &app_handle,
                                    &publication,
                                    &config.session_id,
                                    placeholder,
                                )
                                .await;
                                // The immutable startup lease snapshot is used
                                // for DB reconciliation only. Restore ownership
                                // is decided atomically at the provider-spawn
                                // boundary, after this roster pass completes.
                                pending_spawns.push((
                                    publication,
                                    expected_saved_config,
                                    config,
                                    last_born,
                                ));
                            }

                            // Pass 1 has put every saved agent on the roster, so
                            // a roster listed from here on is complete.
                            commands::agent_roster::mark_agent_roster_restored(&app_handle);

                            // Replay settled Claude completions before any
                            // restored provider watcher starts. This includes
                            // saved-Off agents, whose normal runtime has no
                            // Claude watcher to finish an uncommitted card.
                            let startup_publications = pending_spawns
                                .iter()
                                .map(|(publication, _, _, _)| publication)
                                .collect::<Vec<_>>();
                            manager::replay_settled_claude_completions(
                                &app_handle,
                                &startup_publications,
                            )
                            .await;

                            // Pass 2: spawn PTY agents with bounded concurrency,
                            // replacing each placeholder in place as its provider
                            // becomes ready. Each spawn costs seconds (stale-process
                            // cleanup, PTY open, provider CLI boot), so a sequential
                            // loop left the tail of a large roster stuck on its
                            // "Restoring" placeholder for minutes; unbounded
                            // parallelism would thundering-herd the provider CLIs.
                            const RESTORE_SPAWN_CONCURRENCY: usize = 4;
                            let restore_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(
                                RESTORE_SPAWN_CONCURRENCY,
                            ));
                            type PendingStartupRetry = (
                                AgentConfig,
                                AgentConfig,
                                std::sync::Arc<std::sync::Mutex<String>>,
                                Option<String>,
                                startup_restore::StartupRestoreRetryKind,
                                wardian_core::conversation_lease::ConversationLease,
                            );
                            let pending_startup_retries = std::sync::Arc::new(
                                std::sync::Mutex::new(Vec::<PendingStartupRetry>::new()),
                            );
                            let mut restore_tasks = tokio::task::JoinSet::new();
                            for (publication, expected_saved_config, mut config, last_born) in pending_spawns {
                                let app_handle = app_handle.clone();
                                let restore_slots = restore_slots.clone();
                                let pending_startup_retries = pending_startup_retries.clone();
                                restore_tasks.spawn(async move {
                                    let Ok(_permit) = restore_slots.clone().acquire_owned().await else {
                                        return;
                                    };
                                    if let Some(agent) = restore_without_authorized_start(
                                        config.clone(), last_born.clone(),
                                    ) {
                                        publish_restored_agent(
                                            &app_handle, &publication, &config.session_id, agent,
                                        ).await;
                                        return;
                                    }
                                    let mut publication_disposition =
                                        manager::SpawnPublicationDisposition::new();
                                    let spawn_result = match commands::agent::prepare_provider_owned_fresh_identity(
                                        &mut config,
                                    )
                                    .await
                                    {
                                        Ok(()) => manager::spawn::spawn_agent_for_startup_restore(
                                            app_handle.clone(),
                                            config.clone(),
                                            true,
                                            last_born.clone(),
                                            publication_disposition.failure_signal(),
                                        )
                                        .await,
                                        Err(error) => Err(
                                            manager::spawn::StartupRestoreSpawnError::Other(error),
                                        ),
                                    };
                                    let (agent, spawned, retry) = match spawn_result {
                                        Ok(agent) => (agent, true, None),
                                        Err(error) => {
                                            publication_disposition.fail();
                                            eprintln!(
                                                "Failed to restore agent {}: {}",
                                                config.session_id, error
                                            );
                                            utils::logging::log_debug(&format!(
                                                "[Wardian] Failed to restore agent {}: {}",
                                                config.session_id, error
                                            ));
                                            let conflict = error.conflict_lease().cloned();
                                            let headless_retry = conflict.as_ref().and_then(|lease| {
                                                startup_restore::retryable_headless_execution_restore_lease(
                                                    &config,
                                                    lease,
                                                )
                                            });
                                            let lifecycle_retry = conflict.as_ref().and_then(|lease| {
                                                if startup_restore::is_clear_restore_owner(lease)
                                                    && !startup_restore::matching_clear_restore_lease(
                                                        &expected_saved_config,
                                                        lease,
                                                    )
                                                {
                                                    return None;
                                                }
                                                startup_restore::retryable_lifecycle_restore_lease(
                                                    &config,
                                                    lease,
                                                )
                                            });
                                            let current_leases = wardian_core::conversation_lease::load_leases_checked();
                                            let now = chrono::Utc::now();
                                            let lease_now = now.to_rfc3339();
                                            let active_headless = headless_retry.is_some()
                                                || current_leases.as_ref().is_ok_and(|leases| {
                                                startup_restore::has_active_headless_execution_lease(
                                                    &config,
                                                    leases,
                                                    &lease_now,
                                                )
                                            });
                                            let retry = headless_retry
                                                .map(|lease| (
                                                    startup_restore::StartupRestoreRetryKind::HeadlessExecutionLease,
                                                    lease,
                                                ))
                                                .or_else(|| {
                                                    if active_headless {
                                                        None
                                                    } else {
                                                        lifecycle_retry.map(|lease| (
                                                            startup_restore::StartupRestoreRetryKind::LifecycleLease,
                                                            lease,
                                                        ))
                                                    }
                                                });
                                            if active_headless {
                                                let _ = wardian_core::db::update_agent_status(
                                                    &config.session_id,
                                                    "Headless",
                                                    None,
                                                );
                                                (restored_agent_without_process(
                                                    config.clone(),
                                                    "Headless",
                                                    String::new(),
                                                    None,
                                                    last_born.clone(),
                                                ), false, retry)
                                            } else {
                                                let _ = wardian_core::db::update_agent_status(
                                                    &config.session_id,
                                                    "Error",
                                                    None,
                                                );
                                                (restored_agent_without_process(
                                                    config.clone(),
                                                    "Error",
                                                    format!(
                                                        "Wardian withheld provider restore to avoid a duplicate writer.\r\n{}\r\n",
                                                        error
                                                    ),
                                                    None,
                                                    last_born.clone(),
                                                ), false, retry)
                                            }
                                        }
                                    };
                                    let state = app_handle.state::<AppState>();
                                    let status = if spawned {
                                        publication
                                            .publish_spawned(&state, agent, publication_disposition)
                                            .await
                                    } else {
                                        publication.publish(&state, agent).await
                                    };
                                    manager::publish_agent_status(
                                        &app_handle,
                                        &config.session_id,
                                        &status,
                                    );
                                    crate::control::spawn_agent_messaging_after_restore(
                                        &app_handle,
                                        &config.session_id,
                                    );
                                    let _ = app_handle.emit("agents-updated", ());
                                    schedule_restored_agent_archive_sync(
                                        app_handle.clone(),
                                        config.session_id.clone(),
                                    );
                                    if let Some((retry_kind, expected_lease)) = retry {
                                        // The wait is detached and holds neither the
                                        // per-agent lifecycle gate nor a restore slot.
                                        drop(publication);
                                        drop(_permit);
                                        pending_startup_retries
                                            .lock()
                                            .expect("pending lifecycle retry list poisoned")
                                            .push((
                                                expected_saved_config,
                                                config,
                                                status,
                                                last_born,
                                                retry_kind,
                                                expected_lease,
                                            ));
                                    }
                                });
                            }
                            while restore_tasks.join_next().await.is_some() {}
                            match startup_restore::persist_roster(
                                &state,
                                &selected_configs,
                            )
                            .await
                            {
                                Ok(()) => {
                                    roster_restore_persisted = true;
                                    let retries = std::mem::take(
                                        &mut *pending_startup_retries
                                            .lock()
                                            .expect("pending lifecycle retry list poisoned"),
                                    );
                                    for (
                                        original_saved_config,
                                        retry_config,
                                        status,
                                        last_born,
                                        retry_kind,
                                        expected_lease,
                                    ) in retries
                                    {
                                        schedule_startup_conflict_restore_retry(
                                            app_handle.clone(),
                                            vec![original_saved_config, retry_config.clone()],
                                            retry_config,
                                            status,
                                            last_born,
                                            StartupConflictRestoreRetry {
                                                expected_lease,
                                                kind: retry_kind,
                                            },
                                            restore_slots.clone(),
                                        );
                                    }
                                }
                                Err(error) => manager::log_debug(&format!(
                                    "[WARDIAN] Failed to persist state snapshot: {error}",
                                )),
                            }
                            let _ = app_handle.emit("agents-updated", ());
                        }
                    }
                }
                let empty_roster_initialized = match wardian_home.as_deref() {
                    Some(home) if saved_roster_was_absent => {
                        commands::agent_roster::initialize_empty_roster(home).await
                    }
                    _ => false,
                };
                if empty_roster_initialized {
                    commands::agent_roster::mark_agent_roster_restored(&app_handle);
                }
                for recovered in recovered_replacements {
                    if let Some(intent) = recovered.session_close_intent {
                        if let Err(error) = crate::automation::session_close::invoke_matching(
                            app_handle.clone(),
                            intent.into(),
                        )
                        .await
                        {
                            crate::utils::logging::log_debug(&format!(
                                "[WARDIAN] recovered session-close intent remains pending for {}: {error}",
                                recovered.session_id
                            ));
                            continue;
                        }
                    }
                    if let Err(error) =
                        wardian_core::agent_replacement::complete_recovered_replacement(
                            &recovered.session_id,
                            &recovered.generation_id,
                        )
                    {
                        crate::utils::logging::log_debug(&format!(
                            "[WARDIAN] recovered replacement journal cleanup deferred for {}: {error}",
                            recovered.session_id
                        ));
                    }
                }
                if commands::agent_roster::automation_startup_ready(
                    roster_restore_persisted,
                    empty_roster_initialized,
                ) {
                    crate::automation::schedule::start_scheduler(app_handle.clone()).await;
                    crate::automation::listener::start(app_handle.clone()).await;
                } else {
                    utils::logging::log_debug(
                        "[WARDIAN] automation triggers withheld because the saved agent roster was not restored",
                    );
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::artifacts::ack_artifact_presentation,
            commands::artifacts::get_artifact_resource,
            commands::artifacts::mark_artifact_attention_read,
            commands::browser::browser_engine_status,
            commands::browser::open_browser_session,
            commands::browser::list_browser_sessions,
            commands::browser::pending_browser_surface_opens,
            commands::browser::ack_browser_surface_open,
            commands::browser::get_browser_session,
            commands::browser::close_browser_session,
            commands::browser::navigate_browser_session,
            commands::browser::answer_browser_dialog,
            commands::browser::close_browser_popup,
            commands::browser::attach_browser_screencast,
            commands::browser::detach_browser_screencast,
            commands::browser::send_browser_pointer,
            commands::browser::send_browser_wheel,
            commands::browser::send_browser_key,
            commands::browser::set_browser_viewport,
            commands::workbench::get_workbench_boot_config,
            commands::workbench::load_workbench_state,
            commands::workbench::save_workbench_state,
            commands::workbench::reset_workbench_state,
            commands::agent::spawn_agent,
            commands::agent::get_generated_agent_name,
            commands::agent::list_provider_readiness,
            commands::agent::list_provider_model_catalog,
            commands::agent::clone_agent,
            commands::agent::get_agent_clone_preview,
            commands::agent::list_agents,
            commands::agent_roster::agent_roster_restored,
            commands::telemetry::list_agent_metrics,
            commands::agent::kill_agent,
            commands::agent::power::pause_agent,
            commands::agent::power::resume_agent,
            commands::agent::dormancy::agent_dormancy_report,
            commands::agent::clear_agent_session,
            commands::agent::rename_agent,
            commands::agent::reorder_agents,
            commands::agent::update_agent_config,
            commands::agent::update_agent_model_selection,
            commands::agent::build_agent_cli_command,
            commands::agent::enable_agent_worktree,
            commands::agent::list_agent_worktrees,
            commands::agent::assign_agent_worktree,
            commands::agent::delete_agent_worktree,
            commands::agent::disable_agent_worktree,
            commands::chat::load_agent_chat_transcript,
            commands::chat::load_agent_chat_page,
            commands::memory::memory_list,
            commands::memory::memory_get,
            commands::memory::memory_history,
            commands::memory::memory_maintenance_parse,
            commands::memory::memory_maintenance_preview,
            commands::memory::memory_maintenance_apply,
            commands::memory::memory_maintenance_receipt,
            commands::conversation::list_conversations,
            commands::conversation::show_conversation,
            commands::agent_reach::load_agent_reach,
            commands::change_review::load_change_review,
            commands::change_review::load_change_review_prefs,
            commands::change_review::load_change_review_watermark,
            commands::change_review::save_change_review_prefs,
            commands::change_review::save_change_review_watermark,
            commands::debug::debug_remove_agent_input_sender,
            commands::debug::debug_pause_agent_input_sender,
            commands::debug::debug_push_agent_watch_output,
            commands::debug::debug_set_agent_status,
            #[cfg(debug_assertions)]
            commands::debug::debug_grant_file_resource_for_e2e,
            #[cfg(debug_assertions)]
            commands::debug::debug_file_resource_stats,
            commands::files::open_file_resource,
            commands::files::close_file_resource,
            commands::files::read_file_resource_text,
            commands::files::save_file_resource_text,
            commands::files::issue_file_resource_ticket,
            commands::files::close_file_renderer_lease,
            commands::files::pick_file_resource_save_target,
            commands::files::save_file_resource_as_text,
            commands::file_recovery::checkpoint_file_recovery,
            commands::file_recovery::list_file_recoveries,
            commands::file_recovery::get_file_recovery,
            commands::file_recovery::discard_file_recovery,
            commands::file_recovery::merge_file_recovery,
            commands::telemetry::telemetry_overview,
            commands::telemetry::telemetry_dashboard,
            commands::telemetry::telemetry_fleet,
            commands::telemetry::load_dashboard_prefs,
            commands::telemetry::save_dashboard_prefs,
            commands::telemetry::telemetry_matrix,
            commands::telemetry::telemetry_activity,
            commands::telemetry::telemetry_refresh,
            commands::telemetry_agent_breakdown::telemetry_agent_breakdown,
            commands::terminal::send_input_to_agent,
            commands::terminal::submit_prompt_to_agent,
            commands::terminal::send_binary_input_to_agent,
            commands::terminal::inject_session_input,
            commands::terminal::resize_agent_terminal,
            commands::terminal::read_agent_pty,
            commands::terminal_session::register_terminal_presentation,
            commands::terminal_session::update_chat_draft_presence,
            commands::terminal_session::update_terminal_presentation,
            commands::terminal_session::unregister_terminal_presentation,
            commands::terminal_session::report_terminal_presentation_viewport,
            commands::terminal_session::begin_terminal_activation,
            commands::terminal_session::ack_terminal_activation,
            commands::terminal_session::begin_terminal_owner_resync,
            commands::terminal_session::ack_terminal_owner_resync,
            commands::terminal_session::request_terminal_snapshot,
            commands::terminal_session::subscribe_terminal_events,
            commands::terminal_session::read_terminal_events,
            commands::terminal_session::ack_terminal_events,
            commands::terminal_session::unsubscribe_terminal_events,
            commands::terminal_session::send_terminal_presentation_input,
            commands::terminal_session::send_terminal_presentation_binary,
            commands::terminal_session::resize_terminal_presentation,
            commands::terminal::ensure_user_terminal,
            commands::terminal::send_input_to_user_terminal,
            commands::terminal::send_binary_input_to_user_terminal,
            commands::terminal::resize_user_terminal,
            commands::terminal::read_user_terminal_pty,
            commands::terminal::restart_user_terminal,
            commands::terminal::set_user_terminal_cwd,
            commands::class::list_agent_classes,
            commands::class::create_agent_class,
            commands::class::delete_agent_class,
            commands::class::reset_class_to_default,
            commands::fs::resolve_system_include_directories,
            commands::fs::validate_directory_path,
            commands::fs::get_explorer_root,
            commands::fs::get_directory_preview,
            commands::fs::get_directory_tree,
            commands::fs::explorer_watch,
            commands::fs::explorer_unwatch,
            commands::fs::delete_file,
            commands::fs::reveal_in_explorer,
            commands::fs::open_in_external_editor,
            commands::fs::terminal_link_target_exists,
            commands::fs::read_file_preview,
            commands::git::git_status,
            commands::git::git_init,
            commands::git::git_clone_repository,
            commands::git::git_log,
            commands::git::git_commit_changes,
            commands::git::git_commit_diff,
            commands::git::git_diff_file,
            commands::git::git_diff_file_against_workspace,
            commands::git::git_show_file_revision,
            commands::git::git_stage,
            commands::git::git_apply_diff_hunk,
            commands::git::git_unstage,
            commands::git::git_discard_changes,
            commands::git::git_ignore,
            commands::git::git_commit,
            commands::git::git_commit_signed,
            commands::git::git_commit_staged_signed,
            commands::git::git_commit_all_signed,
            commands::git::git_commit_signed_no_verify,
            commands::git::git_commit_staged_signed_no_verify,
            commands::git::git_commit_all_signed_no_verify,
            commands::git::git_rebase_abort,
            commands::git::git_commit_no_verify,
            commands::git::git_commit_staged_no_verify,
            commands::git::git_commit_all_no_verify,
            commands::git::git_commit_empty,
            commands::git::git_commit_empty_no_verify,
            commands::git::git_commit_amend,
            commands::git::git_commit_amend_no_verify,
            commands::git::git_commit_staged_amend_no_verify,
            commands::git::git_commit_all_amend_no_verify,
            commands::git::git_commit_staged_amend,
            commands::git::git_commit_all_amend,
            commands::git::git_undo_last_commit,
            commands::git::git_pull,
            commands::git::git_list_branches,
            commands::git::git_checkout_branch,
            commands::git::git_create_branch,
            commands::git::git_stash_push,
            commands::git::git_list_stashes,
            commands::git::git_show_stash,
            commands::git::git_stash_staged,
            commands::git::git_stash_apply_latest,
            commands::git::git_stash_apply,
            commands::git::git_stash_pop_latest,
            commands::git::git_stash_pop,
            commands::git::git_stash_drop,
            commands::git::git_stash_drop_all,
            commands::git::git_fetch,
            commands::git::git_push,
            commands::git::git_watch,
            commands::git::git_unwatch,
            commands::watchlist::load_watchlists,
            commands::watchlist::save_watchlists,
            commands::watchlist::load_watchlist_prefs,
            commands::watchlist::save_watchlist_prefs,
            commands::watchlist::load_queue_items,
            commands::watchlist::dismiss_agent_completions,
            commands::watchlist::save_queue_items,
            commands::watchlist::load_queue_preferences,
            commands::watchlist::save_queue_preferences,
            commands::watchlist::load_agent_interactions,
            commands::watchlist::save_agent_interactions,
            commands::inbox::list_inbox_notifications,
            commands::inbox::resolve_inbox_notification,
            commands::inbox::list_automation_inbox_approvals,
            commands::inbox::list_automation_inbox_terminal_runs,
            commands::topology::get_topology,
            commands::topology::add_topology_edge,
            commands::topology::remove_topology_edge,
            commands::topology::ignore_topology_pair,
            commands::topology::get_pair_activity,
            commands::automation::automation_parse,
            commands::automation::automation_validate,
            commands::automation::automation_write,
            commands::automation::automation_list_blueprints,
            commands::automation::automation_list_runs,
            commands::automation::automation_read_run,
            commands::automation::automation_node_why,
            commands::automation::temporary_worker_root_summaries,
            commands::automation::temporary_worker_root_details,
            commands::automation::automation_run,
            commands::automation::automation_resume,
            commands::automation::automation_approve,
            commands::automation::automation_cancel,
            commands::automation::schedule_create,
            commands::automation::schedule_update,
            commands::automation::schedule_list,
            commands::listener::listener_list,
            commands::listener::listener_save,
            commands::listener::listener_delete,
            commands::listener::listener_set_enabled,
            commands::listener::listener_set_webhook_secret,
            commands::listener::listener_set_poll_headers,
            commands::listener::listener_gateway_config,
            commands::listener::listener_gateway_save,
            commands::automation::schedule_pause,
            commands::automation::schedule_resume,
            commands::automation::schedule_remove,
            commands::automation::schedule_run_now,
            commands::library::get_library_index,
            commands::library::get_library_index_page,
            commands::library::read_library_item,
            commands::library::save_library_item,
            commands::library::update_library_metadata,
            commands::library::create_library_folder,
            commands::library::rename_library_entry,
            commands::library::delete_library_entry,
            commands::library::set_skill_deployments,
            commands::library::remove_orphan_deployment,
            commands::library::open_library_folder,
            commands::library::deploy_skill,
            commands::library::list_deployed_skills,
            commands::library::list_deployed_skill_refs,
            commands::library::library_watch,
            commands::library::library_unwatch,
            commands::patch::run_gemini_patch,
            commands::remote::approve_remote_pairing_request,
            commands::remote::create_remote_pairing_offer,
            commands::remote::create_remote_client_pairing_offer,
            commands::remote::list_pending_remote_pairing_requests,
            commands::remote::list_remote_devices,
            commands::remote::load_remote_access_status,
            commands::remote::load_remote_gateway_bind_failure,
            commands::remote::load_remote_gateway_config,
            commands::remote::load_remote_setup_check,
            commands::remote::reject_remote_pairing_request,
            commands::remote::revoke_remote_device,
            commands::remote::save_remote_gateway_config,
            commands::remote::submit_inbox_provider_choice,
            #[cfg(debug_assertions)]
            commands::settings::load_shell_settings,
            commands::settings::get_settings_folder_path,
            commands::settings::get_wardian_home_path,
            commands::settings::get_update_eligibility,
            commands::settings::restart_app,
            commands::settings::install_update_with_windows_handoff,
            commands::settings::list_available_shells,
            commands::settings::load_app_settings,
            commands::settings::save_app_settings,
            commands::settings::save_shell_settings,
            commands::settings::save_agent_session_persistence,
            commands::settings::sync_provider_theme_settings,
            commands::settings::load_onboarding_hints,
            commands::settings::dismiss_onboarding_hint,
            commands::settings::set_contextual_tips_enabled,
            commands::settings::set_guided_tour_state,
            commands::settings::reset_onboarding_hints,
        ])
        .build(app_context())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            let state = app_handle.state::<AppState>();
            tauri::async_runtime::block_on(async {
                state.interactions.shutdown_host_tasks().await;
                if let Err(error) = state.remote_listener.shutdown().await {
                    crate::utils::logging::log_debug(&format!(
                        "Remote gateway exit cleanup: {error}"
                    ));
                }
                state.file_resources.close_all().await;
                // Headless browsers are child processes; leaving them running
                // after the app quits would strand them with no owner.
                state.browser_sessions.shutdown_all().await;
                if let Err(error) = state.native_delivery.shutdown_all().await {
                    crate::utils::logging::log_debug(&format!(
                        "Native owner exit cleanup: {error}"
                    ));
                }
            });
        }
    });
}

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
fn register_update_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    if commands::settings::update_plugins_enabled_for_current_build() {
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    } else {
        builder
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn register_update_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
}

pub(crate) mod classes;
pub(crate) mod claude;
pub(crate) mod claude_turn_ended;
pub(crate) mod claude_verdict;
pub(crate) mod codex;
pub(crate) mod codex_onboarding;
pub(crate) mod codex_shared;
pub(crate) mod codex_stop;
mod codex_terminal_theme;
#[cfg(any(windows, test))]
mod conpty_startup;
pub(crate) mod headless;
pub(crate) mod headless_identity;
pub(crate) mod opencode;
pub(crate) mod pi_receipt;
pub(crate) mod roster_io;
pub(crate) mod session_identity;
pub(crate) mod spawn;
#[cfg(test)]
mod spawn_tests;
pub(crate) mod telemetry;
pub(crate) mod turn_completion;

// ── Re-exports for backward compatibility ───────────────────────────
// All external callers (lib.rs, commands/*) continue to use
// crate::manager::* exactly as before.

pub use classes::{get_all_agent_classes, init_agent_classes, save_classes};
pub(crate) use codex_onboarding::{should_publish_provisionally, CodexAttachmentCompletion};
pub(crate) use headless::run_headless_with_client_authority;
pub use headless::{
    obtain_session_id, run_headless_with_options, HeadlessRunError, HeadlessRunErrorKind,
    HeadlessRunOptions, DEFAULT_HEADLESS_RUN_TIMEOUT,
};
pub(crate) use session_identity::{
    apply_provider_identity, validate_config_for_launch, validate_session_values_for_launch,
};
pub use spawn::{resize_pty, spawn_agent_with_lease};
pub(crate) use spawn::{RegistrationPublicationState, SpawnPublicationDisposition};
pub use telemetry::{get_all_metrics, get_app_metrics};

pub use crate::utils::fs::*;
pub use crate::utils::logging::{log_debug, log_terminal_trace_bytes, log_terminal_trace_note};
pub use crate::utils::process::new_headless_command;
#[cfg(windows)]
pub use crate::utils::process::{
    app_process_supervisor_active, assign_pid_to_job, create_kill_on_close_job,
    force_kill_process_tree,
};
pub use crate::utils::shell::build_program_launch;

use crate::state::{ActiveAgent, AppState};
use portable_pty::CommandBuilder;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter, Manager};
use wardian_core::control::{ProviderInputReadiness, ProviderReadyEvidence};
use wardian_core::conversations::write_json_atomic;
use wardian_core::models::{AgentConfig, AgentEvent};
pub(crate) fn session_bootstrap_prompt() -> &'static str {
    "Introduce yourself"
}

pub fn terminate_active_agent_process(agent: &mut ActiveAgent) {
    clear_agent_interrupted(&agent.current_status);

    // IMPORTANT: Kill the process tree FIRST while the parent is still alive.
    // If we kill the PTY child (cmd.exe) first, its children (claude.exe, node.exe,
    // etc.) become orphaned and taskkill /T can no longer enumerate them via parent PID.
    #[cfg(windows)]
    {
        if let Some(job) = agent
            .job_object
            .as_ref()
            .filter(|job| job.contained_from_launch())
        {
            if let Err(error) = job.terminate() {
                log_debug(&format!(
                    "[Wardian] Contained provider stop failed: {error}"
                ));
            }
        } else if let Some(pid) = agent.process_id {
            if let Err(err) = force_kill_process_tree(pid) {
                let sid = agent.config.lock().unwrap().session_id.clone();
                log_debug(&format!(
                    "[Wardian] Failed to force-kill process tree for session {} via PID {}: {}",
                    sid, pid, err
                ));
            }
        }
    }

    // Now kill the direct PTY child (may already be dead from the tree kill above).
    if let Some(mut child) = agent.child_process.take() {
        let _ = child.kill();
    }

    for mut child in agent.background_processes.drain(..) {
        #[cfg(windows)]
        {
            if let Err(err) = force_kill_process_tree(child.id()) {
                let sid = agent.config.lock().unwrap().session_id.clone();
                log_debug(&format!(
                    "[Wardian] Failed to force-kill background process for session {} via PID {}: {}",
                    sid,
                    child.id(),
                    err
                ));
            }
        }
        let _ = child.kill();
    }

    // Drop the Job Object last as a final safety net — its KILL_ON_JOB_CLOSE flag
    // will terminate any remaining processes still assigned to the job.
    #[cfg(windows)]
    {
        let _ = agent.job_object.take();
    }

    let _ = agent.memory_capability.take();
    agent.process_id = None;
}

/// Release a newly created prior-session hold only after exact runtime-tree
/// exit is observed. Legacy and uncontained runtimes keep their durable fence.
pub(crate) async fn terminate_rotated_agent_process(
    agent: &mut ActiveAgent,
    hold: Option<&wardian_core::conversation_lease::ConversationLeaseOwner>,
) -> Result<(), String> {
    terminate_rotated_agent_process_with_evidence(agent, hold, || Ok(()))
        .await
        .map(|_| ())
}

/// Indicates whether closure of the captured runtime was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeStopEvidence {
    Verified,
    Unverified,
}

pub(crate) async fn terminate_rotated_agent_process_with_evidence(
    agent: &mut ActiveAgent,
    hold: Option<&wardian_core::conversation_lease::ConversationLeaseOwner>,
    on_verified_tree_exit: impl FnOnce() -> Result<(), String> + Send,
) -> Result<RuntimeStopEvidence, String> {
    let has_runtime = agent.runtime_generation.is_some()
        || agent.process_id.is_some()
        || agent.child_process.is_some()
        || !agent.background_processes.is_empty();
    #[cfg(windows)]
    if agent
        .job_object
        .as_ref()
        .is_some_and(|job| job.contained_from_launch())
        && agent.child_process.is_some()
        && agent.background_processes.is_empty()
    {
        let job = agent.job_object.take().expect("contained job checked");
        let mut child = agent.child_process.take().expect("child handle checked");
        // The retained job and child handles are the only termination authority.
        // Do not use a PID again after beginning stop or across an await.
        agent.process_id = None;
        agent.memory_capability.take();
        clear_agent_interrupted(&agent.current_status);
        let claude_identity = agent
            .config
            .lock()
            .ok()
            .filter(|config| config.provider == "claude")
            .map(|config| config.clone())
            .zip(agent.runtime_generation);
        let stopped = if let Some((config, generation)) = &claude_identity {
            match job
                .stop_and_join_for_claude_mod(&config.session_id, *generation, child.as_mut())
                .await
            {
                Ok(receipt) => {
                    if let Err(error) = crate::delivery::claude_mod::resolve_generation_exit(
                        config,
                        *generation,
                        &receipt,
                    )
                    .await
                    {
                        log_debug(&format!(
                            "[Wardian] Claude mod exit reconciliation failed: {error}"
                        ));
                    }
                    Ok(())
                }
                Err(error) => Err(error),
            }
        } else {
            job.stop_and_join(child.as_mut()).await
        };
        match stopped {
            Ok(()) => {
                on_verified_tree_exit()?;
                if let Some(hold) = hold {
                    wardian_core::conversation_lease::release_lease_owner_persisted(hold)?;
                }
                return Ok(RuntimeStopEvidence::Verified);
            }
            Err(error) => {
                log_debug(&format!(
                    "[Wardian] Previous provider hold retained: {error}"
                ));
                // Dropping the job still requests tree termination, but failure
                // or timeout is not an exit receipt and must retain the hold.
                return Ok(RuntimeStopEvidence::Unverified);
            }
        }
    }
    let _ = (hold, on_verified_tree_exit);
    terminate_active_agent_process(agent);
    Ok(if has_runtime {
        RuntimeStopEvidence::Unverified
    } else {
        RuntimeStopEvidence::Verified
    })
}

fn interrupted_status_arcs() -> &'static std::sync::Mutex<HashSet<usize>> {
    static INTERRUPTED_STATUS_ARCS: OnceLock<std::sync::Mutex<HashSet<usize>>> = OnceLock::new();
    INTERRUPTED_STATUS_ARCS.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

fn status_arc_key(current_status: &std::sync::Arc<std::sync::Mutex<String>>) -> usize {
    std::sync::Arc::as_ptr(current_status) as usize
}

/// Prevents late provider events from reviving an agent after a user interrupt.
pub(crate) fn mark_agent_interrupted(current_status: &std::sync::Arc<std::sync::Mutex<String>>) {
    let mut interrupted = interrupted_status_arcs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    interrupted.insert(status_arc_key(current_status));
}

pub(crate) fn clear_agent_interrupted(current_status: &std::sync::Arc<std::sync::Mutex<String>>) {
    let mut interrupted = interrupted_status_arcs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    interrupted.remove(&status_arc_key(current_status));
}

pub(crate) async fn clear_agent_interrupted_for_session(state: &AppState, session_id: &str) {
    let current_status = {
        let agents = state.agents.lock().await;
        agents
            .get(session_id)
            .map(|agent| agent.current_status.clone())
    };
    if let Some(current_status) = current_status {
        clear_agent_interrupted(&current_status);
    }
}

fn should_suppress_interrupted_status(
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    next_status: &str,
) -> bool {
    if !matches!(
        wardian_core::identity::normalize_status(next_status).as_str(),
        "processing" | "action_required"
    ) {
        return false;
    }

    let interrupted = interrupted_status_arcs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    interrupted.contains(&status_arc_key(current_status))
}

/// Reserve an admitted status intent while holding its status Arc stable.
///
/// The admission check happens before this helper so blocked provider states do
/// not invalidate an already queued status transition.
pub(crate) fn reserve_agent_status_intent(
    state: &AppState,
    admission: codex_onboarding::CodexStatusAdmission,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    next_status: &str,
) -> Option<u64> {
    if admission == codex_onboarding::CodexStatusAdmission::Blocked {
        return None;
    }
    let status = current_status.lock().ok()?;
    if *status != expected_status {
        return None;
    }
    Some(state.reserve_status_intent(session_id, current_status, next_status))
}

/// Commit a replacement publication only while its status still matches and
/// no newer admitted intent targets a different status. Preserve a revision
/// already committed for this exact Arc and value.
pub(crate) fn commit_agent_status_publication(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
) -> Option<u64> {
    let current = current_status.lock().ok()?;
    if *current != expected_status {
        return None;
    }
    state.commit_status_publication_revision(session_id, current_status, expected_status)
}

pub(crate) fn set_agent_status(
    app: &AppHandle,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    next_status: &str,
) {
    let Ok(expected_status) = current_status.lock().map(|status| status.clone()) else {
        return;
    };
    set_agent_status_if_current(
        app,
        session_id,
        current_status,
        &expected_status,
        next_status,
    );
}

/// Applies the Claude trust action status and returns its committed revision.
/// The readiness handoff retains this token so a later intent with the same
/// text cannot be mistaken for the transition that assigned the startup action.
pub(crate) fn set_agent_status_and_get_intent<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    next_status: &str,
) -> Option<u64> {
    if next_status != "Action Needed" {
        return None;
    }
    let Ok(expected_status) = current_status.lock().map(|status| status.clone()) else {
        return None;
    };
    if expected_status.eq_ignore_ascii_case(next_status) {
        return None;
    }
    let admission =
        codex_onboarding::status_admission(app, session_id, current_status, next_status);
    if admission != codex_onboarding::CodexStatusAdmission::Allowed {
        return None;
    }
    let state = app.state::<AppState>();
    let intent_revision = reserve_agent_status_intent(
        state.inner(),
        admission,
        session_id,
        current_status,
        &expected_status,
        next_status,
    )?;
    let (status_sequence, status_revision) = apply_admitted_status_transition(
        state.inner(),
        session_id,
        current_status,
        &expected_status,
        intent_revision,
        next_status,
    )?;
    schedule_agent_status_observation_inner(
        app,
        session_id,
        current_status,
        AgentStatusObservationSchedule {
            status: next_status.to_string(),
            status_sequence,
            status_revision,
            input_generation: None,
            queue_dispatch: None,
        },
    );
    Some(status_revision)
}

/// Applies a status transition only while the caller's expected state remains
/// current. Delayed startup handoffs use this to preserve a newer provider
/// action that arrives between screen validation and publication.
pub(crate) fn set_agent_status_if_current(
    app: &AppHandle,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    next_status: &str,
) {
    let _ = set_agent_status_if_current_with_intent(
        app,
        session_id,
        current_status,
        expected_status,
        next_status,
    );
}

fn set_agent_status_if_current_with_intent(
    app: &AppHandle,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    next_status: &str,
) -> Option<u64> {
    let admission =
        codex_onboarding::status_admission(app, session_id, current_status, next_status);
    if admission == codex_onboarding::CodexStatusAdmission::Blocked {
        return None;
    }
    let state = app.state::<AppState>();
    let intent_revision = reserve_agent_status_intent(
        state.inner(),
        admission,
        session_id,
        current_status,
        expected_status,
        next_status,
    )?;
    match admission {
        codex_onboarding::CodexStatusAdmission::Blocked => return None,
        codex_onboarding::CodexStatusAdmission::WaitForRoster => {
            codex_onboarding::defer_status_transition(
                app,
                session_id,
                current_status,
                expected_status.to_string(),
                intent_revision,
                next_status.to_string(),
            );
            return Some(intent_revision);
        }
        codex_onboarding::CodexStatusAdmission::Allowed => {}
    }
    if let Some((status_sequence, status_revision)) = apply_admitted_status_transition(
        state.inner(),
        session_id,
        current_status,
        expected_status,
        intent_revision,
        next_status,
    ) {
        schedule_agent_status_observation(
            app,
            session_id,
            current_status,
            next_status.to_string(),
            status_sequence,
            status_revision,
        );
    }
    Some(intent_revision)
}

/// Commit an admitted status only while its exact runtime and intent still win.
/// Returns its observation sequence and committed status revision.
pub(crate) fn apply_admitted_status_transition(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    intent_revision: u64,
    next_status: &str,
) -> Option<(u64, u64)> {
    apply_admitted_status_transition_after_commit(
        state,
        session_id,
        current_status,
        expected_status,
        intent_revision,
        next_status,
        || true,
    )
}

/// Commits a caller-owned readiness proof before exposing its associated
/// status, while the exact status Arc and admitted intent are locked.
pub(crate) fn apply_admitted_status_transition_after_commit<F>(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    intent_revision: u64,
    next_status: &str,
    commit: F,
) -> Option<(u64, u64)>
where
    F: FnOnce() -> bool,
{
    let mut status = current_status.lock().ok()?;
    if state.status_intent_revision(session_id, current_status) != intent_revision
        || *status != expected_status
        || *status == next_status
        || !commit()
    {
        return None;
    }
    *status = next_status.to_string();
    let status_revision = state.commit_status_revision(session_id, current_status, next_status);
    let status_sequence = state.next_status_observation_sequence(session_id);
    Some((status_sequence, status_revision))
}

/// Commits a readiness proof and its status intent only while the exact
/// previously observed intent still owns the current status Arc.
pub(crate) fn apply_admitted_status_transition_if_revision_after_commit<F>(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    expected_intent_revision: u64,
    next_status: &str,
    commit: F,
) -> Option<(u64, u64)>
where
    F: FnOnce() -> bool,
{
    let mut status = current_status.lock().ok()?;
    if state.status_intent_revision(session_id, current_status) != expected_intent_revision
        || *status != expected_status
        || *status == next_status
        || !commit()
    {
        return None;
    }
    state.reserve_status_intent(session_id, current_status, next_status);
    *status = next_status.to_string();
    let status_revision = state.commit_status_revision(session_id, current_status, next_status);
    let status_sequence = state.next_status_observation_sequence(session_id);
    Some((status_sequence, status_revision))
}

/// Persists and emits an already-current status. Runtime replacement uses this
/// after atomically installing a new status Arc: providers can set the Arc
/// before it enters the agent map, so no ordinary transition may remain to
/// publish once the incarnation becomes current.
pub(crate) fn publish_agent_status(
    app: &AppHandle,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
) {
    publish_agent_status_with_observers(
        app,
        session_id,
        current_status,
        codex_onboarding::defer_status_publication,
        schedule_agent_status_observation,
    );
}

/// Shared publication path for Wry and mock-runtime callers. The adapters
/// isolate only runtime-specific scheduling; admission and revision handling
/// remain identical.
fn publish_agent_status_with_observers<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    defer_publication: impl FnOnce(&AppHandle<R>, &str, &std::sync::Arc<std::sync::Mutex<String>>, u64),
    schedule_observation: impl FnOnce(
        &AppHandle<R>,
        &str,
        &std::sync::Arc<std::sync::Mutex<String>>,
        String,
        u64,
        u64,
    ),
) {
    let Ok(expected_status) = current_status.lock().map(|status| status.clone()) else {
        return;
    };
    let admission =
        codex_onboarding::status_admission(app, session_id, current_status, &expected_status);
    if admission == codex_onboarding::CodexStatusAdmission::Blocked {
        return;
    }
    let state = app.state::<AppState>();
    let Some(status_revision) = commit_agent_status_publication(
        state.inner(),
        session_id,
        current_status,
        &expected_status,
    ) else {
        return;
    };
    match admission {
        codex_onboarding::CodexStatusAdmission::Blocked => return,
        codex_onboarding::CodexStatusAdmission::WaitForRoster => {
            defer_publication(app, session_id, current_status, status_revision);
            return;
        }
        codex_onboarding::CodexStatusAdmission::Allowed => {}
    }
    let status_sequence = {
        let Ok(current) = current_status.lock() else {
            return;
        };
        if *current != expected_status
            || state.status_revision(session_id, current_status) != status_revision
        {
            return;
        }
        state.next_status_observation_sequence(session_id)
    };
    schedule_observation(
        app,
        session_id,
        current_status,
        expected_status,
        status_sequence,
        status_revision,
    );
}

fn schedule_agent_status_observation(
    app: &AppHandle,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    status: String,
    status_sequence: u64,
    status_revision: u64,
) {
    schedule_agent_status_observation_inner(
        app,
        session_id,
        current_status,
        AgentStatusObservationSchedule {
            status,
            status_sequence,
            status_revision,
            input_generation: None,
            queue_dispatch: Some(Box::new(|app, session_id, status| {
                crate::control::spawn_agent_messaging_if_idle(app, session_id, status);
            })),
        },
    );
}

/// Persists and publishes a startup status without consuming the one-shot
/// queue opportunity while the provider startup lease is still held.
pub(crate) fn schedule_startup_readiness_status_observation<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    status: String,
    status_sequence: u64,
    status_revision: u64,
    input_generation: u64,
) {
    schedule_agent_status_observation_inner(
        app,
        session_id,
        current_status,
        AgentStatusObservationSchedule {
            status,
            status_sequence,
            status_revision,
            input_generation: Some(input_generation),
            queue_dispatch: None,
        },
    );
}

type AgentStatusQueueDispatch<R> =
    Option<Box<dyn FnOnce(&AppHandle<R>, &str, &str) + Send + 'static>>;

struct AgentStatusObservationSchedule<R: tauri::Runtime> {
    status: String,
    status_sequence: u64,
    status_revision: u64,
    input_generation: Option<u64>,
    queue_dispatch: AgentStatusQueueDispatch<R>,
}

fn schedule_agent_status_observation_inner<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    schedule: AgentStatusObservationSchedule<R>,
) {
    let AgentStatusObservationSchedule {
        status,
        status_sequence,
        status_revision,
        input_generation,
        queue_dispatch,
    } = schedule;
    let observed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let status_app = app.clone();
    let status_session_id = session_id.to_string();
    let current_status = current_status.clone();
    tauri::async_runtime::spawn(async move {
        let state = status_app.state::<AppState>();
        // Startup also schedules Idle here. Serialize with replacement before
        // looking up the input generation so an old status Arc cannot publish
        // Ready into a replacement between identity validation and the write.
        let _lifecycle = state.lock_agent_lifecycle(&status_session_id).await;
        let Some((status, _status_sequence, status_revision)) = persist_status_observation(
            state.inner(),
            &status_session_id,
            &current_status,
            &status,
            status_sequence,
            status_revision,
            &observed_at,
        )
        .await
        else {
            return;
        };

        // Provider-input readiness and UI events are asynchronous side
        // effects. Revalidate after each await so a late observation cannot
        // publish a status after its runtime was replaced or superseded.
        if !status_observation_belongs_to_current_agent(
            &state,
            &status_session_id,
            &current_status,
            &status,
            status_revision,
        )
        .await
        {
            return;
        }
        record_provider_input_from_status_state_for_generation(
            &state,
            &status_session_id,
            &status,
            status_revision,
            input_generation,
        )
        .await;
        if !status_observation_belongs_to_current_agent(
            &state,
            &status_session_id,
            &current_status,
            &status,
            status_revision,
        )
        .await
        {
            return;
        }

        let normalized_status = wardian_core::identity::normalize_status(&status);
        if matches!(normalized_status.as_str(), "idle" | "action_required") {
            let archive_app = status_app.clone();
            let archive_session_id = status_session_id.clone();
            tauri::async_runtime::spawn(async move {
                let state = archive_app.state::<AppState>();
                if let Err(error) =
                    crate::commands::background_capture::capture_background_for_state(
                        state.inner(),
                        &archive_session_id,
                    )
                    .await
                {
                    log_debug(&format!(
                        "[WARDIAN] conversation archive status sync failed for {archive_session_id}: {error}"
                    ));
                }
            });
        }

        if !status_observation_belongs_to_current_agent(
            &state,
            &status_session_id,
            &current_status,
            &status,
            status_revision,
        )
        .await
        {
            return;
        }
        let _ = status_app.emit(
            "agent-status-updated",
            serde_json::json!({
                "session_id": status_session_id.clone(),
                "current_status": status.clone(),
            }),
        );
        if let Some(queue_dispatch) = queue_dispatch {
            queue_dispatch(&status_app, &status_session_id, &status);
        }
    });
}

/// Persist an observation for the current runtime while its lifecycle lock is held.
/// The caller remains responsible for later readiness and UI side effects.
pub(crate) async fn persist_status_observation(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    requested_status: &str,
    status_sequence: u64,
    status_revision: u64,
    observed_at: &str,
) -> Option<(String, u64, u64)> {
    let (status, status_sequence, status_revision) =
        crate::control::codex_menu_status::constrain_publication(
            state,
            session_id,
            current_status,
            requested_status,
            status_sequence,
            status_revision,
        )
        .await?;
    // Keep the map lock through the synchronous durable write so replacement
    // cannot publish a new runtime before this observation is resolved.
    let agents = state.agents.lock().await;
    let Some(agent) = agents.get(session_id) else {
        log_debug(&format!(
            "[Wardian] Ignoring stale status '{}' for replaced session {}",
            status, session_id
        ));
        return None;
    };
    if !std::sync::Arc::ptr_eq(&agent.current_status, current_status) {
        log_debug(&format!(
            "[Wardian] Ignoring stale status '{}' for replaced session {}",
            status, session_id
        ));
        return None;
    }
    {
        // Hold the value lock through the write and watch update so a newer
        // transition cannot change this Arc between validation and persistence.
        let Ok(current_status_value) = agent.current_status.lock() else {
            return None;
        };
        if *current_status_value != status
            || state.status_revision(session_id, current_status) != status_revision
        {
            log_debug(&format!(
                "[Wardian] Ignoring superseded status '{}' for session {}",
                status, session_id
            ));
            return None;
        }
        state.set_remote_agent_status(session_id, &status, status_sequence);
        let _ = wardian_core::db::update_agent_status(session_id, &status, None);
        if let Ok(mut last_status_at) = agent.last_status_at.lock() {
            *last_status_at = Some(observed_at.to_string());
        }
        if let Ok(mut watch_state) = agent.watch_state.lock() {
            watch_state.push_event(
                "status",
                serde_json::json!({
                    "status": wardian_core::identity::normalize_status(&status),
                    "observed_at": observed_at,
                }),
            );
        }
    }
    Some((status, status_sequence, status_revision))
}

pub(crate) struct TelemetryStatusPublication {
    pub(crate) readiness: Option<ProviderInputReadiness>,
    pub(crate) current_status: Option<String>,
    pub(crate) status_revision: Option<u64>,
}

/// Publishes one staged observation, waiting as long as it takes for the
/// agent's lifecycle gate.
pub(crate) async fn publish_telemetry_status_observation(
    state: &AppState,
    observation: &telemetry::TelemetryProviderStatus,
) -> TelemetryStatusPublication {
    let lifecycle = state.lock_agent_lifecycle(&observation.session_id).await;
    publish_telemetry_status_observation_locked(state, observation, lifecycle).await
}

/// Publishes under a lifecycle gate the caller already holds, so a caller that
/// cannot wait indefinitely can bound its own acquisition.
pub(crate) async fn publish_telemetry_status_observation_locked(
    state: &AppState,
    observation: &telemetry::TelemetryProviderStatus,
    _lifecycle: tokio::sync::OwnedMutexGuard<()>,
) -> TelemetryStatusPublication {
    let active_runtime = {
        let agents = state.agents.lock().await;
        agents.get(&observation.session_id).map(|agent| {
            (
                std::sync::Arc::ptr_eq(&agent.current_status, &observation.current_status),
                agent.current_status.clone(),
                agent.last_status_at.clone(),
                agent.watch_state.clone(),
                agent.config.clone(),
            )
        })
    };
    let Some((owns_runtime, current_status, last_status_at, watch_state, config)) = active_runtime
    else {
        return TelemetryStatusPublication {
            readiness: None,
            current_status: None,
            status_revision: None,
        };
    };

    let active_status = current_status.lock().ok().map(|status| status.clone());
    if !owns_runtime {
        return TelemetryStatusPublication {
            readiness: None,
            current_status: active_status,
            status_revision: None,
        };
    }

    // Read item state only after releasing the roster lock. The lifecycle guard
    // keeps this runtime installed while its staged status is validated/applied.
    let attachment_ready = match config.lock() {
        Ok(config) if config.provider != "codex" => true,
        Ok(_) => watch_state
            .lock()
            .is_ok_and(|watch_state| watch_state.codex_attachment_ready()),
        Err(_) => false,
    };
    let Some(current_status_value) = telemetry::commit_telemetry_status_observation(
        state,
        observation,
        &current_status,
        &last_status_at,
        &watch_state,
        attachment_ready,
    ) else {
        return TelemetryStatusPublication {
            readiness: None,
            current_status: current_status.lock().ok().map(|status| status.clone()),
            status_revision: None,
        };
    };
    let (current_status_value, status_sequence, status_revision) = current_status_value;
    state.set_remote_agent_status(
        &observation.session_id,
        &current_status_value,
        status_sequence,
    );

    let normalized_status = wardian_core::identity::normalize_status(&current_status_value);
    let readiness =
        if !attachment_ready && matches!(normalized_status.as_str(), "idle" | "processing") {
            ProviderInputReadiness::Unknown
        } else {
            match normalized_status.as_str() {
                "idle" => ProviderInputReadiness::Ready,
                "processing" => ProviderInputReadiness::Busy,
                "action_required" => ProviderInputReadiness::ActionRequired,
                "off" | "error" => ProviderInputReadiness::Unavailable,
                _ => ProviderInputReadiness::Unknown,
            }
        };
    TelemetryStatusPublication {
        readiness: Some(readiness),
        current_status: Some(current_status_value),
        status_revision: Some(status_revision),
    }
}

async fn status_observation_belongs_to_current_agent(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    expected_status: &str,
    expected_revision: u64,
) -> bool {
    let agents = state.agents.lock().await;
    agents.get(session_id).is_some_and(|agent| {
        std::sync::Arc::ptr_eq(&agent.current_status, current_status)
            && agent.current_status.lock().is_ok_and(|status| {
                *status == expected_status
                    && state.status_revision(session_id, current_status) == expected_revision
                    && state
                        .status_intent_status(session_id, current_status)
                        .is_none_or(|intent_status| intent_status == expected_status)
            })
    })
}

pub(crate) async fn record_provider_input_from_status_state(
    state: &AppState,
    session_id: &str,
    next_status: &str,
    status_revision: u64,
) {
    record_provider_input_from_status_state_for_generation(
        state,
        session_id,
        next_status,
        status_revision,
        None,
    )
    .await;
}

async fn record_provider_input_from_status_state_for_generation(
    state: &AppState,
    session_id: &str,
    next_status: &str,
    status_revision: u64,
    expected_input_generation: Option<u64>,
) {
    let readiness = match wardian_core::identity::normalize_status(next_status).as_str() {
        "idle" => ProviderInputReadiness::Ready,
        "processing" => ProviderInputReadiness::Busy,
        "action_required" => ProviderInputReadiness::ActionRequired,
        "off" | "error" => ProviderInputReadiness::Unavailable,
        _ => ProviderInputReadiness::Unknown,
    };
    let evidence = (readiness == ProviderInputReadiness::Ready)
        .then_some(ProviderReadyEvidence::ProviderEvent);
    let generation = match expected_input_generation {
        Some(generation) => generation,
        None => state
            .interactions
            .current_provider_input_generation(session_id)
            .await
            .unwrap_or(0),
    };
    state
        .interactions
        .record_provider_input_status_observation(
            session_id,
            status_revision,
            generation,
            readiness,
            evidence,
        )
        .await;
}

/// Reports a provider turn boundary. `reporting_status` is the status cell of
/// the runtime incarnation that observed it; work derived from the boundary
/// is discarded once that incarnation is replaced.
pub(crate) fn emit_agent_turn_completed(
    app: &AppHandle,
    session_id: &str,
    reporting_status: &std::sync::Arc<std::sync::Mutex<String>>,
) {
    emit_agent_turn_completed_boundary(app, session_id, reporting_status);

    // Change snapshots run off the turn boundary; this keeps the provider's
    // completion path short and lets the snapshot coalesce per workspace.
    let snapshot_app = app.clone();
    let snapshot_session_id = session_id.to_string();
    tauri::async_runtime::spawn(async move {
        let state = snapshot_app.state::<AppState>();
        crate::commands::change_snapshot::snapshot_completed_turn(
            state.inner(),
            &snapshot_session_id,
        )
        .await;
    });
}

fn emit_agent_turn_completed_boundary<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    reporting_status: &std::sync::Arc<std::sync::Mutex<String>>,
) {
    let watch_app = app.clone();
    let watch_session_id = session_id.to_string();
    let watch_status = reporting_status.clone();
    tauri::async_runtime::spawn(async move {
        let state = watch_app.state::<AppState>();
        record_agent_turn_completed_for_watch(&state, &watch_session_id, Some(&watch_status)).await;
    });
    let _ = app.emit(
        "agent-turn-completed",
        serde_json::json!({
            "session_id": session_id,
        }),
    );
    if let Some(claim) = app
        .state::<AppState>()
        .transcript_completion
        .notify(session_id, reporting_status)
    {
        tauri::async_runtime::spawn(turn_completion::publish_transcript_turn_completion(
            app.clone(),
            session_id.to_string(),
            reporting_status.clone(),
            claim,
        ));
    }
}

/// Persists a settled Claude final answer before projecting it to the UI,
/// then records the commit in the launch directory so startup replay does not
/// recreate the card. Persistence retries while the runtime stays current.
pub(crate) fn emit_settled_claude_completion(
    app: &AppHandle,
    session_id: &str,
    runtime_generation: u64,
    settled: &claude_verdict::SettledCompletion,
    launch_dir: std::path::PathBuf,
) {
    let Some(completion) = claude_verdict::launch::inbox_completion(settled) else {
        return;
    };
    let completion_app = app.clone();
    let completion_session_id = session_id.to_string();
    tauri::async_runtime::spawn(async move {
        let state = completion_app.state::<AppState>();
        let turn_completion::PersistedCompletion::Committed {
            agent_name,
            item_id,
            ..
        } = turn_completion::persist_turn_completion(
            &state,
            &completion_session_id,
            "claude",
            Some(runtime_generation),
            &completion,
        )
        .await
        else {
            return;
        };
        record_claude_completion_commit(&launch_dir, &completion.evidence_id);
        record_agent_turn_completed_for_watch(&state, &completion_session_id, None).await;
        let _ = completion_app.emit(
            "agent-turn-completed",
            serde_json::json!({ "session_id": completion_session_id }),
        );
        // A remote dismissal may happen while the watch receipt is being
        // published; the projection re-reads the card under the queue lock.
        turn_completion::emit_active_completion(
            &completion_app,
            &state,
            &completion_session_id,
            &agent_name,
            &item_id,
        )
        .await;

        crate::commands::change_snapshot::snapshot_completed_turn(
            state.inner(),
            &completion_session_id,
        )
        .await;
    });
}

fn record_claude_completion_commit(launch_dir: &std::path::Path, prompt_id: &str) {
    if let Err(error) = claude_verdict::launch::record_committed(launch_dir, prompt_id) {
        // The card is already durable; replay re-upserts the same card ID.
        log_debug(&format!(
            "[Wardian] Could not record committed Claude completion {prompt_id}: {error}"
        ));
    }
}

/// Replays settled Claude completions that were not yet committed when the
/// app stopped, before saved providers are launched. This covers
/// intentionally Off agents, which have no watcher to finish the work.
/// Startup already holds each publication's lifecycle claim; replay borrows
/// those claims and never tries to acquire the same non-reentrant gate again.
pub(crate) async fn replay_settled_claude_completions<R: tauri::Runtime>(
    app: &AppHandle<R>,
    publications: &[&crate::startup_restore::RestorePublication],
) {
    let state = app.state::<AppState>();
    for publication in publications {
        let Some(config) = publication.current_config(&state).await else {
            continue;
        };
        if config.provider != "claude" {
            continue;
        }
        claude_turn_ended::replay(app, &config);
        let accepted_sessions = claude::claude_accepted_sessions(&config);
        for launch_dir in claude_verdict::launch::launch_dirs(&config.session_id) {
            let mut tracker = claude_verdict::launch::VerdictTracker::open(
                launch_dir.clone(),
                accepted_sessions.clone(),
                None,
            );
            for settled in tracker.poll() {
                let Some(completion) = claude_verdict::launch::inbox_completion(&settled) else {
                    continue;
                };
                let item_id = turn_completion::completion_item_id(
                    &config.session_id,
                    &completion.evidence_id,
                );
                let queue_guard = state.queue_io_lock.lock().await;
                let mut items = crate::utils::queue::load_items();
                let already_committed = items.iter().any(|item| {
                    item.get("id").and_then(serde_json::Value::as_str) == Some(&item_id)
                });
                if !already_committed {
                    let item = turn_completion::completion_inbox_item(
                        &config.session_id,
                        &config.session_name,
                        &completion,
                    );
                    items.insert(0, item);
                    if let Err(error) = crate::utils::queue::save_items(&items) {
                        log_debug(&format!(
                            "[Wardian] Startup replay could not persist Claude completion for {}: {error}; it stays pending for the next startup",
                            config.session_id
                        ));
                        drop(queue_guard);
                        continue;
                    }
                }
                let active_item = turn_completion::active_completion(&items, &item_id);
                record_claude_completion_commit(&launch_dir, &completion.evidence_id);
                drop(queue_guard);
                if active_item.is_some() {
                    let _ = app.emit("inbox-updated", ());
                }
            }
        }
    }
}

pub(crate) fn emit_agent_turn_started(app: &AppHandle, session_id: &str) {
    let watch_app = app.clone();
    let watch_session_id = session_id.to_string();
    tauri::async_runtime::spawn(async move {
        let state = watch_app.state::<AppState>();
        record_agent_turn_started_for_watch(&state, &watch_session_id).await;
    });
    let _ = app.emit(
        "agent-turn-started",
        serde_json::json!({
            "session_id": session_id,
        }),
    );
}

/// Adds the provider-confirmed start of a turn to the control-plane watch
/// stream. This is distinct from a locally written submit key: providers emit
/// it only after they have accepted input and started the turn.
pub(crate) async fn record_agent_turn_started_for_watch(state: &AppState, session_id: &str) {
    let watch_state = {
        let agents = state.agents.lock().await;
        let Some(agent) = agents.get(session_id) else {
            return;
        };
        agent.watch_state.clone()
    };
    if let Ok(mut watch_state) = watch_state.lock() {
        watch_state.push_event(
            "turn_started",
            serde_json::json!({
                "session_id": session_id,
            }),
        );
    };
}

/// Publishes a provider-confirmed turn start while holding the terminal
/// broker's lifecycle read lock across generation validation and watch
/// publication. This prevents a receipt from an old runtime entering the
/// replacement runtime's watch stream.
pub(crate) async fn record_agent_turn_started_for_watch_at_generation(
    state: &AppState,
    session_id: &str,
    runtime_generation: u64,
) -> Result<(), String> {
    let watch_state = {
        let agents = state.agents.lock().await;
        agents
            .get(session_id)
            .map(|agent| agent.watch_state.clone())
            .ok_or_else(|| format!("agent {session_id} disappeared before turn receipt"))?
    };
    state
        .terminal_sessions
        .record_turn_started_for_generation(session_id, runtime_generation, watch_state)
        .await
        .map_err(|error| error.to_string())
}

/// Adds the provider-confirmed end of a turn to the control-plane watch
/// stream. Unlike an `idle` status observation, this is only produced from a
/// provider completion event while the agent was actively processing work.
pub(crate) async fn record_agent_turn_completed_for_watch(
    state: &AppState,
    session_id: &str,
    reporting_status: Option<&std::sync::Arc<std::sync::Mutex<String>>>,
) {
    let watch_state = {
        let agents = state.agents.lock().await;
        let Some(agent) = agents.get(session_id) else {
            return;
        };
        if reporting_status
            .is_some_and(|status| !std::sync::Arc::ptr_eq(status, &agent.current_status))
        {
            return;
        }
        agent.watch_state.clone()
    };
    if let Ok(mut watch_state) = watch_state.lock() {
        watch_state.push_event(
            "turn_completed",
            serde_json::json!({
                "session_id": session_id,
            }),
        );
    };
}

pub(crate) fn mark_agent_prompt_started(agent: &crate::state::ActiveAgent) -> bool {
    let current_status = agent
        .current_status
        .lock()
        .map(|status| status.clone())
        .unwrap_or_default();
    if current_status == "Action Needed" || current_status == "Off" {
        return false;
    }

    if let Ok(mut count) = agent.query_count.lock() {
        *count += 1;
    }

    current_status != "Processing..."
}

pub(crate) fn debug_preview_bytes(bytes: &[u8], limit: usize) -> String {
    let mut out = String::new();
    for &byte in bytes.iter().take(limit) {
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x1b => out.push_str("\\x1b"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\x{:02x}", byte)),
        }
    }
    if bytes.len() > limit {
        out.push_str("...");
    }
    out
}

pub(crate) fn extract_terminal_titles(chunk: &str) -> Vec<String> {
    let bytes = chunk.as_bytes();
    let mut titles = Vec::new();
    let mut index = 0usize;

    while index + 2 < bytes.len() {
        if bytes[index] == 0x1b && bytes[index + 1] == b']' {
            let mut cursor = index + 2;
            while cursor < bytes.len() && bytes[cursor] != b';' {
                cursor += 1;
            }
            if cursor >= bytes.len() {
                break;
            }

            let code = String::from_utf8_lossy(&bytes[index + 2..cursor]);
            if code != "0" && code != "2" {
                index = cursor.saturating_add(1);
                continue;
            }

            let value_start = cursor + 1;
            let mut end = value_start;
            while end < bytes.len() {
                if bytes[end] == 0x07 {
                    break;
                }
                if bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\' {
                    break;
                }
                end += 1;
            }

            let title = String::from_utf8_lossy(&bytes[value_start..end])
                .trim()
                .to_string();
            if !title.is_empty() {
                titles.push(title);
            }

            index = end.saturating_add(1);
            continue;
        }

        index += 1;
    }

    titles
}

pub(crate) fn apply_agent_event(
    app: &AppHandle,
    session_id: &str,
    event: AgentEvent,
    query_count: &std::sync::Arc<std::sync::Mutex<usize>>,
    init_timestamp: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
) {
    apply_agent_event_with_policy(
        app,
        session_id,
        event,
        query_count,
        init_timestamp,
        current_status,
        ProviderStatusEventPolicy::Normal,
    );
}

pub(crate) fn apply_agent_event_with_policy(
    app: &AppHandle,
    session_id: &str,
    event: AgentEvent,
    query_count: &std::sync::Arc<std::sync::Mutex<usize>>,
    init_timestamp: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    policy: ProviderStatusEventPolicy,
) {
    let provider_turn_started = policy.confirms_turn_started(&event);
    if provider_status_from_event(
        &current_status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default(),
        &event,
        policy,
    )
    .is_some_and(|next_status| should_suppress_interrupted_status(current_status, next_status))
    {
        return;
    }
    match &event {
        AgentEvent::UserQuery => {
            if let Ok(mut count) = query_count.lock() {
                *count += 1;
            }
        }
        AgentEvent::Init { timestamp, .. } => {
            if let Ok(mut ts) = init_timestamp.lock() {
                *ts = timestamp.clone();
            }
        }
        _ => {}
    }
    if provider_turn_started {
        emit_agent_turn_started(app, session_id);
    }
    apply_agent_status_event_with_policy(app, session_id, event, current_status, policy);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderStatusEventPolicy {
    Normal,
    PreserveActionRequired,
    /// The provider emits a `TurnCompleted` event after its final model
    /// response. Keep the agent processing until that definitive event.
    RequireTurnCompleted,
    /// Combines the Claude action-needed guard with an explicit end-of-turn
    /// requirement.
    PreserveActionRequiredUntilTurnCompleted,
}

impl ProviderStatusEventPolicy {
    /// Provider-owned lifecycle events confirm that a submitted turn has
    /// begun. Claude's interactive stream also uses its first assistant
    /// stream event because it does not echo the typed user message.
    pub(crate) fn confirms_turn_started(self, event: &AgentEvent) -> bool {
        matches!(
            event,
            AgentEvent::UserQuery | AgentEvent::TurnStarted { .. }
        ) || (matches!(event, AgentEvent::Generating)
            && matches!(self, Self::PreserveActionRequiredUntilTurnCompleted))
    }

    fn preserves_action_required(self) -> bool {
        matches!(
            self,
            Self::PreserveActionRequired | Self::PreserveActionRequiredUntilTurnCompleted
        )
    }

    fn requires_turn_completed(self) -> bool {
        matches!(
            self,
            Self::RequireTurnCompleted | Self::PreserveActionRequiredUntilTurnCompleted
        )
    }
}

pub(crate) fn provider_status_from_event(
    current_status: &str,
    event: &AgentEvent,
    policy: ProviderStatusEventPolicy,
) -> Option<&'static str> {
    match event {
        AgentEvent::UserQuery | AgentEvent::TurnStarted { .. } | AgentEvent::Generating => {
            if policy.preserves_action_required()
                && wardian_core::identity::normalize_status(current_status) == "action_required"
            {
                None
            } else {
                Some("Processing...")
            }
        }
        AgentEvent::ModelResponse if policy.requires_turn_completed() => None,
        AgentEvent::ModelResponse | AgentEvent::TurnCompleted | AgentEvent::TurnInterrupted => {
            Some("Idle")
        }
        AgentEvent::ActionRequired { .. } => Some("Action Needed"),
        AgentEvent::Init { .. } | AgentEvent::Unknown => None,
    }
}

pub(crate) fn apply_agent_status_event_with_policy(
    app: &AppHandle,
    session_id: &str,
    event: AgentEvent,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    policy: ProviderStatusEventPolicy,
) {
    let current = current_status
        .lock()
        .map(|status| status.clone())
        .unwrap_or_default();
    if let Some(next_status) = provider_status_from_event(&current, &event, policy) {
        if should_suppress_interrupted_status(current_status, next_status) {
            return;
        }
        set_agent_status(app, session_id, current_status, next_status);
        if should_emit_agent_turn_completed(&current, &event)
            // Claude publishes from the provider's terminal result after its
            // live watcher captured the final assistant message.
            && policy != ProviderStatusEventPolicy::PreserveActionRequiredUntilTurnCompleted
        {
            emit_agent_turn_completed(app, session_id, current_status);
        }
    }
}

fn should_emit_agent_turn_completed(current_status: &str, event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::TurnCompleted)
        && wardian_core::identity::normalize_status(current_status) != "idle"
}

pub(crate) fn apply_agent_status_event(
    app: &AppHandle,
    session_id: &str,
    event: AgentEvent,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
) {
    apply_agent_status_event_with_policy(
        app,
        session_id,
        event,
        current_status,
        ProviderStatusEventPolicy::Normal,
    );
}

/// On macOS, GUI apps inherit a minimal PATH that excludes Homebrew, npm globals,
/// Volta, and other user-level tool installs. Prepend the common locations so that
/// `claude`, `gemini`, and similar CLIs can be found when spawning child processes.
#[cfg(target_os = "macos")]
pub(crate) fn macos_extended_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let existing = std::env::var("PATH").unwrap_or_default();
    let extra = format!(
        "{home}/.local/bin:/usr/local/bin:/opt/homebrew/bin:/opt/homebrew/sbin:{home}/.npm-global/bin:{home}/.volta/bin",
        home = home
    );
    let extended = if existing.is_empty() {
        format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", extra)
    } else {
        format!("{}:{}", extra, existing)
    };
    crate::utils::cli_install::child_path_with_cli_bin(Some(&extended)).unwrap_or(extended)
}

pub(crate) fn state_configs_snapshot(
    agents: &HashMap<String, ActiveAgent>,
    order: &[String],
) -> Vec<AgentConfig> {
    let mut ordered_ids = Vec::with_capacity(agents.len());
    let mut seen = BTreeSet::new();
    for id in order {
        if agents.contains_key(id) && seen.insert(id.clone()) {
            ordered_ids.push(id.clone());
        }
    }

    let mut missing_ids = agents
        .keys()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect::<Vec<_>>();
    missing_ids.sort();

    if ordered_ids.len() != order.len() || !missing_ids.is_empty() {
        log_debug(&format!(
            "[WARDIAN] Repaired incomplete agent order while snapshotting: requested={}, live={}, missing={}",
            order.len(),
            agents.len(),
            missing_ids.len(),
        ));
    }

    ordered_ids.extend(missing_ids);
    ordered_ids
        .into_iter()
        .filter_map(|id| agents.get(&id))
        .map(|agent| agent.config.lock().unwrap().clone())
        .collect()
}

pub(crate) fn validate_agent_order(
    agents: &HashMap<String, ActiveAgent>,
    order: &[String],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut duplicate_ids = BTreeSet::new();
    let mut unknown_ids = BTreeSet::new();
    for id in order {
        if !agents.contains_key(id) {
            unknown_ids.insert(id.clone());
        }
        if !seen.insert(id.clone()) {
            duplicate_ids.insert(id.clone());
        }
    }

    let missing_ids = agents
        .keys()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect::<BTreeSet<_>>();

    if duplicate_ids.is_empty() && unknown_ids.is_empty() && missing_ids.is_empty() {
        return Ok(());
    }

    let format_ids = |ids: &BTreeSet<String>| {
        if ids.is_empty() {
            "none".to_string()
        } else {
            ids.iter().cloned().collect::<Vec<_>>().join(", ")
        }
    };
    Err(format!(
        "Agent order must contain each live agent exactly once (missing: {}; unknown: {}; duplicates: {})",
        format_ids(&missing_ids),
        format_ids(&unknown_ids),
        format_ids(&duplicate_ids),
    ))
}

#[cfg(test)]
pub(crate) use tests::try_save_state_snapshot;

pub(crate) fn try_save_state_snapshot_unlocked(configs: &[AgentConfig]) -> Result<(), String> {
    let app_dir = get_wardian_home().ok_or_else(|| "Could not locate Wardian home".to_string())?;
    try_save_state_snapshot_for_home(&app_dir, configs)
}

/// Persist to the command's captured root; a cancelled caller must not let a
/// later environment change redirect its still-running worker.
pub(crate) fn try_save_state_snapshot_for_home(
    app_dir: &std::path::Path,
    configs: &[AgentConfig],
) -> Result<(), String> {
    try_save_state_snapshot_for_home_with_removal(app_dir, configs, None)
}

pub(crate) fn try_save_state_snapshot_for_home_with_removal(
    app_dir: &std::path::Path,
    configs: &[AgentConfig],
    removed_id: Option<&str>,
) -> Result<(), String> {
    try_save_state_snapshot_captured_for_home(
        app_dir,
        removed_id,
        || Ok(configs.to_vec()),
        || Ok(()),
    )
}

/// Physical-write admission happens after the I/O wait. Removal can recapture
/// current live data and reject a lost owner before compensation reaches disk.
pub(crate) fn try_save_state_snapshot_captured_for_home(
    app_dir: &std::path::Path,
    removed_id: Option<&str>,
    capture: impl FnOnce() -> Result<Vec<AgentConfig>, String>,
    fence: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    std::fs::create_dir_all(app_dir).map_err(|error| error.to_string())?;
    let settings_dir = app_dir.join("settings");
    std::fs::create_dir_all(&settings_dir).map_err(|error| error.to_string())?;
    #[cfg(test)]
    if let Some(probe) = ROSTER_IO_PROBE
        .try_with(|probe| probe.borrow_mut().take())
        .ok()
        .flatten()
    {
        let _ = probe.started.send(());
        let _ = probe.entered.send(());
        probe.release.recv().map_err(|error| error.to_string())?;
    }
    let configs = capture()?;
    let configs = roster_io::preserve_excluded_configs(app_dir, &configs, removed_id)?;
    fence()?;
    write_json_atomic(&settings_dir.join("state.json"), &configs).map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) struct RosterIoProbe {
    pub(crate) entered: tokio::sync::oneshot::Sender<()>,
    pub(crate) started: std::sync::mpsc::Sender<()>,
    pub(crate) release: std::sync::mpsc::Receiver<()>,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static ROSTER_IO_PROBE: std::cell::RefCell<Option<RosterIoProbe>>;
    pub(crate) static ROSTER_SNAPSHOT_CAPTURE: std::cell::RefCell<Option<tokio::sync::oneshot::Sender<Vec<AgentConfig>>>>;
}

pub(crate) fn strip_flag_value_pairs(args: Vec<String>, flag: &str) -> Vec<String> {
    let mut stripped = Vec::with_capacity(args.len());
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            let _ = iter.next();
            continue;
        }
        stripped.push(arg);
    }
    stripped
}

pub(crate) fn strip_flag_value_pairs_and_equals(args: Vec<String>, flag: &str) -> Vec<String> {
    let equals_prefix = format!("{flag}=");
    let mut stripped = Vec::with_capacity(args.len());
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            let _ = iter.next();
            continue;
        }
        if arg.starts_with(&equals_prefix) {
            continue;
        }
        stripped.push(arg);
    }
    stripped
}

pub(crate) fn strip_standalone_flag(args: Vec<String>, flag: &str) -> Vec<String> {
    args.into_iter().filter(|arg| arg != flag).collect()
}

pub(crate) fn persisted_agent_config(session_id: &str) -> Option<AgentConfig> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return None;
    }

    let wardian_home = get_wardian_home()?;
    let state_path = wardian_home.join("settings/state.json");
    let contents = std::fs::read_to_string(state_path).ok()?;
    let configs = serde_json::from_str::<Vec<AgentConfig>>(&contents).ok()?;
    configs
        .into_iter()
        .find(|config| config.session_id == session_id)
}

pub(crate) fn interactive_provider_cwd(
    provider_name: &str,
    workspace_cwd: &std::path::Path,
    habitat_root: Option<&std::path::Path>,
    codex_bootstrap: Option<&(std::path::PathBuf, std::path::PathBuf)>,
) -> std::path::PathBuf {
    if let Some((provider_cwd, _)) = codex_bootstrap {
        return provider_cwd.clone();
    }

    if matches!(provider_name, "codex" | "pi") {
        // Pi binds a saved session to its launch directory. A habitat
        // workspace projection can point at the same files while still
        // prompting Pi to fork the session into a different project.
        workspace_cwd.to_path_buf()
    } else if provider_name == "opencode" {
        habitat_root
            .map(|root| root.to_path_buf())
            .unwrap_or_else(|| workspace_cwd.to_path_buf())
    } else {
        habitat_root
            .map(habitat_workspace_cwd)
            .unwrap_or_else(|| workspace_cwd.to_path_buf())
    }
}

/// Route managed defaults to a non-prunable lane separate from launcher outputs.
/// Explicit output environments, custom configs and wrappers remain under user control.
pub(crate) fn worktree_build_env(config: &AgentConfig) -> Result<Vec<(String, String)>, String> {
    let explicit_outputs = [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
    ]
    .iter()
    .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()));
    worktree_build_env_with_policy(config, explicit_outputs)
}

fn worktree_build_env_with_policy(
    config: &AgentConfig,
    explicit_outputs: bool,
) -> Result<Vec<(String, String)>, String> {
    // Runtime command builders already inherit these values. Preserve them without
    // inventing provenance or resolving a source the caller is not asking us to use.
    if explicit_outputs {
        return Ok(Vec::new());
    }
    if config.git_worktree != Some(true) {
        return Ok(Vec::new());
    }

    let Some(source_folder) = config
        .git_worktree_source
        .as_deref()
        .map(str::trim)
        .filter(|source| !source.is_empty())
    else {
        return Ok(Vec::new());
    };

    let source_path = std::path::Path::new(source_folder);
    if !source_path.join("Cargo.toml").is_file() {
        return Ok(Vec::new());
    }

    let Some(worktree_folder) = config
        .git_worktree_folder
        .as_deref()
        .map(str::trim)
        .filter(|folder| !folder.is_empty())
    else {
        return Ok(Vec::new());
    };

    let Some(target) = crate::commands::git::managed_worktree_cargo_target(
        source_path,
        std::path::Path::new(worktree_folder),
    )?
    else {
        return Ok(Vec::new());
    };
    let target = target.to_string_lossy().to_string();
    Ok(vec![
        ("CARGO_TARGET_DIR".to_string(), target.clone()),
        ("CARGO_BUILD_BUILD_DIR".to_string(), target),
    ])
}

pub(crate) fn interactive_provider_args(
    provider_name: &str,
    provider_cwd: &std::path::Path,
    workspace_cwd: &std::path::Path,
    mut provider_args: Vec<String>,
) -> Vec<String> {
    match provider_name {
        "codex" => {
            provider_args.push("--cd".to_string());
            provider_args.push(provider_cwd.to_string_lossy().to_string());
        }
        "opencode" => {
            let target_dir = if provider_cwd
                .file_name()
                .is_some_and(|name| name == "habitat")
            {
                habitat_workspace_cwd(provider_cwd)
            } else {
                workspace_cwd.to_path_buf()
            };
            provider_args.push(target_dir.to_string_lossy().replace('\\', "/"));
        }
        "antigravity" => {
            provider_args.push("--prompt-interactive".to_string());
            provider_args.push(String::new());
        }
        _ => {}
    }

    provider_args
}

pub(crate) fn finalize_interactive_spawn_args(
    provider_name: &str,
    _is_restored: bool,
    _resume_session: &Option<String>,
    provider_args: Vec<String>,
) -> Vec<String> {
    if provider_name == "claude" {
        let provider_args = strip_standalone_flag(provider_args, "--verbose");
        let provider_args = strip_flag_value_pairs_and_equals(provider_args, "--input-format");
        return strip_flag_value_pairs_and_equals(provider_args, "--output-format");
    }

    provider_args
}

pub(crate) fn interactive_provider_launch(
    provider_name: &str,
    bin: &str,
    provider_args: &[String],
) -> Result<crate::utils::shell::ShellLaunchSpec, String> {
    #[cfg(windows)]
    if matches!(provider_name, "opencode" | "antigravity") {
        let bin_path = std::path::Path::new(bin);
        let is_native_exe = bin_path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("exe"));
        if !is_native_exe {
            return build_program_launch(bin, provider_args);
        }
    }

    let _ = provider_name;
    Ok(crate::utils::shell::ShellLaunchSpec {
        executable: bin.to_string(),
        args: provider_args.to_vec(),
    })
}

pub(crate) fn apply_terminal_identity_env(cmd: &mut CommandBuilder) {
    // A real interactive PTY owns its color capabilities. Automation hosts'
    // log-output preferences must not alter restored provider presentation.
    for key in ["NO_COLOR", "NODE_DISABLE_COLORS", "FORCE_COLOR"] {
        cmd.env_remove(key);
    }
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM", "xterm-256color");
    if let Some(home) = crate::utils::fs::get_wardian_home() {
        cmd.env("WARDIAN_HOME", home);
    }
    apply_managed_cli_path_to_pty(cmd);
}

pub(crate) fn issue_memory_capability(
    agent_id: &str,
) -> Option<wardian_core::memory::MemoryCapabilityLease> {
    match wardian_core::memory::MemoryStore::from_default_home()
        .and_then(|store| store.issue_process_capability(agent_id))
    {
        Ok(token) => Some(token),
        Err(error) => {
            log_debug(&format!(
                "[Wardian] memory capability unavailable for {agent_id}: {error}"
            ));
            None
        }
    }
}

pub(crate) fn apply_managed_cli_path_to_pty(cmd: &mut CommandBuilder) {
    if let Some(path) =
        crate::utils::cli_install::child_path_with_cli_bin(std::env::var("PATH").ok().as_deref())
    {
        cmd.env(managed_cli_path_env_key(), path);
    }
}

pub(crate) fn apply_managed_cli_path_to_process(cmd: &mut tokio::process::Command) {
    if let Some(path) =
        crate::utils::cli_install::child_path_with_cli_bin(std::env::var("PATH").ok().as_deref())
    {
        cmd.env(managed_cli_path_env_key(), path);
    }
}

#[cfg(target_os = "windows")]
fn managed_cli_path_env_key() -> &'static str {
    "Path"
}

#[cfg(not(target_os = "windows"))]
fn managed_cli_path_env_key() -> &'static str {
    "PATH"
}

pub(crate) fn apply_interactive_provider_runtime_env(
    provider_name: &str,
    cmd: &mut CommandBuilder,
) -> Result<(), String> {
    if provider_name == "claude" {
        for (key, value) in claude_terminal_runtime_env() {
            cmd.env(key, value);
        }
    }

    #[cfg(windows)]
    if matches!(provider_name, "claude" | "pi") {
        if let Some(script) = ensure_managed_cli_bash_env_script()? {
            cmd.env("BASH_ENV", script);
        }
    }

    let _ = (provider_name, cmd);

    Ok(())
}

pub(crate) fn apply_process_provider_runtime_env(
    provider_name: &str,
    cmd: &mut tokio::process::Command,
) -> Result<(), String> {
    if provider_name == "claude" {
        for (key, value) in claude_terminal_runtime_env() {
            cmd.env(key, value);
        }
    }

    #[cfg(windows)]
    if matches!(provider_name, "claude" | "pi") {
        if let Some(script) = ensure_managed_cli_bash_env_script()? {
            cmd.env("BASH_ENV", script);
        }
    }

    let _ = (provider_name, cmd);

    Ok(())
}

/// Append the generation's mod without losing existing platform-native plugin paths.
pub(crate) fn append_claude_plugin_dirs(
    existing: Option<&std::ffi::OsStr>,
    mod_path: &std::path::Path,
) -> Result<std::ffi::OsString, String> {
    let mut paths = existing
        .map(|value| std::env::split_paths(value).collect::<Vec<_>>())
        .unwrap_or_default();
    paths.push(mod_path.to_path_buf());
    std::env::join_paths(paths)
        .map_err(|error| format!("Failed to append Claude delivery mod plugin directory: {error}"))
}

pub(crate) fn claude_terminal_runtime_env() -> [(&'static str, &'static str); 2] {
    [
        ("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1"),
        ("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", "1"),
    ]
}

#[cfg(windows)]
fn ensure_managed_cli_bash_env_script() -> Result<Option<String>, String> {
    let Some(home) = crate::utils::fs::get_wardian_home() else {
        return Ok(None);
    };
    let script_path = home
        .join("runtime")
        .join("windows")
        .join("managed-cli-bash-env.sh");
    if let Some(parent) = script_path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            format!(
                "Failed to create managed CLI bash environment directory {}: {err}",
                parent.display()
            )
        })?;
    }
    let bin_path = windows_path_to_msys_shell_path(&home.join("bin"));
    let contents = format!(
        "# wardian managed CLI tool shell PATH\nwardian_bin={}\ncase \":$PATH:\" in\n  \":$wardian_bin:\"*) ;;\n  *) export PATH=\"$wardian_bin:$PATH\" ;;\nesac\n",
        shell_single_quote(&bin_path)
    );
    std::fs::write(&script_path, contents).map_err(|err| {
        format!(
            "Failed to write managed CLI bash environment script {}: {err}",
            script_path.display()
        )
    })?;
    Ok(Some(windows_path_to_msys_shell_path(&script_path)))
}

#[cfg(windows)]
fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[cfg(windows)]
fn windows_path_to_msys_shell_path(path: &std::path::Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        format!("/{drive}{}", &text[2..])
    } else {
        text
    }
}

pub(crate) fn display_log_path(path: &std::path::Path) -> String {
    let display_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let display = display_path.to_string_lossy();
    #[cfg(windows)]
    {
        display
            .strip_prefix(r"\\?\")
            .unwrap_or(&display)
            .to_string()
    }
    #[cfg(not(windows))]
    {
        display.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn claude_plugin_dirs_appends_without_existing_value() {
        let path = Path::new("delivery/7/mod");
        let value = append_claude_plugin_dirs(None, path).unwrap();
        assert_eq!(
            std::env::split_paths(&value).collect::<Vec<_>>(),
            vec![path]
        );
    }

    #[test]
    fn claude_plugin_dirs_preserves_existing_paths_and_order() {
        let paths = [
            Path::new("plugin one"),
            Path::new("plugin-two"),
            Path::new(""),
        ];
        let existing = std::env::join_paths(paths).unwrap();
        let path = Path::new("delivery/7/mod");
        let value = append_claude_plugin_dirs(Some(&existing), path).unwrap();
        assert_eq!(
            std::env::split_paths(&value).collect::<Vec<_>>(),
            paths.into_iter().chain([path]).collect::<Vec<_>>()
        );
    }

    #[test]
    fn claude_plugin_dirs_rejects_unrepresentable_mod_path() {
        #[cfg(windows)]
        let path = Path::new("invalid\"plugin");
        #[cfg(not(windows))]
        let path = Path::new("invalid:plugin");
        assert!(append_claude_plugin_dirs(None, path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn claude_plugin_dirs_preserves_non_unicode_paths() {
        use std::os::unix::ffi::OsStrExt;
        let existing = std::ffi::OsStr::from_bytes(b"plugin-\xff");
        let value = append_claude_plugin_dirs(Some(existing), Path::new("mod")).unwrap();
        assert_eq!(value.as_encoded_bytes(), b"plugin-\xff:mod");
    }

    #[test]
    fn rejected_startup_readiness_commit_does_not_reserve_idle_intent() {
        let state = AppState::new();
        let status = std::sync::Arc::new(std::sync::Mutex::new("Action Needed".to_string()));

        assert!(apply_admitted_status_transition_if_revision_after_commit(
            &state,
            "startup-agent",
            &status,
            "Action Needed",
            0,
            "Idle",
            || false,
        )
        .is_none());
        assert_eq!(*status.lock().unwrap(), "Action Needed");
        assert_eq!(state.status_intent_revision("startup-agent", &status), 0);
        assert_eq!(state.status_intent_status("startup-agent", &status), None);

        assert!(apply_admitted_status_transition_if_revision_after_commit(
            &state,
            "startup-agent",
            &status,
            "Action Needed",
            0,
            "Idle",
            || true,
        )
        .is_some());
        assert_eq!(*status.lock().unwrap(), "Idle");
        assert_eq!(
            state
                .status_intent_status("startup-agent", &status)
                .as_deref(),
            Some("Idle")
        );
    }

    /// Models an independently admitted snapshot writer for persistence fixtures.
    pub(crate) fn try_save_state_snapshot(configs: &[AgentConfig]) -> Result<(), String> {
        if let Some(signal) = ROSTER_SNAPSHOT_CAPTURE
            .try_with(|signal| signal.borrow_mut().take())
            .ok()
            .flatten()
        {
            let _ = signal.send(configs.to_vec());
        }
        let _barrier = wardian_core::agent_replacement::acquire_agent_roster_barrier(true)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Agent roster barrier is unavailable".to_string())?;
        try_save_state_snapshot_unlocked(configs)
    }

    #[test]
    fn startup_replay_accepts_saved_off_claude_identities() {
        let resumed = AgentConfig {
            session_id: "agent-1".to_string(),
            session_name: "Claude".to_string(),
            provider: "claude".to_string(),
            is_off: true,
            resume_session: Some("claude-session-1".to_string()),
            ..AgentConfig::default()
        };
        assert_eq!(
            claude::claude_accepted_sessions(&resumed),
            ["agent-1".to_string(), "claude-session-1".to_string()]
        );

        let fresh = AgentConfig {
            session_id: "fresh-agent-id".to_string(),
            session_name: "Claude".to_string(),
            provider: "claude".to_string(),
            is_off: true,
            resume_session: None,
            fresh_provider_session_id: None,
            ..AgentConfig::default()
        };
        assert_eq!(
            claude::claude_accepted_sessions(&fresh),
            ["fresh-agent-id".to_string()]
        );
    }

    #[test]
    fn try_save_state_snapshot_reports_write_failures() {
        let _guard = crate::utils::wardian_test_env_lock();
        let temp = tempfile::tempdir().expect("temp dir");
        let blocked_home = temp.path().join("blocked-home");
        std::fs::write(&blocked_home, "not a directory").expect("create blocking file");
        let previous_home = std::env::var_os("WARDIAN_HOME");
        unsafe { std::env::set_var("WARDIAN_HOME", &blocked_home) };

        let result = try_save_state_snapshot(&[AgentConfig::default()]);

        match previous_home {
            Some(value) => unsafe { std::env::set_var("WARDIAN_HOME", value) },
            None => unsafe { std::env::remove_var("WARDIAN_HOME") },
        }
        assert!(result.is_err());
    }

    #[test]
    fn try_save_state_snapshot_replaces_existing_state_atomically() {
        let _guard = crate::utils::wardian_test_env_lock();
        let temp = tempfile::tempdir().expect("temp dir");
        let home = temp.path().join("wardian-home");
        std::fs::create_dir_all(home.join("settings")).expect("create settings dir");
        std::fs::write(
            home.join("settings/state.json"),
            r#"[{"session_id":"old"}]"#,
        )
        .expect("seed old snapshot");
        let previous_home = std::env::var_os("WARDIAN_HOME");
        unsafe { std::env::set_var("WARDIAN_HOME", &home) };

        try_save_state_snapshot(&[AgentConfig::default()]).expect("atomic snapshot write");

        let contents =
            std::fs::read_to_string(home.join("settings/state.json")).expect("read snapshot");
        let configs: Vec<AgentConfig> = serde_json::from_str(&contents).expect("parse snapshot");
        assert_eq!(configs.len(), 1);
        assert!(!home.join("settings/.state.json.tmp").exists());

        match previous_home {
            Some(value) => unsafe { std::env::set_var("WARDIAN_HOME", value) },
            None => unsafe { std::env::remove_var("WARDIAN_HOME") },
        }
    }

    #[test]
    fn antigravity_interactive_launch_supplies_empty_prompt_value() {
        let args = interactive_provider_args(
            "antigravity",
            Path::new("/workspace"),
            Path::new("/workspace"),
            Vec::new(),
        );

        assert_eq!(
            args,
            vec!["--prompt-interactive".to_string(), String::new()]
        );
    }

    #[cfg(windows)]
    #[test]
    fn managed_cli_path_is_applied_to_pty_commands_with_windows_path_key() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let previous_path = std::env::var_os("PATH");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());
        std::env::set_var("PATH", r"C:\Windows\System32");

        let mut cmd = CommandBuilder::new("claude");
        apply_managed_cli_path_to_pty(&mut cmd);

        let path_keys = cmd
            .iter_extra_env_as_str()
            .filter_map(|(key, _)| key.eq_ignore_ascii_case("PATH").then_some(key.to_string()))
            .collect::<Vec<_>>();
        assert_eq!(path_keys, vec!["Path".to_string()]);
        let path = cmd
            .get_env("Path")
            .expect("Path env")
            .to_string_lossy()
            .to_string();
        assert!(path.starts_with(&home.path().join("bin").display().to_string()));
        assert!(path.ends_with(r"C:\Windows\System32"));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn antigravity_interactive_launch_uses_configured_shell_for_windows_cmd_shims() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let previous_comspec = std::env::var_os("ComSpec");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());
        std::env::set_var(
            "ComSpec",
            r"D:\Development\Wardian\target\release\Wardian.exe",
        );
        let settings_path = home.path().join("settings").join("shell.json");
        std::fs::create_dir_all(settings_path.parent().expect("settings parent")).unwrap();
        std::fs::write(
            &settings_path,
            r#"{
              "shell_id": "custom",
              "custom_executable": "pwsh.exe",
              "custom_args": "-NoProfile -Command",
              "agent_session_persistence": "resume"
            }"#,
        )
        .unwrap();

        let launch = interactive_provider_launch(
            "antigravity",
            r"C:\Users\test\AppData\Roaming\npm\agy.cmd",
            &["--prompt-interactive".to_string(), String::new()],
        )
        .expect("launch");

        assert_eq!(launch.executable, "pwsh.exe");
        assert_eq!(launch.args[0], "-NoProfile");
        assert_eq!(launch.args[1], "-Command");
        assert!(launch.args[2].contains("agy.cmd"));
        assert!(launch.args[2].contains("--prompt-interactive"));
        assert!(!launch.args[2].contains("ComSpec"));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match previous_comspec {
            Some(value) => std::env::set_var("ComSpec", value),
            None => std::env::remove_var("ComSpec"),
        }
    }

    #[test]
    fn terminal_identity_ignores_launcher_color_suppression() {
        let mut cmd = CommandBuilder::new("provider");
        cmd.env("NO_COLOR", "1");
        cmd.env("NODE_DISABLE_COLORS", "1");
        cmd.env("FORCE_COLOR", "0");
        cmd.env("PROVIDER_TEST_SETTING", "preserved");
        apply_terminal_identity_env(&mut cmd);
        for key in ["NO_COLOR", "NODE_DISABLE_COLORS", "FORCE_COLOR"] {
            assert!(
                cmd.get_env(key).is_none(),
                "launcher flag {key} leaked into interactive PTY"
            );
        }
        assert_eq!(
            cmd.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert_eq!(
            cmd.get_env("COLORTERM"),
            Some(std::ffi::OsStr::new("truecolor"))
        );
        assert_eq!(
            cmd.get_env("PROVIDER_TEST_SETTING"),
            Some(std::ffi::OsStr::new("preserved"))
        );
    }

    #[test]
    fn terminal_identity_env_includes_resolved_wardian_home() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());

        let mut cmd = CommandBuilder::new("claude");
        apply_terminal_identity_env(&mut cmd);

        let wardian_home = cmd
            .get_env("WARDIAN_HOME")
            .expect("WARDIAN_HOME env")
            .to_string_lossy()
            .to_string();
        assert_eq!(wardian_home, home.path().display().to_string());

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[test]
    fn terminal_identity_env_includes_managed_cli_path() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let previous_path = std::env::var_os("PATH");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());
        let existing_path = if cfg!(windows) {
            r"C:\Windows\System32"
        } else {
            "/usr/bin"
        };
        std::env::set_var("PATH", existing_path);

        let mut cmd = CommandBuilder::new("pwsh");
        apply_terminal_identity_env(&mut cmd);

        let path = cmd
            .get_env(managed_cli_path_env_key())
            .expect("managed CLI path env")
            .to_string_lossy()
            .to_string();
        assert!(path.starts_with(&home.path().join("bin").display().to_string()));
        assert!(path.ends_with(existing_path));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn provider_runtime_env_does_not_inject_shell_or_node_hooks() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_comspec = std::env::var_os("ComSpec");
        let previous_node_options = std::env::var_os("NODE_OPTIONS");
        let previous_shim = std::env::var_os("WARDIAN_SILENT_CMD_SHIM");
        let previous_real_comspec = std::env::var_os("WARDIAN_REAL_COMSPEC");

        std::env::set_var("ComSpec", r"C:\Windows\System32\cmd.exe");
        std::env::remove_var("NODE_OPTIONS");
        std::env::remove_var("WARDIAN_SILENT_CMD_SHIM");
        std::env::remove_var("WARDIAN_REAL_COMSPEC");

        let mut interactive = CommandBuilder::new("gemini");
        apply_interactive_provider_runtime_env("gemini", &mut interactive).unwrap();
        let interactive_env = interactive
            .iter_extra_env_as_str()
            .map(|(key, _)| key.to_string())
            .collect::<Vec<_>>();
        assert!(!interactive_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("ComSpec")));
        assert!(!interactive_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("NODE_OPTIONS")));
        assert!(!interactive_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("WARDIAN_SILENT_CMD_SHIM")));
        assert!(!interactive_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("WARDIAN_REAL_COMSPEC")));
        assert!(!interactive_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("BASH_ENV")));

        let mut process = tokio::process::Command::new("antigravity");
        apply_process_provider_runtime_env("antigravity", &mut process).unwrap();
        let process_env = process
            .as_std()
            .get_envs()
            .map(|(key, _)| key.to_string_lossy().to_string())
            .collect::<Vec<_>>();
        assert!(!process_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("ComSpec")));
        assert!(!process_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("NODE_OPTIONS")));
        assert!(!process_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("WARDIAN_SILENT_CMD_SHIM")));
        assert!(!process_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("WARDIAN_REAL_COMSPEC")));
        assert!(!process_env
            .iter()
            .any(|key| key.eq_ignore_ascii_case("BASH_ENV")));

        match previous_comspec {
            Some(value) => std::env::set_var("ComSpec", value),
            None => std::env::remove_var("ComSpec"),
        }
        match previous_node_options {
            Some(value) => std::env::set_var("NODE_OPTIONS", value),
            None => std::env::remove_var("NODE_OPTIONS"),
        }
        match previous_shim {
            Some(value) => std::env::set_var("WARDIAN_SILENT_CMD_SHIM", value),
            None => std::env::remove_var("WARDIAN_SILENT_CMD_SHIM"),
        }
        match previous_real_comspec {
            Some(value) => std::env::set_var("WARDIAN_REAL_COMSPEC", value),
            None => std::env::remove_var("WARDIAN_REAL_COMSPEC"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn claude_provider_runtime_env_sets_bash_env_path_hook() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());

        let mut interactive = CommandBuilder::new("claude");
        apply_interactive_provider_runtime_env("claude", &mut interactive).unwrap();

        let bash_env = interactive
            .get_env("BASH_ENV")
            .expect("BASH_ENV env")
            .to_string_lossy()
            .to_string();
        assert!(bash_env.ends_with("/runtime/windows/managed-cli-bash-env.sh"));
        let script_path = home
            .path()
            .join("runtime")
            .join("windows")
            .join("managed-cli-bash-env.sh");
        let script = std::fs::read_to_string(&script_path).expect("bash env script");
        assert!(script.contains("export PATH=\"$wardian_bin:$PATH\""));
        assert!(script.contains("\n  \":$wardian_bin:\"*) ;;\n"));
        assert!(!script.contains("\n  *\":$wardian_bin:\"*) ;;\n"));
        assert!(script.contains(&windows_path_to_msys_shell_path(&home.path().join("bin"))));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn pi_provider_runtime_env_sets_managed_bash_env_without_claude_flags() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());

        let mut interactive = CommandBuilder::new("pi");
        apply_interactive_provider_runtime_env("pi", &mut interactive).unwrap();
        let interactive_bash_env = interactive
            .get_env("BASH_ENV")
            .expect("Pi BASH_ENV env")
            .to_string_lossy()
            .to_string();
        assert!(interactive_bash_env.ends_with("/runtime/windows/managed-cli-bash-env.sh"));
        assert!(interactive
            .get_env("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN")
            .is_none());

        let mut process = tokio::process::Command::new("pi");
        apply_process_provider_runtime_env("pi", &mut process).unwrap();
        let process_bash_env = process.as_std().get_envs().find_map(|(key, value)| {
            if key.to_string_lossy().eq_ignore_ascii_case("BASH_ENV") {
                value.map(|value| value.to_string_lossy().to_string())
            } else {
                None
            }
        });
        assert_eq!(
            process_bash_env.as_deref(),
            Some(interactive_bash_env.as_str())
        );
        assert!(!process.as_std().get_envs().any(|(key, _)| key
            .to_string_lossy()
            .eq_ignore_ascii_case("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN")));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn managed_cli_bash_env_puts_wardian_bin_first_in_git_bash() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let previous_path = std::env::var_os("PATH");
        let home = tempfile::tempdir().expect("temp dir");
        let old_bin = home.path().join("old-bin");
        let managed_bin = home.path().join("bin");
        std::fs::create_dir_all(&old_bin).expect("old CLI directory");
        std::fs::create_dir_all(&managed_bin).expect("managed CLI directory");
        std::fs::write(
            old_bin.join("wardian"),
            "#!/usr/bin/env sh\nprintf 'old-cli\\n'\n",
        )
        .expect("old CLI stub");
        std::fs::write(
            managed_bin.join("wardian"),
            "#!/usr/bin/env sh\nprintf 'managed-cli\\n'\n",
        )
        .expect("managed CLI stub");
        std::env::set_var("WARDIAN_HOME", home.path());

        let mut interactive = CommandBuilder::new("pi");
        apply_interactive_provider_runtime_env("pi", &mut interactive).unwrap();
        let bash_env = interactive
            .get_env("BASH_ENV")
            .expect("Pi BASH_ENV env")
            .to_string_lossy()
            .to_string();
        let original_path = previous_path
            .as_deref()
            .unwrap_or_else(|| std::ffi::OsStr::new(""))
            .to_string_lossy();
        let path = format!(
            "{};{};{}",
            old_bin.display(),
            managed_bin.display(),
            original_path
        );
        let program_files = std::env::var_os("ProgramFiles")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Program Files"));
        let git_bash = program_files.join("Git").join("bin").join("bash.exe");
        assert!(
            git_bash.is_file(),
            "Git Bash is required for this regression"
        );
        let output = std::process::Command::new(git_bash)
            .args(["-c", "command -v wardian; wardian"])
            .env("PATH", path)
            .env("BASH_ENV", bash_env)
            .output()
            .expect("run Git Bash");
        assert!(output.status.success(), "Git Bash failed: {output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout.lines().last(), Some("managed-cli"));
        assert!(!stdout.lines().any(|line| line == "old-cli"));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }

    #[test]
    fn claude_interactive_runtime_env_disables_alternate_screen() {
        let mut interactive = CommandBuilder::new("claude");
        apply_interactive_provider_runtime_env("claude", &mut interactive).unwrap();

        let disable_alt_screen = interactive
            .get_env("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN")
            .expect("Claude alternate-screen opt-out env")
            .to_string_lossy()
            .to_string();
        assert_eq!(disable_alt_screen, "1");
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_to_msys_shell_path_converts_drive_paths() {
        assert_eq!(
            windows_path_to_msys_shell_path(Path::new(r"D:\Development\Wardian\.wardian\bin")),
            "/d/Development/Wardian/.wardian/bin"
        );
    }

    #[cfg(windows)]
    #[test]
    fn managed_cli_path_is_applied_to_headless_processes() {
        let _guard = crate::utils::wardian_test_env_lock();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        let previous_path = std::env::var_os("PATH");
        let home = tempfile::tempdir().expect("temp dir");
        std::env::set_var("WARDIAN_HOME", home.path());
        std::env::set_var("PATH", r"C:\Windows\System32");

        let mut cmd = tokio::process::Command::new("claude");
        apply_managed_cli_path_to_process(&mut cmd);

        let path = cmd
            .as_std()
            .get_envs()
            .find_map(|(key, value)| {
                (key == managed_cli_path_env_key())
                    .then(|| value.expect("PATH value").to_string_lossy().to_string())
            })
            .expect("managed CLI path env");
        assert!(path.starts_with(&home.path().join("bin").display().to_string()));
        assert!(path.ends_with(r"C:\Windows\System32"));

        match previous_home {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }

    #[test]
    fn extract_terminal_titles_reads_bel_and_st_sequences() {
        let chunk = "\u{1b}]0;OpenCode\u{7}x\u{1b}]2;OC | Working\u{1b}\\";

        assert_eq!(
            extract_terminal_titles(chunk),
            vec!["OpenCode".to_string(), "OC | Working".to_string()]
        );
    }

    #[test]
    fn display_log_path_canonicalizes_existing_paths_for_ui() {
        let temp = tempfile::tempdir().expect("temp dir");
        let nested = temp.path().join("sessions");
        std::fs::create_dir_all(&nested).expect("sessions dir");
        let log = nested.join("session.jsonl");
        std::fs::write(&log, "{}\n").expect("log file");
        let indirect = nested.join("..").join("sessions").join("session.jsonl");

        let expected_path = log.canonicalize().unwrap();
        let expected_text = expected_path.to_string_lossy();
        let expected = expected_text
            .strip_prefix(r"\\?\")
            .unwrap_or(&expected_text);

        assert_eq!(display_log_path(&indirect), expected);
    }

    #[test]
    fn display_log_path_preserves_missing_paths() {
        let missing = Path::new("C:/path/that/does/not/exist/session.jsonl");

        assert_eq!(display_log_path(missing), missing.to_string_lossy());
    }

    #[test]
    fn strip_flag_value_pairs_removes_all_add_dir_arguments() {
        let args = vec![
            "--model".to_string(),
            "gpt-5".to_string(),
            "--add-dir".to_string(),
            "C:/Users/test/.wardian/common".to_string(),
            "--add-dir".to_string(),
            "C:/Users/test/.wardian/classes/Coder".to_string(),
            "--search".to_string(),
        ];

        let stripped = strip_flag_value_pairs(args, "--add-dir");

        assert_eq!(
            stripped,
            vec![
                "--model".to_string(),
                "gpt-5".to_string(),
                "--search".to_string(),
            ]
        );
    }

    #[test]
    fn claude_interactive_spawn_strips_equals_form_print_only_stream_flags() {
        let args = finalize_interactive_spawn_args(
            "claude",
            false,
            &None,
            vec![
                "--input-format=stream-json".to_string(),
                "--output-format=stream-json".to_string(),
                "--model".to_string(),
                "claude-test".to_string(),
                "--mcp-config=server.json".to_string(),
            ],
        );

        assert_eq!(
            args,
            vec![
                "--model".to_string(),
                "claude-test".to_string(),
                "--mcp-config=server.json".to_string(),
            ]
        );
    }

    #[test]
    fn strip_standalone_flag_removes_only_the_matching_flag() {
        let args = vec![
            "resume".to_string(),
            "session-abc".to_string(),
            "--no-alt-screen".to_string(),
            "--model".to_string(),
            "gpt-5.4".to_string(),
        ];

        let stripped = strip_standalone_flag(args, "--no-alt-screen");

        assert_eq!(
            stripped,
            vec![
                "resume".to_string(),
                "session-abc".to_string(),
                "--model".to_string(),
                "gpt-5.4".to_string(),
            ]
        );
    }

    #[test]
    fn opencode_interactive_launch_uses_habitat_root() {
        let workspace_cwd = Path::new("D:/Development/Wardian");
        let habitat_root = Some(Path::new("C:/Users/test/.wardian/agents/ses_test/habitat"));

        let provider_cwd = interactive_provider_cwd("opencode", workspace_cwd, habitat_root, None);

        // OpenCode starts from the habitat root so its project-local skill walk-up
        // sees habitat/.opencode and habitat/.agents before switching to the real
        // workspace via --dir.
        assert_eq!(
            provider_cwd,
            Path::new("C:/Users/test/.wardian/agents/ses_test/habitat")
        );
    }

    #[test]
    fn pi_interactive_launch_uses_the_real_session_workspace() {
        let workspace_cwd = Path::new("C:/projects/example");
        let habitat_root = Some(Path::new("C:/wardian-home/agents/pi-test/habitat"));

        let provider_cwd = interactive_provider_cwd("pi", workspace_cwd, habitat_root, None);

        assert_eq!(provider_cwd, workspace_cwd);
    }

    #[test]
    fn opencode_interactive_launch_matches_bootstrap_workspace() {
        let workspace_cwd = Path::new("D:/Development/Wardian");
        let habitat_root = Some(Path::new("C:/Users/test/.wardian/agents/ses_test/habitat"));

        let interactive_cwd =
            interactive_provider_cwd("opencode", workspace_cwd, habitat_root, None);

        assert_eq!(
            interactive_cwd,
            Path::new("C:/Users/test/.wardian/agents/ses_test/habitat")
        );
    }

    #[test]
    fn fresh_opencode_interactive_spawn_keeps_explicit_session_after_bootstrap() {
        let args = finalize_interactive_spawn_args(
            "opencode",
            false,
            &Some("ses_test".to_string()),
            vec!["--session".to_string(), "ses_test".to_string()],
        );

        assert_eq!(args, vec!["--session".to_string(), "ses_test".to_string()]);
    }

    #[test]
    fn restored_opencode_interactive_spawn_keeps_explicit_session() {
        let args = finalize_interactive_spawn_args(
            "opencode",
            true,
            &Some("ses_test".to_string()),
            vec!["--session".to_string(), "ses_test".to_string()],
        );

        assert_eq!(args, vec!["--session".to_string(), "ses_test".to_string()]);
    }

    #[test]
    fn codex_interactive_spawn_preserves_explicit_inline_override() {
        let args = finalize_interactive_spawn_args(
            "codex",
            true,
            &Some("019d331a-0500-7592-969f-8f437886f42b".to_string()),
            vec![
                "resume".to_string(),
                "019d331a-0500-7592-969f-8f437886f42b".to_string(),
                "--no-alt-screen".to_string(),
                "--model".to_string(),
                "gpt-5.4".to_string(),
            ],
        );

        assert_eq!(
            args,
            vec![
                "resume".to_string(),
                "019d331a-0500-7592-969f-8f437886f42b".to_string(),
                "--no-alt-screen".to_string(),
                "--model".to_string(),
                "gpt-5.4".to_string(),
            ]
        );
    }

    #[test]
    fn claude_interactive_spawn_strips_print_only_stream_json_flags() {
        let args = finalize_interactive_spawn_args(
            "claude",
            true,
            &Some("claude-session".to_string()),
            vec![
                "--verbose".to_string(),
                "--input-format".to_string(),
                "stream-json".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--model".to_string(),
                "claude-test".to_string(),
                "--resume".to_string(),
                "claude-session".to_string(),
                "--add-dir".to_string(),
                "C:/Users/test/.wardian/classes/Coder".to_string(),
            ],
        );

        assert_eq!(
            args,
            vec![
                "--model".to_string(),
                "claude-test".to_string(),
                "--resume".to_string(),
                "claude-session".to_string(),
                "--add-dir".to_string(),
                "C:/Users/test/.wardian/classes/Coder".to_string(),
            ]
        );
    }

    pub(super) fn test_active_agent(status: &str) -> crate::state::ActiveAgent {
        crate::state::ActiveAgent {
            config: std::sync::Arc::new(std::sync::Mutex::new(AgentConfig::default())),
            child_process: None,
            background_processes: Vec::new(),
            memory_capability: None,
            runtime_generation: None,
            process_id: None,
            query_count: std::sync::Arc::new(std::sync::Mutex::new(0)),
            init_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
            last_query_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
            current_status: std::sync::Arc::new(std::sync::Mutex::new(status.to_string())),
            last_status_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            watch_state: std::sync::Arc::new(std::sync::Mutex::new(
                crate::state::AgentWatchState::new("test-agent".to_string(), 4096, 262_144),
            )),
            terminal_title: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
            last_output_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_path: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_last_modified: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(windows)]
            job_object: None,
        }
    }

    #[cfg(windows)]
    #[derive(Debug)]
    struct UnobservedChild {
        child: Box<dyn portable_pty::Child + Send + Sync>,
        fail_wait: bool,
    }

    #[cfg(windows)]
    impl portable_pty::ChildKiller for UnobservedChild {
        fn kill(&mut self) -> std::io::Result<()> {
            self.child.kill()
        }
        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            self.child.clone_killer()
        }
    }
    #[cfg(windows)]
    impl portable_pty::Child for UnobservedChild {
        fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
            if self.fail_wait {
                Err(std::io::Error::other("exit status unavailable"))
            } else {
                Ok(None)
            }
        }
        fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
            self.child.wait()
        }
        fn process_id(&self) -> Option<u32> {
            self.child.process_id()
        }
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            self.child.as_raw_handle()
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn verified_claude_tree_stop_releases_only_the_exact_hold() {
        use std::os::windows::io::AsRawHandle;
        use wardian_core::conversation_lease::{
            load_leases_checked, save_leases, ConversationLease,
        };
        let _env_guard = crate::utils::wardian_test_env_lock_async().await;
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("WARDIAN_HOME", value),
                    None => std::env::remove_var("WARDIAN_HOME"),
                }
            }
        }
        let _restore = RestoreEnv(std::env::var_os("WARDIAN_HOME"));
        let temp = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", temp.path());
        let hold = ConversationLease {
            agent_id: "test-agent".into(),
            provider: "claude".into(),
            resume_session: "old-session".into(),
            owner_kind: "prior_provider_hold".into(),
            owner_id: "prior-owner".into(),
            acquisition_id: "first-acquisition".into(),
            owner_node_id: None,
            mode: "uncertain_previous_provider".into(),
            started_at: "2026-10-02T00:00:00Z".into(),
            heartbeat_at: "2026-10-02T00:00:00Z".into(),
            expires_at: "9999-12-31T23:59:59Z".into(),
        };
        let mut later = hold.clone();
        later.acquisition_id = "later-acquisition".into();
        save_leases(&[hold.clone(), later.clone()]).unwrap();
        let (job, child, _pair, descendant) =
            crate::utils::process::test_contained_pty_tree(temp.path()).await;
        let mut agent = test_active_agent("Idle");
        {
            let mut config = agent.config.lock().unwrap();
            config.session_id = hold.agent_id.clone();
            config.provider = "claude".into();
            config.resume_session = Some(hold.resume_session.clone());
        }
        agent.process_id = child.process_id();
        agent.child_process = Some(child);
        agent.job_object = Some(job);
        super::terminate_rotated_agent_process(&mut agent, Some(&hold.owner()))
            .await
            .unwrap();
        assert_eq!(load_leases_checked().unwrap(), vec![later.clone()]);
        assert_eq!(
            unsafe {
                winapi::um::synchapi::WaitForSingleObject(descendant.as_raw_handle() as _, 0)
            },
            winapi::um::winbase::WAIT_OBJECT_0
        );
        assert!(agent.child_process.is_none());
        assert!(agent.process_id.is_none());
        let _rebound = std::net::TcpListener::bind(_pair.listening_addr).unwrap();
        // A job kill request with failed observation must not free the later
        // acquisition, even though Windows was asked to stop its process tree.
        for fail_wait in [true, false] {
            let fixture = tempfile::tempdir().unwrap();
            let (job, child, _pair, _descendant) =
                crate::utils::process::test_contained_pty_tree(fixture.path()).await;
            agent.process_id = child.process_id();
            agent.child_process = Some(Box::new(UnobservedChild { child, fail_wait }));
            agent.job_object = Some(job);
            if fail_wait {
                super::terminate_rotated_agent_process(&mut agent, Some(&later.owner()))
                    .await
                    .unwrap();
            } else {
                assert!(tokio::time::timeout(
                    std::time::Duration::from_millis(25),
                    super::terminate_rotated_agent_process(&mut agent, Some(&later.owner()))
                )
                .await
                .is_err());
            }
            assert_eq!(load_leases_checked().unwrap(), vec![later.clone()]);
        }
        // A missing legacy runtime handle cannot produce an exit receipt.
        super::terminate_rotated_agent_process(&mut agent, Some(&later.owner()))
            .await
            .unwrap();
        assert_eq!(load_leases_checked().unwrap(), vec![later]);
    }

    #[test]
    fn state_configs_snapshot_preserves_all_live_agents() {
        let mut agents = HashMap::new();
        let first = test_active_agent("Idle");
        {
            let mut config = first.config.lock().unwrap();
            config.session_id = "agent-1".to_string();
            config.session_name = "First".to_string();
        }
        let second = test_active_agent("Idle");
        {
            let mut config = second.config.lock().unwrap();
            config.session_id = "agent-2".to_string();
            config.session_name = "Second".to_string();
        }
        agents.insert("agent-1".to_string(), first);
        agents.insert("agent-2".to_string(), second);

        let snapshot =
            state_configs_snapshot(&agents, &["agent-2".to_string(), "missing".to_string()]);

        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].session_id, "agent-2");
        assert_eq!(snapshot[0].session_name, "Second");
        assert_eq!(snapshot[1].session_id, "agent-1");
        assert_eq!(snapshot[1].session_name, "First");
    }

    #[test]
    fn persisted_snapshot_repairs_incomplete_agent_order() {
        let _guard = crate::utils::wardian_test_env_lock();
        let temp = tempfile::tempdir().expect("temp dir");
        let home = temp.path().join("wardian-home");
        std::fs::create_dir_all(home.join("settings")).expect("create settings dir");
        let previous_home = std::env::var_os("WARDIAN_HOME");
        unsafe { std::env::set_var("WARDIAN_HOME", &home) };

        let mut agents = HashMap::new();
        let first = test_active_agent("Idle");
        first.config.lock().unwrap().session_id = "agent-1".to_string();
        let second = test_active_agent("Idle");
        second.config.lock().unwrap().session_id = "agent-2".to_string();
        agents.insert("agent-1".to_string(), first);
        agents.insert("agent-2".to_string(), second);

        let snapshot = state_configs_snapshot(&agents, &["agent-2".to_string()]);
        try_save_state_snapshot(&snapshot).expect("persist repaired snapshot");

        let persisted: Vec<AgentConfig> = serde_json::from_str(
            &std::fs::read_to_string(home.join("settings/state.json"))
                .expect("read persisted snapshot"),
        )
        .expect("parse persisted snapshot");
        assert_eq!(
            persisted
                .iter()
                .map(|config| config.session_id.as_str())
                .collect::<Vec<_>>(),
            ["agent-2", "agent-1"]
        );

        match previous_home {
            Some(value) => unsafe { std::env::set_var("WARDIAN_HOME", value) },
            None => unsafe { std::env::remove_var("WARDIAN_HOME") },
        }
    }

    #[test]
    fn validate_agent_order_rejects_missing_unknown_and_duplicate_ids() {
        let mut agents = HashMap::new();
        agents.insert("agent-1".to_string(), test_active_agent("Idle"));
        agents.insert("agent-2".to_string(), test_active_agent("Idle"));

        let error = validate_agent_order(
            &agents,
            &[
                "agent-2".to_string(),
                "agent-2".to_string(),
                "unknown".to_string(),
            ],
        )
        .expect_err("incomplete agent order must be rejected");

        assert!(error.contains("missing: agent-1"));
        assert!(error.contains("unknown: unknown"));
        assert!(error.contains("duplicates: agent-2"));
    }

    #[test]
    fn validate_agent_order_accepts_each_live_agent_once() {
        let mut agents = HashMap::new();
        agents.insert("agent-1".to_string(), test_active_agent("Idle"));
        agents.insert("agent-2".to_string(), test_active_agent("Idle"));

        validate_agent_order(&agents, &["agent-2".to_string(), "agent-1".to_string()])
            .expect("complete agent order should be accepted");
    }

    #[test]
    fn mark_agent_prompt_started_counts_query_and_requests_processing_transition() {
        let agent = test_active_agent("Idle");

        assert!(mark_agent_prompt_started(&agent));

        assert_eq!(agent.current_status.lock().unwrap().as_str(), "Idle");
        assert_eq!(*agent.query_count.lock().unwrap(), 1);
    }

    #[test]
    fn mark_agent_prompt_started_preserves_action_needed() {
        let agent = test_active_agent("Action Needed");

        assert!(!mark_agent_prompt_started(&agent));

        assert_eq!(
            agent.current_status.lock().unwrap().as_str(),
            "Action Needed"
        );
        assert_eq!(*agent.query_count.lock().unwrap(), 0);
    }

    #[test]
    fn turn_completed_event_requires_an_active_turn() {
        assert!(should_emit_agent_turn_completed(
            "Processing...",
            &AgentEvent::TurnCompleted,
        ));
        assert!(!should_emit_agent_turn_completed(
            "Idle",
            &AgentEvent::TurnCompleted,
        ));
    }

    #[test]
    fn interrupted_status_suppression_blocks_late_busy_events_until_new_input() {
        let current_status = std::sync::Arc::new(std::sync::Mutex::new("Idle".to_string()));

        mark_agent_interrupted(&current_status);
        assert!(should_suppress_interrupted_status(
            &current_status,
            "Processing..."
        ));
        assert!(should_suppress_interrupted_status(
            &current_status,
            "Action Needed"
        ));
        assert!(!should_suppress_interrupted_status(&current_status, "Idle"));

        clear_agent_interrupted(&current_status);
        assert!(!should_suppress_interrupted_status(
            &current_status,
            "Processing..."
        ));
    }

    #[tokio::test]
    async fn provider_turn_start_is_visible_to_agent_watch() {
        let state = AppState::new();
        let agent = test_active_agent("Idle");
        {
            let mut config = agent.config.lock().unwrap();
            config.session_id = "agent-1".to_string();
        }
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), agent);

        record_agent_turn_started_for_watch(&state, "agent-1").await;

        let agents = state.agents.lock().await;
        let snapshot = agents["agent-1"]
            .watch_state
            .lock()
            .unwrap()
            .snapshot_since(None, None)
            .unwrap();
        assert!(snapshot.events.iter().any(|event| {
            event.kind == "turn_started" && event.payload["session_id"] == "agent-1"
        }));
    }

    #[tokio::test]
    async fn provider_turn_completion_is_visible_to_agent_watch() {
        let state = AppState::new();
        let agent = test_active_agent("Idle");
        {
            let mut config = agent.config.lock().unwrap();
            config.session_id = "agent-1".to_string();
        }
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), agent);

        record_agent_turn_completed_for_watch(&state, "agent-1", None).await;

        let agents = state.agents.lock().await;
        let snapshot = agents["agent-1"]
            .watch_state
            .lock()
            .unwrap()
            .snapshot_since(None, None)
            .unwrap();
        assert!(snapshot.events.iter().any(|event| {
            event.kind == "turn_completed" && event.payload["session_id"] == "agent-1"
        }));
    }

    #[test]
    fn status_event_policy_preserves_action_needed_until_explicit_completion() {
        assert_eq!(
            provider_status_from_event(
                "Action Needed",
                &AgentEvent::Generating,
                ProviderStatusEventPolicy::PreserveActionRequired,
            ),
            None
        );

        assert_eq!(
            provider_status_from_event(
                "Action Needed",
                &AgentEvent::ModelResponse,
                ProviderStatusEventPolicy::PreserveActionRequired,
            ),
            Some("Idle")
        );
    }

    #[test]
    fn status_event_policy_can_wait_for_provider_turn_completion() {
        assert_eq!(
            provider_status_from_event(
                "Processing...",
                &AgentEvent::ModelResponse,
                ProviderStatusEventPolicy::RequireTurnCompleted,
            ),
            None
        );
        assert_eq!(
            provider_status_from_event(
                "Processing...",
                &AgentEvent::TurnCompleted,
                ProviderStatusEventPolicy::RequireTurnCompleted,
            ),
            Some("Idle")
        );
    }

    #[test]
    fn claude_generating_event_confirms_a_provider_turn_start() {
        assert!(
            ProviderStatusEventPolicy::PreserveActionRequiredUntilTurnCompleted
                .confirms_turn_started(&AgentEvent::Generating)
        );
        assert!(!ProviderStatusEventPolicy::Normal.confirms_turn_started(&AgentEvent::Generating));
        assert!(ProviderStatusEventPolicy::Normal.confirms_turn_started(&AgentEvent::UserQuery));
    }

    #[tokio::test]
    async fn stale_runtime_status_arc_is_not_current_after_agent_replacement() {
        let state = AppState::new();
        let old_agent = test_active_agent("Idle");
        let old_status = old_agent.current_status.clone();
        {
            let mut config = old_agent.config.lock().unwrap();
            config.session_id = "agent-1".to_string();
        }
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), old_agent);

        let new_agent = test_active_agent("Idle");
        {
            let mut config = new_agent.config.lock().unwrap();
            config.session_id = "agent-1".to_string();
        }
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), new_agent);

        assert!(
            !status_observation_belongs_to_current_agent(
                &state,
                "agent-1",
                &old_status,
                "Idle",
                0,
            )
                .await,
            "late status events from a cleared runtime must not update the replacement agent"
        );
    }

    #[tokio::test]
    async fn stale_status_value_is_not_current_after_a_newer_transition() {
        let state = AppState::new();
        let agent = test_active_agent("Idle");
        let current_status = agent.current_status.clone();
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), agent);

        *current_status.lock().expect("status") = "Processing".to_string();

        assert!(
            !status_observation_belongs_to_current_agent(
                &state,
                "agent-1",
                &current_status,
                "Idle",
                0,
            )
            .await
        );
        assert!(
            status_observation_belongs_to_current_agent(
                &state,
                "agent-1",
                &current_status,
                "Processing",
                0,
            )
            .await
        );
    }

    #[tokio::test]
    async fn telemetry_status_observation_updates_remote_cache_only_for_current_value() {
        let state = AppState::new();
        let agent = test_active_agent("Idle");
        let current_status = agent.current_status.clone();
        state
            .agents
            .lock()
            .await
            .insert("agent-1".to_string(), agent);

        publish_telemetry_status_observation(
            &state,
            &telemetry::TelemetryProviderStatus::current(
                "agent-1",
                0,
                "Idle".to_string(),
                current_status.clone(),
            ),
        )
        .await;
        *current_status.lock().expect("status") = "Processing".to_string();
        publish_telemetry_status_observation(
            &state,
            &telemetry::TelemetryProviderStatus::current(
                "agent-1",
                0,
                "Processing".to_string(),
                current_status.clone(),
            ),
        )
        .await;
        publish_telemetry_status_observation(
            &state,
            &telemetry::TelemetryProviderStatus::current(
                "agent-1",
                0,
                "Idle".to_string(),
                current_status,
            ),
        )
        .await;

        assert_eq!(
            state.remote_agent_status("agent-1").as_deref(),
            Some("Processing")
        );
    }

    #[tokio::test]
    async fn provider_status_events_update_input_readiness_before_drain() {
        let state = AppState::new();
        state
            .interactions
            .start_provider_input_generation("agent-1", ProviderInputReadiness::Booting, None)
            .await;

        record_provider_input_from_status_state(&state, "agent-1", "Action Needed", 1).await;
        record_provider_input_from_status_state(&state, "agent-1", "Idle", 2).await;

        let current = state
            .interactions
            .provider_input_state("agent-1")
            .await
            .unwrap();
        assert_eq!(current.state, ProviderInputReadiness::Ready);
        assert_eq!(current.generation, 1);
        assert_eq!(
            current.ready_evidence,
            Some(ProviderReadyEvidence::ProviderEvent)
        );
    }

    #[tokio::test]
    async fn delayed_startup_idle_observation_cannot_ready_a_later_input_generation() {
        let state = AppState::new();
        let startup = state
            .interactions
            .start_provider_input_generation(
                "agent-1",
                ProviderInputReadiness::Ready,
                Some(ProviderReadyEvidence::PromptDetected),
            )
            .await;
        let later_action = state
            .interactions
            .start_provider_input_generation(
                "agent-1",
                ProviderInputReadiness::ActionRequired,
                None,
            )
            .await;

        record_provider_input_from_status_state_for_generation(
            &state,
            "agent-1",
            "Idle",
            1,
            Some(startup.generation),
        )
        .await;

        assert_eq!(
            state
                .interactions
                .provider_input_state("agent-1")
                .await
                .unwrap(),
            later_action,
            "the delayed startup status is confined to its committed input generation"
        );
    }

    #[test]
    fn worktree_build_env_rejects_unregistered_worktree() {
        let env_lock = crate::utils::wardian_test_env_lock();
        struct CargoOutputs([(&'static str, Option<std::ffi::OsString>); 3]);
        impl Drop for CargoOutputs {
            fn drop(&mut self) {
                for (key, value) in &self.0 {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let previous_outputs = [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
        ]
        .map(|key| (key, std::env::var_os(key)));
        let outputs_guard = CargoOutputs(previous_outputs.clone());
        // Registration rejection applies only when explicit output policy is absent.
        for (key, _) in &previous_outputs {
            std::env::remove_var(key);
        }
        let temp = tempfile::tempdir().expect("temp");
        let source = temp.path().join("Wardian");
        let worktree = temp.path().join("Wardian.wt").join("debugging");
        std::fs::create_dir_all(&source).expect("source");
        std::fs::create_dir_all(&worktree).expect("worktree");
        std::fs::write(source.join("Cargo.toml"), "[workspace]\n").expect("cargo toml");
        for path in [&source, &worktree] {
            crate::commands::git::run_git(&path.to_string_lossy(), &["init", "-q"])
                .expect("fixture repository");
        }
        let config = AgentConfig {
            git_worktree: Some(true),
            git_worktree_source: Some(source.to_string_lossy().to_string()),
            git_worktree_folder: Some(worktree.to_string_lossy().to_string()),
            ..Default::default()
        };

        assert!(worktree_build_env(&config)
            .unwrap_err()
            .contains("not registered"));
        drop(outputs_guard);
        for (key, value) in &previous_outputs {
            assert_eq!(&std::env::var_os(key), value, "must restore {key}");
        }
        drop(temp);
        drop(env_lock);
    }

    #[test]
    fn worktree_build_env_skips_worktrees_without_a_folder() {
        let temp = tempfile::tempdir().expect("temp");
        let source = temp.path().join("Wardian");
        std::fs::create_dir_all(&source).expect("source");
        std::fs::write(source.join("Cargo.toml"), "[workspace]\n").expect("cargo toml");
        let config = AgentConfig {
            git_worktree: Some(true),
            git_worktree_source: Some(source.to_string_lossy().to_string()),
            ..Default::default()
        };

        assert!(worktree_build_env(&config).unwrap().is_empty());
    }

    #[test]
    fn worktree_build_env_skips_non_worktree_agents() {
        let config = AgentConfig {
            folder: "D:/Development/Wardian".to_string(),
            ..Default::default()
        };

        assert!(worktree_build_env(&config).unwrap().is_empty());
    }

    #[test]
    fn worktree_build_env_preserves_explicit_output_before_source_resolution() {
        let config = AgentConfig {
            git_worktree: Some(true),
            git_worktree_source: Some("missing-source".to_string()),
            git_worktree_folder: Some("missing-tree".to_string()),
            ..Default::default()
        };
        assert!(worktree_build_env_with_policy(&config, true)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn older_provider_status_observation_cannot_regress_newer_readiness() {
        let state = AppState::new();
        state
            .interactions
            .start_provider_input_generation("agent-1", ProviderInputReadiness::Booting, None)
            .await;

        record_provider_input_from_status_state(&state, "agent-1", "Idle", 2).await;
        record_provider_input_from_status_state(&state, "agent-1", "Processing...", 1).await;

        let current = state
            .interactions
            .provider_input_state("agent-1")
            .await
            .unwrap();
        assert_eq!(current.state, ProviderInputReadiness::Ready);
        assert_eq!(current.generation, 1);
        assert_eq!(
            current.ready_evidence,
            Some(ProviderReadyEvidence::ProviderEvent)
        );
    }
}

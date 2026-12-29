//! Operator Pause, Resume and exact stop reconciliation.

use super::*;
use crate::manager::roster_io::save_live_state;
use wardian_core::agent_lifecycle_intent::{
    bind_agent_pause_hold, confirm_agent_pause_stop, has_unconfirmed_registered_pause_stop,
    has_verified_pause_runtime, load_pending_dormancy_hold, load_verified_pause_hold,
    record_agent_pause, record_agent_pause_with_vacant_roster, AgentLifecycleRecord, PauseTarget,
};

#[tauri::command]
pub async fn pause_agent(
    session_id: String,
    _state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    // The stop owns the runtime transition once requested. Losing the IPC
    // waiter must not abandon a committed intent or a captured owner.
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        pause_agent_owned(session_id, state.inner(), &app).await
    })
    .await
    .map_err(|error| format!("Pause worker exited: {error}"))?
}

pub(crate) fn host_incarnation() -> [u8; 16] {
    static HOST_INCARNATION: std::sync::OnceLock<[u8; 16]> = std::sync::OnceLock::new();
    *HOST_INCARNATION.get_or_init(|| *uuid::Uuid::new_v4().as_bytes())
}

async fn pause_agent_owned(
    session_id: String,
    state: &AppState,
    app: &AppHandle,
) -> Result<(), String> {
    manager::log_debug(&format!(
        "[WARDIAN] pause_agent called for session: {}",
        session_id
    ));
    // Publish the durable veto before asking for the lease that an older
    // accepted operation may still own. Release the local gate before lease
    // recovery so the stop path keeps the ordinary lease-then-gate order.
    let host_incarnation = host_incarnation();
    let pause = {
        let intent_guard = lock_agent_lifecycle(state, &session_id).await;
        let (observed_target, has_roster_process, stop_unconfirmed) = {
            let agents = state.agents.lock().await;
            let agent = agents
                .get(&session_id)
                .ok_or_else(|| format!("Agent {session_id} not found"))?;
            validate_pause_recovery_binding(agent)?;
            let target = PauseTarget {
                host_incarnation,
                runtime_generation: agent.runtime_generation,
            };
            let stop_unconfirmed = agent
                .current_status
                .lock()
                .map_err(|_| "Agent status is unavailable")?
                .as_str()
                == "Stop unconfirmed";
            (target, agent_has_running_process(agent), stop_unconfirmed)
        };
        let previous =
            load_agent_lifecycle_intent(&session_id).map_err(|error| error.to_string())?;
        if let Some(record) = previous.filter(|record| record.dormant) {
            if !record.pause_stop_confirmed {
                let acquisition = load_pending_dormancy_hold(&session_id, record.revision)
                    .map_err(|error| error.to_string())?
                    .ok_or("Dormancy has no exact recovery acquisition")?;
                let home =
                    crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
                manager::codex_stop::recover_pause_hold(&home, &session_id, &acquisition).await?;
                if load_agent_lifecycle_intent(&session_id)
                    .map_err(|error| error.to_string())?
                    .is_some_and(|latest| {
                        latest.revision == record.revision && latest.pause_stop_confirmed
                    })
                {
                    return publish_confirmed_pause(state, app, &session_id).await;
                }
                if record.pause_target != Some(observed_target)
                    || observed_target.runtime_generation.is_none()
                {
                    return Err("Verify the previous runtime stopped before resuming".into());
                }
                let config = lifecycle_config_for_session(state, &session_id).await?;
                let hold = wardian_core::conversation_lease::load_leases_checked()?
                    .into_iter()
                    .find(|hold| {
                        hold.agent_id == session_id
                            && hold.mode == "uncertain_previous_provider"
                            && hold.acquisition_id == acquisition
                            && hold.provider == config.provider
                            && Some(hold.resume_session.as_str())
                                == config.resume_session.as_deref()
                    })
                    .ok_or("The exact dormancy recovery hold is unavailable")?;
                return retire_quiesced_runtime(
                    state,
                    app,
                    session_id,
                    record,
                    None,
                    intent_guard,
                    Some(hold.owner()),
                )
                .await;
            }
            if stop_unconfirmed {
                return publish_confirmed_pause(state, app, &session_id).await;
            }
            reconcile_confirmed_pause(state, &session_id, record.revision).await?;
        }
        let pending = previous.filter(|record| record.intent == AgentLifecycleIntent::Paused);
        if let Some(record) = pending {
            if has_verified_pause_runtime(&session_id, record.revision)
                .map_err(|error| error.to_string())?
            {
                // A queued worker can still hold its lease after the roster
                // stop has been verified. Join it before publishing Paused.
                drop(intent_guard);
                let _queued_codex_stop = crate::control::join_queued_codex_for_pause(
                    state,
                    &session_id,
                    record.revision,
                )
                .await?;
                await_registered_pause_stops(&session_id, record.revision).await?;
                let _guard = lock_agent_lifecycle(state, &session_id).await;
                return finish_registered_pause_projection(
                    state,
                    app,
                    &session_id,
                    record.revision,
                )
                .await;
            }
            if record.pause_target != Some(observed_target) {
                return Err("The earlier runtime stop is still unconfirmed".to_string());
            }
        }
        if previous.is_some_and(|record| record.intent == AgentLifecycleIntent::Retired) {
            return Err("A retired agent cannot be paused".to_string());
        }
        let vacant_roster = pending.is_none()
            && !has_roster_process
            && !state
                .native_delivery
                .has_owner_outside_registered_dispatch(&session_id)
                .await?;
        let commit_id = session_id.clone();
        let commit_pause = move || {
            // Retain the same admission barrier even if the IPC caller drops.
            let _intent_guard = intent_guard;
            if let Some(record) = pending {
                return Ok(record);
            }
            let revision = previous.map(|record| record.revision);
            if vacant_roster {
                record_agent_pause_with_vacant_roster(&commit_id, revision, observed_target)
            } else {
                record_agent_pause(&commit_id, revision, observed_target)
            }
            .map_err(|error| error.to_string())
        };
        let intent = if let Some(runtime_generation) = observed_target.runtime_generation {
            let (committed, receipt) = tokio::sync::oneshot::channel();
            let quiescence = state
                .terminal_sessions
                .quiesce_runtime_input(&session_id, runtime_generation, None, move || {
                    let intent = commit_pause()
                        .map_err(crate::state::terminal_session::TerminalBrokerError::RuntimeIo)?;
                    let _ = committed.send(intent);
                    Ok(())
                })
                .await
                .map_err(|error| {
                    format!("Could not quiesce the terminal before pausing: {error}")
                })?;
            if quiescence.has_unverified_write {
                manager::log_debug(&format!(
                    "[WARDIAN] Pausing {session_id} with input whose delivery is unconfirmed"
                ));
            }
            receipt
                .await
                .map_err(|_| "Pause did not return its committed intent".to_string())?
        } else {
            commit_pause()?
        };
        let _intent_guard = lock_agent_lifecycle(state, &session_id).await;
        if !load_agent_lifecycle_intent(&session_id)
            .map_err(|error| error.to_string())?
            .is_some_and(|latest| latest.revision == intent.revision)
        {
            return Err("Pause intent changed after quiescence".to_string());
        }
        let status_arc = {
            let mut agents = state.agents.lock().await;
            let agent = agents
                .get_mut(&session_id)
                .ok_or_else(|| format!("Agent {session_id} not found"))?;
            replace_agent_status_incarnation(agent, "Stop unconfirmed")
        };
        manager::publish_agent_status(app, &session_id, &status_arc);
        intent
    };
    // Cancel the exact queued worker after recording intent. It can still
    // own admission or a lease while awaiting its final spawn check.
    let _queued_codex_stop =
        crate::control::join_queued_codex_for_pause(state, &session_id, pause.revision).await?;
    // Admitted dispatch owners observe their durable requests independently.
    // Do not take their leases or keep lifecycle exclusion while they close.
    await_registered_pause_stops(&session_id, pause.revision).await?;
    if has_verified_pause_runtime(&session_id, pause.revision).map_err(|error| error.to_string())? {
        let _guard = lock_agent_lifecycle(state, &session_id).await;
        return finish_registered_pause_projection(state, app, &session_id, pause.revision).await;
    }
    if let Some(target) = pause
        .pause_target
        .filter(|target| target.runtime_generation.is_none())
    {
        let _guard = lock_agent_lifecycle(state, &session_id).await;
        if load_agent_lifecycle_intent(&session_id).map_err(|error| error.to_string())?
            != Some(pause)
        {
            return Err("Pause intent changed before stop confirmation".into());
        }
        let has_roster_process = {
            let agents = state.agents.lock().await;
            let agent = agents
                .get(&session_id)
                .ok_or("Agent is no longer registered")?;
            agent_has_running_process(agent)
        };
        if !has_roster_process && !state.native_delivery.has_agent_owner(&session_id).await? {
            confirm_agent_pause_stop(&session_id, pause.revision, target)
                .map_err(|error| error.to_string())?;
            return finish_registered_pause_projection(state, app, &session_id, pause.revision)
                .await;
        }
    }
    let lifecycle_lease = acquire_pause_lease(state, &session_id).await?;
    let lifecycle_guard = lock_agent_lifecycle(state, &session_id).await;
    retire_quiesced_runtime(
        state,
        app,
        session_id,
        pause,
        Some(lifecycle_lease),
        lifecycle_guard,
        None,
    )
    .await
}

/// Take the conversation lease for a committed Pause.
///
/// The watcher of a runtime that is still starting holds that lease and gives
/// it up only after it sees this Pause. Wait briefly for that handoff. A lease
/// that remains belongs to someone else, so the acquisition refuses it.
pub(crate) async fn acquire_pause_lease(
    state: &AppState,
    session_id: &str,
) -> Result<wardian_core::conversation_lease::PersistedConversationLeaseGuard, String> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline
        && wardian_core::conversation_lease::find_active_conflict(
            &wardian_core::conversation_lease::load_leases_checked()?,
            session_id,
            "",
            &chrono::Utc::now().to_rfc3339(),
        )
        .is_some_and(|lease| lease.mode == "lifecycle_transition")
    {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    acquire_agent_lifecycle_transition_lease_for_session(state, session_id, "pause").await
}

async fn await_registered_pause_stops(session_id: &str, revision: i64) -> Result<(), String> {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while has_unconfirmed_registered_pause_stop(session_id, revision)
            .map_err(|error| error.to_string())?
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| "A registered execution stop is still unconfirmed".to_string())?
}

async fn finish_registered_pause_projection(
    state: &AppState,
    app: &AppHandle,
    session_id: &str,
    revision: i64,
) -> Result<(), String> {
    let status = reconcile_confirmed_pause(state, session_id, revision).await?;
    manager::publish_agent_status(app, session_id, &status);
    let _ = app.emit("agents-updated", ());
    Ok(())
}

/// Stop the owner captured by a durable input veto, preserving its stream and
/// keeping its conversation fenced until the stop proof is committed.
pub(super) async fn retire_quiesced_runtime(
    state: &AppState,
    app: &AppHandle,
    session_id: String,
    pause: AgentLifecycleRecord,
    _lifecycle_lease: Option<wardian_core::conversation_lease::PersistedConversationLeaseGuard>,
    _lifecycle_guard: tokio::sync::OwnedMutexGuard<()>,
    prebound_hold: Option<wardian_core::conversation_lease::ConversationLeaseOwner>,
) -> Result<(), String> {
    let lifecycle_heartbeat = _lifecycle_lease
        .as_ref()
        .map(|lease| LifecycleLeaseHeartbeat::start(lease.owner().clone()));
    let ensure_lease = |heartbeat: &Option<LifecycleLeaseHeartbeat>| {
        heartbeat
            .as_ref()
            .map_or(Ok(()), |heartbeat| heartbeat.ensure_active("pause"))
    };
    ensure_lease(&lifecycle_heartbeat)?;
    if load_agent_lifecycle_intent(&session_id).map_err(|error| error.to_string())? != Some(pause) {
        return Err("Pause intent changed before quiescence".to_string());
    }
    let runtime_generation = {
        let agents = state.agents.lock().await;
        agents
            .get(&session_id)
            .ok_or_else(|| format!("Agent {session_id} not found"))?
            .runtime_generation
    };
    let target = PauseTarget {
        host_incarnation: host_incarnation(),
        runtime_generation,
    };
    if pause.pause_target != Some(target) {
        return Err("Runtime owner changed before pause".to_string());
    }

    let codex_owner = {
        let agents = state.agents.lock().await;
        let agent = agents
            .get(&session_id)
            .ok_or_else(|| format!("Agent {session_id} not found"))?;
        let codex_owner = agent.config.lock().unwrap().provider == "codex";
        codex_owner
    };
    let bind_previous_owner = |agent: &ActiveAgent| {
        if agent.runtime_generation != runtime_generation {
            return Err("Runtime owner changed before pause".to_string());
        }
        if let Some(hold) = &prebound_hold {
            return Ok(Some(hold.clone()));
        }
        validate_pause_recovery_binding(agent)?;
        let lease = _lifecycle_lease
            .as_ref()
            .ok_or("Retirement has no lifecycle owner")?;
        let hold = hold_previous_provider_before_rotation(agent, lease)?;
        if let Some(hold) = &hold {
            if let Err(error) =
                bind_agent_pause_hold(&session_id, pause.revision, &hold.acquisition_id)
            {
                release_previous_hold_after_restored_clear(Some(hold), true)?;
                return Err(error.to_string());
            }
        }
        Ok(hold)
    };
    let native_stop = stop_native_owner_with_pause_confirmation(
        state,
        &session_id,
        false,
        Some((pause.revision, target)),
        &bind_previous_owner,
    )
    .await?;
    let mut roster = lock_agent_roster_for_best_effort_save(state).await;
    let (mut termination, prior_hold) = {
        let Some(agent) = roster.agents.get_mut(&session_id) else {
            return Err(format!("Agent {} not found", session_id));
        };

        ensure_lease(&lifecycle_heartbeat)?;
        let hold = if codex_owner {
            None
        } else {
            bind_previous_owner(agent)?
        };
        let termination = take_agent_runtime_for_termination(agent);
        {
            let mut config = agent.config.lock().unwrap();
            config.is_off = true;
        }

        (termination, hold)
    };
    let (_lifecycle_guard, _lifecycle_lease, lifecycle_heartbeat) = roster
        .save((_lifecycle_guard, _lifecycle_lease, lifecycle_heartbeat))
        .await?;

    if let Some(runtime_generation) = termination.runtime_generation {
        ensure_lease(&lifecycle_heartbeat)?;
        if let Err(error) = state
            .terminal_sessions
            .pause_runtime(&session_id, runtime_generation)
            .await
        {
            manager::log_debug(&format!(
                "[WARDIAN] terminal broker pause failed for {session_id}: {error}"
            ));
        }
    }

    ensure_lease(&lifecycle_heartbeat)?;
    let stopped = manager::terminate_rotated_agent_process_with_evidence(
        &mut termination,
        prior_hold.as_ref(),
        || {
            confirm_agent_pause_stop(&session_id, pause.revision, target)
                .map_err(|error| error.to_string())
        },
    )
    .await?;

    let _lifecycle_context = save_live_state(
        state,
        (_lifecycle_guard, _lifecycle_lease, lifecycle_heartbeat),
    )
    .await?;

    if stopped == manager::RuntimeStopEvidence::Unverified
        || native_stop == manager::RuntimeStopEvidence::Unverified
    {
        let _ = app.emit("agents-updated", ());
        return Err("The earlier runtime stop is still unconfirmed".to_string());
    }
    confirm_agent_pause_stop(&session_id, pause.revision, target)
        .map_err(|error| error.to_string())?;
    publish_confirmed_pause(state, app, &session_id).await?;
    Ok(())
}

/// Finish the exact hold release for an already verified Pause. The caller
/// holds the lifecycle gate through retry, roster persistence, and publication.
pub(crate) async fn reconcile_confirmed_pause(
    state: &AppState,
    session_id: &str,
    revision: i64,
) -> Result<Arc<std::sync::Mutex<String>>, String> {
    let intent = load_agent_lifecycle_intent(session_id).map_err(|error| error.to_string())?;
    if !intent.is_some_and(|record| record.revision == revision && record.pause_stop_confirmed) {
        return Err("Pause confirmation changed before recovery".to_string());
    }
    let acquisition_id =
        load_verified_pause_hold(session_id, revision).map_err(|error| error.to_string())?;
    if let Some(acquisition_id) = acquisition_id {
        let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
        manager::codex_stop::recover_pause_hold(&home, session_id, &acquisition_id).await?;
        if wardian_core::conversation_lease::load_leases_checked()?
            .iter()
            .any(|lease| lease.agent_id == session_id && lease.acquisition_id == acquisition_id)
        {
            return Err(
                "The verified runtime hold still needs to be released before resuming".to_string(),
            );
        }
    }
    let status = confirmed_retirement_status(session_id)?;
    let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
    let mut roster = lock_agent_roster_for_save(state).await?;
    let mut stopped = {
        let agent = roster
            .agents
            .get(session_id)
            .ok_or_else(|| format!("Agent {session_id} not found"))?;
        if agent_has_running_process(agent) {
            return Err("A runtime still owns this agent".into());
        }
        agent
            .config
            .lock()
            .map_err(|_| "Agent configuration lock poisoned")?
            .clone()
    };
    stopped.is_off = true;
    let snapshot =
        state_snapshot_with_replacement(&roster.agents, &roster.order, session_id, &stopped)?;
    let barrier = roster
        .barrier
        .take()
        .ok_or("The roster write requires durable admission")?;
    drop(roster);
    let _barrier = manager::roster_io::write_snapshot_strict_owned(barrier, home, snapshot).await?;
    let mut agents = state.agents.lock().await;
    let agent = agents
        .get_mut(session_id)
        .ok_or_else(|| format!("Agent {session_id} not found"))?;
    agent
        .config
        .lock()
        .map_err(|_| "Agent configuration lock poisoned")?
        .is_off = true;
    Ok(replace_agent_status_incarnation(agent, status))
}

/// Project verified closure while the caller still holds lifecycle exclusion.
pub(crate) async fn publish_confirmed_pause(
    state: &AppState,
    app: &AppHandle,
    session_id: &str,
) -> Result<(), String> {
    let record = load_agent_lifecycle_intent(session_id)
        .map_err(|error| error.to_string())?
        .filter(|record| record.pause_stop_confirmed)
        .ok_or("Runtime stop remains unconfirmed")?;
    let status_arc = project_confirmed_pause(state, session_id, record).await?;
    manager::publish_agent_status(app, session_id, &status_arc);
    let _ = app.emit("agents-updated", ());
    Ok(())
}

/// Reconcile one verified stop while the caller holds lifecycle exclusion.
pub(crate) async fn project_confirmed_pause(
    state: &AppState,
    session_id: &str,
    record: AgentLifecycleRecord,
) -> Result<Arc<std::sync::Mutex<String>>, String> {
    if record.dormant {
        return reconcile_confirmed_pause(state, session_id, record.revision).await;
    }
    let mut agents = state.agents.lock().await;
    let agent = agents
        .get_mut(session_id)
        .ok_or_else(|| format!("Agent {session_id} not found"))?;
    Ok(replace_agent_status_incarnation(agent, "Paused"))
}

fn confirmed_retirement_status(session_id: &str) -> Result<&'static str, String> {
    let record = load_agent_lifecycle_intent(session_id)
        .map_err(|error| error.to_string())?
        .filter(|record| record.pause_stop_confirmed)
        .ok_or("Runtime stop remains unconfirmed")?;
    Ok(if record.dormant { "Dormant" } else { "Paused" })
}

#[tauri::command]
pub async fn resume_agent(
    session_id: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    manager::log_debug(&format!(
        "[WARDIAN] resume_agent called for session: {}",
        session_id
    ));
    let lifecycle_lease =
        acquire_agent_lifecycle_transition_lease_for_session(&state, &session_id, "resume").await?;
    let mut lifecycle_heartbeat = LifecycleLeaseHeartbeat::start(lifecycle_lease.owner().clone());
    let _lifecycle_guard = lock_agent_lifecycle(&state, &session_id).await;
    lifecycle_heartbeat.ensure_active("resume")?;
    let initial_config = lifecycle_config_for_session(&state, &session_id).await?;
    let previous_intent =
        load_agent_lifecycle_intent(&session_id).map_err(|error| error.to_string())?;
    let dormant_revision = previous_intent
        .filter(|record| record.dormant)
        .map(|record| record.revision);
    if let Some(previous) = previous_intent {
        if previous.intent == AgentLifecycleIntent::Retired {
            return Err("A retired agent cannot be resumed".to_string());
        }
        if (previous.intent == AgentLifecycleIntent::Paused || previous.dormant)
            && !previous.pause_stop_confirmed
        {
            return Err("Verify the previous runtime stopped before resuming".to_string());
        }
        if previous.dormant {
            dormancy::check_restore_binding(&initial_config, previous.revision)?;
            reconcile_confirmed_pause(&state, &session_id, previous.revision).await?;
        }
    }
    let starts_fresh = !previous_intent.is_some_and(|record| record.dormant)
        && resolved_session_persistence(&initial_config) == AgentSessionPersistence::Fresh;
    let codex_stops_before_preflight = starts_fresh && initial_config.provider == "codex";
    if codex_stops_before_preflight {
        stop_native_owner_with_before_capture(&state, &session_id, false, |agent| {
            hold_previous_provider_before_rotation(agent, &lifecycle_lease)
        })
        .await?;
    } else {
        stop_native_owner(&state, &session_id, false).await?;
    }
    let snapshot = {
        let agents = state.agents.lock().await;
        let agent = agents
            .get(&session_id)
            .ok_or_else(|| format!("Agent {} not found", session_id))?;
        capture_resume_runtime_snapshot(agent)
    };
    lifecycle_heartbeat.ensure_active("resume")?;

    // Detach the paused runtime's status incarnation before a new provider is
    // spawned. A late event from the old PTY must not become current while the
    // replacement is bootstrapping.
    let staged_status_arc = {
        let mut agents = state.agents.lock().await;
        let agent = agents
            .get_mut(&session_id)
            .ok_or_else(|| format!("Agent {} not found", session_id))?;
        lifecycle_heartbeat.ensure_active("resume")?;
        replace_agent_status_incarnation(agent, "Processing...")
    };
    manager::publish_agent_status(&app, &session_id, &staged_status_arc);

    let status_before_resume = snapshot.current_status.clone();
    let mut config = snapshot.config.clone();
    let fresh_pending_boundary =
        if starts_fresh {
            crate::commands::chat::archive_agent_chat_events_until_stable_for_lifecycle(
                &state,
                &session_id,
            )
            .await
            .map_err(|error| {
                format!("Failed to acquire the closing provider log before fresh resume: {error}")
            })?;
            let snapshot =
                match crate::commands::chat::agent_archive_capture_snapshot(&state, &session_id)
                    .await
                {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        restore_agent_status_after_failed_runtime_start(
                            &state,
                            &app,
                            &session_id,
                            &status_before_resume,
                        )
                        .await;
                        return Err(format!(
                    "Failed to capture the closing conversation before fresh resume: {error}"
                ));
                    }
                };
            let pending = match prepare_conversation_boundary(snapshot) {
                Ok(pending) => pending,
                Err(error) => {
                    restore_agent_status_after_failed_runtime_start(
                        &state,
                        &app,
                        &session_id,
                        &status_before_resume,
                    )
                    .await;
                    return Err(format!(
                        "Failed to prepare the closing conversation before fresh resume: {error}"
                    ));
                }
            };
            if let Err(error) = stage_conversation_boundary(&state, &pending) {
                restore_agent_status_after_failed_runtime_start(
                    &state,
                    &app,
                    &session_id,
                    &status_before_resume,
                )
                .await;
                return Err(format!(
                    "Failed to stage the closing conversation before fresh resume: {error}"
                ));
            }
            Some(pending)
        } else {
            None
        };
    let persistence_override = config.session_persistence;
    config.session_persistence = if starts_fresh {
        AgentSessionPersistenceOverride::Fresh
    } else {
        AgentSessionPersistenceOverride::Resume
    };
    if let Err(error) = prepare_resume_config_for_runtime(&mut config, snapshot.query_count) {
        restore_agent_status_after_failed_runtime_start(
            &state,
            &app,
            &session_id,
            &status_before_resume,
        )
        .await;
        return Err(error);
    }
    config.session_persistence = persistence_override;
    if let Err(error) = prepare_provider_owned_fresh_identity(&mut config).await {
        restore_agent_status_after_failed_runtime_start(
            &state,
            &app,
            &session_id,
            &status_before_resume,
        )
        .await;
        return Err(error);
    }
    let pending = PendingRuntime::prepare(&config, &state.terminal_sessions)?;
    lifecycle_heartbeat.ensure_active("resume")?;
    let (mut old_runtime, previous_hold_owner) = {
        let mut agents = state.agents.lock().await;
        let agent = agents
            .get_mut(&session_id)
            .ok_or_else(|| format!("Agent {} not found", session_id))?;
        let previous_hold_owner = if starts_fresh && !codex_stops_before_preflight {
            hold_previous_provider_before_rotation(agent, &lifecycle_lease)?
        } else {
            None
        };
        (
            take_agent_runtime_for_termination(agent),
            previous_hold_owner,
        )
    };
    if let Some(runtime_generation) = old_runtime.runtime_generation {
        if let Err(error) = state
            .terminal_sessions
            .terminate_and_remove_runtime(&session_id, runtime_generation)
            .await
        {
            manager::log_debug(&format!(
                "[WARDIAN] old terminal runtime already unavailable during resume {session_id}: {error}"
            ));
        }
    }
    manager::terminate_rotated_agent_process(&mut old_runtime, previous_hold_owner.as_ref())
        .await?;
    if dormant_revision.is_none() {
        let activated = advance_agent_lifecycle_intent(
            &session_id,
            previous_intent.map(|record| record.revision),
            AgentLifecycleIntent::Active,
        )
        .map_err(|error| error.to_string());
        if let Err(error) = activated {
            restore_agent_status_after_failed_runtime_start(&state, &app, &session_id, "Error")
                .await;
            return Err(error);
        }
    }
    let mut publication_disposition = manager::SpawnPublicationDisposition::new();
    let unpublished_failure = publication_disposition.failure_signal();
    let mut new_active = match spawn_replacement_under_lifecycle_lease(
        app.clone(),
        config.clone(),
        !starts_fresh,
        (!starts_fresh)
            .then_some(snapshot.init_timestamp.clone())
            .flatten(),
        ReplacementSpawnLease {
            lease: lifecycle_lease,
            unpublished_failure: unpublished_failure.clone(),
        },
        &mut lifecycle_heartbeat,
        "resume",
    )
    .await
    {
        Ok(active) => pending.attach(active),
        Err(error) => {
            restore_agent_status_after_failed_runtime_start(&state, &app, &session_id, "Error")
                .await;
            return Err(error);
        }
    };
    if let Err(error) = lifecycle_heartbeat.ensure_active("resume") {
        let error = new_active.stop_after_failure(error).await;
        let error = retain_uncertain_replacement_until_expiry(&unpublished_failure, error);
        restore_agent_status_after_failed_runtime_start(&state, &app, &session_id, "Error").await;
        return Err(error);
    }
    restore_runtime_state_after_resume(&mut new_active, &snapshot, starts_fresh);
    promote_fresh_provider_session_after_resume(&config.provider, &mut new_active);
    let new_config = new_active.config.lock().unwrap().clone();
    let new_created_at = new_active.init_timestamp.lock().unwrap().clone();
    let new_status_arc = new_active.current_status.clone();
    let (pending_new_active, commit_result) = new_active
        .commit_after_roster_admission(
            agent_lifecycle::PendingRuntimeAdmissionContext::new(
                (&state, &app, &session_id),
                (&lifecycle_heartbeat, &unpublished_failure),
                "resume",
            ),
            |pending, agents, order, barrier| {
                commit_resume_replacement(
                    &state,
                    agents,
                    order,
                    &session_id,
                    pending.slot(),
                    &snapshot.config,
                    snapshot.init_timestamp.as_deref(),
                    &new_config,
                    new_created_at.as_deref(),
                    starts_fresh,
                    fresh_pending_boundary.as_ref(),
                    dormant_revision,
                    barrier,
                )
            },
        )
        .await?;
    let (mut old_agent, session_close_context, replacement_journal) = commit_result;
    publication_disposition.commit();
    manager::publish_agent_status(&app, &session_id, &new_status_arc);

    manager::terminate_rotated_agent_process(&mut old_agent, None).await?;

    let _ = app.emit(
        "agent-terminal-cleared",
        terminal_cleared_payload(&session_id),
    );
    let _ = app.emit("agents-updated", ());
    let _ = app.emit(
        "agent-pty-output-ready",
        terminal_cleared_payload(&session_id),
    );
    if let Some(context) = session_close_context {
        if let Err(error) =
            crate::automation::session_close::invoke_matching(app.clone(), context).await
        {
            return Err(format!(
                "The agent resumed, but its session-close automation was not durably accepted: {error}"
            ));
        }
    }
    if let Err(error) = replacement_journal.complete() {
        manager::log_debug(&format!(
            "[WARDIAN] resume journal cleanup deferred for {session_id}: {error}"
        ));
    }
    drop(pending_new_active);
    Ok(())
}

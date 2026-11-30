//! Reconcile historical Codex attachments without starting a provider.
use super::{
    evidence_unavailable, native_unverified, persisted_roster, saved_unverified,
    verify_saved_registration,
};
use crate::state::{terminal_session::TerminalBrokerError, AppState};
use crate::utils::codex_home;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use wardian_core::agent_replacement::AgentRosterBarrier;
use wardian_core::agent_spawn::recovery::{self, saved, Admission, Blocker, Finalized, Request};
use wardian_core::models::{AgentConfig, TerminalRuntimeState};

const ROLLOUT_ENTRY_BUDGET: usize = 100_000;

/// The app has exclusive control ownership and has yet to admit restore or
/// any control commands. Keep the saved roster stable until the audit commits.
pub(crate) fn reconcile_before_restore() -> Result<(), Blocker> {
    let requests = saved::startup_requests()?;
    if requests.is_empty() {
        return Ok(());
    }
    let home = crate::utils::fs::get_wardian_home().ok_or_else(evidence_unavailable)?;
    let roster = wardian_core::agent_replacement::acquire_agent_roster_barrier(false)
        .map_err(|_| evidence_unavailable())?
        .ok_or_else(evidence_unavailable)?;
    let configs = persisted_roster().map_err(|_| saved_unverified())?;
    let mut budget = ROLLOUT_ENTRY_BUDGET;
    for request in requests {
        if budget == 0 {
            break;
        }
        let result = (|| {
            let Admission::NeedsRegistrationProof(plan) = recovery::admit_recovery(&request)?
            else {
                return Ok(());
            };
            let config = select_config(&configs, &plan.operation.agent_id)?;
            finalize(&home, &roster, &request, config, &mut budget).map(drop)
        })();
        if let Err(error) = result {
            crate::manager::log_debug(&format!(
                "[WARDIAN] saved Codex spawn registration retained: {}",
                error.code
            ));
        }
    }
    Ok(())
}

pub(super) async fn runtime_is_off(state: &AppState, id: &str) -> bool {
    state.agents.lock().await.get(id).is_none_or(|agent| {
        agent.child_process.is_none()
            && agent.process_id.is_none()
            && agent.runtime_generation.is_none()
            && agent
                .current_status
                .lock()
                .is_ok_and(|status| status.as_str() == "Off")
    })
}

pub(super) async fn recover_off(
    state: &AppState,
    request: Request,
    configs: Vec<AgentConfig>,
    id: &str,
    lifecycle: tokio::sync::OwnedMutexGuard<()>,
    roster: AgentRosterBarrier,
) -> Result<Finalized, Blocker> {
    let config = select_config(&configs, id)?.clone();
    let native_id = config
        .resume_session
        .as_deref()
        .ok_or_else(saved_unverified)?;
    {
        let agents = state.agents.lock().await;
        for (key, active) in agents.iter() {
            let other = active.config.lock().map_err(|_| evidence_unavailable())?;
            if key == id {
                if super::serialized_config(&other)? != super::serialized_config(&config)? {
                    return Err(saved_unverified());
                }
            } else if other.session_id == id
                || other
                    .session_name
                    .eq_ignore_ascii_case(&config.session_name)
                || super::owns_native(&other, native_id)
            {
                return Err(super::agent_occupied());
            }
        }
    }
    if state
        .native_delivery
        .has_agent_owner(id)
        .await
        .map_err(|_| evidence_unavailable())?
    {
        return Err(native_unverified());
    }
    match state.terminal_sessions.broker_state(id).await {
        Err(TerminalBrokerError::SessionNotFound) => {}
        Ok(terminal) if terminal.runtime_state != TerminalRuntimeState::Live => {}
        _ => return Err(native_unverified()),
    }
    let home = crate::utils::fs::get_wardian_home().ok_or_else(evidence_unavailable)?;
    let (result, config, _lifecycle, _roster) = tokio::task::spawn_blocking(move || {
        let mut budget = ROLLOUT_ENTRY_BUDGET;
        let result = finalize(&home, &roster, &request, &config, &mut budget);
        (result, config, lifecycle, roster)
    })
    .await
    .map_err(|_| evidence_unavailable())?;
    let receipt = result?;

    // A previous restore pass skipped this identity. Reintroduce its saved
    // configuration as Off so the ordinary resume command can address it.
    let mut agents = state.agents.lock().await;
    let mut order = state.agent_order.lock().await;
    agents.entry(id.to_owned()).or_insert_with(|| {
        crate::restored_agent_without_process(config, "Off", String::new(), None, None)
    });
    if !order.iter().any(|entry| entry == id) {
        order.push(id.to_owned());
    }
    Ok(receipt)
}

fn select_config<'a>(configs: &'a [AgentConfig], id: &str) -> Result<&'a AgentConfig, Blocker> {
    let config = configs
        .iter()
        .find(|entry| entry.session_id == id)
        .ok_or_else(saved_unverified)?;
    let native_id = config
        .resume_session
        .as_deref()
        .ok_or_else(saved_unverified)?;
    verify_saved_registration(configs, config, native_id)?;
    Ok(config)
}

fn finalize(
    home: &Path,
    roster: &AgentRosterBarrier,
    request: &Request,
    config: &AgentConfig,
    budget: &mut usize,
) -> Result<Finalized, Blocker> {
    if roster
        .has_pending_replacement_for(&config.session_id)
        .map_err(|_| evidence_unavailable())?
    {
        return Err(Blocker::new(
            "spawn_recovery_replacement_pending",
            "A replacement journal still owns this agent.",
        ));
    }
    let plan = saved::plan(request, config)?;
    let native = config
        .resume_session
        .as_deref()
        .ok_or_else(saved_unverified)?;
    let _preparation = codex_home::acquire_preparation(home, &config.session_id)
        .map_err(|_| rollout_unverified())?;
    let upstream = super::abandon::captured_upstream(home, &plan.launch_context)
        .map_err(|_| rollout_unverified())?;
    let profile = codex_home::resolve_prepared_profile(home, &config.session_id)
        .map_err(|_| rollout_unverified())?
        .ok_or_else(rollout_unverified)?;
    crate::utils::fs::validate_codex_upstream_projection(&upstream, &profile)
        .map_err(|_| rollout_unverified())?;
    if !super::abandon::find_qualified_rollout(&profile, &upstream, native, budget, |file| {
        plan.completed_turn_window
            .is_none_or(|window| completed_turn(file, window).unwrap_or(false))
    })
    .map_err(|_| rollout_unverified())?
    {
        return Err(rollout_unverified());
    }
    saved::finalize(request, config, &plan)
}

fn completed_turn(mut file: File, (outcome, withdrawn): (i64, i64)) -> std::io::Result<bool> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Event<'a> {
        timestamp: &'a str,
        #[serde(rename = "type")]
        kind: &'a str,
        #[serde(borrow)]
        payload: Payload<'a>,
    }

    #[derive(Deserialize)]
    struct Payload<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        turn_id: &'a str,
    }

    const TAIL_BYTES: u64 = 2 * 1024 * 1024;
    let start = file.metadata()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail)?;
    Ok(tail
        .split_inclusive(|byte| *byte == b'\n')
        .skip(usize::from(start != 0))
        .filter(|line| line.ends_with(b"\n"))
        .any(|line| {
            serde_json::from_slice::<Event<'_>>(line).is_ok_and(|event| {
                event.kind == "event_msg"
                    && event.payload.kind == "task_complete"
                    && !event.payload.turn_id.is_empty()
                    && chrono::DateTime::parse_from_rfc3339(event.timestamp).is_ok_and(
                        |timestamp| {
                            let observed = timestamp.timestamp_millis();
                            observed > outcome && observed <= withdrawn
                        },
                    )
            })
        }))
}

fn rollout_unverified() -> Blocker {
    Blocker::new(
        "spawn_recovery_saved_rollout_unverified",
        "The exact Codex session rollout could not be verified in its original projection.",
    )
}

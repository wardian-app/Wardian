use super::persisted_roster;
use crate::commands::agent::{self, PreparedAgentSpawn, RecoveryBootstrap};
use crate::state::AppState;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use wardian_core::agent_spawn::recovery::{
    self, Admission, Blocker, Finalized, LaunchAccepted, RegistrationEvidence, Request,
};
use wardian_core::models::{AgentConfig, TerminalRuntimeState};

pub(crate) mod abandon;
pub(crate) mod bootstrap;
pub(crate) mod saved;

#[cfg(test)]
mod tests;

/// Admit through the current app owner so the exact registered incarnation
/// stays pinned through the metadata commit.
pub(crate) async fn recover(state: &AppState, request: Request) -> Result<Finalized, Blocker> {
    let expected = request.clone();
    let admission = tokio::task::spawn_blocking(move || recovery::admit_recovery(&expected))
        .await
        .map_err(|_| evidence_unavailable())??;
    let plan = match admission {
        Admission::Committed(receipt) => return Ok(receipt),
        Admission::NeedsRegistrationProof(plan) => plan,
    };
    let agent_id = &plan.operation.agent_id;
    let native_id = plan
        .provider_session_id
        .as_deref()
        .ok_or_else(native_unverified)?;
    let lifecycle = state.lock_agent_lifecycle(agent_id).await;
    let expected = request.clone();
    if let Some(receipt) =
        tokio::task::spawn_blocking(move || recovery::committed_receipt(&expected))
            .await
            .map_err(|_| evidence_unavailable())??
    {
        return Ok(receipt);
    }
    if !state.agent_roster_restored.load(Ordering::Acquire) {
        return Err(Blocker::new(
            "spawn_recovery_roster_unavailable",
            "The current app has not completed roster restoration.",
        ));
    }
    let roster = crate::manager::roster_io::acquire_roster_barrier()
        .await
        .map_err(|_| evidence_unavailable())?;
    let checked_agent_id = agent_id.clone();
    let (roster, saved) = tokio::task::spawn_blocking(move || {
        let pending = roster
            .has_pending_replacement_for(&checked_agent_id)
            .map_err(|_| evidence_unavailable())?;
        if pending {
            return Err(Blocker::new(
                "spawn_recovery_replacement_pending",
                "A replacement journal still owns this agent.",
            ));
        }
        let saved = persisted_roster().map_err(|_| saved_unverified())?;
        Ok((roster, saved))
    })
    .await
    .map_err(|_| evidence_unavailable())??;
    if plan.operation.error_code.as_deref() == Some("launch_outcome_unconfirmed")
        && saved::runtime_is_off(state, agent_id).await
    {
        return saved::recover_off(state, request, saved, agent_id, lifecycle, roster).await;
    }
    let (config, runtime) = live_registration(state, agent_id, native_id).await?;
    if config.model.as_deref() != Some(&request.expected_model) {
        return Err(Blocker::new(
            "spawn_recovery_model_mismatch",
            "The live configuration does not have the expected model.",
        ));
    }
    verify_saved_registration(&saved, &config, native_id)?;
    let terminal = state
        .terminal_sessions
        .broker_state(agent_id)
        .await
        .map_err(|_| native_unverified())?;
    if terminal.session_id != *agent_id
        || terminal.runtime_generation != runtime
        || terminal.runtime_state != TerminalRuntimeState::Live
    {
        return Err(native_unverified());
    }
    let (owner, client, provider_generation) = state
        .native_delivery
        .lock_codex_registration_for_recovery(agent_id, runtime, native_id, &request.expected_model)
        .await
        .ok_or_else(native_unverified)?;
    let (current, current_runtime) = live_registration(state, agent_id, native_id).await?;
    if serialized_config(&current)? != serialized_config(&config)? || current_runtime != runtime {
        return Err(native_unverified());
    }
    let native_id = native_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let (_lifecycle, _roster, _owner) = (lifecycle, roster, owner);
        recovery::finalize_registered(
            &request,
            &plan,
            &RegistrationEvidence {
                config,
                terminal_generation: runtime,
                provider_generation,
            },
            || client.recovery_thread_is_idle(&native_id),
        )
    })
    .await
    .map_err(|_| evidence_unavailable())?
}

/// An exact committed acceptance is an observer result. It never authorizes
/// another worker, even when all worker slots are occupied.
pub(super) async fn replay_or_admit_launch(
    slots: Arc<Semaphore>,
    request: Request,
    admit: impl AsyncFnOnce(OwnedSemaphorePermit, Request) -> Result<LaunchAccepted, Blocker>,
) -> Result<LaunchAccepted, Blocker> {
    if let Some(receipt) = committed_launch_receipt(&request).await? {
        return Ok(receipt);
    }
    let admission = match slots.try_acquire_owned() {
        Ok(permit) => admit(permit, request.clone()).await,
        Err(_) => Err(Blocker::new(
            "spawn_recovery_worker_unavailable",
            "A durable spawn worker is not available.",
        )),
    };
    match admission {
        Ok(receipt) => Ok(receipt),
        // An identical concurrent caller can commit after the first lookup.
        Err(error) => committed_launch_receipt(&request).await?.ok_or(error),
    }
}

async fn committed_launch_receipt(request: &Request) -> Result<Option<LaunchAccepted>, Blocker> {
    let request = request.clone();
    tokio::task::spawn_blocking(move || recovery::committed_launch_receipt(&request))
        .await
        .map_err(|_| evidence_unavailable())?
}

/// Authorize only a vacant witnessed identity. The worker inherits the same
/// lease and both local barriers through its first materialization.
pub(super) async fn admit_launch(
    state: &AppState,
    request: Request,
) -> Result<(LaunchAccepted, PreparedAgentSpawn, RecoveryBootstrap), Blocker> {
    admit_launch_with(state, request, |agent_id, native_id, pid, authorities| {
        use crate::utils::process::{check_codex_process_absence_in_homes, CodexProcessEvidence};
        check_codex_process_absence_in_homes(
            agent_id,
            Some(native_id),
            pid,
            &[
                authorities.profile.as_path(),
                authorities.upstream.path.as_path(),
            ],
            !authorities.upstream.explicit,
        )
        .map_err(|error| match error {
            CodexProcessEvidence::Present => agent_occupied(),
            CodexProcessEvidence::Unavailable => evidence_unavailable(),
        })
    })
    .await
}

async fn admit_launch_with(
    state: &AppState,
    request: Request,
    verify_absence: impl FnOnce(&str, &str, Option<u32>, &bootstrap::Authorities) -> Result<(), Blocker>
        + Send
        + 'static,
) -> Result<(LaunchAccepted, PreparedAgentSpawn, RecoveryBootstrap), Blocker> {
    let expected = request.clone();
    let plan = tokio::task::spawn_blocking(move || recovery::plan_launch(&expected))
        .await
        .map_err(|_| evidence_unavailable())??;
    let agent_id = &plan.plan.operation.agent_id;
    let name = &plan.plan.operation.agent_name;
    let bootstrap_native = plan
        .bootstrap
        .as_ref()
        .map(|proof| proof.artifact.native_id.as_str());
    if !state.agent_roster_restored.load(Ordering::Acquire) {
        return Err(Blocker::new(
            "spawn_recovery_roster_unavailable",
            "The current app has not completed roster restoration.",
        ));
    }
    let lifecycle = state.lock_agent_lifecycle(agent_id).await;
    let roster = crate::manager::roster_io::acquire_roster_barrier()
        .await
        .map_err(|_| evidence_unavailable())?;
    {
        let agents = state.agents.lock().await;
        if agents.contains_key(agent_id) || state.agent_order.lock().await.contains(agent_id) {
            return Err(agent_occupied());
        }
        for other in agents.values() {
            let config = other.config.lock().map_err(|_| evidence_unavailable())?;
            if config.session_id == *agent_id
                || config.session_name.eq_ignore_ascii_case(name)
                || bootstrap_native.is_some_and(|native| owns_native(&config, native))
            {
                return Err(agent_occupied());
            }
        }
    }
    if state
        .native_delivery
        .has_agent_owner(agent_id)
        .await
        .map_err(|_| evidence_unavailable())?
    {
        return Err(agent_occupied());
    }
    match state.terminal_sessions.broker_state(agent_id).await {
        Err(crate::state::terminal_session::TerminalBrokerError::SessionNotFound) => {}
        Ok(_) => return Err(agent_occupied()),
        Err(_) => return Err(evidence_unavailable()),
    }
    let (reply, prepared, lease, roster, lifecycle, original_placeholder) =
        tokio::task::spawn_blocking(move || {
            let operation = &plan.plan.operation;
            let agent_id = &operation.agent_id;
            if roster
                .has_pending_replacement_for(agent_id)
                .map_err(|_| evidence_unavailable())?
            {
                return Err(Blocker::new(
                    "spawn_recovery_replacement_pending",
                    "A replacement journal still owns this agent.",
                ));
            }
            let saved = persisted_roster().map_err(|_| saved_unverified())?;
            let home = crate::utils::fs::get_wardian_home().ok_or_else(evidence_unavailable)?;
            let native = plan
                .bootstrap
                .as_ref()
                .map(|proof| proof.artifact.native_id.as_str());
            if let Some(native) = native {
                if crate::manager::codex_stop::has_retained_stop(&home, agent_id)
                    .map_err(|_| evidence_unavailable())?
                    || saved.iter().any(|config| {
                        config.session_id != *agent_id
                            && (config
                                .session_name
                                .eq_ignore_ascii_case(&operation.agent_name)
                                || owns_native(config, native))
                    })
                {
                    return Err(agent_occupied());
                }
            } else {
                if saved.iter().any(|config| {
                    config.session_id == *agent_id
                        || config
                            .session_name
                            .eq_ignore_ascii_case(&operation.agent_name)
                }) {
                    return Err(agent_occupied());
                }
                match std::fs::symlink_metadata(home.join("agents").join(agent_id)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Ok(_) => return Err(agent_occupied()),
                    Err(_) => return Err(evidence_unavailable()),
                }
            }
            let lease = agent::acquire_agent_lifecycle_transition_lease_for_identity(
                agent_id,
                &operation.agent_name,
                "codex",
                native.unwrap_or(""),
                "spawn-recovery",
            )
            .map_err(|_| {
                Blocker::new(
                    "spawn_recovery_lease_conflict",
                    "The exact conversation lease could not be acquired.",
                )
            })?;
            if native.is_none()
                && !crate::utils::process::find_wardian_provider_process_candidates(
                    agent_id,
                    "codex",
                    Some(std::process::id()),
                )
                .is_empty()
            {
                return Err(agent_occupied());
            }
            let prepared =
                agent::prepare_recovery_launch(&plan, &request.expected_model).map_err(|_| {
                    Blocker::new(
                        "spawn_recovery_preparation_changed",
                        "The captured Codex launch inputs could not be verified.",
                    )
                })?;
            if let Some(proof) = &plan.bootstrap {
                let mut placeholders = saved.iter().filter(|config| config.session_id == *agent_id);
                let placeholder = placeholders.next();
                if placeholder.is_some() && proof.saved_summary.is_none() {
                    return Err(saved_unverified());
                }
                if let Some(config) = placeholder {
                    let mut expected = prepared.config.clone();
                    expected.system_include_directories =
                        Some(crate::utils::fs::resolve_system_include_directories(
                            &expected.agent_class,
                            agent_id,
                        ));
                    if placeholders.next().is_some()
                        || serialized_config(config)? != serialized_config(&expected)?
                    {
                        return Err(saved_unverified());
                    }
                }
                let _preparation = crate::utils::codex_home::acquire_preparation(&home, agent_id)
                    .map_err(|_| evidence_unavailable())?;
                let authorities =
                    bootstrap::Authorities::resolve(&home, agent_id, &plan.launch_context_json)?;
                verify_absence(
                    agent_id,
                    &proof.artifact.native_id,
                    proof.saved_summary.as_ref().and_then(|row| row.last_pid),
                    &authorities,
                )?;
                let artifact = bootstrap::artifact(
                    &authorities,
                    std::path::Path::new(&prepared.config.folder),
                    &proof.artifact.native_id,
                )?;
                if artifact != proof.artifact {
                    return Err(Blocker::new(
                        "spawn_recovery_bootstrap_changed",
                        "The local bootstrap changed after the original attempt.",
                    ));
                }
                let reply = recovery::claim_recovery_launch(&request, &plan, &lease)?;
                return Ok((
                    reply,
                    prepared,
                    lease,
                    roster,
                    lifecycle,
                    placeholder.cloned(),
                ));
            }
            let reply = recovery::claim_recovery_launch(&request, &plan, &lease)?;
            Ok((reply, prepared, lease, roster, lifecycle, None))
        })
        .await
        .map_err(|_| evidence_unavailable())??;
    let heartbeat = std::sync::Arc::new(if reply.action == recovery::Action::ResumeBootstrap {
        let native = prepared
            .config
            .resume_session
            .clone()
            .ok_or_else(native_unverified)?;
        agent::LifecycleLeaseHeartbeat::start_codex_bootstrap_recovery(
            lease.owner().clone(),
            native,
            original_placeholder,
        )
    } else {
        agent::LifecycleLeaseHeartbeat::start_codex_recovery(lease.owner().clone())
    });
    Ok((
        reply,
        prepared,
        RecoveryBootstrap {
            lease,
            roster,
            lifecycle,
            heartbeat,
        },
    ))
}

fn agent_occupied() -> Blocker {
    Blocker::new(
        "spawn_recovery_agent_occupied",
        "The planned agent has existing roster, runtime, process, or profile evidence.",
    )
}

async fn live_registration(
    state: &AppState,
    agent_id: &str,
    native_id: &str,
) -> Result<(AgentConfig, u64), Blocker> {
    let mut agents = state.agents.lock().await;
    for (_, other) in agents.iter().filter(|(id, _)| id.as_str() != agent_id) {
        let config = other.config.lock().map_err(|_| evidence_unavailable())?;
        if config.session_id == agent_id || owns_native(&config, native_id) {
            return Err(Blocker::new(
                "spawn_recovery_competing_registration",
                "Another live agent has this identity or Codex session.",
            ));
        }
    }
    let agent = agents.get_mut(agent_id).ok_or_else(native_unverified)?;
    if state
        .agent_order
        .lock()
        .await
        .iter()
        .filter(|id| id.as_str() == agent_id)
        .count()
        != 1
    {
        return Err(native_unverified());
    }
    let config = agent
        .config
        .lock()
        .map_err(|_| evidence_unavailable())?
        .clone();
    let idle = agent
        .current_status
        .lock()
        .map_err(|_| evidence_unavailable())?
        .as_str()
        == "Idle";
    let ready = agent
        .watch_state
        .lock()
        .map_err(|_| evidence_unavailable())?
        .codex_attachment_ready();
    let generation = agent.runtime_generation.filter(|value| *value != 0);
    let child_alive = agent
        .child_process
        .as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
    if !idle || !ready || !child_alive || !owns_native(&config, native_id) {
        return Err(native_unverified());
    }
    Ok((config, generation.ok_or_else(native_unverified)?))
}

fn verify_saved_registration(
    saved: &[AgentConfig],
    config: &AgentConfig,
    native_id: &str,
) -> Result<(), Blocker> {
    let mut matches = saved
        .iter()
        .filter(|entry| entry.session_id == config.session_id);
    let exact = matches.next().ok_or_else(saved_unverified)?;
    if matches.next().is_some()
        || serialized_config(exact)? != serialized_config(config)?
        || saved.iter().any(|entry| {
            entry.session_id != config.session_id
                && (entry
                    .session_name
                    .eq_ignore_ascii_case(&config.session_name)
                    || owns_native(entry, native_id))
        })
    {
        return Err(saved_unverified());
    }
    Ok(())
}

fn owns_native(config: &AgentConfig, session: &str) -> bool {
    config.provider == "codex"
        && [
            config.resume_session.as_deref(),
            config.fresh_provider_session_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|native| native.eq_ignore_ascii_case(session))
}

fn serialized_config(config: &AgentConfig) -> Result<serde_json::Value, Blocker> {
    serde_json::to_value(config).map_err(|_| evidence_unavailable())
}

fn saved_unverified() -> Blocker {
    Blocker::new(
        "spawn_recovery_saved_registration_unverified",
        "The saved roster does not prove the same unique registration.",
    )
}

fn native_unverified() -> Blocker {
    Blocker::new(
        "spawn_recovery_native_unverified",
        "The exact live, idle Codex TUI and native owner could not be verified.",
    )
}

fn evidence_unavailable() -> Blocker {
    Blocker::new(
        "spawn_recovery_evidence_unavailable",
        "Registration evidence is unavailable.",
    )
}

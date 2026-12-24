//! Eligibility for exact continuation of a policy-suspended owner.

use super::{AgentConfig, AgentSessionPersistence, AgentSessionPersistenceOverride};
use crate::delivery::codex_shared::CodexTurnActivity;
use crate::state::terminal_session::{TerminalBrokerError, TerminalDormancyObservation};
use crate::state::AppState;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, State};
use wardian_core::agent_lifecycle_intent::{
    has_remote_draft_presence, has_unsettled_interaction, load_agent_lifecycle_intent,
    load_dormancy_restore_binding, record_agent_dormancy, AgentLifecycleIntent, DormancyBinding,
    PauseTarget,
};
use wardian_core::control::ProviderInputReadiness;
use wardian_core::conversation_lease::{
    find_active_conflict, load_leases_checked, ConversationLeaseOwner,
};

/// Explain the current evidence in agent settings without changing the runtime.
#[tauri::command]
pub async fn agent_dormancy_report(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if let Some(record) =
        load_agent_lifecycle_intent(&session_id).map_err(|error| error.to_string())?
    {
        if record.dormant {
            return Ok(if record.pause_stop_confirmed {
                "This agent is dormant. Resume opens the saved conversation."
            } else {
                "The previous runtime stop is still unconfirmed."
            }
            .into());
        }
    }
    Ok(match observe_idle(state.inner(), &session_id, None).await {
        Ok(_) => "The current runtime has verified idle and restore evidence.".into(),
        Err(reason) => reason,
    })
}

/// Each field invalidates dwell time if it changes. Input and output are also
/// checked immediately before the actor commits the retirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IdleRuntime {
    revision: i64,
    target: PauseTarget,
    binding: DormancyBinding,
    native_generation: u64,
    native_activity: CodexTurnActivity,
    native_activity_revision: u64,
    terminal: TerminalDormancyObservation,
    wait: Duration,
}

#[derive(Default)]
pub(super) struct ContinuousIdle(Option<(IdleRuntime, Instant)>);

impl ContinuousIdle {
    pub(super) fn observe(&mut self, current: Option<IdleRuntime>, now: Instant) -> bool {
        let Some(current) = current else {
            self.0 = None;
            return false;
        };
        if let Some((previous, since)) = &self.0 {
            if *previous == current {
                return now.saturating_duration_since(*since) >= current.wait;
            }
        }
        self.0 = Some((current, now));
        false
    }
}

/// Monitor opted-in registered agents once the shared execution admission
/// contract is installed. Only one sample and retirement run at a time.
#[allow(
    dead_code,
    reason = "automatic dormancy awaits qualification of all admission gates"
)]
pub(crate) fn start_policy_supervisor(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut observations = HashMap::<String, ContinuousIdle>::new();
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let state = app.state::<AppState>();
            if !state
                .agent_roster_restored
                .load(std::sync::atomic::Ordering::Acquire)
            {
                continue;
            }
            let candidates: HashSet<String> = {
                let agents = state.agents.lock().await;
                agents
                    .iter()
                    .filter_map(|(id, agent)| {
                        let config = agent.config.try_lock().ok()?;
                        (agent.runtime_generation.is_some()
                            && config.dormancy_idle_seconds.is_some())
                        .then(|| id.clone())
                    })
                    .collect()
            };
            observations.retain(|agent_id, _| candidates.contains(agent_id));
            for agent_id in candidates {
                let sample = observe_idle(&state, &agent_id, None).await.ok();
                let ready = observations
                    .entry(agent_id.clone())
                    .or_default()
                    .observe(sample.clone(), Instant::now());
                if let Some(evidence) = sample.filter(|_| ready) {
                    observations.remove(&agent_id);
                    if let Err(error) =
                        retire_verified_idle(app.clone(), agent_id.clone(), evidence).await
                    {
                        crate::manager::log_debug(&format!(
                            "[WARDIAN] dormancy deferred for {agent_id}: {error}"
                        ));
                    }
                }
            }
        }
    });
}

/// Sample the exact running owner and restore destination. This observation
/// does not authorize retirement. The lifecycle lease, per-agent gates and
/// terminal actor must still validate the same evidence at commit.
pub(super) async fn observe_idle(
    state: &AppState,
    agent_id: &str,
    retirement_lease: Option<&ConversationLeaseOwner>,
) -> Result<IdleRuntime, String> {
    let (config, runtime_generation) = {
        let agents = state.agents.lock().await;
        let agent = agents
            .get(agent_id)
            .ok_or("Agent is no longer registered")?;
        if wardian_core::identity::normalize_status(
            &agent
                .current_status
                .lock()
                .map_err(|_| "Agent status is unavailable")?,
        ) != "idle"
        {
            return Err("The agent is not idle".into());
        }
        #[cfg(windows)]
        if !agent
            .job_object
            .as_ref()
            .is_some_and(crate::utils::process::RuntimeProcessJob::contained_from_launch)
        {
            return Err("The terminal process does not have verified stop support".into());
        }
        let config = agent
            .config
            .lock()
            .map_err(|_| "Agent settings are unavailable")?
            .clone();
        (
            config,
            agent
                .runtime_generation
                .ok_or("There is no live terminal generation")?,
        )
    };
    let wait = config
        .dormancy_idle_seconds
        .filter(|seconds| *seconds > 0)
        .map(|seconds| Duration::from_secs(u64::from(seconds)))
        .ok_or("Automatic dormancy is disabled")?;
    let revision = load_agent_lifecycle_intent(agent_id)
        .map_err(|error| error.to_string())?
        .filter(|record| record.intent == AgentLifecycleIntent::Active && !record.dormant)
        .ok_or("There is no current explicit active intent")?
        .revision;
    if !cfg!(windows) {
        return Err("This platform does not verify closure of the whole provider runtime".into());
    }
    if has_remote_draft_presence(agent_id).map_err(|_| "Remote draft evidence is unavailable")? {
        return Err("A Remote editor has not verified that its draft is clear".into());
    }
    if has_unsettled_interaction(agent_id)
        .map_err(|_| "Pending delivery and decision evidence is unavailable")?
    {
        return Err("A delivery or decision is still unresolved".into());
    }
    let binding = persisted_restore_binding(&config)?;
    let mut leases = load_leases_checked().map_err(|_| "Conversation ownership is unavailable")?;
    if let Some(owner) = retirement_lease {
        leases.retain(|lease| lease.owner() != *owner);
    }
    if find_active_conflict(
        &leases,
        agent_id,
        &binding.provider_session_id,
        &chrono::Utc::now().to_rfc3339(),
    )
    .is_some()
    {
        return Err("An execution or lifecycle operation owns the conversation".into());
    }
    let model = config
        .model
        .as_deref()
        .filter(|model| !model.trim().is_empty())
        .ok_or("The running provider has no explicit saved model")?;
    let pinned = state
        .native_delivery
        .try_pin_dormancy_owner(
            agent_id,
            runtime_generation,
            &binding.provider_session_id,
            model,
        )
        .await?;
    if !state
        .interactions
        .provider_input_state(agent_id)
        .await
        .is_some_and(|input| {
            input.state == ProviderInputReadiness::Ready && input.generation == pinned.generation
        })
    {
        return Err("The current provider writer is not verified ready".into());
    }
    let terminal = state
        .terminal_sessions
        .dormancy_observation(agent_id)
        .await
        .map_err(|_| "Terminal input or an interactive draft has not been verified clear")?;
    if !pinned.activity_is_current() {
        return Err("Provider activity changed while checking sleep eligibility".into());
    }
    Ok(IdleRuntime {
        revision,
        target: PauseTarget {
            host_incarnation: super::host_incarnation(),
            runtime_generation: Some(runtime_generation),
        },
        binding,
        native_generation: pinned.generation,
        native_activity: pinned.activity.clone(),
        native_activity_revision: pinned.activity_revision,
        terminal,
        wait,
    })
}

/// Retain ownership of the retirement after admission, including if the
/// scheduler or caller goes away after the durable input veto is written.
pub(super) async fn retire_verified_idle(
    app: AppHandle,
    agent_id: String,
    expected: IdleRuntime,
) -> Result<(), String> {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let config = super::lifecycle_config_for_session(&state, &agent_id).await?;
        let lease = super::acquire_agent_lifecycle_transition_lease(&config, "dormancy")?;
        let lifecycle = state
            .try_lock_agent_lifecycle(&agent_id)
            .await
            .ok_or("Another lifecycle operation owns this agent")?;
        let delivery = state
            .delivery_lock_for(&agent_id)
            .await
            .try_lock_owned()
            .map_err(|_| "A delivery already owns this agent")?;
        if observe_idle(&state, &agent_id, Some(lease.owner())).await? != expected {
            return Err("Idle or restore evidence changed before dormancy".into());
        }
        let runtime_generation = expected
            .target
            .runtime_generation
            .ok_or("Idle owner has no terminal generation")?;
        let model = config
            .model
            .as_deref()
            .ok_or("Idle owner has no saved model")?;
        let pinned = state
            .native_delivery
            .try_pin_dormancy_owner(
                &agent_id,
                runtime_generation,
                &expected.binding.provider_session_id,
                model,
            )
            .await?;
        if pinned.generation != expected.native_generation
            || pinned.activity != expected.native_activity
            || pinned.activity_revision != expected.native_activity_revision
        {
            return Err("The native owner changed before dormancy".into());
        }
        let commit_agent_id = agent_id.clone();
        let lease_owner = lease.owner().clone();
        let (committed, receipt) = tokio::sync::oneshot::channel();
        state
            .terminal_sessions
            .quiesce_for_dormancy(&agent_id, expected.terminal, move || {
                if !pinned.activity_is_current() {
                    return Err(TerminalBrokerError::InvalidRequest(
                        "native_activity_changed",
                    ));
                }
                if !super::renew_agent_lifecycle_transition_lease(&lease_owner, chrono::Utc::now())
                    .map_err(TerminalBrokerError::RuntimeIo)?
                {
                    return Err(TerminalBrokerError::InvalidRequest(
                        "dormancy_lease_changed",
                    ));
                }
                let hold =
                    wardian_core::conversation_lease::hold_previous_provider_session_persisted(
                        &lease_owner,
                        &commit_agent_id,
                        &expected.binding.provider,
                        &expected.binding.provider_session_id,
                        &chrono::Utc::now().to_rfc3339(),
                    )
                    .map_err(TerminalBrokerError::RuntimeIo)?;
                let record = match pinned.with_current_activity(|| {
                    record_agent_dormancy(
                        &commit_agent_id,
                        expected.revision,
                        expected.target,
                        &expected.binding,
                        &hold.acquisition_id,
                    )
                }) {
                    Some(Ok(record)) => record,
                    None => {
                        wardian_core::conversation_lease::release_lease_owner_persisted(&hold)
                            .map_err(TerminalBrokerError::RuntimeIo)?;
                        return Err(TerminalBrokerError::InvalidRequest(
                            "native_activity_changed",
                        ));
                    }
                    Some(Err(error)) => {
                        // Remove the provisional hold only when the durable
                        // record still proves this retirement never committed.
                        if load_agent_lifecycle_intent(&commit_agent_id).is_ok_and(|record| {
                            record.is_some_and(|record| {
                                record.revision == expected.revision && !record.dormant
                            })
                        }) {
                            wardian_core::conversation_lease::release_lease_owner_persisted(&hold)
                                .map_err(TerminalBrokerError::RuntimeIo)?;
                        }
                        return Err(TerminalBrokerError::RuntimeIo(error.to_string()));
                    }
                };
                let _ = committed.send((record, hold));
                Ok(())
            })
            .await
            .map_err(|error| error.to_string())?;
        let (record, hold) = receipt
            .await
            .map_err(|_| "Dormancy did not return its committed intent")?;
        let status = {
            let mut agents = state.agents.lock().await;
            let agent = agents
                .get_mut(&agent_id)
                .ok_or("Agent disappeared after retirement commit")?;
            super::replace_agent_status_incarnation(agent, "Stop unconfirmed")
        };
        crate::manager::publish_agent_status(&app, &agent_id, &status);
        drop(delivery);
        super::power::retire_quiesced_runtime(
            &state,
            &app,
            agent_id,
            record,
            Some(lease),
            lifecycle,
            Some(hold),
        )
        .await
    })
    .await
    .map_err(|error| format!("Dormancy worker exited: {error}"))?
}

/// Compare the exact captured runtime settings with the active configuration and
/// the independently persisted roster. A missing or changed resume binding must
/// never fall through to a normal start.
pub(super) fn check_restore_binding(config: &AgentConfig, revision: i64) -> Result<(), String> {
    let captured = load_dormancy_restore_binding(&config.session_id, revision)
        .map_err(|error| error.to_string())?
        .ok_or("The saved dormancy stop has no verified restore binding")?;
    if persisted_restore_binding(config)? != captured {
        return Err("The saved conversation or runtime settings changed during dormancy".into());
    }
    let agent_directory = crate::utils::fs::get_wardian_home()
        .ok_or("The agent's provider directory is unavailable")?
        .join("agents")
        .join(&config.session_id);
    if crate::manager::codex::codex_session_file_path(
        &captured.provider_session_id,
        agent_directory.to_str(),
    )
    .is_none()
    {
        return Err("The exact saved provider conversation is unavailable".into());
    }
    Ok(())
}

pub(super) fn complete_restore_binding(config: &AgentConfig, revision: i64) -> Result<(), String> {
    let restored = restore_binding(config)?;
    wardian_core::agent_lifecycle_intent::complete_dormancy_restore(
        &config.session_id,
        revision,
        &restored,
    )
    .map_err(|error| error.to_string())
}

fn persisted_restore_binding(config: &AgentConfig) -> Result<DormancyBinding, String> {
    let observed = restore_binding(config)?;
    let mut saved = crate::spawn_operations::persisted_roster()?
        .into_iter()
        .filter(|candidate| candidate.session_id == config.session_id);
    let saved_config = saved
        .next()
        .ok_or("The runtime has no persisted roster entry")?;
    if saved.next().is_some() || restore_binding(&saved_config)? != observed {
        return Err("The live runtime settings do not match the saved roster".into());
    }
    Ok(observed)
}

fn restore_binding(config: &AgentConfig) -> Result<DormancyBinding, String> {
    let codex = config.codex_config();
    if config.provider != "codex" || codex.ephemeral == Some(true) {
        return Err(
            "This provider or session policy does not support exact dormancy restore".into(),
        );
    }
    let resumable = match config.session_persistence {
        AgentSessionPersistenceOverride::Default => {
            crate::utils::load_shell_settings()?.agent_session_persistence
                == AgentSessionPersistence::Resume
        }
        AgentSessionPersistenceOverride::Resume => true,
        AgentSessionPersistenceOverride::Fresh => false,
    };
    if !resumable {
        return Err("This agent is configured to start a fresh conversation".into());
    }
    let provider_session_id = config
        .resume_session
        .as_deref()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .ok_or("The runtime has no exact saved provider conversation")?;
    if crate::manager::codex::codex_provider_session_is_excluded(
        provider_session_id,
        &codex.cleared_provider_sessions,
    ) {
        return Err("The saved provider conversation was cleared".into());
    }
    let mut settings = config.clone();
    // Runtime status, operator-facing labels and the idle timer do not affect
    // the configuration of a resumed provider.
    settings.is_off = false;
    settings.session_name.clear();
    settings.description.clear();
    settings.dormancy_idle_seconds = None;
    let settings = serde_json::to_value(settings)
        .and_then(|value| serde_json::to_vec(&value))
        .map_err(|_| "Could not encode the saved runtime settings")?;
    Ok(DormancyBinding {
        provider: config.provider.clone(),
        provider_session_id: provider_session_id.into(),
        settings_fingerprint: format!("{:x}", Sha256::digest(settings)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::terminal_session::{TerminalRuntimeHandles, TerminalSessionBroker};
    use wardian_core::models::TerminalGeometry;

    #[test]
    fn dormancy_restore_binds_provider_settings_and_exact_session() {
        let mut config = AgentConfig {
            provider: "codex".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            session_persistence: AgentSessionPersistenceOverride::Resume,
            model: Some("synthetic-model".into()),
            ..AgentConfig::default()
        };
        let original = restore_binding(&config).unwrap();
        config.is_off = true;
        config.dormancy_idle_seconds = Some(300);
        config.session_name = "Renamed agent".into();
        assert_eq!(restore_binding(&config).unwrap(), original);
        config.model = Some("different-model".into());
        assert_ne!(restore_binding(&config).unwrap(), original);
        config.resume_session = None;
        assert!(restore_binding(&config).is_err());
        config.resume_session = Some(original.provider_session_id);
        config.session_persistence = AgentSessionPersistenceOverride::Fresh;
        assert!(restore_binding(&config).is_err());
    }

    #[tokio::test]
    async fn dormancy_dwell_restarts_when_evidence_goes_unknown_or_owner_changes() {
        let broker = TerminalSessionBroker::default();
        let (writer, _receiver) = tokio::sync::mpsc::channel(1);
        let runtime_generation = broker
            .start_or_replace_runtime(
                "agent",
                TerminalRuntimeHandles::new_with_write_ack(writer, |_| Ok(())),
                TerminalGeometry { cols: 80, rows: 24 },
            )
            .await
            .unwrap();
        let observed = IdleRuntime {
            revision: 1,
            target: PauseTarget {
                runtime_generation: Some(runtime_generation),
                host_incarnation: [1; 16],
            },
            binding: DormancyBinding {
                provider: "codex".into(),
                provider_session_id: "synthetic-owner".into(),
                settings_fingerprint: "synthetic-settings".into(),
            },
            native_generation: 7,
            native_activity: CodexTurnActivity::IdleWithoutTurn,
            native_activity_revision: 1,
            terminal: broker.dormancy_observation("agent").await.unwrap(),
            wait: Duration::from_secs(30),
        };
        let mut dwell = ContinuousIdle::default();
        let started = Instant::now();
        assert!(!dwell.observe(Some(observed.clone()), started));
        assert!(!dwell.observe(Some(observed.clone()), started + Duration::from_secs(29)));
        assert!(dwell.observe(Some(observed.clone()), started + Duration::from_secs(30)));
        assert!(!dwell.observe(None, started + Duration::from_secs(31)));
        assert!(!dwell.observe(Some(observed.clone()), started + Duration::from_secs(40)));
        let successor = IdleRuntime {
            native_generation: 8,
            ..observed
        };
        assert!(!dwell.observe(Some(successor.clone()), started + Duration::from_secs(69)));
        assert!(dwell.observe(Some(successor), started + Duration::from_secs(99)));
    }
}

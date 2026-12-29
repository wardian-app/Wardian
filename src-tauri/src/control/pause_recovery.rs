//! Local operator recovery of an exact unbound Codex Pause from an older host.
use super::{hold_release, ok_json, ControlError};
use crate::commands::agent::{
    acquire_agent_lifecycle_transition_lease_for_identity, host_incarnation,
    project_confirmed_pause,
};
use crate::state::AppState;
use crate::utils::process::{check_codex_process_absence, CodexProcessEvidence};
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;
use wardian_core::agent_lifecycle_intent::{
    confirm_unbound_pause_recovery, inspect_unbound_pause, load_agent_lifecycle_intent,
    UnboundPauseRecovery,
};
use wardian_core::control::{
    AgentPauseRecoveryStatusResponse, AgentRecoverPauseResponse, ControlRequest, MessageOrigin,
    CONTROL_SCHEMA,
};
use wardian_core::conversation_lease::{with_exact_codex_recovery_lease, ConversationLeaseOwner};
use wardian_core::models::AgentConfig;

pub(super) async fn dispatch(
    request: ControlRequest,
    app: &AppHandle,
) -> Result<String, ControlError> {
    match request {
        ControlRequest::AgentPauseRecoveryStatus { agent_id } => {
            let config = read_config(app.state::<AppState>().inner(), &agent_id.to_string())
                .await
                .map_err(ControlError::request_failed)?;
            codex_thread(&config.saved).map_err(ControlError::request_failed)?;
            let pause = read_target(&agent_id.to_string(), Uuid::from_bytes(host_incarnation()))
                .map_err(ControlError::request_failed)?;
            ok_json(&AgentPauseRecoveryStatusResponse {
                schema: CONTROL_SCHEMA,
                agent_id,
                pause,
            })
        }
        ControlRequest::AgentRecoverPause {
            agent_id,
            expected,
            original_provider_session,
            exit_evidence_ref,
            operator_verified_exit,
            origin,
        } => {
            if !operator_verified_exit || !valid_evidence_ref(&exit_evidence_ref) {
                return Err(ControlError::bad_request(
                    "independently verified writer exit and an opaque evidence reference are required",
                ));
            }
            let app = app.clone();
            // The owned operation survives loss of the IPC waiter.
            let response = tokio::spawn(async move {
                recover(
                    app,
                    agent_id,
                    expected,
                    original_provider_session,
                    exit_evidence_ref,
                    origin,
                )
                .await
            })
            .await
            .map_err(ControlError::request_failed)?
            .map_err(ControlError::request_failed)?;
            ok_json(&response)
        }
        _ => Err(ControlError::bad_request(
            "expected a Pause recovery request",
        )),
    }
}

fn valid_evidence_ref(value: &str) -> bool {
    (1..=200).contains(&value.len())
        && value.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

fn read_target(agent_id: &str, current_host: Uuid) -> Result<UnboundPauseRecovery, String> {
    let target = inspect_unbound_pause(agent_id)
        .map_err(|e| e.to_string())?
        .ok_or("No ordinary unbound Pause with an exact runtime generation")?;
    if target.old_host.is_nil() || target.old_host == current_host || target.revision <= 0 {
        return Err("Pause recovery requires an exact target from an older desktop host".into());
    }
    Ok(target)
}

struct CapturedConfig {
    identity: Arc<Mutex<AgentConfig>>,
    saved: AgentConfig,
}

impl CapturedConfig {
    fn matches(&self, current: &AgentConfig) -> Result<bool, String> {
        let snapshot = |config| serde_json::to_value(config).map_err(|e| e.to_string());
        Ok(
            self.saved.fresh_provider_session_id == current.fresh_provider_session_id
                && snapshot(&self.saved)? == snapshot(current)?,
        )
    }
}

async fn read_config(state: &AppState, agent_id: &str) -> Result<CapturedConfig, String> {
    let agents = state.agents.lock().await;
    let agent = agents
        .get(agent_id)
        .ok_or("Agent is not loaded in this desktop")?;
    if agent.process_id.is_some()
        || agent.runtime_generation.is_some()
        || agent.child_process.is_some()
        || !agent.background_processes.is_empty()
    {
        return Err("A live runtime still owns this agent".into());
    }
    #[cfg(windows)]
    if agent.job_object.is_some() {
        return Err("A retained process job still owns this agent".into());
    }
    let saved = agent
        .config
        .lock()
        .map_err(|_| "Agent configuration lock poisoned")?
        .clone();
    if saved.session_id != agent_id {
        return Err("Agent configuration identity changed".into());
    }
    Ok(CapturedConfig {
        identity: agent.config.clone(),
        saved,
    })
}

fn codex_thread(config: &AgentConfig) -> Result<&str, String> {
    config
        .resume_session
        .as_deref()
        .filter(|id| {
            config.provider == "codex"
                && !id.is_empty()
                && id.trim() == *id
                && config
                    .fresh_provider_session_id
                    .as_deref()
                    .is_none_or(|fresh| fresh == *id)
        })
        .ok_or_else(|| "Pause recovery requires one exact saved Codex conversation".into())
}

// The historical thread comes from the independently verified exit record.
// The current config can veto it and cannot provide the original identity.
fn match_original_thread<'a>(config: &'a AgentConfig, original: &str) -> Result<&'a str, String> {
    let current = codex_thread(config)?;
    if current != original {
        return Err("The independently identified original Codex thread differs from the saved conversation".into());
    }
    Ok(current)
}

#[derive(Serialize)]
struct Authorization {
    schema: u8,
    event: &'static str,
    authorization_id: String,
    authorized_at: String,
    operator_os_identity: String,
    managed_actor: Option<MessageOrigin>,
    operator_verified_exit: bool,
    agent_id: Uuid,
    original_provider_session: String,
    pause: UnboundPauseRecovery,
    exit_evidence_ref: String,
    outcome: &'static str,
}

async fn recover(
    app: AppHandle,
    agent_id: Uuid,
    expected: UnboundPauseRecovery,
    original_provider_session: String,
    exit_evidence_ref: String,
    origin: Option<MessageOrigin>,
) -> Result<AgentRecoverPauseResponse, String> {
    let state = app.state::<AppState>();
    let id = agent_id.to_string();
    let current_host = Uuid::from_bytes(host_incarnation());
    if expected.stop_confirmed || read_target(&id, current_host)? != expected {
        return Err("The exact unconfirmed Pause no longer matches".into());
    }
    let config = read_config(state.inner(), &id).await?;
    let thread_id = match_original_thread(&config.saved, &original_provider_session)?;
    let lease = acquire_agent_lifecycle_transition_lease_for_identity(
        &id,
        &config.saved.session_name,
        "codex",
        thread_id,
        "recover-pause",
    )?;
    let _lifecycle = state.lock_agent_lifecycle(&id).await;
    let current = read_config(state.inner(), &id).await?;
    if !Arc::ptr_eq(&config.identity, &current.identity) || !config.matches(&current.saved)? {
        return Err("Agent configuration changed while waiting for recovery".into());
    }
    let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
    let _native_admission = state
        .native_delivery
        .fence_vacant_codex_for_pause_recovery(&id)
        .await?;
    if crate::manager::codex_stop::has_retained_stop(&home, &id)? {
        return Err("A retained stop still owns this agent".into());
    }
    let revision = expected.revision;
    let authorization_id = Uuid::new_v4().to_string();
    let audit_id = authorization_id.clone();
    // Lifecycle exclusion stays in the owning task. The blocking worker owns
    // the lease through the synchronous audit and CAS, including on IPC loss.
    let _lease = tokio::task::spawn_blocking(move || {
        let operator_os_identity = hold_release::operator_os_identity()?;
        if operator_os_identity.trim().is_empty() {
            return Err("Operator OS identity is unavailable".into());
        }
        let authorization = Authorization {
            schema: 1,
            event: "stranded_pause_exit_authorized",
            authorization_id: audit_id,
            authorized_at: chrono::Utc::now().to_rfc3339(),
            operator_os_identity,
            managed_actor: origin,
            operator_verified_exit: true,
            agent_id,
            original_provider_session,
            pause: expected,
            exit_evidence_ref,
            outcome: "authorization_only",
        };
        commit_recovery(
            &home,
            current_host,
            &config,
            lease.owner(),
            &authorization,
            check_processes,
        )?;
        Ok::<_, String>(lease)
    })
    .await
    .map_err(|err| err.to_string())??;
    let projection = async {
        let record = load_agent_lifecycle_intent(&id)
            .map_err(|e| e.to_string())?
            .filter(|r| r.revision == revision && r.pause_stop_confirmed)
            .ok_or("Confirmed Pause was not readable for projection")?;
        project_confirmed_pause(state.inner(), &id, record).await
    }
    .await;
    let pause_projection_pending = match projection {
        Ok(status) => {
            crate::manager::publish_agent_status(&app, &id, &status);
            app.emit("agents-updated", ()).is_err()
        }
        Err(error) => {
            crate::manager::log_debug(&format!(
                "[WARDIAN] Pause recovery projection pending: {error}"
            ));
            true
        }
    };
    Ok(AgentRecoverPauseResponse {
        schema: CONTROL_SCHEMA,
        ok: true,
        agent_id,
        revision,
        authorization_id,
        pause_projection_pending,
    })
}

fn check_processes(agent_id: &str, thread_id: &str) -> Result<(), String> {
    check_codex_process_absence(agent_id, Some(thread_id), None).map_err(|e| match e {
        CodexProcessEvidence::Present => "A tied Codex process is still present".into(),
        CodexProcessEvidence::Unavailable => "Codex process evidence is incomplete".into(),
    })
}

fn commit_recovery(
    home: &Path,
    current_host: Uuid,
    config: &CapturedConfig,
    lease: &ConversationLeaseOwner,
    audit: &Authorization,
    scan: fn(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    let id = audit.agent_id.to_string();
    let agent_id = id.as_str();
    let thread_id = &audit.original_provider_session;
    // This exact guard refuses any other active owner, and prior holds by
    // either agent or saved conversation, while keeping both lease locks.
    with_exact_codex_recovery_lease(lease, agent_id, thread_id, |expires_at| {
        let current = config
            .identity
            .lock()
            .map_err(|_| "Agent configuration lock poisoned")?;
        match_original_thread(&current, thread_id)?;
        if !config.matches(&current)? || read_target(agent_id, current_host)? != audit.pause {
            return Err("The exact agent configuration or Pause changed before recovery".into());
        }
        // A clear scan is only a veto check. Exit authority comes from the
        // operator's independent evidence, which is included in the audit.
        scan(agent_id, thread_id)?;
        hold_release::append_lifecycle_authorization(home, agent_id, audit)?;
        confirm_unbound_pause_recovery(agent_id, &audit.pause, current_host, expires_at)
            .map_err(|e| e.to_string())
    })?
    .ok_or_else(|| {
        "Exact Codex lease unavailable or an owner or prior hold still excludes recovery"
            .to_string()
    })?
}

#[cfg(test)]
mod tests;

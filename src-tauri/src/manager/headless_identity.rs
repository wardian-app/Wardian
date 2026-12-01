//! Durable conversation identity for headless runs of Off agents.
//!
//! Claude and Codex bind their identity before or during launch. OpenCode and
//! Antigravity report it only in a run's output, and Pi confirms the identity
//! Wardian reserved for it. Without publication, each headless message to an
//! Off agent of those providers starts a new provider conversation, and an
//! automation that continues the agent's conversation has none to resume.
use wardian_core::models::AgentConfig;

/// The prepared agent no longer matches what the run started from.
fn unchanged(current: &AgentConfig, prepared: &AgentConfig) -> bool {
    current.provider == prepared.provider
        && current.is_off
        && current.session_id == prepared.session_id
        && current.resume_session == prepared.resume_session
        && current.fresh_provider_session_id == prepared.fresh_provider_session_id
        && current.session_persistence == prepared.session_persistence
}

/// The agent configuration that resumes `native_id`, or None when nothing
/// changes. An identity that conflicts with the agent's own is rejected.
pub(crate) fn resumable_config(
    current: &AgentConfig,
    native_id: &str,
) -> Result<Option<AgentConfig>, String> {
    if !matches!(current.provider.as_str(), "opencode" | "antigravity" | "pi") {
        return Ok(None);
    }
    let mut updated = current.clone();
    super::apply_provider_identity(&current.provider, &mut updated, native_id)?;
    if current.provider == "pi" {
        // Pi confirmed the reserved identity; its session file now exists.
        updated.resume_session = Some(native_id.trim().to_string());
    }
    Ok((updated.resume_session != current.resume_session).then_some(updated))
}

/// Publish the conversation a successful headless run created or confirmed,
/// through the same atomic roster snapshot as Codex background identity. The
/// caller still holds the run's conversation lease. Agents whose sessions
/// start fresh keep doing so. Returns whether a new identity was published.
pub(crate) async fn publish_headless_identity(
    state: &crate::state::AppState,
    prepared: &AgentConfig,
    native_id: &str,
) -> Result<bool, String> {
    if native_id.trim().is_empty() || super::codex_shared::background_starts_fresh(prepared) {
        return Ok(false);
    }
    let lifecycle = state.lock_agent_lifecycle(&prepared.session_id).await;
    let barrier = super::roster_io::acquire_roster_barrier().await?;
    let agents = state.agents.lock().await;
    let order = state.agent_order.lock().await;
    let Some(agent) = agents.get(&prepared.session_id) else {
        return Ok(false);
    };
    let current = agent
        .config
        .lock()
        .map_err(|_| "agent config lock unavailable")?
        .clone();
    if !unchanged(&current, prepared) {
        return Ok(false);
    }
    let Some(updated) = resumable_config(&current, native_id)? else {
        return Ok(false);
    };
    let mut snapshot = super::state_configs_snapshot(&agents, &order);
    let entry = snapshot
        .iter_mut()
        .find(|config| config.session_id == prepared.session_id)
        .ok_or("headless target missing from agent order")?;
    *entry = updated.clone();
    let config = agent.config.clone();
    let home = crate::utils::fs::get_wardian_home()
        .ok_or_else(|| "Could not locate Wardian home".to_string())?;
    drop(order);
    drop(agents);
    super::roster_io::run_roster_io(barrier, move || {
        let _lifecycle = lifecycle;
        super::try_save_state_snapshot_for_home(&home, &snapshot)?;
        *config.lock().map_err(|_| "agent config lock unavailable")? = updated;
        Ok(())
    })
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(provider: &str) -> AgentConfig {
        AgentConfig {
            provider: provider.into(),
            session_id: "agent-1".into(),
            is_off: true,
            ..Default::default()
        }
    }

    #[test]
    fn opencode_and_antigravity_capture_the_reported_conversation() {
        let opencode = resumable_config(&off("opencode"), "ses_abc")
            .unwrap()
            .unwrap();
        assert_eq!(opencode.resume_session.as_deref(), Some("ses_abc"));
        let antigravity = resumable_config(&off("antigravity"), "conv-1")
            .unwrap()
            .unwrap();
        assert_eq!(antigravity.resume_session.as_deref(), Some("conv-1"));
        // An already bound identity is confirmed without a write.
        assert!(resumable_config(&opencode, "ses_abc").unwrap().is_none());
        assert!(resumable_config(&opencode, "ses_other").is_err());
        assert!(resumable_config(&off("opencode"), "not-a-session").is_err());
    }

    #[test]
    fn pi_promotes_only_its_reserved_identity() {
        let mut pi = off("pi");
        pi.fresh_provider_session_id = Some("reserved".into());
        let promoted = resumable_config(&pi, "reserved").unwrap().unwrap();
        assert_eq!(promoted.resume_session.as_deref(), Some("reserved"));
        assert!(resumable_config(&pi, "someone-else").is_err());
    }

    #[test]
    fn providers_that_bind_at_launch_are_left_alone() {
        for provider in ["claude", "codex", "gemini", "mock"] {
            assert!(resumable_config(&off(provider), "anything")
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn a_changed_agent_is_not_republished() {
        let prepared = off("opencode");
        let mut current = prepared.clone();
        assert!(unchanged(&current, &prepared));
        current.is_off = false;
        assert!(!unchanged(&current, &prepared));
    }
}

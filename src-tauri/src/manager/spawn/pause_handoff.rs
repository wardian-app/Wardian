//! Hand the startup lease of a published runtime to the Pause that now owns it.
use super::*;
use crate::commands::agent::host_incarnation;
use wardian_core::agent_lifecycle_intent::{
    load_agent_lifecycle_intent, AgentLifecycleIntent, PauseTarget,
};

/// Whether an unconfirmed Pause owns the stop of this exact published runtime.
///
/// Pause replaces the status incarnation before it takes the conversation
/// lease. The startup watcher then never sees its own status published again,
/// so without this handoff it would renew the lease that Pause waits for.
/// The durable intent blocks every other start until the stop is confirmed.
/// An unreadable intent, another generation or another host keeps the lease.
pub(super) async fn pause_owns_runtime(
    state: &AppState,
    session_id: &str,
    startup_status: &std::sync::Arc<std::sync::Mutex<String>>,
    runtime_generation: u64,
) -> bool {
    let status_replaced = state
        .agents
        .lock()
        .await
        .get(session_id)
        .is_some_and(|agent| {
            agent.runtime_generation == Some(runtime_generation)
                && !std::sync::Arc::ptr_eq(&agent.current_status, startup_status)
        });
    status_replaced
        && load_agent_lifecycle_intent(session_id).is_ok_and(|intent| {
            intent.is_some_and(|record| {
                record.intent == AgentLifecycleIntent::Paused
                    && !record.pause_stop_confirmed
                    && record.pause_target
                        == Some(PauseTarget {
                            host_incarnation: host_incarnation(),
                            runtime_generation: Some(runtime_generation),
                        })
            })
        })
}

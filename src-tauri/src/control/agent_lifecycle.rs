//! Share the desktop lifecycle and its exclusion/error handling with the CLI.
use tauri::{AppHandle, Manager};
use wardian_core::control::OkResponse;

use super::{handle_agent_pause, ok_json, resolve_target_uuid_in_state, ControlError};
use crate::state::AppState;

pub(super) async fn target_uuid(app: &AppHandle, target: &str) -> Result<String, ControlError> {
    mutation_target(app.state::<AppState>().inner(), target).await
}

pub(crate) async fn mutation_target(
    state: &AppState,
    target: &str,
) -> Result<String, ControlError> {
    if let Some(id) = resolve_target_uuid_in_state(state, target).await {
        return Ok(id);
    }
    let target = target.to_owned();
    let error = tokio::task::spawn_blocking(move || {
        use wardian_core::identity::{self, IdentityError};
        wardian_core::db::get_db_conn(|conn| {
            let agent = match identity::resolve_by_name_or_uuid(conn, &target) {
                Ok(agent) => agent,
                Err(IdentityError::NotFound(_)) => {
                    return Ok(ControlError::not_found(format!("agent not found: {target}")));
                }
                Err(error) => return Err(error.into()),
            };
            let operation = wardian_core::agent_spawn::uncertain_operation_for_agent_with_conn(
                conn, &agent.uuid,
            )?;
            Ok(match operation {
                Some(operation) => ControlError::coded(
                    "spawn_outcome_unknown",
                    format!("Agent is quarantined by spawn {operation}. Use agent spawn-status to inspect it."),
                ),
                None => ControlError::coded(
                    "agent_not_loaded",
                    "The saved agent is not loaded in the current desktop roster.",
                ),
            })
        })
        .map_err(|error| error.to_string())
    }).await.map_err(ControlError::request_failed)?
        .map_err(ControlError::request_failed)?;
    Err(error)
}

pub(super) async fn resume(app: &AppHandle, target: &str) -> Result<String, ControlError> {
    let uuid = target_uuid(app, target).await?;
    crate::commands::agent::resume_agent(uuid, app.state::<AppState>(), app.clone())
        .await
        .map_err(ControlError::request_failed)?;
    ok_json(&OkResponse::new())
}

/// Use the UI clear operation verbatim, including starting previously Off agents.
pub(super) async fn new_session(app: &AppHandle, target: &str) -> Result<String, ControlError> {
    let uuid = target_uuid(app, target).await?;
    crate::commands::agent::clear_agent_session(uuid, None, app.state::<AppState>(), app.clone())
        .await
        .map_err(ControlError::request_failed)?;
    ok_json(&OkResponse::new())
}

pub(super) async fn pause(app: &AppHandle, target: &str) -> Result<String, ControlError> {
    let uuid = target_uuid(app, target).await?;
    handle_agent_pause(app, &uuid).await?;
    ok_json(&OkResponse::new())
}

pub(super) async fn rename(
    app: &AppHandle,
    target: &str,
    name: String,
) -> Result<String, ControlError> {
    let uuid = target_uuid(app, target).await?;
    crate::commands::agent::rename_agent(uuid.clone(), name, app.state::<AppState>(), app.clone())
        .await
        .map_err(ControlError::bad_request)?;
    let identity = super::live_agent_identity(app, &uuid).await?;
    ok_json(&wardian_core::control::AgentUpdateResponse {
        schema: wardian_core::control::CONTROL_SCHEMA,
        ok: true,
        agent: identity,
        updated_fields: vec!["name".to_string()],
        restart_required: false,
        settings: None,
    })
}

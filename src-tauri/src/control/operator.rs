//! Route explicit agent controls to their existing lifecycle or grant owners.
use super::{
    agent_lifecycle, agent_spawn, archive_adoption, archive_vacancy, hold_release, ok_json,
    owner_roster_proof, ControlError,
};
use crate::state::AppState;
use tauri::{AppHandle, Manager};
use wardian_core::control::{ControlRequest, OkResponse};

pub(super) async fn dispatch(
    request: ControlRequest,
    app: &AppHandle,
) -> Result<String, ControlError> {
    match request {
        ControlRequest::AgentDelete {
            target,
            confirm_name,
            force,
        } => {
            let state = app.state::<AppState>();
            let uuid = agent_spawn::resolve_removal_uuid(&state, &target)
                .await?
                .ok_or_else(|| ControlError::not_found(format!("agent not found: {target}")))?;
            crate::commands::agent::delete_agent(uuid, confirm_name, force, state, app.clone())
                .await
                .map_err(ControlError::bad_request)?;
            ok_json(&OkResponse::new())
        }
        ControlRequest::OwnerRosterProof {
            token,
            requested_agent_ids,
        } => owner_roster_proof::observe(app, token, requested_agent_ids).await,
        ControlRequest::RemoteClientPairingOffer { client_origin } => ok_json(
            &crate::commands::remote::create_remote_client_pairing_offer(
                app.clone(),
                client_origin,
            )
            .await
            .map_err(ControlError::request_failed)?,
        ),
        ControlRequest::AgentRename { target, name } => {
            agent_lifecycle::rename(app, &target, name).await
        }
        request @ ControlRequest::AgentReleaseHold { .. } => {
            hold_release::dispatch(request, app).await
        }
        request @ (ControlRequest::AgentPauseRecoveryStatus { .. }
        | ControlRequest::AgentRecoverPause { .. }) => {
            super::pause_recovery::dispatch(request, app).await
        }
        request @ ControlRequest::AgentAdoptArchive { .. } => {
            archive_adoption::dispatch(request, app).await
        }
        request @ ControlRequest::AgentArchiveVacancy { .. } => {
            archive_vacancy::dispatch(request, app).await
        }
        ControlRequest::AgentRestart { target } | ControlRequest::AgentResume { target } => {
            agent_lifecycle::resume(app, &target).await
        }
        ControlRequest::AgentNewSession { target } => {
            agent_lifecycle::new_session(app, &target).await
        }
        ControlRequest::AgentPause { target } => agent_lifecycle::pause(app, &target).await,
        _ => Err(ControlError::bad_request("expected agent operator control")),
    }
}

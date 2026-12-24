//! Route explicit agent controls to their existing lifecycle or grant owners.
use super::{
    agent_lifecycle, archive_adoption, archive_vacancy, hold_release, ok_json, owner_roster_proof,
    ControlError,
};
use tauri::AppHandle;
use wardian_core::control::ControlRequest;

pub(super) async fn dispatch(
    request: ControlRequest,
    app: &AppHandle,
) -> Result<String, ControlError> {
    match request {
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

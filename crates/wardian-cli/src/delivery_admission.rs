//! Local owner interface to the desktop provider-start ledger.

use crate::{
    args::{DeliveryArgs, DeliveryCommand},
    control_error,
    errors::CliError,
    live,
};
use clap::Subcommand;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use wardian_core::resource_admission::{
    admission_db_path, AdmissionEntry, AdmissionStore, ResourcePolicy,
};

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the open queue and active policy, or look up an exact request.
    Status { key: Option<String> },
    /// Replace the host's admission policy using a JSON file.
    SetPolicy { file: PathBuf },
    /// Cancel a pending start or record cancellation requested after submission.
    Cancel { key: String },
}

pub(crate) fn handle_delivery(args: DeliveryArgs) -> Result<String, CliError> {
    let value = match args.command {
        DeliveryCommand::Admission { .. } => unreachable!("early admission command"),
        DeliveryCommand::Show {
            interaction_id,
            evidence_limit,
        } => live::delivery_get(&interaction_id, evidence_limit)
            .and_then(|response| serde_json::to_value(response).map_err(std::io::Error::other)),
        DeliveryCommand::Cancel { interaction_id } => live::delivery_cancel(&interaction_id)
            .and_then(|response| serde_json::to_value(response).map_err(std::io::Error::other)),
        DeliveryCommand::Withdraw { interaction_id } => live::delivery_withdraw(&interaction_id)
            .and_then(|response| serde_json::to_value(response).map_err(std::io::Error::other)),
        DeliveryCommand::Capabilities { target } => live::delivery_capabilities(&target)
            .and_then(|response| serde_json::to_value(response).map_err(std::io::Error::other)),
    }
    .map_err(control_error)?;
    serde_json::to_string(&value)
        .map(|json| format!("{json}\n"))
        .map_err(cli_error)
}

pub(crate) fn handle(command: &Command) -> Result<String, CliError> {
    if std::env::var_os("WARDIAN_SESSION_ID").is_some_and(|value| !value.is_empty()) {
        return Err(CliError::generic(
            "resource admission requires a local owner terminal outside an agent session",
        ));
    }
    let home = wardian_core::paths::wardian_home()
        .ok_or_else(|| CliError::generic("resource admission requires a Wardian home"))?;
    let response = handle_at(command, &home)?;
    serde_json::to_string_pretty(&response)
        .map(|body| format!("{body}\n"))
        .map_err(cli_error)
}

fn handle_at(command: &Command, home: &Path) -> Result<Value, CliError> {
    let path = admission_db_path(home);
    let response = match command {
        Command::Status { key } => status(&path, key.as_deref())?,
        Command::SetPolicy { file } => {
            let bytes = std::fs::read(file).map_err(cli_error)?;
            let policy: ResourcePolicy = serde_json::from_slice(&bytes).map_err(cli_error)?;
            policy.validate().map_err(cli_error)?;
            std::fs::create_dir_all(home).map_err(cli_error)?;
            let revision = AdmissionStore::open(&path)
                .and_then(|mut store| store.set_policy(&policy))
                .map_err(cli_error)?;
            json!({ "version": 1, "policy_revision": revision, "policy": policy })
        }
        Command::Cancel { key } => {
            if !path.try_exists().map_err(cli_error)? {
                return Err(CliError::generic(
                    "resource admission has no recorded requests",
                ));
            }
            let state = AdmissionStore::open(&path)
                .and_then(|mut store| store.cancel(key))
                .map_err(cli_error)?;
            json!({ "version": 1, "key": key, "state": state })
        }
    };
    Ok(response)
}

fn status(path: &Path, key: Option<&str>) -> Result<Value, CliError> {
    let store = path
        .try_exists()
        .map_err(cli_error)?
        .then(|| AdmissionStore::open_read_only(path))
        .transpose()
        .map_err(cli_error)?;
    let Some(store) = store else {
        return Ok(match key {
            Some(key) => json!({ "version": 1, "key": key, "entry": null }),
            None => json!({
                "version": 1, "policy": ResourcePolicy::default(), "policy_revision": null,
                "dispatch_order": [], "entries": [],
            }),
        });
    };
    if let Some(key) = key {
        let entry = store.entry(key).map_err(cli_error)?.map(entry_view);
        return Ok(json!({ "version": 1, "key": key, "entry": entry }));
    }
    let snapshot = store
        .snapshot(chrono::Utc::now().timestamp_millis())
        .map_err(cli_error)?;
    let entries = snapshot
        .entries
        .into_iter()
        .map(entry_view)
        .collect::<Vec<_>>();
    Ok(json!({
        "version": 1, "policy": snapshot.policy, "policy_revision": snapshot.policy_revision,
        "dispatch_order": snapshot.dispatch_order, "entries": entries,
    }))
}

fn entry_view(entry: AdmissionEntry) -> Value {
    let request = entry.request;
    json!({
        "key": request.key, "owner": request.owner, "project": request.project,
        "provider": request.provider, "lane": request.lane,
        "state": entry.state, "reservation_attempt": entry.attempt, "reason": entry.reason,
        "queued_at_ms": entry.queued_at_ms, "deadline_at_ms": entry.deadline_at_ms,
        "eligible_at_ms": entry.eligible_at_ms,
        "measured": entry.measured, "measured_at_ms": entry.measured_at_ms,
        "estimated_microunits": entry.estimated_microunits,
        "actual_cost_microunits": null, "cancellation_requested": entry.cancellation_requested,
        "dispatch_attempt_id": entry.dispatch_attempt_id, "submitted_at_ms": entry.submitted_at_ms,
        "closure": entry.closure,
    })
}

fn cli_error(error: impl std::fmt::Display) -> CliError {
    CliError::generic(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wardian_core::resource_admission::{AdmissionRequest, Lane};

    #[test]
    fn queue_view_is_read_only_and_omits_the_input_digest() {
        let home = tempfile::tempdir().unwrap();
        let path = admission_db_path(home.path());
        assert_eq!(status(&path, None).unwrap()["policy_revision"], Value::Null);
        assert!(!path.exists());
        let request = AdmissionRequest {
            key: "synthetic-request".into(),
            owner: "operator".into(),
            project: "synthetic-project".into(),
            provider: "codex".into(),
            input_digest: "a".repeat(64),
            lane: Lane::Interactive,
        };
        AdmissionStore::open(&path)
            .unwrap()
            .enroll(&request, 1)
            .unwrap();
        let fresh = status(&path, Some(&request.key)).unwrap();
        assert_eq!(fresh["entry"]["state"], "pending");
        assert_eq!(fresh["entry"]["reservation_attempt"], 0);
        assert!(!fresh.to_string().contains(&request.input_digest));
        handle_at(
            &Command::Cancel {
                key: request.key.clone(),
            },
            home.path(),
        )
        .unwrap();
        assert_eq!(
            status(&path, Some(&request.key)).unwrap()["entry"]["state"],
            "cancelled"
        );
        assert_eq!(status(&path, None).unwrap()["entries"], json!([]));
    }
}

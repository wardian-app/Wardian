//! Historical attachment proof for ordinary Codex spawns left unconfirmed.
use super::{
    read_plan_for, read_receipt, storage_unavailable, validate_request, with_unowned_session,
    Blocker, Finalized, Request,
};
use crate::models::AgentConfig;
use crate::native_transport::NativeSessionBinding;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

#[derive(Debug, PartialEq, Eq)]
pub struct Proof {
    pub launch_context: String,
    /// If shutdown withdrew the attached binding, a completed turn must fall
    /// after the unconfirmed result and before that withdrawal.
    pub completed_turn_window: Option<(i64, i64)>,
    binding: NativeSessionBinding,
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_spawn_saved_registration_audit (
            operation_id TEXT PRIMARY KEY,
            original_attempt_id TEXT NOT NULL,
            original_error_code TEXT NOT NULL,
            original_error_message TEXT,
            confirmed_model TEXT NOT NULL,
            native_session_id TEXT NOT NULL,
            provider_generation INTEGER NOT NULL,
            proof_kind TEXT NOT NULL,
            finalized_at TEXT NOT NULL
        )",
    )
}

fn read_proof(
    conn: &Connection,
    request: &Request,
    config: &AgentConfig,
) -> Result<Proof, Blocker> {
    let plan = read_plan_for(conn, request, true)?;
    let operation = &plan.operation;
    let native = plan.provider_session_id.as_deref().ok_or_else(unverified)?;
    if operation.error_code.as_deref() != Some("launch_outcome_unconfirmed")
        || config.session_id != operation.agent_id
        || config.session_name != operation.agent_name
        || config.provider != "codex"
        || config.agent_class != operation.class
        || Some(config.folder.as_str()) != plan.prepared_workspace.as_deref()
        || config.resume_session.as_deref() != Some(native)
        || config.model.as_deref() != Some(&request.expected_model)
        || conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_spawn_codex_launch_audit WHERE operation_id=?1)
                OR EXISTS(SELECT 1 FROM native_session_bindings AS other
                    WHERE other.target_agent_id<>?2 AND other.provider='codex'
                      AND json_extract(other.binding_json, '$.provider_session_id')=?3
                      AND other.generation=(SELECT MAX(latest.generation) FROM native_session_bindings AS latest
                          WHERE latest.target_agent_id=other.target_agent_id))",
            params![request.operation_id, operation.agent_id, native],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(unverified());
    }
    let binding = crate::db::latest_native_session_binding_with_conn(conn, &operation.agent_id)?
        .ok_or_else(unverified)?;
    let millis = |value: &str| {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|time| time.timestamp_millis())
    };
    let observed = millis(&binding.observed_at).ok_or_else(unverified)?;
    let created = millis(&operation.created_at).ok_or_else(unverified)?;
    let outcome = millis(&operation.updated_at).ok_or_else(unverified)?;
    if binding.target_agent_id != operation.agent_id
        || binding.generation == 0
        || binding.provider != "codex"
        || binding.transport != "codex_app_server_ws"
        || observed < created
    {
        return Err(unverified());
    }
    let completed_turn_window = match binding.provider_session_id.as_deref() {
        Some(id) if id == native && observed <= outcome => None,
        None if observed > outcome
            && binding.capabilities
                == crate::native_transport::NativeTransportCapabilities::degraded(
                    "codex",
                    "codex_app_server_ws",
                ) =>
        {
            Some((outcome, observed))
        }
        _ => return Err(unverified()),
    };
    let launch_context = conn
        .query_row(
            "SELECT launch_context_json FROM agent_spawn_operations WHERE operation_id=?1",
            [&request.operation_id],
            |row| row.get::<_, Option<String>>(0),
        )?
        .ok_or_else(unverified)?;
    Ok(Proof {
        launch_context,
        completed_turn_window,
        binding,
    })
}

fn unverified() -> Blocker {
    Blocker::new(
        "spawn_recovery_saved_attachment_unverified",
        "The saved roster and historical Codex attachment do not prove this exact attempt.",
    )
}

/// Find a bounded set of interrupted ordinary registrations for startup to verify.
pub fn startup_requests() -> Result<Vec<Request>, Blocker> {
    crate::db::get_db_conn(|conn| {
        let mut select = conn.prepare(
            "SELECT operation_id,attempt_id,json_extract(request_json,'$.model')
             FROM agent_spawn_operations AS o
             WHERE o.provider='codex' AND o.state='outcome_unknown'
               AND o.error_code='launch_outcome_unconfirmed'
               AND o.attempt_id IS NOT NULL AND o.provider_session_id IS NOT NULL
               AND json_type(request_json,'$.model')='text'
               AND length(trim(json_extract(request_json,'$.model'))) > 0
               AND EXISTS(SELECT 1 FROM native_session_bindings b WHERE b.target_agent_id=o.planned_agent_id
                    AND b.provider='codex' AND b.transport='codex_app_server_ws')
             ORDER BY o.updated_at DESC, o.operation_id LIMIT 32",
        )?;
        let rows = select.query_map([], |row| {
            Ok(Request {
                operation_id: row.get(0)?,
                expected_attempt_id: row.get(1)?,
                expected_model: row.get(2)?,
                action: super::Action::FinalizeRegistered,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }).map_err(|_| storage_unavailable())
}

/// Read historical attachment proof before inspecting the matching rollout.
pub fn plan(request: &Request, config: &AgentConfig) -> Result<Proof, Blocker> {
    validate_request(request)?;
    crate::db::get_db_conn(|conn| Ok(read_proof(conn, request, config)))
        .map_err(|_| storage_unavailable())?
}

/// The caller holds the roster barrier and has verified the exact rollout in
/// its original storage authority. Commit only metadata and its typed audit.
pub fn finalize(
    request: &Request,
    config: &AgentConfig,
    proof: &Proof,
) -> Result<Finalized, Blocker> {
    if let Some(receipt) = super::committed_receipt(request)? {
        return Ok(receipt);
    }
    let native = config.resume_session.as_deref().ok_or_else(unverified)?;
    with_unowned_session(&config.session_id, native, || {
        crate::db::get_db_conn(|conn| Ok(finalize_with_conn(conn, request, config, proof)))
            .map_err(|_| storage_unavailable())?
    })
}

fn finalize_with_conn(
    conn: &Connection,
    request: &Request,
    config: &AgentConfig,
    proof: &Proof,
) -> Result<Finalized, Blocker> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if let Some(receipt) = read_receipt(&tx, request)? {
        return Ok(receipt);
    }
    if &read_proof(&tx, request, config)? != proof {
        return Err(unverified());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let proof_kind = if proof.completed_turn_window.is_some() {
        "completed_rollout"
    } else {
        "attached_binding"
    };
    tx.execute(
        "INSERT INTO agent_spawn_saved_registration_audit
         SELECT operation_id,attempt_id,error_code,error_message,?2,provider_session_id,?3,?4,?5
         FROM agent_spawn_operations WHERE operation_id=?1",
        params![
            request.operation_id,
            request.expected_model,
            proof.binding.generation,
            proof_kind,
            now
        ],
    )?;
    super::commit_registered_claim(&tx, request, &config.session_id, &config.session_name, &now)?;
    if super::super::restore_is_excluded_with_conn(&tx, &config.session_id)? {
        return Err(Blocker::new(
            "spawn_recovery_competing_disposition",
            "Another durable operation still excludes this agent from restoration.",
        ));
    }
    let receipt = read_receipt(&tx, request)?.ok_or_else(storage_unavailable)?;
    tx.commit()?;
    Ok(receipt)
}

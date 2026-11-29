//! Operator abandonment retains the attempt and its audit while releasing only its name.
use super::{
    canonical_uuid, read_uncertain, storage_unavailable, witnessed_launch, AgentSpawnPlan, Blocker,
};
use crate::conversation_lease::{self, PersistedConversationLeaseGuard};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Request {
    pub operation_id: String,
    pub expected_attempt: String,
    pub expected_provider_session: Option<String>,
    pub confirm_no_provider_effect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Receipt {
    pub schema: u8,
    pub operation_id: String,
    pub attempt_id: String,
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    pub abandoned_at: String,
}

pub enum Admission {
    Committed(Receipt),
    Pending(Box<Plan>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub spawn: AgentSpawnPlan,
    pub launch_context: String,
    pub recorded_pid: Option<u32>,
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_spawn_abandon_audit (
            operation_id TEXT PRIMARY KEY,
            attempt_id TEXT NOT NULL,
            provider_session_id TEXT,
            lease_acquisition_id TEXT NOT NULL,
            original_error_code TEXT,
            original_error_message TEXT,
            abandoned_at TEXT NOT NULL
         )",
    )
}

fn validate(request: &Request) -> Result<(), Blocker> {
    if !request.confirm_no_provider_effect {
        return Err(Blocker::new(
            "spawn_abandon_confirmation_required",
            "Verify the exact Codex session has no provider effect and explicitly confirm.",
        ));
    }
    for value in [&request.operation_id, &request.expected_attempt]
        .into_iter()
        .chain(request.expected_provider_session.iter())
    {
        if canonical_uuid(value, "abandon identity").as_ref() != Ok(value) {
            return Err(Blocker::new(
                "spawn_recovery_invalid_identity",
                "Expected canonical operation, attempt and Codex session UUIDs.",
            ));
        }
    }
    Ok(())
}

fn read_receipt(conn: &Connection, request: &Request) -> Result<Option<Receipt>, Blocker> {
    let receipt = conn
        .query_row(
            "SELECT a.attempt_id,a.provider_session_id,a.abandoned_at,o.planned_agent_id
             FROM agent_spawn_abandon_audit a JOIN agent_spawn_operations o
             ON a.operation_id=o.operation_id WHERE a.operation_id=?1
             AND o.state='failed' AND o.error_code='spawn_abandoned_by_operator'",
            [&request.operation_id],
            |row| {
                Ok(Receipt {
                    schema: crate::control::CONTROL_SCHEMA,
                    operation_id: request.operation_id.clone(),
                    attempt_id: row.get(0)?,
                    provider_session_id: row.get(1)?,
                    abandoned_at: row.get(2)?,
                    agent_id: row.get(3)?,
                })
            },
        )
        .optional()?;
    if receipt.as_ref().is_some_and(|receipt| {
        receipt.attempt_id != request.expected_attempt
            || receipt.provider_session_id != request.expected_provider_session
    }) {
        return Err(Blocker::new(
            "spawn_recovery_receipt_mismatch",
            "Abandonment was recorded for a different attempt or Codex session.",
        ));
    }
    Ok(receipt)
}

pub fn provider_effect() -> Blocker {
    Blocker::new(
        "spawn_abandon_provider_effect",
        "Provider session evidence exists. The operation and name remain reserved.",
    )
}

fn read_plan(conn: &Connection, request: &Request) -> Result<Plan, Blocker> {
    let plan = read_uncertain(conn, &request.operation_id, &request.expected_attempt)?;
    if plan.provider_session_id != request.expected_provider_session
        || canonical_uuid(&plan.operation.agent_id, "planned agent id").as_ref()
            != Ok(&plan.operation.agent_id)
    {
        return Err(Blocker::new(
            "spawn_recovery_native_unverified",
            "The expected Codex session does not match the durable operation. Inspect spawn-status.",
        ));
    }
    let recorded_effect: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_spawn_operations WHERE operation_id=?1
             AND (bootstrap_receipt_json IS NOT NULL OR first_native_session_id IS NOT NULL))
         OR EXISTS(SELECT 1 FROM native_session_bindings WHERE target_agent_id=?2
             OR (provider='codex' AND json_extract(binding_json, '$.provider_session_id')=?3))",
        params![
            request.operation_id,
            plan.operation.agent_id,
            request.expected_provider_session
        ],
        |row| row.get(0),
    )?;
    if recorded_effect {
        return Err(provider_effect());
    }
    let summary = crate::db::get_agent_by_session_id_with_conn(conn, &plan.operation.agent_id)?;
    if summary.as_ref().is_some_and(|row| {
        row.session_name != plan.operation.agent_name
            || row.provider.as_deref() != Some("codex")
            || row.agent_class.as_deref() != Some(&plan.operation.class)
            || plan
                .prepared_workspace
                .as_ref()
                .is_some_and(|prepared| row.workspace.as_ref() != Some(prepared))
    }) {
        return Err(Blocker::new(
            "spawn_abandon_agent_changed",
            "The persisted agent summary no longer matches the spawn.",
        ));
    }
    let launch_context = if request.expected_provider_session.is_some() {
        conn.query_row(
            "SELECT launch_context_json FROM agent_spawn_operations WHERE operation_id=?1",
            [&request.operation_id],
            |row| row.get::<_, Option<String>>(0),
        )?
        .ok_or_else(|| {
            Blocker::new(
                "spawn_abandon_provider_unverified",
                "No original Codex storage authority is recorded for this attempt.",
            )
        })?
    } else {
        // A missing ID is not absence. Only an exclusive-startup witness can
        // prove that this exact operation stopped before it could create one.
        witnessed_launch(conn, &request.operation_id)?
    };
    Ok(Plan {
        spawn: plan,
        launch_context,
        recorded_pid: summary.and_then(|row| row.last_pid),
    })
}

/// Observe an exact committed abandonment before inspecting an agent or its name.
pub fn admit(request: &Request) -> Result<Admission, Blocker> {
    validate(request)?;
    crate::db::get_db_conn(|conn| {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;
        Ok(match read_receipt(&tx, request) {
            Ok(Some(receipt)) => Ok(Admission::Committed(receipt)),
            Ok(None) => read_plan(&tx, request).map(|plan| Admission::Pending(Box::new(plan))),
            Err(error) => Err(error),
        })
    })
    .map_err(|_| storage_unavailable())?
}

/// Commit under the exact acquisition. The app retains its roster and lifecycle
/// guards and has checked provider absence. The callback must only publish the
/// saved roster change. It must not access SQLite or acquire a lease.
pub fn commit(
    request: &Request,
    expected: &Plan,
    lease: &PersistedConversationLeaseGuard,
    publish_roster: impl FnOnce() -> Result<(), Blocker>,
) -> Result<Receipt, Blocker> {
    validate(request)?;
    conversation_lease::with_exact_codex_recovery_lease(
        lease.owner(),
        &expected.spawn.operation.agent_id,
        request
            .expected_provider_session
            .as_deref()
            .unwrap_or_default(),
        |_| {
            crate::db::get_db_conn(|conn| {
                Ok(commit_with_conn(
                    conn,
                    request,
                    expected,
                    &lease.owner().acquisition_id,
                    publish_roster,
                ))
            })
            .map_err(|_| storage_unavailable())?
        },
    )
    .map_err(|_| storage_unavailable())?
    .ok_or_else(|| {
        Blocker::new(
            "spawn_recovery_lease_conflict",
            "The exact abandonment lease is no longer current.",
        )
    })?
}

fn commit_with_conn(
    conn: &Connection,
    request: &Request,
    expected: &Plan,
    acquisition_id: &str,
    publish_roster: impl FnOnce() -> Result<(), Blocker>,
) -> Result<Receipt, Blocker> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if let Some(receipt) = read_receipt(&tx, request)? {
        return Ok(receipt);
    }
    let plan = read_plan(&tx, request)?;
    if &plan != expected {
        return Err(Blocker::new(
            "spawn_abandon_agent_changed",
            "The exact spawn changed after the provider check.",
        ));
    }
    let operation = &plan.spawn.operation;
    let now = chrono::Utc::now().to_rfc3339();
    tx.execute(
        "INSERT INTO agent_spawn_abandon_audit VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![
            request.operation_id,
            request.expected_attempt,
            request.expected_provider_session,
            acquisition_id,
            operation.error_code,
            operation.error_message,
            now
        ],
    )?;
    tx.execute(
        "UPDATE agent_spawn_operations SET state='failed', updated_at=?2,
             error_code='spawn_abandoned_by_operator',
             error_message='Operator verified no provider effect and abandoned this spawn.'
         WHERE operation_id=?1",
        params![request.operation_id, now],
    )?;
    // Keep the SQLite parent for existing status events. NULL relinquishes the
    // unique name and removes this unregistered summary from roster reads.
    tx.execute(
        "UPDATE agents SET session_name=NULL, last_status=NULL, last_pid=NULL, is_off=1
         WHERE session_id=?1",
        [&operation.agent_id],
    )?;
    let released = tx.execute(
        "DELETE FROM agent_name_claims WHERE session_name=?1 AND owner_kind='operation' AND owner_id=?2",
        params![operation.agent_name, request.operation_id],
    )?;
    if released != 1 {
        return Err(storage_unavailable());
    }
    // On failure after the physical roster write, the operation and its claim
    // survive. Retrying the same request can complete with the roster absent.
    publish_roster()?;
    tx.commit()?;
    Ok(Receipt {
        schema: crate::control::CONTROL_SCHEMA,
        operation_id: request.operation_id.clone(),
        attempt_id: request.expected_attempt.clone(),
        agent_id: operation.agent_id.clone(),
        provider_session_id: request.expected_provider_session.clone(),
        abandoned_at: now,
    })
}

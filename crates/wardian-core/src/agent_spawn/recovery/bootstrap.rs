//! Evidence for an existing Codex thread whose first owner never reached RPC.
use super::{read_uncertain, storage_unavailable, validate_request, Action, Blocker, Request};
use crate::agent_spawn::AgentSpawnPlan;
use crate::conversation_lease::{
    inspect_leases_locked, release_lease_owner_persisted, ConversationLeaseOwner,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Artifact {
    pub native_id: String,
    pub sha256: String,
    pub bytes: u32,
    pub file_identity: String,
    pub relative_path: String,
}

/// The local writer has reserved a new native identity before exposing its
/// filename. Completion requires the physical revision of that exact write.
pub struct LocalBootstrapWrite {
    operation_id: String,
    attempt_id: String,
    native_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ClosedBootstrap {
    pub artifact: Artifact,
    pub saved_summary: Option<SavedSummary>,
    generation: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SavedSummary {
    pub last_pid: Option<u32>,
    created_at: Option<String>,
    last_status_at: Option<String>,
    is_off: bool,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct SpawnClaim {
    pub operation_id: String,
    pub attempt_id: String,
}

#[derive(Debug)]
pub struct StartingBootstrap {
    operation_id: String,
    attempt_id: String,
    generation: u64,
    lease_owner: ConversationLeaseOwner,
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_spawn_codex_bootstrap_witnesses (
             operation_id TEXT PRIMARY KEY,
             attempt_id TEXT NOT NULL,
             agent_id TEXT NOT NULL,
             provider_session_id TEXT NOT NULL,
             rollout_sha256 TEXT NOT NULL,
             rollout_bytes INTEGER NOT NULL,
             rollout_file_identity TEXT NOT NULL,
             rollout_relative_path TEXT NOT NULL,
             owner_generation INTEGER,
             closed_without_rpc INTEGER NOT NULL DEFAULT 0,
             invalidated INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS agent_spawn_bootstrap_agent
             ON agent_spawn_codex_bootstrap_witnesses(agent_id) WHERE invalidated=0;
         CREATE INDEX IF NOT EXISTS agent_spawn_bootstrap_native
             ON agent_spawn_codex_bootstrap_witnesses(provider_session_id COLLATE NOCASE)",
    )
}

/// Drop ephemeral first-owner evidence after the operation is durable.
pub(crate) fn retire(conn: &Connection, operation_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM agent_spawn_codex_bootstrap_witnesses WHERE operation_id=?1",
        [operation_id],
    )?;
    Ok(())
}

/// Preserve uncertain operations across restart while clearing obsolete proofs.
pub(super) fn retire_terminal(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM agent_spawn_codex_bootstrap_witnesses AS w
         WHERE EXISTS(SELECT 1 FROM agent_spawn_operations o
             WHERE o.operation_id=w.operation_id AND o.state IN ('registered','failed'))",
        [],
    )?;
    Ok(())
}

/// Reserve the exact local artifact before making its name visible. A crash
/// before completion never supplies a bootstrap recovery witness.
pub fn reserve_local_write(
    operation_id: &str,
    attempt_id: &str,
    native_id: &str,
    sha256: &str,
    bytes: u32,
    relative_path: &str,
) -> Result<Option<LocalBootstrapWrite>, Blocker> {
    if !valid_native_artifact(native_id, sha256, bytes, relative_path) {
        return Err(unproved());
    }
    crate::db::get_db_conn(|conn| {
        let inserted = conn.execute(
            "INSERT INTO agent_spawn_codex_bootstrap_witnesses (
                operation_id,attempt_id,agent_id,provider_session_id,rollout_sha256,rollout_bytes,
                rollout_file_identity,rollout_relative_path
             ) SELECT o.operation_id,o.attempt_id,o.planned_agent_id,?3,?4,?5,'',?6
               FROM agent_spawn_operations o JOIN agent_name_claims c ON c.session_name=o.session_name
               WHERE o.operation_id=?1 AND o.attempt_id=?2
                 AND (o.provider_session_id IS NULL OR o.provider_session_id=?3)
                 AND o.provider='codex' AND o.state='launching'
                 AND o.bootstrap_receipt_json IS NULL AND o.first_native_session_id IS NULL
                 AND c.owner_kind='operation' AND c.owner_id=o.operation_id
                 AND NOT EXISTS(SELECT 1 FROM agent_spawn_codex_launch_audit a WHERE a.operation_id=o.operation_id)
             ON CONFLICT(operation_id) DO NOTHING",
            params![operation_id, attempt_id, native_id, sha256, bytes, relative_path],
        )?;
        Ok((inserted == 1).then(|| LocalBootstrapWrite {
            operation_id: operation_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            native_id: native_id.to_owned(),
        }))
    })
    .map_err(|_| storage_unavailable())
}

/// Complete evidence only after the writer has validated the created file.
pub fn finish_local_write(write: LocalBootstrapWrite, revision: &str) -> Result<(), Blocker> {
    if revision.len() != 64 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(unproved());
    }
    crate::db::get_db_conn(|conn| {
        conn.execute(
            "UPDATE agent_spawn_codex_bootstrap_witnesses AS w SET rollout_file_identity=?4
             WHERE w.operation_id=?1 AND w.attempt_id=?2 AND w.provider_session_id=?3
               AND w.invalidated=0 AND w.rollout_file_identity=''
               AND EXISTS(SELECT 1 FROM agent_spawn_operations o
                   WHERE o.operation_id=w.operation_id AND o.attempt_id=w.attempt_id
                     AND o.state='launching' AND o.bootstrap_receipt_json IS NULL)",
            params![
                write.operation_id,
                write.attempt_id,
                write.native_id,
                revision
            ],
        )?;
        Ok(())
    })
    .map_err(|_| storage_unavailable())
}

/// Bind one cold owner before it can start a process. If another owner is
/// attempted for the original record, the old closure cannot authorize resume.
pub fn bind_first_owner(
    agent_id: &str,
    native_id: Option<&str>,
    generation: u64,
    claim: Option<&SpawnClaim>,
    lease_owner: Option<&ConversationLeaseOwner>,
) -> Result<Option<StartingBootstrap>, Blocker> {
    if generation == 0 {
        return Err(unproved());
    }
    inspect_leases_locked(|leases| {
        let now = chrono::Utc::now();
        let owner = lease_owner.filter(|owner| leases.iter().any(|lease| {
            lease.owner() == **owner
                && lease.owner_kind == "provider_spawn"
                && lease.mode == "lifecycle_transition"
                && lease.provider == "codex"
                && lease.agent_id == agent_id
                && Some(lease.resume_session.as_str()) == native_id
                && chrono::DateTime::parse_from_rfc3339(&lease.expires_at)
                    .is_ok_and(|expiry| expiry > now)
        }));
        crate::db::get_db_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            fence_competing_owner(&tx, agent_id, native_id, claim)?;
            let Some((owner, claim)) = owner.zip(claim) else {
                tx.commit()?;
                return Ok(None);
            };
            let candidate: Option<(String, String)> = tx.query_row(
                "UPDATE agent_spawn_codex_bootstrap_witnesses AS w SET owner_generation=?3
                 WHERE invalidated=0 AND owner_generation IS NULL AND provider_session_id=?2
                   AND rollout_file_identity<>''
                   AND EXISTS(SELECT 1 FROM agent_spawn_operations o JOIN agent_name_claims c
                       ON c.session_name=o.session_name
                       WHERE o.operation_id=w.operation_id AND o.attempt_id=w.attempt_id
                         AND o.planned_agent_id=?1 AND o.provider_session_id=?2 AND o.state='launching'
                         AND o.operation_id=?4 AND o.attempt_id=?5
                         AND c.owner_kind='operation' AND c.owner_id=o.operation_id)
                 RETURNING operation_id,attempt_id",
                params![agent_id, native_id, generation, claim.operation_id, claim.attempt_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            tx.commit()?;
            Ok(candidate.map(|(operation_id, attempt_id)| StartingBootstrap {
                operation_id,
                attempt_id,
                generation,
                lease_owner: owner.clone(),
            }))
        }).map_err(|_| storage_unavailable())
    }).map_err(|_| storage_unavailable())?
}

/// Invalidate any competing original witness before mutating a managed home.
pub fn fence_owner_preparation(
    agent_id: &str,
    native_id: Option<&str>,
    claim: Option<&SpawnClaim>,
) -> Result<(), Blocker> {
    crate::db::get_db_conn(|conn| {
        fence_competing_owner(conn, agent_id, native_id, claim)?;
        Ok(())
    })
    .map_err(|_| storage_unavailable())
}

fn fence_competing_owner(
    conn: &Connection,
    agent_id: &str,
    native_id: Option<&str>,
    claim: Option<&SpawnClaim>,
) -> rusqlite::Result<()> {
    let operation = claim.map(|claim| claim.operation_id.as_str());
    let attempt = claim.map(|claim| claim.attempt_id.as_str());
    conn.execute(
        "UPDATE agent_spawn_codex_bootstrap_witnesses AS w SET invalidated=1
             WHERE invalidated=0 AND (w.agent_id=?1 OR w.provider_session_id=?2 COLLATE NOCASE)
               AND EXISTS(SELECT 1 FROM agent_spawn_operations o
                   WHERE o.operation_id=w.operation_id AND o.attempt_id=w.attempt_id
                     AND o.state IN ('launching','outcome_unknown')
                     AND (w.owner_generation IS NOT NULL OR o.state<>'launching'
                          OR w.provider_session_id IS NOT ?2 OR o.planned_agent_id<>?1
                          OR w.operation_id IS NOT ?3 OR w.attempt_id IS NOT ?4))",
        params![agent_id, native_id, operation, attempt],
    )?;
    Ok(())
}

/// Check the exact native lease after direct-headless authorization and
/// before any process or mutable thread effect. Unrelated resumes keep their
/// existing admission rules.
pub fn fence_direct_resume(
    native_id: &str,
    owner: Option<&crate::conversation_lease::ConversationLeaseOwner>,
) -> Result<(), Blocker> {
    crate::conversation_lease::inspect_leases_locked(|leases| {
        let now = chrono::Utc::now();
        crate::db::get_db_conn(|conn| {
            Ok((|| -> Result<(), Blocker> {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                let protected: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1
                       FROM agent_spawn_codex_bootstrap_witnesses w
                       JOIN agent_spawn_operations o ON o.operation_id=w.operation_id
                       WHERE w.provider_session_id=?1 COLLATE NOCASE
                         AND o.state IN ('preparing','launching','outcome_unknown')
                         AND (o.attempt_id=w.attempt_id OR EXISTS(
                             SELECT 1 FROM agent_spawn_codex_launch_audit a
                             WHERE a.operation_id=o.operation_id
                               AND a.accepted_attempt_id=o.attempt_id
                               AND a.action='resume_bootstrap')))",
                    [native_id],
                    |row| row.get(0),
                )?;
                if !protected {
                    return Ok(());
                }

                let blocked = || {
                    Blocker::new(
                        "spawn_recovery_bootstrap_lease_conflict",
                        "The Codex thread is reserved by an unresolved bootstrap.",
                    )
                };
                let owner = owner.ok_or_else(blocked)?;
                let mut active = leases.iter().filter(|lease| {
                    lease.provider == "codex"
                        && lease.resume_session.eq_ignore_ascii_case(native_id)
                        && chrono::DateTime::parse_from_rfc3339(&lease.expires_at)
                            .is_ok_and(|expiry| expiry > now)
                });
                let lease = active
                    .next()
                    .filter(|lease| lease.owner() == *owner)
                    .ok_or_else(blocked)?;
                if active.next().is_some() || lease.mode == "lifecycle_transition" {
                    return Err(blocked());
                }
                tx.execute(
                    "UPDATE agent_spawn_codex_bootstrap_witnesses AS w SET invalidated=1
                     WHERE invalidated=0 AND provider_session_id=?1 COLLATE NOCASE
                       AND EXISTS(SELECT 1 FROM agent_spawn_operations o
                           WHERE o.operation_id=w.operation_id AND o.attempt_id=w.attempt_id
                             AND o.state IN ('launching','outcome_unknown'))",
                    [native_id],
                )?;
                tx.commit()?;
                Ok(())
            })())
        })
        .map_err(|_| storage_unavailable())?
    })
    .map_err(|_| storage_unavailable())?
}

/// The caller owns this captured child and has verified its whole job exited
/// before any proxy or controller RPC was attempted.
pub fn witness_exit_before_rpc(owner: StartingBootstrap) -> Result<(), Blocker> {
    let closed = crate::db::get_db_conn(|conn| {
        Ok(conn.execute(
            "UPDATE agent_spawn_codex_bootstrap_witnesses AS w SET closed_without_rpc=1
             WHERE operation_id=?1 AND attempt_id=?2 AND owner_generation=?3 AND invalidated=0
               AND EXISTS(SELECT 1 FROM agent_spawn_operations o WHERE o.operation_id=w.operation_id
                           AND o.attempt_id=w.attempt_id AND o.provider_session_id=w.provider_session_id
                           AND o.state IN ('launching','outcome_unknown')
                           AND o.first_native_session_id IS NULL)",
            params![owner.operation_id, owner.attempt_id, owner.generation],
        )? == 1)
    })
    .map_err(|_| storage_unavailable())?;
    if closed {
        release_lease_owner_persisted(&owner.lease_owner).map_err(|_| storage_unavailable())?;
    }
    Ok(())
}

pub(super) fn read_original(
    conn: &Connection,
    request: &Request,
) -> Result<(AgentSpawnPlan, ClosedBootstrap, String), Blocker> {
    validate_request(request)?;
    if request.action != Action::ResumeBootstrap {
        return Err(unproved());
    }
    let plan = read_uncertain(conn, &request.operation_id, &request.expected_attempt_id)?;
    let native = plan.provider_session_id.as_deref().ok_or_else(unproved)?;
    let (artifact, generation, context) = conn.query_row(
        "SELECT w.provider_session_id,w.rollout_sha256,w.rollout_bytes,w.rollout_file_identity,w.rollout_relative_path,w.owner_generation,
                o.launch_context_json
         FROM agent_spawn_codex_bootstrap_witnesses w JOIN agent_spawn_operations o
           ON o.operation_id=w.operation_id AND o.attempt_id=w.attempt_id
         WHERE w.operation_id=?1 AND w.provider_session_id=?2 AND w.invalidated=0
           AND w.closed_without_rpc=1 AND o.bootstrap_receipt_json IS NULL
           AND o.first_native_session_id IS NULL
           AND NOT EXISTS(SELECT 1 FROM native_session_bindings b
                  WHERE (b.target_agent_id=o.planned_agent_id
                         OR json_extract(b.binding_json,'$.provider_session_id')=w.provider_session_id COLLATE NOCASE))
           AND NOT EXISTS(SELECT 1 FROM agent_spawn_codex_launch_audit a
                  WHERE a.operation_id=o.operation_id)",
        params![request.operation_id, native],
        |row| Ok((Artifact { native_id: row.get(0)?, sha256: row.get(1)?, bytes: row.get(2)?, file_identity: row.get(3)?, relative_path: row.get(4)? },
                   row.get::<_, u64>(5)?, row.get::<_, String>(6)?)),
    ).optional()?.ok_or_else(unproved)?;
    if !valid_artifact(&artifact)
        || generation == 0
        || context.is_empty()
        || plan.prepared_workspace.as_deref().is_none_or(str::is_empty)
        || plan.request.model.as_deref() != Some(&request.expected_model)
    {
        return Err(unproved());
    }
    let saved_summary = read_saved_summary(conn, &plan)?;
    Ok((
        plan,
        ClosedBootstrap {
            artifact,
            generation,
            saved_summary,
        },
        context,
    ))
}

fn read_saved_summary(
    conn: &Connection,
    plan: &AgentSpawnPlan,
) -> Result<Option<SavedSummary>, Blocker> {
    let operation = &plan.operation;
    let other_name_claim: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents WHERE session_id<>?1 AND session_name=?2 COLLATE NOCASE)",
        params![operation.agent_id, operation.agent_name],
        |row| row.get(0),
    )?;
    if other_name_claim {
        return Err(unproved());
    }
    let Some(row) = crate::db::get_agent_by_session_id_with_conn(conn, &operation.agent_id)? else {
        return Ok(None);
    };
    if row.session_name != operation.agent_name
        || row.provider.as_deref() != Some("codex")
        || row.agent_class.as_deref() != Some(operation.class.as_str())
        || row.workspace != plan.prepared_workspace
    {
        return Err(unproved());
    }
    Ok(Some(SavedSummary {
        last_pid: row.last_pid,
        created_at: row.created_at,
        last_status_at: row.last_status_at,
        is_off: row.is_off,
    }))
}

fn valid_artifact(artifact: &Artifact) -> bool {
    valid_native_artifact(
        &artifact.native_id,
        &artifact.sha256,
        artifact.bytes,
        &artifact.relative_path,
    ) && artifact.file_identity.len() == 64
        && artifact
            .file_identity
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
}

fn valid_native_artifact(native_id: &str, sha256: &str, bytes: u32, relative_path: &str) -> bool {
    if super::canonical_uuid(native_id, "Codex native ID").as_deref() != Ok(native_id)
        || !(1..=8192).contains(&bytes)
        || sha256.len() != 64
        || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        || relative_path.len() > 96
    {
        return false;
    }
    let components: Vec<_> = relative_path.split('/').collect();
    let ["sessions", year, month, day, filename] = components.as_slice() else {
        return false;
    };
    [(year, 4), (month, 2), (day, 2)]
        .into_iter()
        .all(|(value, width)| value.len() == width && value.bytes().all(|b| b.is_ascii_digit()))
        && filename.starts_with("rollout-")
        && filename.ends_with(&format!("-{native_id}.jsonl"))
        && filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn unproved() -> Blocker {
    Blocker::new(
        "spawn_recovery_bootstrap_unverified",
        "The operation does not prove an exact local bootstrap and a closed pre-RPC owner.",
    )
}

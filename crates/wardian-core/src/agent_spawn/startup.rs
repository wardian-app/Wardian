//! The one durable decision between cancelling an attempt and publishing it.
//!
//! An attempt has at most one decision row, so cancellation and publication
//! cannot both win. A cancellation is written before any process is signalled.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const PUBLISHED: &str = "published";

/// How far an accepted cancellation has provably got.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StartupCancellation {
    /// The attempt may not publish. Its processes are not yet known to be gone.
    Requested,
    /// The attempt ended before it reached its first process.
    NoStart,
    /// Every process tree the attempt reached was joined.
    ProcessesJoined,
}

impl StartupCancellation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::NoStart => "no_start",
            Self::ProcessesJoined => "processes_joined",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Requested, Self::NoStart, Self::ProcessesJoined]
            .into_iter()
            .find(|stage| stage.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelDecision {
    Cancelled,
    /// Publication won. The agent is an ordinary agent now.
    Published,
    AttemptChanged,
    NotLaunching,
    UnsupportedProvider,
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS agent_spawn_startup_decisions (
            operation_id TEXT NOT NULL,
            attempt_id TEXT NOT NULL,
            decision TEXT NOT NULL CHECK (decision IN (
                'published', 'requested', 'no_start', 'processes_joined'
            )),
            updated_at TEXT NOT NULL,
            PRIMARY KEY (operation_id, attempt_id)
        )",
        [],
    )
    .map(|_| ())
}

fn decision(
    conn: &Connection,
    operation_id: &str,
    attempt_id: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT decision FROM agent_spawn_startup_decisions
         WHERE operation_id = ?1 AND attempt_id = ?2",
        params![operation_id, attempt_id],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn cancellation(
    conn: &Connection,
    operation_id: &str,
    attempt_id: &str,
) -> rusqlite::Result<Option<StartupCancellation>> {
    Ok(decision(conn, operation_id, attempt_id)?
        .as_deref()
        .and_then(StartupCancellation::parse))
}

fn decide(
    conn: &Connection,
    operation_id: &str,
    attempt_id: &str,
    decision: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO agent_spawn_startup_decisions(operation_id, attempt_id, decision, updated_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            operation_id,
            attempt_id,
            decision,
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        ],
    )
    .map(|_| ())
}

/// Forbid one exact launching attempt from publishing. Repeating an accepted
/// cancellation succeeds, including after its worker has ended.
pub fn request_cancellation(
    operation_id: &str,
    expected_attempt: &str,
) -> Result<Option<CancelDecision>, String> {
    let operation_id = super::canonical_uuid(operation_id, "operation id")?;
    crate::db::get_db_conn(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let Some((attempt, provider, state)) = tx
            .query_row(
                "SELECT attempt_id, provider, state FROM agent_spawn_operations
                 WHERE operation_id = ?1",
                params![operation_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        if attempt.as_deref() != Some(expected_attempt) {
            return Ok(Some(CancelDecision::AttemptChanged));
        }
        if provider != "codex" {
            return Ok(Some(CancelDecision::UnsupportedProvider));
        }
        let decided = decision(&tx, &operation_id, expected_attempt)?;
        let result = match decided.as_deref() {
            Some(PUBLISHED) if matches!(state.as_str(), "launching" | "registered") => {
                CancelDecision::Published
            }
            Some(PUBLISHED) => CancelDecision::NotLaunching,
            Some(_) => CancelDecision::Cancelled,
            None if state == "launching" => {
                decide(
                    &tx,
                    &operation_id,
                    expected_attempt,
                    StartupCancellation::Requested.as_str(),
                )?;
                CancelDecision::Cancelled
            }
            None => CancelDecision::NotLaunching,
        };
        tx.commit()?;
        Ok(Some(result))
    })
    .map_err(|error| error.to_string())
}

/// Claim publication before the runtime first enters the roster. Returns false
/// when the attempt was cancelled or is no longer launching.
pub fn claim_publication(operation_id: &str, attempt_id: &str) -> Result<bool, String> {
    crate::db::get_db_conn(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let launching: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_spawn_operations
             WHERE operation_id = ?1 AND attempt_id = ?2 AND state = 'launching')",
            params![operation_id, attempt_id],
            |row| row.get(0),
        )?;
        if !launching || decision(&tx, operation_id, attempt_id)?.is_some() {
            return Ok(false);
        }
        decide(&tx, operation_id, attempt_id, PUBLISHED)?;
        tx.commit()?;
        Ok(true)
    })
    .map_err(|error| error.to_string())
}

/// Record positive closure evidence for an accepted cancellation. This changes
/// neither the operation state nor its name claim.
pub fn record_stopped(
    operation_id: &str,
    attempt_id: &str,
    evidence: StartupCancellation,
) -> Result<bool, String> {
    crate::db::get_db_conn(|conn| {
        Ok(conn.execute(
            "UPDATE agent_spawn_startup_decisions SET decision = ?3, updated_at = ?4
             WHERE operation_id = ?1 AND attempt_id = ?2 AND decision = 'requested'",
            params![
                operation_id,
                attempt_id,
                evidence.as_str(),
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ],
        )? == 1)
    })
    .map_err(|error| error.to_string())
}

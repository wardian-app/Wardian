//! Durable correlation for a registered automation attempt.

use crate::agent_lifecycle_intent::{read_intent, AgentLifecycleRecord, ExpectedActiveLifecycle};
use crate::agent_roster_proof::{canonical_id, ExpectedCurrent, ProofError};
use crate::paths::is_safe_path_component;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS automation_reservations (
            caller_id TEXT NOT NULL,
            audience TEXT NOT NULL,
            request_id TEXT NOT NULL,
            attempt_id TEXT NOT NULL UNIQUE,
            recipient_id TEXT NOT NULL,
            workflow_id TEXT NOT NULL,
            workflow_version TEXT NOT NULL,
            node_id TEXT NOT NULL,
            run_id TEXT NOT NULL UNIQUE,
            request_digest BLOB NOT NULL CHECK (length(request_digest) = 32),
            roster_authority TEXT NOT NULL,
            roster_revision INTEGER NOT NULL,
            recipient_incarnation INTEGER NOT NULL,
            lifecycle_revision INTEGER,
            dispatch_key TEXT,
            host_started INTEGER NOT NULL DEFAULT 0 CHECK (host_started IN (0, 1)),
            host_start_refused INTEGER NOT NULL DEFAULT 0 CHECK (host_start_refused IN (0, 1)),
            engine_blueprint_hash TEXT,
            PRIMARY KEY (caller_id, request_id)
        );",
    )?;
    super::ensure_column(conn, "automation_reservations", "dispatch_key", "TEXT")?;
    super::ensure_column(
        conn,
        "automation_reservations",
        "host_started",
        "INTEGER NOT NULL DEFAULT 0 CHECK (host_started IN (0, 1))",
    )?;
    super::ensure_column(
        conn,
        "automation_reservations",
        "host_start_refused",
        "INTEGER NOT NULL DEFAULT 0 CHECK (host_start_refused IN (0, 1))",
    )?;
    super::ensure_column(
        conn,
        "automation_reservations",
        "engine_blueprint_hash",
        "TEXT",
    )?;
    Ok(())
}

/// Controller-created runs cannot use ordinary unbound resume.
pub const RUN_PREFIX: &str = "controller-";

/// Run paths can use case aliases on a case-insensitive filesystem.
pub fn is_controller_run_id(run_id: &str) -> bool {
    run_id
        .get(..RUN_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(RUN_PREFIX))
}

/// Lookup uses the original attempt and target, with the caller ID supplied
/// separately by the host's current authorization check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExactRequest {
    pub request_id: String,
    pub attempt_id: String,
    pub recipient_id: String,
}

impl ExactRequest {
    pub fn validate(&self) -> Result<(), ProofError> {
        if [&self.request_id, &self.attempt_id, &self.recipient_id]
            .into_iter()
            .all(|id| canonical_id(id))
        {
            Ok(())
        } else {
            Err(ProofError::InvalidId)
        }
    }
}

/// An immutable workflow invocation. The workflow version is the lowercase
/// SHA-256 of the exact definition validated by the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub exact: ExactRequest,
    pub workflow_id: String,
    pub workflow_version: String,
    pub node_id: String,
}

/// Local controller launch. Workspace, assignments and workflow files are
/// resolved exclusively from the owner grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRequest {
    pub invocation: Invocation,
    pub registration: ExpectedCurrent,
    pub active_lifecycle: ExpectedActiveLifecycle,
    #[serde(default)]
    pub input: serde_json::Value,
}

/// Read the original caller/attempt binding without accepting new work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupRequest {
    pub invocation: Invocation,
    pub registration: ExpectedCurrent,
}

/// Identity supplied by a trusted host after authenticating the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller<'a> {
    pub id: &'a str,
    pub audience: &'a str,
}

/// The original enrollment and lifecycle observations bound to the attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationBinding {
    pub authority: String,
    pub revision: u64,
    pub incarnation: u64,
    pub lifecycle_revision: Option<i64>,
}

/// Correlation metadata, separate from launch, provider, and inbox receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub invocation: Invocation,
    pub run_id: String,
    pub registration: RegistrationBinding,
    /// The owner initialized the exact run before authorizing its driver.
    pub host_started: bool,
    /// The original owner definitively refused the prepared engine handoff.
    #[serde(default)]
    pub host_start_refused: bool,
    pub provider: ProviderDisposition,
    pub workflow_completion: Option<WorkflowCompletion>,
    pub pre_submit_rejection: Option<PreSubmitRejection>,
    #[serde(skip)]
    pub engine_blueprint_hash: Option<String>,
    #[serde(skip)]
    pub pre_submit_fence: Option<PreSubmitFence>,
}

/// A terminal admission refusal verified against the exact closed dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreSubmitRejection {
    ConversationBusy,
}

/// The exact immutable dispatch half of a pre-submit rejection proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreSubmitFence {
    pub capacity_key: String,
    pub provider: String,
}

/// Terminal workflow state from the original engine. This does not attest to
/// provider turn completion or Inbox consumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowCompletion {
    Succeeded,
    Failed,
}

/// Evidence from the exact coupled provider attempt. A missing row proves
/// neither submission nor its absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDisposition {
    Unknown,
    NoEffect,
    Accepted,
}

/// Host-normalized inputs and the immutable owner-issued lifecycle requirement.
pub struct ReservationInput<'a> {
    pub invocation: &'a Invocation,
    pub run_id: &'a str,
    pub request_digest: &'a [u8; 32],
    pub active_lifecycle: ExpectedActiveLifecycle,
    pub dispatch_key: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Reserve,
    Lookup,
}

/// The host must authorize this operation and the exact stored or proposed
/// binding under current policy. Owner roster proof alone grants no operation.
/// Any caller authority fence must cover this check through transaction commit.
pub struct Authorization<'a> {
    pub operation: Operation,
    pub caller: Caller<'a>,
    pub receipt: &'a Receipt,
    pub current_registration: &'a ExpectedCurrent,
    pub current_lifecycle: Option<AgentLifecycleRecord>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reservation {
    Created(Receipt),
    Retained(Receipt),
    Conflict,
    InvalidInvocation,
}

const SELECT: &str = "SELECT r.request_id, r.attempt_id, r.recipient_id, r.workflow_id,
                      r.workflow_version, r.node_id, r.run_id, r.roster_authority,
                      r.roster_revision, r.recipient_incarnation, r.lifecycle_revision,
                      r.request_digest, r.audience, r.host_started,
                      CASE
                        WHEN d.effect_evidence = 'accepted' THEN 'accepted'
                        WHEN d.effect_evidence = 'no_effect' OR d.effect = 'fenced' THEN 'no_effect'
                      END, r.engine_blueprint_hash, r.dispatch_key,
                      CASE WHEN r.host_started = 1 AND d.effect = 'fenced'
                        AND d.closure = 'no_resource' AND d.released = 1
                        AND d.lease_acquisition IS NULL AND d.capacity_ordinal IS NULL
                        AND d.lifecycle_revision = r.lifecycle_revision
                        AND NOT EXISTS (
                            SELECT 1 FROM registered_dispatch_attempts other
                            WHERE other.capacity_key = d.capacity_key AND other.id != d.id
                        )
                      THEN d.provider END, r.host_start_refused
                      FROM automation_reservations r
                      LEFT JOIN registered_dispatch_attempts d
                        ON d.mode = 'coupled' AND d.id = r.attempt_id
                        AND d.agent_id = r.recipient_id AND d.node_id = r.node_id
                        AND d.capacity_key = r.dispatch_key AND d.lease_owner = r.dispatch_key
                        AND d.lease_kind = 'automation_run'";

struct StoredReservation {
    receipt: Receipt,
    request_digest: Vec<u8>,
    audience: String,
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<StoredReservation> {
    let capacity_key: Option<String> = row.get(16)?;
    let pre_submit_provider: Option<String> = row.get(17)?;
    Ok(StoredReservation {
        receipt: Receipt {
            invocation: Invocation {
                exact: ExactRequest {
                    request_id: row.get(0)?,
                    attempt_id: row.get(1)?,
                    recipient_id: row.get(2)?,
                },
                workflow_id: row.get(3)?,
                workflow_version: row.get(4)?,
                node_id: row.get(5)?,
            },
            run_id: row.get(6)?,
            registration: RegistrationBinding {
                authority: row.get(7)?,
                revision: row.get(8)?,
                incarnation: row.get(9)?,
                lifecycle_revision: row.get(10)?,
            },
            host_started: row.get(13)?,
            host_start_refused: row.get(18)?,
            provider: match row.get::<_, Option<String>>(14)?.as_deref() {
                Some("accepted") => ProviderDisposition::Accepted,
                Some("no_effect") => ProviderDisposition::NoEffect,
                _ => ProviderDisposition::Unknown,
            },
            workflow_completion: None,
            pre_submit_rejection: None,
            engine_blueprint_hash: row.get(15)?,
            pre_submit_fence: capacity_key.zip(pre_submit_provider).map(
                |(capacity_key, provider)| PreSubmitFence {
                    capacity_key,
                    provider,
                },
            ),
        },
        request_digest: row.get(11)?,
        audience: row.get(12)?,
    })
}

/// Reserve within the transaction supplied by owner roster revalidation. An
/// identical retry uses current lookup authority and returns the existing
/// receipt. The outer transaction must commit before reporting a reservation.
pub fn reserve(
    tx: &Transaction<'_>,
    expected: &ExpectedCurrent,
    caller: Caller<'_>,
    input: ReservationInput<'_>,
    authorize: impl FnOnce(Authorization<'_>) -> Result<(), ProofError>,
) -> Result<Reservation, ProofError> {
    let ReservationInput {
        invocation,
        run_id,
        request_digest,
        active_lifecycle,
        dispatch_key,
    } = input;
    check_target(caller, &invocation.exact, expected)?;
    if !is_safe_path_component(&invocation.workflow_id)
        || !is_safe_path_component(run_id)
        || invocation.node_id.trim().is_empty()
        || invocation.workflow_version.len() != 64
        || !invocation
            .workflow_version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Ok(Reservation::InvalidInvocation);
    }
    let existing = tx
        .query_row(
            &format!("{SELECT} WHERE r.caller_id = ?1 AND r.request_id = ?2"),
            params![caller.id, invocation.exact.request_id],
            read_row,
        )
        .optional()?;
    let current_lifecycle =
        read_intent(tx, &expected.agent_id).map_err(|_| ProofError::Incomplete)?;
    if let Some(stored) = existing {
        if stored.audience != caller.audience || !same_registration(&stored.receipt, expected) {
            return Err(ProofError::Denied);
        }
        authorize(Authorization {
            operation: Operation::Lookup,
            caller,
            receipt: &stored.receipt,
            current_registration: expected,
            current_lifecycle,
        })?;
        return Ok(
            if &stored.receipt.invocation == invocation
                && stored.request_digest.as_slice() == request_digest
                && stored.receipt.registration.lifecycle_revision == Some(active_lifecycle.revision)
            {
                Reservation::Retained(stored.receipt)
            } else {
                Reservation::Conflict
            },
        );
    }
    if !active_lifecycle.matches(current_lifecycle) {
        return Err(ProofError::Stale);
    }
    let receipt = Receipt {
        invocation: invocation.clone(),
        run_id: run_id.to_owned(),
        registration: RegistrationBinding {
            authority: expected.authority.clone(),
            revision: expected.revision,
            incarnation: expected.incarnation,
            lifecycle_revision: Some(active_lifecycle.revision),
        },
        host_started: false,
        host_start_refused: false,
        provider: ProviderDisposition::Unknown,
        workflow_completion: None,
        pre_submit_rejection: None,
        engine_blueprint_hash: None,
        pre_submit_fence: None,
    };
    authorize(Authorization {
        operation: Operation::Reserve,
        caller,
        receipt: &receipt,
        current_registration: expected,
        current_lifecycle,
    })?;
    let inserted = tx.execute(
        "INSERT INTO automation_reservations (
            caller_id, audience, request_id, attempt_id, recipient_id, workflow_id, workflow_version,
            node_id, run_id, request_digest, roster_authority, roster_revision,
            recipient_incarnation, lifecycle_revision, dispatch_key
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT DO NOTHING",
        params![
            caller.id,
            caller.audience,
            invocation.exact.request_id,
            invocation.exact.attempt_id,
            invocation.exact.recipient_id,
            invocation.workflow_id,
            invocation.workflow_version,
            invocation.node_id,
            run_id,
            request_digest.as_slice(),
            expected.authority,
            expected.revision,
            expected.incarnation,
            active_lifecycle.revision,
            dispatch_key,
        ],
    )?;
    if inserted == 0 {
        return Ok(Reservation::Conflict);
    }
    Ok(Reservation::Created(receipt))
}

/// Look up the exact attempt under fresh owner and caller authorization.
/// Scope mismatch or denied access does not disclose a receipt.
/// An absent result leaves any prior submission uncertainty unresolved.
pub fn lookup(
    tx: &Transaction<'_>,
    expected: &ExpectedCurrent,
    caller: Caller<'_>,
    request: &ExactRequest,
    authorize: impl FnOnce(Authorization<'_>) -> Result<(), ProofError>,
) -> Result<Option<Receipt>, ProofError> {
    match check_target(caller, request, expected) {
        Ok(()) => {}
        Err(ProofError::Denied | ProofError::Stale) => return Ok(None),
        Err(error) => return Err(error),
    }
    let stored = tx
        .query_row(
            &format!(
                "{SELECT} WHERE r.caller_id = ?1 AND r.request_id = ?2
                 AND r.attempt_id = ?3 AND r.recipient_id = ?4 AND r.audience = ?5"
            ),
            params![
                caller.id,
                request.request_id,
                request.attempt_id,
                request.recipient_id,
                caller.audience,
            ],
            read_row,
        )
        .optional()?;
    let Some(stored) = stored.filter(|stored| same_registration(&stored.receipt, expected)) else {
        return Ok(None);
    };
    let current_lifecycle =
        read_intent(tx, &expected.agent_id).map_err(|_| ProofError::Incomplete)?;
    match authorize(Authorization {
        operation: Operation::Lookup,
        caller,
        receipt: &stored.receipt,
        current_registration: expected,
        current_lifecycle,
    }) {
        Ok(()) => Ok(Some(stored.receipt)),
        Err(ProofError::Denied | ProofError::Stale) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Commit the original worker's handoff after the exact engine checkpoint
/// exists. This cannot give a lookup or replay the right to start that engine.
pub fn record_host_started(
    tx: &Transaction<'_>,
    caller: Caller<'_>,
    receipt: &Receipt,
    engine_blueprint_hash: &str,
) -> Result<bool, ProofError> {
    let exact = &receipt.invocation.exact;
    Ok(tx.execute(
        "UPDATE automation_reservations SET host_started = 1, engine_blueprint_hash = ?7
         WHERE caller_id = ?1 AND audience = ?2 AND request_id = ?3
           AND attempt_id = ?4 AND recipient_id = ?5 AND run_id = ?6
           AND host_started = 0 AND host_start_refused = 0
           AND lifecycle_revision = ?8
           AND EXISTS (
             SELECT 1 FROM agent_lifecycle_intents
              WHERE agent_id = automation_reservations.recipient_id
                AND revision = automation_reservations.lifecycle_revision
                AND intent = 'active' AND dormancy_binding IS NULL
           )",
        params![
            caller.id,
            caller.audience,
            exact.request_id,
            exact.attempt_id,
            exact.recipient_id,
            receipt.run_id,
            engine_blueprint_hash,
            receipt.registration.lifecycle_revision,
        ],
    )? == 1)
}

/// Record a definite refusal only for the original prepared worker. Neither a
/// timeout nor a database error supplies this proof. The terminal bit denies a
/// later handoff and is independent of provider and engine observations.
pub fn record_host_start_refused(
    conn: &Connection,
    caller: Caller<'_>,
    receipt: &Receipt,
) -> Result<bool, ProofError> {
    let exact = &receipt.invocation.exact;
    Ok(conn.execute(
        "UPDATE automation_reservations SET host_start_refused = 1
         WHERE caller_id = ?1 AND audience = ?2 AND request_id = ?3
           AND attempt_id = ?4 AND recipient_id = ?5 AND run_id = ?6
           AND host_started = 0 AND engine_blueprint_hash IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM registered_dispatch_attempts WHERE id = ?4
           )",
        params![
            caller.id,
            caller.audience,
            exact.request_id,
            exact.attempt_id,
            exact.recipient_id,
            receipt.run_id,
        ],
    )? == 1)
}

fn check_target(
    caller: Caller<'_>,
    request: &ExactRequest,
    expected: &ExpectedCurrent,
) -> Result<(), ProofError> {
    request.validate()?;
    if !canonical_id(caller.id) {
        return Err(ProofError::InvalidId);
    }
    if caller.audience.is_empty() {
        return Err(ProofError::Denied);
    }
    if request.recipient_id != expected.agent_id {
        return Err(ProofError::Stale);
    }
    Ok(())
}

fn same_registration(receipt: &Receipt, expected: &ExpectedCurrent) -> bool {
    // Roster revisions can change for another agent without replacing this one.
    receipt.invocation.exact.recipient_id == expected.agent_id
        && receipt.registration.authority == expected.authority
        && receipt.registration.incarnation == expected.incarnation
}

#[cfg(test)]
mod tests;

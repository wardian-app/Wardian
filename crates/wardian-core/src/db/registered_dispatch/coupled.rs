use super::DispatchStopState;
use crate::conversation_lease::{
    load_leases_checked, pin_registered_dispatch_lease, release_registered_dispatch_lease,
    ConversationLease, ConversationLeaseOwner,
};
use crate::db::get_db_conn;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior,
};
use std::error::Error;
use std::time::Duration;

/// Immutable invocation and conversation identity selected before acquisition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredInvocation {
    pub interaction_id: String,
    pub agent_id: String,
    pub provider: String,
    pub resume_session: String,
    pub node_id: Option<String>,
    pub lease_kind: String,
    pub lease_owner: String,
}

/// A W05 submission joins on all three fields. The reservation ordinal is
/// independent of the canonical dispatch attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityBinding {
    pub key: String,
    pub reservation_attempt: u64,
    pub dispatch_attempt_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoupledDispatchIdentity {
    pub attempt_id: String,
    pub invocation: RegisteredInvocation,
    pub capacity_key: String,
    pub owner_incarnation: [u8; 16],
    pub lifecycle_revision: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchEffect {
    Prepared,
    Possible,
    Fenced,
}

/// Positive provider evidence, independent of whether resources closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchEffectEvidence {
    NoEffect,
    Accepted,
}

/// Positive execution-resource evidence for this exact attempt. The capacity
/// ledger must acknowledge its own reservation or submission separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoupledClosure {
    /// The original or exclusive recovery owner proved there is no acquired
    /// execution resource. Missing bindings alone are insufficient.
    NoResource,
    /// The acquisition is known and the provider never acquired a process.
    NoChild,
    /// The supervisor positively verified termination of the exact process.
    ProcessClosed,
}

/// A read-only journal snapshot. Recovery cannot regain effect authority
/// from a snapshot, including one whose effect is still prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoupledDispatchRecord {
    pub identity: CoupledDispatchIdentity,
    pub lease_acquisition: Option<String>,
    pub capacity: Option<CapacityBinding>,
    pub effect: DispatchEffect,
    pub effect_evidence: Option<DispatchEffectEvidence>,
    pub closure: Option<CoupledClosure>,
    pub stop: DispatchStopState,
    /// The exact persisted Pause request remains visible after closure.
    pub pause_requested: bool,
    pub released: bool,
}

/// Authority owned by the original preparation. A recovered snapshot cannot
/// construct this handle.
#[derive(Debug)]
pub struct CoupledDispatch {
    identity: CoupledDispatchIdentity,
}

/// One-use transition supplied only after pinning the lease. Commit it inside
/// W05's short exact-receipt permission gate.
pub struct CoupledEffect<'a> {
    conn: &'a Connection,
    identity: &'a CoupledDispatchIdentity,
    lease: &'a ConversationLease,
    capacity: &'a CapacityBinding,
    admitted: &'a mut bool,
}

impl CoupledEffect<'_> {
    /// Commit while W05 serializes cancellation against this receipt. This
    /// connection never waits for a SQLite busy lock or takes the shared
    /// journal mutex. A failed commit confers no launch permission.
    pub fn commit(self, current_capacity: &CapacityBinding) -> Result<(), String> {
        if current_capacity != self.capacity {
            return Err("live capacity receipt does not match the coupled dispatch".into());
        }
        *self.admitted = begin_effect(self.conn, self.identity, self.lease, self.capacity)
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

type DbResult<T> = Result<T, Box<dyn Error>>;

impl CoupledDispatch {
    /// Durably commit the exact invocation before reserving capacity or
    /// acquiring a conversation. An existing attempt never returns a handle.
    pub fn prepare(identity: CoupledDispatchIdentity) -> Result<Self, String> {
        journal(|conn| prepare(conn, identity))
    }

    /// Record the exact acquisition as soon as the try-only lease succeeds.
    /// A different acquisition requires a different authorized attempt.
    pub fn bind_lease(&self, lease: &ConversationLease) -> Result<(), String> {
        if !load_leases_checked()?.iter().any(|current| {
            current.acquisition_id == lease.acquisition_id
                && matches_lease(&self.identity.invocation, current)
        }) {
            return Err("exact coupled conversation acquisition is unavailable".into());
        }
        journal(|conn| bind_lease(conn, &self.identity, lease))
    }

    /// Record W05's exact committed submission after binding the acquisition.
    /// The receipt by itself does not authorize a provider effect.
    pub fn bind_submitted_capacity(&self, capacity: &CapacityBinding) -> Result<(), String> {
        journal(|conn| bind_capacity(conn, &self.identity, capacity))
    }

    /// Call under lifecycle exclusion immediately before the provider effect.
    /// Pin the exact lease before entering W05's short permission gate. The
    /// callback must commit the transition inside that gate, after validating
    /// the live submitted receipt and cancellation state. Release the W05
    /// writer before spawn, with lifecycle and owner exclusion still held.
    /// Only a successful true result allows the original caller to proceed.
    /// Every other result requires reconciliation before any retry.
    pub fn begin_effect(
        &self,
        lease: &ConversationLease,
        capacity: &CapacityBinding,
        now: &str,
        with_capacity_permission: impl FnOnce(CoupledEffect<'_>) -> Result<(), String>,
    ) -> Result<bool, String> {
        let db_path = journal(|conn| {
            let record = require_attempt(conn, &self.identity)?;
            if !ready_for_effect(&record, lease, capacity) {
                return Ok(None);
            }
            Ok(Some(
                conn.path()
                    .filter(|path| !path.is_empty())
                    .ok_or("coupled dispatch requires a durable journal connection")?
                    .to_owned(),
            ))
        })?;
        let Some(db_path) = db_path else {
            return Ok(false);
        };
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| error.to_string())?;
        conn.busy_timeout(Duration::ZERO)
            .map_err(|error| error.to_string())?;
        // This connection commits independently of W05 and must retain the
        // same durability as the primary file-backed journal.
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|error| error.to_string())?;
        pin_registered_dispatch_lease(lease, now)?;
        let mut admitted = false;
        with_capacity_permission(CoupledEffect {
            conn: &conn,
            identity: &self.identity,
            lease,
            capacity,
            admitted: &mut admitted,
        })?;
        Ok(admitted)
    }
}

/// Read an exact attempt after restart without acquiring submission rights.
/// A missing or mismatched record does not establish the absence of an effect.
pub fn lookup_coupled_dispatch(
    invocation: &RegisteredInvocation,
    attempt_id: &str,
) -> Result<Option<CoupledDispatchRecord>, String> {
    journal(|conn| lookup(conn, invocation, attempt_id))
}

/// Read at most 128 positively closed, unreleased coupled attempts in ascending
/// attempt ID order. `after_attempt_id` is exclusive. Start each new sweep
/// without a cursor to include attempts closed behind an earlier cursor.
/// The returned evidence is subject to exact revalidation before settlement.
pub fn list_closed_unreleased_coupled_dispatches(
    after_attempt_id: Option<&str>,
    limit: usize,
) -> Result<Vec<CoupledDispatchRecord>, String> {
    journal(|conn| closed_unreleased_page(conn, after_attempt_id, limit))
}

/// Fence the exact prepared prefix under exclusive execution authority.
/// A recovery caller must have replaced the preceding execution authority.
/// An already fenced, matching prefix is idempotent. No resource closure is
/// implied by the fence, even when no acquisition or capacity is bound yet.
pub fn cancel_coupled_prepared(expected: &CoupledDispatchRecord) -> Result<bool, String> {
    journal(|conn| cancel_prepared(conn, expected))
}

/// Record positive effect evidence from the exact supervisor. Timeouts,
/// process exit and missing receipts cannot supply this evidence.
pub fn record_coupled_effect(
    expected: &CoupledDispatchRecord,
    evidence: DispatchEffectEvidence,
) -> Result<(), String> {
    journal(|conn| record_effect(conn, expected, evidence))
}

/// Record positive absence or termination of a process for this exact prefix.
/// An absent acquisition or capacity binding never implies no process.
pub fn record_coupled_closure(
    expected: &CoupledDispatchRecord,
    closure: CoupledClosure,
) -> Result<(), String> {
    journal(|conn| record_closure(conn, expected, closure))
}

/// Finish release only after exact process closure and W05 reconciliation.
/// W05 must verify the complete prefix against its durable state, including
/// submissions that committed before their binding reached this journal.
/// If the expected prefix is incomplete or contradictory, retain the hold.
pub fn release_coupled_dispatch(
    expected: &CoupledDispatchRecord,
    capacity_reconciled: impl FnOnce(&CoupledDispatchRecord) -> Result<bool, String>,
) -> Result<(), String> {
    let current = journal(|conn| require_prefix(conn, expected))?;
    if current.released {
        return Ok(());
    }
    if current.closure.is_none() || !capacity_reconciled(&current)? {
        return Err("coupled dispatch awaits exact closure and capacity reconciliation".into());
    }
    if let Some(acquisition_id) = &current.lease_acquisition {
        let invocation = &current.identity.invocation;
        release_registered_dispatch_lease(&ConversationLeaseOwner {
            owner_kind: invocation.lease_kind.clone(),
            owner_id: invocation.lease_owner.clone(),
            acquisition_id: acquisition_id.clone(),
        })?;
    }
    journal(|conn| finish_release(conn, &current))
}

fn journal<T>(write: impl FnOnce(&Connection) -> DbResult<T>) -> Result<T, String> {
    get_db_conn(write).map_err(|error| error.to_string())
}

fn prepare(conn: &Connection, identity: CoupledDispatchIdentity) -> DbResult<CoupledDispatch> {
    let invocation = &identity.invocation;
    if [
        &identity.attempt_id,
        &identity.capacity_key,
        &invocation.interaction_id,
        &invocation.agent_id,
        &invocation.provider,
        &invocation.lease_kind,
        &invocation.lease_owner,
    ]
    .into_iter()
    .any(|field| field.trim().is_empty())
    {
        return Err("coupled dispatch requires a complete invocation identity".into());
    }
    conn.execute(
        "INSERT INTO registered_dispatch_attempts (
            id, interaction_id, agent_id, provider, resume_session, node_id, lease_kind, lease_owner,
            mode, effect, owner_incarnation, lifecycle_revision, capacity_key
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'coupled', 'prepared', ?9, ?10, ?11)",
        params![
            identity.attempt_id,
            invocation.interaction_id,
            invocation.agent_id,
            invocation.provider,
            invocation.resume_session,
            invocation.node_id,
            invocation.lease_kind,
            invocation.lease_owner,
            identity.owner_incarnation.as_slice(),
            identity.lifecycle_revision,
            identity.capacity_key,
        ],
    )?;
    Ok(CoupledDispatch { identity })
}

const SELECT_COUPLED: &str = "SELECT a.interaction_id, a.agent_id, a.provider, a.resume_session,
    a.node_id, a.lease_kind, a.lease_owner, a.owner_incarnation, a.lifecycle_revision,
    a.capacity_key, a.lease_acquisition, a.capacity_ordinal, a.effect,
    a.effect_evidence, a.closure, a.released, EXISTS (
        SELECT 1 FROM registered_dispatch_pause_stops s
        WHERE s.agent_id = a.agent_id AND s.attempt_id = a.id
          AND s.lease_acquisition = a.lease_acquisition
          AND s.owner_incarnation = a.owner_incarnation
    ), a.id
    FROM registered_dispatch_attempts a WHERE a.mode = 'coupled'";

fn lookup(
    conn: &Connection,
    invocation: &RegisteredInvocation,
    attempt_id: &str,
) -> DbResult<Option<CoupledDispatchRecord>> {
    let record = conn
        .query_row(
            &format!("{SELECT_COUPLED} AND a.id = ?1"),
            [attempt_id],
            read_attempt,
        )
        .optional()?;
    Ok(record.filter(|record| &record.identity.invocation == invocation))
}

fn closed_unreleased_page(
    conn: &Connection,
    after_attempt_id: Option<&str>,
    limit: usize,
) -> DbResult<Vec<CoupledDispatchRecord>> {
    if limit > 128 {
        return Err("coupled dispatch recovery page limit exceeds 128".into());
    }
    let mut query = conn.prepare(&format!(
        "{SELECT_COUPLED} AND a.closure IS NOT NULL AND a.released = 0 AND a.id > ?1
         ORDER BY a.id LIMIT ?2"
    ))?;
    let rows = query.query_map(
        params![after_attempt_id.unwrap_or(""), limit as i64],
        read_attempt,
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn read_attempt(row: &Row<'_>) -> rusqlite::Result<CoupledDispatchRecord> {
    let identity = CoupledDispatchIdentity {
        attempt_id: row.get(17)?,
        invocation: RegisteredInvocation {
            interaction_id: row.get(0)?,
            agent_id: row.get(1)?,
            provider: row.get(2)?,
            resume_session: row.get(3)?,
            node_id: row.get(4)?,
            lease_kind: row.get(5)?,
            lease_owner: row.get(6)?,
        },
        owner_incarnation: row.get(7)?,
        lifecycle_revision: row.get(8)?,
        capacity_key: row.get(9)?,
    };
    let capacity = row
        .get::<_, Option<u64>>(11)?
        .map(|reservation_attempt| CapacityBinding {
            key: identity.capacity_key.clone(),
            reservation_attempt,
            dispatch_attempt_id: identity.attempt_id.clone(),
        });
    let effect = match row.get_ref(12)?.as_str()? {
        "prepared" => DispatchEffect::Prepared,
        "possible" => DispatchEffect::Possible,
        "fenced" => DispatchEffect::Fenced,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let effect_evidence = match row.get_ref(13)? {
        rusqlite::types::ValueRef::Null => None,
        value => match value.as_str()? {
            "no_effect" => Some(DispatchEffectEvidence::NoEffect),
            "accepted" => Some(DispatchEffectEvidence::Accepted),
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
    };
    let closure = match row.get_ref(14)? {
        rusqlite::types::ValueRef::Null => None,
        value => match value.as_str()? {
            "no_resource" => Some(CoupledClosure::NoResource),
            "no_child" => Some(CoupledClosure::NoChild),
            "process_closed" => Some(CoupledClosure::ProcessClosed),
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
    };
    let pause_requested = row.get(16)?;
    let stop = match (closure.is_some(), pause_requested) {
        (true, _) => DispatchStopState::Closed,
        (false, true) => DispatchStopState::Requested,
        _ => DispatchStopState::Open,
    };
    Ok(CoupledDispatchRecord {
        identity,
        lease_acquisition: row.get(10)?,
        capacity,
        effect,
        effect_evidence,
        closure,
        stop,
        pause_requested,
        released: row.get(15)?,
    })
}

fn require_attempt(
    conn: &Connection,
    identity: &CoupledDispatchIdentity,
) -> DbResult<CoupledDispatchRecord> {
    lookup(conn, &identity.invocation, &identity.attempt_id)?
        .filter(|record| &record.identity == identity)
        .ok_or_else(|| "exact coupled dispatch attempt is unavailable".into())
}

fn require_prefix(
    conn: &Connection,
    expected: &CoupledDispatchRecord,
) -> DbResult<CoupledDispatchRecord> {
    let record = require_attempt(conn, &expected.identity)?;
    if record.lease_acquisition != expected.lease_acquisition
        || record.capacity != expected.capacity
    {
        return Err("exact coupled dispatch prefix has changed".into());
    }
    Ok(record)
}

fn change<T>(
    conn: &Connection,
    apply: impl FnOnce(&Transaction<'_>) -> DbResult<T>,
) -> DbResult<T> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let result = apply(&tx)?;
    tx.commit()?;
    Ok(result)
}

fn matches_lease(invocation: &RegisteredInvocation, lease: &ConversationLease) -> bool {
    !lease.acquisition_id.is_empty()
        && lease.agent_id == invocation.agent_id
        && lease.provider == invocation.provider
        && lease.resume_session == invocation.resume_session
        && lease.owner_node_id == invocation.node_id
        && lease.owner_kind == invocation.lease_kind
        && lease.owner_id == invocation.lease_owner
}

fn bind_lease(
    conn: &Connection,
    identity: &CoupledDispatchIdentity,
    lease: &ConversationLease,
) -> DbResult<()> {
    if !matches_lease(&identity.invocation, lease) {
        return Err("lease does not match the coupled invocation".into());
    }
    change(conn, |tx| {
        let record = require_attempt(tx, identity)?;
        if record.effect != DispatchEffect::Prepared
            || record
                .lease_acquisition
                .as_ref()
                .is_some_and(|bound| bound != &lease.acquisition_id)
        {
            return Err("coupled dispatch cannot bind this lease acquisition".into());
        }
        tx.execute(
            "UPDATE registered_dispatch_attempts SET lease_acquisition = ?2 WHERE id = ?1",
            params![identity.attempt_id, lease.acquisition_id],
        )?;
        Ok(())
    })
}

fn bind_capacity(
    conn: &Connection,
    identity: &CoupledDispatchIdentity,
    capacity: &CapacityBinding,
) -> DbResult<()> {
    if capacity.key != identity.capacity_key
        || capacity.dispatch_attempt_id != identity.attempt_id
        || capacity.reservation_attempt == 0
    {
        return Err("capacity receipt does not match the coupled attempt".into());
    }
    change(conn, |tx| {
        let record = require_attempt(tx, identity)?;
        if record.effect != DispatchEffect::Prepared
            || record.lease_acquisition.is_none()
            || record
                .capacity
                .as_ref()
                .is_some_and(|bound| bound != capacity)
        {
            return Err("coupled dispatch cannot bind this capacity receipt".into());
        }
        tx.execute(
            "UPDATE registered_dispatch_attempts SET capacity_ordinal = ?2 WHERE id = ?1",
            params![identity.attempt_id, capacity.reservation_attempt],
        )?;
        Ok(())
    })
}

fn ready_for_effect(
    record: &CoupledDispatchRecord,
    lease: &ConversationLease,
    capacity: &CapacityBinding,
) -> bool {
    record.effect == DispatchEffect::Prepared
        && matches_lease(&record.identity.invocation, lease)
        && record.lease_acquisition.as_ref() == Some(&lease.acquisition_id)
        && record.capacity.as_ref() == Some(capacity)
}

fn begin_effect(
    conn: &Connection,
    identity: &CoupledDispatchIdentity,
    lease: &ConversationLease,
    capacity: &CapacityBinding,
) -> DbResult<bool> {
    change(conn, |tx| {
        let record = require_attempt(tx, identity)?;
        if !ready_for_effect(&record, lease, capacity) {
            return Ok(false);
        }
        Ok(tx.execute(
            "UPDATE registered_dispatch_attempts AS a SET effect = 'possible'
             WHERE a.id = ?1 AND a.effect = 'prepared'
               AND a.lifecycle_revision IS (
                   SELECT revision FROM agent_lifecycle_intents WHERE agent_id = a.agent_id
               )
               AND NOT EXISTS (
                   SELECT 1 FROM agent_lifecycle_intents i WHERE i.agent_id = a.agent_id
                     AND (i.intent NOT IN ('active', 'off') OR i.dormancy_binding IS NOT NULL)
               )",
            [&identity.attempt_id],
        )? == 1)
    })
}

fn cancel_prepared(conn: &Connection, expected: &CoupledDispatchRecord) -> DbResult<bool> {
    change(conn, |tx| {
        let record = require_prefix(tx, expected)?;
        match record.effect {
            DispatchEffect::Possible => Ok(false),
            DispatchEffect::Fenced => Ok(true),
            DispatchEffect::Prepared => Ok(tx.execute(
                "UPDATE registered_dispatch_attempts SET effect = 'fenced'
                 WHERE id = ?1 AND effect = 'prepared'",
                [&record.identity.attempt_id],
            )? == 1),
        }
    })
}

fn record_effect(
    conn: &Connection,
    expected: &CoupledDispatchRecord,
    evidence: DispatchEffectEvidence,
) -> DbResult<()> {
    change(conn, |tx| {
        let record = require_prefix(tx, expected)?;
        if record.effect != DispatchEffect::Possible
            || record
                .effect_evidence
                .is_some_and(|previous| previous != evidence)
        {
            return Err("coupled dispatch cannot record this effect evidence".into());
        }
        let evidence = match evidence {
            DispatchEffectEvidence::NoEffect => "no_effect",
            DispatchEffectEvidence::Accepted => "accepted",
        };
        tx.execute(
            "UPDATE registered_dispatch_attempts SET effect_evidence = ?2 WHERE id = ?1",
            params![record.identity.attempt_id, evidence],
        )?;
        Ok(())
    })
}

fn record_closure(
    conn: &Connection,
    expected: &CoupledDispatchRecord,
    closure: CoupledClosure,
) -> DbResult<()> {
    change(conn, |tx| {
        let record = require_prefix(tx, expected)?;
        let can_close = match closure {
            CoupledClosure::NoResource => {
                record.effect == DispatchEffect::Fenced && record.lease_acquisition.is_none()
            }
            CoupledClosure::NoChild => {
                record.effect != DispatchEffect::Prepared && record.lease_acquisition.is_some()
            }
            CoupledClosure::ProcessClosed => record.effect == DispatchEffect::Possible,
        };
        if !can_close || record.closure.is_some_and(|previous| previous != closure) {
            return Err("coupled dispatch cannot record this closure evidence".into());
        }
        let closure = match closure {
            CoupledClosure::NoResource => "no_resource",
            CoupledClosure::NoChild => "no_child",
            CoupledClosure::ProcessClosed => "process_closed",
        };
        tx.execute(
            "UPDATE registered_dispatch_attempts SET closure = ?2 WHERE id = ?1",
            params![record.identity.attempt_id, closure],
        )?;
        Ok(())
    })
}

fn finish_release(conn: &Connection, expected: &CoupledDispatchRecord) -> DbResult<()> {
    change(conn, |tx| {
        let record = require_prefix(tx, expected)?;
        if record.closure.is_none() {
            return Err("coupled dispatch awaits exact closure".into());
        }
        tx.execute(
            "UPDATE registered_dispatch_attempts SET released = 1 WHERE id = ?1",
            [&record.identity.attempt_id],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests;

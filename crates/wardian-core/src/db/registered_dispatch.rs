//! Durable execution authority for a registered provider process.

use super::get_db_conn;
#[cfg(any(test, feature = "test-legacy-dispatch"))]
use crate::conversation_lease::{pin_registered_dispatch_lease, ConversationLease};
use crate::conversation_lease::{release_registered_dispatch_lease, ConversationLeaseOwner};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

mod coupled;
pub use coupled::{
    cancel_coupled_prepared, list_closed_unreleased_coupled_dispatches, lookup_coupled_dispatch,
    record_coupled_closure, record_coupled_effect, release_coupled_dispatch, CapacityBinding,
    CoupledClosure, CoupledDispatch, CoupledDispatchIdentity, CoupledDispatchRecord, CoupledEffect,
    DispatchEffect, DispatchEffectEvidence, RegisteredInvocation,
};

const CREATE_ATTEMPTS: &str = "CREATE TABLE registered_dispatch_attempts (
    id TEXT PRIMARY KEY NOT NULL,
    interaction_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    resume_session TEXT NOT NULL,
    node_id TEXT,
    lease_kind TEXT NOT NULL,
    lease_owner TEXT NOT NULL,
    lease_acquisition TEXT,
    mode TEXT NOT NULL CHECK (mode IN ('standalone', 'coupled')),
    effect TEXT NOT NULL CHECK (effect IN ('prepared', 'possible', 'fenced')),
    closure TEXT CHECK (closure IN ('no_resource', 'no_child', 'process_closed')),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0, 1)),
    owner_incarnation BLOB,
    lifecycle_revision INTEGER,
    capacity_key TEXT,
    capacity_ordinal INTEGER CHECK (capacity_ordinal > 0),
    effect_evidence TEXT CHECK (effect_evidence IN ('no_effect', 'accepted')),
    UNIQUE (lease_kind, lease_owner, lease_acquisition),
    UNIQUE (capacity_key, capacity_ordinal),
    CHECK (
        (mode = 'standalone' AND lease_acquisition IS NOT NULL
         AND capacity_key IS NULL AND capacity_ordinal IS NULL AND effect_evidence IS NULL
         AND (closure IS NULL OR closure IN ('no_child', 'process_closed')))
        OR
        (mode = 'coupled' AND capacity_key IS NOT NULL AND length(capacity_key) > 0
         AND owner_incarnation IS NOT NULL AND length(owner_incarnation) = 16
         AND (capacity_ordinal IS NULL OR lease_acquisition IS NOT NULL)
         AND (effect != 'possible' OR capacity_ordinal IS NOT NULL)
         AND (effect_evidence IS NULL OR effect = 'possible')
         AND (released = 0 OR closure IS NOT NULL)
         AND (closure IS NULL OR
              (closure = 'no_resource' AND lease_acquisition IS NULL) OR
              (closure IN ('no_child', 'process_closed') AND lease_acquisition IS NOT NULL)))
    ),
    CHECK (closure IS NULL OR effect = 'possible'
           OR (mode = 'coupled' AND effect = 'fenced' AND closure IN ('no_resource', 'no_child')))
);";

// A coupled fence frees the invocation only after exact closure and accounting
// in both journals. Closed attempts with uncertain or accepted effects retain it.
const OWNS_INVOCATION: &str = "
    (mode = 'standalone' AND effect != 'fenced')
    OR (mode = 'coupled' AND NOT (
        released = 1 AND (effect = 'fenced' OR effect_evidence IS 'no_effect')
    ))";

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let (exists, coupled): (bool, bool) = tx.query_row(
        "SELECT COUNT(*) > 0, COUNT(*) FILTER (WHERE name = 'capacity_key') > 0
         FROM pragma_table_info('registered_dispatch_attempts')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if !exists {
        tx.execute_batch(CREATE_ATTEMPTS)?;
    } else if !coupled {
        migrate_standalone_attempts(&tx)?;
    }
    tx.execute_batch(&format!(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_registered_dispatch_invocation
            ON registered_dispatch_attempts (lease_kind, lease_owner, agent_id)
            WHERE {OWNS_INVOCATION};
         CREATE UNIQUE INDEX IF NOT EXISTS idx_registered_dispatch_interaction
            ON registered_dispatch_attempts (interaction_id, agent_id)
            WHERE {OWNS_INVOCATION};"
    ))?;
    tx.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_registered_dispatch_coupled_closed_unreleased
        ON registered_dispatch_attempts (id)
        WHERE mode = 'coupled' AND closure IS NOT NULL AND released = 0;
        CREATE TABLE IF NOT EXISTS registered_dispatch_pause_stops (
            agent_id TEXT NOT NULL,
            pause_revision INTEGER NOT NULL,
            attempt_id TEXT NOT NULL,
            lease_acquisition TEXT NOT NULL,
            owner_incarnation BLOB,
            PRIMARY KEY (agent_id, pause_revision, attempt_id)
        );",
    )?;
    tx.commit()
}

fn migrate_standalone_attempts(conn: &Connection) -> rusqlite::Result<()> {
    // The two ownership columns appeared after the standalone journal shipped.
    super::ensure_column(
        conn,
        "registered_dispatch_attempts",
        "owner_incarnation",
        "BLOB",
    )?;
    super::ensure_column(
        conn,
        "registered_dispatch_attempts",
        "lifecycle_revision",
        "INTEGER",
    )?;
    conn.execute_batch(
        "ALTER TABLE registered_dispatch_attempts RENAME TO registered_dispatch_standalone;",
    )?;
    conn.execute_batch(CREATE_ATTEMPTS)?;
    conn.execute_batch(
        "INSERT INTO registered_dispatch_attempts (
            id, interaction_id, agent_id, provider, resume_session, node_id,
            lease_kind, lease_owner, lease_acquisition, mode, effect, closure,
            released, owner_incarnation, lifecycle_revision
         )
         SELECT id, interaction_id, agent_id, provider, resume_session, node_id,
            lease_kind, lease_owner, lease_acquisition, mode, effect, closure,
            released, owner_incarnation, lifecycle_revision
         FROM registered_dispatch_standalone;
         DROP TABLE registered_dispatch_standalone;",
    )
}

/// Called inside the intent transaction. Previously admitted owners with
/// no recorded incarnation still require closure, even after a host restart.
pub(crate) fn request_pause_stops(
    conn: &Connection,
    agent_id: &str,
    pause_revision: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO registered_dispatch_pause_stops (
            agent_id, pause_revision, attempt_id, lease_acquisition, owner_incarnation
         )
         SELECT agent_id, ?2, id, lease_acquisition, owner_incarnation
         FROM registered_dispatch_attempts
         WHERE agent_id = ?1 AND effect = 'possible' AND closure IS NULL",
        params![agent_id, pause_revision],
    )?;
    Ok(())
}

pub(crate) fn has_unclosed_pause_stops(
    conn: &Connection,
    agent_id: &str,
    pause_revision: i64,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM registered_dispatch_pause_stops s
            WHERE s.agent_id = ?1 AND s.pause_revision = ?2
              AND NOT EXISTS (
                  SELECT 1 FROM registered_dispatch_attempts a
                  WHERE a.agent_id = s.agent_id AND a.id = s.attempt_id
                    AND a.lease_acquisition = s.lease_acquisition
                    AND a.owner_incarnation IS s.owner_incarnation
                    AND a.effect = 'possible' AND a.closure IS NOT NULL
              )
         )",
        params![agent_id, pause_revision],
        |row| row.get(0),
    )
}

/// Exact ownership of a legacy standalone attempt. Only test fixtures create
/// these attempts. Startup still reconciles existing records after closure.
#[derive(Debug)]
pub struct StandaloneDispatch {
    id: String,
    owner: ConversationLeaseOwner,
    owner_incarnation: Option<Vec<u8>>,
}

/// Stop evidence is scoped to one admitted attempt and its exact acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchStopState {
    Open,
    Requested,
    Closed,
}

/// The process supervisor has positively observed this closure.
#[derive(Debug, Clone, Copy)]
pub enum DispatchClosure {
    NoChild,
    ProcessClosed,
}

#[cfg(any(test, feature = "test-legacy-dispatch"))]
impl StandaloneDispatch {
    pub fn prepare(
        id: String,
        interaction_id: &str,
        lease: &ConversationLease,
        owner_incarnation: [u8; 16],
        lifecycle_revision: Option<i64>,
    ) -> Result<Self, String> {
        if lease.acquisition_id.is_empty() {
            return Err("registered dispatch requires an exact lease acquisition".into());
        }
        get_db_conn(|conn| {
            conn.execute(
                "INSERT INTO registered_dispatch_attempts (
                    id, interaction_id, agent_id, provider, resume_session, node_id,
                    lease_kind, lease_owner, lease_acquisition, mode, effect,
                    owner_incarnation, lifecycle_revision
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'standalone', 'prepared', ?10, ?11)",
                params![
                    id,
                    interaction_id,
                    lease.agent_id,
                    lease.provider,
                    lease.resume_session,
                    lease.owner_node_id,
                    lease.owner_kind,
                    lease.owner_id,
                    lease.acquisition_id,
                    owner_incarnation.as_slice(),
                    lifecycle_revision
                ],
            )?;
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        Ok(Self {
            id,
            owner: lease.owner(),
            owner_incarnation: Some(owner_incarnation.to_vec()),
        })
    }

    /// Call under lifecycle exclusion immediately before the provider effect.
    /// The hold is durable before the one-winner transition allows a spawn.
    /// Compare the persisted revision in the same write as effect admission.
    /// A false result proves this attempt is fenced before effect.
    pub fn begin_effect(&self, lease: &ConversationLease, now: &str) -> Result<bool, String> {
        if lease.owner() != self.owner {
            return Err("registered dispatch lease acquisition changed".into());
        }
        pin_registered_dispatch_lease(lease, now)?;
        get_db_conn(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let identity = params![self.id, self.owner.acquisition_id, self.owner_incarnation];
            let admitted = transaction.execute(
                "UPDATE registered_dispatch_attempts AS a SET effect = 'possible'
                 WHERE a.id = ?1 AND a.effect = 'prepared'
                   AND a.lease_acquisition = ?2 AND a.owner_incarnation = ?3
                   AND a.lifecycle_revision IS (
                       SELECT revision FROM agent_lifecycle_intents WHERE agent_id = a.agent_id
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM agent_lifecycle_intents i WHERE i.agent_id = a.agent_id
                         AND (i.intent NOT IN ('active', 'off') OR i.dormancy_binding IS NOT NULL)
                   )",
                identity,
            )? == 1;
            if !admitted {
                let fenced = transaction.execute(
                    "UPDATE registered_dispatch_attempts SET effect = 'fenced'
                     WHERE id = ?1 AND lease_acquisition = ?2 AND owner_incarnation = ?3
                       AND effect IN ('prepared', 'fenced')",
                    identity,
                )? == 1;
                if !fenced {
                    return Err(
                        "registered dispatch may already have crossed provider effect".into(),
                    );
                }
            }
            transaction.commit()?;
            Ok(admitted)
        })
        .map_err(|error| error.to_string())
    }

    /// Supervisors read the durable request, including if the caller vanished
    /// before it could notify them. Missing authority is an error.
    pub fn pause_stop_state(&self) -> Result<DispatchStopState, String> {
        get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT a.effect = 'fenced' OR a.closure IS NOT NULL, EXISTS(
                    SELECT 1 FROM registered_dispatch_pause_stops s
                    WHERE s.agent_id = a.agent_id AND s.attempt_id = a.id
                      AND s.lease_acquisition = a.lease_acquisition
                      AND s.owner_incarnation = a.owner_incarnation
                 ) FROM registered_dispatch_attempts a
                 WHERE a.id = ?1 AND a.lease_acquisition = ?2 AND a.owner_incarnation = ?3",
                params![self.id, self.owner.acquisition_id, self.owner_incarnation],
                |row| match (row.get::<_, bool>(0)?, row.get::<_, bool>(1)?) {
                    (true, _) => Ok(DispatchStopState::Closed),
                    (false, true) => Ok(DispatchStopState::Requested),
                    _ => Ok(DispatchStopState::Open),
                },
            )?)
        })
        .map_err(|error| error.to_string())
    }

    /// Irrevocably withdraw the exact prepared attempt. Only a committed
    /// transition proves no effect and authorizes lease release.
    pub fn cancel_prepared(&self) -> Result<(), String> {
        get_db_conn(|conn| {
            conn.execute(
                "UPDATE registered_dispatch_attempts SET effect = 'fenced'
                 WHERE id = ?1 AND effect = 'prepared'
                   AND lease_acquisition = ?2 AND owner_incarnation = ?3",
                params![self.id, self.owner.acquisition_id, self.owner_incarnation],
            )?;
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        self.release_closed()
    }

    /// Persist closure before releasing ownership. No completion status,
    /// timeout or missing row can be substituted for a closure observation.
    pub fn record_closure(&self, closure: DispatchClosure) -> Result<(), String> {
        let closure = match closure {
            DispatchClosure::NoChild => "no_child",
            DispatchClosure::ProcessClosed => "process_closed",
        };
        let recorded = get_db_conn(|conn| {
            Ok(conn.execute(
                "UPDATE registered_dispatch_attempts SET closure = ?2
                 WHERE id = ?1 AND mode = 'standalone' AND effect = 'possible'
                   AND lease_acquisition = ?3 AND owner_incarnation = ?4
                   AND (closure IS NULL OR closure = ?2)",
                params![
                    self.id,
                    closure,
                    self.owner.acquisition_id,
                    self.owner_incarnation
                ],
            )? == 1)
        })
        .map_err(|error| error.to_string())?;
        if !recorded {
            return Err("exact dispatch attempt could not record closure".into());
        }
        Ok(())
    }

    /// Release only after this attempt durably recorded closure or won the
    /// irreversible pre-effect fence.
    pub fn release_closed(&self) -> Result<(), String> {
        let closed = get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM registered_dispatch_attempts
                 WHERE id = ?1 AND mode = 'standalone' AND lease_acquisition = ?2
                   AND owner_incarnation = ?3 AND released = 0
                   AND (effect = 'fenced' OR closure IS NOT NULL))",
                params![self.id, self.owner.acquisition_id, self.owner_incarnation],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .map_err(|error| error.to_string())?;
        if closed {
            self.release_proven_closed()?;
        }
        Ok(())
    }
}

impl StandaloneDispatch {
    // Call only after reading the durable fence or closure for this exact row.
    fn release_proven_closed(&self) -> Result<(), String> {
        release_registered_dispatch_lease(&self.owner)?;
        get_db_conn(|conn| {
            conn.execute(
                "UPDATE registered_dispatch_attempts SET released = 1
                 WHERE id = ?1 AND mode = 'standalone' AND lease_kind = ?2
                   AND lease_owner = ?3 AND lease_acquisition = ?4 AND owner_incarnation IS ?5
                   AND (effect = 'fenced' OR closure IS NOT NULL)",
                params![
                    self.id,
                    self.owner.owner_kind,
                    self.owner.owner_id,
                    self.owner.acquisition_id,
                    self.owner_incarnation
                ],
            )?;
            Ok(())
        })
        .map_err(|error| error.to_string())
    }
}

/// Reconcile stale prepared attempts before the desktop opens admission.
/// A process that may have started keeps its exclusion across restart unless
/// the exact supervisor had already recorded closure.
pub fn recover_standalone_dispatches() -> Result<(), String> {
    let owners = get_db_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE registered_dispatch_attempts SET effect = 'fenced'
             WHERE mode = 'standalone' AND effect = 'prepared'",
            [],
        )?;
        let owners = {
            let mut query = tx.prepare(
                "SELECT id, lease_kind, lease_owner, lease_acquisition, owner_incarnation
                 FROM registered_dispatch_attempts
                 WHERE mode = 'standalone' AND released = 0
                   AND (effect = 'fenced' OR closure IS NOT NULL)",
            )?;
            let rows = query.query_map([], |row| {
                Ok(StandaloneDispatch {
                    id: row.get(0)?,
                    owner: ConversationLeaseOwner {
                        owner_kind: row.get(1)?,
                        owner_id: row.get(2)?,
                        acquisition_id: row.get(3)?,
                    },
                    owner_incarnation: row.get(4)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(owners)
    })
    .map_err(|error| error.to_string())?;
    for dispatch in owners {
        dispatch.release_proven_closed()?;
    }
    Ok(())
}

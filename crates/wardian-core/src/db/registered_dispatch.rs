//! Durable execution authority for a registered provider process.

use super::get_db_conn;
use crate::conversation_lease::{
    pin_registered_dispatch_lease, release_registered_dispatch_lease, ConversationLease,
    ConversationLeaseOwner,
};
use rusqlite::{params, Connection};

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS registered_dispatch_attempts (
            id TEXT PRIMARY KEY NOT NULL,
            interaction_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            resume_session TEXT NOT NULL,
            node_id TEXT,
            lease_kind TEXT NOT NULL,
            lease_owner TEXT NOT NULL,
            lease_acquisition TEXT NOT NULL,
            mode TEXT NOT NULL CHECK (mode = 'standalone'),
            effect TEXT NOT NULL CHECK (effect IN ('prepared', 'possible', 'fenced')),
            closure TEXT CHECK (closure IN ('no_child', 'process_closed')),
            released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0, 1)),
            UNIQUE (lease_kind, lease_owner, lease_acquisition),
            CHECK (closure IS NULL OR effect = 'possible')
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_registered_dispatch_invocation
        ON registered_dispatch_attempts (lease_kind, lease_owner, agent_id)
        WHERE effect != 'fenced';
        CREATE UNIQUE INDEX IF NOT EXISTS idx_registered_dispatch_interaction
        ON registered_dispatch_attempts (interaction_id, agent_id)
        WHERE effect != 'fenced';",
    )
}

/// One prepared, explicitly standalone dispatch. The lease identity includes
/// the acquisition, so a later run cannot inherit an earlier owner's authority.
#[derive(Debug)]
pub struct StandaloneDispatch {
    id: String,
    lease: ConversationLease,
}

/// The process supervisor has positively observed this closure.
#[derive(Debug, Clone, Copy)]
pub enum DispatchClosure {
    NoChild,
    ProcessClosed,
}

impl StandaloneDispatch {
    pub fn prepare(
        id: String,
        interaction_id: &str,
        lease: ConversationLease,
    ) -> Result<Self, String> {
        if lease.acquisition_id.is_empty() {
            return Err("registered dispatch requires an exact lease acquisition".into());
        }
        get_db_conn(|conn| {
            conn.execute(
                "INSERT INTO registered_dispatch_attempts (
                    id, interaction_id, agent_id, provider, resume_session, node_id,
                    lease_kind, lease_owner, lease_acquisition, mode, effect
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'standalone', 'prepared')",
                params![
                    id,
                    interaction_id,
                    lease.agent_id,
                    lease.provider,
                    lease.resume_session,
                    lease.owner_node_id,
                    lease.owner_kind,
                    lease.owner_id,
                    lease.acquisition_id
                ],
            )?;
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        Ok(Self { id, lease })
    }

    /// Call under lifecycle exclusion immediately before the provider effect.
    /// The hold is durable before the one-winner transition allows a spawn.
    pub fn begin_effect(&self, now: &str) -> Result<bool, String> {
        pin_registered_dispatch_lease(&self.lease, now)?;
        self.fence_effect("possible")
    }

    /// Irrevocably withdraw the exact prepared attempt. Only a committed
    /// transition proves no effect and authorizes lease release.
    pub fn cancel_prepared(&self) -> Result<(), String> {
        self.fence_effect("fenced")?;
        self.release_closed()
    }

    fn fence_effect(&self, effect: &str) -> Result<bool, String> {
        get_db_conn(|conn| {
            Ok(conn.execute(
                "UPDATE registered_dispatch_attempts SET effect = ?2
                 WHERE id = ?1 AND mode = 'standalone' AND effect = 'prepared'
                   AND lease_acquisition = ?3",
                params![self.id, effect, self.lease.acquisition_id],
            )? == 1)
        })
        .map_err(|error| error.to_string())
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
                   AND lease_acquisition = ?3 AND (closure IS NULL OR closure = ?2)",
                params![self.id, closure, self.lease.acquisition_id],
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
                   AND released = 0
                   AND (effect = 'fenced' OR closure IS NOT NULL))",
                params![self.id, self.lease.acquisition_id],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .map_err(|error| error.to_string())?;
        if closed {
            release_registered_dispatch_lease(&self.lease.owner())?;
            mark_released(&self.id)?;
        }
        Ok(())
    }
}

fn mark_released(id: &str) -> Result<(), String> {
    get_db_conn(|conn| {
        conn.execute(
            "UPDATE registered_dispatch_attempts SET released = 1 WHERE id = ?1",
            [id],
        )?;
        Ok(())
    })
    .map_err(|error| error.to_string())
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
                "SELECT id, lease_kind, lease_owner, lease_acquisition
                 FROM registered_dispatch_attempts
                 WHERE mode = 'standalone' AND released = 0
                   AND (effect = 'fenced' OR closure IS NOT NULL)",
            )?;
            let rows = query.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    ConversationLeaseOwner {
                        owner_kind: row.get(1)?,
                        owner_id: row.get(2)?,
                        acquisition_id: row.get(3)?,
                    },
                ))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(owners)
    })
    .map_err(|error| error.to_string())?;
    for (id, owner) in owners {
        release_registered_dispatch_lease(&owner)?;
        mark_released(&id)?;
    }
    Ok(())
}

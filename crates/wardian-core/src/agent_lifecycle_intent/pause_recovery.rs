//! Compare-and-set for explicitly audited recovery of a stranded ordinary Pause.
use super::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnboundPauseRecovery {
    pub revision: i64,
    pub old_host: Uuid,
    pub runtime_generation: u64,
    pub stop_confirmed: bool,
}

/// Read the exact stopped-incarnation target. A hold or registered stop belongs
/// to its own recovery path, even when the registered stop has since closed.
pub fn inspect_unbound_pause(
    agent_id: &str,
) -> Result<Option<UnboundPauseRecovery>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| inspect(conn, agent_id))
}

fn inspect(
    conn: &Connection,
    agent_id: &str,
) -> Result<Option<UnboundPauseRecovery>, Box<dyn Error>> {
    Ok(conn
        .query_row(
            "SELECT revision, pause_host, pause_runtime_generation, pause_stop_confirmed
         FROM agent_lifecycle_intents p
         WHERE p.agent_id = ?1 AND p.intent = 'paused'
           AND p.pause_host IS NOT NULL AND p.pause_runtime_generation > 0
           AND p.pause_hold_acquisition IS NULL AND p.dormancy_binding IS NULL
           AND p.dormancy_host IS NULL AND p.dormancy_runtime_generation IS NULL
           AND NOT EXISTS (
             SELECT 1 FROM registered_dispatch_pause_stops s
             WHERE s.agent_id = p.agent_id AND s.pause_revision = p.revision
           )",
            [agent_id],
            |r| {
                Ok(UnboundPauseRecovery {
                    revision: r.get(0)?,
                    old_host: Uuid::from_bytes(r.get(1)?),
                    runtime_generation: r.get(2)?,
                    stop_confirmed: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// Only the local owner calls this after durably recording exact exit
/// authorization. The caller retains lifecycle and conversation exclusion.
/// Recheck the lease clock after the connection and SQLite writer waits.
pub fn confirm_unbound_pause_recovery(
    agent_id: &str,
    expected: &UnboundPauseRecovery,
    current_host: Uuid,
    lease_expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), Box<dyn Error>> {
    crate::db::get_db_conn(|conn| confirm(conn, agent_id, expected, current_host, lease_expires_at))
}

fn confirm(
    conn: &Connection,
    agent_id: &str,
    expected: &UnboundPauseRecovery,
    current_host: Uuid,
    lease_expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), Box<dyn Error>> {
    if expected.old_host == current_host || expected.old_host.is_nil() || expected.stop_confirmed {
        return Err("recovery requires an unconfirmed Pause from a different desktop host".into());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if chrono::Utc::now() >= lease_expires_at {
        return Err("Pause recovery conversation exclusion expired".into());
    }
    if inspect(&tx, agent_id)?.as_ref() != Some(expected) {
        return Err("the exact unbound Pause changed before confirmation".into());
    }
    let updated = tx.execute(
        "UPDATE agent_lifecycle_intents SET pause_stop_confirmed = 1
         WHERE agent_id = ?1 AND revision = ?2",
        params![agent_id, expected.revision],
    )?;
    if updated != 1 || chrono::Utc::now() >= lease_expires_at {
        return Err("Pause recovery lost its exact target or conversation exclusion".into());
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_old_unbound_pause_cas_never_retargets_or_confirms_registered_stops() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&conn).unwrap();
        let old_host = Uuid::from_u128(1);
        let current_host = Uuid::from_u128(2);
        let target = PauseTarget {
            host_incarnation: *old_host.as_bytes(),
            runtime_generation: Some(2),
        };
        let before = advance_intent(
            &conn,
            "agent",
            None,
            AgentLifecycleIntent::Paused,
            Some(target),
        )
        .unwrap();
        let expected = inspect(&conn, "agent").unwrap().unwrap();
        let expires = chrono::Utc::now() + chrono::Duration::minutes(1);
        for changed in [
            UnboundPauseRecovery {
                revision: expected.revision + 1,
                ..expected.clone()
            },
            UnboundPauseRecovery {
                old_host: Uuid::from_u128(3),
                ..expected.clone()
            },
            UnboundPauseRecovery {
                runtime_generation: 3,
                ..expected.clone()
            },
        ] {
            assert!(confirm(&conn, "agent", &changed, current_host, expires).is_err());
        }
        assert!(confirm(&conn, "agent", &expected, old_host, expires).is_err());
        assert!(confirm(&conn, "agent", &expected, current_host, chrono::Utc::now()).is_err());
        bind_pause_hold(&conn, "agent", expected.revision, "held").unwrap();
        assert!(confirm(&conn, "agent", &expected, current_host, expires).is_err());
        conn.execute(
            "UPDATE agent_lifecycle_intents SET pause_hold_acquisition = NULL",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO registered_dispatch_pause_stops
             (agent_id, pause_revision, attempt_id, lease_acquisition) VALUES ('agent', ?1, 'old', 'held')",
            [expected.revision],
        ).unwrap();
        assert!(confirm(&conn, "agent", &expected, current_host, expires).is_err());
        assert_eq!(read_intent(&conn, "agent").unwrap(), Some(before));
        conn.execute("DELETE FROM registered_dispatch_pause_stops", [])
            .unwrap();

        confirm(&conn, "agent", &expected, current_host, expires).unwrap();
        assert_eq!(
            read_intent(&conn, "agent").unwrap(),
            Some(AgentLifecycleRecord {
                pause_stop_confirmed: true,
                ..before
            })
        );
        assert!(confirm(&conn, "agent", &expected, current_host, expires).is_err());
    }
}

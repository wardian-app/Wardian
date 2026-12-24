use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use uuid::Uuid;

/// The clock lives beside the durable admission tables. The file-backed
/// sources are reconciled under the owner's roster and lease barriers.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let schema = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let conn = &schema;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS owner_roster_clock (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            authority TEXT NOT NULL,
            revision INTEGER NOT NULL CHECK (typeof(revision) = 'integer' AND revision > 0),
            projection TEXT
         );
         CREATE TABLE IF NOT EXISTS owner_roster_incarnations (
            agent_id TEXT PRIMARY KEY,
            incarnation INTEGER NOT NULL CHECK (incarnation > 0),
            identity TEXT,
            retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1))
         );",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO owner_roster_clock VALUES (1, ?1, 1, NULL)",
        [Uuid::new_v4().to_string()],
    )?;
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS owner_roster_agent_insert AFTER INSERT ON agents BEGIN
            UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1;
            INSERT INTO owner_roster_incarnations (agent_id, incarnation)
                SELECT NEW.session_id, revision FROM owner_roster_clock WHERE singleton = 1
                ON CONFLICT (agent_id) DO UPDATE SET incarnation = excluded.incarnation,
                    identity = NULL, retired = 0;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_agent_delete AFTER DELETE ON agents BEGIN
            UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1;
            INSERT INTO owner_roster_incarnations (agent_id, incarnation)
                SELECT OLD.session_id, revision FROM owner_roster_clock WHERE singleton = 1
                ON CONFLICT (agent_id) DO UPDATE SET identity = NULL, retired = 0;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_agent_identity
         AFTER UPDATE OF session_name, provider, agent_class, workspace ON agents
         WHEN OLD.session_name IS NOT NEW.session_name OR OLD.provider IS NOT NEW.provider
           OR OLD.agent_class IS NOT NEW.agent_class OR OLD.workspace IS NOT NEW.workspace BEGIN
            UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1;
            UPDATE owner_roster_incarnations SET identity = NULL, retired = 0
                WHERE agent_id = NEW.session_id;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_agent_off AFTER UPDATE OF is_off ON agents
         WHEN OLD.is_off IS NOT NEW.is_off BEGIN
            UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_spawn_claim AFTER INSERT ON agent_spawn_operations BEGIN
            UPDATE owner_roster_incarnations SET identity = NULL, retired = 0
                WHERE agent_id = NEW.planned_agent_id;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_spawn_binding
         AFTER UPDATE OF attempt_id, provider_session_id, first_native_session_id, first_native_published
         ON agent_spawn_operations
         WHEN OLD.attempt_id IS NOT NEW.attempt_id OR OLD.provider_session_id IS NOT NEW.provider_session_id
           OR OLD.first_native_session_id IS NOT NEW.first_native_session_id
           OR OLD.first_native_published IS NOT NEW.first_native_published BEGIN
            UPDATE owner_roster_incarnations SET identity = NULL, retired = 0
                WHERE agent_id = NEW.planned_agent_id;
         END;
         CREATE TRIGGER IF NOT EXISTS owner_roster_legacy_spawn AFTER INSERT ON legacy_name_attempts
         WHEN NEW.purpose IN ('spawn', 'clone') BEGIN
            UPDATE owner_roster_incarnations SET identity = NULL, retired = 0 WHERE agent_id = NEW.agent_id;
         END;",
    )?;
    // Static SQL identifiers. These tables carry authority and exclusions,
    // unlike telemetry writes to agents.
    for (name, table, update) in [
        (
            "spawn",
            "agent_spawn_operations",
            "state, attempt_id, planned_agent_id, session_name, provider_session_id,
             prepared_workspace, first_native_session_id, first_native_published, error_code",
        ),
        (
            "claim",
            "agent_name_claims",
            "session_name, owner_id, owner_kind",
        ),
        (
            "attempt",
            "legacy_name_attempts",
            "phase, agent_id, removal_state, removal_binding_json",
        ),
    ] {
        for (suffix, event) in [
            ("insert", "INSERT".to_owned()),
            ("update", format!("UPDATE OF {update}")),
            ("delete", "DELETE".to_owned()),
        ] {
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS owner_roster_{name}_{suffix} AFTER {event} ON {table}
                 BEGIN UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1; END;"
            ))?;
        }
    }
    schema.commit()
}

pub(super) fn new_revision(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1 RETURNING revision",
        [],
        |row| row.get(0),
    )
}

pub(super) fn installed(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'owner_roster_clock')",
        [],
        |row| row.get(0),
    )
}

pub(super) fn qualify(conn: &Connection, id: &str, identity: &str) -> rusqlite::Result<u64> {
    let previous: Option<u64> = conn
        .query_row(
            "SELECT incarnation FROM owner_roster_incarnations
             WHERE agent_id = ?1 AND identity = ?2 AND retired = 0",
            params![id, identity],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(incarnation) = previous {
        return Ok(incarnation);
    }
    let incarnation = new_revision(conn)?;
    conn.execute(
        "INSERT INTO owner_roster_incarnations (agent_id, incarnation, identity)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (agent_id) DO UPDATE SET incarnation = excluded.incarnation,
             identity = excluded.identity, retired = 0",
        params![id, incarnation, identity],
    )?;
    Ok(incarnation)
}

/// Invalidate an earlier observation before updating its separate physical
/// identity sources under the roster barrier.
pub(super) fn invalidate(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    let revision = new_revision(conn)?;
    conn.execute(
        "UPDATE owner_roster_incarnations SET identity = NULL, retired = 0, incarnation = ?2
         WHERE agent_id = ?1",
        params![id, revision],
    )?;
    Ok(())
}

pub(super) fn qualified(conn: &Connection, id: &str, identity: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM owner_roster_incarnations
                       WHERE agent_id = ?1 AND identity = ?2 AND retired = 0)",
        params![id, identity],
        |row| row.get(0),
    )
}

/// Called only by the exact bound removal transaction after deleting the
/// bound database row. Older receipts and ordinary deletion do not use it.
pub(crate) fn retire(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE owner_roster_incarnations SET retired = 1 WHERE agent_id = ?1",
        [id],
    )?;
    Ok(())
}

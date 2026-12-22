use crate::manager::opencode::opencode_database_path;
use rusqlite::{limits::Limit, Connection, OpenFlags};
use std::time::Duration;

/// Read only the bound session's last primary turn. Missing indexes or a busy
/// provider must not turn an ordinary telemetry pass into a scan or a wait.
pub(super) fn observed_model(session_id: &str, started_ms: i64) -> Option<String> {
    let db = Connection::open_with_flags(
        opencode_database_path()?,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 * 1024).ok()?;
    latest_primary_model(&db, session_id, started_ms)
}

fn latest_primary_model(db: &Connection, session_id: &str, started_ms: i64) -> Option<String> {
    // Resolve the root session as the index key. A separate EXISTS filter can
    // walk every child message before rejecting it. CASE keeps non-turn rows
    // inside the limit without reading user content into Rust.
    let mut statement = db
        .prepare(
            "SELECT CASE WHEN json_extract(data, '$.role') = 'assistant'
                          AND coalesce(json_extract(data, '$.summary'), 0) = 0
                          AND coalesce(json_extract(data, '$.agent'), '') != 'compaction'
                          AND coalesce(json_extract(data, '$.mode'), '') != 'compaction'
                     THEN json_extract(data, '$.providerID', '$.modelID', '$.time.created')
                    END
             FROM message INDEXED BY message_session_time_created_id_idx
             WHERE session_id = (SELECT id FROM session WHERE id = ?1 AND parent_id IS NULL)
               AND time_created >= ?2
             ORDER BY time_created DESC, id DESC
             LIMIT 16",
        )
        .ok()?;
    let mut rows = statement
        .query(rusqlite::params![session_id, started_ms])
        .ok()?;
    while let Some(row) = rows.next().ok()? {
        let Some(metadata) = row.get::<_, Option<String>>(0).ok()? else {
            continue;
        };
        // Never substitute an older model when this turn lacks valid evidence.
        let (provider, model, created): (String, String, Option<i64>) =
            serde_json::from_str(&metadata).ok()?;
        if provider.trim().is_empty()
            || model.trim().is_empty()
            || created.is_some_and(|time| time < started_ms)
        {
            return None;
        }
        return Some(format!("{provider}/{model}"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, model TEXT);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                                   time_created INTEGER NOT NULL, data TEXT NOT NULL);
             CREATE INDEX message_session_time_created_id_idx ON message(session_id, time_created, id);
             INSERT INTO session VALUES ('ses_main', NULL, 'configured'), ('ses_other', NULL, NULL),
                                        ('ses_child', 'ses_main', NULL);",
        )
        .unwrap();
        db
    }

    #[test]
    fn follows_switches_only_on_fresh_primary_turns_of_the_bound_session() {
        let db = fixture();
        db.execute_batch(
            r#"INSERT INTO message VALUES
                ('a', 'ses_main', 99, '{"role":"assistant","providerID":"p","modelID":"old"}'),
                ('b', 'ses_main', 100, '{"role":"user","model":{"providerID":"p","modelID":"request"}}'),
                ('c', 'ses_child', 200, '{"role":"assistant","providerID":"p","modelID":"child"}'),
                ('d', 'ses_other', 300, '{"role":"assistant","providerID":"p","modelID":"other"}');"#,
        )
        .unwrap();
        assert_eq!(latest_primary_model(&db, "ses_main", 100), None);
        assert_eq!(latest_primary_model(&db, "ses_child", 100), None);

        db.execute_batch(
            r#"INSERT INTO message VALUES
                ('e', 'ses_main', 100, '{"role":"assistant","mode":"build","agent":"build",
                    "providerID":"opencode","modelID":"deepseek-v4-flash-free","time":{"created":100}}');"#,
        )
        .unwrap();
        assert_eq!(
            latest_primary_model(&db, "ses_main", 100).as_deref(),
            Some("opencode/deepseek-v4-flash-free")
        );

        db.execute_batch(
            r#"INSERT INTO message VALUES
                ('f', 'ses_main', 100, '{"role":"assistant","providerID":"q","modelID":"new"}'),
                ('g', 'ses_main', 101, '{"role":"assistant","summary":true,"providerID":"p","modelID":"small"}'),
                ('h', 'ses_main', 102, '{"role":"user","providerID":"p","modelID":"ignored"}');"#,
        )
        .unwrap();
        assert_eq!(
            latest_primary_model(&db, "ses_main", 100).as_deref(),
            Some("q/new")
        );
        db.execute_batch(r#"INSERT INTO message VALUES ('i', 'ses_main', 103, '{"role":"assistant","providerID":"opencode","modelID":"deepseek-v4-flash-free"}');"#).unwrap();
        assert_eq!(
            latest_primary_model(&db, "ses_main", 100).as_deref(),
            Some("opencode/deepseek-v4-flash-free")
        );
    }

    #[test]
    fn does_not_search_past_an_unusable_turn_or_the_indexed_window() {
        let db = fixture();
        db.execute_batch(
            r#"INSERT INTO message VALUES
                ('a', 'ses_main', 100, '{"role":"assistant","providerID":"p","modelID":"old"}');"#,
        )
        .unwrap();
        for data in [
            r#"{"role":"assistant","modelID":"partial"}"#,
            r#"{"role":"assistant","providerID":"p","modelID":""}"#,
            r#"{"role":"assistant","providerID":"p","modelID":"copied","time":{"created":99}}"#,
            "malformed",
        ] {
            db.execute(
                "INSERT OR REPLACE INTO message VALUES ('b', 'ses_main', 101, ?1)",
                [data],
            )
            .unwrap();
            assert_eq!(latest_primary_model(&db, "ses_main", 100), None);
        }
        db.execute_batch(
            r#"DELETE FROM message WHERE id = 'b';
               WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 16)
               INSERT INTO message SELECT i, 'ses_main', 100+i, '{"role":"user"}' FROM n;"#,
        )
        .unwrap();
        assert_eq!(latest_primary_model(&db, "ses_main", 100), None);
    }
}

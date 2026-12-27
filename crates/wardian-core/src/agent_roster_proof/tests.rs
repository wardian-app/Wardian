use super::*;
use crate::{agent_spawn::AgentSpawnRequest, db};
use std::time::Duration;

/// Rebuild and compare the complete proof before writing a durable reservation.
/// The callback may use only this transaction for its reservation. In
/// particular it must return before the caller starts any provider effects.
pub(crate) fn reserve_current<T>(
    conn: &Connection,
    sources: &Sources<'_>,
    expected: &ExpectedCurrent,
    reserve: impl FnOnce(&Transaction<'_>) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    with_current(conn, sources, expected, true, |tx, current| {
        if current.revision != expected.revision {
            return Err(ProofError::Stale);
        }
        reserve(tx)
    })
}

fn configuration() -> AgentConfig {
    AgentConfig {
        session_id: Uuid::new_v4().to_string(),
        session_name: "Fixture".into(),
        agent_class: "Coder".into(),
        provider: "codex".into(),
        folder: "fixture-workspace".into(),
        resume_session: Some("fixture-native".into()),
        is_off: true,
        ..Default::default()
    }
}

fn install(conn: &Connection, config: &AgentConfig) {
    db::upsert_agent_with_conn(
        conn,
        &db::AgentUpsert {
            session_id: &config.session_id,
            session_name: &config.session_name,
            description: "",
            agent_class: &config.agent_class,
            provider: &config.provider,
            workspace: Some(&config.folder),
            project: None,
            is_off: config.is_off,
            created_at: None,
        },
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO agent_name_claims VALUES (?1, 'agent', ?2, CURRENT_TIMESTAMP)",
        params![config.session_name, config.session_id],
    )
    .unwrap();
}

fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    db::run_migrations(&conn).unwrap();
    conn
}

fn sources<'a>(live: &'a [Registration], saved: &'a [Registration]) -> Sources<'a> {
    Sources {
        live,
        saved,
        replacement_ids: &[],
        hold_ids: &[],
        hold_native_ids: &[],
    }
}

#[test]
fn a_previous_provider_hold_excludes_another_uuid_for_the_same_session() {
    let conn = memory_db();
    let config = configuration();
    install(&conn, &config);
    let rows = [Registration::from(&config)];
    let current = observe(&conn, &sources(&rows, &rows), &[]).unwrap();
    let earlier = expected(&current, &config.session_id);
    let holder = Uuid::new_v4().to_string();
    let held = Sources {
        hold_ids: std::slice::from_ref(&holder),
        hold_native_ids: std::slice::from_ref(config.resume_session.as_ref().unwrap()),
        ..sources(&rows, &rows)
    };
    let proof = observe(&conn, &held, &[]).unwrap();
    assert!(proof.revision > current.revision);
    assert_eq!(proof.entries.len(), 2);
    assert!(proof
        .entries
        .iter()
        .all(|entry| entry.disposition == Disposition::Hold));
    assert!(matches!(
        reserve_current::<()>(&conn, &held, &earlier, |_| panic!("held native identity")),
        Err(ProofError::Stale)
    ));
}

fn expected(proof: &OwnerRosterProof, id: &str) -> ExpectedCurrent {
    let current = proof
        .entries
        .iter()
        .find(|entry| entry.agent_id == id)
        .unwrap();
    assert_eq!(current.disposition, Disposition::Current);
    ExpectedCurrent {
        authority: proof.authority.clone(),
        revision: proof.revision,
        agent_id: id.into(),
        incarnation: current.incarnation.unwrap(),
    }
}

#[test]
fn combines_positive_off_and_exclusion_only_identities_without_qualifying_history() {
    let conn = memory_db();
    let active = configuration();
    install(&conn, &active);
    let mut historical = configuration();
    historical.session_name = "Historical".into();
    install(&conn, &historical);
    let provisional = Uuid::new_v4().to_string();
    let uncertain = Uuid::new_v4().to_string();
    for (id, name, state) in [
        (&active.session_id, "Fixture", "registered"),
        (&provisional, "Queued", "queued"),
        (&uncertain, "UnknownEffect", "outcome_unknown"),
        (&historical.session_id, "Historical", "registered"),
    ] {
        conn.execute(
            "INSERT INTO agent_spawn_operations
             (operation_id, payload_hash, request_json, planned_agent_id, session_name,
              provider, class, state, created_at, updated_at)
             VALUES (?1, 'fixture', '{}', ?1, ?2, 'codex', 'Coder', ?3, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)",
            params![id, name, state],
        ).unwrap();
    }
    let replacement = Uuid::new_v4().to_string();
    let requested = Uuid::new_v4().to_string();
    let objects = [Registration::from(&active)];
    let sources = Sources {
        replacement_ids: std::slice::from_ref(&replacement),
        ..sources(&objects, &objects)
    };
    let proof = observe(&conn, &sources, std::slice::from_ref(&requested)).unwrap();
    let find = |id: &str| {
        proof
            .entries
            .iter()
            .find(|entry| entry.agent_id == id)
            .unwrap()
    };
    assert!(proof.complete);
    assert_eq!(find(&active.session_id).off, Some(true));
    assert_eq!(find(&provisional).disposition, Disposition::Provisional);
    assert_eq!(find(&uncertain).disposition, Disposition::Uncertain);
    assert_eq!(find(&historical.session_id).disposition, Disposition::Hold);
    assert_eq!(find(&replacement).disposition, Disposition::Hold);
    assert_eq!(find(&requested).disposition, Disposition::Unknown);
    assert_eq!(
        observe(&conn, &sources, &[]).unwrap().revision,
        proof.revision
    );

    let earlier = expected(&proof, &active.session_id);
    conn.execute(
        "UPDATE agent_spawn_operations SET attempt_id = ?1 WHERE planned_agent_id = ?2",
        params![Uuid::new_v4().to_string(), active.session_id],
    )
    .unwrap();
    let confirmed = expected(&observe(&conn, &sources, &[]).unwrap(), &active.session_id);
    assert_ne!(confirmed.incarnation, earlier.incarnation);

    let conflicting = [objects[0].clone(), objects[0].clone()];
    let proof = observe(&conn, &super::tests::sources(&conflicting, &objects), &[]).unwrap();
    assert!(proof
        .entries
        .iter()
        .all(|entry| entry.incarnation.is_none()));
}

#[test]
fn survives_database_reopen_and_rotates_after_unobserved_same_uuid_reinsertion() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let conn = Connection::open(&path).unwrap();
    db::run_migrations(&conn).unwrap();
    let config = configuration();
    install(&conn, &config);
    let registration = [Registration::from(&config)];
    let sources = sources(&registration, &registration);
    let first = expected(&observe(&conn, &sources, &[]).unwrap(), &config.session_id);
    drop(conn);

    let conn = Connection::open(&path).unwrap();
    db::run_migrations(&conn).unwrap();
    let reopened = observe(&conn, &sources, &[]).unwrap();
    assert_eq!(reopened.authority, first.authority);
    assert_eq!(reopened.revision, first.revision);
    assert_eq!(
        expected(&reopened, &config.session_id).incarnation,
        first.incarnation
    );

    db::delete_agent_records(&conn, &config.session_id).unwrap();
    let missing = super::tests::sources(&[], &[]);
    assert_eq!(
        observe(&conn, &missing, &[]).unwrap().entries[0].disposition,
        Disposition::Hold
    );
    install(&conn, &config);
    let next = expected(&observe(&conn, &sources, &[]).unwrap(), &config.session_id);
    assert!(next.revision > first.revision);
    assert_ne!(next.incarnation, first.incarnation);
    assert!(matches!(
        reserve_current::<()>(&conn, &sources, &first, |_| panic!("stale reservation")),
        Err(ProofError::Stale)
    ));

    // Both durable transitions can also occur between any two observations.
    db::delete_agent_records(&conn, &config.session_id).unwrap();
    install(&conn, &config);
    assert_ne!(
        expected(&observe(&conn, &sources, &[]).unwrap(), &config.session_id).incarnation,
        next.incarnation
    );
}

#[test]
fn a_partial_sql_read_never_exposes_current_or_runs_the_reservation() {
    let conn = memory_db();
    let config = configuration();
    install(&conn, &config);
    let rows = [Registration::from(&config)];
    let sources = sources(&rows, &rows);
    let qualified = expected(&observe(&conn, &sources, &[]).unwrap(), &config.session_id);
    conn.execute_batch("DROP TABLE legacy_name_attempts")
        .unwrap();
    assert!(matches!(
        observe(&conn, &sources, &[]),
        Err(ProofError::Storage(_))
    ));
    assert!(matches!(
        reserve_current::<()>(&conn, &sources, &qualified, |_| panic!(
            "incomplete reservation"
        )),
        Err(ProofError::Storage(_))
    ));
}

#[test]
fn a_saved_identity_round_trip_rotates_the_incarnation_without_a_reader() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let conn = Connection::open(&path).unwrap();
    db::run_migrations(&conn).unwrap();
    let first = configuration();
    install(&conn, &first);
    let rows = [Registration::from(&first)];
    let sources = sources(&rows, &rows);
    let earlier = expected(&observe(&conn, &sources, &[]).unwrap(), &first.session_id);
    let mut second = first.clone();
    second.resume_session = Some("new-native".into());
    let first = std::slice::from_ref(&first);
    let second = std::slice::from_ref(&second);
    fence_saved_identity_changes(&path, first, second).unwrap();
    fence_saved_identity_changes(&path, second, first).unwrap();
    let after = expected(&observe(&conn, &sources, &[]).unwrap(), &earlier.agent_id);
    assert!(after.revision > earlier.revision);
    assert_ne!(after.incarnation, earlier.incarnation);
    assert!(matches!(
        reserve_current::<()>(&conn, &sources, &earlier, |_| panic!("old incarnation")),
        Err(ProofError::Stale)
    ));
}

#[test]
fn immediate_reservation_serializes_the_real_async_admission_writer() {
    let _guard = crate::tests::env_lock();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    db::init_db_at_path(&path).unwrap();
    db::get_db_conn(|conn| {
        conn.busy_timeout(Duration::ZERO)?;
        Ok(())
    })
    .unwrap();

    let conn = Connection::open(&path).unwrap();
    let config = configuration();
    install(&conn, &config);
    conn.execute_batch("CREATE TABLE fixture_reservations(agent_id TEXT NOT NULL)")
        .unwrap();
    let rows = [Registration::from(&config)];
    let sources = sources(&rows, &rows);
    let qualified = expected(&observe(&conn, &sources, &[]).unwrap(), &config.session_id);
    let operation = Uuid::new_v4().to_string();
    let planned = Uuid::new_v4().to_string();
    let request = AgentSpawnRequest {
        provider: "codex".into(),
        class: "Coder".into(),
        name: Some("Second".into()),
        workspace: Some("fixture-workspace".into()),
        model: None,
        reasoning_effort: None,
    };
    reserve_current(&conn, &sources, &qualified, |tx| {
        let (operation, planned, request) = (operation.clone(), planned.clone(), request.clone());
        let blocked = std::thread::spawn(move || {
            crate::agent_spawn::admit(&operation, &request, &planned, None)
        })
        .join()
        .unwrap()
        .unwrap_err();
        assert!(blocked.contains("locked"), "{blocked}");
        tx.execute(
            "INSERT INTO fixture_reservations VALUES (?1)",
            [&qualified.agent_id],
        )?;
        Ok(())
    })
    .unwrap();
    let count: u64 = conn
        .query_row("SELECT count(*) FROM fixture_reservations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    crate::agent_spawn::admit(&operation, &request, &planned, None).unwrap();
    assert!(matches!(
        reserve_current::<()>(&conn, &sources, &qualified, |_| panic!(
            "admission invalidates the proof"
        )),
        Err(ProofError::Stale)
    ));
}

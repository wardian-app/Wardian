use super::*;
use crate::agent_lifecycle_intent::{record_agent_pause, PauseTarget};
use crate::conversation_lease::{try_acquire_lease, ConversationLeaseAcquireOutcome};
use std::sync::Barrier;

const NOW: &str = "2026-06-01T00:05:00Z";
const RECOVERY_TIME: &str = "2026-06-01T00:07:00Z";
const CHILD_STAGE: &str = "WARDIAN_COUPLED_JOURNAL_TEST_STAGE";

fn fixture() -> (CoupledDispatchIdentity, ConversationLease, CapacityBinding) {
    let invocation = RegisteredInvocation {
        interaction_id: "fixture-interaction".into(),
        agent_id: "fixture-agent".into(),
        provider: "mock".into(),
        resume_session: "fixture-session".into(),
        node_id: Some("fixture-node".into()),
        lease_kind: "automation_run".into(),
        lease_owner: "fixture-workflow/fixture-run".into(),
    };
    let lease = ConversationLease {
        agent_id: invocation.agent_id.clone(),
        provider: invocation.provider.clone(),
        resume_session: invocation.resume_session.clone(),
        owner_kind: invocation.lease_kind.clone(),
        owner_id: invocation.lease_owner.clone(),
        acquisition_id: "fixture-acquisition".into(),
        owner_node_id: invocation.node_id.clone(),
        mode: "background_resume".into(),
        started_at: NOW.into(),
        heartbeat_at: NOW.into(),
        expires_at: "2026-06-01T00:06:00Z".into(),
    };
    let capacity = CapacityBinding {
        key: "fixture-capacity".into(),
        reservation_attempt: 7,
        dispatch_attempt_id: "fixture-attempt".into(),
    };
    let identity = CoupledDispatchIdentity {
        attempt_id: capacity.dispatch_attempt_id.clone(),
        invocation,
        capacity_key: capacity.key.clone(),
        owner_incarnation: [2; 16],
        lifecycle_revision: Some(1),
    };
    (identity, lease, capacity)
}

fn connect(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    conn
}

fn init(conn: &Connection, identity: &CoupledDispatchIdentity) {
    crate::agent_lifecycle_intent::migrate(conn).unwrap();
    super::super::migrate(conn).unwrap();
    conn.execute(
        "INSERT INTO agent_lifecycle_intents (agent_id, revision, intent) VALUES (?1, 1, 'active')",
        [&identity.invocation.agent_id],
    )
    .unwrap();
}

fn prepare_file_dispatch(
    identity: &CoupledDispatchIdentity,
    lease: &ConversationLease,
    capacity: &CapacityBinding,
) -> CoupledDispatch {
    get_db_conn(|conn| {
        conn.execute(
            "INSERT INTO agent_lifecycle_intents (agent_id, revision, intent)
             VALUES (?1, 1, 'active')",
            [&identity.invocation.agent_id],
        )?;
        Ok(())
    })
    .unwrap();
    let dispatch = CoupledDispatch::prepare(identity.clone()).unwrap();
    assert!(dispatch.bind_lease(lease).is_err());
    assert!(matches!(
        try_acquire_lease(lease.clone(), NOW).unwrap(),
        ConversationLeaseAcquireOutcome::Acquired
    ));
    dispatch.bind_lease(lease).unwrap();
    dispatch.bind_submitted_capacity(capacity).unwrap();
    dispatch
}

fn run_child(test: &str, stage: &str, home: &std::path::Path) {
    let module = module_path!().split_once("::").unwrap().1;
    let test_name = format!("{module}::{test}");
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test_name])
        .env(CHILD_STAGE, stage)
        .env("WARDIAN_HOME", home)
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{stage}: {}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn migrates_standalone_rows_without_losing_pending_pause_stop() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE registered_dispatch_attempts (
            id TEXT PRIMARY KEY NOT NULL, interaction_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            provider TEXT NOT NULL, resume_session TEXT NOT NULL, node_id TEXT,
            lease_kind TEXT NOT NULL, lease_owner TEXT NOT NULL, lease_acquisition TEXT NOT NULL,
            mode TEXT NOT NULL CHECK (mode = 'standalone'), effect TEXT NOT NULL, closure TEXT,
            released INTEGER NOT NULL, owner_incarnation BLOB, lifecycle_revision INTEGER
        );
        CREATE UNIQUE INDEX idx_registered_dispatch_invocation
            ON registered_dispatch_attempts (lease_kind, lease_owner, agent_id)
            WHERE effect != 'fenced';
        CREATE TABLE registered_dispatch_pause_stops (
            agent_id TEXT NOT NULL, pause_revision INTEGER NOT NULL, attempt_id TEXT NOT NULL,
            lease_acquisition TEXT NOT NULL, owner_incarnation BLOB,
            PRIMARY KEY (agent_id, pause_revision, attempt_id)
        );
        INSERT INTO registered_dispatch_attempts VALUES (
            'fixture-attempt', 'fixture-interaction', 'fixture-agent', 'mock', 'fixture-session',
            'fixture-node', 'automation_run', 'fixture-workflow/fixture-run', 'old-acquisition',
            'standalone', 'possible', NULL, 0, zeroblob(16), 1
        );
        INSERT INTO registered_dispatch_pause_stops
        VALUES ('fixture-agent', 2, 'fixture-attempt', 'old-acquisition', zeroblob(16));",
    )
    .unwrap();
    let (identity, _, _) = fixture();
    super::super::migrate(&conn).unwrap();
    super::super::migrate(&conn).unwrap();
    assert!(lookup(&conn, &identity.invocation, &identity.attempt_id)
        .unwrap()
        .is_none());
    assert!(super::super::has_unclosed_pause_stops(&conn, "fixture-agent", 2).unwrap());
    let mut successive = identity;
    successive.attempt_id = "new-attempt".into();
    assert!(prepare(&conn, successive).is_err());
    conn.execute(
        "UPDATE registered_dispatch_attempts SET closure = 'process_closed' WHERE id = 'fixture-attempt'",
        [],
    )
    .unwrap();
    assert!(!super::super::has_unclosed_pause_stops(&conn, "fixture-agent", 2).unwrap());
}

#[test]
fn effect_and_prepared_cancellation_have_one_winner_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dispatch.db");
    let (identity, lease, capacity) = fixture();
    let conn = connect(&path);
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    init(&conn, &identity);
    prepare(&conn, identity.clone()).unwrap();
    assert!(prepare(&conn, identity.clone()).is_err());
    assert!(bind_capacity(&conn, &identity, &capacity).is_err());
    let without_lease = require_attempt(&conn, &identity).unwrap();
    bind_lease(&conn, &identity, &lease).unwrap();
    assert!(cancel_prepared(&conn, &without_lease).is_err());
    let mut wrong_capacity = capacity.clone();
    wrong_capacity.dispatch_attempt_id = "different-attempt".into();
    assert!(bind_capacity(&conn, &identity, &wrong_capacity).is_err());
    bind_capacity(&conn, &identity, &capacity).unwrap();
    wrong_capacity = capacity.clone();
    wrong_capacity.reservation_attempt += 1;
    assert!(bind_capacity(&conn, &identity, &wrong_capacity).is_err());
    assert!(!begin_effect(&conn, &identity, &lease, &wrong_capacity).unwrap());
    drop(conn);

    let barrier = Barrier::new(2);
    let (effect_won, cancel_won) = std::thread::scope(|scope| {
        let claim = scope.spawn(|| {
            let conn = connect(&path);
            barrier.wait();
            begin_effect(&conn, &identity, &lease, &capacity).unwrap()
        });
        let conn = connect(&path);
        let prepared = require_attempt(&conn, &identity).unwrap();
        barrier.wait();
        let cancelled = cancel_prepared(&conn, &prepared).unwrap();
        (claim.join().unwrap(), cancelled)
    });
    assert_ne!(effect_won, cancel_won);

    let conn = connect(&path);
    let record = require_attempt(&conn, &identity).unwrap();
    assert_eq!(record.capacity, Some(capacity.clone()));
    assert_eq!(record.lease_acquisition, Some(lease.acquisition_id.clone()));
    assert!(!begin_effect(&conn, &identity, &lease, &capacity).unwrap());
    let mut retry = identity.clone();
    retry.attempt_id = "fresh-attempt".into();
    assert!(prepare(&conn, retry.clone()).is_err());
    assert!(finish_release(&conn, &record).is_err());
    assert!(record_closure(&conn, &record, CoupledClosure::NoResource).is_err());
    if effect_won {
        assert!(!cancel_prepared(&conn, &record).unwrap());
        record_effect(&conn, &record, DispatchEffectEvidence::NoEffect).unwrap();
        assert!(record_effect(&conn, &record, DispatchEffectEvidence::Accepted).is_err());
    } else {
        assert!(record_closure(&conn, &record, CoupledClosure::ProcessClosed).is_err());
    }
    record_closure(&conn, &record, CoupledClosure::NoChild).unwrap();
    assert!(prepare(&conn, retry.clone()).is_err());
    finish_release(&conn, &record).unwrap();
    prepare(&conn, retry).unwrap();
}

#[test]
fn pause_and_resume_aba_fences_a_prepared_coupled_attempt() {
    let conn = Connection::open_in_memory().unwrap();
    let (identity, lease, capacity) = fixture();
    init(&conn, &identity);
    prepare(&conn, identity.clone()).unwrap();
    bind_lease(&conn, &identity, &lease).unwrap();
    bind_capacity(&conn, &identity, &capacity).unwrap();
    conn.execute(
        "UPDATE agent_lifecycle_intents SET revision = 2, intent = 'paused', pause_host = zeroblob(16)",
        [],
    )
    .unwrap();
    assert!(!begin_effect(&conn, &identity, &lease, &capacity).unwrap());
    conn.execute(
        "UPDATE agent_lifecycle_intents SET revision = 3, intent = 'active', pause_host = NULL",
        [],
    )
    .unwrap();
    assert!(!begin_effect(&conn, &identity, &lease, &capacity).unwrap());
    let record = require_attempt(&conn, &identity).unwrap();
    assert_eq!(record.effect, DispatchEffect::Prepared);
    assert!(cancel_prepared(&conn, &record).unwrap());
    record_closure(&conn, &record, CoupledClosure::NoChild).unwrap();
    finish_release(&conn, &record).unwrap();
    let mut no_acquisition = identity;
    no_acquisition.attempt_id = "no-acquisition".into();
    no_acquisition.lifecycle_revision = Some(3);
    prepare(&conn, no_acquisition.clone()).unwrap();
    let record = require_attempt(&conn, &no_acquisition).unwrap();
    assert!(record_closure(&conn, &record, CoupledClosure::NoResource).is_err());
    assert!(cancel_prepared(&conn, &record).unwrap());
    record_closure(&conn, &record, CoupledClosure::NoResource).unwrap();
}

#[test]
fn closed_recovery_page_preserves_exact_pause_and_excludes_ineligible_attempts() {
    let conn = Connection::open_in_memory().unwrap();
    let (identity, lease, capacity) = fixture();
    init(&conn, &identity);
    prepare(&conn, identity.clone()).unwrap();
    bind_lease(&conn, &identity, &lease).unwrap();
    bind_capacity(&conn, &identity, &capacity).unwrap();
    assert!(begin_effect(&conn, &identity, &lease, &capacity).unwrap());
    super::super::request_pause_stops(&conn, &identity.invocation.agent_id, 2).unwrap();
    let open = require_attempt(&conn, &identity).unwrap();
    assert_eq!(open.stop, DispatchStopState::Requested);
    assert!(closed_unreleased_page(&conn, None, 1).unwrap().is_empty());
    record_closure(&conn, &open, CoupledClosure::ProcessClosed).unwrap();

    let mut fenced = identity.clone();
    fenced.attempt_id = "second-attempt".into();
    fenced.invocation.interaction_id = "second-interaction".into();
    fenced.invocation.lease_owner = "fixture-workflow/second-run".into();
    prepare(&conn, fenced.clone()).unwrap();
    let prepared = require_attempt(&conn, &fenced).unwrap();
    assert!(cancel_prepared(&conn, &prepared).unwrap());
    record_closure(&conn, &prepared, CoupledClosure::NoResource).unwrap();
    conn.execute(
        "INSERT INTO registered_dispatch_attempts (
            id, interaction_id, agent_id, provider, resume_session, lease_kind,
            lease_owner, lease_acquisition, mode, effect, closure
         ) VALUES ('excluded-standalone', 'standalone-interaction', 'standalone-agent',
                   'mock', 'standalone-session', 'automation_run', 'standalone-run',
                   'standalone-lease', 'standalone', 'possible', 'process_closed')",
        [],
    )
    .unwrap();

    let first = closed_unreleased_page(&conn, None, 1).unwrap();
    assert_eq!(first, vec![require_attempt(&conn, &identity).unwrap()]);
    assert_eq!(first[0].stop, DispatchStopState::Closed);
    assert!(first[0].pause_requested);
    assert_eq!(first[0].effect_evidence, None);
    assert_eq!(first[0].capacity, Some(capacity));
    let second = closed_unreleased_page(&conn, Some(&identity.attempt_id), 1).unwrap();
    assert_eq!(second, vec![require_attempt(&conn, &fenced).unwrap()]);
    assert_eq!(second[0].closure, Some(CoupledClosure::NoResource));
    assert!(!second[0].pause_requested);
    assert!(closed_unreleased_page(&conn, Some(&fenced.attempt_id), 1)
        .unwrap()
        .is_empty());
    finish_release(&conn, &first[0]).unwrap();
    assert_eq!(closed_unreleased_page(&conn, None, 128).unwrap(), second);
    assert!(closed_unreleased_page(&conn, None, 0).unwrap().is_empty());
    assert!(closed_unreleased_page(&conn, None, 129).is_err());
}

#[test]
fn supervisor_restart_retains_unknown_and_releases_only_exact_closure() {
    let (identity, lease, capacity) = fixture();
    match std::env::var(CHILD_STAGE).as_deref() {
        Ok("admit") => {
            crate::db::init_db().unwrap();
            let dispatch = prepare_file_dispatch(&identity, &lease, &capacity);
            let result = dispatch.begin_effect(&lease, &capacity, NOW, |transition| {
                transition.commit(&capacity)?;
                Err("fixture lost the gate outcome after journal commit".into())
            });
            assert_eq!(
                result.unwrap_err(),
                "fixture lost the gate outcome after journal commit"
            );
            let paused = record_agent_pause(
                &identity.invocation.agent_id,
                identity.lifecycle_revision,
                PauseTarget {
                    host_incarnation: identity.owner_incarnation,
                    runtime_generation: None,
                },
            )
            .unwrap();
            assert!(!paused.pause_stop_confirmed);
        }
        Ok("recover") => {
            crate::db::init_db().unwrap();
            let read = || {
                lookup_coupled_dispatch(&identity.invocation, &identity.attempt_id)
                    .unwrap()
                    .unwrap()
            };
            let record = read();
            assert_eq!(record.effect, DispatchEffect::Possible);
            assert_eq!(record.stop, DispatchStopState::Requested);
            assert_eq!(record.effect_evidence, None);
            assert_eq!(record.capacity, Some(capacity.clone()));
            assert!(!cancel_coupled_prepared(&record).unwrap());
            assert!(release_coupled_dispatch(&record, |_| panic!("closure is missing")).is_err());
            let successor = ConversationLease {
                acquisition_id: "fixture-successor".into(),
                started_at: RECOVERY_TIME.into(),
                heartbeat_at: RECOVERY_TIME.into(),
                expires_at: "2026-06-01T00:08:00Z".into(),
                ..lease
            };
            assert!(matches!(
                try_acquire_lease(successor.clone(), RECOVERY_TIME).unwrap(),
                ConversationLeaseAcquireOutcome::Conflict(_)
            ));
            let mut wrong = record.clone();
            wrong.lease_acquisition = Some("fixture-successor".into());
            assert!(record_coupled_closure(&wrong, CoupledClosure::ProcessClosed).is_err());
            record_coupled_closure(&record, CoupledClosure::ProcessClosed).unwrap();
            assert!(release_coupled_dispatch(&record, |_| Ok(false)).is_err());
            assert!(matches!(
                try_acquire_lease(successor.clone(), RECOVERY_TIME).unwrap(),
                ConversationLeaseAcquireOutcome::Conflict(_)
            ));
            release_coupled_dispatch(&record, |current| {
                Ok(current.capacity.as_ref() == Some(&capacity))
            })
            .unwrap();
            assert!(read().released);
            assert_eq!(read().stop, DispatchStopState::Closed);
            assert_eq!(read().effect_evidence, None);
            assert!(matches!(
                try_acquire_lease(successor, RECOVERY_TIME).unwrap(),
                ConversationLeaseAcquireOutcome::Acquired
            ));
            let mut retry = identity;
            retry.attempt_id = "fresh-attempt".into();
            assert!(CoupledDispatch::prepare(retry).is_err());
        }
        _ => {
            let directory = tempfile::tempdir().unwrap();
            for stage in ["admit", "recover"] {
                run_child(
                    "supervisor_restart_retains_unknown_and_releases_only_exact_closure",
                    stage,
                    directory.path(),
                );
            }
        }
    }
}

#[test]
fn capacity_gate_neither_grants_without_cas_nor_waits_for_a_busy_journal() {
    if std::env::var(CHILD_STAGE).as_deref() != Ok("gate") {
        let directory = tempfile::tempdir().unwrap();
        run_child(
            "capacity_gate_neither_grants_without_cas_nor_waits_for_a_busy_journal",
            "gate",
            directory.path(),
        );
        return;
    }
    crate::db::init_db().unwrap();
    let (identity, lease, capacity) = fixture();
    let dispatch = prepare_file_dispatch(&identity, &lease, &capacity);
    let writer = connect(&crate::paths::state_db_path().unwrap());
    let result = dispatch.begin_effect(&lease, &capacity, NOW, |transition| {
        let lock = Transaction::new_unchecked(&writer, TransactionBehavior::Immediate).unwrap();
        let start = std::time::Instant::now();
        let result = transition.commit(&capacity);
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(lock);
        result
    });
    assert!(result.is_err());
    let record = lookup_coupled_dispatch(&identity.invocation, &identity.attempt_id)
        .unwrap()
        .unwrap();
    assert_eq!(record.effect, DispatchEffect::Prepared);
    assert!(cancel_coupled_prepared(&record).unwrap());
    record_coupled_closure(&record, CoupledClosure::NoChild).unwrap();
    release_coupled_dispatch(&record, |_| Ok(true)).unwrap();

    let mut identity = identity;
    identity.attempt_id = "fixture-next-attempt".into();
    let next = CoupledDispatch::prepare(identity.clone()).unwrap();
    let lease = ConversationLease {
        acquisition_id: "fixture-next-acquisition".into(),
        ..lease
    };
    assert!(matches!(
        try_acquire_lease(lease.clone(), NOW).unwrap(),
        ConversationLeaseAcquireOutcome::Acquired
    ));
    next.bind_lease(&lease).unwrap();
    let capacity = CapacityBinding {
        reservation_attempt: capacity.reservation_attempt + 1,
        dispatch_attempt_id: identity.attempt_id.clone(),
        ..capacity
    };
    next.bind_submitted_capacity(&capacity).unwrap();
    assert!(!next
        .begin_effect(&lease, &capacity, NOW, |_| Ok(()))
        .unwrap());
    let record = lookup_coupled_dispatch(&identity.invocation, &identity.attempt_id)
        .unwrap()
        .unwrap();
    assert_eq!(record.effect, DispatchEffect::Prepared);
}

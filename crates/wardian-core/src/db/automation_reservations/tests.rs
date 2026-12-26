use super::*;
use crate::agent_roster_proof::{self, Disposition, Registration, Sources};
use crate::db::{run_migrations, upsert_agent_with_conn, AgentUpsert};
use crate::models::AgentConfig;
use std::sync::{Arc, Barrier};
use std::time::Duration;
use uuid::Uuid;

struct Fixture {
    directory: tempfile::TempDir,
    registration: [Registration; 1],
    expected: ExpectedCurrent,
    caller: String,
    invocation: Invocation,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let config = AgentConfig {
            session_id: Uuid::new_v4().to_string(),
            session_name: "Synthetic Worker".into(),
            provider: "mock".into(),
            ..Default::default()
        };
        upsert_agent_with_conn(
            &conn,
            &AgentUpsert {
                session_id: &config.session_id,
                session_name: &config.session_name,
                description: "",
                agent_class: &config.agent_class,
                provider: &config.provider,
                workspace: None,
                project: None,
                is_off: false,
                created_at: None,
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_name_claims VALUES (?1, 'agent', ?2, CURRENT_TIMESTAMP)",
            params![config.session_name, config.session_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_lifecycle_intents (agent_id, revision, intent) VALUES (?1, 1, 'active')",
            [&config.session_id],
        )
        .unwrap();
        let registration = [Registration::from(&config)];
        let proof = agent_roster_proof::observe(&conn, &sources(&registration), &[]).unwrap();
        let entry = &proof.entries[0];
        assert_eq!(entry.disposition, Disposition::Current);
        let expected = ExpectedCurrent {
            authority: proof.authority,
            revision: proof.revision,
            agent_id: config.session_id.clone(),
            incarnation: entry.incarnation.unwrap(),
        };
        // Seed the unrelated application tables without repeated file syncs.
        // Exercise reservation and reopen on disk using normal WAL durability.
        let path = directory.path().join("state.db");
        conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let disk = Connection::open(path).unwrap();
        disk.pragma_update(None, "journal_mode", "WAL").unwrap();
        Self {
            directory,
            registration,
            expected,
            caller: Uuid::new_v4().to_string(),
            invocation: Invocation {
                exact: ExactRequest {
                    request_id: Uuid::new_v4().to_string(),
                    attempt_id: Uuid::new_v4().to_string(),
                    recipient_id: config.session_id,
                },
                workflow_id: "workflow".into(),
                workflow_version: "a".repeat(64),
                node_id: "agent".into(),
            },
        }
    }

    fn connect(&self) -> Connection {
        let conn = Connection::open(self.directory.path().join("state.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(2)).unwrap();
        conn
    }

    fn caller(&self) -> Caller<'_> {
        Caller {
            id: &self.caller,
            audience: "fixture-automation",
        }
    }

    fn reserve(&self, run_id: &str) -> Reservation {
        self.owner_transaction(|tx| {
            reserve(
                tx,
                &self.expected,
                self.caller(),
                input(&self.invocation, run_id),
                |_| Ok(()),
            )
        })
        .unwrap()
    }

    fn owner_transaction<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> Result<T, ProofError>,
    ) -> Result<T, ProofError> {
        agent_roster_proof::reserve_current(
            &self.connect(),
            &sources(&self.registration),
            &self.expected,
            action,
        )
    }
}

fn sources(roster: &[Registration]) -> Sources<'_> {
    Sources {
        live: roster,
        saved: roster,
        replacement_ids: &[],
        hold_ids: &[],
        hold_native_ids: &[],
    }
}

fn input<'a>(invocation: &'a Invocation, run_id: &'a str) -> ReservationInput<'a> {
    ReservationInput {
        invocation,
        run_id,
        request_digest: &[1; 32],
        active_lifecycle: ExpectedActiveLifecycle { revision: 1 },
        dispatch_key: None,
    }
}

#[test]
fn lost_replies_recover_only_the_authorized_committed_binding() {
    let fixture = Fixture::new();
    let exact = &fixture.invocation.exact;
    let caller = fixture.caller();
    let read = |caller, exact, authorize: fn(Authorization<'_>) -> Result<(), ProofError>| {
        fixture
            .owner_transaction(|tx| lookup(tx, &fixture.expected, caller, exact, authorize))
            .unwrap()
    };
    let aborted = fixture.owner_transaction(|tx| {
        assert!(matches!(
            reserve(
                tx,
                &fixture.expected,
                caller,
                input(&fixture.invocation, "uncommitted"),
                |_| Ok(()),
            )?,
            Reservation::Created(_)
        ));
        Err::<(), _>(ProofError::Denied)
    });
    assert!(matches!(aborted, Err(ProofError::Denied)));
    assert!(read(caller, exact, |_| panic!("uncommitted receipt")).is_none());
    assert!(matches!(
        fixture.owner_transaction(|tx| reserve(
            tx,
            &fixture.expected,
            caller,
            input(&fixture.invocation, "ungranted"),
            |authorization| {
                assert_eq!(authorization.operation, Operation::Reserve);
                Err(ProofError::Denied)
            },
        )),
        Err(ProofError::Denied)
    ));
    assert!(read(caller, exact, |_| panic!("denied reservation")).is_none());

    let Reservation::Created(receipt) = fixture.reserve("original") else {
        panic!("expected reservation")
    };
    let reloaded = read(caller, exact, |authorization| {
        assert_eq!(authorization.operation, Operation::Lookup);
        assert_eq!(authorization.caller.audience, "fixture-automation");
        assert_eq!(authorization.receipt.run_id, "original");
        assert_eq!(authorization.receipt.invocation.workflow_id, "workflow");
        assert_eq!(
            authorization.receipt.invocation.workflow_version,
            "a".repeat(64)
        );
        assert_eq!(authorization.receipt.invocation.node_id, "agent");
        assert_eq!(
            authorization.receipt.invocation.exact.recipient_id,
            authorization.current_registration.agent_id
        );
        assert_eq!(authorization.current_lifecycle.unwrap().revision, 1);
        Ok(())
    });
    assert_eq!(reloaded, Some(receipt.clone()));
    assert!(read(caller, exact, |_| Err(ProofError::Denied)).is_none());
    for unauthorized in [
        Caller {
            id: "00000000-0000-4000-8000-000000000001",
            ..caller
        },
        Caller {
            audience: "fixture-other-operation",
            ..caller
        },
    ] {
        assert!(read(unauthorized, exact, |_| panic!(
            "caller or audience mismatch"
        ))
        .is_none());
    }
    let mut other_target = exact.clone();
    other_target.recipient_id = Uuid::new_v4().to_string();
    assert!(read(caller, &other_target, |_| panic!("recipient mismatch")).is_none());
    let mut other_attempt = fixture.invocation.clone();
    other_attempt.exact.attempt_id = Uuid::new_v4().to_string();
    assert!(read(caller, &other_attempt.exact, |_| panic!("attempt mismatch")).is_none());

    let retry = |invocation, digest, allow| {
        fixture.owner_transaction(|tx| {
            reserve(
                tx,
                &fixture.expected,
                caller,
                ReservationInput {
                    request_digest: digest,
                    ..input(invocation, "other-run")
                },
                |authorization| {
                    assert_eq!(authorization.operation, Operation::Lookup);
                    assert_eq!(*authorization.receipt, receipt);
                    if allow {
                        Ok(())
                    } else {
                        Err(ProofError::Denied)
                    }
                },
            )
        })
    };
    assert!(matches!(
        retry(&fixture.invocation, &[1; 32], false),
        Err(ProofError::Denied)
    ));
    assert_eq!(
        retry(&fixture.invocation, &[1; 32], true).unwrap(),
        Reservation::Retained(receipt.clone())
    );
    assert_eq!(
        retry(&fixture.invocation, &[2; 32], true).unwrap(),
        Reservation::Conflict
    );
    assert_eq!(
        retry(&other_attempt, &[1; 32], true).unwrap(),
        Reservation::Conflict
    );
    let mut other_version = fixture.invocation.clone();
    other_version.workflow_version = "b".repeat(64);
    assert_eq!(
        retry(&other_version, &[1; 32], true).unwrap(),
        Reservation::Conflict
    );
}

#[test]
fn concurrent_duplicates_observe_one_reserved_run() {
    let fixture = Arc::new(Fixture::new());
    let barrier = Arc::new(Barrier::new(2));
    let handles = ["first", "second"].map(|run_id| {
        let fixture = fixture.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            fixture.reserve(run_id)
        })
    });
    let [first, second] = handles.map(|handle| handle.join().unwrap());
    let (Reservation::Created(created), Reservation::Retained(retained)) = (match first {
        Reservation::Created(_) => (first, second),
        _ => (second, first),
    }) else {
        panic!("expected exactly one reservation")
    };
    assert_eq!(created, retained);
}

#[test]
fn lifecycle_and_registration_aba_fence_stale_authority() {
    let fixture = Fixture::new();
    let Reservation::Created(receipt) = fixture.reserve("earlier-incarnation") else {
        panic!("expected reservation")
    };
    let mut later = fixture.invocation.clone();
    later.exact.request_id = Uuid::new_v4().to_string();
    later.exact.attempt_id = Uuid::new_v4().to_string();
    let set_intent = |sql| {
        fixture
            .connect()
            .execute(sql, [&fixture.expected.agent_id])
            .unwrap();
    };
    set_intent(
        "UPDATE agent_lifecycle_intents SET revision = 2, intent = 'paused',
                pause_host = zeroblob(16) WHERE agent_id = ?1",
    );
    let reserve_at = |revision| {
        fixture.owner_transaction(|tx| {
            reserve(
                tx,
                &fixture.expected,
                fixture.caller(),
                ReservationInput {
                    active_lifecycle: ExpectedActiveLifecycle { revision },
                    ..input(&later, "later")
                },
                |_| panic!("stale or paused admission reached host authorization"),
            )
        })
    };
    assert!(matches!(reserve_at(2), Err(ProofError::Stale)));
    set_intent(
        "UPDATE agent_lifecycle_intents SET revision = 3, intent = 'active',
                pause_host = NULL WHERE agent_id = ?1",
    );
    assert!(matches!(reserve_at(1), Err(ProofError::Stale)));
    assert!(!fixture
        .owner_transaction(|tx| record_host_started(tx, fixture.caller(), &receipt, "engine"))
        .unwrap());
    let prior = fixture
        .owner_transaction(|tx| {
            lookup(
                tx,
                &fixture.expected,
                fixture.caller(),
                &fixture.invocation.exact,
                |authorization| {
                    assert_eq!(authorization.current_lifecycle.unwrap().revision, 3);
                    assert_eq!(
                        authorization.receipt.registration.lifecycle_revision,
                        Some(1)
                    );
                    Ok(())
                },
            )
        })
        .unwrap();
    assert_eq!(prior, Some(receipt));

    set_intent(
        "UPDATE agent_lifecycle_intents SET revision = 4, dormancy_binding = '{}',
         dormancy_host = zeroblob(16), dormancy_runtime_generation = 1 WHERE agent_id = ?1",
    );
    assert!(matches!(reserve_at(4), Err(ProofError::Stale)));
    set_intent(
        "UPDATE agent_lifecycle_intents SET revision = 5, intent = 'off',
         dormancy_binding = NULL, dormancy_host = NULL, dormancy_runtime_generation = NULL
         WHERE agent_id = ?1",
    );
    assert!(matches!(reserve_at(5), Err(ProofError::Stale)));
    set_intent("DELETE FROM agent_lifecycle_intents WHERE agent_id = ?1");
    assert!(matches!(reserve_at(5), Err(ProofError::Stale)));

    agent_roster_proof::fence_registration_epoch(
        &fixture.directory.path().join("state.db"),
        &fixture.expected.agent_id,
    )
    .unwrap();
    let connection = fixture.connect();
    let roster = sources(&fixture.registration);
    let restored = agent_roster_proof::observe(&connection, &roster, &[]).unwrap();
    let replacement = ExpectedCurrent {
        authority: restored.authority,
        revision: restored.revision,
        agent_id: fixture.expected.agent_id.clone(),
        incarnation: restored.entries[0].incarnation.unwrap(),
    };
    assert_ne!(replacement.incarnation, fixture.expected.incarnation);
    assert!(matches!(
        fixture.owner_transaction::<()>(|_| panic!("stale authority reached reservation writer")),
        Err(ProofError::Stale)
    ));
    assert!(
        agent_roster_proof::reserve_current(&connection, &roster, &replacement, |tx| {
            lookup(
                tx,
                &replacement,
                fixture.caller(),
                &fixture.invocation.exact,
                |_| panic!("receipt belongs to an old registration"),
            )
        })
        .unwrap()
        .is_none()
    );
}

#[test]
fn exact_receipt_distinguishes_initialized_host_from_provider_evidence() {
    let fixture = Fixture::new();
    let exact = &fixture.invocation.exact;
    let capacity_key = "workflow:bound";
    let reservation = fixture
        .owner_transaction(|tx| {
            reserve(
                tx,
                &fixture.expected,
                fixture.caller(),
                ReservationInput {
                    dispatch_key: Some(capacity_key),
                    ..input(&fixture.invocation, "controller-run")
                },
                |_| Ok(()),
            )
        })
        .unwrap();
    let Reservation::Created(receipt) = reservation else {
        panic!("expected the original worker");
    };
    assert!(!receipt.host_started);
    assert_eq!(receipt.provider, ProviderDisposition::Unknown);
    let lookup_original = || {
        agent_roster_proof::read_current(
            &fixture.connect(),
            &sources(&fixture.registration),
            &fixture.expected,
            |tx| lookup(tx, &fixture.expected, fixture.caller(), exact, |_| Ok(())),
        )
        .unwrap()
        .unwrap()
    };
    assert!(fixture
        .owner_transaction(|tx| record_host_started(
            tx,
            fixture.caller(),
            &receipt,
            &"a".repeat(64)
        ))
        .unwrap());
    assert!(!fixture
        .owner_transaction(|tx| record_host_started(
            tx,
            fixture.caller(),
            &receipt,
            &"a".repeat(64)
        ))
        .unwrap());
    let started = lookup_original();
    assert!(started.host_started);
    assert_eq!(started.provider, ProviderDisposition::Unknown);
    assert_eq!(started.workflow_completion, None);

    let write_acceptance = |attempt: &str, acquisition: &str, ordinal: u64, interaction: &str| {
        fixture
            .connect()
            .execute(
                "INSERT INTO registered_dispatch_attempts (
                id, interaction_id, agent_id, provider, resume_session, node_id,
                lease_kind, lease_owner, lease_acquisition, mode, effect, owner_incarnation,
                capacity_key, capacity_ordinal, effect_evidence
             ) VALUES (?1, ?2, ?3, 'mock', '', 'agent', 'automation_run', ?4, ?5,
                       'coupled', 'possible', zeroblob(16), ?4, ?6, 'accepted')",
                params![
                    attempt,
                    interaction,
                    exact.recipient_id,
                    capacity_key,
                    acquisition,
                    ordinal
                ],
            )
            .unwrap();
    };
    write_acceptance("other-attempt", "other-lease", 1, "other-interaction");
    assert_eq!(lookup_original().provider, ProviderDisposition::Unknown);
    fixture
        .connect()
        .execute(
            "UPDATE registered_dispatch_attempts
         SET effect = 'possible', effect_evidence = 'no_effect', closure = 'no_child', released = 1
         WHERE id = 'other-attempt'",
            [],
        )
        .unwrap();
    write_acceptance(&exact.attempt_id, "exact-lease", 2, "exact-interaction");
    let accepted = lookup_original();
    assert_eq!(accepted.provider, ProviderDisposition::Accepted);
    assert_eq!(accepted.workflow_completion, None);
}

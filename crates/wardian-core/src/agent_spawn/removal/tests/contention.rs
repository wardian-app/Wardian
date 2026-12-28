//! Each removal transaction against other writers of the lease store and SQLite.
use super::*;
use crate::conversation_lease::{self as leases, try_hold_lifecycle_lease, ConversationLease};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc;
use std::time::Duration;

const STEPS: [Step; 5] = [
    Step::Loaded,
    Step::Unloaded,
    Step::Admission,
    Step::Seal,
    Step::Completion,
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Loaded,
    Unloaded,
    Admission,
    Seal,
    Completion,
}

type Fence = Result<Option<LifecycleLeaseHold>, RemovalError>;
/// Whether the agent has a row, and the state of its removal ticket.
type Saved = (bool, Option<String>);

struct Case {
    step: Step,
    config: AgentConfig,
    row: crate::db::AgentRow,
    ticket: Option<BoundRemovalTicket>,
    lease: ConversationLease,
    previous_home: Option<std::ffi::OsString>,
    home: tempfile::TempDir,
}

impl Drop for Case {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        // Close the file so that the temporary home can be deleted.
        crate::db::init_db_at_path(std::path::Path::new(":memory:")).unwrap();
    }
}

impl Case {
    /// The caller holds the environment lock.
    fn new(step: Step) -> Self {
        let (home, mut config) = fixture();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", home.path());
        if matches!(step, Step::Loaded | Step::Unloaded) {
            // An agent without a name attempt has the ordinary deletion.
            config.session_id = uuid::Uuid::new_v4().to_string();
            config.session_name = "Ordinary".into();
            crate::db::upsert_agent(&crate::db::AgentUpsert {
                session_id: &config.session_id,
                session_name: &config.session_name,
                description: "",
                agent_class: &config.agent_class,
                provider: &config.provider,
                workspace: Some(&config.folder),
                project: None,
                is_off: true,
                created_at: None,
            })
            .unwrap();
        }
        let ticket = match step {
            Step::Seal => Some(admit(&config)),
            Step::Completion => Some(
                seal_bound_removal(&admit(&config), &closure(), &profile(), || Ok(None)).unwrap(),
            ),
            _ => None,
        };
        let now = chrono::Utc::now();
        let lease = ConversationLease {
            agent_id: config.session_id.clone(),
            provider: config.provider.clone(),
            resume_session: String::new(),
            owner_kind: "agent_lifecycle".into(),
            owner_id: "remove:fixture".into(),
            acquisition_id: "removal-acquisition".into(),
            owner_node_id: None,
            mode: "lifecycle_transition".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(5)).to_rfc3339(),
        };
        leases::save_leases(std::slice::from_ref(&lease)).unwrap();
        let row = crate::db::get_all_agents()
            .unwrap()
            .into_iter()
            .find(|row| row.session_id == config.session_id)
            .unwrap();
        Self {
            step,
            config,
            row,
            ticket,
            lease,
            previous_home,
            home,
        }
    }

    fn hold(&self, minutes: i64) -> Fence {
        let duration = chrono::Duration::minutes(minutes);
        Ok(Some(try_hold_lifecycle_lease(
            &self.lease.owner(),
            &self.config.session_id,
            duration,
        )?))
    }

    fn run(&self, fence: impl FnOnce() -> Fence) -> Result<(), RemovalError> {
        let id = &self.config.session_id;
        let ticket = self.ticket.as_ref();
        match self.step {
            Step::Loaded => crate::db::delete_agent_after_owned_removal_fenced(id, true, fence),
            Step::Unloaded => crate::db::delete_unloaded_agent_fenced(&self.row, fence),
            Step::Admission => {
                let identity = RemovalAgentIdentity::from(&self.config);
                admit_bound_removal(&identity, None, &profile(), fence).map(drop)
            }
            Step::Seal => {
                seal_bound_removal(ticket.unwrap(), &closure(), &profile(), fence).map(drop)
            }
            Step::Completion => complete_bound_removal(ticket.unwrap(), &[], &profile(), fence),
        }
    }

    /// A connection apart from the shared one that never waits for a writer.
    fn connection(&self) -> Connection {
        let conn = Connection::open(self.home.path().join("state.db")).unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        conn
    }

    fn saved(&self) -> Saved {
        self.connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE session_id = ?1),
                    (SELECT removal_state FROM legacy_name_attempts WHERE agent_id = ?1)",
                [&self.config.session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn after(&self) -> Saved {
        match self.step {
            Step::Loaded | Step::Unloaded => (false, None),
            Step::Admission => (true, Some("intent".into())),
            Step::Seal => (true, Some("closure_proved".into())),
            Step::Completion => (false, Some("done".into())),
        }
    }
}

#[test]
fn each_case_has_its_own_file_with_production_schema_and_durability() {
    let _env = crate::tests::env_lock();
    type Object = (String, String, Option<String>);
    fn schema(conn: &Connection) -> rusqlite::Result<Vec<Object>> {
        conn.prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect()
    }
    let started_twice = Connection::open_in_memory().unwrap();
    crate::db::run_migrations(&started_twice).unwrap();
    crate::db::run_migrations(&started_twice).unwrap();
    let expected = schema(&started_twice).unwrap();

    let authorities = [(); 2].map(|()| {
        let case = Case::new(Step::Admission);
        let other = case.connection();
        crate::db::get_db_conn(|conn| {
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
            let sync: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
            assert_eq!((mode.as_str(), sync), ("wal", 2), "WAL with full sync");
            assert_eq!(schema(conn)?, expected);
            // Both connections use one file, which has one writer.
            conn.execute_batch("BEGIN IMMEDIATE")?;
            assert!(other.execute_batch("BEGIN IMMEDIATE").is_err());
            conn.execute_batch("ROLLBACK")?;
            other.execute_batch("BEGIN IMMEDIATE; ROLLBACK")?;
            let clock = "SELECT authority FROM owner_roster_clock";
            Ok(conn.query_row(clock, [], |row| row.get::<_, String>(0))?)
        })
        .unwrap()
    });
    assert_ne!(authorities[0], authorities[1]);
}

#[test]
fn contention_rolls_back_and_the_same_removal_can_run_again() {
    let _env = crate::tests::env_lock();
    // Another thread of this process has both locks. Another process has only
    // the lock file, for which a second open file is equivalent.
    let holders = STEPS.map(|step| [(step, false), (step, true)]);
    for (step, other_process) in holders.into_iter().flatten() {
        let case = Case::new(step);
        let before = case.saved();
        let lock_path = leases::lease_path()
            .unwrap()
            .with_file_name("conversation-leases.lock");
        let (entered, holds) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            // Dropped if an assertion fails, so that the writer always ends.
            let release = release;
            scope.spawn(move || {
                let wait = || {
                    entered.send(()).unwrap();
                    let _ = released.recv();
                };
                if other_process {
                    let file = std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(false)
                        .write(true)
                        .open(lock_path)
                        .unwrap();
                    fs2::FileExt::lock_exclusive(&file).unwrap();
                    wait();
                } else {
                    leases::inspect_leases_locked(|_| wait()).unwrap();
                }
            });
            holds.recv().unwrap();
            assert_eq!(
                case.run(|| case.hold(5)),
                Err(RemovalError::Contended),
                "{step:?} {other_process}"
            );
            assert_eq!(case.saved(), before);
            // The SQLite writer is free although the lease store is not.
            let other = case.connection();
            other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
            release.send(()).unwrap();
        });
        // Contention did not touch the lease.
        assert_eq!(
            leases::load_leases_checked().unwrap(),
            std::slice::from_ref(&case.lease)
        );
        case.run(|| case.hold(5)).unwrap();
        assert_eq!(case.saved(), case.after(), "{step:?}");
    }
}

static WAITS_FOR_WRITER: AtomicBool = AtomicBool::new(false);

/// SQLite calls this while another connection has the writer.
unsafe extern "C" fn busy(_: *mut std::ffi::c_void, count: std::ffi::c_int) -> std::ffi::c_int {
    WAITS_FOR_WRITER.store(true, SeqCst);
    std::thread::sleep(Duration::from_millis(1));
    i32::from(count < 5_000)
}

/// Changes the lease while each removal waits for the SQLite writer. The lease
/// decides only after that wait.
fn change_lease_during_the_writer_wait(change: &str) {
    let _env = crate::tests::env_lock();
    for step in STEPS {
        let case = Case::new(step);
        let before = case.saved();
        let writer = case.connection();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        WAITS_FOR_WRITER.store(false, SeqCst);
        crate::db::get_db_conn(|conn| {
            // SAFETY: the handle is live, and the callback is static and
            // never uses this connection.
            let code = unsafe {
                rusqlite::ffi::sqlite3_busy_handler(conn.handle(), Some(busy), std::ptr::null_mut())
            };
            assert_eq!(code, rusqlite::ffi::SQLITE_OK);
            Ok(())
        })
        .unwrap();
        let writer_ended = AtomicBool::new(false);
        let mut found = case.lease.clone();
        let result = std::thread::scope(|scope| {
            let removal = scope.spawn(|| {
                case.run(|| {
                    if !writer_ended.load(SeqCst) {
                        return Err("the lease was checked before the wait".into());
                    }
                    case.hold(5)
                })
            });
            while !WAITS_FOR_WRITER.load(SeqCst) && !removal.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
            }
            match change {
                "expired" => found.expires_at = chrono::Utc::now().to_rfc3339(),
                "superseded" => found.acquisition_id = "another-acquisition".into(),
                _ => {}
            }
            leases::save_leases(std::slice::from_ref(&found)).unwrap();
            writer_ended.store(true, SeqCst);
            writer.execute_batch("ROLLBACK").unwrap();
            removal.join().unwrap()
        });
        assert!(WAITS_FOR_WRITER.load(SeqCst), "{step:?}: {result:?}");
        if change == "current" {
            assert_eq!(result, Ok(()), "{step:?}");
            assert_eq!(case.saved(), case.after());
            continue;
        }
        let error = result.unwrap_err();
        assert!(error.to_string().contains("was lost"), "{step:?}: {error}");
        assert_eq!(case.saved(), before);
        // A lost lease is not renewed or taken back.
        assert_eq!(leases::load_leases_checked().unwrap(), [found]);
    }
}

#[test]
fn a_lease_still_current_after_the_writer_wait_allows_the_removal() {
    change_lease_during_the_writer_wait("current");
}

#[test]
fn a_lease_expired_during_the_writer_wait_rolls_the_removal_back() {
    change_lease_during_the_writer_wait("expired");
}

#[test]
fn a_lease_superseded_during_the_writer_wait_rolls_the_removal_back() {
    change_lease_during_the_writer_wait("superseded");
}

#[test]
fn a_lease_that_ends_before_the_commit_rolls_the_removal_back() {
    let _env = crate::tests::env_lock();
    for step in STEPS {
        let case = Case::new(step);
        let before = case.saved();
        // Valid when it is held, and over when the transaction would commit.
        let error = case.run(|| case.hold(0)).unwrap_err();
        assert!(error.to_string().contains("was lost"), "{step:?}: {error}");
        assert_eq!(case.saved(), before);
    }
}

#[test]
fn other_lease_writers_stay_excluded_until_the_removal_has_committed() {
    let _env = crate::tests::env_lock();
    for step in STEPS {
        let case = Case::new(step);
        let mut other = case.lease.owner();
        other.acquisition_id = "another-acquisition".into();
        assert!(try_hold_lifecycle_lease(
            &other,
            &case.config.session_id,
            chrono::Duration::zero()
        )
        .is_err());
        assert!(try_hold_lifecycle_lease(
            &case.lease.owner(),
            "another-agent",
            chrono::Duration::zero()
        )
        .is_err());
        std::thread::scope(|scope| {
            let mut next = None;
            case.run(|| {
                let hold = case.hold(5)?;
                next =
                    Some(scope.spawn(|| leases::inspect_leases_locked(|_| case.saved()).unwrap()));
                Ok(hold)
            })
            .unwrap();
            assert_eq!(next.unwrap().join().unwrap(), case.after(), "{step:?}");
        });
    }
}

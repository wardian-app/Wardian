//! Removal of one agent against another agent's work under the lease store.
//!
//! The real removal command stops inside its SQLite transaction, before its
//! lease check. The other agent then takes the lease store and needs SQLite.
//! Neither may wait for the other. No provider runs and all data is temporary.
use super::*;
use crate::control::test_support::TestWardianHome;
use rusqlite::ffi;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::{mpsc, Mutex};
use wardian_core::agent_lifecycle_intent::{self as intents, PauseTarget};
use wardian_core::conversation_lease::{self as leases, ConversationLease};

const WATCHDOG: Duration = Duration::from_secs(20);
/// The other agent. It has no row in the roster.
const HOLDER: &str = "lease-holder";
const NATIVE: &str = "holder-session";

/// Run a test again in its own process, and kill that process if it hangs. Two
/// threads that block each other cannot be unwound, and they would keep locks
/// that every later test needs. Returns `false` in that process, which then
/// does the work.
fn passed_in_child(test: &str) -> bool {
    use std::io::{Read, Seek};
    use std::time::Instant;
    const CHILD: &str = "WARDIAN_TEST_REMOVAL_CONTENTION_CHILD";
    if std::env::var_os(CHILD).is_some_and(|name| name == test) {
        return false;
    }
    let (_, module) = module_path!().split_once("::").unwrap();
    let mut output = tempfile::tempfile().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{test}"), "--nocapture"])
        .env(CHILD, test)
        .stdin(std::process::Stdio::null())
        .stdout(output.try_clone().unwrap())
        .stderr(output.try_clone().unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait().unwrap() {
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                child.wait().unwrap();
                break None;
            }
            status => break status,
        }
    };
    let mut text = String::new();
    output.rewind().unwrap();
    output.read_to_string(&mut text).unwrap();
    // A name that matches no test also ends with success.
    assert!(
        status.is_some_and(|status| status.success()) && text.contains(" 1 passed;"),
        "{test} ended with {status:?} (None: killed after a hang)\n{text}"
    );
    true
}

/// Stops one transaction on the shared connection. Only the four removal
/// transactions read a removal ticket, and they do so before their lease check.
struct Park {
    in_transaction: bool,
    skip: usize,
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}
static PARK: Mutex<Option<Park>> = Mutex::new(None);

/// SQLite calls this while it prepares each statement.
unsafe extern "C" fn authorize(
    _: *mut c_void,
    action: c_int,
    first: *const c_char,
    second: *const c_char,
    _: *const c_char,
    _: *const c_char,
) -> c_int {
    let is = |text: *const c_char, expected: &CStr| {
        // SAFETY: SQLite passes null or a string that outlives this call.
        !text.is_null() && unsafe { CStr::from_ptr(text) } == expected
    };
    let mut slot = PARK.lock().unwrap_or_else(|error| error.into_inner());
    let Some(park) = slot.as_mut() else {
        return ffi::SQLITE_OK;
    };
    if action == ffi::SQLITE_TRANSACTION {
        park.in_transaction = is(first, c"BEGIN");
    } else if action == ffi::SQLITE_READ
        && park.in_transaction
        && is(first, c"legacy_name_attempts")
        && is(second, c"removal_binding_json")
    {
        // Count each transaction once.
        park.in_transaction = false;
        if park.skip > 0 {
            park.skip -= 1;
        } else if let Some(park) = slot.take() {
            drop(slot);
            let _ = park.entered.send(());
            let _ = park.release.recv();
        }
    }
    ffi::SQLITE_OK
}

/// Stop the removal transaction that follows `skip` others.
fn park_removal(skip: usize) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, parked) = mpsc::channel();
    let (release, released) = mpsc::channel();
    *PARK.lock().unwrap() = Some(Park {
        in_transaction: false,
        skip,
        entered,
        release: released,
    });
    wardian_core::db::get_db_conn(|conn| {
        // SAFETY: the handle is live, and the callback has a static lifetime
        // and never uses this connection.
        let code = unsafe {
            ffi::sqlite3_set_authorizer(conn.handle(), Some(authorize), std::ptr::null_mut())
        };
        assert_eq!(code, ffi::SQLITE_OK);
        Ok(())
    })
    .unwrap();
    (parked, release)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Loaded,
    Unloaded,
    Admission,
    Seal,
    Completion,
}

impl Step {
    fn is_bound(self) -> bool {
        !matches!(self, Self::Loaded | Self::Unloaded)
    }

    /// Removal transactions of the same command that come first.
    fn earlier(self) -> usize {
        match self {
            Self::Loaded | Self::Unloaded | Self::Admission => 0,
            Self::Seal => 1,
            Self::Completion => 2,
        }
    }

    /// What is committed while this step waits.
    fn before(self) -> Saved {
        let ticket = match self {
            Self::Seal => Some("intent".into()),
            Self::Completion => Some("closure_proved".into()),
            _ => None,
        };
        (true, ticket)
    }
}

/// Whether the agent has a row, and the state of its removal ticket.
type Saved = (bool, Option<String>);

fn saved(conn: &rusqlite::Connection, id: &str) -> Saved {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents WHERE session_id = ?1),
            (SELECT removal_state FROM legacy_name_attempts WHERE agent_id = ?1)",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

async fn victim(step: Step, home: &Path) -> (tauri::App<tauri::test::MockRuntime>, AgentConfig) {
    if step.is_bound() {
        return fixture().await;
    }
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let agent = super::super::super::tests::make_test_agent();
    let config = {
        let mut config = agent.config.lock().unwrap();
        config.session_id = uuid::Uuid::new_v4().to_string();
        config.session_name = "Ordinary".into();
        config.provider = "mock".into();
        config.is_off = true;
        config.clone()
    };
    let id = &config.session_id;
    wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
        session_id: id,
        session_name: &config.session_name,
        description: "",
        agent_class: "Coder",
        provider: &config.provider,
        workspace: home.to_str(),
        project: None,
        is_off: true,
        created_at: None,
    })
    .unwrap();
    wardian_core::db::update_agent_status(id, "Off", None).unwrap();
    if step == Step::Loaded {
        let state = app.state::<AppState>();
        state.agent_order.lock().await.push(id.clone());
        state.agents.lock().await.insert(id.clone(), agent);
    }
    (app, config)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Holder {
    VerifiedPause,
    OperatorRelease,
    RecoveryAttachment,
    RecoveryReadiness,
}

const TARGET: PauseTarget = PauseTarget {
    host_incarnation: [1; 16],
    runtime_generation: Some(7),
};

/// A paused agent whose old conversation is still held.
fn paused_holder() -> (ConversationLease, i64) {
    let hold = ConversationLease {
        agent_id: HOLDER.into(),
        provider: "codex".into(),
        resume_session: NATIVE.into(),
        owner_kind: "prior_provider_hold".into(),
        owner_id: "prior-owner".into(),
        acquisition_id: "exact-acquisition".into(),
        owner_node_id: None,
        mode: "uncertain_previous_provider".into(),
        started_at: "2026-01-01T00:00:00Z".into(),
        heartbeat_at: "2026-01-01T00:00:00Z".into(),
        expires_at: "9999-12-31T23:59:59Z".into(),
    };
    leases::save_leases(std::slice::from_ref(&hold)).unwrap();
    let pause = intents::record_agent_pause(HOLDER, None, TARGET).unwrap();
    intents::bind_agent_pause_hold(HOLDER, pause.revision, &hold.acquisition_id).unwrap();
    (hold, pause.revision)
}

/// Runs inside the lease store. `write` waits for the connection that the
/// removal has. The lease store then still excludes the removal's commit.
fn under_lease_store(
    held: &mpsc::Sender<()>,
    victim: &str,
    expected: &Saved,
    write: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), String> {
    held.send(()).unwrap();
    write().map_err(|error| error.to_string())?;
    let found = wardian_core::db::get_db_conn(|conn| Ok(saved(conn, victim))).unwrap();
    assert_eq!(&found, expected);
    Ok(())
}

type Work = tokio::task::JoinHandle<Result<(), String>>;

/// Start the same nested calls that production makes for this holder. The
/// returned channel reports that it has the lease store.
async fn start_holder(
    holder: Holder,
    app: &tauri::App<tauri::test::MockRuntime>,
    victim: &str,
    expected: Saved,
) -> impl FnOnce() -> (Work, mpsc::Receiver<()>) {
    use wardian_core::native_transport::{NativeSessionBinding, NativeTransportCapabilities};
    let (held, holds) = mpsc::channel();
    let victim = victim.to_string();
    let interactions = app.state::<AppState>().interactions.clone();
    let paused = matches!(holder, Holder::VerifiedPause | Holder::OperatorRelease);
    let hold = paused.then(paused_holder);
    let recovery = (!paused).then(|| {
        let lease = super::super::super::acquire_agent_lifecycle_transition_lease_for_identity(
            HOLDER, HOLDER, "codex", NATIVE, "fixture",
        )
        .unwrap();
        let publication = crate::manager::RegistrationPublicationState::for_recovery(
            lease.owner().clone(),
            HOLDER.into(),
            NATIVE.into(),
        );
        (lease, publication)
    });
    let generation = if holder == Holder::RecoveryReadiness {
        interactions
            .start_provider_input_generation(
                HOLDER,
                wardian_core::control::ProviderInputReadiness::Booting,
                None,
            )
            .await
            .generation
    } else {
        0
    };
    move || {
        let work = async move {
            let effect = move |write: &dyn Fn() -> Result<(), Box<dyn std::error::Error>>| {
                under_lease_store(&held, &victim, &expected, write)
            };
            if holder == Holder::RecoveryReadiness {
                let (_lease, publication) = recovery.unwrap();
                publication.mark_recovery_committed_for_test();
                return interactions
                    .publish_recovery_provider_input_ready(HOLDER, generation, &publication, || {
                        effect(&|| Ok(()))
                    })
                    .await;
            }
            tokio::task::spawn_blocking(move || match holder {
                Holder::VerifiedPause => {
                    let (hold, revision) = hold.unwrap();
                    leases::release_previous_provider_hold_after_exit(&hold, |exact| {
                        effect(&|| {
                            intents::confirm_agent_pause_stop(&exact.agent_id, revision, TARGET)
                        })
                    })
                }
                Holder::OperatorRelease => {
                    let (hold, _) = hold.unwrap();
                    leases::release_previous_provider_hold_exact(&hold, |exact| {
                        effect(&|| {
                            intents::confirm_agent_pause_from_verified_hold(
                                &exact.agent_id,
                                &exact.acquisition_id,
                            )
                        })
                    })
                }
                _ => {
                    let (_lease, publication) = recovery.unwrap();
                    let binding = NativeSessionBinding {
                        target_agent_id: HOLDER.into(),
                        generation: 7,
                        provider: "codex".into(),
                        transport: "codex_app_server_ws".into(),
                        provider_session_id: Some(NATIVE.into()),
                        capabilities: NativeTransportCapabilities::degraded("codex", "fixture"),
                        observed_at: "2026-01-01T00:00:00Z".into(),
                    };
                    publication.with_recovery_attachment(HOLDER, NATIVE, || {
                        effect(&|| wardian_core::db::upsert_native_session_binding(&binding))
                    })?
                }
            })
            .await
            .unwrap()
        };
        (tokio::spawn(work), holds)
    }
}

/// The holder's own effect happened, exactly for the state that it captured.
async fn assert_holder_finished(holder: Holder, app: &tauri::App<tauri::test::MockRuntime>) {
    match holder {
        Holder::VerifiedPause | Holder::OperatorRelease => {
            let pause = intents::load_agent_lifecycle_intent(HOLDER)
                .unwrap()
                .unwrap();
            assert!(pause.pause_stop_confirmed);
            assert_eq!(pause.pause_target, Some(TARGET));
        }
        Holder::RecoveryAttachment => {
            let bindings: i64 = wardian_core::db::get_db_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT count(*) FROM native_session_bindings WHERE target_agent_id = ?1",
                    [HOLDER],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
            assert_eq!(bindings, 1);
        }
        Holder::RecoveryReadiness => {
            let input = app
                .state::<AppState>()
                .interactions
                .provider_input_state(HOLDER)
                .await
                .unwrap();
            assert_eq!(
                input.state,
                wardian_core::control::ProviderInputReadiness::Ready
            );
        }
    }
    // Neither side kept a lease: the hold is released and the removal ended.
    assert!(leases::load_leases_checked().unwrap().is_empty());
}

/// A home whose database file has the production schema and its own roster
/// authority. About one hundred schema commits happen in memory, where they
/// need no file sync. All agent data follows on disk, because saving the roster
/// also writes to the database file.
async fn file_home() -> TestWardianHome {
    let home = TestWardianHome::in_memory_async().await;
    let path = home.path().join("state.db");
    wardian_core::db::get_db_conn(|conn| {
        conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])?;
        Ok(())
    })
    .unwrap();
    wardian_core::db::init_db_at_path(&path).unwrap();
    wardian_core::db::get_db_conn(|conn| {
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let sync: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        assert_eq!((mode.as_str(), sync), ("wal", 2), "WAL with full sync");
        Ok(())
    })
    .unwrap();
    home
}

/// The removal has SQLite first, and the holder has the lease store first.
async fn contend(step: Step, holder: Holder) {
    let home = file_home().await;
    let (app, config) = victim(step, home.path()).await;
    let id = config.session_id.clone();
    // Readiness needs the interaction mutation gate, which every deletion holds
    // but admission and seal do not. It then starts after the deletion.
    let serialized =
        holder == Holder::RecoveryReadiness && !matches!(step, Step::Admission | Step::Seal);
    let expected = if serialized {
        (false, None)
    } else {
        step.before()
    };
    let start = start_holder(holder, &app, &id, expected).await;
    let other = rusqlite::Connection::open(home.path().join("state.db")).unwrap();
    let (parked, release) = park_removal(step.earlier());
    let (handle, target) = (app.handle().clone(), config.clone());
    let removal = tokio::spawn(async move {
        remove_agent(
            target.session_id,
            Some(&target.session_name),
            handle.state::<AppState>(),
            handle.clone(),
            true,
        )
        .await
    });
    parked
        .recv_timeout(WATCHDOG)
        .expect("the removal reached its transaction");
    assert_eq!(saved(&other, &id), step.before(), "{step:?}");

    let (work, holds) = start();
    if serialized {
        assert!(holds.recv_timeout(Duration::from_millis(500)).is_err());
        assert!(wardian_core::agent_roster_proof::with_persisted_holds(|_, _| Ok(())).is_ok());
    } else {
        holds
            .recv_timeout(WATCHDOG)
            .expect("the holder has the lease store");
    }
    assert!(!removal.is_finished() && !work.is_finished());
    release.send(()).unwrap();

    let hang = "removal and holder wait for each other";
    let finished = tokio::time::timeout(WATCHDOG, work).await.expect(hang);
    finished.unwrap().unwrap();
    let removed = tokio::time::timeout(WATCHDOG, removal).await.expect(hang);
    removed.unwrap().unwrap();
    let ticket = step.is_bound().then(|| "done".to_string());
    assert_eq!(saved(&other, &id), (false, ticket), "{step:?} {holder:?}");
    assert!(!app
        .state::<AppState>()
        .agents
        .lock()
        .await
        .contains_key(&id));
    assert_holder_finished(holder, &app).await;
}

/// One test for each pair, and so one process. A hang then hides no other pair.
macro_rules! contention_tests {
    ($($(#[$note:meta])* $test:ident: $step:ident, $holder:ident;)*) => {$(
        $(#[$note])*
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn $test() {
            if !passed_in_child(stringify!($test)) {
                contend(Step::$step, Holder::$holder).await;
            }
        }
    )*};
}

contention_tests! {
    loaded_deletion_yields_to_a_verified_pause: Loaded, VerifiedPause;
    unloaded_deletion_yields_to_a_verified_pause: Unloaded, VerifiedPause;
    bound_admission_yields_to_an_operator_release: Admission, OperatorRelease;
    bound_admission_yields_to_a_recovery_attachment: Admission, RecoveryAttachment;
    bound_admission_yields_to_a_recovery_readiness: Admission, RecoveryReadiness;
    bound_seal_yields_to_an_operator_release: Seal, OperatorRelease;
    bound_seal_yields_to_a_recovery_attachment: Seal, RecoveryAttachment;
    bound_seal_yields_to_a_recovery_readiness: Seal, RecoveryReadiness;
    bound_completion_yields_to_a_verified_pause: Completion, VerifiedPause;
    /// Negative control. The interaction mutation gate already separates these.
    recovery_readiness_waits_outside_the_lease_store_for_an_ordinary_deletion: Loaded, RecoveryReadiness;
}

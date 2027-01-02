//! Process-free cancellation and prepared-owner admission regressions.
use super::*;

#[test]
fn queued_publication_reuses_the_revision_while_stop_waits() {
    use std::sync::mpsc;
    let broker = Arc::new(NativeDeliveryBroker::new());
    let spec = spec(7);
    let start = broker
        .register_queued_codex_delivery(
            &spec.target_agent_id,
            spec.generation,
            &wardian_core::conversation_lease::ConversationLeaseOwner {
                owner_kind: "message_delivery".into(),
                owner_id: "fixture".into(),
                acquisition_id: "exact".into(),
            },
        )
        .unwrap();
    let request = broker
        .codex_creations
        .register(
            &spec.target_agent_id,
            spec.generation,
            CodexCreationKind::RegisteredDispatch,
        )
        .unwrap();
    assert!(Arc::ptr_eq(&start.request.revision, &request.revision));
    let queued = QueuedCodexStart {
        deadline: tokio::time::Instant::now() + Duration::from_secs(10),
        delivery_id: None,
        local: start,
    };
    let (held, acquired) = mpsc::channel();
    let (go, check) = mpsc::channel();
    let (checked, committed) = mpsc::channel();
    let (stopping, waiting) = mpsc::channel();
    let (stopped, done) = mpsc::channel();
    let publisher = {
        let broker = broker.clone();
        let queued = queued.clone();
        let spec = spec.clone();
        std::thread::spawn(move || {
            let revision = request.revision.borrow();
            held.send(()).unwrap();
            check.recv().unwrap();
            checked
                .send(queued.check_at_revision(&broker, &spec, *revision))
                .unwrap();
        })
    };
    acquired.recv_timeout(Duration::from_secs(2)).unwrap();
    let stopper = {
        let broker = broker.clone();
        let agent = spec.target_agent_id.clone();
        std::thread::spawn(move || {
            stopping.send(()).unwrap();
            broker.codex_creations.cancel(&agent, Some(7)).unwrap();
            stopped.send(()).unwrap();
        })
    };
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(done.recv_timeout(Duration::from_millis(25)).is_err());
    go.send(()).unwrap();
    committed
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    done.recv_timeout(Duration::from_secs(2)).unwrap();
    publisher.join().unwrap();
    stopper.join().unwrap();
    assert_eq!(
        queued.check(&broker, &spec).unwrap_err().code,
        "cancelled_before_submit"
    );
}

#[tokio::test(start_paused = true)]
async fn queued_publication_refusal_survives_a_retryable_job_join_failure() {
    let attempts = std::cell::Cell::new(0);
    let refusal = owner_creation_cancelled(true, "owner was stopped before publication");
    let result = retire_rejected_owner(refusal, true, || async {
        let attempt = attempts.get();
        attempts.set(attempt + 1);
        if attempt == 0 {
            Err(CodexSharedError::uncertain("injected incomplete Job join"))
        } else {
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!(attempts.get(), 2);
    let failure = shared_error(result);
    assert_eq!(failure.code, NativeDeliveryErrorCode::CancelledBeforeSubmit);
    assert!(!failure.provider_boundary_crossed);
}

#[tokio::test]
async fn queued_start_reports_cancellation_when_pause_holds_admission_before_signal() {
    let fixture = LeaseFixture::new().await;
    wardian_core::db::init_db_at_path(std::path::Path::new(":memory:")).unwrap();
    let state = crate::state::AppState::new();
    let broker = state.native_delivery.clone();
    let mut spec = spec(7);
    spec.config.resume_session = Some("owned".into());
    let acquisition = fixture.acquire("owned");
    let registered = RegisteredProcessStart::prepare(
        &state,
        crate::delivery::registered_process::RegisteredStartTarget::capture(
            &spec.target_agent_id,
            Arc::new(StdMutex::new(spec.config.clone())),
        ),
        &spec.config,
        &acquisition,
        "paused-standalone".into(),
        "queued-delivery",
    )
    .await
    .unwrap();
    let local = broker
        .register_queued_codex_delivery(&spec.target_agent_id, spec.generation, &acquisition)
        .unwrap();
    let _paused = broker
        .fence_codex_start_for_pause(&spec.target_agent_id)
        .unwrap();
    // The acquisition still observes its original revision in this window.
    // The later startup registration must honor the admitted Pause anyway.
    assert!(!local.is_cancelled());
    let queued = QueuedCodexStart {
        deadline: tokio::time::Instant::now() + Duration::from_secs(5),
        delivery_id: None,
        local,
    };
    assert!(queued.check(&broker, &spec).is_ok());
    let error = broker
        .create_shared_codex_with_context(
            spec,
            None,
            None,
            ColdOwnerAdmission::Registered {
                queued,
                registered: Box::new(registered),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        shared_error(error).code,
        NativeDeliveryErrorCode::CancelledBeforeSubmit
    );
    let effect = wardian_core::db::get_db_conn(|conn| {
        Ok(conn.query_row(
            "SELECT effect FROM registered_dispatch_attempts WHERE id = 'paused-standalone'",
            [],
            |row| row.get::<_, String>(0),
        )?)
    })
    .unwrap();
    assert_eq!(effect, "fenced");
}
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use tokio_tungstenite::tungstenite::Message;
use wardian_core::conversation_lease::{
    acquire_lease, release_lease_owner_persisted, ConversationLease, ConversationLeaseOwner,
};

#[cfg(windows)]
impl NativeDeliveryBroker {
    pub(crate) async fn install_stop_test_owner(
        &self,
        agent_id: &str,
        generation: u64,
        runtime_generation: Option<u64>,
        owner: Arc<crate::delivery::codex_shared::CodexSharedOwner>,
    ) {
        let (tx, _rx) = mpsc::channel(1);
        self.sessions.lock().await.insert(
            agent_id.to_owned(),
            NativeSessionHandle {
                generation,
                provider: "codex".into(),
                capabilities: NativeTransportCapabilities::degraded("codex", "codex_app_server_ws"),
                tx,
                registered_dispatch: owner.is_registered_dispatch(),
                shared_codex: Some(owner),
                codex_tui_runtime_generation: None,
                stopped: None,
            },
        );
        if let Some(runtime_generation) = runtime_generation {
            self.bind_codex_tui_runtime(agent_id, generation, runtime_generation)
                .await
                .unwrap();
        }
    }
}

fn spec(generation: u64) -> NativeSessionSpec {
    NativeSessionSpec {
        target_agent_id: "agent".into(),
        provider: "codex".into(),
        generation,
        workspace: PathBuf::new(),
        config: AgentConfig {
            session_id: "agent".into(),
            provider: "codex".into(),
            is_off: true,
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn captured_stop_rejects_new_preparations_until_its_owner_gate_is_released() {
    let broker = Arc::new(NativeDeliveryBroker::new());
    let captured = broker.capture_codex_stop("agent", Some(7)).await.unwrap();
    assert!(matches!(
        broker
            .codex_creations
            .register("agent", 8, CodexCreationKind::Attached),
        Err(CodexCreationRejection::Stopping)
    ));
    assert!(broker
        .codex_creations
        .register("other", 8, CodexCreationKind::Attached)
        .is_ok());
    drop(captured);
    assert!(broker
        .codex_creations
        .register("agent", 8, CodexCreationKind::Attached)
        .is_ok());
}

#[tokio::test]
async fn cancelling_capture_while_waiting_for_gate_releases_stop_admission() {
    let broker = Arc::new(NativeDeliveryBroker::new());
    let gate = broker.owner_gate("agent").await.lock_owned().await;
    let old_request = broker
        .codex_creations
        .register("agent", 7, CodexCreationKind::Attached)
        .unwrap();
    let capture = {
        let broker = broker.clone();
        tokio::spawn(async move { broker.capture_codex_stop("agent", Some(7)).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !broker
            .codex_creations
            .stopping
            .lock()
            .unwrap()
            .contains_key("agent")
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(old_request.is_cancelled());
    assert!(broker
        .codex_creations
        .register("agent", 8, CodexCreationKind::Attached)
        .is_err());
    capture.abort();
    assert!(matches!(capture.await, Err(error) if error.is_cancelled()));
    assert!(broker
        .codex_creations
        .register("agent", 8, CodexCreationKind::Attached)
        .is_ok());
    drop(gate);
}

fn pause_creation(broker: &NativeDeliveryBroker, generation: u64) -> Arc<CodexCreationTestBarrier> {
    broker
        .codex_creation_test
        .reject_start
        .store(true, Ordering::Release);
    let barrier = Arc::new(CodexCreationTestBarrier::default());
    broker
        .codex_creation_test
        .before_gate
        .lock()
        .unwrap()
        .insert(generation, barrier.clone());
    barrier
}

#[tokio::test]
async fn agent_disposal_cancels_detached_creation_before_slot_registration() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let broker = Arc::new(NativeDeliveryBroker::new());
        let barrier = pause_creation(&broker, 7);
        let creating = {
            let broker = broker.clone();
            tokio::spawn(async move {
                broker
                    .create_shared_codex_with_context(
                        spec(7),
                        None,
                        None,
                        ColdOwnerAdmission::default(),
                    )
                    .await
            })
        };
        barrier.reached.notified().await;
        assert!(broker.sessions.lock().await.is_empty());
        // No externally held owner gate: disposal actually completes before the
        // detached creator is allowed to attempt registration.
        broker.dispose_agent("agent").await.unwrap();
        barrier.release.notify_one();
        let error = creating
            .await
            .unwrap()
            .expect_err("creation must be cancelled");
        assert!(error.message.contains("disposed") || error.message.contains("disposal"));
        assert!(!error.provider_boundary_crossed);
        assert_eq!(
            broker
                .codex_creation_test
                .start_attempts
                .load(Ordering::Acquire),
            0
        );
        assert!(broker.sessions.lock().await.is_empty());
    })
    .await
    .expect("detached creation cancellation must finish");
}

#[tokio::test]
async fn cancelling_a_first_registration_stops_it_on_both_sides_of_slot_creation() {
    use wardian_core::agent_spawn::startup::StartupCancellation;
    let _home = crate::control::test_support::TestWardianHome::new_async().await;
    for after_slot in [false, true] {
        let broker = Arc::new(NativeDeliveryBroker::new());
        let barrier = pause_creation(&broker, 7);
        if after_slot {
            let hooks = &broker.codex_creation_test;
            hooks.before_gate.lock().unwrap().clear();
            let mut slots = hooks.after_starting_slot.lock().unwrap();
            slots.insert(7, barrier.clone());
        }
        let startup = StartupAttempt::register("operation", "attempt");
        let creating = {
            let (broker, startup) = (broker.clone(), startup.clone());
            tokio::spawn(async move {
                broker
                    .create_shared_codex_with_context(
                        spec(7),
                        None,
                        None,
                        ColdOwnerAdmission::FirstRegistration(startup),
                    )
                    .await
            })
        };
        barrier.reached.notified().await;
        assert_eq!(broker.sessions.lock().await.len(), usize::from(after_slot));
        startup.cancel();
        barrier.release.notify_one();
        assert!(creating.await.unwrap().is_err());
        assert!(broker.sessions.lock().await.is_empty());
        let attempts = &broker.codex_creation_test.start_attempts;
        assert_eq!(attempts.load(Ordering::Acquire), 0);
        // The empty slot is not evidence. The launch must end first.
        assert_eq!(startup.evidence(), None);
        startup.close();
        assert_eq!(startup.evidence(), Some(StartupCancellation::NoStart));
    }
}

#[tokio::test]
async fn exact_generation_disposal_preserves_newer_detached_creation() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let broker = Arc::new(NativeDeliveryBroker::new());
        let old_barrier = pause_creation(&broker, 7);
        let new_barrier = pause_creation(&broker, 8);
        let old = {
            let broker = broker.clone();
            tokio::spawn(async move {
                broker
                    .create_shared_codex_with_context(
                        spec(7),
                        None,
                        None,
                        ColdOwnerAdmission::default(),
                    )
                    .await
            })
        };
        let newer = {
            let broker = broker.clone();
            tokio::spawn(async move {
                broker
                    .create_shared_codex_with_context(
                        spec(8),
                        None,
                        None,
                        ColdOwnerAdmission::default(),
                    )
                    .await
            })
        };
        old_barrier.reached.notified().await;
        new_barrier.reached.notified().await;
        broker.dispose_codex_generation("agent", 7).await.unwrap();
        old_barrier.release.notify_one();
        let error = old
            .await
            .unwrap()
            .expect_err("old generation must be cancelled");
        assert!(error.message.contains("disposed") || error.message.contains("disposal"));
        assert_eq!(
            broker
                .codex_creation_test
                .start_attempts
                .load(Ordering::Acquire),
            0
        );
        new_barrier.release.notify_one();
        let error = newer
            .await
            .unwrap()
            .expect_err("inert start sentinel must stop creation");
        assert_eq!(error.message, "test owner-start sentinel");
        assert!(!error.provider_boundary_crossed);
        assert_eq!(
            broker
                .codex_creation_test
                .start_attempts
                .load(Ordering::Acquire),
            1
        );
        assert!(broker.sessions.lock().await.is_empty());
    })
    .await
    .expect("exact-generation cancellation must finish");
}

struct LeaseFixture {
    _lock: tokio::sync::MutexGuard<'static, ()>,
    _temp: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl LeaseFixture {
    async fn new() -> Self {
        let lock = crate::utils::wardian_test_env_lock_async().await;
        let temp = tempfile::tempdir().unwrap();
        let previous = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", temp.path());
        Self {
            _lock: lock,
            _temp: temp,
            previous,
        }
    }

    fn acquire(&self, resume_session: &str) -> ConversationLeaseOwner {
        let now = chrono::Utc::now();
        let lease = ConversationLease {
            agent_id: "agent".into(),
            provider: "codex".into(),
            resume_session: resume_session.into(),
            owner_kind: "message_delivery".into(),
            owner_id: "test-owner".into(),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: None,
            mode: "background_resume".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(20)).to_rfc3339(),
        };
        acquire_lease(lease.clone(), &now.to_rfc3339()).unwrap();
        lease.owner()
    }
}

impl Drop for LeaseFixture {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("WARDIAN_HOME", value),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }
}

#[tokio::test]
async fn committed_pause_vetoes_queued_codex_publication_before_local_signal() {
    use crate::delivery::registered_process::RegisteredStartTarget;
    use wardian_core::agent_lifecycle_intent::{
        record_agent_pause_with_vacant_roster, PauseTarget,
    };

    const SAVED: &str = "00000000-0000-4000-8000-000000000001";
    const LATE: &str = "00000000-0000-4000-8000-000000000002";
    let fixture = LeaseFixture::new().await;
    wardian_core::db::init_db_at_path(std::path::Path::new(":memory:")).unwrap();
    let state = crate::state::AppState::new();
    let broker = &state.native_delivery;
    let mut agent = crate::control::tests::test_agent("agent", "Cold Codex", "Test");
    agent.process_id = None;
    let generation = state
        .interactions
        .start_provider_input_generation(
            "agent",
            wardian_core::control::ProviderInputReadiness::Booting,
            None,
        )
        .await
        .generation;
    let mut spec = spec(generation);
    spec.config.resume_session = Some(SAVED.into());
    *agent.config.lock().unwrap() = spec.config.clone();
    let config = agent.config.clone();
    state.agents.lock().await.insert("agent".into(), agent);
    state.agent_order.lock().await.push("agent".into());

    let acquisition = fixture.acquire(SAVED);
    let registered = RegisteredProcessStart::prepare(
        &state,
        RegisteredStartTarget::capture("agent", config.clone()),
        &spec.config,
        &acquisition,
        "cold-publication-attempt".into(),
        &acquisition.owner_id,
    )
    .await
    .unwrap();
    let local = broker
        .register_queued_codex_delivery("agent", generation, &acquisition)
        .unwrap();
    let (record, created) = broker
        .admit_codex_start(NativeDeliveryAdmission {
            interaction_id: acquisition.owner_id.clone(),
            message_id: acquisition.owner_id.clone(),
            target_agent_id: "agent".into(),
            sender_agent_id: None,
            provider: "codex".into(),
            generation,
            operation: NativeMessageOperation::StartTurn,
            caller_idempotency_key: None,
            parent_interaction_id: None,
            deadline_at: None,
            body: "No provider input".into(),
        })
        .await
        .unwrap();
    assert!(created);
    let queued = QueuedCodexStart {
        deadline: tokio::time::Instant::now() + Duration::from_secs(10),
        delivery_id: Some(record.envelope.interaction_id.clone()),
        local,
    };
    let mut binding = NativeSessionBinding {
        target_agent_id: "agent".into(),
        generation,
        provider: "codex".into(),
        transport: "codex_app_server_ws".into(),
        provider_session_id: Some(SAVED.into()),
        capabilities: NativeTransportCapabilities::degraded("codex", "codex_app_server_ws"),
        observed_at: now(),
    };
    let publish_roster = |native_id: &'static str, started_fresh| {
        let queued = queued.clone();
        let broker = broker.clone();
        let check_spec = spec.clone();
        let ownership = registered.ownership.clone();
        crate::manager::codex_shared::publish_background_identity(
            &state,
            &spec,
            native_id,
            started_fresh,
            Some(queued.local.publication.clone()),
            move || {
                queued
                    .check_roster_publication(&broker, &check_spec, &ownership)
                    .map_err(|error| error.message)
            },
        )
    };
    registered
        .ownership
        .publish_native_binding(&binding)
        .unwrap();
    publish_roster(SAVED, false).await.unwrap();
    let state_path = fixture._temp.path().join("settings/state.json");
    let saved_roster = std::fs::read(&state_path).unwrap();

    let lifecycle = state.lock_agent_lifecycle("agent").await;
    record_agent_pause_with_vacant_roster(
        "agent",
        None,
        PauseTarget {
            host_incarnation: crate::commands::agent::host_incarnation(),
            runtime_generation: None,
        },
    )
    .unwrap();
    drop(lifecycle);
    // Nothing has yet signalled the worker or changed its queued receipt.
    assert!(queued.check(broker, &spec).is_ok());

    binding.provider_session_id = Some(LATE.into());
    let error = registered
        .ownership
        .publish_native_binding(&binding)
        .unwrap_err();
    assert!(error.cancelled_before_submit());
    assert_eq!(
        wardian_core::db::latest_native_session_binding("agent")
            .unwrap()
            .unwrap()
            .provider_session_id
            .as_deref(),
        Some(SAVED)
    );
    assert_eq!(
        publish_roster(LATE, true).await.unwrap_err(),
        "cancelled_before_submit"
    );
    assert_eq!(
        config.lock().unwrap().resume_session.as_deref(),
        Some(SAVED)
    );
    assert_eq!(std::fs::read(state_path).unwrap(), saved_roster);
    assert_eq!(
        broker.get(&record.envelope.interaction_id).unwrap().phase,
        NativeDeliveryPhase::Queued
    );
    release_lease_owner_persisted(&acquisition).unwrap();
}

#[tokio::test]
async fn pause_records_vacancy_with_a_registered_codex_starting_slot() {
    use crate::delivery::registered_process::{RegisteredProcessStart, RegisteredStartTarget};
    use wardian_core::agent_lifecycle_intent::{
        record_agent_pause_with_vacant_roster, PauseTarget,
    };

    let home = crate::control::test_support::TestWardianHome::in_memory_async().await;
    let state = crate::state::AppState::new();
    let broker = state.native_delivery.clone();
    let mut spec = spec(7);
    spec.workspace = home.path().to_owned();
    spec.config.folder = home.path().to_string_lossy().into_owned();
    let now = chrono::Utc::now();
    let lease = ConversationLease {
        agent_id: "agent".into(),
        provider: "codex".into(),
        resume_session: String::new(),
        owner_kind: "message_delivery".into(),
        owner_id: "fixture-owner".into(),
        acquisition_id: "fixture-acquisition".into(),
        owner_node_id: None,
        mode: "background_fresh".into(),
        started_at: now.to_rfc3339(),
        heartbeat_at: now.to_rfc3339(),
        expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
    };
    acquire_lease(lease.clone(), &now.to_rfc3339()).unwrap();
    let identity = Arc::new(std::sync::Mutex::new(spec.config.clone()));
    let start = RegisteredProcessStart::prepare(
        &state,
        RegisteredStartTarget::capture("agent", identity),
        &spec.config,
        &lease.owner(),
        "prepared-codex-fixture".into(),
        &lease.owner_id,
    )
    .await
    .unwrap();
    let local = broker
        .register_queued_codex_delivery(&spec.target_agent_id, spec.generation, &lease.owner())
        .unwrap();
    let queued = QueuedCodexStart {
        deadline: tokio::time::Instant::now() + Duration::from_secs(5),
        delivery_id: None,
        local,
    };
    let parked = Arc::new(CodexCreationTestBarrier::default());
    broker
        .codex_creation_test
        .after_starting_slot
        .lock()
        .unwrap()
        .insert(7, parked.clone());
    broker
        .codex_creation_test
        .reject_start
        .store(true, Ordering::Release);
    let creation = {
        let broker = broker.clone();
        tokio::spawn(async move {
            broker
                .create_shared_codex_with_context(
                    spec,
                    None,
                    None,
                    ColdOwnerAdmission::Registered {
                        queued,
                        registered: Box::new(start),
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(4), parked.reached.notified())
        .await
        .unwrap();
    let guard = state.lock_agent_lifecycle("agent").await;
    assert!(broker.has_agent_owner("agent").await.unwrap());
    assert!(broker.sessions.lock().await["agent"].shared_codex.is_none());
    assert!(!broker
        .has_owner_outside_registered_dispatch("agent")
        .await
        .unwrap());
    let pause = record_agent_pause_with_vacant_roster(
        "agent",
        None,
        PauseTarget {
            host_incarnation: crate::commands::agent::host_incarnation(),
            runtime_generation: None,
        },
    )
    .unwrap();
    assert!(pause.pause_stop_confirmed);
    drop(guard);
    parked.release.notify_one();
    let error = creation.await.unwrap().unwrap_err();
    assert!(!error.provider_boundary_crossed);
    assert!(!broker.has_agent_owner("agent").await.unwrap());
}

#[tokio::test]
async fn background_run_requires_existing_exact_owner_and_still_cleans_up() {
    let fixture = LeaseFixture::new().await;
    let lease = fixture.acquire("owned");
    let broker = Arc::new(NativeDeliveryBroker::new());
    broker
        .codex_creation_test
        .reject_start
        .store(true, Ordering::Release);
    let pending = broker
        .codex_creations
        .register("agent", 7, CodexCreationKind::Attached)
        .unwrap();
    let error = broker
        .run_codex_background(
            spec(7),
            &lease,
            Vec::new(),
            "task",
            "context",
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
    assert!(error.message.contains("no shared Codex owner"));
    assert!(!error.provider_boundary_crossed);
    assert!(
        pending.is_cancelled(),
        "lookup failure must still reach exact disposal"
    );
    assert!(broker.sessions.lock().await.is_empty());

    // A newer registered slot is neither accepted nor removed by generation 7.
    let (tx, _rx) = mpsc::channel(1);
    broker.sessions.lock().await.insert(
        "agent".into(),
        NativeSessionHandle {
            generation: 8,
            provider: "codex".into(),
            capabilities: NativeTransportCapabilities::degraded("codex", "codex_app_server_ws"),
            tx,
            shared_codex: None,
            registered_dispatch: false,
            codex_tui_runtime_generation: None,
            stopped: None,
        },
    );
    let error = broker
        .run_codex_background(
            spec(7),
            &lease,
            Vec::new(),
            "task",
            "context",
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
    assert!(error.message.contains("stale Codex owner generation"));
    assert!(!error.provider_boundary_crossed);
    assert_eq!(
        broker
            .sessions
            .lock()
            .await
            .get("agent")
            .unwrap()
            .generation,
        8
    );
    assert_eq!(
        broker
            .codex_creation_test
            .start_attempts
            .load(Ordering::Acquire),
        0
    );
    release_lease_owner_persisted(&lease).unwrap();
    broker.dispose_codex_generation("agent", 8).await.unwrap();
}

#[tokio::test]
async fn background_input_rechecks_lease_before_each_write_and_preserves_uncertainty() {
    let fixture = LeaseFixture::new().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        // Cover no first push, no first task, no second push, and no task after
        // an acknowledged push. Only the last two crossed a provider boundary.
        for (lost_before_input, contexts) in [(true, 0), (true, 1), (false, 2), (false, 1)] {
            let lease = fixture.acquire("owned");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let server_lease = lease.clone();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                if !lost_before_input {
                    let request: Value = serde_json::from_str(
                        socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    )
                    .unwrap();
                    assert_eq!(request["method"], "thread/inject_items");
                    // Remove exactly this acquisition before acknowledging the
                    // first append, deterministically fencing the next operation.
                    release_lease_owner_persisted(&server_lease).unwrap();
                    socket
                        .send(Message::Text(
                            json!({
                                "id":request["id"], "result":{}
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                }
                assert!(
                    matches!(socket.next().await, Some(Ok(Message::Close(_))) | None),
                    "lease loss must prevent any additional push or turn/start"
                );
            });
            let client = crate::delivery::codex_shared::CodexSharedClient::connect(
                "agent".into(),
                7,
                &endpoint,
                "test-owned-token",
            )
            .await
            .unwrap();
            client
                .bind(&json!({"thread":{
                    "id":"owned", "canAcceptDirectInput":true, "turns":[]
                }}))
                .unwrap();
            // Model the boundary after an owner/client has been obtained. The
            // production helper must revalidate instead of relying on lookup-time state.
            validate_background_lease(&spec(7), &lease).unwrap();
            if lost_before_input {
                release_lease_owner_persisted(&lease).unwrap();
            }
            let error = NativeDeliveryBroker::run_prepared_codex_background(
                &client,
                &spec(7),
                &lease,
                (0..contexts)
                    .map(|index| json!({"message":index}))
                    .collect(),
                "task",
                "context",
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
            assert!(error.message.contains("current explicit execution lease"));
            assert_eq!(error.provider_boundary_crossed, !lost_before_input);
            client.close().await;
            server.await.unwrap();
        }
    })
    .await
    .expect("lease-boundary tests must finish without a provider");
}

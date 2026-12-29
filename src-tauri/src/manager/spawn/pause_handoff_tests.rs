//! The real startup watcher against a durable Pause that replaced its status.
use super::*;
use crate::commands::agent::host_incarnation;
use crate::commands::agent::power::acquire_pause_lease;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wardian_core::agent_lifecycle_intent::{
    confirm_agent_pause_stop, record_agent_pause, PauseTarget,
};
use wardian_core::conversation_lease::{load_leases_checked, ConversationLeaseOwner};

const GENERATION: u64 = 7;

struct Startup {
    config: AgentConfig,
    owner: ConversationLeaseOwner,
    watcher: tokio::task::JoinHandle<()>,
    wakes: Arc<AtomicUsize>,
}

fn target(host_incarnation: [u8; 16], generation: u64) -> PauseTarget {
    PauseTarget {
        host_incarnation,
        runtime_generation: Some(generation),
    }
}

fn is_held(owner: &ConversationLeaseOwner) -> bool {
    load_leases_checked()
        .unwrap()
        .iter()
        .any(|lease| lease.owner() == *owner)
}

/// Publish a starting runtime and give its lease to the production watcher.
async fn start<R: tauri::Runtime>(
    app: &AppHandle<R>,
    registration: Option<Arc<RegistrationPublicationState>>,
) -> Startup {
    let config = AgentConfig {
        session_id: uuid::Uuid::new_v4().to_string(),
        provider: "mock".into(),
        resume_session: Some(uuid::Uuid::new_v4().to_string()),
        ..Default::default()
    };
    let lease = acquire_provider_spawn_lease_for_startup(&config).unwrap();
    let owner = lease.owner().clone();
    let status = Arc::new(Mutex::new("Starting".to_string()));
    let mut agent = super::tests::agent_without_pty();
    agent.config = Arc::new(Mutex::new(config.clone()));
    agent.current_status = status.clone();
    agent.runtime_generation = Some(GENERATION);
    app.state::<AppState>()
        .agents
        .lock()
        .await
        .insert(config.session_id.clone(), agent);
    let wakes = Arc::new(AtomicUsize::new(0));
    let dispatched = wakes.clone();
    let watcher = release_provider_spawn_lease_after_readiness(
        lease,
        status,
        config.session_id.clone(),
        Arc::new(AtomicBool::new(false)),
        app.clone(),
        GENERATION,
        SpawnPublicationGate {
            registration,
            startup_ready_wake: Some(Arc::new(StartupReadinessLeaseWake {
                input_generation: 1,
                published: AtomicBool::new(false),
                lease_released: AtomicBool::new(false),
                dispatch_claimed: AtomicBool::new(false),
                dispatch: Arc::new(move || {
                    dispatched.fetch_add(1, Ordering::SeqCst);
                }),
            })),
            ..Default::default()
        },
    );
    Startup {
        config,
        owner,
        watcher,
        wakes,
    }
}

/// Pause installs a new status incarnation after it commits its intent.
async fn replace_status(state: &AppState, session_id: &str) {
    state
        .agents
        .lock()
        .await
        .get_mut(session_id)
        .unwrap()
        .current_status = Arc::new(Mutex::new("Stop unconfirmed".into()));
}

#[tokio::test]
async fn committed_pause_takes_over_the_lease_of_a_starting_runtime() {
    let _home = crate::control::test_support::TestWardianHome::new_async().await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let startup = start(app.handle(), None).await;
    let id = startup.config.session_id.as_str();

    record_agent_pause(id, None, target(host_incarnation(), GENERATION)).unwrap();
    replace_status(&state, id).await;

    let mut pause = acquire_pause_lease(&state, id)
        .await
        .expect("Pause takes over the startup lease");
    tokio::time::timeout(Duration::from_secs(2), startup.watcher)
        .await
        .expect("the startup watcher ends")
        .unwrap();
    assert!(!is_held(&startup.owner));
    assert_eq!(startup.wakes.load(Ordering::SeqCst), 0);

    // A stop that failed drops its lease. Retry Pause must get a new one.
    pause.release().unwrap();
    acquire_pause_lease(&state, id)
        .await
        .expect("Retry Pause takes a new lease");
}

#[tokio::test]
async fn startup_lease_is_kept_without_an_exact_unconfirmed_pause() {
    let _home = crate::control::test_support::TestWardianHome::new_async().await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let exact = target(host_incarnation(), GENERATION);
    let mut kept = Vec::new();
    for case in [
        "no pause",
        "status not replaced",
        "other generation",
        "other host",
        "confirmed",
        "replaced runtime",
        "uncommitted",
        "failed",
    ] {
        let registration = matches!(case, "uncommitted" | "failed")
            .then(|| Arc::new(RegistrationPublicationState::default()));
        let startup = start(app.handle(), registration.clone()).await;
        let id = startup.config.session_id.as_str();
        if case != "no pause" {
            let recorded = match case {
                "other generation" => target(host_incarnation(), GENERATION + 1),
                "other host" => target([0; 16], GENERATION),
                _ => exact,
            };
            let record = record_agent_pause(id, None, recorded).unwrap();
            if case == "confirmed" {
                confirm_agent_pause_stop(id, record.revision, recorded).unwrap();
            }
        }
        if case == "failed" {
            registration.unwrap().fail();
        }
        if case == "replaced runtime" {
            let mut agents = state.agents.lock().await;
            agents.get_mut(id).unwrap().runtime_generation = Some(GENERATION + 1);
        }
        if case != "status not replaced" {
            replace_status(&state, id).await;
        }
        kept.push((case, startup));
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    for (case, startup) in kept {
        assert!(is_held(&startup.owner), "{case} must keep the lease");
        startup.watcher.abort();
    }
}

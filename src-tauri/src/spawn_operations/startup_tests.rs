use super::super::cancel_starting;
use super::*;
use crate::control::test_support::TestWardianHome;
use wardian_core::agent_spawn::{self, startup::StartupCancellation::*, AgentSpawnState};

struct Launch {
    operation: String,
    attempt: String,
    _home: TestWardianHome,
}

impl Launch {
    async fn new() -> (Self, Arc<StartupAttempt>) {
        let home = TestWardianHome::new_async().await;
        let operation = agent_spawn::new_operation_id();
        let request = agent_spawn::AgentSpawnRequest {
            name: Some("first-codex".into()),
            class: "Coder".into(),
            provider: "codex".into(),
            workspace: None,
            model: None,
            reasoning_effort: None,
        };
        agent_spawn::admit(&operation, &request, &agent_spawn::new_operation_id(), None).unwrap();
        let plan = agent_spawn::claim_queued(&operation).unwrap().unwrap();
        let attempt = plan.attempt_id.unwrap();
        let startup = StartupAttempt::register(&operation, &attempt);
        assert!(agent_spawn::mark_launching(&operation, &attempt).unwrap());
        let launch = Self {
            operation,
            attempt,
            _home: home,
        };
        (launch, startup)
    }

    async fn cancel(&self) -> agent_spawn::AgentSpawnOperation {
        cancel_starting(self.operation.clone(), self.attempt.clone())
            .await
            .unwrap()
    }

    async fn refusal(&self, attempt: &str) -> &'static str {
        cancel_starting(self.operation.clone(), attempt.into())
            .await
            .unwrap_err()
            .code()
    }

    /// The worker's own ending: durable uncertainty, then no further process.
    fn end(&self, startup: &StartupAttempt) {
        assert!(agent_spawn::mark_outcome_unknown(&self.operation, &self.attempt).unwrap());
        startup.close();
    }
}

#[tokio::test]
async fn cancel_before_any_process_vetoes_the_exact_attempt_and_holds_its_name() {
    let (launch, startup) = Launch::new().await;
    assert_eq!(launch.refusal("stale").await, "spawn_attempt_changed");
    assert!(!startup.is_cancelled());

    let worker = async {
        startup.cancelled().await;
        assert!(startup.begin(StartupProcess::Owner).is_err());
        assert_eq!(startup.claim_publication().await.unwrap_err(), CANCELLED);
        launch.end(&startup);
    };
    let (cancelled, ()) = tokio::join!(launch.cancel(), worker);
    assert_eq!(cancelled.startup_cancellation, Some(NoStart));
    assert_eq!(cancelled.state, AgentSpawnState::OutcomeUnknown);
    assert!(agent_spawn::claimed_names()
        .unwrap()
        .contains("first-codex"));
    // An observer that lost the first reply can ask again.
    assert_eq!(launch.cancel().await, cancelled);
}

#[tokio::test]
async fn publication_that_wins_is_reported_and_left_running() {
    let (launch, startup) = Launch::new().await;
    startup.begin(StartupProcess::Owner).unwrap();
    startup.claim_publication().await.unwrap();
    assert_eq!(
        launch.refusal(&launch.attempt).await,
        "spawn_already_published"
    );
    assert!(!startup.is_cancelled());
}

#[tokio::test]
async fn a_refused_publication_is_cancelled_before_its_cleanup_starts() {
    let (launch, startup) = Launch::new().await;
    agent_spawn::startup::request_cancellation(&launch.operation, &launch.attempt).unwrap();
    assert!(!startup.is_cancelled());
    assert!(startup.claim_publication().await.is_err());
    assert!(startup.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn closure_is_reported_only_after_every_process_is_joined() {
    let (launch, startup) = Launch::new().await;
    startup.begin(StartupProcess::Owner).unwrap();
    startup.begin(StartupProcess::Terminal).unwrap();
    // The observer gives up. Its cancellation and the cleanup do not.
    assert_eq!(launch.cancel().await.startup_cancellation, Some(Requested));
    launch.end(&startup);
    startup.joined(StartupProcess::Owner);
    assert_eq!(launch.cancel().await.startup_cancellation, Some(Requested));
    startup.joined(StartupProcess::Terminal);
    assert_eq!(
        launch.cancel().await.startup_cancellation,
        Some(ProcessesJoined)
    );
}

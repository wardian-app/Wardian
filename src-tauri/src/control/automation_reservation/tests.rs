use super::*;
use crate::control::test_support::TestWardianHome;
use crate::delivery::registered_process::{
    capacity::{CapacityStartError, CapacityStartRequest},
    RegisteredProcessStart, RegisteredStartTarget,
};
use crate::state::resource_admission::ResourceWaitError;
use rusqlite::{params, Connection};
use std::sync::atomic::Ordering;
use wardian_core::agent_lifecycle_intent::{
    advance_agent_lifecycle_intent, record_agent_pause_with_vacant_roster, AgentLifecycleIntent,
    ExpectedActiveLifecycle, PauseTarget,
};
use wardian_core::conversation_lease::{
    try_acquire_lease, ConversationLease, ConversationLeaseAcquireOutcome,
    PersistedConversationLeaseGuard,
};
use wardian_core::db::{upsert_agent_with_conn, AgentUpsert};
use wardian_core::engine::RunStatus;
use wardian_core::resource_admission::AdmissionRequest;

const WORKFLOW: &[u8] = br#"---
schema: 2
id: controlled
name: Controlled fixture
nodes:
  - id: begin
    type: manual_trigger
  - id: task
    type: task
    fields:
      agent: role:worker
      prompt: Read synthetic data
edges:
  - from: begin
    to: task
---
"#;

fn prepared_dispatch(
    token: &ControllerSecret,
    work: ReservedWork,
) -> (RegisteredPlan, Arc<ControllerDispatch>, PathBuf) {
    let Reservation::Created(receipt) = work.reservation else {
        panic!("expected a prepared handoff");
    };
    let prepared = work.prepared.unwrap();
    let run_root =
        wardian_core::paths::automation_run_dir(&receipt.invocation.workflow_id, &receipt.run_id)
            .unwrap();
    let authority = Arc::new(ControllerDispatch {
        token: token.clone(),
        caller_id: work.caller_id,
        grant: prepared.grant,
        registration: work.expected,
        provider: prepared.config.provider,
        receipt,
    });
    (prepared.plan, authority, run_root)
}

fn saved_status(run_root: &Path) -> RunStatus {
    wardian_core::engine::store::read_checkpoint(run_root)
        .unwrap()
        .unwrap()
        .status
}

#[tokio::test]
async fn owner_commit_and_exact_lookup_pin_a_controller_request() {
    let home = TestWardianHome::new_async().await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let id = uuid::Uuid::new_v4().to_string();
    let workspace = home.path().canonicalize().unwrap();
    let agent = crate::control::tests::test_agent(&id, "Synthetic", "Coder");
    let config = {
        let mut config = agent.config.lock().unwrap();
        config.folder = workspace.to_string_lossy().into_owned();
        config.provider = "mock".into();
        config.is_off = false;
        config.clone()
    };
    state.agents.lock().await.insert(id.clone(), agent);
    state.agent_roster_restored.store(true, Ordering::Release);
    std::fs::create_dir_all(home.path().join("settings")).unwrap();
    std::fs::write(
        home.path().join("settings/state.json"),
        serde_json::to_vec(&[&config]).unwrap(),
    )
    .unwrap();
    let db_path = home.path().join("state.db");
    let connection = Connection::open(&db_path).unwrap();
    upsert_agent_with_conn(
        &connection,
        &AgentUpsert {
            session_id: &id,
            session_name: &config.session_name,
            description: "",
            agent_class: &config.agent_class,
            provider: &config.provider,
            workspace: Some(&config.folder),
            project: None,
            is_off: false,
            created_at: None,
        },
    )
    .unwrap();
    connection
        .execute(
            "INSERT INTO agent_name_claims VALUES (?1, 'agent', ?2, CURRENT_TIMESTAMP)",
            params![config.session_name, id],
        )
        .unwrap();
    advance_agent_lifecycle_intent(&id, None, AgentLifecycleIntent::Active).unwrap();
    let active_lifecycle = ExpectedActiveLifecycle::observe(&db_path, &id).unwrap();
    let proof = with_owner_roster(
        app.handle(),
        RosterAccess::Observe(Vec::new()),
        || Ok(()),
        Ok,
        |_, _, _, _| panic!("unexpected reservation"),
    )
    .await
    .unwrap();
    let registration = ExpectedCurrent {
        authority: proof.authority,
        revision: proof.revision,
        agent_id: id.clone(),
        incarnation: proof.entries[0].incarnation.unwrap(),
    };
    let version = format!("{:x}", Sha256::digest(WORKFLOW));
    let path = wardian_core::paths::blueprint_path("controlled").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, WORKFLOW).unwrap();
    let store = ControllerStore::at(home.path());
    let expires = chrono::Utc::now().timestamp() + 600;
    let roster_only = store
        .create_owner_roster_proof("roster fixture", expires)
        .unwrap();
    let request = LaunchRequest {
        invocation: Invocation {
            exact: automation_reservations::ExactRequest {
                request_id: uuid::Uuid::new_v4().to_string(),
                attempt_id: uuid::Uuid::new_v4().to_string(),
                recipient_id: id.clone(),
            },
            workflow_id: "controlled".into(),
            workflow_version: version.clone(),
            node_id: "task".into(),
        },
        registration: registration.clone(),
        active_lifecycle,
        input: serde_json::json!({"z": 1, "a": true}),
    };
    let roster_token = ControllerSecret::new(roster_only.token);
    assert!(reserve_work(app.handle(), &roster_token, request.clone())
        .await
        .is_err());

    let grant = AutomationGrant {
        workflow_id: "controlled".into(),
        workflow_version: version,
        node_id: "task".into(),
        workspace,
        registration: registration.clone(),
        active_lifecycle: Some(active_lifecycle),
    };
    let scopes = vec![
        ControllerScope::AutomationLaunch,
        ControllerScope::AutomationLookup,
    ];
    let issued = store
        .create_automation_grant(
            "synthetic controller",
            id.clone(),
            grant.clone(),
            scopes.clone(),
            expires,
        )
        .unwrap();
    let token = ControllerSecret::new(issued.token);
    let original = reserve_work(app.handle(), &token, request.clone())
        .await
        .unwrap();
    let Reservation::Created(receipt) = original.reservation else {
        panic!("expected committed original reservation");
    };
    assert!(original.prepared.is_some());
    // Simulate loss after the commit, before any provider or run effect.
    let prepared = original.prepared.unwrap();
    let authority = ControllerDispatch {
        token: token.clone(),
        caller_id: issued.principal.id.clone(),
        grant: prepared.grant,
        registration: registration.clone(),
        provider: prepared.config.provider,
        receipt: receipt.clone(),
    };
    assert!(authority.authorize_spawn(&config).is_ok());
    let mut changed = config.clone();
    changed.resume_session = Some("replacement-conversation".into());
    assert!(authority.authorize_spawn(&changed).is_err());
    let plan = prepared.plan;
    let exact = LookupRequest {
        invocation: request.invocation.clone(),
        registration,
    };
    let reply = lookup(app.handle(), token.clone(), exact.clone())
        .await
        .unwrap();
    let observed: Option<Receipt> = serde_json::from_str(&reply).unwrap();
    assert_eq!(observed, Some(receipt.clone()));
    assert!(!receipt.host_started);

    connection
        .execute(
            "UPDATE owner_roster_clock SET revision = revision + 1 WHERE singleton = 1",
            [],
        )
        .unwrap();
    let mut stale_new = request.clone();
    stale_new.invocation.exact.request_id = uuid::Uuid::new_v4().to_string();
    stale_new.invocation.exact.attempt_id = uuid::Uuid::new_v4().to_string();
    assert!(reserve_work(app.handle(), &token, stale_new).await.is_err());
    std::fs::write(&path, b"changed workflow").unwrap();
    let mut duplicate = request.clone();
    duplicate.input = serde_json::json!({"a": true, "z": 1});
    let recovered = reserve_work(app.handle(), &token, duplicate).await.unwrap();
    assert_eq!(
        recovered.reservation,
        Reservation::Retained(receipt.clone())
    );
    assert!(recovered.prepared.is_none());

    let mut conflict = request.clone();
    conflict.input = serde_json::json!({"z": 2});
    assert_eq!(
        reserve_work(app.handle(), &token, conflict)
            .await
            .unwrap()
            .reservation,
        Reservation::Conflict
    );

    let mut wrong = exact.clone();
    wrong.invocation.node_id = "other".into();
    assert_eq!(
        lookup(app.handle(), token.clone(), wrong).await.unwrap(),
        "null"
    );
    // Model a terminal engine write followed by owner loss, before any
    // receipt projection. The event log is the only completion source.
    let run_root =
        wardian_core::paths::automation_run_dir(&receipt.invocation.workflow_id, &receipt.run_id)
            .unwrap();
    let run_state = Engine::initialize_with_id(
        &plan.blueprint,
        &receipt.run_id,
        serde_json::json!({}),
        &run_root,
    )
    .unwrap();
    let resume = Engine::resume(
        &plan.blueprint,
        &run_root,
        &wardian_core::engine::executor::MockExecutor::new(),
    )
    .await;
    assert!(
        resume.is_err(),
        "an unbound executor cannot resume the persisted controller run"
    );
    let engine_hash = run_state.blueprint_hash.unwrap();
    let bound_caller = issued.principal.id.clone();
    let marked = with_owner_roster(
        app.handle(),
        RosterAccess::Commit(exact.registration.clone()),
        || Ok(()),
        |_| panic!("unexpected observation"),
        move |tx, _, _, _| {
            automation_reservations::record_host_started(
                tx,
                caller(&bound_caller),
                &receipt,
                &engine_hash,
            )
        },
    )
    .await
    .unwrap();
    assert!(marked);
    for (offset, event) in [
        EventKind::NodeStarted {
            node: "task".into(),
        },
        EventKind::NodeCompleted {
            node: "task".into(),
            output: serde_json::json!({}),
        },
        EventKind::RunCompleted,
    ]
    .into_iter()
    .enumerate()
    {
        wardian_core::engine::store::append_event(
            &run_root,
            &Event::new(run_state.next_seq + offset as u64, event),
        )
        .unwrap();
    }
    let observed: Receipt = serde_json::from_str(
        &lookup(app.handle(), token.clone(), exact.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        observed.workflow_completion,
        Some(WorkflowCompletion::Succeeded)
    );
    assert_eq!(
        observed.provider,
        automation_reservations::ProviderDisposition::Unknown
    );

    std::fs::write(path, WORKFLOW).unwrap();
    // Construct the first delivery before Pause, using the current roster
    // revision so only the lifecycle transition can invalidate the request.
    let proof = with_owner_roster(
        app.handle(),
        RosterAccess::Observe(Vec::new()),
        || Ok(()),
        Ok,
        |_, _, _, _| panic!("unexpected reservation"),
    )
    .await
    .unwrap();
    let mut delayed = request;
    delayed.registration.revision = proof.revision;
    delayed.invocation.exact.request_id = uuid::Uuid::new_v4().to_string();
    delayed.invocation.exact.attempt_id = uuid::Uuid::new_v4().to_string();
    let delayed_lookup = LookupRequest {
        invocation: delayed.invocation.clone(),
        registration: delayed.registration.clone(),
    };
    let mut refused = delayed.clone();
    refused.invocation.exact.request_id = uuid::Uuid::new_v4().to_string();
    refused.invocation.exact.attempt_id = uuid::Uuid::new_v4().to_string();
    let refusal_lookup = LookupRequest {
        invocation: refused.invocation.clone(),
        registration: refused.registration.clone(),
    };
    let work = reserve_work(app.handle(), &token, refused).await.unwrap();
    let (refused_plan, refused_authority, refused_root) = prepared_dispatch(&token, work);
    let no_roles = AutomationAssignments::new();
    let never = |_: RunState| -> std::future::Ready<()> { panic!("a refused run was executed") };

    // Another driver of the same run keeps it from being saved at all.
    let other = runs::own_new_run(&refused_root).unwrap();
    let contended = drive_owned(
        app.handle(),
        &refused_authority,
        &refused_plan.blueprint,
        &refused_root,
        &no_roles,
        serde_json::json!({}),
        never,
    )
    .await;
    assert!(contended.is_err());
    assert!(!refused_root.exists());
    drop(other);

    // An accepted run keeps its driver until its last save.
    let mut accepted = delayed.clone();
    accepted.invocation.exact.request_id = uuid::Uuid::new_v4().to_string();
    accepted.invocation.exact.attempt_id = uuid::Uuid::new_v4().to_string();
    let accepted_lookup = LookupRequest {
        invocation: accepted.invocation.clone(),
        registration: accepted.registration.clone(),
    };
    let work = reserve_work(app.handle(), &token, accepted).await.unwrap();
    let (accepted_plan, accepted_authority, accepted_root) = prepared_dispatch(&token, work);
    let (blueprint, root) = (&accepted_plan.blueprint, accepted_root.as_path());
    let executor = &wardian_core::engine::MockExecutor::new();
    drive_owned(
        app.handle(),
        &accepted_authority,
        blueprint,
        root,
        &no_roles,
        serde_json::json!({}),
        move |run| async move {
            Engine::drive_from_state(blueprint, run, root, executor)
                .await
                .unwrap();
            assert_eq!(saved_status(root), RunStatus::Completed);
            assert!(runs::acquire_run_driver(root).is_err());
        },
    )
    .await
    .unwrap();
    assert_eq!(executor.calls(), ["task:task"]);
    assert!(runs::acquire_run_driver(root).is_ok());
    let accepted: Receipt = serde_json::from_str(
        &lookup(app.handle(), token.clone(), accepted_lookup)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(accepted.host_started);
    assert_eq!(
        accepted.workflow_completion,
        Some(WorkflowCompletion::Succeeded)
    );

    let paused = record_agent_pause_with_vacant_roster(
        &id,
        Some(active_lifecycle.revision),
        PauseTarget {
            host_incarnation: [3; 16],
            runtime_generation: None,
        },
    )
    .unwrap();
    // The handoff waits for the lifecycle gate, so one poll leaves the run
    // saved and undecided. Its driver already owns it.
    let gate = state.lock_agent_lifecycle(&id).await;
    let mut handoff = Box::pin(drive_owned(
        app.handle(),
        &refused_authority,
        &refused_plan.blueprint,
        &refused_root,
        &no_roles,
        serde_json::json!({}),
        never,
    ));
    tokio::select! {
        biased;
        result = &mut handoff => panic!("the handoff cannot be decided yet: {result:?}"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(saved_status(&refused_root), RunStatus::Running);
    assert!(runs::acquire_run_driver(&refused_root).is_err());
    drop(gate);
    assert_eq!(
        handoff.await.unwrap_err(),
        "Controller authority changed before automation handoff"
    );
    assert!(runs::acquire_run_driver(&refused_root).is_ok());
    assert_eq!(saved_status(&refused_root), RunStatus::Failed);

    advance_agent_lifecycle_intent(&id, Some(paused.revision), AgentLifecycleIntent::Active)
        .unwrap();
    let refused: Receipt = serde_json::from_str(
        &lookup(app.handle(), token.clone(), refusal_lookup)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(refused.run_id, refused_authority.receipt.run_id);
    assert!(!refused.host_started && refused.host_start_refused);
    assert_eq!(refused.workflow_completion, None);
    assert_eq!(
        refused.provider,
        automation_reservations::ProviderDisposition::Unknown
    );
    let provider_attempts: i64 = connection
        .query_row(
            "SELECT count(*) FROM registered_dispatch_attempts WHERE id = ?1",
            [&refused.invocation.exact.attempt_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provider_attempts, 0);
    let resumed = ExpectedActiveLifecycle::observe(&db_path, &id).unwrap();
    assert_eq!(resumed.revision, active_lifecycle.revision + 2);
    assert!(reserve_work(app.handle(), &token, delayed.clone())
        .await
        .is_err());
    assert_eq!(
        lookup(app.handle(), token.clone(), delayed_lookup)
            .await
            .unwrap(),
        "null"
    );
    assert!(authority.authorize_spawn(&config).is_err());
    let historical: Receipt = serde_json::from_str(
        &lookup(app.handle(), token.clone(), exact.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(historical, observed);

    let mut fresh = delayed.clone();
    fresh.active_lifecycle = resumed;
    fresh.invocation.exact.request_id = uuid::Uuid::new_v4().to_string();
    fresh.invocation.exact.attempt_id = uuid::Uuid::new_v4().to_string();
    assert!(reserve_work(app.handle(), &token, fresh.clone())
        .await
        .is_err());
    let renewed = store
        .create_automation_grant(
            "reauthorized synthetic controller",
            id,
            AutomationGrant {
                registration: fresh.registration.clone(),
                active_lifecycle: Some(resumed),
                ..grant
            },
            scopes,
            expires,
        )
        .unwrap();
    let renewed_caller = renewed.principal.id;
    let renewed = ControllerSecret::new(renewed.token);
    let fresh_lookup = LookupRequest {
        invocation: fresh.invocation.clone(),
        registration: fresh.registration.clone(),
    };
    assert!(reserve_work(app.handle(), &renewed, delayed).await.is_err());
    let result = reserve_work(app.handle(), &renewed, fresh).await.unwrap();
    let Reservation::Created(receipt) = result.reservation else {
        panic!("expected a fresh owner-authorized reservation");
    };
    assert_eq!(
        receipt.registration.lifecycle_revision,
        Some(resumed.revision)
    );
    assert_eq!(
        lookup(app.handle(), renewed.clone(), exact.clone())
            .await
            .unwrap(),
        "null"
    );

    let busy_caller = renewed_caller.clone();
    let busy_receipt = receipt.clone();
    assert!(with_owner_roster(
        app.handle(),
        RosterAccess::Commit(fresh_lookup.registration.clone()),
        || Ok(()),
        |_| panic!("unexpected observation"),
        move |tx, _, _, _| automation_reservations::record_host_started(
            tx,
            caller(&busy_caller),
            &busy_receipt,
            &"a".repeat(64),
        ),
    )
    .await
    .unwrap());
    let before: Receipt = serde_json::from_str(
        &lookup(app.handle(), renewed.clone(), fresh_lookup.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(before.pre_submit_rejection, None);
    let key = workflow_key(&receipt.invocation, &receipt.run_id);
    let blocker = fixture_start_lease(&config, "another-execution", &receipt.invocation.node_id);
    assert!(matches!(
        try_acquire_lease(blocker.clone(), &blocker.started_at).unwrap(),
        ConversationLeaseAcquireOutcome::Acquired
    ));
    let mut blocker_guard = PersistedConversationLeaseGuard::new(&blocker);
    let request = || {
        let workspace = PathBuf::from(&config.folder);
        CapacityStartRequest {
            admission: AdmissionRequest {
                key: key.clone(),
                owner: format!("controller:{renewed_caller}"),
                project: "synthetic-project".into(),
                provider: config.provider.clone(),
                input_digest: "a".repeat(64),
                lane: Lane::Background,
            },
            interaction_id: format!("int_{}", key.replace(':', "_")),
            attempt_id: Some(receipt.invocation.exact.attempt_id.clone()),
            lease: fixture_start_lease(&config, &key, &receipt.invocation.node_id),
            workspace,
            deadline: None,
            interrupted: false,
        }
    };
    let agent_id = &config.session_id;
    let config_handle = state.agents.lock().await[agent_id].config.clone();
    let target = RegisteredStartTarget::capture(agent_id, config_handle);
    let declined =
        RegisteredProcessStart::claim_capacity(&state, target.clone(), &config, request(), || {
            false
        })
        .await;
    assert!(matches!(
        declined,
        Err(CapacityStartError::Wait(ResourceWaitError::Waiting(
            WaitingReason::ConversationBusy
        )))
    ));
    blocker_guard.release().unwrap();

    store.revoke(&issued.principal.id).unwrap();
    assert!(authority.authorize_spawn(&config).is_err());
    assert!(lookup(app.handle(), token, exact).await.is_err());

    // Reopen both ledgers through fresh owner state. The original busy result
    // remains available and a late worker cannot acquire capacity after it.
    let agent = state.agents.lock().await.remove(agent_id).unwrap();
    drop(app);
    wardian_core::db::init_db_at_path(&db_path).unwrap();
    let restarted = tauri::test::mock_app();
    restarted.manage(AppState::new());
    let state = restarted.state::<AppState>();
    state.agents.lock().await.insert(agent_id.clone(), agent);
    state.agent_roster_restored.store(true, Ordering::Release);
    state.resource_admission_host().await.unwrap();
    let late =
        RegisteredProcessStart::claim_capacity(&state, target, &config, request(), || false).await;
    assert!(matches!(
        late,
        Err(CapacityStartError::Wait(ResourceWaitError::Existing(
            AdmissionState::Rejected
        )))
    ));
    let historical_busy: Receipt = serde_json::from_str(
        &lookup(restarted.handle(), renewed.clone(), fresh_lookup.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(historical_busy.invocation, receipt.invocation);
    assert_eq!(historical_busy.run_id, receipt.run_id);
    assert_eq!(
        historical_busy.pre_submit_rejection,
        Some(PreSubmitRejection::ConversationBusy)
    );
    connection
        .execute(
            "INSERT INTO registered_dispatch_attempts (
           id, interaction_id, agent_id, provider, resume_session, node_id, lease_kind, lease_owner,
           mode, effect, closure, released, owner_incarnation, lifecycle_revision, capacity_key
         )
         SELECT ?1, 'foreign-interaction', agent_id, provider, resume_session, node_id, lease_kind,
                lease_owner, mode, effect, closure, released, owner_incarnation,
                lifecycle_revision, capacity_key
         FROM registered_dispatch_attempts WHERE id = ?2",
            params![
                uuid::Uuid::new_v4().to_string(),
                receipt.invocation.exact.attempt_id
            ],
        )
        .unwrap();
    let ambiguous: Receipt = serde_json::from_str(
        &lookup(restarted.handle(), renewed, fresh_lookup)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        ambiguous.provider,
        automation_reservations::ProviderDisposition::NoEffect
    );
    assert_eq!(ambiguous.pre_submit_rejection, None);
}

fn fixture_start_lease(config: &AgentConfig, owner: &str, node: &str) -> ConversationLease {
    let now = chrono::Utc::now();
    ConversationLease {
        agent_id: config.session_id.clone(),
        provider: config.provider.clone(),
        resume_session: "synthetic-conversation".into(),
        owner_kind: "automation_run".into(),
        owner_id: owner.into(),
        acquisition_id: uuid::Uuid::new_v4().to_string(),
        owner_node_id: Some(node.into()),
        mode: "background_fresh".into(),
        started_at: now.to_rfc3339(),
        heartbeat_at: now.to_rfc3339(),
        expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
    }
}

#[test]
fn exact_terminal_projection_does_not_read_large_intermediate_output() {
    let root = tempfile::tempdir().unwrap();
    let hash = "h".repeat(64);
    let receipt = Receipt {
        invocation: Invocation {
            exact: automation_reservations::ExactRequest {
                request_id: "request".into(),
                attempt_id: "attempt".into(),
                recipient_id: "agent".into(),
            },
            workflow_id: "fixed".into(),
            workflow_version: "a".repeat(64),
            node_id: "task".into(),
        },
        run_id: "controller-exact".into(),
        registration: automation_reservations::RegistrationBinding {
            authority: "owner".into(),
            revision: 1,
            incarnation: 1,
            lifecycle_revision: None,
        },
        host_started: true,
        host_start_refused: false,
        provider: automation_reservations::ProviderDisposition::Unknown,
        workflow_completion: None,
        pre_submit_rejection: None,
        engine_blueprint_hash: Some(hash.clone()),
        pre_submit_fence: None,
    };
    let started = EventKind::RunStarted {
        run_id: Some(receipt.run_id.clone()),
        blueprint_hash: Some(hash),
        blueprint_id: receipt.invocation.workflow_id.clone(),
        schema: 2,
        trigger: serde_json::json!({}),
        inbox_source: None,
    };
    let cases = [
        (
            "success",
            EventKind::RunCompleted,
            Some(WorkflowCompletion::Succeeded),
        ),
        (
            "failed",
            EventKind::NodeFailed {
                node: "task".into(),
                error: "synthetic".into(),
            },
            Some(WorkflowCompletion::Failed),
        ),
        (
            "foreign",
            EventKind::NodeFailed {
                node: "other".into(),
                error: "synthetic".into(),
            },
            None,
        ),
    ];
    for (case, terminal, expected) in cases {
        let dir = root.path().join(case);
        wardian_core::engine::store::append_event(&dir, &Event::new(0, started.clone())).unwrap();
        let terminal_seq = if case == "success" {
            let output = serde_json::Value::String("x".repeat(9 * 1024 * 1024));
            let completed = EventKind::NodeCompleted {
                node: "task".into(),
                output,
            };
            wardian_core::engine::store::append_event(&dir, &Event::new(1, completed)).unwrap();
            2
        } else {
            1
        };
        wardian_core::engine::store::append_event(&dir, &Event::new(terminal_seq, terminal))
            .unwrap();
        assert_eq!(
            observe_completion_log(&dir.join("events.jsonl"), &receipt),
            expected
        );
    }
}

#[test]
fn startup_recovery_of_running_controller_task_does_not_project_completion() {
    let _home = TestWardianHome::new();
    let blueprint =
        wardian_core::automation::parse_str(std::str::from_utf8(WORKFLOW).unwrap()).unwrap();
    let run_id = "controller-interruption";
    let run_root = wardian_core::paths::automation_run_dir(&blueprint.id, run_id).unwrap();
    let run =
        Engine::initialize_with_id(&blueprint, run_id, serde_json::json!({}), &run_root).unwrap();
    wardian_core::engine::store::append_event(
        &run_root,
        &Event::new(
            run.next_seq,
            EventKind::NodeStarted {
                node: "task".into(),
            },
        ),
    )
    .unwrap();

    let runs_root = wardian_core::paths::automation_runs_dir().unwrap();
    assert_eq!(
        runs::fail_interrupted_runs(&runs_root),
        vec![(blueprint.id.clone(), run_id.to_owned())]
    );
    let events = wardian_core::engine::store::read_events(&run_root).unwrap();
    let failure = events.last().unwrap();
    assert!(failure.startup_interrupted);
    assert!(failure.restart_recovery.is_none());

    let receipt = Receipt {
        invocation: Invocation {
            exact: automation_reservations::ExactRequest {
                request_id: uuid::Uuid::new_v4().to_string(),
                attempt_id: uuid::Uuid::new_v4().to_string(),
                recipient_id: uuid::Uuid::new_v4().to_string(),
            },
            workflow_id: blueprint.id,
            workflow_version: "a".repeat(64),
            node_id: "task".into(),
        },
        run_id: run_id.into(),
        registration: automation_reservations::RegistrationBinding {
            authority: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            incarnation: 1,
            lifecycle_revision: Some(1),
        },
        host_started: true,
        host_start_refused: false,
        provider: automation_reservations::ProviderDisposition::Unknown,
        workflow_completion: None,
        pre_submit_rejection: None,
        engine_blueprint_hash: run.blueprint_hash,
        pre_submit_fence: None,
    };
    let projected = with_evidence(receipt, "synthetic caller");
    assert_eq!(projected.workflow_completion, None);
    assert_eq!(
        projected.provider,
        automation_reservations::ProviderDisposition::Unknown
    );
}

#[tokio::test]
async fn controller_start_bounds_evidence_and_cancel_fences_the_task() {
    let root = tempfile::tempdir().unwrap();
    let mut blueprint =
        wardian_core::automation::parse_str(std::str::from_utf8(WORKFLOW).unwrap()).unwrap();
    blueprint.name = "é".repeat(75 * 1024);
    let run = Engine::initialize_with_inbox_agent(
        &blueprint,
        "controller-bounded-frame",
        serde_json::json!({}),
        root.path(),
        |_| {
            Some(wardian_core::engine::event::InboxAgent {
                session_id: Some(uuid::Uuid::new_v4().to_string()),
                name: "x".repeat(140 * 1024),
            })
        },
    )
    .unwrap();
    assert!(
        std::fs::metadata(root.path().join("events.jsonl"))
            .unwrap()
            .len()
            < 128 * 1024
    );
    let events = wardian_core::engine::store::read_events(root.path()).unwrap();
    let EventKind::RunStarted {
        inbox_source: Some(source),
        ..
    } = &events[0].kind
    else {
        panic!("expected the original engine start frame");
    };
    assert_eq!(source.workflow_name.len(), 1024);
    assert_eq!(source.agent.name.len(), 1024);
    assert!(blueprint.name.len() > 128 * 1024);
    assert_eq!(run.blueprint_id, blueprint.id);

    std::fs::write(root.path().join("cancel.marker"), "cancelled").unwrap();
    Engine::cancel(&blueprint, root.path()).unwrap();
    let executor = wardian_core::engine::MockExecutor::new();
    let stopped = Engine::drive_from_state(&blueprint, run, root.path(), &executor)
        .await
        .unwrap();
    assert_eq!(stopped.status, wardian_core::engine::RunStatus::Failed);
    assert!(
        executor.calls().is_empty(),
        "cancelled run invoked the task"
    );
}

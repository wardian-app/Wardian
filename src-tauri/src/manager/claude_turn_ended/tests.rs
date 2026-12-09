use super::*;

fn fixture() -> (Launch, Receipt) {
    let launch = Launch {
        schema: 1,
        wardian_session_id: "owned-agent".into(),
        launch_id: "owned-launch".into(),
        accepted_sessions: vec!["claude-session".into()],
    };
    let receipt = Receipt {
        schema: 1,
        wardian_session_id: launch.wardian_session_id.clone(),
        launch_id: launch.launch_id.clone(),
        provider_session_id: "claude-session".into(),
        turn_id: "turn-A".into(),
        agent_id: None,
        prompt_origin: "composer".into(),
        prompt_text: "Explain the change".into(),
        start_text: "Explain the change".into(),
        answer: "Exact provider text.\n\n".into(),
        is_aborted: false,
        reason: Some("answer".into()),
        started_at_ms: 1000,
        captured_at_ms: 2000,
    };
    (launch, receipt)
}

#[test]
fn native_answer_uses_the_standard_completion_and_keeps_exact_text() {
    let (launch, receipt) = fixture();
    assert!(receipt.valid_for(&launch));
    let completion = receipt.completion().unwrap();
    let item =
        turn_completion::completion_inbox_item(&receipt.wardian_session_id, "Claude", &completion);
    assert_eq!(item["type"], "agent_completed");
    assert_eq!(
        item["id"],
        "agent-completed:owned-agent:owned-launch:claude-session:turn-A"
    );
    assert_eq!(item["timestamp_source"], "claude_mod_turn_complete");
    assert_eq!(item["summary"], "Exact provider text.");
    assert_eq!(item["response_text"], "Exact provider text.\n\n");
    assert!(item.get("status").is_none());
    assert_eq!(completion, receipt.completion().unwrap());
}

#[test]
fn only_a_non_interrupted_final_answer_can_complete() {
    let (_, mut receipt) = fixture();
    receipt.is_aborted = true;
    assert!(receipt.completion().is_none());
    receipt.is_aborted = false;
    for reason in ["aborted", "refusal", "error", "stop_hook_prevented"] {
        receipt.reason = Some(reason.into());
        assert!(receipt.completion().is_none(), "{reason}");
    }
    receipt.reason = None;
    assert!(receipt.completion().is_some());
    receipt.answer = " \n\t".into();
    assert!(receipt.completion().is_none());
}

#[test]
fn missing_foreign_subagent_automatic_and_ambiguous_evidence_is_rejected() {
    let (launch, receipt) = fixture();
    type Mutation = (&'static str, Box<dyn Fn(&mut Receipt)>);
    let mut mutations: Vec<Mutation> = vec![
        (
            "foreign launch",
            Box::new(|r| r.launch_id = "old-launch".into()),
        ),
        (
            "foreign owner",
            Box::new(|r| r.wardian_session_id = "other-agent".into()),
        ),
        (
            "foreign provider",
            Box::new(|r| r.provider_session_id = "other-session".into()),
        ),
        (
            "subagent",
            Box::new(|r| r.agent_id = Some("subagent".into())),
        ),
        (
            "automatic",
            Box::new(|r| r.prompt_origin = "automatic".into()),
        ),
        (
            "wrong prompt",
            Box::new(|r| r.start_text = "next prompt".into()),
        ),
        (
            "no prompt",
            Box::new(|r| {
                r.prompt_text.clear();
                r.start_text.clear();
            }),
        ),
        ("invalid clock", Box::new(|r| r.captured_at_ms = 999)),
        ("no start", Box::new(|r| r.started_at_ms = 0)),
        (
            "path traversal",
            Box::new(|r| r.turn_id = "../turn-A".into()),
        ),
        ("unsupported schema", Box::new(|r| r.schema = 2)),
    ];
    for (name, mutate) in mutations.drain(..) {
        let mut invalid = receipt.clone();
        mutate(&mut invalid);
        assert!(!invalid.valid_for(&launch), "{name}");
    }
}

#[test]
fn launch_provider_and_turn_all_participate_in_dedup_identity() {
    let (_, receipt) = fixture();
    for field in ["launch_id", "provider_session_id", "turn_id"] {
        let mut json = serde_json::to_value(&receipt).unwrap();
        json[field] = "another-identity".into();
        let other: Receipt = serde_json::from_value(json).unwrap();
        assert_ne!(
            receipt.completion().unwrap().evidence_id,
            other.completion().unwrap().evidence_id
        );
    }
}

#[test]
fn raw_or_torn_producer_files_cannot_replay_as_admitted_evidence() {
    let (launch, receipt) = fixture();
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("receipts")).unwrap();
    write_json(&temp.path().join("receipts/notice-turn-A.json"), &receipt).unwrap();
    assert_eq!(receipts(temp.path(), &launch, "notice-").len(), 1);
    assert!(receipts(temp.path(), &launch, "admitted-").is_empty());
    let admitted = temp.path().join("admitted-turn-A.json");
    std::fs::write(&admitted, "{\"schema\":1,").unwrap();
    assert!(receipts(temp.path(), &launch, "admitted-").is_empty());
    write_json(&admitted, &receipt).unwrap();
    assert_eq!(receipts(temp.path(), &launch, "admitted-").len(), 1);
    std::fs::rename(admitted, temp.path().join("admitted-wrong-turn.json")).unwrap();
    assert!(receipts(temp.path(), &launch, "admitted-").is_empty());
}

fn test_app(
    receipt: &Receipt,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    crate::state::ActiveAgent,
) {
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let mut agent = crate::manager::tests::test_active_agent("Idle");
    agent.runtime_generation = Some(7);
    {
        let mut config = agent.config.lock().unwrap();
        config.session_id = receipt.wardian_session_id.clone();
        config.session_name = "Claude fixture".into();
        config.provider = "claude".into();
    }
    (app, agent)
}

#[tokio::test]
async fn live_answer_publishes_one_card_and_one_shared_turn_boundary() {
    use tauri::Listener;

    let home = crate::control::test_support::TestWardianHome::new_async().await;
    let (_, mut receipt) = fixture();
    let (app, agent) = test_app(&receipt);
    let state = app.state::<AppState>();
    let watch = agent.watch_state.clone();
    state
        .agents
        .lock()
        .await
        .insert(receipt.wardian_session_id.clone(), agent);
    std::fs::create_dir(home.path().join("receipts")).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = seen.clone();
    app.listen("agent-turn-completed", move |event| {
        listener
            .lock()
            .unwrap()
            .push(serde_json::from_str::<serde_json::Value>(event.payload()).unwrap());
    });

    receipt.is_aborted = true;
    assert!(persist(app.handle(), &state, home.path(), &receipt, Some(7)).await);
    assert!(crate::utils::queue::load_items().is_empty());
    assert!(seen.lock().unwrap().is_empty());
    receipt.is_aborted = false;
    receipt.turn_id = "turn-B".into();
    assert!(!persist(app.handle(), &state, home.path(), &receipt, Some(6)).await);
    assert!(persist(app.handle(), &state, home.path(), &receipt, Some(7)).await);
    // A lost acknowledgement may retry a persisted receipt. The canonical
    // card and the live boundary were already committed.
    std::fs::remove_file(home.path().join("receipts/notice-turn-B.ack")).unwrap();
    assert!(persist(app.handle(), &state, home.path(), &receipt, Some(7)).await);

    let items = crate::utils::queue::load_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["type"], "agent_completed");
    assert_eq!(items[0]["agent_name"], "Claude fixture");
    let events = seen.lock().unwrap().clone();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        serde_json::json!({ "session_id": receipt.wardian_session_id })
    );
    assert_eq!(events[1]["inbox_item"], items[0]);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let snapshot = watch.lock().unwrap().snapshot_since(None, None).unwrap();
            let completed = snapshot
                .events
                .iter()
                .filter(|event| event.kind == "turn_completed")
                .count();
            if completed > 0 {
                assert_eq!(completed, 1);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("shared turn boundary visible to Watch");
}

#[tokio::test]
async fn replay_preserves_legacy_acknowledgements_and_dismissed_cards() {
    use tauri::Listener;

    let home = crate::control::test_support::TestWardianHome::new_async().await;
    let (mut launch, mut receipt) = fixture();
    let (app, agent) = test_app(&receipt);
    let state = app.state::<AppState>();
    let config = {
        let mut config = agent.config.lock().unwrap();
        config.resume_session = Some(receipt.provider_session_id.clone());
        config.clone()
    };
    state
        .agents
        .lock()
        .await
        .insert(receipt.wardian_session_id.clone(), agent);
    std::fs::create_dir(home.path().join("receipts")).unwrap();
    let legacy = serde_json::json!({
        "id": receipt.legacy_item_id(), "type": "agent_turn_ended", "read": true, "dismissed": true,
        "turn_outcome": "unknown", "response_text": receipt.answer,
    });
    crate::utils::queue::save_items(std::slice::from_ref(&legacy)).unwrap();
    assert!(persist(app.handle(), &state, home.path(), &receipt, None).await);
    assert_eq!(
        crate::utils::queue::load_items(),
        std::slice::from_ref(&legacy)
    );
    assert!(turn_completion::active_completion(
        std::slice::from_ref(&legacy),
        legacy["id"].as_str().unwrap()
    )
    .is_none());

    receipt.turn_id = "already-acknowledged".into();
    write_json(
        &home.path().join("receipts/notice-already-acknowledged.ack"),
        &serde_json::json!({ "id": receipt.legacy_item_id() }),
    )
    .unwrap();
    assert!(persist(app.handle(), &state, home.path(), &receipt, None).await);
    assert_eq!(crate::utils::queue::load_items(), [legacy]);

    let live_events = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = live_events.clone();
    app.listen("agent-turn-completed", move |_| {
        listener.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    receipt.turn_id = "pending-at-startup".into();
    let launch_root = root(&config.session_id).unwrap();
    let write_admission = |launch: &Launch, receipt: &Receipt| {
        let dir = launch_root.join(&launch.launch_id);
        std::fs::create_dir_all(dir.join("receipts")).unwrap();
        write_json(&dir.join("launch.json"), launch).unwrap();
        write_json(
            &dir.join(format!("admitted-{}.json", receipt.turn_id)),
            receipt,
        )
        .unwrap();
    };
    write_admission(&launch, &receipt);
    let dirs = replay_launch_dirs(&config.session_id);
    let pending_id = receipt.evidence_id();
    launch.launch_id = "live-after-startup".into();
    receipt.launch_id = launch.launch_id.clone();
    write_admission(&launch, &receipt);
    replay_pending(app.handle(), &config, dirs).await;
    let restored = crate::utils::queue::load_items();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0]["type"], "agent_completed");
    assert_eq!(restored[0]["evidence_id"], pending_id);
    assert_eq!(live_events.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn generated_plugin_preserves_launch_binding_and_ownership() {
    let home = crate::control::test_support::TestWardianHome::new();
    let sentinel = home.path().join("unrelated.txt");
    std::fs::write(&sentinel, "untouched").unwrap();
    let config = AgentConfig {
        session_id: "qa-native-mod-probe".into(),
        provider: "claude".into(),
        resume_session: Some("provider-resume".into()),
        ..Default::default()
    };
    let launch = TurnEndedLaunch::prepare(&config).unwrap();
    let owner = home
        .path()
        .join("agents")
        .join(&config.session_id)
        .join("claude/turn-ended");
    assert_eq!(launch.dir.parent(), Some(owner.as_path()));
    assert!(safe_id(&launch.launch.launch_id));
    let persisted: Launch = read_json(&launch.dir.join("launch.json")).unwrap();
    assert_eq!(persisted.schema, 1);
    assert_eq!(persisted.wardian_session_id, config.session_id);
    assert_eq!(persisted.launch_id, launch.launch.launch_id);
    assert_eq!(
        persisted.accepted_sessions,
        vec![config.session_id.clone(), "provider-resume".into()]
    );
    let plugin = launch.plugin_dir();
    let manifest: serde_json::Value =
        read_json(&plugin.join(".claude-plugin/plugin.json")).unwrap();
    assert_eq!(manifest["name"], "wardian-turn-ended");
    assert_eq!(manifest["version"], "1.0.0");
    assert_eq!(manifest["author"]["name"], "Wardian");
    let hooks: serde_json::Value = read_json(&plugin.join("hooks/hooks.json")).unwrap();
    assert_eq!(hooks["modules"], serde_json::json!(["./register.js"]));
    let module_path = plugin.join("hooks/register.js");
    let module = std::fs::read_to_string(&module_path).unwrap();
    let (binding_line, body) = module.split_once('\n').unwrap();
    let binding: serde_json::Value = serde_json::from_str(
        binding_line
            .strip_prefix("const wardianBridge = ")
            .unwrap()
            .strip_suffix(';')
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body, MOD_SOURCE);
    assert_eq!(binding["wardian_session_id"], config.session_id);
    assert_eq!(binding["launch_id"], launch.launch.launch_id);
    assert_eq!(
        binding["directory"],
        launch.dir.join("receipts").to_string_lossy().as_ref()
    );
    let coverage: serde_json::Value = read_json(&launch.dir.join("coverage.json")).unwrap();
    assert_eq!(coverage["available"], false);
    assert_eq!(coverage["reason"], "awaiting_provider_mod_handshake");
    assert_eq!(
        std::fs::read_dir(launch.dir.join("receipts"))
            .unwrap()
            .count(),
        0
    );

    // A second preparation must not overwrite the first launch's binding.
    let next = TurnEndedLaunch::prepare(&config).unwrap();
    assert_ne!(next.dir, launch.dir);
    assert_eq!(next.dir.parent(), Some(owner.as_path()));
    assert_eq!(std::fs::read_to_string(&module_path).unwrap(), module);
    let foreign = AgentConfig {
        session_id: "other-agent".into(),
        ..config.clone()
    };
    let other = TurnEndedLaunch::prepare(&foreign).unwrap();
    assert!(!other.dir.starts_with(&owner));
    assert!(other
        .dir
        .starts_with(home.path().join("agents/other-agent")));
    let invalid = AgentConfig {
        session_id: "../outside-owner".into(),
        ..config
    };
    assert!(TurnEndedLaunch::prepare(&invalid).is_err());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "untouched");

    // The pure assertions above always execute. This extension is a separate
    // installed-provider claim, never inferred from the unit test's PASS.
    if let Some(validator) = std::env::var_os("WARDIAN_CLAUDE_PLUGIN_VALIDATOR") {
        let validator = PathBuf::from(validator);
        assert!(validator.is_absolute() && validator.is_file());
        validate_generated_plugin_with_installed_provider(&validator, &plugin, home.path());
        eprintln!("WARDIAN_CLAUDE_PLUGIN_VALIDATION={{\"status\":\"PASS\",\"claim\":\"installed_provider_static_validation\"}}");
    } else {
        eprintln!("WARDIAN_CLAUDE_PLUGIN_VALIDATION={{\"status\":\"NOT_REQUESTED\",\"claim\":\"installed_provider_static_validation\"}}");
    }
}

fn validate_generated_plugin_with_installed_provider(
    validator: &Path,
    plugin: &Path,
    test_home: &Path,
) {
    let output = std::process::Command::new(validator)
        .args(["plugin", "validate", "--json", "--strict"])
        .arg(plugin)
        .env(
            "CLAUDE_CONFIG_DIR",
            test_home.join("isolated-claude-config"),
        )
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .current_dir(test_home)
        .output()
        .expect("run the installed provider's nonpaid static validator");
    assert!(
        output.status.success(),
        "provider rejected the actual generated plugin: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["success"], true);
}

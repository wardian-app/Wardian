use super::*;
use std::io::Write;

fn append_completion(rollout: &std::path::Path, timestamp: &str, turn_id: &str) {
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(rollout)
            .unwrap(),
        "{}",
        json!({"timestamp": timestamp, "type": "event_msg",
            "payload": {"type": "task_complete", "turn_id": turn_id}})
    )
    .unwrap();
}

fn saved_spawn(home: &TestWardianHome, archived: bool) -> (Fixture, std::path::PathBuf) {
    let (mut request, id) = preparing_operation(home, "saved-codex", false);
    request.action = Action::FinalizeRegistered;
    request.expected_model = ORIGINAL_MODEL.into();
    let plan = agent_spawn::plan(&request.operation_id).unwrap().unwrap();
    let native_id = agent_spawn::new_operation_id();
    let upstream = home.path().join("synthetic-upstream");
    std::fs::create_dir(&upstream).unwrap();
    let context = json!({
        "wardian_home": home.path().canonicalize().unwrap(),
        "upstream": {"path": upstream.canonicalize().unwrap(), "explicit": true},
    });
    assert!(agent_spawn::record_launch_context(
        &request.operation_id,
        &request.expected_attempt_id,
        &context.to_string()
    )
    .unwrap());
    assert!(
        agent_spawn::mark_launching(&request.operation_id, &request.expected_attempt_id).unwrap()
    );
    assert!(agent_spawn::record_provider_session_id(
        &request.operation_id,
        &request.expected_attempt_id,
        &native_id
    )
    .unwrap());
    let config = AgentConfig {
        session_id: id,
        session_name: plan.operation.agent_name,
        agent_class: plan.operation.class,
        provider: "codex".into(),
        model: Some(ORIGINAL_MODEL.into()),
        folder: plan.prepared_workspace.unwrap(),
        resume_session: Some(native_id.clone()),
        ..Default::default()
    };
    let base = home
        .path()
        .join("agents")
        .join(&config.session_id)
        .join("habitat/.codex");
    let root = base.join(if archived {
        "archived_sessions"
    } else {
        "sessions/2026/01/01"
    });
    std::fs::create_dir_all(&root).unwrap();
    let rollout = root.join(format!("rollout-2026-01-01T00-00-00-{native_id}.jsonl"));
    std::fs::write(
        &rollout,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":native_id}})
        ),
    )
    .unwrap();
    let fixture = Fixture {
        request,
        config,
        native_id,
    };
    db::upsert_agent(&AgentUpsert {
        session_id: &fixture.config.session_id,
        session_name: &fixture.config.session_name,
        description: "",
        agent_class: &fixture.config.agent_class,
        provider: "codex",
        workspace: Some(&fixture.config.folder),
        project: None,
        is_off: false,
        created_at: None,
    })
    .unwrap();
    fixture.publish_binding(7);
    crate::manager::try_save_state_snapshot(std::slice::from_ref(&fixture.config)).unwrap();
    assert!(agent_spawn::mark_outcome_unknown(
        &fixture.request.operation_id,
        &fixture.request.expected_attempt_id
    )
    .unwrap());
    assert!(agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap());
    (fixture, rollout)
}

#[tokio::test]
async fn saved_codex_spawn_is_finalized_before_startup_exclusion() {
    let home = TestWardianHome::new_async().await;
    let (fixture, rollout) = saved_spawn(&home, true);
    let projected_archive = rollout.parent().unwrap();
    let upstream_archive = home.path().join("synthetic-upstream/archived_sessions");
    std::fs::rename(projected_archive, &upstream_archive).unwrap();
    crate::utils::fs::create_directory_link(&upstream_archive, projected_archive).unwrap();
    let saved_path = home.path().join("settings/state.json");
    let saved = std::fs::read(&saved_path).unwrap();
    // Shutdown withdraws the exact session ID on the same owner generation.
    let mut withdrawn = db::latest_native_session_binding(&fixture.config.session_id)
        .unwrap()
        .unwrap();
    withdrawn.provider_session_id = None;
    let unknown = agent_spawn::get(&fixture.request.operation_id)
        .unwrap()
        .unwrap();
    let completed = chrono::DateTime::parse_from_rfc3339(&unknown.updated_at).unwrap()
        + chrono::Duration::seconds(1);
    withdrawn.observed_at = (completed + chrono::Duration::seconds(1)).to_rfc3339();
    db::upsert_native_session_binding(&withdrawn).unwrap();
    append_completion(&rollout, &unknown.created_at, "legacy-bootstrap");
    crate::spawn_operations::recover_after_owner_acquired().unwrap();
    assert!(
        agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap(),
        "a completed bootstrap turn cannot prove registration after withdrawal"
    );
    append_completion(&rollout, &completed.to_rfc3339(), "turn-after-unknown");
    // Model-less candidates must not consume the bounded startup batch.
    db::get_db_conn(|conn| {
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<32)
             INSERT INTO agent_spawn_operations (
                operation_id,payload_hash,request_json,planned_agent_id,session_name,provider,class,
                state,attempt_id,provider_session_id,created_at,updated_at,error_code
             ) SELECT 'op-'||i,'hash','{\"model\":null}','agent-'||i,'name-'||i,'codex','fixture-class',
                'outcome_unknown','attempt-'||i,'native-'||i,'2099-01-01','2099-01-01','launch_outcome_unconfirmed' FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<32)
             INSERT INTO native_session_bindings (target_agent_id,generation,provider,transport,binding_json,observed_at)
             SELECT 'agent-'||i,1,'codex','codex_app_server_ws','{}','2099-01-01' FROM n;"
        )?;
        Ok(())
    }).unwrap();
    let history = std::fs::read(&rollout).unwrap();
    crate::spawn_operations::recover_after_owner_acquired().unwrap();
    assert!(!agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap());
    assert_eq!(
        fixture.owner(),
        ("agent".into(), fixture.config.session_id.clone())
    );
    assert_eq!(std::fs::read(saved_path).unwrap(), saved);
    assert_eq!(std::fs::read(rollout).unwrap(), history);
    assert!(agent_spawn::queued_operation_ids().unwrap().is_empty());
    let proof_kind: String = db::get_db_conn(|conn| {
        Ok(conn.query_row(
            "SELECT proof_kind FROM agent_spawn_saved_registration_audit WHERE operation_id=?1",
            [&fixture.request.operation_id],
            |row| row.get(0),
        )?)
    })
    .unwrap();
    assert_eq!(proof_kind, "completed_rollout");
    let state = AppState::new();
    // The exact receipt replays even before restore has exposed an agent.
    assert_eq!(
        recover(&state, fixture.request).await.unwrap().agent_id,
        fixture.config.session_id
    );
}

#[tokio::test]
async fn saved_codex_spawn_can_be_finalized_without_a_live_runtime() {
    let home = TestWardianHome::new_async().await;
    let (mut fixture, _) = saved_spawn(&home, false);
    fixture.config.is_off = true;
    crate::manager::try_save_state_snapshot(std::slice::from_ref(&fixture.config)).unwrap();
    db::get_db_conn(|conn| {
        conn.execute(
            "UPDATE agents SET is_off=1 WHERE session_id=?1",
            [&fixture.config.session_id],
        )?;
        Ok(())
    })
    .unwrap();
    let state = AppState::new();
    state.agent_roster_restored.store(true, Ordering::Release);
    let result = recover(&state, fixture.request.clone()).await.unwrap();
    assert_eq!(result.agent_id, fixture.config.session_id);
    assert_eq!(
        recover(&state, fixture.request.clone()).await.unwrap(),
        result
    );
    assert!(!agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap());
    assert_eq!(fixture.owner(), ("agent".into(), result.agent_id.clone()));
    assert_eq!(
        crate::control::agent_lifecycle::mutation_target(&state, &fixture.config.session_name)
            .await
            .unwrap(),
        result.agent_id
    );
    let agents = state.agents.lock().await;
    let dormant = &agents[&result.agent_id];
    assert!(dormant.child_process.is_none());
    assert_eq!(dormant.current_status.lock().unwrap().as_str(), "Off");
    assert_eq!(
        dormant.config.lock().unwrap().resume_session.as_deref(),
        Some(fixture.native_id.as_str())
    );
}

#[tokio::test]
async fn saved_codex_spawn_retains_quarantine_for_unqualified_evidence_or_conflict() {
    let home = TestWardianHome::new_async().await;
    let (fixture, rollout) = saved_spawn(&home, false);
    let state = AppState::new();
    state.agent_roster_restored.store(true, Ordering::Release);
    let evidence = fixture.attempt_evidence();
    let owner = fixture.owner();
    let run = || recover(&state, fixture.request.clone());

    let history = std::fs::read(&rollout).unwrap();
    std::fs::write(
        &rollout,
        b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"wrong-session\"}}\n",
    )
    .unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_recovery_saved_rollout_unverified"
    );
    crate::spawn_operations::recover_after_owner_acquired().unwrap();
    assert!(agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap());
    std::fs::write(&rollout, history).unwrap();

    let binding = db::latest_native_session_binding(&fixture.config.session_id)
        .unwrap()
        .unwrap();
    let mut late = binding.clone();
    late.observed_at = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    db::upsert_native_session_binding(&late).unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_recovery_saved_attachment_unverified"
    );
    db::upsert_native_session_binding(&binding).unwrap();

    let lease = agent::acquire_agent_lifecycle_transition_lease_for_identity(
        &fixture.config.session_id,
        &fixture.config.session_name,
        "codex",
        &fixture.native_id,
        "saved-fixture",
    )
    .unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_recovery_lease_conflict"
    );
    drop(lease);
    db::get_db_conn(|conn| {
        conn.execute("UPDATE agent_spawn_operations SET first_native_session_id='unpublished' WHERE operation_id=?1", [&fixture.request.operation_id])?;
        Ok(())
    }).unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_recovery_competing_disposition"
    );
    db::get_db_conn(|conn| {
        conn.execute("UPDATE agent_spawn_operations SET first_native_session_id=NULL WHERE operation_id=?1", [&fixture.request.operation_id])?;
        conn.execute_batch("CREATE TRIGGER refuse_saved_audit BEFORE INSERT ON agent_spawn_saved_registration_audit BEGIN SELECT RAISE(ABORT, 'fixture'); END")?;
        Ok(())
    }).unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_recovery_storage_unavailable"
    );
    assert_eq!(fixture.attempt_evidence(), evidence);
    assert_eq!(fixture.owner(), owner);
    assert!(agent_spawn::restore_is_excluded(&fixture.config.session_id).unwrap());
    assert!(state.agents.lock().await.is_empty());
}

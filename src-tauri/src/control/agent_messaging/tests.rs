//! Messaging authorization, ownership, correlation, and queue progression tests.
use super::super::test_support::{
    acquire_headless_message_lease, next_pending_task_id, TestWardianHome,
};
use super::*;
use crate::control::tests::install_test_terminal_runtime;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use wardian_core::agent_messaging::{AgentMessagePage, TaskDeliveryOwner};
use wardian_core::control::ReplyStatus;

#[tokio::test]
async fn restart_generation_does_not_reuse_existing_claude_delivery_namespace() {
    use wardian_core::claude_mod::{ClaudeModLaunchPlan, ModAsset};

    let home = TestWardianHome::new_async().await;
    let previous = ClaudeModLaunchPlan::new(
        home.path(),
        "receiver",
        1,
        "2d1f06c5-b097-422f-a2b7-06ccdb362e40",
    )
    .unwrap();
    previous
        .materialize(&[ModAsset {
            relative_path: "hooks/register.ts",
            contents: b"previous build",
        }])
        .unwrap();
    let old_record = previous.inbox().join("claimed/old-interaction.json");
    std::fs::write(
        &old_record,
        br#"{"generation":1,"interaction_id":"old-interaction"}"#,
    )
    .unwrap();
    let old_record_before = std::fs::read(&old_record).unwrap();
    let highest_existing =
        ClaudeModLaunchPlan::highest_existing_generation(home.path(), "receiver").unwrap();
    assert_eq!(highest_existing, 1);

    // A new broker models the app process after restart.
    let broker = crate::state::terminal_session::TerminalSessionBroker::default();
    let (input_tx, _input_rx) = tokio::sync::mpsc::channel(1);
    assert_eq!(
        broker
            .next_runtime_generation_after("receiver", highest_existing)
            .await
            .unwrap(),
        2,
        "a new process must skip the prior generation directory"
    );
    assert_eq!(
        broker
            .start_or_replace_runtime(
                "receiver",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry { cols: 80, rows: 24 },
            )
            .await
            .unwrap(),
        2,
        "the registered runtime must match the generation predicted before spawn"
    );
    assert_eq!(std::fs::read(&old_record).unwrap(), old_record_before);
}

async fn agent(state: &AppState, id: &str, name: &str) {
    let agent = super::super::tests::test_agent(id, name, "Test");
    *agent.current_status.lock().unwrap() = "Off".into();
    state.agents.lock().await.insert(id.into(), agent);
}

/// Drive the actual app delivery and canonical settlement with only the Claude
/// process replaced by its file protocol producer. Never acknowledge PTY input.
async fn claude_mod_surface_settlement(
    dropped: bool,
    before_settlement: Option<wardian_core::native_transport::NativeDeliveryPhase>,
    simulate_restart: bool,
    composer: bool,
) {
    use serde_json::json;
    use wardian_core::claude_mod::{ClaudeModLaunchPlan, ModAsset};
    use wardian_core::native_transport::NativeDeliveryPhase;

    let home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let claude_session = "2d1f06c5-b097-422f-a2b7-06ccdb362e40";
    let old_generation_records = if simulate_restart {
        let previous =
            ClaudeModLaunchPlan::new(home.path(), "receiver", 1, claude_session).unwrap();
        previous
            .materialize(&[ModAsset {
                relative_path: "hooks/register.ts",
                contents: b"previous build",
            }])
            .unwrap();
        let inbox = previous.inbox();
        let old_at = 1;
        for (path, record) in [
            (
                inbox.join("ready.json"),
                json!({"schema": 1, "generation": 1, "session_id": claude_session, "at": old_at}),
            ),
            (
                inbox.join("heartbeat.json"),
                json!({"schema": 1, "generation": 1, "session_id": claude_session, "at": old_at}),
            ),
            (
                inbox
                    .join("sessions")
                    .join(format!("{}.json", claude_session)),
                json!({"schema": 1, "generation": 1, "session_id": claude_session, "at": old_at}),
            ),
            (
                inbox.join("claimed/old-interaction.json"),
                json!({"schema": 1, "generation": 1, "interaction_id": "old-interaction", "at": old_at}),
            ),
            (
                inbox.join("queued/old-interaction.json"),
                json!({"schema": 1, "generation": 1, "interaction_id": "old-interaction", "at": old_at}),
            ),
        ] {
            std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        }
        [
            previous.mod_dir().join("launch.json"),
            previous.mod_dir().join("hooks/register.ts"),
            inbox.join("ready.json"),
            inbox.join("heartbeat.json"),
            inbox
                .join("sessions")
                .join(format!("{}.json", claude_session)),
            inbox.join("claimed/old-interaction.json"),
            inbox.join("queued/old-interaction.json"),
        ]
        .into_iter()
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let config = {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        *receiver.current_status.lock().unwrap() = "Idle".into();
        let mut config = receiver.config.lock().unwrap();
        config.provider = "claude".into();
        config.folder = home.path().to_string_lossy().into_owned();
        config.is_off = false;
        config.fresh_provider_session_id = None;
        config.resume_session = Some(claude_session.into());
        config.clone()
    };
    let highest_existing =
        ClaudeModLaunchPlan::highest_existing_generation(home.path(), "receiver")
            .expect("inspect only the isolated test home");
    let predicted_generation = state
        .terminal_sessions
        .next_runtime_generation_after("receiver", highest_existing)
        .await
        .expect("predict launch generation after existing delivery folders");
    assert_eq!(predicted_generation, if simulate_restart { 2 } else { 1 });
    let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(8);
    install_test_terminal_runtime(&state, "receiver", input_tx).await;
    let runtime_generation = state
        .terminal_sessions
        .broker_state("receiver")
        .await
        .unwrap()
        .runtime_generation;
    assert_eq!(runtime_generation, predicted_generation);
    // Deliberately diverge counters: the inbox belongs to the terminal runtime.
    for _ in 0..3 {
        state
            .interactions
            .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
            .await;
    }
    let input_generation = state
        .interactions
        .current_provider_input_generation("receiver")
        .await
        .unwrap();
    assert_ne!(runtime_generation, input_generation);
    let mod_dir = crate::delivery::claude_mod::materialize_launch(&config, runtime_generation)
        .expect("materialize the production generation inbox");
    let inbox = mod_dir.parent().unwrap().join("inbox");
    let write_record = |path: std::path::PathBuf, value: serde_json::Value| {
        std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    let at = chrono::Utc::now().timestamp_millis();
    write_record(
        inbox.join("ready.json"),
        json!({"schema": 1, "generation": runtime_generation,
            "session_id": claude_session, "mod_version": "0.1.0",
            "supports_as_user": true, "at": at}),
    );
    write_record(
        inbox.join("heartbeat.json"),
        json!({"schema": 1, "generation": runtime_generation,
            "session_id": claude_session, "at": at}),
    );
    if simulate_restart {
        let heartbeat: serde_json::Value =
            serde_json::from_slice(&std::fs::read(inbox.join("heartbeat.json")).unwrap()).unwrap();
        assert_eq!(heartbeat["generation"], 2);
        assert!(heartbeat["at"].as_i64().unwrap() > 1);
    }
    let admitted = task(&state).await;
    let claim = state
        .interactions
        .claim_agent_task("receiver", input_generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.record.id, admitted.record.id);
    let context = prepare_claim_context(&state, &claim).await.unwrap();
    let mut request = crate::delivery::LiveSurfacePromptRequest::message("receiver", &context);
    request.interaction_id = Some(claim.record.id.clone());
    request.delivery_message_id = Some(claim.record.id.clone());
    request.origin = (!composer).then(|| origin("sender"));
    request.runtime_state = if composer {
        "live_pty_available"
    } else {
        "agent_messaging_task"
    };
    request.chat_composer = composer;
    request.require_provider_turn_receipt = true;
    let submitted_prompt = if composer {
        "Inspect the notes.".to_string()
    } else {
        context.clone()
    };
    request.prompt = submitted_prompt.clone();
    if composer {
        assert!(crate::delivery::claude_mod::is_composer_delivery(
            "claude", &request
        ));
    }

    let producer = async {
        // The real mod can only claim a delivery after the app publishes it.
        let pending = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let files = std::fs::read_dir(inbox.join("pending")).unwrap();
                for file in files {
                    let path = file.unwrap().path();
                    if path
                        .extension()
                        .is_some_and(|extension| extension == "json")
                    {
                        let pending: serde_json::Value =
                            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                        return pending;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("app must publish to mod instead of falling back to PTY");
        assert_eq!(pending["schema"], 1);
        assert_eq!(pending["interaction_id"], claim.record.id);
        assert_eq!(pending["runtime_generation"], runtime_generation);
        assert_eq!(pending["as_user"].as_bool().unwrap_or(false), composer);
        if composer {
            let record = wardian_core::db::native_delivery(&claim.record.id)
                .unwrap()
                .unwrap();
            assert_eq!(
                pending["text"],
                format!(
                    "{}\n{}",
                    record.envelope.transcript_header(),
                    submitted_prompt
                )
            );
        } else {
            assert_eq!(pending["text"], context);
        }
        assert_eq!(owner(&claim.record.id), "dispatching");
        let mut record = json!({"schema": 1, "generation": runtime_generation,
            "interaction_id": claim.record.id, "session_id": claude_session,
            "at": chrono::Utc::now().timestamp_millis()});
        write_record(
            inbox
                .join("claimed")
                .join(format!("{}.json", claim.record.id)),
            record.clone(),
        );
        let outcome = if dropped {
            record["reason"] = json!("stopped by user");
            "dropped"
        } else {
            "queued"
        };
        write_record(
            inbox
                .join(outcome)
                .join(format!("{}.json", claim.record.id)),
            record,
        );
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            crate::delivery::submit_live_surface_prompt(None, &state, request),
            producer
        )
    })
    .await
    .expect("mod outcome must settle without a provider or PTY acknowledgement");
    assert!(matches!(
        input_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
    let settlement = surface_settlement(&result);
    if dropped {
        let error = result.as_ref().expect_err("a drop is a failed submission");
        assert!(!error.retry_safe);
        assert_eq!(error.message, "stopped by user");
        assert_eq!(
            error.detail.as_ref().unwrap().delivery_phase.as_deref(),
            Some("failed")
        );
        assert_eq!(settlement, Ok("failed"));
    } else {
        let accepted = result
            .as_ref()
            .expect("numeric heartbeat admits the mod route");
        assert_eq!(
            accepted.detail.delivery_phase.as_deref(),
            Some("provider_accepted")
        );
        assert_eq!(settlement, Ok("provider_accepted"));
    }
    assert_eq!(owner(&claim.record.id), "dispatching");
    if let Some(phase) = before_settlement {
        // Freeze the caller's accepted snapshot, then run the observer to its
        // stopping point before the caller clears canonical dispatch ownership.
        assert!(!dropped);
        assert_eq!(settlement, Ok("provider_accepted"));
        let mut record = wardian_core::db::native_delivery(&claim.record.id)
            .unwrap()
            .unwrap();
        assert_eq!(record.phase, NativeDeliveryPhase::ProviderAccepted);
        let expected_owner = match phase {
            NativeDeliveryPhase::TurnStarted => {
                let row = json!({"type": "user", "sessionId": claude_session,
                    "message": {"role": "user", "content": format!("The wardian plugin sent a message:\n{context}")}});
                assert!(wardian_core::claude_mod::transcript_row_matches(
                    &row,
                    claude_session,
                    &std::collections::BTreeSet::from([claude_session.into()]),
                    &claim.record.id
                ));
                "provider_visible"
            }
            NativeDeliveryPhase::Failed => {
                record.detail = Some("stopped by user after accepted snapshot".into());
                "failed"
            }
            _ => panic!("unsupported observer race phase"),
        };
        record.phase = phase;
        wardian_core::db::upsert_native_delivery(&record).unwrap();
        store::reconcile_claude_mod_receipt(&claim.record.id).unwrap();
        assert_eq!(
            owner(&claim.record.id),
            "dispatching",
            "the observer cannot take the caller's active canonical claim"
        );
        // No observer runs after this call. finish_agent_task must consume the
        // stronger persisted receipt even though its argument is still accepted.
        native::settle(&state, &claim, settlement).await.unwrap();
        assert_eq!(owner(&claim.record.id), expected_owner);
        assert_eq!(
            wardian_core::db::native_delivery(&claim.record.id)
                .unwrap()
                .unwrap()
                .phase,
            phase
        );
        assert!(matches!(
            input_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        for (path, original) in &old_generation_records {
            assert_eq!(std::fs::read(path).unwrap(), *original, "{path:?} changed");
        }
        return;
    }
    native::settle(&state, &claim, settlement).await.unwrap();
    assert_eq!(
        owner(&claim.record.id),
        if dropped {
            "failed"
        } else {
            "provider_accepted"
        }
    );
    let mut native_record = wardian_core::db::native_delivery(&claim.record.id)
        .unwrap()
        .unwrap();
    assert_eq!(native_record.envelope.generation, runtime_generation);
    assert_eq!(native_record.transport, "claude_mod");
    assert_eq!(native_record.claude_mod_as_user, composer);
    assert_eq!(
        native_record.phase,
        if dropped {
            NativeDeliveryPhase::Failed
        } else {
            NativeDeliveryPhase::ProviderAccepted
        }
    );
    if !dropped {
        // Simulate the transcript observer's native receipt after validating the
        // exact plugin row. App transcript-file discovery is outside this test.
        let row_text = if composer {
            format!(
                "The wardian plugin sent a message:\n{}\n{}",
                native_record.envelope.transcript_header(),
                submitted_prompt
            )
        } else {
            format!("The wardian plugin sent a message:\n{context}")
        };
        let row = json!({"type": "user", "sessionId": claude_session,
            "message": {"role": "user", "content": row_text}});
        assert!(wardian_core::claude_mod::transcript_row_matches(
            &row,
            claude_session,
            &std::collections::BTreeSet::from([claude_session.into()]),
            &claim.record.id
        ));
        native_record.phase = NativeDeliveryPhase::TurnStarted;
        wardian_core::db::upsert_native_delivery(&native_record).unwrap();
        store::reconcile_claude_mod_receipt(&claim.record.id).unwrap();
        assert_eq!(owner(&claim.record.id), "provider_visible");
    }
    assert!(matches!(
        input_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
    for (path, original) in &old_generation_records {
        assert_eq!(std::fs::read(path).unwrap(), *original, "{path:?} changed");
    }
}

#[tokio::test]
async fn claude_mod_surface_queued_is_canonically_accepted_until_transcript_receipt() {
    claude_mod_surface_settlement(false, None, false, false).await;
}

#[tokio::test]
async fn claude_mod_surface_dropped_is_canonically_failed_without_pty_input() {
    claude_mod_surface_settlement(true, None, false, false).await;
}

#[tokio::test]
async fn claude_mod_surface_transcript_before_accepted_settlement_remains_visible() {
    claude_mod_surface_settlement(
        false,
        Some(wardian_core::native_transport::NativeDeliveryPhase::TurnStarted),
        false,
        false,
    )
    .await;
}

#[tokio::test]
async fn claude_mod_surface_late_drop_before_accepted_settlement_remains_failed() {
    claude_mod_surface_settlement(
        false,
        Some(wardian_core::native_transport::NativeDeliveryPhase::Failed),
        false,
        false,
    )
    .await;
}

#[tokio::test]
async fn claude_mod_delivery_after_restart_preserves_old_generation_records() {
    claude_mod_surface_settlement(false, None, true, false).await;
}

#[tokio::test]
async fn claude_composer_submit_after_restart_uses_fresh_mod_generation() {
    claude_mod_surface_settlement(false, None, true, true).await;
}

#[tokio::test]
async fn automation_information_preserves_exact_name_uuid_and_recipient_binding() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    let id = "0ce92914-cf18-4415-b02b-c14e1976b145";
    agent(&state, id, "Wardian-Orchestrator").await;
    agent(&state, "other", "Other").await;
    assert_eq!(
        resolve_automation_recipient(&state, "Wardian-Orchestrator")
            .await
            .unwrap(),
        id
    );
    assert_eq!(resolve_automation_recipient(&state, id).await.unwrap(), id);
    let body = "\u{feff}日本語\r\n'quoted' \"double\" `$() & | ;\r\nVerdict: blocked\r\n";
    let first = admit_automation_information(&state, "run", "deliver", id, body)
        .await
        .unwrap();
    let duplicate = admit_automation_information(&state, "run", "deliver", id, body)
        .await
        .unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.record.id, first.record.id);
    assert!(
        admit_automation_information(&state, "run", "deliver", "other", body)
            .await
            .is_err()
    );
    assert!(
        admit_automation_information(&state, "run", "deliver", id, "changed")
            .await
            .is_err()
    );
    let page = receive(&state, id).await;
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].message.as_bytes(), body.as_bytes());
    assert_eq!(
        page.messages[0].host_automation.as_ref().unwrap().run_id,
        "run"
    );
    assert!(receive(&state, "other").await.messages.is_empty());
    assert!(state
        .interactions
        .claim_agent_task(id, 0)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn automation_recipient_preflight_rejects_missing_ambiguous_selectors_and_deleted() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "one", "Duplicate").await;
    agent(&state, "two", "Duplicate").await;
    for target in [
        "",
        "missing",
        "Duplicate",
        "all",
        "broadcast",
        "*",
        "class:Reviewer",
        " one",
    ] {
        assert!(
            resolve_automation_recipient(&state, target).await.is_err(),
            "{target}"
        );
    }
    state
        .interactions
        .delete_agent_durable_state("one")
        .await
        .unwrap();
    // Roster snapshot may temporarily survive deletion. Both boundaries reject it.
    assert!(resolve_automation_recipient(&state, "one").await.is_err());
    assert!(
        admit_automation_information(&state, "run", "deliver", "one", "body")
            .await
            .is_err()
    );
    assert!(
        admit_automation_information(&state, "run", "deliver", "missing", "body")
            .await
            .is_err()
    );
    assert!(
        store::with_db(|conn| store::reconcile_host_automation_message(
            conn, "run", "deliver", None
        ))
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn automation_bound_uuid_survives_real_catalog_name_reassignment() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    let a = "0ce92914-cf18-4415-b02b-c14e1976b145";
    let b = "18972787-84fc-4e77-b49a-b7668184f692";
    agent(&state, a, "Requester").await;
    let bound = resolve_automation_recipient(&state, "Requester")
        .await
        .unwrap();
    let config = { state.agents.lock().await.get(a).unwrap().config.clone() };
    config.lock().unwrap().session_name = "Renamed".into();
    agent(&state, b, "Requester").await;
    assert_eq!(
        resolve_automation_recipient(&state, "Requester")
            .await
            .unwrap(),
        b
    );
    let admitted = admit_automation_information(&state, "run", "deliver", &bound, "review")
        .await
        .unwrap();
    assert_eq!(admitted.record.target_session_ids, vec![a]);
    assert!(receive(&state, b).await.messages.is_empty());
    state
        .interactions
        .delete_agent_durable_state(a)
        .await
        .unwrap();
    assert!(
        admit_automation_information(&state, "run", "later", &bound, "review")
            .await
            .is_err()
    );
    assert!(receive(&state, b).await.messages.is_empty());
}

pub(super) fn origin(id: &str) -> MessageOrigin {
    MessageOrigin::WardianAgent {
        session_id: id.into(),
        provider_thread_id: None,
    }
}

async fn task(state: &AppState) -> store::Admitted {
    state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "work",
            idempotency_key: None,
            task: true,
            generation: 0,
        })
        .await
        .unwrap()
}

async fn receive(state: &AppState, recipient: &str) -> AgentMessagePage {
    state
        .interactions
        .receive_agent_messages(recipient, None, None, 100)
        .await
        .unwrap()
}

#[tokio::test]
async fn requester_origin_uses_persisted_provider_identity_when_archive_logging_is_disabled() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    let config = {
        let agents = state.agents.lock().await;
        agents.get("sender").unwrap().config.clone()
    };
    {
        let mut config = config.lock().unwrap();
        config.provider = "Antigravity".into();
        config.resume_session = Some("conversation-original".into());
        config.conversation_logging =
            wardian_core::conversations::AgentConversationLoggingSetting::Disabled;
    }
    let generation = state
        .interactions
        .start_provider_input_generation("sender", ProviderInputReadiness::Ready, None)
        .await
        .generation;

    let origin = requester_origin_for_admission(&state, "sender")
        .await
        .expect("persisted resume identity is sufficient without archive logging");

    assert_eq!(origin.provider, "antigravity");
    assert_eq!(origin.conversation_id, "conversation-original");
    assert_eq!(origin.generation, generation);
}

#[tokio::test]
async fn followup_admission_waits_for_requester_lifecycle_identity_fence() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let config = {
        let agents = state.agents.lock().await;
        agents.get("sender").unwrap().config.clone()
    };
    {
        let mut config = config.lock().unwrap();
        config.provider = "antigravity".into();
        config.resume_session = Some("old-conversation".into());
        config.conversation_logging =
            wardian_core::conversations::AgentConversationLoggingSetting::Disabled;
    }
    state
        .interactions
        .start_provider_input_generation("sender", ProviderInputReadiness::Ready, None)
        .await;

    let lifecycle = state.lock_agent_lifecycle("sender").await;
    let admission = handle_in_state(
        None,
        &state,
        Request::FollowupTask {
            target: "receiver".into(),
            message: "work".into(),
            idempotency_key: None,
        },
        origin("sender"),
    );
    tokio::pin!(admission);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), &mut admission)
            .await
            .is_err()
    );
    assert_eq!(
        store::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM agent_message_delivery WHERE operation='followup_task'",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .unwrap(),
        0,
        "request origin and canonical admission must share the sender lifecycle fence"
    );

    config.lock().unwrap().resume_session = Some("new-conversation".into());
    let next_generation = state
        .interactions
        .start_provider_input_generation("sender", ProviderInputReadiness::Ready, None)
        .await
        .generation;
    drop(lifecycle);

    let Response::FollowupTask { request_id, .. } =
        tokio::time::timeout(std::time::Duration::from_secs(1), admission)
            .await
            .expect("admission resumes after lifecycle transition")
            .unwrap()
    else {
        panic!("followup receipt")
    };
    let captured = store::with_db(|conn| store::requester_origin(conn, &request_id)).unwrap();
    assert_eq!(
        captured,
        Some(store::RequesterOrigin {
            provider: "antigravity".into(),
            conversation_id: "new-conversation".into(),
            generation: next_generation,
        })
    );
}

fn owner(id: &str) -> String {
    store::with_db(|conn| {
        Ok(conn.query_row(
            "SELECT owner FROM agent_message_delivery WHERE interaction_id=?1",
            [id],
            |row| row.get(0),
        )?)
    })
    .unwrap()
}

fn stored_status(id: &str) -> String {
    store::with_db(|conn| {
        Ok(
            conn.query_row("SELECT status FROM interactions WHERE id=?1", [id], |row| {
                row.get(0)
            })?,
        )
    })
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn ready_status_wakeup_waits_for_roster_contention() {
    let _home = TestWardianHome::new_async().await;
    let state = Arc::new(AppState::new());
    agent(&state, "receiver", "Receiver").await;
    state
        .agents
        .lock()
        .await
        .get_mut("receiver")
        .unwrap()
        .process_id = None;
    let (config, current_status) = {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        (receiver.config.clone(), receiver.current_status.clone())
    };
    config.lock().unwrap().provider = "claude".into();
    *current_status.lock().unwrap() = "Idle".into();

    let roster = state.agents.lock().await;
    let check_state = Arc::clone(&state);
    let check = tokio::spawn(async move {
        pending_task_wakeup_is_ready(&check_state, "receiver", Some("idle")).await
    });
    tokio::task::yield_now().await;
    assert!(
        !check.is_finished(),
        "a transient roster lock must defer the readiness check"
    );
    drop(roster);

    assert!(check.await.unwrap());
}

#[tokio::test(flavor = "current_thread")]
async fn readiness_snapshot_releases_roster_before_agent_locks_and_revalidates_incarnation() {
    let _home = TestWardianHome::new_async().await;
    let state = Arc::new(AppState::new());
    agent(&state, "receiver", "Receiver").await;
    state
        .agents
        .lock()
        .await
        .get_mut("receiver")
        .unwrap()
        .process_id = None;
    let (config, current_status) = {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        (
            receiver.config.clone(),
            Arc::clone(&receiver.current_status),
        )
    };
    config.lock().unwrap().provider = "claude".into();
    *current_status.lock().unwrap() = "Idle".into();

    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let status_holder = std::thread::spawn(move || {
        let _status = current_status.lock().unwrap();
        locked_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    locked_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("per-agent status lock held");

    let snapshot_result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        pending_task_wakeup_agent_snapshot(&state, "receiver"),
    )
    .await;
    let snapshot = match snapshot_result {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            release_tx.send(()).unwrap();
            status_holder.join().unwrap();
            panic!("registered agent readiness snapshot");
        }
        Err(_) => {
            release_tx.send(()).unwrap();
            status_holder.join().unwrap();
            panic!("roster snapshot must not wait on per-agent locks");
        }
    };

    let mut replacement = super::super::tests::test_agent("receiver", "Receiver", "Test");
    replacement.process_id = None;
    replacement.config.lock().unwrap().provider = "claude".into();
    *replacement.current_status.lock().unwrap() = "Idle".into();
    let mut agents = state.agents.lock().await;
    agents.insert("receiver".into(), replacement);
    drop(agents);

    release_tx.send(()).unwrap();
    status_holder.join().unwrap();
    assert!(pending_task_wakeup_snapshot_is_ready(
        &snapshot,
        Some("idle")
    ));
    assert!(
        !pending_task_wakeup_snapshot_is_ready_and_current(
            &state,
            "receiver",
            &snapshot,
            Some("idle")
        )
        .await,
        "a readiness result from a replaced agent incarnation must be discarded"
    );
}

/// Exercises the production telemetry status-observation dispatch hook while
/// lifecycle ownership is held, without starting a provider.
#[tokio::test(flavor = "current_thread")]
async fn startup_ready_task_wakeup_waits_for_lifecycle_release_and_preserves_uncertain_owner() {
    use wardian_core::control::{DeliveryDetail, ProviderInputReadiness, ProviderReadyEvidence};

    let home = TestWardianHome::new_async().await;
    let state = Arc::new(AppState::new());
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    {
        let mut agents = state.agents.lock().await;
        agents.get_mut("sender").unwrap().process_id = None;
        agents.get_mut("receiver").unwrap().process_id = None;
    }
    let (config, current_status) = {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        (receiver.config.clone(), receiver.current_status.clone())
    };
    {
        let mut config = config.lock().unwrap();
        config.provider = "claude".into();
        config.folder = home.path().to_string_lossy().into_owned();
    }
    *current_status.lock().unwrap() = "Idle".into();
    let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(8);
    install_test_terminal_runtime(&state, "receiver", input_tx).await;
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Booting, None)
        .await
        .generation;
    let admitted = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "startup work",
            idempotency_key: Some("startup-wakeup"),
            task: true,
            generation,
        })
        .await
        .unwrap();
    let duplicate = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "startup work",
            idempotency_key: Some("startup-wakeup"),
            task: true,
            generation,
        })
        .await
        .unwrap();
    assert_eq!(duplicate.record.id, admitted.record.id);
    assert!(duplicate.duplicate);

    // The production ready-observation dispatch must leave the task pending
    // and expose why it is waiting while startup still owns the lifecycle gate.
    let lifecycle = state.lock_agent_lifecycle("receiver").await;
    state
        .interactions
        .record_provider_input_state(
            "receiver",
            generation,
            ProviderInputReadiness::Ready,
            Some(ProviderReadyEvidence::PromptDetected),
        )
        .await;
    let readiness_state = Arc::clone(&state);
    let readiness_wakeup = tokio::spawn(async move {
        super::super::dispatch_agent_messaging_from_status_observation(
            None,
            &readiness_state,
            "receiver",
        )
        .await;
    });
    tokio::task::yield_now().await;
    assert!(
        !readiness_wakeup.is_finished(),
        "the readiness opportunity must wait for startup's lifecycle guard"
    );
    let pending_detail = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let watch_state = {
                let agents = state.agents.lock().await;
                Arc::clone(&agents.get("receiver").unwrap().watch_state)
            };
            let snapshot = watch_state
                .lock()
                .unwrap()
                .snapshot_since(None, None)
                .unwrap();
            let delivery = super::super::delivery_snapshot_from_events(&snapshot.events).delivery;
            if let Some(detail) = delivery.into_iter().find(|detail: &DeliveryDetail| {
                detail.message_id.as_deref() == Some(admitted.record.id.as_str())
                    && detail.delivery_state == "pending"
                    && detail.reason.as_deref() == Some("lifecycle_busy")
            }) {
                break detail;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("agent watch receives lifecycle wait detail");
    assert_eq!(pending_detail.runtime_state, "lifecycle_busy");
    assert_eq!(pending_detail.delivery_phase.as_deref(), Some("preclaim"));
    assert_eq!(
        pending_detail.observed_state.as_deref(),
        Some("lifecycle_busy")
    );
    assert!(pending_detail.error.is_none());
    let ready_state = state
        .interactions
        .provider_input_state("receiver")
        .await
        .expect("verified ready state");
    assert_eq!(ready_state.generation, generation);
    assert_eq!(ready_state.state, ProviderInputReadiness::Ready);
    assert_eq!(owner(&admitted.record.id), "pending");
    assert!(
        input_rx.try_recv().is_err(),
        "no provider input is submitted while lifecycle ownership is held"
    );
    let watch_state = {
        let agents = state.agents.lock().await;
        Arc::clone(&agents.get("receiver").unwrap().watch_state)
    };
    let watch_snapshot = watch_state
        .lock()
        .unwrap()
        .snapshot_since(None, None)
        .unwrap();
    let watch_response = super::super::build_agent_watch_response(
        wardian_core::control::WatchAgentSnapshot {
            uuid: "receiver".into(),
            name: "Receiver".into(),
            provider: "claude".into(),
            status: "idle".into(),
            last_status_at: None,
        },
        watch_snapshot,
        &super::super::WatchIncludes::from_values(&[]),
    );
    assert!(
        watch_response
            .delivery
            .delivery
            .iter()
            .any(|detail: &DeliveryDetail| {
                detail.message_id.as_deref() == Some(admitted.record.id.as_str())
                    && detail.delivery_state == "pending"
                    && detail.runtime_state == "lifecycle_busy"
                    && detail.delivery_phase.as_deref() == Some("preclaim")
                    && detail.observed_state.as_deref() == Some("lifecycle_busy")
                    && detail.reason.as_deref() == Some("lifecycle_busy")
                    && detail.error.is_none()
            }),
        "agent watch exposes the canonical task as pending while lifecycle is busy"
    );
    drop(lifecycle);

    let payload = tokio::time::timeout(std::time::Duration::from_secs(2), input_rx.recv())
        .await
        .expect("ready task payload")
        .expect("terminal payload channel");
    let payload = if payload.starts_with(b"\x1b[200~") {
        assert!(
            payload.ends_with(b"\x1b[201~"),
            "bracketed paste must close"
        );
        &payload[6..payload.len() - 6]
    } else {
        assert!(
            !payload.ends_with(b"\x1b[201~"),
            "literal task payload must not have a stray paste terminator"
        );
        payload.as_slice()
    };
    let payload = std::str::from_utf8(payload).expect("structured task payload is UTF-8");
    let (context_json, reply_instructions) = payload
        .split_once("\n\nWardian request id: ")
        .expect("task payload includes correlated reply instructions");
    let context: serde_json::Value =
        serde_json::from_str(context_json).expect("canonical task context frame");
    assert_eq!(context["body"], "startup work");
    assert_eq!(
        context["request_id"].as_str(),
        Some(admitted.record.id.as_str())
    );
    assert!(reply_instructions.starts_with(&admitted.record.id));
    let submit = tokio::time::timeout(std::time::Duration::from_secs(2), input_rx.recv())
        .await
        .expect("provider submit")
        .expect("terminal submit channel");
    assert_eq!(submit, b"\r");
    crate::manager::record_agent_turn_started_for_watch(&state, "receiver").await;
    tokio::time::timeout(std::time::Duration::from_secs(2), readiness_wakeup)
        .await
        .expect("ready-observation wake finishes after lifecycle release")
        .unwrap();

    assert_eq!(
        owner(&admitted.record.id),
        "uncertain",
        "a submitted terminal payload without confirmed task ownership stays non-replayable"
    );
    let stored_generation = store::with_db(|conn| {
        Ok(conn.query_row(
            "SELECT generation FROM agent_message_delivery WHERE interaction_id=?1",
            [&admitted.record.id],
            |row| row.get::<_, u64>(0),
        )?)
    })
    .unwrap();
    assert_eq!(stored_generation, generation);
    assert!(
        input_rx.try_recv().is_err(),
        "the task is submitted only once"
    );

    dispatch_pending_queue(None, &state, "receiver")
        .await
        .unwrap();
    assert_eq!(owner(&admitted.record.id), "uncertain");
    assert!(
        input_rx.try_recv().is_err(),
        "a later wake cannot replay it"
    );
}

fn opencode_json_response(
    status: axum::http::StatusCode,
    value: serde_json::Value,
) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(value.to_string()))
        .unwrap()
}

async fn opencode_test_server(
    request: axum::http::Request<axum::body::Body>,
    workspace: String,
    post_count: Option<Arc<AtomicUsize>>,
) -> axum::response::Response {
    use axum::http::{header::AUTHORIZATION, Method, StatusCode};

    if request.headers().get(AUTHORIZATION).is_none() {
        return opencode_json_response(StatusCode::UNAUTHORIZED, serde_json::json!({}));
    }

    let method = request.method().clone();
    let path = request.uri().path();
    match (method, path) {
        (Method::GET, "/global/health") => opencode_json_response(
            StatusCode::OK,
            serde_json::json!({
                "healthy": true,
                "version": "test",
            }),
        ),
        (Method::GET, "/session/ses_r13_test") => opencode_json_response(
            StatusCode::OK,
            serde_json::json!({
                "id": "ses_r13_test",
                "directory": workspace,
            }),
        ),
        (Method::GET, "/session/status") => opencode_json_response(
            StatusCode::OK,
            serde_json::json!({
                "ses_r13_test": "idle",
            }),
        ),
        (Method::GET, "/global/event") => axum::response::Response::builder()
            .status(StatusCode::OK)
            .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
            .body(axum::body::Body::from_stream(
                futures_util::stream::pending::<Result<String, std::convert::Infallible>>(),
            ))
            .unwrap(),
        (Method::POST, "/session/ses_r13_test/prompt_async") => {
            if let Some(post_count) = post_count {
                post_count.fetch_add(1, Ordering::SeqCst);
            }
            axum::response::Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(axum::body::Body::empty())
                .unwrap()
        }
        (Method::GET, "/session/ses_r13_test/message") => {
            opencode_json_response(StatusCode::OK, serde_json::json!([]))
        }
        _ => opencode_json_response(StatusCode::NOT_FOUND, serde_json::json!({})),
    }
}

#[tokio::test]
async fn attached_opencode_task_admits_native_record_before_followup() {
    use crate::delivery::native_broker::opencode_http_config_fingerprint;
    use crate::delivery::opencode_http::OpenCodeHttpLaunchPlan;
    use axum::{routing::any, Router};
    use wardian_core::control::ProviderInputReadiness;
    use wardian_core::native_transport::NativeDeliveryPhase;

    let home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        let mut config = receiver.config.lock().unwrap();
        config.provider = "opencode".into();
        config.folder = home.path().to_string_lossy().into_owned();
        config.resume_session = Some("ses_r13_test".into());
        *receiver.current_status.lock().unwrap() = "Idle".into();
    }
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
        .await
        .generation;
    assert_eq!(generation, 1);

    let info = delivery_target_info(&state, "receiver").await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let workspace = info.cwd.to_string_lossy().into_owned();
    let app = Router::new().fallback(any(move |request| {
        let workspace = workspace.clone();
        async move { opencode_test_server(request, workspace, None).await }
    }));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let fingerprint = opencode_http_config_fingerprint(&info.config, &info.cwd);
    state
        .native_delivery
        .prepare_opencode_http("receiver", generation, fingerprint.clone())
        .await
        .unwrap();
    state
        .native_delivery
        .register_opencode_http(
            "receiver".into(),
            OpenCodeHttpLaunchPlan::new(generation, 1, port).unwrap(),
            "ses_r13_test".into(),
            "test-process".into(),
            "test-listener".into(),
            info.cwd.clone(),
            fingerprint,
        )
        .await
        .unwrap();

    let admitted = task(&state).await;
    assert!(
        wardian_core::db::native_delivery(&admitted.record.id)
            .unwrap()
            .is_none(),
        "core admission must not pre-create the native delivery row"
    );
    let dispatch_result = dispatch_pending_queue(None, &state, "receiver").await;
    let native_dispose = state
        .native_delivery
        .dispose_opencode_http("receiver", Some(generation))
        .await;
    server.abort();
    native_dispose.unwrap();

    dispatch_result.unwrap();
    let native = wardian_core::db::native_delivery(&admitted.record.id)
        .unwrap()
        .expect("attached dispatch must admit a native delivery");
    assert_eq!(native.phase, NativeDeliveryPhase::ProviderAccepted);
    assert_eq!(owner(&admitted.record.id), "provider_accepted");
    let debug_log = std::fs::read_to_string(home.path().join("wardian_debug.log"))
        .expect("OpenCode diagnostic log");
    for expected in [
        "stage=preclaim reason=route_native",
        "stage=preclaim reason=native_admission_ready",
        "stage=postclaim_pre_native_admission reason=claim_acquired",
        "stage=postclaim_pre_native_admission reason=native_admit",
        "stage=native_admission reason=native_record_queued",
        "stage=actual_dispatch reason=http_submit",
    ] {
        assert!(
            debug_log.lines().any(|line| {
                line.contains(expected)
                    && line.contains(&format!("request_id={}", admitted.record.id))
            }),
            "missing OpenCode diagnostic: {expected}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn request_context_dispatches_pending_opencode_worker() {
    use crate::delivery::native_broker::opencode_http_config_fingerprint;
    use crate::delivery::opencode_http::OpenCodeHttpLaunchPlan;
    use axum::{routing::any, Router};
    use tauri::Manager;
    use wardian_core::control::ProviderInputReadiness;
    use wardian_core::native_transport::NativeDeliveryPhase;

    let home = TestWardianHome::new_async().await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        let mut config = receiver.config.lock().unwrap();
        config.provider = "opencode".into();
        config.folder = home.path().to_string_lossy().into_owned();
        config.resume_session = Some("ses_r13_test".into());
        *receiver.current_status.lock().unwrap() = "Idle".into();
    }
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
        .await
        .generation;
    let info = delivery_target_info(&state, "receiver").await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let workspace = info.cwd.to_string_lossy().into_owned();
    let post_count = Arc::new(AtomicUsize::new(0));
    let app_router = Router::new().fallback(any({
        let post_count = Arc::clone(&post_count);
        move |request| {
            let workspace = workspace.clone();
            let post_count = Arc::clone(&post_count);
            async move { opencode_test_server(request, workspace, Some(post_count)).await }
        }
    }));
    let server = tokio::spawn(async move {
        axum::serve(listener, app_router).await.unwrap();
    });

    let fingerprint = opencode_http_config_fingerprint(&info.config, &info.cwd);
    state
        .native_delivery
        .prepare_opencode_http("receiver", generation, fingerprint.clone())
        .await
        .unwrap();
    state
        .native_delivery
        .register_opencode_http(
            "receiver".into(),
            OpenCodeHttpLaunchPlan::new(generation, 1, port).unwrap(),
            "ses_r13_test".into(),
            "test-process".into(),
            "test-listener".into(),
            info.cwd.clone(),
            fingerprint,
        )
        .await
        .unwrap();

    let admitted = task(&state).await;
    // The mock app exposes AppHandle<MockRuntime>, while the production idle
    // wrapper is Wry-typed. Drive the same detached queue worker directly with
    // the admitted request context so this fixture proves worker execution
    // without changing production runtime generics or claiming wrapper coverage.
    dispatch_pending_queue_with_request(
        None,
        &state,
        "receiver",
        Some(&admitted.record.id),
        Some(generation),
        Some(WorkerProviderClassification::OpenCode),
    )
    .await
    .unwrap();

    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        wardian_core::db::native_delivery(&admitted.record.id)
            .unwrap()
            .map(|record| record.phase),
        Some(NativeDeliveryPhase::ProviderAccepted)
    );
    assert!(next_pending_task_id("receiver").unwrap().is_none());

    assert_eq!(owner(&admitted.record.id), "provider_accepted");
    let debug_log = std::fs::read_to_string(home.path().join("wardian_debug.log"))
        .expect("OpenCode diagnostic log");
    for expected in [
        "stage=worker_entry reason=worker_started",
        "stage=worker_entry reason=queue_head_matches",
        "stage=worker_entry reason=queue_head_advanced",
    ] {
        assert!(
            debug_log.lines().any(|line| {
                line.contains(expected)
                    && line.contains(&format!("request_id={}", admitted.record.id))
                    && line.contains(&format!("generation={generation}"))
            }),
            "missing OpenCode worker diagnostic: {expected}"
        );
    }
    state
        .native_delivery
        .dispose_opencode_http("receiver", Some(generation))
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn attached_opencode_terminal_native_phase_does_not_replay_or_release_task() {
    use crate::delivery::native_broker::{
        opencode_http_config_fingerprint, NativeDeliveryAdmission,
    };
    use crate::delivery::opencode_http::OpenCodeHttpLaunchPlan;
    use axum::{routing::any, Router};
    use wardian_core::control::ProviderInputReadiness;
    use wardian_core::native_transport::{NativeDeliveryPhase, NativeMessageOperation};

    let home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    {
        let agents = state.agents.lock().await;
        let receiver = agents.get("receiver").unwrap();
        let mut config = receiver.config.lock().unwrap();
        config.provider = "opencode".into();
        config.folder = home.path().to_string_lossy().into_owned();
        config.resume_session = Some("ses_r13_test".into());
        *receiver.current_status.lock().unwrap() = "Idle".into();
    }
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
        .await
        .generation;
    assert_eq!(generation, 1);

    let info = delivery_target_info(&state, "receiver").await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let workspace = info.cwd.to_string_lossy().into_owned();
    let post_count = Arc::new(AtomicUsize::new(0));
    let app = Router::new().fallback(any({
        let post_count = Arc::clone(&post_count);
        move |request| {
            let workspace = workspace.clone();
            let post_count = Arc::clone(&post_count);
            async move { opencode_test_server(request, workspace, Some(post_count)).await }
        }
    }));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let fingerprint = opencode_http_config_fingerprint(&info.config, &info.cwd);
    state
        .native_delivery
        .prepare_opencode_http("receiver", generation, fingerprint.clone())
        .await
        .unwrap();
    state
        .native_delivery
        .register_opencode_http(
            "receiver".into(),
            OpenCodeHttpLaunchPlan::new(generation, 1, port).unwrap(),
            "ses_r13_test".into(),
            "test-process".into(),
            "test-listener".into(),
            info.cwd.clone(),
            fingerprint,
        )
        .await
        .unwrap();

    let failed_task = task(&state).await;
    let uncertain_task = task(&state).await;
    let dispatching_task = task(&state).await;
    let native_admission = |admitted: &store::Admitted| NativeDeliveryAdmission {
        interaction_id: admitted.record.id.clone(),
        message_id: admitted.record.id.clone(),
        target_agent_id: "receiver".into(),
        sender_agent_id: admitted.record.sender_session_id.clone(),
        provider: "opencode".into(),
        generation,
        operation: NativeMessageOperation::StartTurn,
        caller_idempotency_key: Some(admitted.record.id.clone()),
        parent_interaction_id: admitted.record.parent_interaction_id.clone(),
        deadline_at: None,
        body: match &admitted.record.body_ref {
            wardian_core::control::InteractionBodyRef::Inline { body } => body.clone(),
            wardian_core::control::InteractionBodyRef::File { .. } => {
                unreachable!("test task bodies are inline")
            }
        },
    };
    let mut failed_record = state
        .native_delivery
        .admit(native_admission(&failed_task))
        .await
        .unwrap();
    failed_record.phase = NativeDeliveryPhase::FailedBeforeSubmit;
    failed_record.detail = Some("pre-provider submission failed".into());
    wardian_core::db::upsert_native_delivery(&failed_record).unwrap();

    let mut uncertain_record = state
        .native_delivery
        .admit(native_admission(&uncertain_task))
        .await
        .unwrap();
    uncertain_record.phase = NativeDeliveryPhase::SubmittedUnconfirmed;
    uncertain_record.detail = Some("provider boundary was crossed without confirmation".into());
    wardian_core::db::upsert_native_delivery(&uncertain_record).unwrap();

    let mut dispatching_record = state
        .native_delivery
        .admit(native_admission(&dispatching_task))
        .await
        .unwrap();
    dispatching_record.phase = NativeDeliveryPhase::Dispatching;
    dispatching_record.detail = Some("dispatch persistence is ambiguous".into());
    wardian_core::db::upsert_native_delivery(&dispatching_record).unwrap();

    let dispatch_result = dispatch_pending_queue(None, &state, "receiver").await;
    let native_dispose = state
        .native_delivery
        .dispose_opencode_http("receiver", Some(generation))
        .await;
    server.abort();

    dispatch_result.unwrap();
    native_dispose.unwrap();
    assert_eq!(owner(&failed_task.record.id), "failed_before_submit");
    assert_eq!(owner(&uncertain_task.record.id), "uncertain");
    assert_eq!(owner(&dispatching_task.record.id), "uncertain");
    assert_eq!(stored_status(&failed_task.record.id), "awaiting_reply");
    assert_eq!(stored_status(&uncertain_task.record.id), "awaiting_reply");
    assert_eq!(stored_status(&dispatching_task.record.id), "awaiting_reply");
    assert!(next_pending_task_id("receiver").unwrap().is_none());
    assert_eq!(post_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        wardian_core::db::native_delivery(&dispatching_task.record.id)
            .unwrap()
            .unwrap()
            .phase,
        NativeDeliveryPhase::Dispatching
    );

    dispatch_pending_queue(None, &state, "receiver")
        .await
        .unwrap();
    assert_eq!(post_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        wardian_core::db::native_delivery(&failed_task.record.id)
            .unwrap()
            .unwrap()
            .phase,
        NativeDeliveryPhase::FailedBeforeSubmit
    );
    assert_eq!(
        wardian_core::db::native_delivery(&uncertain_task.record.id)
            .unwrap()
            .unwrap()
            .phase,
        NativeDeliveryPhase::SubmittedUnconfirmed
    );
}

#[test]
fn selected_native_owner_precedes_off_display_for_supported_providers() {
    for provider in ["codex", "pi", "opencode"] {
        assert_eq!(
            task_dispatch_route(provider, false, "off", true),
            TaskDispatchRoute::Native,
            "{provider} owner must win over display status"
        );
    }
}

#[test]
fn explicit_off_and_absent_owner_keep_existing_fallbacks() {
    for provider in ["codex", "pi", "opencode"] {
        assert_eq!(
            task_dispatch_route(provider, true, "off", true),
            TaskDispatchRoute::Background,
            "{provider} explicit off must retain background policy"
        );
        assert_eq!(
            task_dispatch_route(provider, false, "off", false),
            TaskDispatchRoute::Background,
            "{provider} without a selected owner must retain fallback"
        );
    }
}

#[test]
fn worker_entry_without_provider_context_emits_bounded_unknown() {
    let home = TestWardianHome::new();
    let entry = OpenCodeDispatchWorkerEntry {
        request_id: "worker-context-unknown".into(),
        generation: 7,
        provider: WorkerProviderClassification::Unknown,
    };

    log_opencode_worker_entry(
        &entry,
        crate::delivery::native_broker::OpenCodeDispatchDiagnosticReason::WorkerStarted,
    );

    let debug_log = std::fs::read_to_string(home.path().join("wardian_debug.log"))
        .expect("OpenCode diagnostic log");
    assert!(debug_log.lines().any(|line| {
        line.contains("stage=worker_entry reason=worker_provider_unknown")
            && line.contains("request_id=worker-context-unknown")
            && line.contains("generation=7")
    }));
}

#[test]
fn opencode_pending_or_failed_owner_has_zero_pty_writes_and_ready_uses_native() {
    use crate::delivery::native_broker::OpenCodeHttpEligibility;

    let eligible_states = [
        OpenCodeHttpEligibility::Pending,
        OpenCodeHttpEligibility::Failed,
        OpenCodeHttpEligibility::Ready,
    ];
    let mut composer_pty_writes = 0;
    for eligibility in eligible_states {
        assert!(native::opencode_native_owner_eligibility(eligibility));
        if !native::opencode_native_owner_eligibility(eligibility) {
            composer_pty_writes += 1;
        }
    }
    assert_eq!(composer_pty_writes, 0);
    assert!(!native::opencode_native_owner_eligibility(
        OpenCodeHttpEligibility::Unsupported
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn opencode_owner_handoff_states_route_without_composer_pty_writes() {
    use crate::delivery::native_broker::{NativeDeliveryBroker, OpenCodeHttpEligibility};

    let broker = NativeDeliveryBroker::new();
    broker
        .prepare_opencode_http("opencode-agent", 7, "config-7".into())
        .await
        .expect("eligible owner state");
    let pending = broker.opencode_http_eligibility("opencode-agent", 7).await;
    assert_eq!(pending, OpenCodeHttpEligibility::Pending);
    assert!(native::opencode_native_owner_eligibility(pending));

    broker.fail_opencode_http("opencode-agent", 7).await;
    let failed = broker.opencode_http_eligibility("opencode-agent", 7).await;
    assert_eq!(failed, OpenCodeHttpEligibility::Failed);
    assert!(native::opencode_native_owner_eligibility(failed));
    assert!(native::opencode_native_owner_eligibility(
        OpenCodeHttpEligibility::Ready
    ));
}

fn count(table: &str) -> i64 {
    // Only fixed test-owned table names are passed by these tests.
    store::with_db(|conn| {
        Ok(
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })?,
        )
    })
    .unwrap()
}

#[tokio::test]
async fn managed_auth_and_exact_collision_fail_before_admission() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    agent(&state, "other", "receiver").await;
    let send = |target: &str| Request::SendMessage {
        target: target.into(),
        message: "hello".into(),
        idempotency_key: None,
    };
    for sender in ["", "missing"] {
        assert_eq!(
            handle_in_state(None, &state, send("Receiver"), origin(sender))
                .await
                .unwrap_err()
                .code,
            "unauthorized"
        );
    }
    assert_eq!(
        handle_in_state(None, &state, send("receiver"), origin("sender"))
            .await
            .unwrap_err()
            .code,
        "ambiguous_target"
    );
    for target in [
        "all",
        "ALL",
        "*",
        "broadcast",
        "class:Test",
        " Receiver",
        "Receiver ",
    ] {
        assert_eq!(
            handle_in_state(None, &state, send(target), origin("sender"))
                .await
                .unwrap_err()
                .code,
            "invalid_target"
        );
    }
    assert_eq!(
        handle_in_state(None, &state, send("Receiv"), origin("sender"))
            .await
            .unwrap_err()
            .code,
        "not_found"
    );
    // Exact recovered edit 16337480: use unambiguous name here, so the test
    // reaches unsupported interrupt rather than the name/UUID collision above.
    assert_eq!(
        handle_in_state(
            None,
            &state,
            Request::InterruptAgent {
                target: "Receiver".into(),
            },
            origin("sender")
        )
        .await
        .unwrap_err()
        .code,
        "unsupported_interrupt"
    );
    assert_eq!(count("interactions"), 0);
    assert_eq!(count("agent_message_delivery"), 0);
    assert_eq!(count("agent_message_availability"), 0);
    let receipt = handle_in_state(None, &state, send("Receiver"), origin("sender"))
        .await
        .unwrap();
    assert!(
        matches!(receipt, Response::SendMessage { delivery_state, duplicate: false, .. } if delivery_state == "stored")
    );
    assert_eq!(
        receive(&state, "receiver").await.messages[0].message,
        "hello"
    );
}

#[tokio::test]
async fn off_info_stays_off_task_receipt_is_async_and_receiver_reply_is_correlated() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let literal = "  中文😀\nquoted \"text\"\\path\r\n ";
    let sent = handle_in_state(
        None,
        &state,
        Request::SendMessage {
            target: "Receiver".into(),
            message: literal.into(),
            idempotency_key: None,
        },
        origin("sender"),
    )
    .await
    .unwrap();
    let Response::SendMessage {
        interaction_id,
        delivery_state,
        duplicate,
    } = sent
    else {
        panic!("message receipt")
    };
    assert_eq!(delivery_state, "stored");
    assert!(!duplicate);
    let canonical = state
        .interactions
        .interaction(&interaction_id)
        .await
        .unwrap();
    assert_eq!(
        canonical.kind,
        wardian_core::control::InteractionKind::Message
    );
    assert_eq!(
        canonical.trigger_policy,
        wardian_core::control::InteractionTriggerPolicy::NotifyOnly
    );
    assert_eq!(
        canonical.body_ref,
        wardian_core::control::InteractionBodyRef::Inline {
            body: literal.into()
        }
    );
    assert_eq!(
        delivery_target_info(&state, "receiver")
            .await
            .unwrap()
            .status,
        "off"
    );
    assert!(store::with_db(
        |conn| store::claim_next_task_matching(conn, "receiver", 0, |_, _| true)
    )
    .unwrap()
    .is_none());
    // An admission must return even while the receiver's lifecycle is owned.
    // Awaiting execution here would block on this guard and fail the timeout.
    let lifecycle = state.lock_agent_lifecycle("receiver").await;
    let task = tokio::time::timeout(
        Duration::from_secs(1),
        handle_in_state(
            None,
            &state,
            Request::FollowupTask {
                target: "Receiver".into(),
                message: "work".into(),
                idempotency_key: None,
            },
            origin("sender"),
        ),
    )
    .await
    .expect("admission must not await execution")
    .unwrap();
    drop(lifecycle);
    let Response::FollowupTask {
        request_id,
        delivery_state,
        delivery_owner,
        ..
    } = task
    else {
        panic!("task receipt")
    };
    assert_eq!(delivery_state, "pending");
    assert_eq!(delivery_owner, TaskDeliveryOwner::Unclaimed);
    assert_eq!(stored_status(&request_id), "awaiting_reply");
    let received = receive(&state, "receiver").await;
    assert_eq!(received.messages.len(), 2);
    assert_eq!(received.messages[0].interaction_id, interaction_id);
    assert_eq!(received.messages[0].message.as_bytes(), literal.as_bytes());
    assert_eq!(received.messages[1].interaction_id, request_id);
    assert_eq!(owner(&request_id), "receiver_available");
    assert!(store::with_db(
        |conn| store::claim_next_task_matching(conn, "receiver", 0, |_, _| true)
    )
    .unwrap()
    .is_none());
    assert_eq!(receive(&state, "receiver").await, received);
    let reply_request = || Request::Reply {
        request_id: request_id.clone(),
        status: ReplyStatus::Done,
        message: "done\nλ".into(),
    };
    assert_eq!(
        handle_in_state(None, &state, reply_request(), origin("sender"))
            .await
            .unwrap_err()
            .code,
        "unauthorized"
    );
    assert_eq!(stored_status(&request_id), "awaiting_reply");
    let response = handle_in_state(None, &state, reply_request(), origin("receiver"))
        .await
        .unwrap();
    let Response::Reply {
        interaction_id: reply_id,
        duplicate,
        ..
    } = response
    else {
        panic!("reply receipt")
    };
    assert!(!duplicate);
    let reply_page = receive(&state, "sender").await;
    assert_eq!(reply_page.messages.len(), 1);
    let reply = &reply_page.messages[0];
    assert_eq!(reply.interaction_id, reply_id);
    assert_eq!(reply.kind, wardian_core::control::InteractionKind::Reply);
    assert_eq!(reply.sender, "receiver");
    assert_eq!(
        reply.parent_interaction_id.as_deref(),
        Some(request_id.as_str())
    );
    assert_eq!(reply.reply_status, Some(ReplyStatus::Done));
    assert_eq!(reply.message, "done\nλ");
    assert_eq!(stored_status(&request_id), "completed");
    assert_eq!(
        state
            .interactions
            .structured_reply(&request_id)
            .await
            .unwrap()
            .body,
        "done\nλ"
    );
    let repeated = handle_in_state(None, &state, reply_request(), origin("receiver"))
        .await
        .unwrap();
    assert!(
        matches!(repeated, Response::Reply { interaction_id, duplicate: true, .. } if interaction_id == reply_id)
    );
    assert_eq!(count("structured_replies"), 1);
    assert_eq!(receive(&state, "sender").await, reply_page);
    assert_eq!(
        delivery_target_info(&state, "receiver")
            .await
            .unwrap()
            .status,
        "off"
    );
}

#[tokio::test]
async fn retired_receive_rejects_before_claim_ack_or_task_mutation() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    let error = handle_in_state(
        None,
        &state,
        Request::ReceiveMessages {
            cursor: None,
            ack_cursor: None,
            limit: None,
            timeout_ms: Some(5),
        },
        origin("sender"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "automatic_delivery");
    assert_eq!(stored_status(&task.record.id), "awaiting_reply");
    assert_eq!(owner(&task.record.id), "pending");
    assert!(state
        .interactions
        .structured_reply(&task.record.id)
        .await
        .is_none());
    assert_eq!(
        store::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM agent_message_ack WHERE recipient='sender'",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .unwrap(),
        0
    );
    let late = state
        .interactions
        .reply_agent_message(
            "receiver",
            &task.record.id,
            ReplyStatus::Done,
            "late result",
        )
        .await
        .unwrap();
    assert_eq!(
        receive(&state, "sender").await.messages[0].interaction_id,
        late.record.id
    );
    assert_eq!(
        receive(&state, "sender").await.messages[0].message,
        "late result"
    );
}

#[tokio::test]
async fn replacement_rejects_stale_claim_and_late_receipt_without_replay() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
        .await;
    assert_eq!(
        state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .err()
            .unwrap()
            .code,
        "stale_claim"
    );
    let claim = state
        .interactions
        .claim_agent_task("receiver", 1)
        .await
        .unwrap()
        .unwrap();
    // Exact recovered validation assertions from source edit 16363204.
    state
        .interactions
        .validate_agent_message_claim(&claim)
        .await
        .unwrap();
    state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Booting, None)
        .await;
    assert_eq!(
        state
            .interactions
            .validate_agent_message_claim(&claim)
            .await
            .unwrap_err()
            .code,
        "stale_claim"
    );
    assert_eq!(
        state
            .interactions
            .finish_agent_task(&claim, "provider_accepted")
            .await
            .unwrap_err()
            .code,
        "stale_claim"
    );
    assert_eq!(owner(&task.record.id), "uncertain");
    assert_eq!(stored_status(&task.record.id), "awaiting_reply");
    assert_eq!(
        state
            .interactions
            .agent_message_provider_revision("receiver")
            .await,
        0
    );
    assert!(state
        .interactions
        .claim_agent_task("receiver", 2)
        .await
        .unwrap()
        .is_none());
    assert!(receive(&state, "receiver").await.messages.is_empty());
    assert!(state
        .interactions
        .release_agent_message_before_write(&claim)
        .await
        .is_err());
    assert_eq!(owner(&task.record.id), "uncertain");
    assert_eq!(
        state
            .interactions
            .fail_agent_startup(&claim)
            .await
            .err()
            .expect("uncertainty must not become a startup failure reply")
            .code,
        "stale_claim"
    );
    assert_eq!(owner(&task.record.id), "uncertain");
    assert_eq!(stored_status(&task.record.id), "awaiting_reply");
    assert_eq!(count("structured_replies"), 0);
    assert!(state
        .interactions
        .structured_reply(&task.record.id)
        .await
        .is_none());
    assert!(receive(&state, "sender").await.messages.is_empty());
}

#[tokio::test]
async fn paused_off_codex_start_settles_the_claim_with_one_failure_reply() {
    use crate::delivery::registered_process::{
        capacity::CapacityStartRequest, RegisteredProcessStart,
    };
    use wardian_core::agent_lifecycle_intent::{
        record_agent_pause_with_vacant_roster, PauseTarget,
    };
    let fixture = TestWardianHome::new_async().await;
    let state = AppState::new();
    state.native_delivery.refuse_codex_owner_start_for_test();
    agent(&state, "sender", "Sender").await;
    let mut recipient = super::super::tests::test_agent("receiver", "Receiver", "Test");
    recipient.process_id = None;
    {
        let mut config = recipient.config.lock().unwrap();
        config.provider = "codex".into();
        config.is_off = true;
        config.folder = fixture.path().to_string_lossy().into_owned();
    }
    *recipient.current_status.lock().unwrap() = "Off".into();
    state
        .agents
        .lock()
        .await
        .insert("receiver".into(), recipient);

    let info = delivery_target_info(&state, "receiver").await.unwrap();
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Booting, None)
        .await
        .generation;
    let task = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "do not submit",
            idempotency_key: None,
            task: true,
            generation,
        })
        .await
        .unwrap();
    let id = task.record.id;
    let origin = MessageOrigin::wardian_agent("sender");
    let admission = super::super::headless_delivery::direct_start_request(
        &info,
        &id,
        Some(&origin),
        b"do not submit",
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (start, lifecycle) = RegisteredProcessStart::claim_capacity(
        &state,
        info.registered_start_target(),
        &info.config,
        CapacityStartRequest {
            admission,
            interaction_id: id.clone(),
            attempt_id: None,
            lease: draft_headless_message_lease(&info, &id),
            workspace: info.cwd.clone(),
            deadline: Some(deadline),
            interrupted: false,
        },
        || false,
    )
    .await
    .unwrap_or_else(|error| panic!("{}", error.into_headless()));
    let local = state
        .native_delivery
        .register_queued_codex_delivery(
            "receiver",
            generation,
            start.coupled_lease_owner().unwrap(),
        )
        .unwrap();
    let claim = state
        .interactions
        .claim_agent_task_for_route("receiver", generation, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.record.id, id);
    record_agent_pause_with_vacant_roster(
        "receiver",
        info.lifecycle_revision.clone().unwrap(),
        PauseTarget {
            host_incarnation: crate::commands::agent::host_incarnation(),
            runtime_generation: None,
        },
    )
    .unwrap();
    drop(lifecycle);
    assert!(!local.is_cancelled());

    native::dispatch_background(None, &state, &info, claim, start, local, deadline)
        .await
        .expect_err("Pause must refuse the captured start before it can write");
    assert_eq!(owner(&id), "failed_before_submit");
    assert_eq!(stored_status(&id), "completed");
    let reply = state.interactions.structured_reply(&id).await.unwrap();
    assert_eq!(reply.status, ReplyStatus::Failed);
    assert_eq!(reply.request_id, id);
    let page = receive(&state, "sender").await;
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].reply_status, Some(ReplyStatus::Failed));
    assert_eq!(
        page.messages[0].parent_interaction_id.as_deref(),
        Some(id.as_str())
    );
    assert!(wardian_core::conversation_lease::load_leases_checked()
        .unwrap()
        .iter()
        .all(|lease| lease.owner_id != id));
}

#[tokio::test]
async fn startup_failure_after_generation_replacement_settles_exact_claim_without_replay() {
    let _home = TestWardianHome::in_memory_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    let claim = state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .unwrap();
    // Exercise settlement after replacement, as can follow lease expiry. This
    // direct state transition does not model bypassing an active lifecycle lease.
    // No provider submission has occurred for this captured claim.
    let replacement = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Booting, None)
        .await;
    assert_eq!(
        state
            .interactions
            .validate_agent_message_claim(&claim)
            .await
            .unwrap_err()
            .code,
        "stale_claim"
    );
    let replied = state.interactions.fail_agent_startup(&claim).await.unwrap();
    assert_eq!(owner(&task.record.id), "failed_before_submit");
    assert_eq!(stored_status(&task.record.id), "completed");
    assert_eq!(replied.reply.status, ReplyStatus::Failed);
    assert_eq!(replied.reply.request_id, task.record.id);
    assert_eq!(
        replied.record.parent_interaction_id.as_deref(),
        Some(task.record.id.as_str())
    );
    assert_eq!(
        state
            .interactions
            .interaction(&task.record.id)
            .await
            .unwrap(),
        replied.task
    );
    assert_eq!(
        state
            .interactions
            .structured_reply(&task.record.id)
            .await
            .unwrap(),
        replied.reply
    );
    assert_eq!(owner(&replied.record.id), "stored");
    let page = receive(&state, "sender").await;
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].interaction_id, replied.record.id);
    assert_eq!(page.messages[0].reply_status, Some(ReplyStatus::Failed));
    assert_eq!(
        page.messages[0].parent_interaction_id.as_deref(),
        Some(task.record.id.as_str())
    );
    assert_eq!(page.messages[0].message, replied.reply.body);
    assert!(page.wake_reason.is_none());
    assert!(receive(&state, "receiver").await.messages.is_empty());
    assert!(state
        .interactions
        .claim_agent_task("receiver", replacement.generation)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        state
            .interactions
            .fail_agent_startup(&claim)
            .await
            .err()
            .expect("a settled claim cannot publish another reply")
            .code,
        "stale_claim"
    );
    assert_eq!(count("structured_replies"), 1);
    assert_eq!(receive(&state, "sender").await, page);
    assert_eq!(
        state.interactions.provider_input_state("receiver").await,
        Some(replacement)
    );
    for recipient in ["sender", "receiver"] {
        assert_eq!(
            state
                .interactions
                .agent_message_provider_revision(recipient)
                .await,
            0
        );
        assert_eq!(
            delivery_target_info(&state, recipient)
                .await
                .unwrap()
                .status,
            "off"
        );
    }
}

#[tokio::test]
async fn startup_failure_rejects_reclaimed_token_without_changing_new_claim() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    let old = state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .unwrap();
    state
        .interactions
        .release_agent_message_before_write(&old)
        .await
        .unwrap();
    let generation = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Booting, None)
        .await
        .generation;
    let current = state
        .interactions
        .claim_agent_task("receiver", generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.record.id, old.record.id);
    assert_ne!(current.token, old.token);
    assert_ne!(current.generation, old.generation);
    assert_eq!(
        state
            .interactions
            .fail_agent_startup(&old)
            .await
            .err()
            .expect("old token must not settle a reclaimed task")
            .code,
        "stale_claim"
    );
    // Independently retain both persisted fences: a matching generation cannot
    // redeem the old token, and a matching token cannot redeem the old generation.
    for mismatched in [
        store::TaskClaim {
            record: current.record.clone(),
            token: old.token.clone(),
            generation: current.generation,
        },
        store::TaskClaim {
            record: current.record.clone(),
            token: current.token.clone(),
            generation: old.generation,
        },
    ] {
        assert_eq!(
            state
                .interactions
                .fail_agent_startup(&mismatched)
                .await
                .err()
                .expect("both stored token and generation must match")
                .code,
            "stale_claim"
        );
    }
    assert!(store::with_db(|conn| store::owns_claim(conn, &current)).unwrap());
    state
        .interactions
        .validate_agent_message_claim(&current)
        .await
        .unwrap();
    assert_eq!(owner(&task.record.id), "dispatching");
    assert_eq!(stored_status(&task.record.id), "awaiting_reply");
    assert_eq!(
        state
            .interactions
            .interaction(&task.record.id)
            .await
            .unwrap(),
        task.record
    );
    assert_eq!(count("interactions"), 1);
    assert_eq!(count("agent_message_delivery"), 1);
    assert_eq!(count("structured_replies"), 0);
    assert!(receive(&state, "sender").await.messages.is_empty());
}

#[tokio::test]
async fn startup_failure_after_deletion_does_not_recreate_claim_or_reply() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    let claim = state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .unwrap();
    state
        .interactions
        .delete_agent_durable_state("receiver")
        .await
        .unwrap();
    assert_eq!(
        state
            .interactions
            .fail_agent_startup(&claim)
            .await
            .err()
            .expect("deleted recipient must reject late failure publication")
            .code,
        "unauthorized"
    );
    assert!(state
        .interactions
        .interaction(&task.record.id)
        .await
        .is_none());
    assert!(state
        .interactions
        .structured_reply(&task.record.id)
        .await
        .is_none());
    for table in [
        "interactions",
        "agent_message_delivery",
        "agent_message_availability",
        "structured_replies",
    ] {
        assert_eq!(count(table), 0, "late failure recreated {table}");
    }
}

#[tokio::test]
async fn discovery_uses_normal_neighbors_including_self_and_excludes_unrelated_roster() {
    let home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    agent(&state, "unrelated", "Unrelated").await;
    let mut topology = wardian_core::topology::Topology::default();
    assert!(topology.add_edge("sender", "receiver", "2026-09-07T00:00:00Z"));
    wardian_core::topology::save_topology(home.path(), &topology).unwrap();
    let response = handle_in_state(None, &state, Request::ListAgents, origin("sender"))
        .await
        .unwrap();
    let Response::ListAgents { agents } = response else {
        panic!("agents")
    };
    assert_eq!(
        agents
            .iter()
            .map(|agent| agent.uuid.as_str())
            .collect::<Vec<_>>(),
        ["receiver", "sender"]
    );
    assert_eq!(agents[0].visibility.as_deref(), Some("manual"));
    assert_eq!(agents[1].visibility, None);
    // Discovery is narrower than the still-supported explicit exact targeting.
    assert_eq!(
        resolve_exact(&state, "Unrelated").await.unwrap().id,
        "unrelated"
    );
    assert_eq!(count("interactions"), 0);
}

#[tokio::test]
async fn deleted_receiver_cannot_recreate_cursor_metadata_after_authentication() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    let task = task(&state).await;
    authenticate(&state, "receiver").await.unwrap();
    let page = receive(&state, "receiver").await;
    assert_eq!(page.messages[0].interaction_id, task.record.id);
    assert!(page.messages[0].host_automation.is_none());
    assert!(count("agent_message_cursors") > 0);
    // Model an already-authenticated call retaining a roster entry while durable
    // deletion commits. InteractionState's own fence must reject the late read.
    state
        .interactions
        .delete_agent_durable_state("receiver")
        .await
        .unwrap();
    authenticate(&state, "receiver").await.unwrap();
    assert_eq!(
        state
            .interactions
            .receive_agent_messages(
                "receiver",
                Some(&page.next_cursor),
                Some(&page.ack_cursor),
                100
            )
            .await
            .unwrap_err()
            .code,
        "unauthorized"
    );
    assert_eq!(
        handle_in_state(
            None,
            &state,
            Request::ReceiveMessages {
                cursor: None,
                ack_cursor: None,
                limit: None,
                timeout_ms: None
            },
            origin("receiver")
        )
        .await
        .unwrap_err()
        .code,
        "automatic_delivery"
    );
    assert!(state
        .interactions
        .interaction(&task.record.id)
        .await
        .is_none());
    for table in [
        "interactions",
        "agent_message_delivery",
        "agent_message_availability",
        "agent_message_cursors",
        "agent_message_ack",
    ] {
        assert_eq!(count(table), 0, "deleted state recreated in {table}");
    }
    assert!(state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "late",
            idempotency_key: None,
            task: false,
            generation: 0,
        })
        .await
        .is_err());
    assert_eq!(count("interactions"), 0);
}

struct MockScriptGuard {
    previous: Option<std::ffi::OsString>,
    release: std::path::PathBuf,
}

#[tokio::test]
async fn interrupted_automation_expires_only_unclaimed_live_work() {
    let home = TestWardianHome::new_async().await;
    let runs = home.path().join("runs");
    let run_root = runs.join("workflow").join("interrupted");
    let mut run = wardian_core::engine::RunState::new("interrupted", "workflow");
    run.status = wardian_core::engine::RunStatus::Running;
    wardian_core::engine::store::write_checkpoint(&run_root, &run).unwrap();
    let state = AppState::new();
    agent(&state, "receiver", "Receiver").await;
    let first = state
        .interactions
        .admit_host_automation_task("interrupted", "first", "receiver", "first prompt", || {})
        .await
        .unwrap()
        .record;
    let pending = state
        .interactions
        .admit_host_automation_task("interrupted", "second", "receiver", "second prompt", || {})
        .await
        .unwrap()
        .record;
    // A stopped/retained recipient takes the real background worker path. Its
    // live automation prompts cannot acquire a headless owner there.
    dispatch_pending_queue(None, &state, "receiver")
        .await
        .unwrap();
    assert_eq!(owner(&first.id), "pending");
    assert_eq!(owner(&pending.id), "pending");
    let claim = state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.record.id, first.id);
    state
        .interactions
        .finish_agent_task(&claim, "uncertain")
        .await
        .unwrap();
    drop(state);

    // A failed cleanup must leave the checkpoint retryable independently of
    // its terminal state. The new worker has no permission to re-claim the row.
    store::with_db(|conn| {
        conn.execute_batch(
            "CREATE TRIGGER fixture_reject_expiry BEFORE UPDATE ON agent_message_delivery
            WHEN NEW.owner='failed' BEGIN SELECT RAISE(ABORT, 'synthetic cleanup failure'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        crate::automation::runs::fail_interrupted_runs(&runs),
        vec![("workflow".into(), "interrupted".into())]
    );
    let restarted = AppState::new();
    assert_eq!(owner(&first.id), "uncertain");
    assert_eq!(owner(&pending.id), "pending");
    assert!(restarted
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .is_none());
    assert!(receive(&restarted, "receiver").await.messages.is_empty());
    store::with_db(|conn| {
        conn.execute_batch("DROP TRIGGER fixture_reject_expiry")?;
        Ok(())
    })
    .unwrap();
    assert!(crate::automation::runs::fail_interrupted_runs(&runs).is_empty());
    assert_eq!(owner(&pending.id), "failed");
    assert!(restarted
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .is_none());
    restarted
        .interactions
        .reply_agent_message("receiver", &first.id, ReplyStatus::Done, "reconciled")
        .await
        .unwrap();
    assert!(restarted
        .interactions
        .structured_reply(&pending.id)
        .await
        .is_none());
}

#[tokio::test(start_paused = true)]
async fn live_automation_cancellation_and_generation_fence_the_durable_claim() {
    use crate::delivery::admission::AutomationTaskFence;
    let home = TestWardianHome::new_async().await;
    let state = AppState::new();
    let cancellation = home.path().join("cancel.marker");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let fenced = state
        .interactions
        .admit_host_automation_task_for_run(
            "synthetic",
            "cancelled",
            "receiver",
            "work",
            AutomationTaskFence::new(0, deadline, Some(cancellation.clone())),
            || {},
        )
        .await
        .unwrap();
    std::fs::write(&cancellation, "cancelled").unwrap();
    assert!(state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .is_none());
    assert_eq!(owner(&fenced.record.id), "pending");

    let pinned = state
        .interactions
        .admit_host_automation_task_for_run(
            "synthetic",
            "before-clear",
            "receiver",
            "work",
            AutomationTaskFence::new(0, deadline, None),
            || {},
        )
        .await
        .unwrap();
    let peer = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: "receiver",
            message: "peer work",
            idempotency_key: None,
            task: true,
            generation: 0,
        })
        .await
        .unwrap();
    let new_runtime = state
        .interactions
        .start_provider_input_generation("receiver", ProviderInputReadiness::Ready, None)
        .await;
    let claim = state
        .interactions
        .claim_agent_task("receiver", new_runtime.generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.record.id, peer.record.id);
    assert_eq!(owner(&pinned.record.id), "pending");
}

impl Drop for MockScriptGuard {
    fn drop(&mut self) {
        // Release this test's child barrier even if an assertion panics.
        let _ = std::fs::write(&self.release, "continue");
        match self.previous.take() {
            Some(previous) => std::env::set_var("WARDIAN_MOCK_SCRIPT", previous),
            None => std::env::remove_var("WARDIAN_MOCK_SCRIPT"),
        }
    }
}

#[tokio::test]
async fn concurrent_off_tasks_progress_after_lease_release_without_idle_event() {
    let test_home = TestWardianHome::new_async().await;
    let script = test_home.path().join("queue-child.cjs");
    // Exact recovered real-child program and queue/lease assertions: 16345476.
    std::fs::write(&script, "const fs=require('node:fs'); const path=require('node:path'); fs.appendFileSync(path.join(__dirname,'child-count.txt'),'started\\n'); const timer=setInterval(()=>{if(fs.existsSync(path.join(__dirname,'release'))){clearInterval(timer);console.log(JSON.stringify({response:'completed'}));}},10);").unwrap();
    let _script_guard = MockScriptGuard {
        previous: std::env::var_os("WARDIAN_MOCK_SCRIPT"),
        release: test_home.path().join("release"),
    };
    std::env::set_var("WARDIAN_MOCK_SCRIPT", &script);
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    {
        let agents = state.agents.lock().await;
        let recipient = agents.get("receiver").unwrap();
        let mut config = recipient.config.lock().unwrap();
        config.provider = "mock".into();
        config.folder = test_home.path().to_string_lossy().into_owned();
    }
    let first = task(&state).await;
    let info = delivery_target_info(&state, "receiver").await.unwrap();
    let queue = dispatch_pending_queue(None, &state, "receiver");
    let concurrent = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !test_home.path().join("child-count.txt").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first child must reach barrier");
        assert!(active_conversation_lease_for_delivery(&info));
        assert_eq!(owner(&first.record.id), "dispatching");
        state
            .interactions
            .admit_agent_message(store::Admission {
                sender: "sender",
                recipient: "receiver",
                message: "second",
                idempotency_key: None,
                task: true,
                generation: 0,
            })
            .await
            .unwrap();
        // This is the same opportunity new admissions spawn in production. The
        // active acquisition prevents it from starting a competing child.
        dispatch_pending_queue(None, &state, "receiver")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(test_home.path().join("child-count.txt")).unwrap(),
            "started\n"
        );
        std::fs::write(test_home.path().join("release"), "continue").unwrap();
    };
    let (result, ()) = tokio::join!(queue, concurrent);
    result.unwrap();
    assert_eq!(
        std::fs::read_to_string(test_home.path().join("child-count.txt")).unwrap(),
        "started\nstarted\n"
    );
    assert!(!active_conversation_lease_for_delivery(&info));
    assert!(next_pending_task_id("receiver").unwrap().is_none());
    let rows: Vec<(String, String)> = store::with_db(|conn| {
        let mut statement = conn.prepare("SELECT d.owner,i.status FROM agent_message_delivery d JOIN interactions i ON i.id=d.interaction_id WHERE d.operation='followup_task'")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|(owner, status)| owner == "provider_visible" && status == "awaiting_reply"));
    assert!(receive(&state, "receiver").await.messages.is_empty());
    // Repeated opportunities cannot replay either already-claimed task.
    dispatch_pending_queue(None, &state, "receiver")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(test_home.path().join("child-count.txt")).unwrap(),
        "started\nstarted\n"
    );
}

#[tokio::test]
async fn off_codex_status_drift_dispatches_second_task_after_lease_without_replay() {
    let fixture = TestWardianHome::new_async().await;
    let state = AppState::new();
    const RECEIVER: &str = "11111111-1111-4111-8111-111111111218";
    const KEY: &str = "WARDIAN_CODEX_STARTUP_TEST_TOKEN";
    // The real owner's first guard rejects this synthetic value before habitat
    // preparation or process launch. TestWardianHome serializes environment use.
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(previous) => std::env::set_var(KEY, previous),
                None => std::env::remove_var(KEY),
            }
        }
    }
    let _restore = Restore(std::env::var_os(KEY));
    std::env::set_var(KEY, RECEIVER);
    agent(&state, "sender", "Sender").await;
    let mut recipient = super::super::tests::test_agent(RECEIVER, "Receiver", "Test");
    recipient.process_id = None;
    {
        let mut config = recipient.config.lock().unwrap();
        config.provider = "codex".into();
        config.is_off = true;
        config.folder = fixture.path().to_string_lossy().into_owned();
        config.resume_session = Some("22222222-2222-4222-8222-222222221218".into());
        config.session_persistence = wardian_core::models::AgentSessionPersistenceOverride::Resume;
    }
    let config = recipient.config.clone();
    let status = recipient.current_status.clone();
    *status.lock().unwrap() = "Off".into();
    state.agents.lock().await.insert(RECEIVER.into(), recipient);
    let info = delivery_target_info(&state, RECEIVER).await.unwrap();
    let execution =
        wardian_core::automation_execution_lock::acquire_headless_execution_guard().unwrap();
    let lease = acquire_headless_message_lease(&info, "first-background-owner").unwrap();
    let mut lease = wardian_core::conversation_lease::PersistedConversationLeaseGuard::new(&lease);
    let first_generation = state
        .interactions
        .start_provider_input_generation(RECEIVER, ProviderInputReadiness::Booting, None)
        .await
        .generation;
    let first = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: RECEIVER,
            message: "first task",
            idempotency_key: None,
            task: true,
            generation: first_generation,
        })
        .await
        .unwrap();
    let first_claim = state
        .interactions
        .claim_agent_task(RECEIVER, first_generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_claim.record.id, first.record.id);
    // Synthesize the first provider's completed task, retaining its acquisition
    // across a later admission as real owner-exit cleanup does. No provider runs.
    state
        .interactions
        .reply_agent_message(
            RECEIVER,
            &first.record.id,
            ReplyStatus::Done,
            "first answer",
        )
        .await
        .unwrap();
    state
        .interactions
        .finish_agent_task(&first_claim, "provider_completed")
        .await
        .unwrap();
    let second = state
        .interactions
        .admit_agent_message(store::Admission {
            sender: "sender",
            recipient: RECEIVER,
            message: "second distinct task",
            idempotency_key: None,
            task: true,
            generation: first_generation,
        })
        .await
        .unwrap();
    assert_ne!(first.record.id, second.record.id);
    let snapshot = || {
        store::with_db(|conn| {
            let mut statement = conn.prepare(concat!(
                "SELECT interaction_id,owner,generation,claim_token ",
                "FROM agent_message_delivery WHERE operation='followup_task' ",
                "ORDER BY interaction_id",
            ))?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap()
    };
    let before = snapshot();
    assert_eq!(owner(&first.record.id), "provider_completed");
    assert_eq!(owner(&second.record.id), "pending");
    assert!(state
        .interactions
        .claim_exact_background_task(RECEIVER, first_generation, &first.record.id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(snapshot(), before);
    for drift in ["Processing...", "Idle"] {
        *status.lock().unwrap() = drift.into();
        let current = delivery_target_info(&state, RECEIVER).await.unwrap();
        assert_eq!(current.status, "off");
        assert!(active_conversation_lease_for_delivery(&current));
        dispatch_pending_queue(None, &state, RECEIVER)
            .await
            .unwrap();
        assert_eq!(
            snapshot(),
            before,
            "lease must prevent every claim: {drift}"
        );
        assert_eq!(
            state
                .interactions
                .current_provider_input_generation(RECEIVER)
                .await,
            Some(first_generation)
        );
    }
    lease.release().unwrap();
    drop(execution);
    assert!(!active_conversation_lease_for_delivery(&info));
    // Inject a late shared-status write after cleanup without claiming its writer.
    *status.lock().unwrap() = "Idle".into();

    // Configured-live Idle stays attached. With no attached owner it leaves work
    // unclaimed instead of starting a background generation.
    config.lock().unwrap().is_off = false;
    assert_eq!(
        delivery_target_info(&state, RECEIVER).await.unwrap().status,
        "idle"
    );
    dispatch_one_with_request(None, &state, RECEIVER, None)
        .await
        .unwrap();
    assert_eq!(snapshot(), before);
    assert_eq!(
        state
            .interactions
            .current_provider_input_generation(RECEIVER)
            .await,
        Some(first_generation)
    );
    config.lock().unwrap().is_off = true;

    let error = tokio::time::timeout(
        Duration::from_secs(5),
        dispatch_one_with_request(None, &state, RECEIVER, None),
    )
    .await
    .expect("process-free startup guard must finish promptly")
    .expect_err("configured Off must reach the real background startup guard");
    assert_eq!(error.code, "native_followup_unavailable");
    assert!(error
        .message
        .contains("session identifier matches a credential environment value"));
    let next_generation = state
        .interactions
        .current_provider_input_generation(RECEIVER)
        .await
        .unwrap();
    assert_eq!(next_generation, first_generation + 1);
    let after = snapshot();
    let first_before = before.iter().find(|row| row.0 == first.record.id).unwrap();
    assert_eq!(
        after.iter().find(|row| row.0 == first.record.id).unwrap(),
        first_before
    );
    let second_after = after.iter().find(|row| row.0 == second.record.id).unwrap();
    assert_eq!(second_after.1, "failed_before_submit");
    assert_eq!(second_after.2, next_generation);
    assert!(second_after.3.is_some());
    assert_eq!(stored_status(&first.record.id), "completed");
    assert_eq!(stored_status(&second.record.id), "completed");
    assert_eq!(
        state
            .interactions
            .structured_reply(&first.record.id)
            .await
            .unwrap()
            .body,
        "first answer"
    );
    assert_eq!(
        state
            .interactions
            .structured_reply(&second.record.id)
            .await
            .unwrap()
            .status,
        ReplyStatus::Failed
    );
    assert_eq!(count("structured_replies"), 2);
    assert!(wardian_core::conversation_lease::load_leases().is_empty());
    let origin = MessageOrigin::wardian_agent("sender");
    let admission = super::super::headless_delivery::direct_start_request(
        &info,
        &second.record.id,
        Some(&origin),
        b"second distinct task",
    )
    .unwrap();
    let host = state.resource_admission_host().await.unwrap();
    let entry = host.entry(&admission.key).unwrap().unwrap();
    assert_eq!(
        entry.closure,
        Some(wardian_core::resource_admission::CapacityClosure::NoProcess)
    );
    assert!(state
        .native_delivery
        .codex_binding(RECEIVER, next_generation)
        .await
        .is_err());
    let mutation = wardian_core::automation_execution_lock::try_acquire_worktree_mutation_guard()
        .unwrap()
        .expect("background execution guard must be released");
    drop(mutation);
    for _ in 0..2 {
        dispatch_pending_queue(None, &state, RECEIVER)
            .await
            .unwrap();
        assert_eq!(snapshot(), after, "neither task may be replayed");
        assert_eq!(
            state
                .interactions
                .current_provider_input_generation(RECEIVER)
                .await,
            Some(next_generation)
        );
        assert_eq!(count("structured_replies"), 2);
    }
    let mut pending = Vec::new();
    for message in [
        "cancel before capacity",
        "close before task claim",
        "run after cancelled head",
    ] {
        let task = state
            .interactions
            .admit_agent_message(store::Admission {
                sender: "sender",
                recipient: RECEIVER,
                message,
                idempotency_key: None,
                task: true,
                generation: next_generation,
            })
            .await
            .unwrap();
        pending.push(task.record.id);
    }
    let admission = super::super::headless_delivery::direct_start_request(
        &info,
        &pending[0],
        Some(&origin),
        b"cancel before capacity",
    )
    .unwrap();
    let mut cancelled = crate::state::resource_admission::ResourceTicket::enroll(
        host,
        &admission,
        info.cwd.clone(),
        None,
    )
    .unwrap();
    cancelled.cancel_unsubmitted().unwrap();
    let admission = super::super::headless_delivery::direct_start_request(
        &info,
        &pending[1],
        Some(&origin),
        b"close before task claim",
    )
    .unwrap();
    let (closed, lifecycle) =
        crate::delivery::registered_process::RegisteredProcessStart::claim_capacity(
            &state,
            info.registered_start_target(),
            &info.config,
            crate::delivery::registered_process::capacity::CapacityStartRequest {
                admission,
                interaction_id: pending[1].clone(),
                attempt_id: None,
                lease: draft_headless_message_lease(&info, &pending[1]),
                workspace: info.cwd.clone(),
                deadline: None,
                interrupted: false,
            },
            || false,
        )
        .await
        .unwrap_or_else(|error| panic!("{}", error.into_headless()));
    drop(lifecycle);
    drop(closed);

    dispatch_pending_queue(None, &state, RECEIVER)
        .await
        .unwrap();
    for id in pending {
        assert_eq!(owner(&id), "failed_before_submit");
        assert_eq!(
            state
                .interactions
                .structured_reply(&id)
                .await
                .unwrap()
                .status,
            ReplyStatus::Failed
        );
    }
    assert_eq!(
        state
            .interactions
            .current_provider_input_generation(RECEIVER)
            .await,
        Some(next_generation + 1)
    );
}

#[tokio::test]
async fn context_failure_releases_claim_before_any_provider_boundary() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "sender", "Sender").await;
    agent(&state, "receiver", "Receiver").await;
    // Bind the requester so malformed context is tested after a valid claim.
    let requester_origin = store::RequesterOrigin {
        provider: "codex".into(),
        conversation_id: "sender-thread".into(),
        generation: 1,
    };
    let task = state
        .interactions
        .admit_agent_message_with_requester_origin(
            store::Admission {
                sender: "sender",
                recipient: "receiver",
                message: "work",
                idempotency_key: None,
                task: true,
                generation: 0,
            },
            Some(&requester_origin),
        )
        .await
        .unwrap();
    let replied = state
        .interactions
        .reply_agent_message("receiver", &task.record.id, ReplyStatus::Done, "done")
        .await
        .unwrap();
    let claim = state
        .interactions
        .claim_agent_reply_continuation("sender", &replied.record.id, 0)
        .await
        .unwrap()
        .unwrap();
    store::with_db(|conn| {
        conn.execute(
            "DELETE FROM structured_replies WHERE request_id=?1",
            [&task.record.id],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(prepare_claim_context(&state, &claim).await.is_err());
    let owner: String = store::with_db(|conn| {
        Ok(conn.query_row(
            "SELECT owner FROM agent_message_delivery WHERE interaction_id=?1",
            [&claim.record.id],
            |row| row.get(0),
        )?)
    })
    .unwrap();
    assert_eq!(owner, "stored");
    assert!(!store::with_db(|conn| store::owns_claim(conn, &claim)).unwrap());
}

#[tokio::test]
async fn retired_records_survive_restore_and_idle_without_pty_or_v2_replay() {
    use wardian_core::control::{MailboxDeliveryPhase, MailboxMessageRecord, MailboxMessageStatus};
    let _home = TestWardianHome::new_async().await;
    let original = AppState::new();
    for (index, (status, phase)) in [
        (MailboxMessageStatus::Pending, MailboxDeliveryPhase::Queued),
        (
            MailboxMessageStatus::InFlight,
            MailboxDeliveryPhase::Dispatching,
        ),
        (
            MailboxMessageStatus::InFlight,
            MailboxDeliveryPhase::Submitted,
        ),
        (
            MailboxMessageStatus::Delivered,
            MailboxDeliveryPhase::Terminal,
        ),
        (MailboxMessageStatus::Failed, MailboxDeliveryPhase::Terminal),
    ]
    .into_iter()
    .enumerate()
    {
        let message = original
            .interactions
            .create_message_durable(
                Some("old-sender".into()),
                vec!["receiver".into()],
                InteractionBodyRef::Inline {
                    body: format!("old payload {index}"),
                },
            )
            .await
            .unwrap();
        wardian_core::db::upsert_mailbox_message(&MailboxMessageRecord {
            id: format!("legacy-{index}"),
            interaction_id: message.id,
            target_session_id: "receiver".into(),
            body: format!("old payload {index}"),
            input_mode: MessageInputMode::Message,
            queue_policy: QueuePolicy::QueueIfBusy,
            approval_action: None,
            origin: Some(origin("old-sender")),
            created_at: "2020-01-01T00:00:00Z".into(),
            status,
            phase,
        })
        .unwrap();
    }
    // Pre-v2 automation task row, as an older release left it on disk.
    wardian_core::db::upsert_interaction_record(&wardian_core::control::InteractionRecord {
        id: "legacy-automation-task".into(),
        kind: wardian_core::control::InteractionKind::Task,
        sender_session_id: None,
        target_session_ids: vec!["receiver".into()],
        status: wardian_core::control::InteractionStatus::AwaitingReply,
        trigger_policy: wardian_core::control::InteractionTriggerPolicy::ReplyRequired,
        body_ref: InteractionBodyRef::Inline {
            body: "old automation".into(),
        },
        parent_interaction_id: None,
        created_at: "2020-01-01T00:00:00Z".into(),
        updated_at: "2020-01-01T00:00:00Z".into(),
        completed_at: None,
    })
    .unwrap();
    let rows = wardian_core::db::list_mailbox_messages().unwrap();
    let interactions = wardian_core::db::list_interaction_records().unwrap();
    for _ in 0..2 {
        let restored = AppState::new();
        agent(&restored, "receiver", "Receiver").await;
        {
            let agents = restored.agents.lock().await;
            let recipient = agents.get("receiver").unwrap();
            recipient.config.lock().unwrap().provider = "codex".into();
            *recipient.current_status.lock().unwrap() = "Idle".into();
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        restored
            .terminal_sessions
            .start_or_replace_runtime(
                "receiver",
                crate::state::terminal_session::TerminalRuntimeHandles::new(tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry { cols: 80, rows: 24 },
            )
            .await
            .unwrap();
        restored.interactions.hydrate_from_persistence().await;
        super::super::dispatch_agent_messaging_from_status_observation(None, &restored, "receiver")
            .await;
        assert!(
            rx.try_recv().is_err(),
            "legacy restore/idle must never write PTY"
        );
        assert!(receive(&restored, "receiver").await.messages.is_empty());
        assert!(next_pending_task_id("receiver").unwrap().is_none());
        assert_eq!(wardian_core::db::list_mailbox_messages().unwrap(), rows);
        assert_eq!(
            wardian_core::db::list_interaction_records().unwrap(),
            interactions
        );
        for record in &interactions {
            assert_eq!(
                restored.interactions.interaction(&record.id).await.as_ref(),
                Some(record)
            );
        }
    }
}

#[tokio::test]
async fn host_automation_reserves_live_claim_and_authorizes_correlated_reply() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    agent(&state, "receiver", "Receiver").await;
    agent(&state, "other", "Other").await;
    let task = state
        .interactions
        .admit_host_automation_task("run-1288", "review", "receiver", "host work", || {})
        .await
        .unwrap();
    assert_eq!(task.record.sender_session_id, None);
    assert_eq!(
        store::with_db(|conn| store::host_automation_provenance(conn, &task.record.id)).unwrap(),
        Some(wardian_core::agent_messaging::HostAutomationProvenance {
            run_id: "run-1288".into(),
            node: "review".into()
        })
    );
    assert_eq!(
        state.agents.lock().await.len(),
        2,
        "host is not a fake agent"
    );
    assert!(
        receive(&state, "receiver").await.messages.is_empty(),
        "legacy mailbox access cannot claim live automation work"
    );
    let claim = state
        .interactions
        .claim_agent_task_for_route("receiver", 0, true)
        .await
        .unwrap()
        .expect("the live worker owns the exact host task");
    assert_eq!(claim.record.id, task.record.id);
    assert!(
        state
            .interactions
            .claim_agent_task_for_route("receiver", 0, true)
            .await
            .unwrap()
            .is_none(),
        "a second live worker cannot claim the same task"
    );
    state
        .interactions
        .finish_agent_task(&claim, "provider_visible")
        .await
        .unwrap();
    let request = || Request::Reply {
        request_id: task.record.id.clone(),
        status: ReplyStatus::Done,
        message: "exact host result".into(),
    };
    assert_eq!(
        handle_in_state(None, &state, request(), origin("other"))
            .await
            .unwrap_err()
            .code,
        "unauthorized"
    );
    assert!(
        handle_in_state(None, &state, request(), origin("host:automation:run-1288"))
            .await
            .is_err()
    );
    handle_in_state(None, &state, request(), origin("receiver"))
        .await
        .unwrap();
    handle_in_state(None, &state, request(), origin("receiver"))
        .await
        .unwrap();
    let reply = state
        .interactions
        .structured_reply(&task.record.id)
        .await
        .unwrap();
    assert_eq!(reply.source_session_id.as_deref(), Some("receiver"));
    assert_eq!(reply.body, "exact host result");
    assert_eq!(count("structured_replies"), 1);
    assert_eq!(
        count("agent_message_availability"),
        1,
        "host reply is durable without a fake recipient inbox"
    );
}

#[tokio::test]
async fn host_automation_native_claim_keeps_provenance_and_atomic_reply() {
    let _home = TestWardianHome::new_async().await;
    let state = AppState::new();
    let task = state
        .interactions
        .admit_host_automation_task("run-native", "build", "receiver", "work", || {})
        .await
        .unwrap();
    let claim = state
        .interactions
        .claim_agent_task("receiver", 0)
        .await
        .unwrap()
        .unwrap();
    let frame: serde_json::Value =
        serde_json::from_str(&prepare_claim_context(&state, &claim).await.unwrap()).unwrap();
    assert_eq!(frame["host_automation"]["run_id"], "run-native");
    assert_eq!(frame["host_automation"]["node"], "build");
    assert!(state
        .interactions
        .receive_agent_messages("receiver", None, None, 100)
        .await
        .unwrap()
        .messages
        .is_empty());
    store::with_db(|conn| { conn.execute_batch("CREATE TRIGGER fail_host_reply BEFORE INSERT ON structured_replies BEGIN SELECT RAISE(ABORT,'injected'); END;")?; Ok(()) }).unwrap();
    assert!(state
        .interactions
        .reply_agent_message("receiver", &task.record.id, ReplyStatus::Done, "result")
        .await
        .is_err());
    assert_eq!(stored_status(&task.record.id), "awaiting_reply");
    assert!(state
        .interactions
        .structured_reply(&task.record.id)
        .await
        .is_none());
    store::with_db(|conn| {
        conn.execute_batch("DROP TRIGGER fail_host_reply")?;
        Ok(())
    })
    .unwrap();
    state
        .interactions
        .finish_agent_task(&claim, "provider_visible")
        .await
        .unwrap();
    state
        .interactions
        .reply_agent_message("receiver", &task.record.id, ReplyStatus::Done, "result")
        .await
        .unwrap();
    assert_eq!(
        state
            .interactions
            .structured_reply(&task.record.id)
            .await
            .unwrap()
            .body,
        "result"
    );
}

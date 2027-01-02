use super::{source_record_from_chat_event, ConversationArchiveContext, ConversationArchiveState};
use crate::providers::chat_transcript::normalize_chat_lines;
use wardian_core::conversations::{
    read_jsonl_records, write_jsonl_atomic, ConversationNarrativeRecord, ConversationSourceRecord,
};
use wardian_core::models::chat::{AgentChatEvent, AgentChatEventKind, AgentChatRole};
use wardian_core::paths::agent_conversation_dir;

#[test]
fn watch_retry_preserves_legacy_fallback_cursor_after_reopening() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed narrative ordinal");
    let event = watch_event();
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("publish watch observation");
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let directory = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = directory.join("sources.jsonl");
    let original_sources = std::fs::read(&sources_path).expect("published source bytes");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&directory.join("conversation.jsonl")).expect("narrative");
    let record = records
        .iter()
        .find(|record| record.event_refs.contains(&event.id))
        .expect("watch narrative");
    assert_ne!(
        record.seq, 5,
        "legacy cursor differs from narrative ordinal"
    );
    drop(archive);

    let reopened = ConversationArchiveState::default();
    let mut retry = event.clone();
    retry.sequence = Some(9);
    retry.metadata["transcript_cursor"] = serde_json::json!("agent-1:0000000000000009");
    reopened
        .append_chat_events_with_context(context, &[retry])
        .expect("same observation survives a changed presentation ordinal");
    assert_eq!(
        std::fs::read(&sources_path).expect("source readback"),
        original_sources,
        "retry preserves the exact published source, without rewriting or duplicating it"
    );
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("sources");
    assert_eq!(
        sources
            .iter()
            .find(|source| source.source_kind == "model")
            .expect("watch source")
            .cursor
            .as_deref(),
        Some("5")
    );
}

#[test]
fn mock_watch_retry_preserves_the_published_observation_receipt() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = ConversationArchiveContext {
        provider: "mock".into(),
        provider_source_key: Some("mock:session:session-one".into()),
        ..archive_context()
    };
    let mut event = watch_event();
    event.provider = "mock".into();
    let receipt = "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc:1";
    event.metadata["mock_observation_id"] = serde_json::json!(receipt);
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("publish receipted watch observation");
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let directory = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let path = directory.join("sources.jsonl");
    let original: Vec<ConversationSourceRecord> = read_jsonl_records(&path).expect("sources");
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].cursor.as_deref(), Some(receipt));

    event.sequence = Some(9);
    event.metadata["transcript_cursor"] = serde_json::json!("agent-1:0000000000000009");
    archive
        .append_chat_events_with_context(context, &[event])
        .expect("retry the same receipted watch observation");
    let retried: Vec<ConversationSourceRecord> = read_jsonl_records(&path).expect("sources");
    assert_eq!(retried, original);
}

#[test]
fn watch_retry_rejects_changed_explicit_provider_cursor() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let mut event = watch_event();
    event.metadata["cursor"] = serde_json::json!("physical-row-17");
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("publish explicit source cursor");
    event.sequence = Some(9);
    event.metadata["cursor"] = serde_json::json!("physical-row-19");
    let error = archive
        .append_chat_events_with_context(context, &[event])
        .expect_err("an explicit source cursor conflict must remain rejected");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("conflicting source identity"));
}

#[test]
fn non_watch_retry_rejects_changed_fallback_cursor() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let mut event = source_event("native-observation", "Native answer");
    event.sequence = Some(5);
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("publish non-watch observation");
    event.sequence = Some(9);
    let error = archive
        .append_chat_events_with_context(context, &[event])
        .expect_err("a non-watch fallback cursor conflict remains rejected");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("conflicting source identity"));
}

#[test]
fn watch_retry_rejects_changed_native_log_path() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let mut event = watch_event();
    event.source = Some("event_msg".to_string());
    event.metadata["provider_log"] = serde_json::json!(true);
    event.metadata["provider_session_id"] = serde_json::json!("session-one");
    event.metadata["log_path"] = serde_json::json!("original-session.jsonl");
    event.metadata["cursor"] = serde_json::json!("native-source-cursor");
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("publish source-bound watch observation");
    event.sequence = Some(9);

    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("same native observation accepts a sequence-only retry at the original path");

    let event_id = event.id.clone();
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events_path = conversation_dir.join("events.jsonl");
    let sources_path = conversation_dir.join("sources.jsonl");
    let narrative_path = conversation_dir.join("conversation.jsonl");
    let manifest_path = conversation_dir.join("manifest.json");
    let index_path = wardian_core::paths::agent_conversations_dir("agent-1")
        .expect("agent conversations directory")
        .join("index.jsonl");
    let published_paths = [
        ("events.jsonl", events_path.clone()),
        ("sources.jsonl", sources_path.clone()),
        ("conversation.jsonl", narrative_path.clone()),
        ("manifest.json", manifest_path),
        ("index.jsonl", index_path),
    ];
    let published_bytes_before = published_paths
        .iter()
        .map(|(_, path)| std::fs::read(path).expect("snapshot published archive bytes"))
        .collect::<Vec<_>>();
    let raw_events_before: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read raw events before path rejection");
    let raw_ids_before = raw_events_before
        .iter()
        .map(|event| event.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(raw_ids_before, vec![event_id.clone()]);
    let sources_before: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read sources before path rejection");
    let source_ids_before = sources_before
        .iter()
        .map(|source| source.source_id.clone())
        .collect::<Vec<_>>();
    let records_before: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&narrative_path).expect("read narratives before path rejection");
    let narrative_identity_before = records_before
        .iter()
        .map(|record| {
            (
                record.seq,
                record.event_refs.clone(),
                record.source_refs.clone(),
            )
        })
        .collect::<Vec<_>>();

    event.metadata["log_path"] = serde_json::json!("other-session.jsonl");
    let error = archive
        .append_chat_events_with_context(context, &[event])
        .expect_err("matching native session does not permit changing the source path");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    let error_message = error.to_string();
    assert!(
        error_message.contains("event identity is referenced without its durable observation")
            && error_message.contains(&event_id),
        "{error_message}"
    );
    for ((name, path), before) in published_paths.iter().zip(&published_bytes_before) {
        let after = std::fs::read(path).expect("read published archive bytes after rejection");
        assert_eq!(
            after.as_slice(),
            before.as_slice(),
            "{name} is unchanged after rejecting the path rebind"
        );
    }
    let raw_events_after: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read raw events after path rejection");
    assert_eq!(
        raw_events_after
            .iter()
            .map(|event| event.id.clone())
            .collect::<Vec<_>>(),
        raw_ids_before
    );
    let sources_after: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read sources after path rejection");
    assert_eq!(
        sources_after
            .iter()
            .map(|source| source.source_id.clone())
            .collect::<Vec<_>>(),
        source_ids_before
    );
    let records_after: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&narrative_path).expect("read narratives after path rejection");
    assert_eq!(
        records_after
            .iter()
            .map(|record| {
                (
                    record.seq,
                    record.event_refs.clone(),
                    record.source_refs.clone(),
                )
            })
            .collect::<Vec<_>>(),
        narrative_identity_before
    );
}

#[test]
fn source_failure_retries_the_same_raw_event_and_preserves_large_artifact() {
    let (_guard, temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = conversation_dir.join("sources.jsonl");
    std::fs::write(&sources_path, b"").expect("create empty source snapshot");
    let saved_sources = temp.path().join("sources.jsonl.saved");
    std::fs::rename(&sources_path, &saved_sources).expect("move source snapshot");
    std::fs::create_dir(&sources_path).expect("obstruct source destination");

    let large_text = "archive-retry-"
        .repeat(wardian_core::conversations::CONVERSATION_INLINE_TEXT_LIMIT_BYTES / 13 + 1);
    let event = source_event("source-failure-event", &large_text);
    let first_error = archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect_err("source destination must fail after raw event publication");
    assert!(!first_error.to_string().is_empty());

    let events_path = conversation_dir.join("events.jsonl");
    let events_after_failure: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read partial event snapshot");
    let partial_event = events_after_failure
        .iter()
        .find(|archived| archived.id == event.id)
        .expect("raw event remains after source failure");
    let pre_failure_artifact_refs = partial_event.metadata["text_artifact_refs"]
        .as_array()
        .expect("partial event keeps artifact references")
        .iter()
        .map(|reference| {
            reference
                .as_str()
                .expect("artifact reference is a string")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert!(!pre_failure_artifact_refs.is_empty());
    let pre_failure_artifacts = pre_failure_artifact_refs
        .iter()
        .map(|reference| {
            std::fs::read(conversation_dir.join("artifacts").join(reference))
                .expect("read artifact from partial publication")
        })
        .collect::<Vec<_>>();

    std::fs::remove_dir(&sources_path).expect("remove only test-created obstruction");
    std::fs::rename(&saved_sources, &sources_path).expect("restore source snapshot");
    archive
        .append_chat_events_with_context(context, std::slice::from_ref(&event))
        .expect("retry repairs source and narrative");

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl"))
            .expect("read repaired narrative");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read repaired sources");
    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read repaired events");

    assert_eq!(
        records
            .iter()
            .filter(|record| record
                .event_refs
                .iter()
                .any(|event_ref| event_ref == &event.id))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|archived| archived.id == event.id)
            .count(),
        1
    );
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, "src_2");
    let repaired = records
        .iter()
        .find(|record| {
            record
                .event_refs
                .iter()
                .any(|event_ref| event_ref == &event.id)
        })
        .expect("repaired record");
    assert_eq!(repaired.text, None);
    assert_eq!(repaired.artifact_refs, pre_failure_artifact_refs);
    let repaired_artifacts = repaired
        .artifact_refs
        .iter()
        .map(|reference| {
            std::fs::read(conversation_dir.join("artifacts").join(reference))
                .expect("read preserved artifact")
        })
        .collect::<Vec<_>>();
    assert_eq!(repaired_artifacts, pre_failure_artifacts);
    assert_eq!(repaired_artifacts[0], large_text.as_bytes());
}

#[test]
fn codex_mirror_pair_recovery_converges_after_source_publication_failure() {
    let (_guard, temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = conversation_dir.join("sources.jsonl");
    let saved_sources = temp.path().join("sources.jsonl.saved");
    std::fs::write(&sources_path, b"").expect("create empty source snapshot");
    std::fs::rename(&sources_path, &saved_sources).expect("move source snapshot");
    std::fs::create_dir(&sources_path).expect("obstruct source destination");

    let lines = [
        r#"{"type":"turn_context","payload":{"turn_id":"provider-turn-recovery"}}"#,
        r#"{"type":"response_item","payload":{"type":"message","id":"request-recovery","role":"user","content":[{"type":"input_text","text":"recover the paired request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-recovery","content_item_kinds":["user.text"]}}}"#,
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"recover the paired request"}}"#,
    ];
    let mut events = normalize_chat_lines("agent-1", "codex", lines);
    for event in &mut events {
        event.metadata["provider_log"] = serde_json::json!(true);
        event.metadata["provider_session_id"] = serde_json::json!("session-one");
        event.metadata["log_path"] = serde_json::json!("<codex-provider-log>");
    }
    assert!(archive
        .append_chat_events_with_context(context.clone(), &events)
        .is_err());
    let partial_events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read partial events");
    assert!(events
        .iter()
        .all(|event| partial_events.iter().any(|row| row.id == event.id)));

    std::fs::remove_dir(&sources_path).expect("remove test obstruction");
    std::fs::rename(&saved_sources, &sources_path).expect("restore source snapshot");
    archive
        .append_chat_events_with_context(context, &events)
        .expect("retry repairs and converges paired observations");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl")).expect("read narratives");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read sources");
    let pair = events
        .iter()
        .map(|event| event.id.as_str())
        .collect::<Vec<_>>();
    let owners = records
        .iter()
        .filter(|record| {
            pair.iter()
                .all(|id| record.event_refs.iter().any(|event_ref| event_ref == id))
        })
        .count();
    assert_eq!(owners, 1);
    assert_eq!(sources.len(), 2);
    assert_eq!(
        records
            .iter()
            .filter(|record| record.kind
                == wardian_core::conversations::ConversationRecordKind::Message)
            .count(),
        2
    );
}

#[test]
fn codex_mirror_pair_recovery_converges_with_one_source_before_narrative() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let directory = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let lines = [
        r#"{"type":"turn_context","payload":{"turn_id":"provider-turn-partial"}}"#,
        r#"{"type":"response_item","payload":{"type":"message","id":"request-partial","role":"user","content":[{"type":"input_text","text":"recover partial sources"}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-partial","content_item_kinds":["user.text"]}}}"#,
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"recover partial sources"}}"#,
    ];
    let mut events = normalize_chat_lines("agent-1", "codex", lines);
    for event in &mut events {
        event.metadata["provider_log"] = serde_json::json!(true);
        event.metadata["provider_session_id"] = serde_json::json!("session-one");
        event.metadata["log_path"] = serde_json::json!("<codex-provider-log>");
    }
    write_jsonl_atomic(&directory.join("events.jsonl"), &events).expect("publish both raw events");
    let first_source = super::records::source_record_from_chat_event(&events[0], 2)
        .expect("request source record");
    write_jsonl_atomic(&directory.join("sources.jsonl"), &[first_source])
        .expect("publish only first source before narrative");

    archive
        .append_chat_events_with_context(context, &events)
        .expect("retry recovers a partially published source pair");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&directory.join("conversation.jsonl")).expect("read narratives");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&directory.join("sources.jsonl")).expect("read sources");
    let pair = events
        .iter()
        .map(|event| event.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        records
            .iter()
            .filter(|record| {
                pair.iter()
                    .all(|id| record.event_refs.iter().any(|event_ref| event_ref == id))
            })
            .count(),
        1
    );
    assert_eq!(sources.len(), 2);
}

#[test]
fn same_batch_exact_event_repeat_is_idempotent() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let event = source_event("same-batch-exact", "same event");

    archive
        .append_chat_events_with_context(context, &[event.clone(), event])
        .expect("exact same-batch repeat is idempotent");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read events");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl")).expect("read records");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.id == "same-batch-exact")
            .count(),
        1
    );
    assert_eq!(records.len(), 1);
}

#[test]
fn same_batch_conflicting_exact_identity_fails_before_publication() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let first = source_event("same-batch-conflict", "first observation");
    let second = source_event("same-batch-conflict", "conflicting observation");

    let error = archive
        .append_chat_events_with_context(context, &[first, second])
        .expect_err("conflicting exact identity must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(archive.active_conversation_id_for_test("agent-1"), None);
}

#[test]
fn same_batch_conflicting_legacy_alias_fails_before_publication() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let mut first = source_event("legacy-owner-one", "first owner");
    first.metadata["legacy_event_ids"] = serde_json::json!(["shared-same-batch-alias"]);
    let mut second = source_event("legacy-owner-two", "second owner");
    second.metadata["legacy_event_ids"] = serde_json::json!(["shared-same-batch-alias"]);

    let error = archive
        .append_chat_events_with_context(context, &[first, second])
        .expect_err("conflicting legacy alias must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(archive.active_conversation_id_for_test("agent-1"), None);
}

#[test]
fn same_batch_provider_enrichment_keeps_one_observation() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let mut first = source_event("same-batch-enrichment", "provider observation");
    first.metadata = serde_json::json!({
        "provider_log": true,
        "provider_session_id": "session-one",
        "log_path": "provider.jsonl",
        "raw_type": "message"
    });
    let mut enriched = first.clone();
    enriched.metadata["provider_turn_id"] = serde_json::json!("turn-42");
    enriched.source = Some("provider_log".to_string());

    archive
        .append_chat_events_with_context(context, &[first, enriched])
        .expect("same observation is enriched rather than rejected");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].metadata["provider_turn_id"], "turn-42");
    assert_eq!(events[0].source.as_deref(), Some("provider_log"));
}

#[test]
fn delivered_merge_retry_does_not_duplicate_source_rows() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "Review this patch", None)
        .expect("delivered input");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events_path = conversation_dir.join("events.jsonl");
    let original_event_permissions = std::fs::metadata(&events_path)
        .expect("event snapshot metadata")
        .permissions();
    let mut read_only = original_event_permissions.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&events_path, read_only).expect("obstruct event writes");

    let event = AgentChatEvent {
        role: Some(AgentChatRole::User),
        metadata: serde_json::json!({
            "provider_log": true,
            "provider_session_id": "session-one",
            "log_path": "provider.jsonl",
            "raw_type": "message"
        }),
        ..source_event("provider-delivery", "Review this patch")
    };
    let first_error = archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect_err("event destination must fail after source publication");
    assert!(!first_error.to_string().is_empty());
    let source_path = conversation_dir.join("sources.jsonl");
    let sources_after_failure: Vec<ConversationSourceRecord> =
        read_jsonl_records(&source_path).expect("read source published before event failure");
    assert_eq!(sources_after_failure.len(), 1);

    std::fs::set_permissions(&events_path, original_event_permissions)
        .expect("restore event permissions");
    archive
        .append_chat_events_with_context(context, std::slice::from_ref(&event))
        .expect("retry completes delivered merge");
    archive
        .append_chat_events_with_context(archive_context(), std::slice::from_ref(&event))
        .expect("replaying completed delivered merge is idempotent");

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl"))
            .expect("read merged narrative");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&source_path).expect("read merged sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(
        sources[0].source_id,
        source_record_from_chat_event(&event, 1)
            .expect("source identity")
            .source_id
    );
    assert_eq!(records.len(), 1);
    assert!(records[0]
        .event_refs
        .iter()
        .any(|event_ref| event_ref == &event.id));
}

#[test]
fn shared_sender_source_identity_keeps_distinct_rows_on_retry() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let first = AgentChatEvent {
        role: Some(AgentChatRole::User),
        metadata: serde_json::json!({
            "sender_agent_id": "peer-agent"
        }),
        ..source_event("peer-delivery-1", "same text")
    };
    let second = AgentChatEvent {
        role: Some(AgentChatRole::User),
        metadata: serde_json::json!({
            "sender_agent_id": "peer-agent"
        }),
        ..source_event("peer-delivery-2", "same text")
    };

    archive
        .append_chat_events_with_context(context.clone(), &[first.clone(), second])
        .expect("append distinct sender observations");
    archive
        .append_chat_events_with_context(context, &[first])
        .expect("retry first sender observation");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&conversation_dir.join("sources.jsonl")).expect("read sources");
    assert_eq!(sources.len(), 2);
    assert_eq!(
        sources
            .iter()
            .map(|source| source.source_id.as_str())
            .collect::<Vec<_>>(),
        vec!["agent:peer-agent", "agent:peer-agent"]
    );
    assert_eq!(
        sources
            .iter()
            .map(|source| source.cursor.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("1"), Some("2")]
    );
}

#[test]
fn indexed_event_lookup_counts_physical_owners_and_requires_source_proof() {
    let mut owner = source_event("saved", "saved assistant message");
    owner.metadata["legacy_event_ids"] = serde_json::json!(["alias-one", "alias-two"]);
    let mut retry = owner.clone();
    retry.id = "retry".into();
    retry.metadata["legacy_event_ids"] = serde_json::json!(["alias-two", "alias-one", "alias-two"]);
    let mut other_agent = owner.clone();
    other_agent.session_id = "other-agent".into();
    let mut other_source = owner.clone();
    other_source.metadata["provider_log"] = true.into();
    other_source.metadata["provider_session_id"] = "different-provider-session".into();
    let scoped = [other_agent, owner.clone(), other_source];
    assert_eq!(
        super::repair::ArchivedEventLookup::new(&scoped)
            .matching_index(&retry)
            .expect("two alias hits on one row identify one owner"),
        Some(1)
    );

    let mut other_owner = owner.clone();
    other_owner.id = "different-saved-event".into();
    let ambiguous = [owner, other_owner];
    let error = super::repair::ArchivedEventLookup::new(&ambiguous)
        .matching_index(&retry)
        .expect_err("different rows claiming the same aliases remain ambiguous");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn ambiguous_legacy_event_identity_rejects_without_new_publication() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let first = source_event("legacy-owner-one", "first owner");
    let second = source_event("legacy-owner-two", "second owner");
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&first))
        .expect("append first legacy owner");
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&second))
        .expect("append second legacy owner");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events_path = conversation_dir.join("events.jsonl");
    let mut durable_events: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read durable owners");
    for event in &mut durable_events {
        event
            .metadata
            .as_object_mut()
            .expect("durable event metadata object")
            .insert(
                "legacy_event_ids".to_string(),
                serde_json::json!(["shared-legacy-id"]),
            );
    }
    write_jsonl_atomic(&events_path, &durable_events).expect("seed ambiguous legacy owners");

    let mut retry = source_event("new-legacy-attempt", "new attempt");
    retry
        .metadata
        .as_object_mut()
        .expect("retry metadata object")
        .insert(
            "legacy_event_ids".to_string(),
            serde_json::json!(["shared-legacy-id"]),
        );
    let error = archive
        .append_chat_events_with_context(context, std::slice::from_ref(&retry))
        .expect_err("shared legacy identity must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl"))
            .expect("read unchanged records");
    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read unchanged events");
    assert_eq!(records.len(), 2);
    assert_eq!(events.len(), 2);
}

#[test]
fn duplicate_narrative_owner_rejects_exact_event_retry() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    let event = source_event("duplicate-owner-event", "owned once");
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&event))
        .expect("append event");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let conversation_path = conversation_dir.join("conversation.jsonl");
    let mut records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read records");
    let mut duplicate = records[0].clone();
    duplicate.seq = 2;
    records.push(duplicate);
    write_jsonl_atomic(&conversation_path, &records).expect("write duplicate owner fixture");

    let error = archive
        .append_chat_events_with_context(context, std::slice::from_ref(&event))
        .expect_err("duplicate narrative owner must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn generated_recovery_fills_completed_prefix_before_new_admission() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    archive
        .append_delivered_input_with_context(context.clone(), "missing prefix", None)
        .expect("append missing-prefix row");
    archive
        .append_delivered_input_with_context(context.clone(), "later row", None)
        .expect("append later row");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let conversation_path = conversation_dir.join("conversation.jsonl");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read records");
    write_jsonl_atomic(
        &conversation_path,
        &records
            .into_iter()
            .filter(|record| record.seq != 2)
            .collect::<Vec<_>>(),
    )
    .expect("remove only the durable narrative row");
    drop(archive);

    let reopened = ConversationArchiveState::default();
    reopened
        .append_delivered_input_with_context(context, "new after recovery", None)
        .expect("recover sequence 2 before admitting sequence 4");

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read repaired records");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(records[1].text.as_deref(), Some("missing prefix"));
    assert_eq!(records[2].text.as_deref(), Some("later row"));
    assert_eq!(records[3].text.as_deref(), Some("new after recovery"));
}

#[test]
fn unresolved_sequence_gap_fails_closed_before_new_admission() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    archive
        .append_delivered_input_with_context(context.clone(), "missing row", None)
        .expect("append missing row");
    archive
        .append_delivered_input_with_context(context.clone(), "later row", None)
        .expect("append later row");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let conversation_path = conversation_dir.join("conversation.jsonl");
    let events_path = conversation_dir.join("events.jsonl");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read records");
    write_jsonl_atomic(
        &conversation_path,
        &records
            .into_iter()
            .filter(|record| record.seq != 2)
            .collect::<Vec<_>>(),
    )
    .expect("remove only missing narrative row");
    let events: Vec<AgentChatEvent> = read_jsonl_records(&events_path).expect("read events");
    write_jsonl_atomic(
        &events_path,
        &events
            .into_iter()
            .filter(|event| event.id != format!("generated:{conversation_id}:2"))
            .collect::<Vec<_>>(),
    )
    .expect("remove only unrecoverable raw observation");
    drop(archive);

    let reopened = ConversationArchiveState::default();
    let error = reopened
        .append_delivered_input_with_context(context, "must not be admitted", None)
        .expect_err("unresolved sequence gap must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    let after: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read unchanged records");
    assert_eq!(
        after.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![1, 3]
    );
}

#[test]
fn generated_append_recovers_old_then_admits_distinct_new_call() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = conversation_dir.join("sources.jsonl");
    std::fs::write(&sources_path, b"").expect("create empty source snapshot");
    let original_source_permissions = std::fs::metadata(&sources_path)
        .expect("source snapshot metadata")
        .permissions();
    let mut read_only = original_source_permissions.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&sources_path, read_only).expect("obstruct source writes");

    let first_error = archive
        .append_delivered_input_with_context(context.clone(), "from peer", Some("peer-agent"))
        .expect_err("source destination must fail after generated event publication");
    assert!(!first_error.to_string().is_empty());

    std::fs::set_permissions(&sources_path, original_source_permissions)
        .expect("restore source permissions");
    archive
        .append_delivered_input_with_context(context, "from peer", Some("peer-agent"))
        .expect("retry recovers the old row and admits a distinct new call");

    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read events");
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl")).expect("read records");
    let sources: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read sources");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.metadata["generated"] == true)
            .count(),
        3
    );
    assert_eq!(records.len(), 3);
    assert_eq!(sources.len(), 2);
    assert_eq!(
        sources
            .iter()
            .map(|source| source.cursor.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("2"), Some("3")]
    );
}

#[test]
fn reopened_archive_recovers_raw_events_before_new_input_and_retains_artifact_refs() {
    let (_guard, temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = conversation_dir.join("sources.jsonl");
    let saved_sources = temp.path().join("reopen-sources.jsonl.saved");
    std::fs::write(&sources_path, b"").expect("create empty source snapshot");
    std::fs::rename(&sources_path, &saved_sources).expect("move source snapshot");
    std::fs::create_dir(&sources_path).expect("obstruct source destination");

    let large_text = "reopen-archive-"
        .repeat(wardian_core::conversations::CONVERSATION_INLINE_TEXT_LIMIT_BYTES / 13 + 1);
    let orphan = source_event("reopen-orphan", &large_text);
    archive
        .append_chat_events_with_context(context.clone(), std::slice::from_ref(&orphan))
        .expect_err("source failure leaves a durable raw observation");

    std::fs::remove_dir(&sources_path).expect("remove only test obstruction");
    std::fs::rename(&saved_sources, &sources_path).expect("restore source snapshot");
    drop(archive);

    let reopened = ConversationArchiveState::default();
    let new_event = source_event("reopen-new", "new input after restart");
    reopened
        .append_chat_events_with_context(context, std::slice::from_ref(&new_event))
        .expect("recover raw observations before admitting new input");

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl"))
            .expect("read recovered records");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let recovered = records
        .iter()
        .find(|record| {
            record
                .event_refs
                .iter()
                .any(|event_ref| event_ref == &orphan.id)
        })
        .expect("recovered orphan record");
    assert_eq!(recovered.text, None);
    assert!(!recovered.artifact_refs.is_empty());
    assert_eq!(
        std::fs::read_to_string(
            conversation_dir
                .join("artifacts")
                .join(&recovered.artifact_refs[0])
        )
        .expect("read retained orphan artifact"),
        large_text
    );
    assert!(records.iter().any(|record| record
        .event_refs
        .iter()
        .any(|event_ref| event_ref == &new_event.id)));
}

#[test]
fn generated_orphan_is_recovered_before_distinct_same_text_invocation() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let sources_path = conversation_dir.join("sources.jsonl");
    std::fs::write(&sources_path, b"").expect("create empty source snapshot");
    let original_source_permissions = std::fs::metadata(&sources_path)
        .expect("source snapshot metadata")
        .permissions();
    let mut read_only = original_source_permissions.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&sources_path, read_only).expect("obstruct source writes");

    archive
        .append_delivered_input_with_context(
            context.clone(),
            "durable generated orphan",
            Some("peer-agent"),
        )
        .expect_err("generated source failure leaves a durable raw observation");
    std::fs::set_permissions(&sources_path, original_source_permissions)
        .expect("restore source permissions");
    drop(archive);

    let reopened = ConversationArchiveState::default();
    reopened
        .append_delivered_input_with_context(context, "durable generated orphan", None)
        .expect("recover old generated row, then append new invocation");

    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl"))
            .expect("read generated records");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(records[1].text.as_deref(), Some("durable generated orphan"));
    assert_eq!(records[2].text.as_deref(), Some("durable generated orphan"));
    let events: Vec<AgentChatEvent> =
        read_jsonl_records(&conversation_dir.join("events.jsonl")).expect("read events");
    assert!(events
        .iter()
        .any(|event| event.id == format!("generated:{conversation_id}:2")));
    assert!(events
        .iter()
        .any(|event| event.id == format!("generated:{conversation_id}:3")));
}

#[test]
fn old_generated_orphan_without_payload_fails_closed_without_mutation() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    archive
        .append_delivered_input_with_context(context.clone(), "old generated row", None)
        .expect("create generated row");

    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    let events_path = conversation_dir.join("events.jsonl");
    let conversation_path = conversation_dir.join("conversation.jsonl");
    let mut events: Vec<AgentChatEvent> = read_jsonl_records(&events_path).expect("read events");
    let old_event_id = format!("generated:{conversation_id}:2");
    let old_event = events
        .iter_mut()
        .find(|event| event.id == old_event_id)
        .expect("generated event");
    old_event
        .metadata
        .as_object_mut()
        .expect("generated metadata object")
        .remove("archive_record");
    write_jsonl_atomic(&events_path, &events).expect("write ambiguous legacy event");
    let mut records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read records");
    records.pop().expect("orphan record");
    write_jsonl_atomic(&conversation_path, &records).expect("remove only test record");
    drop(archive);

    let reopened = ConversationArchiveState::default();
    let error = reopened
        .append_delivered_input_with_context(context, "must not bind", None)
        .expect_err("ambiguous old generated orphan must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    let after: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_path).expect("read unchanged records");
    assert_eq!(after.len(), 1);
    let events_after: Vec<AgentChatEvent> =
        read_jsonl_records(&events_path).expect("read unchanged events");
    assert!(events_after
        .iter()
        .any(|event| event.id == old_event_id && event.metadata["archive_record"].is_null()));
}

#[test]
fn projection_repair_does_not_consume_new_generated_input() {
    let (_guard, _temp) = isolated_home();
    let archive = ConversationArchiveState::default();
    let context = archive_context();
    archive
        .append_delivered_input_with_context(context.clone(), "seed", None)
        .expect("seed archive");
    let conversation_id = archive
        .active_conversation_id_for_test("agent-1")
        .expect("active conversation");
    let conversation_dir = agent_conversation_dir("agent-1", &conversation_id).expect("directory");
    std::fs::remove_file(conversation_dir.join("turns.jsonl")).expect("remove turns projection");

    let appended = archive
        .append_delivered_input_with_context(context, "new after projection repair", None)
        .expect("repair projections and append new input");
    assert_eq!(appended, 1);
    let records: Vec<ConversationNarrativeRecord> =
        read_jsonl_records(&conversation_dir.join("conversation.jsonl")).expect("read records");
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[1].text.as_deref(),
        Some("new after projection repair")
    );
}

#[test]
fn source_check_reuses_cached_rows_without_rereading_the_file() {
    let temp = tempfile::tempdir().expect("temp dir");
    let sources_path = temp.path().join("sources.jsonl");
    // A cached snapshot must answer every later check in the same append; the
    // unparseable file proves the check never reads it again.
    std::fs::write(&sources_path, b"{not json\n").expect("write unreadable sources");
    let published = source_row("agent-1:published");
    let mut cached = Some(vec![published.clone()]);

    let appended =
        super::repair::append_source_if_needed(&sources_path, &mut cached, &published, true)
            .expect("cached source rows answer without reading sources.jsonl");

    assert!(!appended);
    assert_eq!(cached, Some(vec![published]));
}

#[test]
fn first_source_check_loads_rows_once_and_appends_new_source() {
    let temp = tempfile::tempdir().expect("temp dir");
    let sources_path = temp.path().join("sources.jsonl");
    let published = source_row("agent-1:published");
    write_jsonl_atomic(&sources_path, std::slice::from_ref(&published)).expect("write sources");
    let mut cached = None;

    let appended =
        super::repair::append_source_if_needed(&sources_path, &mut cached, &published, true)
            .expect("check published source");
    assert!(!appended);
    assert_eq!(cached.as_deref(), Some(std::slice::from_ref(&published)));

    let fresh = source_row("agent-1:fresh");
    let appended = super::repair::append_source_if_needed(&sources_path, &mut cached, &fresh, true)
        .expect("append new source");
    assert!(appended);
    let on_disk: Vec<ConversationSourceRecord> =
        read_jsonl_records(&sources_path).expect("read sources");
    assert_eq!(on_disk, vec![published.clone(), fresh.clone()]);
    assert_eq!(cached, Some(vec![published, fresh]));
}

fn source_row(source_id: &str) -> ConversationSourceRecord {
    ConversationSourceRecord {
        schema: 1,
        source_id: source_id.to_string(),
        provider: "codex".to_string(),
        provider_session_id: Some("session-one".to_string()),
        source_kind: "provider_log".to_string(),
        source_path: None,
        cursor: None,
        offset: None,
        row_id: None,
        provider_event_type: None,
        hash: None,
        artifact_ref: None,
    }
}

#[test]
fn antigravity_database_sources_keep_native_identity_across_display_and_payload_updates() {
    let event = antigravity_event();
    let original = source_record_from_chat_event(&event, 3).unwrap();
    let mut updated = event.clone();
    updated.id = "another-presentation-id".to_string();
    updated.sequence = Some(90);
    updated.text = Some("updated output".to_string());
    updated.command = Some("updated arguments".to_string());
    updated.metadata["raw_type"] = serde_json::json!("updated_tool_name");
    updated.metadata["hash"] = serde_json::json!("mutable-payload-version");
    assert_eq!(
        source_record_from_chat_event(&updated, 91).unwrap(),
        original
    );
    assert!(original
        .source_id
        .starts_with("src_antigravity_observation_"));
    assert_eq!(original.cursor.as_deref(), Some("7"));
    assert_eq!(
        original.provider_session_id.as_deref(),
        Some("conversation-one")
    );
    assert_eq!(
        original.source_path.as_deref(),
        Some("conversations/conversation-one.db")
    );
}

#[test]
fn antigravity_database_sources_distinguish_databases_kinds_steps_and_call_ordinals() {
    let event = antigravity_event();
    let mut other_database = event.clone();
    other_database.metadata["log_path"] = serde_json::json!("conversations/conversation-two.db");
    let mut other_kind = event.clone();
    other_kind.kind = AgentChatEventKind::ToolResult;
    let mut other_step = event.clone();
    other_step.metadata["step_index"] = serde_json::json!(8);
    let mut other_call = event.clone();
    other_call.metadata["tool_ordinal"] = serde_json::json!(1);
    let sources = [event, other_database, other_kind, other_step, other_call]
        .map(|event| source_record_from_chat_event(&event, 1).unwrap().source_id);
    assert_eq!(
        sources
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        sources.len()
    );
}

#[test]
fn antigravity_legacy_retry_preserves_the_published_row_with_session_enrichment() {
    let archived = antigravity_event();
    let mut published =
        super::records::fallback_source_record_from_chat_event(&archived, 41).unwrap();
    published.cursor = Some("17".to_string());
    let mut retry = archived.clone();
    retry.sequence = Some(90);
    retry.metadata["provider_session_id"] = serde_json::json!("conversation-one");
    retry.metadata["raw_type"] = serde_json::json!("updated_tool_name");
    retry.metadata["hash"] = serde_json::json!("new-payload-version");
    retry.path = Some("updated-tool-target.txt".to_string());
    assert_eq!(
        super::antigravity_sources::legacy_source_for_retry(
            &retry,
            Some(&archived),
            41,
            &published
        )
        .unwrap(),
        published
    );
}

#[test]
fn antigravity_legacy_retry_rejects_unproven_identity_and_explicit_cursor_changes() {
    let archived = antigravity_event();
    let published = super::records::fallback_source_record_from_chat_event(&archived, 41).unwrap();
    let mutations = [
        ("log_path", serde_json::json!("conversations/other.db")),
        ("step_index", serde_json::json!(8)),
        ("tool_ordinal", serde_json::json!(1)),
        ("provider_session_id", serde_json::json!("foreign-session")),
        ("cursor", serde_json::json!("physical-provider-cursor")),
    ];
    for (key, value) in mutations {
        let mut retry = archived.clone();
        retry.metadata[key] = value;
        assert!(
            super::antigravity_sources::legacy_source_for_retry(
                &retry,
                Some(&archived),
                41,
                &published
            )
            .is_err(),
            "changed {key} must not reuse a legacy source"
        );
    }
    let mut another_event = archived.clone();
    another_event.id = "another-observation".to_string();
    assert!(super::antigravity_sources::legacy_source_for_retry(
        &another_event,
        Some(&archived),
        41,
        &published
    )
    .is_err());
    assert!(
        super::antigravity_sources::legacy_source_for_retry(&archived, None, 41, &published)
            .is_err()
    );
    let mut corrupt = published.clone();
    corrupt.source_kind = "provider_log".to_string();
    assert!(super::antigravity_sources::legacy_source_for_retry(
        &archived,
        Some(&archived),
        41,
        &corrupt
    )
    .is_err());
}

#[test]
fn antigravity_native_sources_preserve_broker_and_watch_source_ownership() {
    let mut brokered = antigravity_event();
    brokered.metadata["sender_agent_id"] = serde_json::json!("sender");
    let source = source_record_from_chat_event(&brokered, 3).unwrap();
    assert_eq!(source.source_id, "agent:sender");
    assert_eq!(source.source_kind, "wardian_agent");

    let mut watch = antigravity_event();
    watch.id = "agent-1:watch_native:observation".to_string();
    watch.metadata["transcript_cursor"] = serde_json::json!("watch-cursor");
    let source = source_record_from_chat_event(&watch, 3).unwrap();
    assert_eq!(source.source_id, format!("watch:{}", watch.id));
    assert_eq!(source.cursor, None);
}

fn antigravity_event() -> AgentChatEvent {
    let mut event = source_event("agent-1:antigravity_tool:stable", "tool arguments");
    event.provider = "antigravity".to_string();
    event.kind = AgentChatEventKind::ToolCall;
    event.source = Some("conversation_database".to_string());
    event.sequence = Some(3);
    event.path = Some("a-tool-target.txt".to_string());
    event.metadata = serde_json::json!({
        "provider_log": true,
        "log_path": "conversations/conversation-one.db",
        "step_index": 7,
        "provider_step_type": 15,
        "tool_ordinal": 0,
        "raw_type": "run_command"
    });
    event
}

fn watch_event() -> AgentChatEvent {
    let mut event = source_event("agent-1:0000000000000006:model", "Completed the change.");
    event.source = Some("model".to_string());
    event.sequence = Some(5);
    event.metadata = serde_json::json!({
        "transcript_cursor": "agent-1:0000000000000006",
        "raw_role": "assistant",
    });
    event
}

fn archive_context() -> ConversationArchiveContext {
    ConversationArchiveContext {
        agent_id: "agent-1".to_string(),
        agent_name: "CoderOne".to_string(),
        agent_class: "Coder".to_string(),
        workspace: "<absolute-workspace-path>".to_string(),
        provider: "codex".to_string(),
        provider_session_ids: vec!["session-one".to_string()],
        provider_source_key: Some("codex:session:session-one".to_string()),
    }
}

fn source_event(id: &str, text: &str) -> AgentChatEvent {
    AgentChatEvent {
        id: id.to_string(),
        session_id: "agent-1".to_string(),
        provider: "codex".to_string(),
        kind: AgentChatEventKind::Message,
        role: Some(AgentChatRole::Assistant),
        text: Some(text.to_string()),
        title: None,
        status: None,
        turn_id: None,
        source: Some("response_item".to_string()),
        command: None,
        exit_code: None,
        path: None,
        language: None,
        created_at: Some("2026-06-15T00:00:00.000Z".to_string()),
        sequence: None,
        metadata: serde_json::json!({
            "provider_session_id": "session-one",
            "raw_type": "message"
        }),
    }
}

fn isolated_home() -> (tokio::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    let guard = crate::utils::wardian_test_env_lock();
    let temp = tempfile::tempdir().expect("temp dir");
    std::env::set_var("WARDIAN_HOME", temp.path());
    (guard, temp)
}

//! The operator record repairs an existing stopped adoption through normal grant admission.
use super::*;
use wardian_core::conversations::{self, ConversationNarrativeRecord, ConversationSourceRecord};
use wardian_core::models::chat::AgentChatEvent;

fn omit_slot(f: &Fixture, sequence: u64) {
    let narrative = f.archive_dir.join("conversation.jsonl");
    let mut records: Vec<ConversationNarrativeRecord> =
        conversations::read_jsonl_records(&narrative).unwrap();
    let removed = records
        .iter()
        .find(|record| record.seq == sequence)
        .unwrap()
        .clone();
    records.retain(|record| record.seq != sequence);
    let events_path = f.archive_dir.join("events.jsonl");
    let mut events: Vec<AgentChatEvent> = conversations::read_jsonl_records(&events_path).unwrap();
    events.retain(|event| !removed.event_refs.contains(&event.id));
    let sources_path = f.archive_dir.join("sources.jsonl");
    let mut sources: Vec<ConversationSourceRecord> =
        conversations::read_jsonl_records(&sources_path).unwrap();
    sources.retain(|source| !removed.source_refs.contains(&source.source_id));
    conversations::write_jsonl_atomic(&narrative, &records).unwrap();
    conversations::write_jsonl_atomic(&events_path, &events).unwrap();
    conversations::write_jsonl_atomic(&sources_path, &sources).unwrap();
    let turns = super::super::super::derive_turn_records(
        &f.request.conversation_id,
        &records,
        &events,
        &sources,
        true,
    );
    conversations::write_jsonl_atomic(&f.archive_dir.join("turns.jsonl"), &turns).unwrap();
    let manifest_path = f.archive_dir.join("manifest.json");
    let mut manifest: conversations::ConversationManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest.record_count = records.len() as u64;
    manifest.turn_count = turns.len() as u64;
    conversations::write_json_atomic(&manifest_path, &manifest).unwrap();
}

fn approve(f: &Fixture, sequence: u64) -> wardian_core::control::ArchiveVacancyRequest {
    let request = wardian_core::control::ArchiveVacancyRequest {
        conversation_id: f.request.conversation_id.clone(),
        sequence,
        authorization_id: uuid::Uuid::new_v4().to_string(),
        approval_reference: "isolated-fixture-task".into(),
        approval_text: format!("Approve the proven never-written slot {sequence}"),
    };
    let result = f
        .archive
        .authorize_vacancy(&f.admission.context.agent_id, request.clone())
        .unwrap();
    assert!(result.created && result.adoption_regrant_required);
    request
}

fn grant_and_finish(f: &Fixture) {
    let mut grant = f.request.clone();
    grant.authorization_id = uuid::Uuid::new_v4().to_string();
    let path = job_path(&f.admission.context.agent_id, &grant.authorization_id).unwrap();
    f.archive
        .authorize_adoption(&f.admission, grant, None, "test-operator".into())
        .unwrap();
    for _ in 0..32 {
        if !f.archive.advance_adoption(&f.admission).unwrap() {
            break;
        }
    }
    let job: AdoptionWork = bounded_json(&path, JOB_BYTES).unwrap();
    assert_eq!(job.status, "complete", "{:?}", job.reason);
}

#[test]
fn adoption_vacancy_regrant_keeps_the_committed_mirror_head() {
    let (_guard, temp) = super::super::super::tests::isolated_home();
    let f = fixture(temp.path());
    for text in ["omitted", "right neighbour"] {
        f.archive
            .append_delivered_input_with_context(f.admission.context.clone(), text, None)
            .unwrap();
    }
    grant_and_finish(&f);
    // Older archives can contain separate physical owners for one user turn.
    for (seq, source, raw) in [
        (5, "response_item", "message"),
        (6, "event_msg", "user_message"),
    ] {
        let event: AgentChatEvent = serde_json::from_value(serde_json::json!({
            "id":format!("native-{seq}"),"session_id":f.admission.context.agent_id,
            "provider":"codex","kind":"message","role":"user","text":"another request",
            "source":source, "metadata":{"provider_log":true,"raw_type":raw,
                "log_path":"synthetic","input_origin":"human_input","input_purpose":"request",
                "provider_turn_id":"one","request_root_id":format!("root-{seq}")}
        }))
        .unwrap();
        let mut row = super::super::super::narrative_from_chat_event(&event, seq).unwrap();
        row.source_refs.clear();
        conversations::append_jsonl_record(&f.archive_dir.join("events.jsonl"), &event).unwrap();
        conversations::append_jsonl_record(&f.archive_dir.join("conversation.jsonl"), &row)
            .unwrap();
    }
    omit_slot(&f, 2);
    approve(&f, 2);
    grant_and_finish(&f);
    let report = wardian_core::archive_vacancy::inspect_vacancy(
        &f.archive_dir,
        &f.request.conversation_id,
        2,
    )
    .unwrap();
    assert!(report.eligible, "{:?}", report.rules);
    assert_eq!(report.committed_head_sequence, 6);
    // Once a later physical member exists the optional historical merge can
    // proceed. Its reservation still cannot supply a physical head or count.
    f.archive
        .append_delivered_input_with_context(f.admission.context.clone(), "later input", None)
        .unwrap();
    grant_and_finish(&f);
    let (_, records) = f.archive.show(&f.request.conversation_id).unwrap();
    assert_eq!(
        records.iter().map(|row| row.seq).collect::<Vec<_>>(),
        [1, 3, 4, 5, 7]
    );
    assert!(records
        .iter()
        .find(|row| row.seq == 5)
        .unwrap()
        .event_refs
        .contains(&"native-6".to_string()));
}

#[test]
fn adoption_vacancy_regrant_is_inert_for_an_assistant_neighbour() {
    use std::io::Write;
    let (_guard, temp) = super::super::super::tests::isolated_home();
    let mut f = fixture(temp.path());
    let mut source = std::fs::OpenOptions::new()
        .append(true)
        .open(&f.source)
        .unwrap();
    writeln!(
        source,
        "{}",
        serde_json::json!({"type":"response_item","payload":{
        "type":"message","role":"assistant","phase":"final_answer",
        "content":[{"type":"output_text","text":"fixture answer"}]}})
    )
    .unwrap();
    f.request.end_offset = source.metadata().unwrap().len();
    drop(source);
    grant_and_finish(&f);
    assert_eq!(imported(&f).len(), 2);
    for text in ["omitted", "right neighbour"] {
        f.archive
            .append_delivered_input_with_context(f.admission.context.clone(), text, None)
            .unwrap();
    }
    omit_slot(&f, 4);
    let approval = approve(&f, 4);
    let before = std::fs::read(f.archive_dir.join("events.jsonl")).unwrap();
    let ledger = std::fs::read(f.archive_dir.join("vacancies.jsonl")).unwrap();
    // A previous writer rejected the proposed enrichment before replacing
    // any files. Its terminal diagnostic survives restart.
    let context = &f.admission.context;
    let status = conversations::archive_capture_status_path(&context.agent_id).unwrap();
    let mut stop = conversations::ArchiveSequenceGap {
        conversation_id: approval.conversation_id.clone(),
        provider_source_key: Some("another-source".into()),
        sequence: approval.sequence,
        vacancy_rule: Some("neighbour_hashes_match".into()),
    };
    conversations::write_json_atomic(&status, &stop).unwrap();
    let retry = |request| f.archive.authorize_vacancy(&context.agent_id, request);
    assert!(retry(approval.clone()).is_err());
    assert!(status.exists());
    stop.provider_source_key
        .clone_from(&context.provider_source_key);
    conversations::write_json_atomic(&status, &stop).unwrap();
    let mut changed = approval.clone();
    changed.approval_text.push('!');
    assert!(retry(changed).is_err());
    assert!(status.exists());
    let response = retry(approval).unwrap();
    assert!(!response.created && response.adoption_regrant_required);
    assert!(!status.exists());
    assert_eq!(
        std::fs::read(f.archive_dir.join("vacancies.jsonl")).unwrap(),
        ledger
    );
    grant_and_finish(&f);
    assert_eq!(
        std::fs::read(f.archive_dir.join("events.jsonl")).unwrap(),
        before
    );
    assert_eq!(imported(&f).len(), 2);
}

#[test]
fn stopped_adoption_resumes_after_approved_vacancy_and_normal_regrant() {
    let (_guard, temp) = super::super::super::tests::isolated_home();
    let f = fixture(temp.path());
    for text in ["never-written fixture slot", "physical next neighbour"] {
        f.archive
            .append_delivered_input_with_context(f.admission.context.clone(), text, None)
            .unwrap();
    }
    omit_slot(&f, 2);
    f.archive
        .authorize_adoption(
            &f.admission,
            f.request.clone(),
            None,
            "test-operator".into(),
        )
        .unwrap();
    assert!(!f.archive.advance_adoption(&f.admission).unwrap());
    assert!(!f
        .archive
        .has_pending_adoption(&f.admission.context.agent_id)
        .unwrap());
    assert_eq!(
        f.archive
            .archive_sequence_gap(&f.admission.context)
            .unwrap()
            .unwrap()
            .sequence,
        2
    );
    let names = [
        "manifest.json",
        "conversation.jsonl",
        "events.jsonl",
        "sources.jsonl",
        "turns.jsonl",
    ];
    let before = names.map(|name| std::fs::read(f.archive_dir.join(name)).unwrap());
    let report = wardian_core::archive_vacancy::inspect_vacancy(
        &f.archive_dir,
        &f.request.conversation_id,
        2,
    )
    .unwrap();
    assert!(report.eligible, "{:?}", report.rules);
    assert!(!f.archive_dir.join("vacancies.jsonl").exists());
    approve(&f, 2);
    assert!(f
        .archive
        .archive_sequence_gap(&f.admission.context)
        .unwrap()
        .is_none());
    for (name, bytes) in names.into_iter().zip(before) {
        assert_eq!(std::fs::read(f.archive_dir.join(name)).unwrap(), bytes);
    }
    let capture = f
        .archive_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("conversation-capture.json");
    assert_eq!(std::fs::read(capture).unwrap(), f.capture_bytes);
    grant_and_finish(&f);
    assert!(!f
        .archive
        .has_pending_adoption(&f.admission.context.agent_id)
        .unwrap());
    let (_, visible) = f.archive.show(&f.request.conversation_id).unwrap();
    assert!(visible
        .iter()
        .any(|record| record.text.as_deref() == Some("authorized prompt")));
    assert!(!visible.iter().any(|record| record.seq == 2));
    assert_eq!(
        wardian_core::archive_vacancy::validate_vacancies(
            &f.archive_dir,
            &f.request.conversation_id
        )
        .unwrap()
        .into_iter()
        .collect::<Vec<_>>(),
        [2]
    );
}

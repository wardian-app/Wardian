use super::*;
use crate::control::{
    InteractionBodyRef, InteractionRecord, InteractionStatus, InteractionTriggerPolicy,
};
use crate::db::agent_messaging as messaging;

const SENDER: &str = "e5dde0ac-8105-4448-9c0d-e25a51555977";
const RECIPIENT: &str = "a08d09b7-4950-42a2-b156-a781046726e5";
const PEER: &str = "200c1197-992a-4bc1-af3a-7fc7c78b8e8c";
const NOW: &str = "2026-12-23T00:00:00Z";
const PRIVATE: &str = "private fixture text must never reach the report";

fn fixture(
    conn: &Connection,
    id: &str,
    sender: Option<&str>,
    targets: &[&str],
    parent: Option<&str>,
) {
    crate::db::upsert_interaction_record_with_conn(
        conn,
        &InteractionRecord {
            id: id.into(),
            kind: InteractionKind::Message,
            sender_session_id: sender.map(str::to_owned),
            target_session_ids: targets.iter().map(|id| (*id).into()).collect(),
            status: InteractionStatus::Delivered,
            trigger_policy: InteractionTriggerPolicy::StartTurn,
            body_ref: InteractionBodyRef::Inline {
                body: PRIVATE.into(),
            },
            parent_interaction_id: parent.map(str::to_owned),
            created_at: NOW.into(),
            updated_at: NOW.into(),
            completed_at: None,
        },
    )
    .unwrap();
}

fn setup(conn: &Connection) {
    crate::db::run_migrations(conn).unwrap();
}

fn lookup(kind: SubjectKind, id: &str) -> CausalQuery {
    CausalQuery {
        kind,
        id: id.into(),
        after_attempt: None,
        attempt_limit: None,
    }
}

#[test]
fn fanout_attempt_pages_and_parent_records_are_independently_authorized_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.sqlite");
    let conn = Connection::open(&path).unwrap();
    setup(&conn);
    fixture(&conn, "parent", Some(SENDER), &[PEER], None);
    fixture(
        &conn,
        "fanout",
        Some(SENDER),
        &[RECIPIENT, PEER],
        Some("parent"),
    );
    for (id, target) in [
        ("attempt-a", RECIPIENT),
        ("attempt-b", PEER),
        ("attempt-c", RECIPIENT),
    ] {
        conn.execute("INSERT INTO interaction_delivery_attempts
            (id,interaction_id,target_session_id,generation,runtime_state,delivery_state,reason,created_at,updated_at)
            VALUES(?1,'fanout',?2,2,?3,'delivered',?3,?4,?4)", params![id,target,PRIVATE,NOW]).unwrap();
    }
    let viewer = Viewer::ManagedAgent(RECIPIENT);
    let mut request = lookup(SubjectKind::Interaction, "fanout");
    request.attempt_limit = Some(1);
    let first = read(&conn, viewer, &request).unwrap();
    assert_eq!(first.attempts[0].evidence.id, "attempt-a");
    assert_eq!(
        first.attempts[0].target_agent_id.as_deref(),
        Some(RECIPIENT)
    );
    assert_eq!(first.next_attempt.as_deref(), Some("attempt-a"));
    assert_eq!(first.parent, None);
    assert_eq!(first.origin, CausalOrigin::Unknown);
    let json = serde_json::to_string(&first).unwrap();
    for private in [PRIVATE, PEER, "attempt-b"] {
        assert!(!json.contains(private));
    }
    let denied = read(&conn, viewer, &lookup(SubjectKind::Interaction, "parent")).unwrap_err();
    let missing = read(&conn, viewer, &lookup(SubjectKind::Interaction, "missing")).unwrap_err();
    assert_eq!(
        (denied.code, denied.message),
        (missing.code, missing.message)
    );
    let peer = read(&conn, Viewer::ManagedAgent(PEER), &request).unwrap();
    assert_eq!(peer.parent.unwrap().id, "parent");
    assert_eq!(peer.attempts[0].evidence.id, "attempt-b");
    request.after_attempt = Some("attempt-b".into());
    assert_eq!(
        read(&conn, viewer, &request).unwrap_err().code,
        "invalid_cursor"
    );

    drop(conn);
    let conn = Connection::open(&path).unwrap();
    setup(&conn);
    request.after_attempt = first.next_attempt;
    let second = read(&conn, viewer, &request).unwrap();
    assert_eq!(second.attempts[0].evidence.id, "attempt-c");
    assert_eq!(second.next_attempt, None);
}

#[test]
fn real_task_settlement_retains_its_authority_over_a_late_provider_result() {
    let conn = Connection::open_in_memory().unwrap();
    setup(&conn);
    let task = messaging::admit(
        &conn,
        messaging::Admission {
            sender: SENDER,
            recipient: RECIPIENT,
            message: PRIVATE,
            idempotency_key: None,
            task: true,
            generation: 1,
        },
    )
    .unwrap()
    .record;
    let claim = messaging::claim_next_task(&conn, RECIPIENT, 1)
        .unwrap()
        .unwrap();
    let binding = messaging::bind_task_turn(
        &conn,
        &claim,
        "codex",
        "private-thread",
        "private-turn",
        "start",
    )
    .unwrap();
    let replied = messaging::reply(&conn, RECIPIENT, &task.id, ReplyStatus::Done, PRIVATE).unwrap();
    let request = lookup(SubjectKind::Interaction, &task.id);
    let viewer = Viewer::ManagedAgent(SENDER);
    let settled = read(&conn, viewer, &request).unwrap();
    assert_eq!(settled.reply.as_ref().unwrap().status, ReplyStatus::Done);
    assert_eq!(
        settled.origin,
        CausalOrigin::Agent {
            agent_id: SENDER.into()
        }
    );
    assert_eq!(
        settled.authority.unwrap().kind,
        EvidenceKind::ManagedAdmission
    );
    assert_eq!(settled.supersession, Supersession::Unknown);

    messaging::record_task_turn_outcome(&conn, &binding, ReplyStatus::Failed, PRIVATE).unwrap();
    assert!(messaging::publish_task_turn_outcome(&conn, &binding)
        .unwrap()
        .is_none());
    let late = read(&conn, viewer, &request).unwrap();
    assert_eq!(late.reply, settled.reply);
    assert_eq!(
        late.supersession,
        Supersession::ConflictingTurnOutcomeDisregarded {
            evidence: evidence(EvidenceKind::TaskTurn, &task.id),
        }
    );
    let reply_report = read(
        &conn,
        viewer,
        &lookup(SubjectKind::Interaction, &replied.record.id),
    )
    .unwrap();
    assert_eq!(reply_report.parent.unwrap().id, task.id);
    let json = serde_json::to_string(&late).unwrap();
    for private in [
        PRIVATE,
        "private-thread",
        "private-turn",
        &binding.claim_token,
    ] {
        assert!(!json.contains(private));
    }
}

#[test]
fn only_exact_existing_host_and_user_admissions_establish_origin() {
    let conn = Connection::open_in_memory().unwrap();
    setup(&conn);
    let host =
        messaging::admit_host_automation_task(&conn, "run-1", "worker", RECIPIENT, PRIVATE, 1)
            .unwrap();
    let request = lookup(SubjectKind::Interaction, &host.record.id);
    let report = read(&conn, Viewer::ManagedAgent(RECIPIENT), &request).unwrap();
    assert_eq!(
        report.origin,
        CausalOrigin::Automation {
            run_id: "run-1".into(),
            node_id: "worker".into()
        }
    );
    assert_eq!(
        report.authority.unwrap().kind,
        EvidenceKind::AutomationAdmission
    );
    assert!(read(
        &conn,
        Viewer::AutomationNode {
            blueprint_id: "demo",
            run_id: "run-1",
            node_id: "other",
            interaction_id: Some(&host.record.id),
        },
        &request
    )
    .is_err());
    assert!(read(
        &conn,
        Viewer::AutomationNode {
            blueprint_id: "demo",
            run_id: "run-1",
            node_id: "worker",
            interaction_id: Some(&host.record.id),
        },
        &request
    )
    .is_ok());

    let other =
        messaging::admit_host_automation_task(&conn, "run-1", "worker", PEER, PRIVATE, 1).unwrap();
    conn.execute(
        "UPDATE interactions SET parent_interaction_id=?1 WHERE id=?2",
        params![other.record.id, host.record.id],
    )
    .unwrap();
    let viewer = Viewer::AutomationNode {
        blueprint_id: "demo",
        run_id: "run-1",
        node_id: "worker",
        interaction_id: Some(&host.record.id),
    };
    assert!(read(&conn, viewer, &request).unwrap().parent.is_none());
    assert_eq!(
        read(
            &conn,
            viewer,
            &lookup(SubjectKind::Interaction, &other.record.id)
        )
        .unwrap_err()
        .code,
        "not_found",
    );

    fixture(&conn, "user-send", None, &[RECIPIENT], None);
    let viewer = Viewer::ManagedAgent(RECIPIENT);
    let request = lookup(SubjectKind::Interaction, "user-send");
    assert_eq!(
        read(&conn, viewer, &request).unwrap().origin,
        CausalOrigin::Unknown
    );
    conn.execute("INSERT INTO remote_client_message_operations
        (operation_id,namespace_id,request_uuid,device_id,client_origin,audience,gateway_origin,target_session_id,
         payload_hash,text,input_mode,delivery_state,accepted_at,updated_at,idempotency_expires_at_ms,native_intent_id)
        VALUES('user-send',?1,'req',?1,?1,?1,?1,?2,?1,?1,'message','admitted',?3,?3,0,'user-send')",
        params![PRIVATE, RECIPIENT, NOW]).unwrap();
    let user = read(&conn, viewer, &request).unwrap();
    assert_eq!(user.origin, CausalOrigin::User);
    assert_eq!(
        user.authority.unwrap().kind,
        EvidenceKind::RemoteUserAdmission
    );
    assert!(read(&conn, Viewer::ManagedAgent(PEER), &request).is_err());
}

#[test]
fn worker_links_require_the_same_root_or_exact_run_node_and_retention() {
    let conn = Connection::open_in_memory().unwrap();
    setup(&conn);
    // A cross-root fixture exercises the reader even when a legacy writer has
    // persisted a link that the current roots cannot both inspect.
    for (worker, root, parent, node, status, attempt) in [
        ("automation", None, None, "node", "failed", Some(3)),
        ("foreign", Some(PEER), None, "other", "running", None),
        (
            "child",
            Some(RECIPIENT),
            Some("foreign"),
            "node",
            "running",
            None,
        ),
        (
            "grandchild",
            Some(RECIPIENT),
            Some("child"),
            "node",
            "running",
            None,
        ),
        ("expired", Some(RECIPIENT), None, "node", "failed", None),
    ] {
        let kind = if root.is_none() {
            "automation"
        } else {
            "provider_child"
        };
        conn.execute("INSERT INTO temporary_workers(worker_id,kind,provider,workspace,root_agent_id,parent_worker_id,
            blueprint_id,run_id,node_id,attempt,runtime_session_id,state,capabilities_json,coverage,requested_at,last_observed_at,error)
            VALUES(?1,?2,'codex',?3,?4,?5,'demo','run-1',?6,?7,?3,?8,'{}','test',?9,?9,?3)",
            params![worker,kind,PRIVATE,root,parent,node,attempt,status,NOW]).unwrap();
    }
    let viewer = Viewer::ManagedAgent(RECIPIENT);
    let child = read(&conn, viewer, &lookup(SubjectKind::Worker, "child")).unwrap();
    assert_eq!(child.parent, None);
    assert_eq!(
        read(&conn, viewer, &lookup(SubjectKind::Worker, "grandchild"))
            .unwrap()
            .parent
            .unwrap()
            .id,
        "child"
    );
    for invisible in ["foreign", "automation", "expired"] {
        assert_eq!(
            read(&conn, viewer, &lookup(SubjectKind::Worker, invisible))
                .unwrap_err()
                .code,
            "not_found"
        );
    }
    let owner = Viewer::AutomationNode {
        blueprint_id: "demo",
        run_id: "run-1",
        node_id: "node",
        interaction_id: None,
    };
    let run = read(&conn, owner, &lookup(SubjectKind::Worker, "automation")).unwrap();
    assert!(matches!(
        run.subject,
        CausalSubject::Worker {
            attempt_number: Some(3),
            ..
        }
    ));
    assert!(!serde_json::to_string(&run).unwrap().contains(PRIVATE));
    assert!(read(&conn, owner, &lookup(SubjectKind::Worker, "foreign")).is_err());
}

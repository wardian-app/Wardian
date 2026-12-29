use super::*;
use crate::control::test_support::TestWardianHome;
use wardian_core::agent_lifecycle_intent::{record_agent_pause, PauseTarget};
use wardian_core::conversation_lease::{load_leases_checked, save_leases, ConversationLease};

#[tokio::test]
async fn recovery_checks_each_hold_scope_and_syncs_authorization_before_confirmation() {
    let home = TestWardianHome::in_memory_async().await;
    let agent_id = Uuid::from_u128(1);
    let id = agent_id.to_string();
    let old_host = Uuid::from_u128(2);
    let current_host = Uuid::from_u128(3);
    let config = AgentConfig {
        session_id: id.clone(),
        session_name: "Synthetic Codex".into(),
        provider: "codex".into(),
        resume_session: Some("recorded-thread".into()),
        ..Default::default()
    };
    let mut changed_before_inspection = config.clone();
    changed_before_inspection.resume_session = Some("replacement-thread".into());
    assert!(match_original_thread(&changed_before_inspection, "recorded-thread").is_err());
    let source = CapturedConfig {
        identity: Arc::new(Mutex::new(config.clone())),
        saved: config,
    };
    let observed = record_agent_pause(
        &id,
        None,
        PauseTarget {
            host_incarnation: *old_host.as_bytes(),
            runtime_generation: Some(2),
        },
    )
    .unwrap();
    let audit = Authorization {
        schema: 1,
        event: "stranded_pause_exit_authorized",
        authorization_id: "synthetic-auth".into(),
        authorized_at: chrono::Utc::now().to_rfc3339(),
        operator_os_identity: "synthetic-operator".into(),
        managed_actor: None,
        operator_verified_exit: true,
        agent_id,
        original_provider_session: "recorded-thread".into(),
        pause: read_target(&id, current_host).unwrap(),
        exit_evidence_ref: "incident-verified-tree-exit".into(),
        outcome: "authorization_only",
    };
    let lease = acquire_agent_lifecycle_transition_lease_for_identity(
        &id,
        "Synthetic Codex",
        "codex",
        "recorded-thread",
        "test-recover-pause",
    )
    .unwrap();
    let path = home
        .path()
        .join("agents")
        .join(&id)
        .join("lifecycle-history.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let base = load_leases_checked().unwrap();
    assert_eq!(base.len(), 1);
    let authorize = || {
        commit_recovery(
            home.path(),
            current_host,
            &source,
            lease.owner(),
            &audit,
            |agent, thread| {
                assert_eq!(agent, Uuid::from_u128(1).to_string());
                assert_eq!(thread, "recorded-thread");
                Ok(())
            },
        )
    };
    for (agent, thread) in [
        (id.as_str(), "another-thread"),
        ("another-agent", "recorded-thread"),
    ] {
        let hold = ConversationLease {
            agent_id: agent.into(),
            resume_session: thread.into(),
            acquisition_id: "synthetic-prior-hold".into(),
            owner_kind: "prior_provider_hold".into(),
            owner_id: "previous".into(),
            mode: "uncertain_previous_provider".into(),
            ..base[0].clone()
        };
        save_leases(&[base[0].clone(), hold.clone()]).unwrap();
        assert!(authorize().is_err());
        assert_eq!(load_leases_checked().unwrap(), vec![base[0].clone(), hold]);
        assert!(!path.exists());
    }
    save_leases(&base).unwrap();
    assert!(commit_recovery(
        home.path(),
        current_host,
        &source,
        lease.owner(),
        &audit,
        |_, _| Err("incomplete process scan".into()),
    )
    .is_err());
    assert!(!path.exists());
    source.identity.lock().unwrap().resume_session = Some("changed-thread".into());
    assert!(authorize().is_err());
    source.identity.lock().unwrap().resume_session = source.saved.resume_session.clone();
    assert!(!path.exists());
    std::fs::write(&path, b"broken audit tail").unwrap();
    assert!(authorize().is_err());
    assert_eq!(load_agent_lifecycle_intent(&id).unwrap(), Some(observed));
    std::fs::remove_file(&path).unwrap();

    authorize().unwrap();
    let committed = load_agent_lifecycle_intent(&id).unwrap().unwrap();
    assert_eq!(
        committed,
        wardian_core::agent_lifecycle_intent::AgentLifecycleRecord {
            pause_stop_confirmed: true,
            ..observed
        }
    );
    let bytes = std::fs::read(&path).unwrap();
    let entry: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(entry["pause"], serde_json::to_value(&audit.pause).unwrap());
    assert_eq!(entry["exit_evidence_ref"], audit.exit_evidence_ref);
    assert_eq!(entry["original_provider_session"], "recorded-thread");
    assert_eq!(entry["operator_os_identity"], "synthetic-operator");
    assert_eq!(entry["outcome"], "authorization_only");
    assert!(authorize().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(load_leases_checked().unwrap(), base);
}

use super::*;
use crate::control::test_support::TestWardianHome;
use crate::spawn_operations::persisted_roster;
use std::sync::atomic::Ordering;
use wardian_core::{
    agent_spawn::{self, AgentSpawnRequest, AgentSpawnState},
    db::{self, AgentUpsert},
};

struct Ghost {
    config: AgentConfig,
    input: AgentSpawnRequest,
    request: Request,
}

#[derive(Clone, Copy)]
enum Cut {
    KnownSession,
    Witnessed,
    Unwitnessed,
}

impl Ghost {
    fn seed(home: &Path, cut: Cut) -> Self {
        let native = matches!(cut, Cut::KnownSession).then(agent_spawn::new_operation_id);
        let config = AgentConfig {
            session_id: agent_spawn::new_operation_id(),
            session_name: "isolated-ghost".into(),
            agent_class: "Coder".into(),
            provider: "codex".into(),
            folder: home.to_string_lossy().into_owned(),
            resume_session: native.clone(),
            is_off: true,
            ..Default::default()
        };
        let input = AgentSpawnRequest {
            provider: "codex".into(),
            class: "Coder".into(),
            name: Some(config.session_name.clone()),
            workspace: Some(config.folder.clone()),
            model: None,
            reasoning_effort: None,
        };
        let operation_id = agent_spawn::new_operation_id();
        agent_spawn::admit(&operation_id, &input, &config.session_id, None).unwrap();
        let attempt = agent_spawn::claim_queued(&operation_id)
            .unwrap()
            .unwrap()
            .attempt_id
            .unwrap();
        assert!(agent_spawn::set_prepared_identity(
            &operation_id,
            &attempt,
            "Coder",
            &config.folder
        )
        .unwrap());
        let upstream = home.join("synthetic-codex");
        fs::create_dir_all(&upstream).unwrap();
        let context = serde_json::json!({
            "wardian_home": fs::canonicalize(home).unwrap(),
            "upstream": {"path": fs::canonicalize(upstream).unwrap(), "explicit": true},
        });
        assert!(
            agent_spawn::record_launch_context(&operation_id, &attempt, &context.to_string())
                .unwrap()
        );
        if matches!(cut, Cut::Witnessed) {
            agent_spawn::recover_after_owner_acquired().unwrap();
        } else {
            assert!(agent_spawn::mark_launching(&operation_id, &attempt).unwrap());
            if let Some(native) = &native {
                assert!(
                    agent_spawn::record_provider_session_id(&operation_id, &attempt, native)
                        .unwrap()
                );
            }
            assert!(agent_spawn::mark_outcome_unknown(&operation_id, &attempt).unwrap());
        }
        db::upsert_agent(&AgentUpsert {
            session_id: &config.session_id,
            session_name: &config.session_name,
            description: "",
            agent_class: &config.agent_class,
            provider: "codex",
            workspace: Some(&config.folder),
            project: None,
            is_off: true,
            created_at: None,
        })
        .unwrap();
        let request = Request {
            operation_id,
            expected_attempt: attempt,
            expected_provider_session: native,
            confirm_no_provider_effect: true,
        };
        Self {
            config,
            input,
            request,
        }
    }

    fn spawn_again(&self) -> Result<agent_spawn::Admission, String> {
        agent_spawn::admit(
            &agent_spawn::new_operation_id(),
            &self.input,
            &agent_spawn::new_operation_id(),
            None,
        )
    }

    fn saved(&self, home: &Path, other: &AgentConfig) {
        fs::create_dir_all(home.join("settings")).unwrap();
        let mut other = serde_json::to_value(other).unwrap();
        other["future_fixture_field"] = serde_json::json!({"preserved": true});
        wardian_core::conversations::write_json_atomic(
            &home.join("settings/state.json"),
            &[serde_json::to_value(&self.config).unwrap(), other],
        )
        .unwrap();
    }

    fn projected(&self, home: &Path) -> std::path::PathBuf {
        let projected = home
            .join("agents")
            .join(&self.config.session_id)
            .join("habitat/.codex");
        fs::create_dir_all(&projected).unwrap();
        projected
    }
}

fn ready_state() -> AppState {
    let state = AppState::new();
    state.agent_roster_restored.store(true, Ordering::Release);
    state
}

#[tokio::test]
async fn spawn_abandon_releases_both_database_only_and_saved_ghosts() {
    for saved in [false, true] {
        let home = TestWardianHome::new_async().await;
        let ghost = Ghost::seed(home.path(), Cut::KnownSession);
        let state = ready_state();
        let other = AgentConfig {
            session_id: agent_spawn::new_operation_id(),
            session_name: "untouched".into(),
            ..Default::default()
        };
        if saved {
            ghost.saved(home.path(), &other);
            let projected = ghost.projected(home.path());
            for namespace in ["sessions", "archived_sessions"] {
                let upstream = home.path().join("synthetic-codex").join(namespace);
                fs::create_dir(&upstream).unwrap();
                crate::utils::fs::create_directory_link(&upstream, &projected.join(namespace))
                    .unwrap();
            }
        }
        assert!(agent_spawn::restore_is_excluded(&ghost.config.session_id).unwrap());
        let visible = wardian_core::identity::missing_persisted_agents(&Default::default());
        assert!(visible
            .iter()
            .any(|agent| agent.uuid == ghost.config.session_id));
        let error =
            crate::control::agent_lifecycle::mutation_target(&state, &ghost.config.session_name)
                .await
                .unwrap_err();
        assert_eq!(error.code(), "spawn_outcome_unknown");
        assert!(error.to_string().contains(&ghost.request.operation_id));
        assert!(ghost.spawn_again().unwrap_err().contains("already exists"));
        assert_eq!(
            agent_spawn::get(&ghost.request.operation_id)
                .unwrap()
                .unwrap()
                .provider_session_id
                .as_deref(),
            ghost.request.expected_provider_session.as_deref()
        );

        db::record_event(&ghost.config.session_id, "status", "{}").unwrap();
        let receipt = abandon_with(&state, ghost.request.clone(), check_provider_authorities)
            .await
            .unwrap();
        let operation = agent_spawn::get(&ghost.request.operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(operation.state, AgentSpawnState::Failed);
        assert_eq!(
            operation.error_code.as_deref(),
            Some("spawn_abandoned_by_operator")
        );
        assert!(
            wardian_core::identity::missing_persisted_agents(&Default::default())
                .iter()
                .all(|agent| agent.uuid != ghost.config.session_id)
        );
        let remaining = persisted_roster().unwrap();
        assert_eq!(remaining.len(), usize::from(saved));
        if saved {
            assert_eq!(remaining[0].session_id, other.session_id);
            let raw: serde_json::Value =
                serde_json::from_slice(&fs::read(home.path().join("settings/state.json")).unwrap())
                    .unwrap();
            assert_eq!(raw[0]["future_fixture_field"]["preserved"], true);
        }
        assert!(ghost.spawn_again().unwrap().created);
        let event_count: u32 = db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM events WHERE session_id=?1",
                [&ghost.config.session_id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
        assert_eq!(event_count, 1);
        assert_eq!(
            abandon_with(&state, ghost.request, |_, _| panic!(
                "receipt must precede inspection"
            ))
            .await
            .unwrap(),
            receipt
        );
    }
}

#[tokio::test]
async fn spawn_abandon_refuses_positive_provider_evidence_and_unreadable_stores() {
    let home = TestWardianHome::new_async().await;
    let ghost = Ghost::seed(home.path(), Cut::KnownSession);
    let state = ready_state();
    let upstream = home.path().join("synthetic-codex");
    let folder = upstream.join("archived_sessions");
    fs::create_dir_all(&folder).unwrap();
    let rollout = folder.join(format!(
        "rollout-2026-11-01T00-00-00-{}.jsonl",
        ghost.request.expected_provider_session.as_deref().unwrap()
    ));
    fs::write(&rollout, b"even a torn matching rollout blocks").unwrap();
    let run = || abandon_with(&state, ghost.request.clone(), check_provider_authorities);
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_abandon_provider_effect"
    );
    fs::remove_file(rollout).unwrap();
    let database = upstream.join("state_5.sqlite");
    fs::write(&database, b"broken index").unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_abandon_provider_unverified"
    );
    fs::remove_file(&database).unwrap();
    let conn = rusqlite::Connection::open(database).unwrap();
    conn.execute("CREATE TABLE threads (id TEXT PRIMARY KEY)", [])
        .unwrap();
    conn.execute(
        "INSERT INTO threads VALUES (?1)",
        [&ghost.request.expected_provider_session],
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_abandon_provider_effect"
    );
    assert!(ghost.spawn_again().unwrap_err().contains("already exists"));
    assert_eq!(
        agent_spawn::get(&ghost.request.operation_id)
            .unwrap()
            .unwrap()
            .state,
        AgentSpawnState::OutcomeUnknown
    );
}

#[tokio::test]
async fn spawn_abandon_validates_the_attempt_and_rolls_back_if_the_roster_write_fails() {
    let home = TestWardianHome::new_async().await;
    let ghost = Ghost::seed(home.path(), Cut::KnownSession);
    let state = ready_state();
    let mut stale = ghost.request.clone();
    stale.expected_attempt = agent_spawn::new_operation_id();
    let unreachable = |_: &Path, _: &Plan| panic!("invalid request reached provider checks");
    assert_eq!(
        abandon_with(&state, stale, unreachable)
            .await
            .unwrap_err()
            .code,
        "spawn_recovery_attempt_changed"
    );
    let mut unconfirmed = ghost.request.clone();
    unconfirmed.confirm_no_provider_effect = false;
    assert_eq!(
        abandon_with(&state, unconfirmed, unreachable)
            .await
            .unwrap_err()
            .code,
        "spawn_abandon_confirmation_required"
    );

    let Admission::Pending(plan) = abandon::admit(&ghost.request).unwrap() else {
        panic!()
    };
    let lease = crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity(
        &ghost.config.session_id,
        &ghost.config.session_name,
        "codex",
        ghost.request.expected_provider_session.as_deref().unwrap(),
        "spawn-abandon",
    )
    .unwrap();
    assert_eq!(
        abandon::commit(&ghost.request, &plan, &lease, || Err(saved_unverified())).unwrap_err(),
        saved_unverified()
    );
    assert_eq!(
        agent_spawn::get(&ghost.request.operation_id)
            .unwrap()
            .unwrap()
            .state,
        AgentSpawnState::OutcomeUnknown
    );
    assert!(
        wardian_core::identity::missing_persisted_agents(&Default::default())
            .iter()
            .any(|agent| agent.uuid == ghost.config.session_id)
    );
    assert!(ghost.spawn_again().is_err());
    assert!(matches!(
        abandon::admit(&ghost.request).unwrap(),
        Admission::Pending(_)
    ));
}

#[tokio::test]
async fn spawn_abandon_requires_a_pre_effect_witness_when_the_native_id_is_missing() {
    for cut in [Cut::Witnessed, Cut::Unwitnessed] {
        let home = TestWardianHome::new_async().await;
        let ghost = Ghost::seed(home.path(), cut);
        let result = abandon_with(
            &ready_state(),
            ghost.request.clone(),
            check_provider_authorities,
        )
        .await;
        if matches!(cut, Cut::Witnessed) {
            assert_eq!(result.unwrap().provider_session_id, None);
            assert!(ghost.spawn_again().unwrap().created);
        } else {
            assert_eq!(
                result.unwrap_err().code,
                "spawn_recovery_launch_absence_unverified"
            );
            assert!(ghost.spawn_again().is_err());
        }
    }
}

#[tokio::test]
async fn spawn_abandon_preserves_a_conflicting_saved_only_name() {
    let home = TestWardianHome::new_async().await;
    let ghost = Ghost::seed(home.path(), Cut::KnownSession);
    let other = AgentConfig {
        session_id: agent_spawn::new_operation_id(),
        session_name: ghost.config.session_name.to_ascii_uppercase(),
        ..Default::default()
    };
    ghost.saved(home.path(), &other);
    let result = abandon_with(&ready_state(), ghost.request.clone(), |_, _| {
        panic!("conflicting saved roster must stop before provider checks")
    })
    .await;
    assert_eq!(result.unwrap_err().code, agent_occupied().code);
    assert_eq!(persisted_roster().unwrap().len(), 2);
    assert!(ghost.spawn_again().is_err());
}

#[tokio::test]
async fn spawn_abandon_refuses_foreign_projection_and_retained_migration_rollout() {
    let home = TestWardianHome::new_async().await;
    let ghost = Ghost::seed(home.path(), Cut::KnownSession);
    let state = ready_state();
    let projected = ghost.projected(home.path());
    let backup = projected.join(".archived_sessions.wardian-migration");
    fs::create_dir(&backup).unwrap();
    fs::write(
        backup.join(format!(
            "rollout-{}.jsonl",
            ghost.request.expected_provider_session.as_deref().unwrap()
        )),
        b"opaque rollout",
    )
    .unwrap();
    let run = || abandon_with(&state, ghost.request.clone(), check_provider_authorities);
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_abandon_provider_effect"
    );

    let foreign = home.path().join("foreign-sessions");
    fs::create_dir(&foreign).unwrap();
    crate::utils::fs::create_directory_link(&foreign, &projected.join("sessions")).unwrap();
    assert_eq!(
        run().await.unwrap_err().code,
        "spawn_abandon_provider_unverified"
    );
    assert!(ghost.spawn_again().is_err());
}

//! Synthetic Windows durable bootstrap catalog and failure controls.
use super::*;
use std::{fs, path::Path};

fn inert_codex_home(home: &TestWardianHome, upstream: &Path) -> (ScopedEnv, ScopedEnv) {
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let inert = bin.join("codex.exe");
    fs::write(&inert, b"fixture").unwrap();
    let path = ScopedEnv::set("PATH", &bin);
    let source = ScopedEnv::set("CODEX_HOME", upstream);
    // Check the exact executable the bootstrap would use even if a regression
    // accidentally reaches process creation.
    let provider = crate::providers::ProviderFactory::resolve("codex").unwrap();
    let (executable, _) = provider.get_executable();
    assert_eq!(
        Path::new(&executable).canonicalize().unwrap(),
        inert.canonicalize().unwrap()
    );
    (path, source)
}

fn fresh_codex_config() -> AgentConfig {
    AgentConfig {
        provider: "codex".into(),
        session_id: agent_spawn::new_operation_id(),
        agent_class: "Generalist".into(),
        ..Default::default()
    }
}

async fn durable_draft(home: &TestWardianHome, config: &AgentConfig) -> Result<String, String> {
    let context = crate::utils::codex_home::CodexLaunchContext::capture(config)?;
    let operation = agent_spawn::new_operation_id();
    let attempt = agent_spawn::new_operation_id();
    crate::manager::headless::obtain_session_id_with_codex_context(
        home.path(),
        Some("Generalist"),
        Some(config),
        &context,
        Some((&operation, &attempt)),
        None,
    )
    .await
}

#[tokio::test]
async fn durable_codex_bootstrap_preserves_populated_and_future_shared_catalog() {
    let home = TestWardianHome::in_memory_async().await;
    let upstream = home.path().join("upstream");
    let _env = inert_codex_home(&home, &upstream);

    let add_rollout = |namespace: &str| {
        let id = agent_spawn::new_operation_id();
        let relative = Path::new(namespace).join(format!("rollout-2001-01-01T00-00-00-{id}.jsonl"));
        let path = upstream.join(&relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = format!("{}\n", json!({"type":"session_meta", "payload":{"id":id}}));
        fs::write(path, &row).unwrap();
        (relative, row)
    };
    let historical = [
        add_rollout("sessions/2001/01/01"),
        add_rollout("archived_sessions"),
    ];
    let config = fresh_codex_config();
    let draft = durable_draft(&home, &config).await.unwrap();
    let profile =
        crate::utils::codex_home::resolve_managed_home(home.path(), &config.session_id).unwrap();
    for name in ["sessions", "archived_sessions"] {
        assert_eq!(
            profile.join(name).canonicalize().unwrap(),
            upstream.join(name).canonicalize().unwrap()
        );
    }
    let draft_path = crate::manager::codex::codex_session_file_path_in(&profile, &draft).unwrap();
    let upstream_draft =
        crate::manager::codex::codex_session_file_path_in(&upstream, &draft).unwrap();
    assert_eq!(
        draft_path.canonicalize().unwrap(),
        upstream_draft.canonicalize().unwrap()
    );

    let later = [
        add_rollout("sessions/2001/01/01"),
        add_rollout("archived_sessions"),
    ];
    for (relative, row) in historical.into_iter().chain(later) {
        let seen = profile.join(&relative);
        let original = upstream.join(&relative);
        assert_eq!(
            seen.canonicalize().unwrap(),
            original.canonicalize().unwrap()
        );
        assert_eq!(fs::read_to_string(original).unwrap(), row);
    }
}

#[tokio::test]
async fn durable_codex_bootstrap_stops_after_shared_draft_failure() {
    let home = TestWardianHome::in_memory_async().await;
    let blocked = home.path().join("blocked-upstream");
    fs::create_dir_all(blocked.join("sessions")).unwrap();
    fs::write(
        blocked
            .join("sessions")
            .join(chrono::Utc::now().format("%Y").to_string()),
        b"directory conflict",
    )
    .unwrap();
    let _env = inert_codex_home(&home, &blocked);
    let error = durable_draft(&home, &fresh_codex_config())
        .await
        .unwrap_err();
    assert!(
        error.contains("Could not create the Codex session directory"),
        "{error}"
    );
}

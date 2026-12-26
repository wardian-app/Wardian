//! Filesystem fixtures for the gated owner's preprojection recovery boundary.
use super::{CodexSharedError, OwnerStartTimings};
use crate::delivery::codex_shared::launch_config::prepare_launch_config;
use crate::utils::fs::{habitat_codex_home, prepare_habitat_workspace, prepare_provider_habitat};
use crate::utils::{codex_home::TEST_ROOTS, codex_messaging::TEST_NATIVE_HOME};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub(super) struct WorkerFixtureInputs {
    native_home: Option<PathBuf>,
    roots: Option<Vec<PathBuf>>,
}

impl WorkerFixtureInputs {
    pub(super) fn capture() -> Self {
        Self {
            native_home: TEST_NATIVE_HOME.with(|value| value.borrow().clone()),
            roots: TEST_ROOTS.with(|value| value.borrow().clone()),
        }
    }

    pub(super) fn install(self) -> RestoreWorkerFixtureInputs {
        RestoreWorkerFixtureInputs(Self {
            native_home: TEST_NATIVE_HOME.with(|value| value.replace(self.native_home)),
            roots: TEST_ROOTS.with(|value| value.replace(self.roots)),
        })
    }
}

pub(super) struct RestoreWorkerFixtureInputs(WorkerFixtureInputs);

impl Drop for RestoreWorkerFixtureInputs {
    fn drop(&mut self) {
        TEST_NATIVE_HOME.with(|value| value.replace(self.0.native_home.take()));
        TEST_ROOTS.with(|value| value.replace(self.0.roots.take()));
    }
}

fn prepare_owner_habitat(
    workspace: &Path,
    class_name: &str,
    agent_id: &str,
    timings: &mut OwnerStartTimings,
    codex_launch_context: Option<&crate::utils::codex_home::CodexLaunchContext>,
) -> Result<(PathBuf, PathBuf), CodexSharedError> {
    super::prepare_owner_habitat(
        workspace,
        class_name,
        agent_id,
        timings,
        codex_launch_context,
        &AtomicBool::new(false),
    )
}

fn fixture_turn(agent_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    let home = crate::utils::get_wardian_home().unwrap();
    crate::utils::codex_home::preparation_turn(&home, agent_id).unwrap()
}

fn fixture_habitat(fixture: &Fixture) -> super::OwnerHabitat<'_> {
    super::OwnerHabitat {
        workspace: &fixture.workspace,
        class_name: "",
        agent_id: "agent",
    }
}

const PRE_BIND_FIXTURE_ENV: &str = "WARDIAN_TEST_PRE_BIND_OWNER";

#[test]
fn pre_bind_owner_child() {
    if let Some(entered) = std::env::var_os(PRE_BIND_FIXTURE_ENV) {
        use std::io::Read;
        std::fs::write(entered, b"waiting").unwrap();
        let _ = std::io::stdin().read_exact(&mut [0]);
    }
}

#[tokio::test]
async fn delayed_child_exit_before_socket_is_a_pre_bind_failure() {
    use std::future::Future;
    use std::process::Stdio;
    use std::task::Poll;
    use std::time::Duration;

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("control.sock");
    let entered = root.path().join("entered");
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "delivery::codex_shared::owner::preparation_tests::pre_bind_owner_child",
        ])
        .current_dir(root.path())
        .env(PRE_BIND_FIXTURE_ENV, &entered)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the child enters its controlled pre-bind wait");
    let observing = super::observe_socket_wait(
        &socket,
        tokio::time::Instant::now() + Duration::from_secs(5),
        super::StartupWait::Interactive,
        std::future::pending(),
        || super::observe_child_liveness(&mut child),
        |_| false,
    );
    tokio::pin!(observing);
    assert!(
        std::future::poll_fn(|cx| Poll::Ready(observing.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    drop(input);
    let diagnostic = observing.await;
    let evidence = diagnostic.as_log_value();
    assert_eq!(evidence["outcome"], "child_exited");
    assert_eq!(evidence["socket_presence"], "missing");
    assert!(
        !diagnostic
            .outcome
            .into_result()
            .unwrap_err()
            .provider_boundary_crossed
    );
}

#[tokio::test]
async fn cancelled_start_releases_observer_while_running_preparation_keeps_its_turn() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::{sync::oneshot, time::Instant};

    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let turn = Arc::new(tokio::sync::Mutex::new(()));
    let (entered_tx, entered_rx) = oneshot::channel();
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let start = tokio::spawn(super::run_owner_preparation(
        &SLOT,
        Some(turn.clone()),
        Instant::now() + super::STARTUP_TIMEOUT,
        async {
            let _ = cancel_rx.await;
        },
        move |_| {
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        },
    ));
    tokio::time::timeout(Duration::from_secs(3), entered_rx)
        .await
        .unwrap()
        .unwrap();
    cancel_tx.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(2), start)
        .await
        .expect("the startup observer does not wait for the parked filesystem call")
        .unwrap()
        .unwrap_err();
    assert!(outcome
        .message
        .contains("cancelled during home preparation"));
    assert!(turn.clone().try_lock_owned().is_err());
    assert_eq!(SLOT.available_permits(), 0);
    release_tx.send(()).unwrap();
    let _replacement = tokio::time::timeout(Duration::from_secs(2), turn.lock_owned())
        .await
        .expect("replacement can prepare after the original job releases its turn");
    let _slot = tokio::time::timeout(Duration::from_secs(2), SLOT.acquire())
        .await
        .expect("the finished job returns its worker slot")
        .unwrap();
}

#[tokio::test]
async fn startup_observation_initialized_home_waits_before_owner_preparation() {
    use std::future::Future;
    use std::task::Poll;
    let _lock = crate::utils::wardian_test_env_lock_async().await;
    let fixture = Fixture::new();
    let habitat = fixture.neutral();
    std::fs::create_dir_all(habitat_codex_home(&habitat)).unwrap();
    let home = crate::utils::get_wardian_home().unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let observer = std::thread::spawn(move || {
        crate::utils::codex_home::with_index_observation(&home, "agent", |_| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let mut timings = OwnerStartTimings::default();
    let startup = super::prepare_owner_habitat_after_observation(
        fixture_habitat(&fixture),
        fixture_turn("agent"),
        &mut timings,
        tokio::time::Instant::now() + super::STARTUP_TIMEOUT,
        std::future::pending(),
        None,
    );
    tokio::pin!(startup);
    let first = std::future::poll_fn(|cx| Poll::Ready(startup.as_mut().poll(cx))).await;
    release_tx.send(()).unwrap();
    assert_eq!(observer.join().unwrap(), Some(Ok(())));
    assert!(
        first.is_pending(),
        "startup must await its own observer; got {first:?}"
    );
    assert!(startup.await.is_ok());
}

#[tokio::test]
async fn startup_observation_genuine_competing_owner_still_fails_closed() {
    let _lock = crate::utils::wardian_test_env_lock_async().await;
    let fixture = Fixture::new();
    let home = crate::utils::get_wardian_home().unwrap();
    let _foreign = crate::utils::codex_home::acquire_preparation(&home, "agent").unwrap();
    let mut timings = OwnerStartTimings::default();
    let error = super::prepare_owner_habitat_after_observation(
        fixture_habitat(&fixture),
        fixture_turn("agent"),
        &mut timings,
        tokio::time::Instant::now() + super::STARTUP_TIMEOUT,
        std::future::pending(),
        None,
    )
    .await
    .unwrap_err();
    assert!(error
        .message
        .contains("preparation busy or lock unavailable"));
    assert!(!error.provider_boundary_crossed);
    assert!(!home.join("agents/agent/habitat/.codex").exists());
}

#[tokio::test(start_paused = true)]
async fn startup_observation_deadline_and_cancellation_do_not_prepare_or_reserve_home() {
    use std::future::Future;
    use std::task::Poll;
    let _lock = crate::utils::wardian_test_env_lock_async().await;
    let fixture = Fixture::new();
    let home = crate::utils::get_wardian_home().unwrap();
    let turn = crate::utils::codex_home::preparation_turn(&home, "agent").unwrap();
    let observer = turn.clone().try_lock_owned().unwrap();
    let mut timings = OwnerStartTimings::default();
    let error = {
        let startup = super::prepare_owner_habitat_after_observation(
            fixture_habitat(&fixture),
            turn.clone(),
            &mut timings,
            tokio::time::Instant::now() + super::STARTUP_TIMEOUT,
            std::future::pending(),
            None,
        );
        tokio::pin!(startup);
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(startup.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        tokio::time::advance(super::STARTUP_TIMEOUT).await;
        startup.await.unwrap_err()
    };
    assert!(error.message.contains("timed out"));
    let error = {
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        let startup = super::prepare_owner_habitat_after_observation(
            fixture_habitat(&fixture),
            turn.clone(),
            &mut timings,
            tokio::time::Instant::now() + super::STARTUP_TIMEOUT,
            async {
                let _ = cancel_rx.await;
            },
            None,
        );
        tokio::pin!(startup);
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(startup.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        cancel_tx.send(()).unwrap();
        startup.await.unwrap_err()
    };
    assert!(error.message.contains("cancelled"));
    assert_eq!(timings.habitat_workspace, std::time::Duration::ZERO);
    assert!(!home.join("agents").exists());
    assert!(!home.join("locks").exists());
    drop(observer);
    assert!(
        turn.try_lock_owned().is_ok(),
        "cancelled waiters must release their queue positions"
    );
}

#[tokio::test]
async fn unsupported_reviewer_is_rejected_before_owner_home_preparation() {
    let _lock = crate::utils::wardian_test_env_lock_async().await;
    let fixture = Fixture::new();
    let agent_id = "01234567-89ab-4cde-8f01-23456789abcd";
    let config = wardian_core::models::AgentConfig {
        session_id: agent_id.into(),
        provider: "codex".into(),
        provider_config: wardian_core::models::ProviderConfig::Codex(
            wardian_core::models::CodexProviderConfig {
                approval_policy: Some("approve-for-me".into()),
                sandbox_mode: Some("workspace-write".into()),
                full_auto: Some(false),
                ..Default::default()
            },
        ),
        ..Default::default()
    };
    let spec = crate::delivery::native_broker::NativeSessionSpec {
        target_agent_id: agent_id.into(),
        provider: "codex".into(),
        generation: 7,
        workspace: fixture.workspace.clone(),
        config,
    };
    let error = super::CodexSharedOwner::start(
        &spec,
        None,
        None,
        super::StartupWait::Interactive,
        std::future::pending(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("reviewer"));
    assert!(!error.provider_boundary_crossed);
    assert!(!crate::utils::get_wardian_home()
        .unwrap()
        .join("agents")
        .exists());
}

const JOURNAL: &str = ".wardian-launch-config.json";
const GLOBAL: &str = "model = 'current-global'\n[mcp_servers.fixture]\ncommand = 'inert'\n";

struct Fixture {
    _temp: tempfile::TempDir,
    workspace: PathBuf,
    old_home: Option<std::ffi::OsString>,
    old_codex_home: Option<std::ffi::OsString>,
    old_source: Option<PathBuf>,
    old_roots: Option<Vec<PathBuf>>,
}

impl Fixture {
    fn new() -> Self {
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(target_os = "macos"))]
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("wardian");
        let native = temp.path().join("native");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(&native).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(native.join("config.toml"), GLOBAL).unwrap();
        std::fs::write(
            home.join("bin")
                .join(crate::utils::cli_install::bundled_cli_file_name()),
            b"inert CLI fixture; never executed",
        )
        .unwrap();
        #[cfg(windows)]
        std::fs::write(
            home.join("bin")
                .join(crate::utils::cli_install::bundled_mcp_file_name()),
            b"inert MCP launcher fixture; never executed",
        )
        .unwrap();
        let old_home = std::env::var_os("WARDIAN_HOME");
        let old_codex_home = std::env::var_os("CODEX_HOME");
        std::env::set_var("WARDIAN_HOME", &home);
        // Keep default preparation bound to the private native-home fixture.
        std::env::remove_var("CODEX_HOME");
        let old_source = TEST_NATIVE_HOME.with(|source| source.replace(Some(native)));
        let old_roots = TEST_ROOTS.with(|roots| roots.replace(Some(vec![temp.path().join("c")])));
        Self {
            _temp: temp,
            workspace,
            old_home,
            old_codex_home,
            old_source,
            old_roots,
        }
    }

    fn neutral(&self) -> PathBuf {
        prepare_habitat_workspace(&self.workspace, "", "agent").unwrap()
    }

    fn config(home: &std::path::Path) -> toml_edit::DocumentMut {
        std::fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        TEST_NATIVE_HOME.with(|source| source.replace(self.old_source.take()));
        TEST_ROOTS.with(|roots| roots.replace(self.old_roots.take()));
        match self.old_home.take() {
            Some(home) => std::env::set_var("WARDIAN_HOME", home),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
        match self.old_codex_home.take() {
            Some(home) => std::env::set_var("CODEX_HOME", home),
            None => std::env::remove_var("CODEX_HOME"),
        }
    }
}

fn overlay_args() -> Vec<String> {
    [
        "app-server",
        "-c",
        "model='interrupted'",
        "-c",
        "web_search='live'",
        "-c",
        "sandbox_workspace_write.writable_roots=['old-permission']",
        "-c",
        "developer_instructions='old memory context'",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[test]
fn owner_recovers_crashed_overlay_before_first_config_and_mcp_projection() {
    let _lock = crate::utils::wardian_test_env_lock();
    let fixture = Fixture::new();
    let habitat = fixture.neutral();
    let home = habitat_codex_home(&habitat);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "# retained\npersonality='friendly'\n",
    )
    .unwrap();
    let overlay = prepare_launch_config(&home, &overlay_args()).unwrap();
    std::mem::forget(overlay); // Simulate process loss after config publication.
    let pending_config = std::fs::read(home.join("config.toml")).unwrap();
    let pending_journal = std::fs::read(home.join(JOURNAL)).unwrap();

    // Exercise the same neutral preparation used by manager before owner creation.
    assert_eq!(fixture.neutral(), habitat);
    assert_eq!(
        std::fs::read(home.join("config.toml")).unwrap(),
        pending_config
    );
    assert_eq!(std::fs::read(home.join(JOURNAL)).unwrap(), pending_journal);
    assert!(Fixture::config(&home).get("mcp_servers").is_none());

    let (_, prepared_home) = prepare_owner_habitat(
        &fixture.workspace,
        "",
        "agent",
        &mut OwnerStartTimings::default(),
        None,
    )
    .unwrap();
    let restored = Fixture::config(&prepared_home);
    // Reversing recovery/projection would leave model absent instead of importing
    // the current default: reconciliation preserves the old applied local model.
    assert_eq!(restored["model"].as_str(), Some("current-global"));
    assert_eq!(restored["personality"].as_str(), Some("friendly"));
    assert!(restored.to_string().contains("# retained"));
    assert!(restored.get("web_search").is_none());
    assert!(restored.get("developer_instructions").is_none());
    assert!(restored["sandbox_workspace_write"]
        .get("writable_roots")
        .is_none());
    assert_eq!(
        restored["mcp_servers"]["fixture"]["command"].as_str(),
        Some("inert")
    );
    assert_eq!(
        restored["mcp_servers"]["wardian"]["tool_timeout_sec"].as_integer(),
        Some(70)
    );
    assert!(!home.join(JOURNAL).exists());
}

#[test]
fn generic_refresh_does_not_recover_a_pending_live_overlay() {
    let _lock = crate::utils::wardian_test_env_lock();
    let fixture = Fixture::new();
    let (_, home) = prepare_owner_habitat(
        &fixture.workspace,
        "",
        "agent",
        &mut OwnerStartTimings::default(),
        None,
    )
    .unwrap();
    let mut overlay = prepare_launch_config(&home, &overlay_args()).unwrap();
    let pending_journal = std::fs::read(home.join(JOURNAL)).unwrap();
    prepare_provider_habitat("codex", &fixture.workspace, "", Some("agent")).unwrap();
    let pending = Fixture::config(&home);
    assert_eq!(pending["model"].as_str(), Some("interrupted"));
    assert_eq!(pending["web_search"].as_str(), Some("live"));
    assert_eq!(std::fs::read(home.join(JOURNAL)).unwrap(), pending_journal);
    overlay.restore().unwrap();
    assert_eq!(
        Fixture::config(&home)["model"].as_str(),
        Some("current-global")
    );
}

#[test]
fn owner_prepares_a_new_home_without_config_or_journal() {
    let _lock = crate::utils::wardian_test_env_lock();
    let fixture = Fixture::new();
    let habitat = fixture.neutral();
    assert!(!habitat_codex_home(&habitat).exists());
    let (_, home) = prepare_owner_habitat(
        &fixture.workspace,
        "",
        "agent",
        &mut OwnerStartTimings::default(),
        None,
    )
    .unwrap();
    assert_eq!(
        Fixture::config(&home)["model"].as_str(),
        Some("current-global")
    );
    assert!(home.join(".wardian-messaging.json").is_file());
    assert!(!home.join(JOURNAL).exists());
}

#[test]
fn issue1214_normal_owner_preparation_preserves_private_state_without_shared_cache() {
    let _lock = crate::utils::wardian_test_env_lock();
    for retained in [false, true] {
        let fixture = Fixture::new();
        let wardian = fixture._temp.path().join("wardian");
        let native = fixture._temp.path().join("native");
        let cache = wardian.join("codex/thread-state");
        std::fs::create_dir_all(&cache).unwrap();
        let snapshot = cache.join("snapshot-state_5.sqlite");
        let meta = cache.join("snapshot.json");
        let cache_bytes = b"obsolete shared index fixture";
        let metadata = serde_json::json!({
            "version":1, "database":"state_5.sqlite", "threads":1,
            "captured_at":chrono::Utc::now().to_rfc3339()
        })
        .to_string();
        std::fs::write(&snapshot, cache_bytes).unwrap();
        std::fs::write(&meta, &metadata).unwrap();
        std::fs::write(native.join("state_5.sqlite"), b"native private index").unwrap();
        std::fs::write(native.join("auth.json"), b"inert auth fixture").unwrap();
        for root in ["sessions", "archived_sessions"] {
            std::fs::create_dir_all(native.join(root)).unwrap();
        }
        let initial = habitat_codex_home(&fixture.neutral());
        std::fs::create_dir_all(&initial).unwrap();
        if retained {
            std::fs::write(initial.join("state_5.sqlite"), b"owned private index").unwrap();
            std::fs::write(initial.join("logs_2.sqlite"), b"owned private log").unwrap();
        }

        let (_, home) = prepare_owner_habitat(
            &fixture.workspace,
            "",
            "agent",
            &mut OwnerStartTimings::default(),
            None,
        )
        .unwrap();
        if retained {
            assert_eq!(
                std::fs::read(home.join("state_5.sqlite")).unwrap(),
                b"owned private index"
            );
            assert_eq!(
                std::fs::read(home.join("logs_2.sqlite")).unwrap(),
                b"owned private log"
            );
        } else {
            assert!(
                !home.join("state_5.sqlite").exists(),
                "the SDK creates its own new index"
            );
        }
        for root in ["sessions", "archived_sessions"] {
            assert_eq!(
                std::fs::canonicalize(home.join(root)).unwrap(),
                std::fs::canonicalize(native.join(root)).unwrap()
            );
        }
        assert!(!home
            .join("auth.json")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::write(home.join("auth.json"), b"owned auth fixture").unwrap();
        assert_eq!(
            std::fs::read(native.join("auth.json")).unwrap(),
            b"inert auth fixture"
        );
        assert_eq!(
            std::fs::read(native.join("state_5.sqlite")).unwrap(),
            b"native private index"
        );
        assert_eq!(std::fs::read(&snapshot).unwrap(), cache_bytes);
        assert_eq!(std::fs::read_to_string(&meta).unwrap(), metadata);
    }
}

#[test]
fn invalid_recovery_input_blocks_config_and_mcp_projection_without_mutation() {
    let _lock = crate::utils::wardian_test_env_lock();
    let fixture = Fixture::new();
    let home = habitat_codex_home(&fixture.neutral());
    std::fs::create_dir_all(&home).unwrap();
    for (config, journal) in [("# unchanged\n", Some("not a journal")), ("model=[", None)] {
        std::fs::write(home.join("config.toml"), config).unwrap();
        if let Some(journal) = journal {
            std::fs::write(home.join(JOURNAL), journal).unwrap();
        }
        assert!(prepare_owner_habitat(
            &fixture.workspace,
            "",
            "agent",
            &mut OwnerStartTimings::default(),
            None,
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).unwrap(),
            config
        );
        assert!(!home.join(".wardian-messaging.json").exists());
        if let Some(journal) = journal {
            assert_eq!(
                std::fs::read_to_string(home.join(JOURNAL)).unwrap(),
                journal
            );
            std::fs::remove_file(home.join(JOURNAL)).unwrap();
        }
    }
}

#[test]
fn owner_managed_instructions_reach_tui_overlay_independently_of_memory() {
    let _lock = crate::utils::wardian_test_env_lock();
    for memory_enabled in [false, true] {
        for background in [false, true] {
            let fixture = Fixture::new();
            let wardian_home = crate::utils::get_wardian_home().unwrap();
            let sources = [
                (wardian_home.join("common/AGENTS.md"), "COMMON_SENTINEL"),
                (
                    wardian_home.join("classes/Builder/AGENTS.md"),
                    "CLASS_SENTINEL",
                ),
                (
                    wardian_home.join("agents/agent/AGENTS.md"),
                    "AGENT_SENTINEL",
                ),
                (fixture.workspace.join("AGENTS.md"), "WORKSPACE_ONLY"),
            ];
            for (path, text) in &sources {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            std::fs::create_dir_all(wardian_home.join("settings")).unwrap();
            std::fs::write(
                wardian_home.join("settings/app.json"),
                serde_json::json!({"schema_version":2,"overrides":{"memory_enabled":memory_enabled}}).to_string(),
            ).unwrap();
            assert_eq!(crate::utils::memory_feature_enabled(), memory_enabled);
            let (habitat, home) = prepare_owner_habitat(
                &fixture.workspace,
                "Builder",
                "agent",
                &mut OwnerStartTimings::default(),
                None,
            )
            .unwrap();
            std::fs::write(habitat.join("AGENTS.md"), "UNTRUSTED_GENERATED_FILE").unwrap();
            let config_before = std::fs::read(home.join("config.toml")).unwrap();
            let spec = crate::delivery::native_broker::NativeSessionSpec {
                target_agent_id: "agent".into(),
                provider: "codex".into(),
                generation: 7,
                workspace: fixture.workspace.clone(),
                config: wardian_core::models::AgentConfig {
                    session_id: "agent".into(),
                    provider: "codex".into(),
                    agent_class: "Builder".into(),
                    is_off: background,
                    ..Default::default()
                },
            };
            let original = vec![
                "app-server".to_owned(),
                "-c".into(),
                "model='fixture-model'".into(),
                "-c".into(),
                "model_reasoning_effort='low'".into(),
            ];
            let mut args = original.clone();
            super::append_runtime_context(&mut args, &spec, &habitat, &home).unwrap();
            let overrides: Vec<_> = args
                .iter()
                .filter(|arg| arg.starts_with("developer_instructions="))
                .collect();
            assert_eq!(overrides.len(), 1);
            let parsed = overrides[0].parse::<toml_edit::DocumentMut>().unwrap();
            let text = parsed["developer_instructions"].as_str().unwrap();
            assert!(text.find("COMMON_SENTINEL").unwrap() < text.find("CLASS_SENTINEL").unwrap());
            assert!(text.find("CLASS_SENTINEL").unwrap() < text.find("AGENT_SENTINEL").unwrap());
            assert!(!text.contains("WORKSPACE_ONLY"));
            assert!(!text.contains("UNTRUSTED_GENERATED_FILE"));
            assert_eq!(
                text.matches("## Wardian memory").count(),
                usize::from(memory_enabled)
            );
            if !background {
                // This is the actual file handoff consumed by an ordinary TUI;
                // no provider process or alternate remote mode is involved.
                let mut overlay = prepare_launch_config(&home, &args).unwrap();
                assert_eq!(
                    Fixture::config(&home)["developer_instructions"].as_str(),
                    Some(text)
                );
                overlay.restore().unwrap();
            }
            let config_after = std::fs::read(home.join("config.toml")).unwrap();
            if background {
                assert_eq!(config_after, config_before);
            } else {
                // The journal restores leaf values; TOML quote style may be
                // normalized for a temporarily overridden leaf.
                let mut expected = std::str::from_utf8(&config_before)
                    .unwrap()
                    .parse::<toml_edit::DocumentMut>()
                    .unwrap();
                expected["model"] = toml_edit::value("current-global");
                assert_eq!(
                    String::from_utf8(config_after).unwrap(),
                    expected.to_string()
                );
                assert!(!home.join(JOURNAL).exists());
            }
            let index = args
                .iter()
                .position(|arg| arg.starts_with("developer_instructions="))
                .unwrap();
            args.drain(index - 1..=index);
            assert_eq!(args, original);
            for (path, expected) in &sources {
                assert_eq!(std::fs::read_to_string(path).unwrap(), *expected);
            }
        }
    }
}

#[test]
fn owner_memory_failures_block_context_publication_before_launch() {
    let _lock = crate::utils::wardian_test_env_lock();
    for failure in ["initialize", "compile"] {
        let fixture = Fixture::new();
        let wardian_home = crate::utils::get_wardian_home().unwrap();
        std::fs::create_dir_all(wardian_home.join("settings")).unwrap();
        std::fs::write(
            wardian_home.join("settings/app.json"),
            r#"{"schema_version":2,"overrides":{"memory_enabled":true}}"#,
        )
        .unwrap();
        assert!(crate::utils::memory_feature_enabled());
        let (habitat, home) = prepare_owner_habitat(
            &fixture.workspace,
            "",
            "agent",
            &mut OwnerStartTimings::default(),
            None,
        )
        .unwrap();
        std::fs::write(habitat.join("AGENTS.md"), "UNCHANGED_CONTEXT").unwrap();
        let config_before = std::fs::read(home.join("config.toml")).unwrap();
        let memory_path = wardian_core::paths::memory_db_path().unwrap();
        if failure == "initialize" {
            std::fs::write(&memory_path, b"not a SQLite database").unwrap();
        } else {
            let store = wardian_core::memory::MemoryStore::from_default_home().unwrap();
            let connection = rusqlite::Connection::open(store.path()).unwrap();
            // SQLite permits text in this INTEGER column. Opening and migrating
            // succeeds, but materializing the active record for the brief fails.
            connection
                .execute_batch(
                    "INSERT INTO memory_records
                 (revision_id,memory_id,revision,agent_id,kind,text,evidence_excerpt,
                  evidence_hash,status,created_at,updated_at,last_verified_at)
                 VALUES ('revision','memory','invalid-integer','agent','stable','note',
                         'fixture','hash','active','now','now','now');",
                )
                .unwrap();
            drop(connection);
            assert!(wardian_core::memory::MemoryStore::from_default_home().is_ok());
        }
        let spec = crate::delivery::native_broker::NativeSessionSpec {
            target_agent_id: "agent".into(),
            provider: "codex".into(),
            generation: 7,
            workspace: fixture.workspace.clone(),
            config: wardian_core::models::AgentConfig {
                session_id: "agent".into(),
                provider: "codex".into(),
                ..Default::default()
            },
        };
        let original = vec!["app-server".to_owned()];
        let mut args = original.clone();
        let error = super::append_runtime_context(&mut args, &spec, &habitat, &home)
            .expect_err("memory failures must stop the owner's pre-spawn setup");
        assert!(error.message.contains(failure), "{error:?}");
        assert_eq!(args, original);
        assert_eq!(
            std::fs::read(home.join("config.toml")).unwrap(),
            config_before
        );
        assert_eq!(
            std::fs::read_to_string(habitat.join("AGENTS.md")).unwrap(),
            "UNCHANGED_CONTEXT"
        );
        assert!(!home.join(JOURNAL).exists());
    }
}

use std::process::ExitStatus;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::time::Instant;
use wardian_core::db::registered_dispatch::DispatchClosure;

use crate::delivery::registered_process::RegisteredProcessStart;
use crate::remote::client_messages::ClientSendAuthority;

use super::{
    observe_headless_child, HeadlessRunError, HeadlessRunOptions,
    HEADLESS_LEASE_HEARTBEAT_INTERVAL, HEADLESS_PROCESS_POLL_INTERVAL,
};

struct OwnedProviderChild {
    #[cfg(windows)]
    process: crate::utils::process::OwnedBootstrapChild,
    #[cfg(not(windows))]
    process: Child,
    #[cfg(unix)]
    group: u32,
}

impl OwnedProviderChild {
    fn spawn(
        command: &mut Command,
        started: &mut bool,
        on_setup_closed: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        {
            crate::utils::process::OwnedBootstrapChild::spawn_with_cleanup(
                command,
                || *started = true,
                on_setup_closed,
            )
            .map(|process| Self { process })
        }
        #[cfg(unix)]
        {
            let _ = on_setup_closed;
            command.kill_on_drop(true).process_group(0);
            let process = command.spawn().map_err(|error| error.to_string())?;
            *started = true;
            let group = process
                .id()
                .ok_or("Provider process identity is unavailable")?;
            Ok(Self { process, group })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (command, started, on_setup_closed);
            Err("Registered process containment is unavailable on this platform".to_string())
        }
    }

    fn child(&mut self) -> &mut Child {
        #[cfg(windows)]
        {
            self.process.child_mut()
        }
        #[cfg(not(windows))]
        {
            &mut self.process
        }
    }

    fn poll_exit(&mut self) -> std::io::Result<Option<ExitStatus>> {
        #[cfg(unix)]
        {
            if !crate::utils::process::owned_child_exited(&mut self.process)? {
                return Ok(None);
            }
            crate::utils::process::signal_owned_process_group(&self.process, self.group)?;
        }
        self.child().try_wait()
    }

    async fn close(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(1);
        #[cfg(windows)]
        {
            self.process.terminate_and_reap(deadline).await?;
            self.process.release_after_verified_exit();
            Ok(())
        }
        #[cfg(unix)]
        {
            crate::utils::process::join_owned_process_group(&mut self.process, self.group, deadline)
                .await
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = deadline;
            Err("Registered process containment is unavailable on this platform".to_string())
        }
    }
}

async fn read_stream(stream: Option<impl AsyncRead + Unpin>) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        stream.read_to_end(&mut bytes).await?;
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) async fn execute(
    mut command: Command,
    options: &HeadlessRunOptions<'_>,
    client_send_authority: Option<&ClientSendAuthority>,
    registered: &RegisteredProcessStart,
) -> Result<(ExitStatus, String, String), HeadlessRunError> {
    let lifecycle = registered.lock_for_spawn(true).await?;
    let permit = match client_send_authority {
        Some(authority) => Some(
            authority
                .acquire()
                .await
                .map_err(HeadlessRunError::definite)?,
        ),
        None => None,
    };
    let check_cancellation = || {
        if options
            .cancellation_marker
            .is_some_and(|path| !matches!(path.try_exists(), Ok(false)))
        {
            Err(HeadlessRunError::cancelled(
                "Registered run cancelled before provider start",
            ))
        } else {
            Ok(())
        }
    };
    check_cancellation()?;
    lifecycle.begin_effect()?;
    if let Err(error) = check_cancellation() {
        registered
            .ownership
            .record_closure(DispatchClosure::NoChild)?;
        return Err(error);
    }
    let mut started = false;
    let setup_ownership = registered.ownership.clone();
    let mut child = match OwnedProviderChild::spawn(&mut command, &mut started, move || {
        let _ = setup_ownership.record_closure(DispatchClosure::ProcessClosed);
    }) {
        Ok(child) => child,
        Err(error) => {
            if !started {
                registered
                    .ownership
                    .record_closure(DispatchClosure::NoChild)?;
            }
            return Err(HeadlessRunError::uncertain(error));
        }
    };
    let provider = options.provider_name.to_string();
    let prompt = (provider == "opencode").then(|| options.prompt.to_string());
    let timeout = options.timeout;
    let deadline = Instant::now() + timeout;
    let lease = options.lease_owner.clone();
    let cancellation_marker = options.cancellation_marker.map(ToOwned::to_owned);
    let ownership = registered.ownership.clone();
    let (caller, mut caller_gone) = oneshot::channel::<()>();
    let (result, done) = oneshot::channel();
    tokio::spawn(async move {
        let stdout = tokio::spawn(read_stream(child.child().stdout.take()));
        let stderr = tokio::spawn(read_stream(child.child().stderr.take()));
        let stdin = child.child().stdin.take();
        let status = {
            let completion = observe_headless_child(
                || child.poll_exit(),
                &provider,
                timeout,
                lease.as_ref(),
                cancellation_marker.as_deref(),
                HEADLESS_PROCESS_POLL_INTERVAL,
                HEADLESS_LEASE_HEARTBEAT_INTERVAL,
            );
            let input = async {
                if let Some(prompt) = prompt {
                    ownership
                        .validate_write()
                        .map_err(|error| HeadlessRunError::uncertain(error.to_string()))?;
                    let mut stdin = stdin.ok_or_else(|| {
                        HeadlessRunError::uncertain("Registered OpenCode input pipe is unavailable")
                    })?;
                    stdin.write_all(prompt.as_bytes()).await.map_err(|_| {
                        HeadlessRunError::uncertain("Registered OpenCode input may be partial")
                    })?;
                    stdin.flush().await.map_err(|_| {
                        HeadlessRunError::uncertain(
                            "Registered OpenCode input flush was not confirmed",
                        )
                    })?;
                }
                Ok::<(), HeadlessRunError>(())
            };
            let pause_stop = ownership.wait_for_pause_stop();
            tokio::pin!(completion, input, pause_stop);
            tokio::select! {
                _ = &mut pause_stop => Err(HeadlessRunError::uncertain("Registered process stopped for Pause")),
                _ = &mut caller_gone => Err(HeadlessRunError::uncertain("Registered process caller left before completion")),
                status = &mut completion => if provider == "opencode" && status.is_ok() {
                    Err(HeadlessRunError::uncertain("OpenCode exited before input completed"))
                } else {
                    status
                },
                written = &mut input => match written {
                    Ok(()) => tokio::select! {
                        _ = &mut pause_stop => Err(HeadlessRunError::uncertain("Registered process stopped for Pause")),
                        _ = &mut caller_gone => Err(HeadlessRunError::uncertain("Registered process caller left before completion")),
                        status = &mut completion => status,
                    },
                    Err(error) => Err(error),
                },
            }
        };
        if let Err(error) = child.close().await {
            stdout.abort();
            stderr.abort();
            let _ = result.send(Err(HeadlessRunError::uncertain(error)));
            // Only the exact owner can retry closure. An unresolved process
            // never reopens admission when its renewable heartbeat expires.
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if child.close().await.is_ok() {
                    let _ = ownership.record_closure(DispatchClosure::ProcessClosed);
                    return;
                }
            }
        }
        let observed_closure = ownership.record_closure(DispatchClosure::ProcessClosed);
        let outcome = match status.and_then(|status| observed_closure.map(|()| status)) {
            Ok(status) => {
                let mut stdout = stdout;
                let mut stderr = stderr;
                let output = tokio::time::timeout_at(deadline, async {
                    tokio::join!(&mut stdout, &mut stderr)
                })
                .await;
                match output {
                    Ok((Ok(Ok(stdout)), Ok(Ok(stderr)))) => Ok((status, stdout, stderr)),
                    _ => {
                        stdout.abort();
                        stderr.abort();
                        Err(HeadlessRunError::uncertain(
                            "Registered process output was not fully observed",
                        ))
                    }
                }
            }
            Err(error) => {
                stdout.abort();
                stderr.abort();
                Err(error)
            }
        };
        let _ = result.send(outcome);
    });
    drop(permit);
    drop(lifecycle);
    if let Some(after_spawn) = options.after_spawn {
        after_spawn();
    }
    let outcome = done.await.map_err(|_| {
        HeadlessRunError::uncertain("Registered process supervisor receipt was lost")
    })?;
    drop(caller);
    outcome.map_err(HeadlessRunError::with_started_process)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{test_support::TestWardianHome, tests::test_agent};
    use wardian_core::conversation_lease::{acquire_lease, load_leases_checked, ConversationLease};

    use crate::delivery::registered_process::RegisteredStartTarget;
    use wardian_core::agent_lifecycle_intent::{
        advance_agent_lifecycle_intent, confirm_agent_pause_stop, load_agent_lifecycle_intent,
        record_agent_pause, AgentLifecycleIntent, PauseTarget,
    };

    fn registered_fixture(
        agent_id: &str,
        home: &std::path::Path,
    ) -> (
        crate::state::ActiveAgent,
        wardian_core::models::AgentConfig,
        ConversationLease,
    ) {
        let agent = test_agent(agent_id, "Synthetic worker", "Coder");
        {
            let mut config = agent.config.lock().unwrap();
            config.provider = "claude".into();
            config.folder = home.to_string_lossy().into_owned();
            config.is_off = true;
        }
        *agent.current_status.lock().unwrap() = "Off".into();
        let config = agent.config.lock().unwrap().clone();
        let now = chrono::Utc::now();
        let lease = ConversationLease {
            agent_id: agent_id.into(),
            provider: config.provider.clone(),
            resume_session: String::new(),
            owner_kind: "message_delivery".into(),
            owner_id: format!("request-{agent_id}"),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: None,
            mode: "background_fresh".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
        };
        acquire_lease(lease.clone(), &now.to_rfc3339()).unwrap();
        (agent, config, lease)
    }

    #[tokio::test]
    async fn pause_resume_does_not_reauthorize_prepared_headless_or_codex_start() {
        let home = TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        for (agent_id, outside_native_broker) in [("headless", true), ("codex", false)] {
            let (agent, config, lease) = registered_fixture(agent_id, home.path());
            let identity = agent.config.clone();
            state.agents.lock().await.insert(agent_id.into(), agent);
            let start = RegisteredProcessStart::prepare(
                &state,
                RegisteredStartTarget::capture(agent_id, identity),
                &config,
                &lease.owner(),
                format!("attempt-{agent_id}"),
                &lease.owner_id,
            )
            .await
            .unwrap();
            let gate = state.lock_agent_lifecycle(agent_id).await;
            let target = PauseTarget {
                host_incarnation: crate::commands::agent::host_incarnation(),
                runtime_generation: None,
            };
            let pause = record_agent_pause(agent_id, None, target).unwrap();
            confirm_agent_pause_stop(agent_id, pause.revision, target).unwrap();
            advance_agent_lifecycle_intent(
                agent_id,
                Some(pause.revision),
                AgentLifecycleIntent::Active,
            )
            .unwrap();
            drop(gate);

            let Err(refused) = start.lock_for_spawn(outside_native_broker).await else {
                panic!("stale prepared start crossed Pause and Resume");
            };
            assert!(refused.cancelled_before_submit());
            drop(start);
            assert!(load_leases_checked()
                .unwrap()
                .iter()
                .all(|entry| entry.owner() != lease.owner()));
        }
    }

    #[tokio::test]
    async fn durable_pause_stops_the_exact_owned_headless_child() {
        let home = TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        let (agent, config, lease) = registered_fixture("headless", home.path());
        let identity = agent.config.clone();
        state.agents.lock().await.insert("headless".into(), agent);
        let start = RegisteredProcessStart::prepare(
            &state,
            RegisteredStartTarget::capture("headless", identity),
            &config,
            &lease.owner(),
            "headless-attempt".into(),
            &lease.owner_id,
        )
        .await
        .unwrap();
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ]);
            command.creation_flags(0x08000000);
            command
        };
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        command.current_dir(home.path());
        let started = tokio::sync::Notify::new();
        let after_spawn = || started.notify_one();
        let options = HeadlessRunOptions {
            cwd: home.path(),
            prompt: "synthetic prompt",
            wardian_session_id: "headless",
            memory_agent_id: Some("headless"),
            resume_session: None,
            output_format: "json",
            provider_name: &config.provider,
            config_override: Some(&config),
            timeout: Duration::from_secs(10),
            lease_owner: Some(lease.owner()),
            cancellation_marker: None,
            after_spawn: Some(&after_spawn),
        };
        let mut run = Box::pin(execute(command, &options, None, &start));
        tokio::select! {
            _ = started.notified() => {}
            result = &mut run => panic!("registered child failed before Pause: {result:?}"),
        }
        let gate = state
            .try_lock_agent_lifecycle("headless")
            .await
            .expect("supervisor released lifecycle");
        let target = PauseTarget {
            host_incarnation: crate::commands::agent::host_incarnation(),
            runtime_generation: None,
        };
        let pause = record_agent_pause("headless", None, target).unwrap();
        confirm_agent_pause_stop("headless", pause.revision, target).unwrap();
        assert!(
            !load_agent_lifecycle_intent("headless")
                .unwrap()
                .unwrap()
                .pause_stop_confirmed
        );
        drop(gate);

        let result = run.as_mut().await.unwrap_err();
        assert!(!result.failed_before_submit());
        assert!(result.to_string().contains("stopped for Pause"));
        assert!(
            load_agent_lifecycle_intent("headless")
                .unwrap()
                .unwrap()
                .pause_stop_confirmed
        );
        drop(run);
        drop(start);
        assert!(load_leases_checked()
            .unwrap()
            .iter()
            .all(|entry| entry.owner() != lease.owner()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_provider_root_closes_its_remaining_group_and_releases_the_lease() {
        let home = TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let agent = test_agent("worker", "Synthetic worker", "Coder");
        let identity = agent.config.clone();
        let config = {
            let mut config = identity.lock().unwrap();
            config.is_off = true;
            config.folder = home.path().to_string_lossy().into_owned();
            config.clone()
        };
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert("worker".into(), agent);
        let now = chrono::Utc::now();
        let lease = ConversationLease {
            agent_id: "worker".into(),
            provider: config.provider.clone(),
            resume_session: String::new(),
            owner_kind: "message_delivery".into(),
            owner_id: "test-interaction".into(),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: None,
            mode: "background_fresh".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(1)).to_rfc3339(),
        };
        acquire_lease(lease.clone(), &now.to_rfc3339()).unwrap();
        let start = RegisteredProcessStart::prepare(
            &state,
            crate::delivery::registered_process::RegisteredStartTarget::capture("worker", identity),
            &config,
            &lease.owner(),
            "test-attempt".into(),
            "test-interaction",
        )
        .await
        .unwrap();
        let options = HeadlessRunOptions {
            cwd: home.path(),
            prompt: "synthetic prompt",
            wardian_session_id: "worker",
            memory_agent_id: Some("worker"),
            resume_session: None,
            output_format: "json",
            provider_name: &config.provider,
            config_override: Some(&config),
            timeout: Duration::from_secs(4),
            lease_owner: Some(lease.owner()),
            cancellation_marker: None,
            after_spawn: None,
        };
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 8 & echo $!; exit 0"])
            .stdout(std::process::Stdio::piped());
        let (status, stdout, _) = execute(command, &options, None, &start).await.unwrap();
        assert!(status.success());
        let helper: libc::pid_t = stdout.trim().parse().unwrap();
        assert_eq!(unsafe { libc::kill(helper, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        drop(start);
        assert!(load_leases_checked().unwrap().is_empty());
    }
}

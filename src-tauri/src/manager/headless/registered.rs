use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::time::Instant;
use wardian_core::automation_execution_lock::{
    acquire_headless_execution_guard, HeadlessExecutionGuard,
};
use wardian_core::db::registered_dispatch::DispatchClosure;
use wardian_core::resource_admission::{AdmissionError, CapacityClosure, Submission};

use crate::delivery::registered_process::{RegisteredProcessOwnership, RegisteredProcessStart};
use crate::remote::client_messages::ClientSendAuthority;
use crate::state::resource_admission::{ResourceTicket, ResourceWaitError};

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
        require_permission: impl Fn() -> Result<(), String>,
        on_setup_closed: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        {
            crate::utils::process::OwnedBootstrapChild::spawn_with_cleanup(
                command,
                require_permission,
                || *started = true,
                on_setup_closed,
            )
            .map(|process| Self { process })
        }
        #[cfg(unix)]
        {
            let _ = on_setup_closed;
            command.kill_on_drop(true).process_group(0);
            require_permission()?;
            let process = command.spawn().map_err(|error| error.to_string())?;
            *started = true;
            let group = process
                .id()
                .ok_or("Provider process identity is unavailable")?;
            Ok(Self { process, group })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (command, started, require_permission, on_setup_closed);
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

struct TemporaryOwnership {
    ticket: ResourceTicket,
    workspace: Option<HeadlessExecutionGuard>,
}

impl TemporaryOwnership {
    fn cancellation_requested(owner: &Mutex<Self>) -> Result<bool, HeadlessRunError> {
        owner
            .lock()
            .map_err(|_| AdmissionError::Invalid("Provider capacity ownership is unavailable"))
            .and_then(|owner| owner.ticket.cancellation_requested())
            .map_err(|error| HeadlessRunError::uncertain(error.to_string()))
    }

    fn record_closure(
        owner: &Mutex<Self>,
        closure: CapacityClosure,
        cancelled: bool,
    ) -> Result<(), AdmissionError> {
        let mut owner = owner
            .lock()
            .map_err(|_| AdmissionError::Invalid("Provider capacity ownership is unavailable"))?;
        // The supervisor has exact closure even if the accounting write has
        // to retry. The workspace is safe to release.
        drop(owner.workspace.take());
        owner.ticket.terminal(closure, cancelled)
    }
}

#[derive(Clone)]
enum ProcessOwnership {
    Registered(Arc<RegisteredProcessOwnership>),
    Temporary(Arc<Mutex<TemporaryOwnership>>),
}

impl ProcessOwnership {
    fn validate_write(&self) -> Result<(), HeadlessRunError> {
        match self {
            Self::Registered(owner) => owner
                .validate_write()
                .map_err(|error| HeadlessRunError::uncertain(error.to_string())),
            Self::Temporary(owner) if TemporaryOwnership::cancellation_requested(owner)? => Err(
                HeadlessRunError::cancelled("Temporary provider start was cancelled"),
            ),
            Self::Temporary(_) => Ok(()),
        }
    }

    async fn wait_for_stop(&self) -> HeadlessRunError {
        match self {
            Self::Registered(owner) => match owner.wait_for_stop().await {
                Ok(true) => {
                    HeadlessRunError::uncertain("Registered process stopped before completion")
                }
                Ok(false) => {
                    HeadlessRunError::uncertain("Registered process ownership already closed")
                }
                Err(error) => HeadlessRunError::uncertain(format!(
                    "Registered process stop authority could not be verified: {error}"
                )),
            },
            Self::Temporary(owner) => loop {
                match TemporaryOwnership::cancellation_requested(owner) {
                    Ok(false) => tokio::time::sleep(HEADLESS_PROCESS_POLL_INTERVAL).await,
                    Ok(true) => {
                        return HeadlessRunError::cancelled(
                            "Temporary provider stopped by its owner",
                        )
                    }
                    Err(error) => return error,
                }
            },
        }
    }

    fn record_closure(
        &self,
        proof: DispatchClosure,
        cancelled: bool,
    ) -> Result<(), HeadlessRunError> {
        match self {
            Self::Registered(owner) => owner.record_closure_and_retry(proof),
            Self::Temporary(owner) => {
                let closure = match proof {
                    DispatchClosure::NoChild => CapacityClosure::NoProcess,
                    DispatchClosure::ProcessClosed => CapacityClosure::ProcessClosed,
                };
                let result = TemporaryOwnership::record_closure(owner, closure, cancelled);
                if matches!(result, Err(AdmissionError::Storage(_))) {
                    crate::utils::logging::log_debug(
                        "[delivery] Retrying accounting for a verified temporary provider closure",
                    );
                    let owner = owner.clone();
                    tokio::spawn(async move {
                        let mut delay = Duration::from_millis(250);
                        loop {
                            tokio::time::sleep(delay).await;
                            match TemporaryOwnership::record_closure(&owner, closure, cancelled) {
                                Ok(()) => return,
                                Err(AdmissionError::Storage(_)) => {
                                    delay = delay.saturating_mul(2).min(Duration::from_secs(5));
                                }
                                Err(error) => {
                                    crate::utils::logging::log_debug(&format!(
                                        "[delivery] Temporary provider capacity remains fenced: {error}"
                                    ));
                                    return;
                                }
                            }
                        }
                    });
                    // The retry now owns the exact closure proof. The caller
                    // can consume its independent provider result.
                    return Ok(());
                }
                result.map_err(|error| HeadlessRunError::uncertain(error.to_string()))
            }
        }
    }
}

pub(super) async fn execute_temporary(
    mut command: Command,
    options: &HeadlessRunOptions<'_>,
    mut ticket: ResourceTicket,
    attempt_id: &str,
) -> Result<(ExitStatus, String, String), HeadlessRunError> {
    let cancelled = || {
        options
            .cancellation_marker
            .is_some_and(|path| !matches!(path.try_exists(), Ok(false)))
    };
    let workspace = loop {
        let workspace = acquire_headless_execution_guard().map_err(HeadlessRunError::definite)?;
        if cancelled() {
            ticket
                .cancel_unsubmitted()
                .map_err(|error| HeadlessRunError::definite(error.to_string()))?;
            return Err(HeadlessRunError::cancelled(
                "Automation run cancelled before process start",
            ));
        }
        match ticket.submit(attempt_id).map_err(admission_error)? {
            Submission::Admitted(_) => break workspace,
            Submission::Waiting(reason) => {
                drop(workspace);
                ticket.contended(reason).map_err(admission_error)?;
                ticket.reserve(cancelled).await.map_err(admission_error)?;
            }
        }
    };
    let permitted = ticket.begin_temporary_effect();
    let cancellation = ticket.cancellation_requested();
    let was_cancelled = cancelled() || matches!(cancellation, Ok(true));
    let ownership = ProcessOwnership::Temporary(Arc::new(Mutex::new(TemporaryOwnership {
        ticket,
        workspace: Some(workspace),
    })));
    if !matches!(permitted, Ok(true)) || cancellation.is_err() || was_cancelled {
        settle_temporary_no_child(&ownership, was_cancelled);
        return if was_cancelled {
            Err(HeadlessRunError::cancelled(
                "Temporary provider start was cancelled",
            ))
        } else {
            Err(HeadlessRunError::definite(
                "Temporary provider capacity could not authorize process start",
            ))
        };
    }
    let child = spawn_owned(&mut command, &ownership, || Ok(()))?;
    observe_completion(supervise(child, options, ownership), options).await
}

fn settle_temporary_no_child(ownership: &ProcessOwnership, cancelled: bool) {
    if let Err(error) = ownership.record_closure(DispatchClosure::NoChild, cancelled) {
        crate::utils::logging::log_debug(&format!(
            "[delivery] Temporary provider capacity closure is pending: {error}"
        ));
    }
}

fn admission_error(error: ResourceWaitError) -> HeadlessRunError {
    match error {
        ResourceWaitError::Cancelled => HeadlessRunError::cancelled(error.to_string()),
        _ => HeadlessRunError::definite(error.to_string()),
    }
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
    let roster = registered.hold_controller_roster().await?;
    let completion = {
        check_cancellation()?;
        let controller = registered.acquire_controller_authority(roster.as_ref())?;
        let grant_is_current = || controller.as_ref().is_none_or(|permit| permit.is_current());
        let effect = lifecycle.begin_effect_if(grant_is_current);
        if let Err(error) = effect {
            if controller.is_some() {
                registered
                    .ownership
                    .record_closure_and_retry(DispatchClosure::NoChild)?;
            }
            return Err(error);
        }
        if let Err(error) = check_cancellation() {
            registered
                .ownership
                .record_closure_and_retry(DispatchClosure::NoChild)?;
            return Err(error);
        }
        let ownership = ProcessOwnership::Registered(registered.ownership.clone());
        let child = spawn_owned(&mut command, &ownership, || {
            if grant_is_current() {
                Ok(())
            } else {
                Err("Controller automation grant expired before provider start".into())
            }
        })?;
        supervise(child, options, ownership)
    };
    drop(roster);
    drop(permit);
    drop(lifecycle);
    observe_completion(completion, options).await
}

fn spawn_owned(
    command: &mut Command,
    ownership: &ProcessOwnership,
    require_permission: impl Fn() -> Result<(), String>,
) -> Result<OwnedProviderChild, HeadlessRunError> {
    let mut started = false;
    let setup_ownership = ownership.clone();
    match OwnedProviderChild::spawn(command, &mut started, require_permission, move || {
        let _ = setup_ownership.record_closure(DispatchClosure::ProcessClosed, false);
    }) {
        Ok(child) => Ok(child),
        Err(error) => {
            if !started {
                match ownership {
                    ProcessOwnership::Temporary(_) => settle_temporary_no_child(ownership, false),
                    ProcessOwnership::Registered(owner) => {
                        owner.record_closure_and_retry(DispatchClosure::NoChild)?;
                    }
                }
                return Err(HeadlessRunError::definite(error));
            }
            Err(HeadlessRunError::uncertain(error))
        }
    }
}

type ProcessOutput = Result<(ExitStatus, String, String), HeadlessRunError>;

struct CompletionObserver {
    _caller: oneshot::Sender<()>,
    done: oneshot::Receiver<ProcessOutput>,
}

fn supervise(
    mut child: OwnedProviderChild,
    options: &HeadlessRunOptions<'_>,
    ownership: ProcessOwnership,
) -> CompletionObserver {
    let provider = options.provider_name.to_string();
    let prompt = (provider == "opencode").then(|| options.prompt.to_string());
    let timeout = options.timeout;
    let deadline = Instant::now() + timeout;
    let lease = options.lease_owner.clone();
    let cancellation_marker = options.cancellation_marker.map(ToOwned::to_owned);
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
                    ownership.validate_write()?;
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
            let stop = ownership.wait_for_stop();
            tokio::pin!(completion, input, stop);
            tokio::select! {
                error = &mut stop => Err(error),
                _ = &mut caller_gone => Err(HeadlessRunError::uncertain("Registered process caller left before completion")),
                status = &mut completion => if provider == "opencode" && status.is_ok() {
                    Err(HeadlessRunError::uncertain("OpenCode exited before input completed"))
                } else {
                    status
                },
                written = &mut input => match written {
                    Ok(()) => tokio::select! {
                        error = &mut stop => Err(error),
                        _ = &mut caller_gone => Err(HeadlessRunError::uncertain("Registered process caller left before completion")),
                        status = &mut completion => status,
                    },
                    Err(error) => Err(error),
                },
            }
        };
        let cancelled = status
            .as_ref()
            .is_err_and(|error| error.kind() == crate::manager::HeadlessRunErrorKind::Cancelled);
        if let Err(error) = child.close().await {
            stdout.abort();
            stderr.abort();
            let _ = result.send(Err(HeadlessRunError::uncertain(error)));
            // Only the exact owner can retry closure. An unresolved process
            // never reopens admission when its renewable heartbeat expires.
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if child.close().await.is_ok() {
                    let _ = ownership.record_closure(DispatchClosure::ProcessClosed, cancelled);
                    return;
                }
            }
        }
        let observed_closure = ownership.record_closure(DispatchClosure::ProcessClosed, cancelled);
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
    CompletionObserver {
        _caller: caller,
        done,
    }
}

async fn observe_completion(
    completion: CompletionObserver,
    options: &HeadlessRunOptions<'_>,
) -> ProcessOutput {
    if let Some(after_spawn) = options.after_spawn {
        after_spawn();
    }
    let outcome = completion.done.await.map_err(|_| {
        HeadlessRunError::uncertain("Registered process supervisor receipt was lost")
    })?;
    outcome.map_err(HeadlessRunError::with_started_process)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{test_support::TestWardianHome, tests::test_agent};
    use std::process::Stdio;
    use wardian_core::conversation_lease::{acquire_lease, load_leases_checked, ConversationLease};
    use wardian_core::resource_admission::{admission_db_path, AdmissionState, AdmissionStore};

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
        (agent, config, lease)
    }

    #[tokio::test]
    async fn pause_resume_does_not_reauthorize_prepared_headless_or_codex_start() {
        let home = TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        for (agent_id, outside_native_broker) in [("headless", true), ("codex", false)] {
            let (agent, config, lease) = registered_fixture(agent_id, home.path());
            acquire_lease(lease.clone(), &lease.started_at).unwrap();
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
        use crate::delivery::registered_process::capacity::CapacityStartRequest;
        use crate::state::resource_admission::StartIdentity;
        use wardian_core::resource_admission::{AdmissionState, CapacityClosure};

        let home = TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let (agent, config, lease) = registered_fixture("headless", home.path());
        let identity = agent.config.clone();
        state.agents.lock().await.insert("headless".into(), agent);
        let admission = StartIdentity::Direct {
            interaction_id: &lease.owner_id,
            target_id: "headless",
        }
        .request(None, home.path(), &config.provider, b"synthetic prompt")
        .unwrap();
        let key = admission.key.clone();
        let interaction_id = lease.owner_id.clone();
        let (start, lifecycle) = RegisteredProcessStart::claim_capacity(
            &state,
            RegisteredStartTarget::capture("headless", identity),
            &config,
            CapacityStartRequest {
                admission,
                interaction_id,
                attempt_id: Some("headless-attempt".into()),
                lease,
                workspace: home.path().to_owned(),
                deadline: None,
                interrupted: false,
            },
            || false,
        )
        .await
        .unwrap_or_else(|error| panic!("{}", error.into_headless()));
        let owner = start.coupled_lease_owner().unwrap().clone();
        let host = state.resource_admission_host().await.unwrap();
        let submitted = host.entry(&key).unwrap().unwrap();
        assert_eq!(submitted.state, AdmissionState::Submitted);
        assert_eq!(
            submitted.dispatch_attempt_id.as_deref(),
            Some("headless-attempt")
        );
        drop(lifecycle);
        let command = sleeping_process(home.path());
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
            lease_owner: Some(owner.clone()),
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
        assert!(result.to_string().contains("stopped before completion"));
        assert!(
            load_agent_lifecycle_intent("headless")
                .unwrap()
                .unwrap()
                .pause_stop_confirmed
        );
        assert!(load_leases_checked()
            .unwrap()
            .iter()
            .any(|entry| entry.owner() == owner));
        drop(run);
        drop(start);
        let settled = host.entry(&key).unwrap().unwrap();
        assert_eq!(settled.closure, Some(CapacityClosure::ProcessClosed));
        assert_eq!(settled.state, AdmissionState::Cancelled);
        assert!(load_leases_checked()
            .unwrap()
            .iter()
            .all(|entry| entry.owner() != owner));
    }

    fn sleeping_process(cwd: &std::path::Path) -> Command {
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
        command.current_dir(cwd);
        command
    }

    async fn reserved_temporary_ticket(
        state: &crate::state::AppState,
        workspace: &std::path::Path,
        provider: &str,
    ) -> (ResourceTicket, String) {
        use crate::state::resource_admission::{StartIdentity, WorkflowPhase};

        let host = state.resource_admission_host().await.unwrap();
        let request = StartIdentity::Workflow {
            blueprint_id: "synthetic-blueprint",
            run_id: "synthetic-run",
            node: "task",
            loop_iteration: None,
            phase: WorkflowPhase::Prompt,
        }
        .request(None, workspace, provider, b"synthetic prompt")
        .unwrap();
        let mut ticket =
            ResourceTicket::enroll(host, &request, workspace.to_owned(), None).unwrap();
        ticket.reserve(|| false).await.unwrap();
        (ticket, request.key)
    }

    #[tokio::test]
    async fn temporary_start_keeps_capacity_charged_until_its_exact_process_closes() {
        let home = TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let (ticket, key) = reserved_temporary_ticket(&state, home.path(), "opencode").await;
        let started = tokio::sync::Notify::new();
        let after_spawn = || started.notify_one();
        let options = HeadlessRunOptions {
            cwd: home.path(),
            prompt: "synthetic prompt",
            wardian_session_id: "temporary-worker",
            memory_agent_id: None,
            resume_session: None,
            output_format: "json",
            provider_name: "opencode",
            config_override: None,
            timeout: Duration::from_secs(10),
            lease_owner: None,
            cancellation_marker: None,
            after_spawn: Some(&after_spawn),
        };
        let mut operator = AdmissionStore::open(&admission_db_path(home.path())).unwrap();
        assert_eq!(
            operator.entry(&key).unwrap().unwrap().state,
            AdmissionState::Reserved
        );
        let mut command = sleeping_process(home.path());
        command.stdin(Stdio::piped());
        let mut run = Box::pin(execute_temporary(
            command,
            &options,
            ticket,
            "synthetic-process-attempt",
        ));
        tokio::select! {
            _ = started.notified() => {}
            result = &mut run => panic!("temporary process failed before cancellation: {result:?}"),
        }
        let entry = operator.entry(&key).unwrap().unwrap();
        assert_eq!(
            entry.dispatch_attempt_id.as_deref(),
            Some("synthetic-process-attempt")
        );
        assert_eq!(entry.state, AdmissionState::Submitted);
        assert!(entry.temporary_effect_possible_at_ms.is_some());
        assert_eq!(operator.cancel(&key).unwrap(), AdmissionState::Submitted);
        assert_eq!(operator.entry(&key).unwrap().unwrap().closure, None);
        let error = run.await.unwrap_err();
        assert_eq!(
            error.kind(),
            crate::manager::HeadlessRunErrorKind::Cancelled
        );
        let closed = operator.entry(&key).unwrap().unwrap();
        assert_eq!(closed.state, AdmissionState::Cancelled);
        assert_eq!(closed.closure, Some(CapacityClosure::ProcessClosed));
        assert!(load_leases_checked().unwrap().is_empty());
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn final_spawn_permission_refuses_before_issuing_the_child() {
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new(home.path().join("missing-synthetic-provider"));
        let mut started = false;
        let result = OwnedProviderChild::spawn(
            &mut command,
            &mut started,
            || Err("synthetic grant expired".into()),
            || panic!("a refused spawn must not need process cleanup"),
        );
        assert_eq!(result.err().as_deref(), Some("synthetic grant expired"));
        assert!(!started);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn expired_permission_closes_suspended_child_without_resuming() {
        let home = tempfile::tempdir().unwrap();
        let mut command = sleeping_process(home.path());
        let checks = std::cell::Cell::new(0);
        let mut started = false;
        let (closed, done) = oneshot::channel();
        let result = OwnedProviderChild::spawn(
            &mut command,
            &mut started,
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 1 {
                    Ok(())
                } else {
                    Err("synthetic grant expired before resume".into())
                }
            },
            move || {
                let _ = closed.send(());
            },
        );
        assert_eq!(
            result.err().as_deref(),
            Some("synthetic grant expired before resume")
        );
        assert_eq!(checks.get(), 2);
        assert!(started);
        tokio::time::timeout(Duration::from_secs(2), done)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn temporary_spawn_failure_keeps_no_child_proof_across_a_busy_ledger() {
        use wardian_core::automation_execution_lock::try_acquire_worktree_mutation_guard;

        let home = TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let (mut ticket, key) = reserved_temporary_ticket(&state, home.path(), "mock").await;
        assert!(matches!(
            ticket.submit("synthetic-no-child-attempt").unwrap(),
            Submission::Admitted(_)
        ));
        assert!(ticket.begin_temporary_effect().unwrap());
        let owner = ProcessOwnership::Temporary(Arc::new(Mutex::new(TemporaryOwnership {
            ticket,
            workspace: Some(acquire_headless_execution_guard().unwrap()),
        })));
        let path = admission_db_path(home.path());
        let operator = AdmissionStore::open_read_only(&path).unwrap();
        let writer = rusqlite::Connection::open(path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut missing = Command::new(home.path().join("missing-synthetic-provider"));
        let Err(error) = spawn_owned(&mut missing, &owner, || Ok(())) else {
            panic!("nonexistent executable produced a child");
        };
        assert!(error.failed_before_submit());
        drop(owner);
        assert!(try_acquire_worktree_mutation_guard().unwrap().is_some());
        assert_eq!(
            operator.entry(&key).unwrap().unwrap().state,
            AdmissionState::Submitted
        );
        writer.execute_batch("ROLLBACK").unwrap();
        wait_for_capacity_closure(&operator, &key, CapacityClosure::NoProcess).await;
    }

    #[tokio::test]
    async fn temporary_provider_result_survives_a_busy_capacity_ledger() {
        let home = TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let (ticket, key) = reserved_temporary_ticket(&state, home.path(), "mock").await;
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "echo synthetic-result"]);
            command
        };
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "printf synthetic-result"]);
            command
        };
        command.current_dir(home.path()).stdout(Stdio::piped());
        let started = tokio::sync::Notify::new();
        let after_spawn = || started.notify_one();
        let options = HeadlessRunOptions {
            cwd: home.path(),
            prompt: "synthetic prompt",
            wardian_session_id: "temporary-worker",
            memory_agent_id: None,
            resume_session: None,
            output_format: "json",
            provider_name: "mock",
            config_override: None,
            timeout: Duration::from_secs(10),
            lease_owner: None,
            cancellation_marker: None,
            after_spawn: Some(&after_spawn),
        };
        let path = admission_db_path(home.path());
        let operator = AdmissionStore::open_read_only(&path).unwrap();
        let writer = rusqlite::Connection::open(path).unwrap();
        let mut run = Box::pin(execute_temporary(
            command,
            &options,
            ticket,
            "synthetic-success",
        ));
        tokio::select! {
            _ = started.notified() => {}
            result = &mut run => panic!("temporary provider returned before its spawn notification: {result:?}"),
        }
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (status, stdout, _) = run.await.unwrap();
        assert!(status.success());
        assert_eq!(stdout.trim(), "synthetic-result");
        assert_eq!(
            operator.entry(&key).unwrap().unwrap().state,
            AdmissionState::Submitted
        );
        writer.execute_batch("ROLLBACK").unwrap();
        wait_for_capacity_closure(&operator, &key, CapacityClosure::ProcessClosed).await;
    }

    async fn wait_for_capacity_closure(
        operator: &AdmissionStore,
        key: &str,
        closure: CapacityClosure,
    ) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let record = operator.entry(key).unwrap().unwrap();
                if record.state == AdmissionState::Completed {
                    assert_eq!(record.closure, Some(closure));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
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

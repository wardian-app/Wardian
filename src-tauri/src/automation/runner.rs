use crate::delivery::admission::{AgentAdmission, AutomationTaskFence};
use crate::delivery::registered_process::{
    capacity::{CapacityStartError, CapacityStartRequest},
    RegisteredProcessStart, RegisteredStartTarget,
};
use crate::state::resource_admission::{ResourceTicket, ResourceWaitError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{Emitter, Manager};
use wardian_core::control::{InteractionBodyRef, InteractionKind, ReplyStatus};
use wardian_core::conversation_lease::{ConversationLease, ConversationLeaseOwner};
use wardian_core::engine::event::InboxAgent;
use wardian_core::engine::StepError;
use wardian_core::models::{AgentConfig, BusyPolicy};
use wardian_core::resource_admission::{AdmissionError, WaitingReason};
use wardian_core::temporary_workers::{
    AutomationWorkerOrigin, RegisterAutomationWorker, TemporaryWorkerRecord, TemporaryWorkerState,
};

type AgentRunFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;
type LiveAgentRunFuture<'a> = Pin<Box<dyn Future<Output = Result<String, StepError>> + Send + 'a>>;
const PROVIDER_ADMISSION_WAIT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone)]
pub(super) struct InboxAgentDispatch {
    pub run_root: PathBuf,
    pub agent: InboxAgent,
}

impl InboxAgentDispatch {
    fn record(&self) {
        if let Err(error) = super::runs::record_first_inbox_agent(&self.run_root, &self.agent) {
            crate::utils::logging::log_debug(&format!(
                "[automation] could not record the Inbox agent: {error}"
            ));
        }
    }
}

/// What the executor needs to run one headless agent prompt.
#[derive(Debug, Clone)]
pub struct AgentRunSpec {
    pub node: String,
    pub provider: String,
    pub cwd: PathBuf,
    pub prompt: String,
    /// Process-scoped identity used by a fresh background automation. This may
    /// intentionally differ from the registered agent below so providers do
    /// not resume or write into the visible session's conversation.
    pub session_id: String,
    /// The registered agent whose lifecycle gate, lease, and status belong to
    /// this headless run. Ephemeral provider workers have no registered agent.
    pub agent_session_id: Option<String>,
    pub resume_session: Option<String>,
    pub config_override: Option<AgentConfig>,
    /// Owned by registered background automation paths. It lets the shared
    /// headless process keep the persisted conversation lease alive.
    pub lease_owner: Option<ConversationLeaseOwner>,
    /// Structured automation ownership for an ephemeral worker. Registered
    /// agent conversations leave this unset.
    pub temporary_origin: Option<AutomationWorkerOrigin>,
    pub(super) start_request: Option<super::WorkflowStartRequest>,
    pub(super) inbox_agent: Option<InboxAgentDispatch>,
}

/// What the executor needs to route one prompt into an already-running agent.
#[derive(Debug, Clone)]
pub struct LiveAgentRunSpec {
    /// Trusted execution owner supplied by the host executor, never a managed agent ID.
    pub run_id: String,
    pub node: String,
    pub session_id: String,
    pub prompt: String,
    pub(super) deadline: tokio::time::Instant,
    pub(super) deadline_ms: i64,
    pub(super) busy_policy: BusyPolicy,
    pub(super) target: Option<crate::control::LiveConversation>,
    pub(super) inbox_agent: Option<InboxAgentDispatch>,
}

/// Boundary between the executor logic and the real headless runtime. Unit tests
/// inject a fake so they never spawn a provider.
pub trait AgentRunner: Send + Sync {
    /// Run the prompt headlessly; return the agent's textual response.
    fn run(&self, spec: AgentRunSpec) -> AgentRunFuture<'_>;
}

/// Boundary for active-agent execution. Unlike headless runs, this uses the
/// canonical v2 task claim and completes only through the correlated reply
/// contract. Idle terminal status and printed reply commands are not
/// completion evidence.
pub trait LiveAgentRunner: Send + Sync {
    fn run_live(&self, spec: LiveAgentRunSpec) -> LiveAgentRunFuture<'_>;
}

/// Real runner: drives `manager::headless::run_headless_with_options` and pulls
/// the `response` field out of the provider-normalized JSON.
pub struct HeadlessAgentRunner;

impl AgentRunner for HeadlessAgentRunner {
    fn run(&self, spec: AgentRunSpec) -> AgentRunFuture<'_> {
        Box::pin(async move {
            let mut worker = begin_temporary_worker(&spec)?;
            let cancellation_marker = cancellation_marker(&spec);
            let after_spawn = || {
                if let Some(agent) = &spec.inbox_agent {
                    agent.record();
                }
            };
            let run =
                crate::manager::run_headless_with_options(crate::manager::HeadlessRunOptions {
                    cwd: &spec.cwd,
                    prompt: &spec.prompt,
                    wardian_session_id: &spec.session_id,
                    memory_agent_id: spec.agent_session_id.as_deref(),
                    resume_session: spec.resume_session.as_deref(),
                    output_format: "json",
                    provider_name: &spec.provider,
                    config_override: spec.config_override.as_ref(),
                    timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                    lease_owner: spec.lease_owner.clone(),
                    cancellation_marker: cancellation_marker.as_deref(),
                    after_spawn: Some(&after_spawn),
                })
                .await
                .map(|value| {
                    let provider_session_id = provider_session_id(&value);
                    let response = response_from_headless_value(&value);
                    (response, provider_session_id)
                });
            finish_temporary_worker(worker.as_mut(), &run)?;
            run.map(|(response, _)| response)
                .map_err(|error| error.to_string())
        })
    }
}

#[derive(Clone)]
pub struct TauriHeadlessAgentRunner {
    app: tauri::AppHandle,
}

impl TauriHeadlessAgentRunner {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }

    pub(super) async fn run_registered(
        app: &tauri::AppHandle,
        mut spec: AgentRunSpec,
        lease: ConversationLease,
        busy_policy: BusyPolicy,
    ) -> Result<String, StepError> {
        let state = app.state::<crate::state::AppState>();
        let start = spec.start_request.take().ok_or_else(|| {
            StepError::new("Registered provider start requires durable admission identity")
        })?;
        let deadline = match busy_policy {
            BusyPolicy::Wait | BusyPolicy::Queue => {
                Some(tokio::time::Instant::now() + PROVIDER_ADMISSION_WAIT)
            }
            BusyPolicy::Skip | BusyPolicy::Fail => None,
        };
        let agent_id = spec
            .agent_session_id
            .as_deref()
            .ok_or_else(|| StepError::new("Registered background automation has no agent id"))?;
        let config = spec.config_override.as_ref().ok_or_else(|| {
            StepError::new("Registered background automation has no launch settings")
        })?;
        let (target, publish_headless) =
            registered_background_snapshot(&state, &spec, agent_id, config).await?;

        if let Some(controller) = &start.controller {
            if !controller.matches_workspace(&spec.cwd, &spec.provider)
                || target.revision.as_ref().ok().copied() != Some(controller.lifecycle_revision())
            {
                return Err(StepError::new(
                    "Controller task target or lifecycle changed",
                ));
            }
        }
        let cancellation_marker = cancellation_marker(&spec);
        if start_cancelled(cancellation_marker.as_deref()) {
            return Err(StepError::new("Registered provider start was cancelled"));
        }
        // The capacity key already distinguishes the run, node, loop visit, and phase.
        let interaction_id = format!("int_{}", start.request.key.replace(':', "_"));
        let targets = vec![agent_id.to_owned()];
        let body = InteractionBodyRef::Inline {
            body: spec.prompt.clone(),
        };
        match state.interactions.interaction(&interaction_id).await {
            Some(interaction)
                if interaction.kind == InteractionKind::Message
                    && interaction.sender_session_id.is_none()
                    && interaction.target_session_ids == targets
                    && interaction.body_ref == body => {}
            Some(_) => {
                return Err(StepError::new(
                    "Registered provider interaction identity conflict",
                ))
            }
            None if start.interrupted => {
                return Err(StepError::new(
                    "Interrupted registered provider start has no durable interaction",
                ));
            }
            None => {
                state
                    .interactions
                    .create_message_durable_with_id(interaction_id.clone(), None, targets, body)
                    .await
                    .map_err(StepError::new)?;
            }
        }
        let (registered, lifecycle) = RegisteredProcessStart::claim_capacity(
            &state,
            target,
            config,
            CapacityStartRequest {
                admission: start.request,
                interaction_id: interaction_id.clone(),
                attempt_id: start
                    .controller
                    .as_ref()
                    .map(|controller| controller.attempt_id().to_owned()),
                lease,
                workspace: spec.cwd.clone(),
                deadline,
                interrupted: start.interrupted,
            },
            || start_cancelled(cancellation_marker.as_deref()),
        )
        .await
        .map_err(|error| registered_capacity_error(busy_policy, error))?;
        let registered = registered.with_controller_dispatch(start.controller);
        let lease_owner = registered
            .coupled_lease_owner()
            .ok_or_else(|| StepError::new("Registered provider admission has no exact lease"))?
            .clone();
        drop(lifecycle);

        let published_headless = AtomicBool::new(false);
        let inbox_agent = spec.inbox_agent.as_ref();
        let after_spawn = || {
            if publish_headless {
                emit_automation_agent_status(app, agent_id, "Headless");
                published_headless.store(true, Ordering::Relaxed);
            }
            if let Some(agent) = inbox_agent {
                agent.record();
            }
        };
        let result = crate::delivery::headless_process::run_headless_process_prompt_with_capacity(
            &state,
            crate::delivery::HeadlessProcessPromptRequest {
                node: spec.node,
                provider: spec.provider,
                cwd: spec.cwd,
                prompt: spec.prompt,
                session_id: spec.session_id,
                memory_agent_id: Some(agent_id.to_owned()),
                resume_session: spec.resume_session,
                config_override: spec.config_override,
                interaction_id: Some(interaction_id),
                timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                lease_owner: Some(lease_owner),
                cancellation_marker,
            },
            None,
            Some(&after_spawn),
            registered,
        )
        .await;

        if published_headless.load(Ordering::Relaxed) {
            let status = {
                let agents = state.agents.lock().await;
                agents.get(agent_id).and_then(|agent| {
                    agent
                        .current_status
                        .lock()
                        .ok()
                        .map(|status| status.clone())
                })
            };
            if let Some(status) = status {
                emit_automation_agent_status(app, agent_id, &status);
            }
        }
        result
            .map(|result| result.response)
            .map_err(|error| StepError::new(error.to_string()))
    }
}

async fn registered_background_snapshot(
    state: &crate::state::AppState,
    spec: &AgentRunSpec,
    agent_id: &str,
    prepared: &AgentConfig,
) -> Result<(RegisteredStartTarget, bool), StepError> {
    let (config, status) = {
        let agents = state.agents.lock().await;
        let agent = agents.get(agent_id).ok_or_else(|| {
            StepError::new(format!(
                "agent {agent_id} was removed before its background automation could start"
            ))
        })?;
        (agent.config.clone(), agent.current_status.clone())
    };
    let target = RegisteredStartTarget::capture(agent_id, config.clone());
    let current_config = config
        .lock()
        .map_err(|_| StepError::new("Agent config lock poisoned"))?
        .clone();
    let current_status = status
        .lock()
        .map_err(|_| StepError::new("Agent status lock poisoned"))?
        .clone();
    let expected_resume = spec.resume_session.as_deref().map(str::trim);
    let current_resume = current_config.resume_session.as_deref().map(str::trim);
    let expected_settings =
        serde_json::to_value(prepared).map_err(|error| StepError::new(error.to_string()))?;
    let current_settings =
        serde_json::to_value(&current_config).map_err(|error| StepError::new(error.to_string()))?;
    if current_config.provider != spec.provider
        || crate::utils::fs::resolve_cwd(&current_config.folder, agent_id) != spec.cwd
        || (expected_resume.is_some()
            && (!current_config.is_off || current_resume != expected_resume))
        || (!current_config.is_off && is_offline_agent_status(&current_status))
        || current_settings != expected_settings
    {
        return Err(StepError::new(format!(
            "agent {agent_id} changed before its background automation could start"
        )));
    }
    Ok((target, current_config.is_off))
}

fn emit_automation_agent_status(app: &tauri::AppHandle, agent_id: &str, status: &str) {
    let _ = app.emit(
        "agent-status-updated",
        serde_json::json!({
            "session_id": agent_id,
            "current_status": status,
        }),
    );
}

fn registered_capacity_error(busy_policy: BusyPolicy, error: CapacityStartError) -> StepError {
    let busy = match &error {
        CapacityStartError::Wait(ResourceWaitError::Waiting(reason)) => {
            !reason.unavailable()
                && !matches!(
                    reason,
                    WaitingReason::ClosureUnverified
                        | WaitingReason::CancellationRequested
                        | WaitingReason::DeadlineExpired
                )
        }
        CapacityStartError::Wait(ResourceWaitError::Admission(AdmissionError::QueueFull)) => true,
        _ => false,
    };
    let error = error.into_headless().to_string();
    if busy_policy == BusyPolicy::Skip && busy {
        StepError::skipped(error)
    } else {
        StepError::new(error)
    }
}

fn start_cancelled(marker: Option<&Path>) -> bool {
    marker.is_some_and(|path| !matches!(path.try_exists(), Ok(false)))
}

impl AgentRunner for TauriHeadlessAgentRunner {
    fn run(&self, spec: AgentRunSpec) -> AgentRunFuture<'_> {
        Box::pin(async move {
            if spec.agent_session_id.is_some() || spec.lease_owner.is_some() {
                return Err("Registered provider starts require the capacity route".into());
            }

            let state = self.app.state::<crate::state::AppState>();
            let cancellation_marker = cancellation_marker(&spec);
            let start = spec
                .start_request
                .as_ref()
                .ok_or("Temporary provider start requires durable admission identity")?;
            let host = state
                .resource_admission_host()
                .await
                .map_err(|error| error.to_string())?;
            let deadline = tokio::time::Instant::now() + PROVIDER_ADMISSION_WAIT;
            let mut ticket = if start.interrupted {
                ResourceTicket::reattach(host, &start.request, spec.cwd.clone(), Some(deadline))
            } else {
                ResourceTicket::enroll(host, &start.request, spec.cwd.clone(), Some(deadline))
            }
            .map_err(|error| error.to_string())?;
            ticket
                .reserve(|| start_cancelled(cancellation_marker.as_deref()))
                .await
                .map_err(|error| error.to_string())?;

            let mut worker = begin_temporary_worker(&spec)?;
            let after_spawn = || {
                if let Some(agent) = &spec.inbox_agent {
                    agent.record();
                }
            };
            let result = crate::delivery::headless_process::run_temporary_headless_process_prompt(
                &state,
                crate::delivery::HeadlessProcessPromptRequest {
                    node: spec.node,
                    provider: spec.provider,
                    cwd: spec.cwd,
                    prompt: spec.prompt,
                    session_id: spec.session_id,
                    memory_agent_id: None,
                    resume_session: spec.resume_session,
                    config_override: spec.config_override,
                    interaction_id: None,
                    timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                    lease_owner: None,
                    cancellation_marker,
                },
                Some(&after_spawn),
                ticket,
            )
            .await
            .map(|result| (result.response, result.provider_session_id));

            finish_temporary_worker(worker.as_mut(), &result)?;
            result
                .map(|(response, _)| response)
                .map_err(|error| error.to_string())
        })
    }
}

struct TemporaryWorkerLifecycle {
    record: TemporaryWorkerRecord,
    completed: bool,
}

impl Drop for TemporaryWorkerLifecycle {
    fn drop(&mut self) {
        if !self.completed {
            let _ = wardian_core::temporary_workers::mark_unknown(
                &self.record,
                "execution_future_dropped",
                None,
            );
        }
    }
}

fn begin_temporary_worker(spec: &AgentRunSpec) -> Result<Option<TemporaryWorkerLifecycle>, String> {
    let Some(origin) = spec.temporary_origin.as_ref() else {
        return Ok(None);
    };
    let worker =
        wardian_core::temporary_workers::register_automation_worker(RegisterAutomationWorker {
            provider: &spec.provider,
            workspace: &spec.cwd.to_string_lossy(),
            runtime_session_id: &spec.session_id,
            origin,
        })
        .map_err(|error| format!("failed to register temporary worker: {error}"))?;
    let lifecycle = TemporaryWorkerLifecycle {
        record: worker,
        completed: false,
    };
    let started = wardian_core::temporary_workers::mark_running(&lifecycle.record)
        .map_err(|error| format!("failed to start temporary worker registry entry: {error}"))?;
    if !started {
        return Err("temporary worker ownership changed before execution started".to_string());
    }
    Ok(Some(lifecycle))
}

fn finish_temporary_worker(
    worker: Option<&mut TemporaryWorkerLifecycle>,
    result: &Result<(String, Option<String>), crate::manager::HeadlessRunError>,
) -> Result<(), String> {
    let Some(worker) = worker else {
        return Ok(());
    };
    if let Err(error) = result {
        if temporary_worker_error_state(error).is_none() {
            wardian_core::temporary_workers::mark_unknown(
                &worker.record,
                "provider_outcome_uncertain",
                Some(error.message()),
            )
            .map_err(|error| format!("failed to preserve uncertain temporary worker: {error}"))?;
            worker.completed = true;
            return Ok(());
        }
    }
    let (state, outcome, provider_session_id, coverage, error) = match result {
        Ok((_, provider_session_id)) => (
            TemporaryWorkerState::Succeeded,
            Some("completed"),
            provider_session_id.as_deref(),
            if worker.record.provider == "codex" && provider_session_id.is_some() {
                "provider_session_identified"
            } else if provider_session_id.is_some() {
                "provider_observation_adapter_unavailable"
            } else {
                "provider_session_unavailable"
            },
            None,
        ),
        Err(error) if error.kind() == crate::manager::HeadlessRunErrorKind::Cancelled => (
            TemporaryWorkerState::Cancelled,
            Some("cancelled_by_run"),
            None,
            "run_cancellation_acknowledged",
            None,
        ),
        Err(error) => (
            TemporaryWorkerState::Failed,
            Some("provider_failed"),
            None,
            "provider_session_unavailable",
            Some(error.message()),
        ),
    };
    wardian_core::temporary_workers::mark_terminal(
        &worker.record,
        state,
        outcome,
        provider_session_id,
        None,
        coverage,
        error,
    )
    .map_err(|error| format!("failed to complete temporary worker registry entry: {error}"))?;
    worker.completed = true;
    Ok(())
}

fn temporary_worker_error_state(
    error: &crate::manager::HeadlessRunError,
) -> Option<TemporaryWorkerState> {
    match error.kind() {
        crate::manager::HeadlessRunErrorKind::DefiniteFailure => Some(TemporaryWorkerState::Failed),
        crate::manager::HeadlessRunErrorKind::Uncertain => None,
        crate::manager::HeadlessRunErrorKind::Cancelled => Some(TemporaryWorkerState::Cancelled),
    }
}

fn cancellation_marker(spec: &AgentRunSpec) -> Option<PathBuf> {
    if let Some(agent) = &spec.inbox_agent {
        return Some(agent.run_root.join("cancel.marker"));
    }
    let origin = spec.temporary_origin.as_ref()?;
    wardian_core::paths::automation_run_dir(&origin.blueprint_id, &origin.run_id)
        .map(|run_root| run_root.join("cancel.marker"))
}

fn provider_session_id(value: &serde_json::Value) -> Option<String> {
    value
        .get("thread_id")
        .or_else(|| value.get("session_id"))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

fn response_from_headless_value(value: &serde_json::Value) -> String {
    value
        .get("response")
        .and_then(|value| value.as_str())
        .or_else(|| value.get("text").and_then(|value| value.as_str()))
        .map(ToString::to_string)
        .unwrap_or_else(|| value.to_string())
}

fn is_offline_agent_status(status: &str) -> bool {
    matches!(
        wardian_core::identity::normalize_status(status).as_str(),
        "off" | "error"
    )
}

#[derive(Clone)]
pub struct TauriLiveAgentRunner {
    app: tauri::AppHandle,
}

impl TauriLiveAgentRunner {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl LiveAgentRunner for TauriLiveAgentRunner {
    fn run_live(&self, spec: LiveAgentRunSpec) -> LiveAgentRunFuture<'_> {
        Box::pin(async move { run_live_agent_prompt(&self.app, spec).await })
    }
}

async fn run_live_agent_prompt(
    app: &tauri::AppHandle,
    spec: LiveAgentRunSpec,
) -> Result<String, StepError> {
    let state = app.state::<crate::state::AppState>();
    let cancellation = spec
        .inbox_agent
        .as_ref()
        .map(|agent| agent.run_root.join("cancel.marker"));
    let task = admit_live_task_for_run(&state, &spec, cancellation.as_deref()).await?;
    let waiting = wait_for_live_agent_reply(
        &state,
        task.watch_state,
        task.cursor,
        &task.task_id,
        cancellation.as_deref(),
        spec.deadline
            .saturating_duration_since(tokio::time::Instant::now()),
    );
    let monitor = async {
        // A Queue visit may sit behind a prior claim whose late reply is
        // the only wake. Never dispatch it on another conversation.
        if spec.busy_policy == BusyPolicy::Queue {
            wait_for_live_turn(&state, &spec.session_id, &task.task_id).await?;
        }
        loop {
            crate::control::spawn_agent_messaging_after_restore(app, &spec.session_id);
            wait_for_live_retry(&state, &spec.session_id, &task.task_id, &task.permit.0).await?;
        }
    };
    let revoked = async {
        loop {
            if state.interactions.host_tasks_stopped() {
                return Err("Live automation is shutting down".to_owned());
            }
            let Some(target) = spec.target.as_ref() else {
                return Err("Missing live automation target".to_owned());
            };
            if chrono::Utc::now().timestamp_millis() >= spec.deadline_ms {
                return Err("Live automation deadline expired".to_owned());
            }
            if !target.lifecycle_current()
                || target.current().is_err()
                || state
                    .interactions
                    .current_provider_input_generation(&spec.session_id)
                    .await
                    != target.generation
            {
                return Err("Agent conversation changed during live automation".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let reply = tokio::select! {
        biased;
        _ = tokio::time::sleep_until(spec.deadline) => Err("Live automation deadline expired".to_owned()),
        result=waiting=>result,
        result=revoked=>result,
        result=monitor=>result,
    };
    match reply {
        Ok(reply) => {
            state
                .interactions
                .close_automation_task_fence(&task.task_id)
                .await;
            automation_reply_result(&spec.node, reply).map_err(StepError::new)
        }
        Err(error) => {
            let withdrawal = state
                .interactions
                .expire_pending_host_task(&task.task_id)
                .await;
            let outcome = match withdrawal {
                Ok(true) => "pending task withdrawn before submission".to_string(),
                Ok(false) => "task claim and delivery evidence retained".to_string(),
                Err(error) => format!("could not withdraw pending task: {error}"),
            };
            Err(StepError::new(format!(
                "automation run {} node {} task {}: {error}; {outcome}",
                spec.run_id, spec.node, task.task_id
            )))
        }
    }
}

/// Only a contended identity check can request a repeat wake. The permit's
/// original deadline and the outer cancellation/reply wait still apply.
/// A claimed or uncertain row can never pass the pending-head check.
async fn wait_for_live_retry(
    state: &crate::state::AppState,
    recipient: &str,
    id: &str,
    fence: &AutomationTaskFence,
) -> Result<(), String> {
    fence.wait_for_contention().await;
    tokio::time::sleep(Duration::from_millis(25)).await;
    wait_for_live_turn(state, recipient, id).await
}

/// Subscribe before reading the durable head. The worker still has to
/// win the same transactional claim. The bounded recheck covers missed
/// notifications from storage recovery outside the desktop.
async fn wait_for_live_turn(
    state: &crate::state::AppState,
    recipient: &str,
    id: &str,
) -> Result<(), String> {
    let mut changes = state.interactions.subscribe_agent_mailbox(recipient).await;
    loop {
        if state
            .interactions
            .next_dispatchable_task_id(recipient, true)
            .await
            .map_err(|e| e.to_string())?
            .as_deref()
            == Some(id)
        {
            return Ok(());
        }
        tokio::select! {
            changed=changes.changed()=>if changed.is_err() || changes.borrow().deleted {return Err("Live automation recipient unavailable".into())},
            _=tokio::time::sleep(Duration::from_millis(250))=>{}
        }
    }
}

struct AdmittedLiveTask {
    task_id: String,
    watch_state: std::sync::Arc<Mutex<crate::state::AgentWatchState>>,
    cursor: String,
    permit: LiveTaskPermit,
}

struct LiveTaskPermit(AutomationTaskFence);

impl Drop for LiveTaskPermit {
    fn drop(&mut self) {
        self.0.close();
    }
}

type ReadyGuard<'a> = (
    std::sync::MutexGuard<'a, AgentConfig>,
    std::sync::MutexGuard<'a, String>,
);

/// Keep identity and readiness fixed across a synchronous insert. `None` means
/// that either one is contended or readiness is no longer `expected`.
fn ready_guard<'a>(
    target: &crate::control::LiveConversation,
    config: &'a std::sync::Arc<Mutex<AgentConfig>>,
    status: &'a Mutex<String>,
    expected: AgentAdmission,
    input_blocked: bool,
) -> Result<Option<ReadyGuard<'a>>, &'static str> {
    if !target.current()? {
        return Ok(None);
    }
    let Some(identity) = target.lock_current(config)? else {
        return Ok(None);
    };
    let guard = match status.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
        Err(std::sync::TryLockError::Poisoned(_)) => return Err("agent status lock poisoned"),
    };
    let latest = AgentAdmission::decide(
        &wardian_core::identity::normalize_status(&guard),
        false,
        input_blocked,
    );
    Ok((latest == expected).then_some((identity, guard)))
}

async fn admit_live_task_for_run(
    state: &crate::state::AppState,
    spec: &LiveAgentRunSpec,
    cancellation: Option<&Path>,
) -> Result<AdmittedLiveTask, StepError> {
    use wardian_core::db::agent_messaging::{HostTaskMode, HOST_TASK_BUSY};
    let mode = if spec.busy_policy == BusyPolicy::Queue {
        HostTaskMode::Queue
    } else {
        HostTaskMode::IfVacant
    };
    let target = spec
        .target
        .as_ref()
        .ok_or_else(|| StepError::new("Missing live automation target"))?;
    let fence = AutomationTaskFence::new(
        target.generation.unwrap_or(0),
        spec.deadline,
        cancellation.map(Path::to_path_buf),
    )
    .bind(target.clone(), spec.deadline_ms);
    let permit = LiveTaskPermit(fence.clone());
    let remaining = || {
        if state.interactions.host_tasks_stopped() {
            return Err(StepError::new("Live automation is shutting down"));
        }
        if start_cancelled(cancellation) {
            return Err(StepError::new(
                "automation cancelled before live task admission",
            ));
        }
        let left = spec
            .deadline
            .saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() || chrono::Utc::now().timestamp_millis() >= spec.deadline_ms {
            return Err(StepError::new(
                "timed out before live automation task admission",
            ));
        }
        Ok(left)
    };
    loop {
        let left = remaining()?;
        let Some(lifecycle) = state.try_lock_agent_lifecycle(&spec.session_id).await else {
            tokio::time::sleep(left.min(Duration::from_millis(25))).await;
            continue;
        };
        let (admission, current) =
            crate::control::registered_agent_admission(state, &spec.session_id)
                .await
                .map_err(StepError::new)?;
        let left = remaining()?;
        if !target.matches(&current) {
            return Err(StepError::new(
                "Agent conversation changed before live automation admission",
            ));
        }

        // Recheck the original policy under lifecycle exclusion. This route
        // cannot switch to a background conversation, even if the agent went off.
        use AgentAdmission::*;
        match (admission, spec.busy_policy) {
            (Ready, _) | (Busy | ApprovalRequired | NotReady, BusyPolicy::Queue) => {}
            (Busy | ApprovalRequired | NotReady | Leased, BusyPolicy::Wait) => {
                drop(lifecycle);
                tokio::time::sleep(left.min(Duration::from_millis(25))).await;
                continue;
            }
            (Busy | ApprovalRequired | NotReady | Leased, BusyPolicy::Skip) => {
                return Err(StepError::skipped(format!(
                    "live automation task skipped: {}",
                    admission.failure_code()
                )));
            }
            _ => {
                return Err(StepError::new(format!(
                    "live automation task admission refused: {}",
                    admission.failure_code()
                )))
            }
        }
        let (watch_state, status, config) = {
            let agents = state.agents.lock().await;
            let agent = agents
                .get(&spec.session_id)
                .ok_or_else(|| StepError::new(format!("Agent {} not found", spec.session_id)))?;
            (
                agent.watch_state.clone(),
                agent.current_status.clone(),
                agent.config.clone(),
            )
        };
        let cursor = watch_state
            .lock()
            .map_err(|_| StepError::new("watch state lock poisoned"))?
            .latest_cursor();
        // Lifecycle exclusion pins the incarnation, not input readiness.
        // Status can change while we wait for the mailbox. Never block its
        // global mutation lock on the per-agent status lock.
        let task = state
            .interactions
            .try_admit_host_automation_task_for_run(
                (&spec.run_id, &spec.node, mode),
                &spec.session_id,
                &spec.prompt,
                fence.clone(),
                |input_blocked| ready_guard(target, &config, &status, admission, input_blocked),
                || {
                    if let Some(agent) = &spec.inbox_agent {
                        agent.record();
                    }
                },
            )
            .await;
        // A parked worker can leave input Ready long after an earlier
        // admission. The mailbox transaction, not the readiness observation,
        // decides which live visit owns the recipient.
        let task = match task {
            Ok(admitted) => admitted,
            Err(error) if error.code == HOST_TASK_BUSY => match spec.busy_policy {
                BusyPolicy::Wait => None,
                BusyPolicy::Skip => {
                    return Err(StepError::skipped(
                        "live automation task skipped: target_processing",
                    ))
                }
                _ => {
                    return Err(StepError::new(
                        "live automation task admission refused: target_processing",
                    ))
                }
            },
            Err(error) => return Err(StepError::new(error.to_string())),
        };
        if let Some(task) = task {
            return Ok(AdmittedLiveTask {
                task_id: task.record.id,
                watch_state,
                cursor,
                permit,
            });
        }
        drop(lifecycle);
        tokio::time::sleep(remaining()?.min(Duration::from_millis(25))).await;
    }
}

fn automation_reply_result(
    node: &str,
    reply: wardian_core::control::StructuredReply,
) -> Result<String, String> {
    match reply.status {
        ReplyStatus::Done => Ok(reply.body),
        ReplyStatus::Blocked | ReplyStatus::Failed => Err(format!(
            "automation node {node} task {}: {}",
            reply.request_id, reply.body
        )),
    }
}

async fn wait_for_live_agent_reply(
    app_state: &crate::state::AppState,
    watch_state: std::sync::Arc<Mutex<crate::state::AgentWatchState>>,
    mut since: String,
    request_id: &str,
    cancellation: Option<&Path>,
    timeout: Duration,
) -> Result<wardian_core::control::StructuredReply, String> {
    let started = tokio::time::Instant::now();
    loop {
        if let Some(reply) = app_state.interactions.structured_reply(request_id).await {
            return Ok(reply);
        }
        if cancellation.is_some_and(Path::is_file) {
            return Err("automation cancelled while waiting for the live task reply".into());
        }
        let snapshot = {
            let guard = watch_state
                .lock()
                .map_err(|_| "watch state lock poisoned".to_string())?;
            match guard.snapshot_since(Some(&since), Some(128 * 1024)) {
                Ok(snapshot) => snapshot,
                Err(error) if error.code() == "cursor_expired" => guard
                    .snapshot_since(None, Some(128 * 1024))
                    .map_err(|error| format!("watch state error: {}", error.code()))?,
                Err(error) => return Err(format!("watch state error: {}", error.code())),
            }
        };
        since = snapshot.cursor.clone();
        if let Some(error) = live_agent_terminal_failure(&snapshot) {
            return Err(error);
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            return Err(format!(
                "timed out waiting for live agent automation reply {request_id}"
            ));
        }
        tokio::time::sleep((timeout - elapsed).min(Duration::from_millis(25))).await;
    }
}

#[cfg(test)]
async fn wait_for_live_agent_status_transition_for_regression(
    state: std::sync::Arc<Mutex<crate::state::AgentWatchState>>,
    since: String,
    timeout: Duration,
) -> Result<crate::state::agent_watch::WatchSnapshot, String> {
    let started = std::time::Instant::now();
    let notify = state
        .lock()
        .map_err(|_| "watch state lock poisoned".to_string())?
        .notifier();

    loop {
        let notified = notify.notified();
        let snapshot = {
            let guard = state
                .lock()
                .map_err(|_| "watch state lock poisoned".to_string())?;
            guard
                .snapshot_since(Some(&since), Some(128 * 1024))
                .map_err(|error| format!("watch state error: {}", error.code()))?
        };

        if let Some(error) = live_agent_terminal_failure(&snapshot) {
            return Err(error);
        }

        let elapsed = started.elapsed();
        if elapsed >= timeout {
            return Err("timed out waiting for live agent automation node to complete".to_string());
        }
        if tokio::time::timeout(timeout - elapsed, notified)
            .await
            .is_err()
        {
            return Err("timed out waiting for live agent automation node to complete".to_string());
        }
    }
}

fn live_agent_terminal_failure(
    snapshot: &crate::state::agent_watch::WatchSnapshot,
) -> Option<String> {
    latest_terminal_status(snapshot).and_then(|status| match status.as_str() {
        "action_required" | "off" | "error" => Some(format!(
            "live agent reached {status} before completing automation node"
        )),
        _ => None,
    })
}

fn latest_terminal_status(snapshot: &crate::state::agent_watch::WatchSnapshot) -> Option<String> {
    snapshot.events.iter().rev().find_map(|event| {
        (event.kind == "status")
            .then(|| event.payload.get("status").and_then(|value| value.as_str()))
            .flatten()
            .map(wardian_core::identity::normalize_status)
    })
}

/// Test double: scripted responses keyed by node id; records call order.
#[cfg(test)]
#[derive(Default)]
pub struct FakeAgentRunner {
    responses: std::collections::HashMap<String, String>,
    calls: Mutex<Vec<String>>,
}

#[cfg(test)]
impl FakeAgentRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_response(mut self, node: &str, response: &str) -> Self {
        self.responses.insert(node.into(), response.into());
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("fake runner calls lock").clone()
    }
}

#[cfg(test)]
impl AgentRunner for FakeAgentRunner {
    fn run(&self, spec: AgentRunSpec) -> AgentRunFuture<'_> {
        Box::pin(async move {
            if let Some(agent) = &spec.inbox_agent {
                agent.record();
            }
            self.calls
                .lock()
                .expect("fake runner calls lock")
                .push(spec.node.clone());

            Ok(self
                .responses
                .get(&spec.node)
                .cloned()
                .unwrap_or_else(|| "{}".into()))
        })
    }
}

/// Test double for active-agent execution.
#[cfg(test)]
#[derive(Default)]
pub struct FakeLiveAgentRunner {
    responses: std::collections::HashMap<String, String>,
    calls: Mutex<Vec<String>>,
    mailbox: Option<std::sync::Arc<crate::state::InteractionState>>,
}

#[cfg(test)]
impl FakeLiveAgentRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_response(mut self, session_id: &str, response: &str) -> Self {
        self.responses.insert(session_id.into(), response.into());
        self
    }

    pub fn with_mailbox(mut self, mailbox: std::sync::Arc<crate::state::InteractionState>) -> Self {
        self.mailbox = Some(mailbox);
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .expect("fake live runner calls lock")
            .clone()
    }
}

#[cfg(test)]
impl LiveAgentRunner for FakeLiveAgentRunner {
    fn run_live(&self, spec: LiveAgentRunSpec) -> LiveAgentRunFuture<'_> {
        Box::pin(async move {
            if let Some(mailbox) = &self.mailbox {
                let generation = mailbox
                    .current_provider_input_generation(&spec.session_id)
                    .await
                    .unwrap_or(0);
                let fence = AutomationTaskFence::new(generation, spec.deadline, None);
                mailbox
                    .admit_host_automation_task_for_run(
                        &spec.run_id,
                        &spec.node,
                        &spec.session_id,
                        &spec.prompt,
                        fence,
                        || {
                            if let Some(agent) = &spec.inbox_agent {
                                agent.record();
                            }
                        },
                    )
                    .await
                    .map_err(|error| StepError::new(error.to_string()))?;
            } else if let Some(agent) = &spec.inbox_agent {
                agent.record();
            }
            self.calls
                .lock()
                .expect("fake live runner calls lock")
                .push(spec.session_id.clone());

            Ok(self
                .responses
                .get(&spec.session_id)
                .cloned()
                .unwrap_or_else(|| "{}".into()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn registered_capacity_only_skips_on_one_shot_contention() {
        let busy = || {
            CapacityStartError::Wait(ResourceWaitError::Waiting(WaitingReason::ConversationBusy))
        };
        assert!(registered_capacity_error(BusyPolicy::Skip, busy())
            .skipped_reason()
            .is_some());
        assert!(registered_capacity_error(BusyPolicy::Fail, busy())
            .skipped_reason()
            .is_none());

        for error in [
            ResourceWaitError::Cancelled,
            ResourceWaitError::Waiting(WaitingReason::MemoryUnavailable),
            ResourceWaitError::LeaseUncertain("closure is unknown".into()),
        ] {
            assert!(registered_capacity_error(BusyPolicy::Skip, error.into())
                .skipped_reason()
                .is_none());
        }
    }

    #[test]
    fn worker_error_classification_distinguishes_failure_uncertainty_and_cancellation() {
        let failed = crate::manager::HeadlessRunError::definite("provider rejected launch");
        let uncertain = crate::manager::HeadlessRunError::uncertain("connection lost after submit");
        let cancelled = crate::manager::HeadlessRunError::cancelled("owned run cancelled");

        assert_eq!(
            temporary_worker_error_state(&failed),
            Some(TemporaryWorkerState::Failed)
        );
        assert_eq!(temporary_worker_error_state(&uncertain), None);
        assert_eq!(
            temporary_worker_error_state(&cancelled),
            Some(TemporaryWorkerState::Cancelled)
        );
    }

    #[tokio::test]
    async fn fake_runner_returns_scripted_response_and_records_calls() {
        let runner = FakeAgentRunner::new().with_response("plan", "```json\n{\"ok\":true}\n```");
        let spec = AgentRunSpec {
            node: "plan".into(),
            provider: "mock".into(),
            cwd: std::path::PathBuf::from("."),
            prompt: "do".into(),
            session_id: String::new(),
            agent_session_id: None,
            resume_session: None,
            config_override: None,
            lease_owner: None,
            temporary_origin: None,
            start_request: None,
            inbox_agent: None,
        };
        let out = runner.run(spec).await.unwrap();
        assert!(out.contains("ok"));
        assert_eq!(runner.calls(), vec!["plan".to_string()]);
    }

    #[tokio::test]
    async fn live_agent_wait_does_not_complete_on_idle_status_alone() {
        let state = Arc::new(Mutex::new(crate::state::AgentWatchState::new(
            "agent-1".to_string(),
            16,
            4096,
        )));
        let since = state.lock().expect("watch state lock").latest_cursor();
        {
            let mut guard = state.lock().expect("watch state lock");
            guard.push_output(b"stale terminal repaint text");
            guard.push_event("status", serde_json::json!({ "status": "idle" }));
        }

        let result = wait_for_live_agent_status_transition_for_regression(
            state,
            since,
            Duration::from_millis(10),
        )
        .await;

        assert_eq!(
            result.expect_err("idle status alone must not complete a live automation node"),
            "timed out waiting for live agent automation node to complete"
        );
    }

    #[tokio::test]
    async fn live_agent_reply_wait_completes_only_after_structured_reply() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let app_state = crate::state::AppState::new();
        let watch_state = Arc::new(Mutex::new(crate::state::AgentWatchState::new(
            "agent-1".to_string(),
            16,
            4096,
        )));
        let since = watch_state
            .lock()
            .expect("watch state lock")
            .latest_cursor();
        {
            let mut guard = watch_state.lock().expect("watch state lock");
            guard.push_output(b"stale terminal repaint text");
            guard.push_event("status", serde_json::json!({ "status": "idle" }));
        }
        let task = app_state
            .interactions
            .admit_host_automation_task(
                "wf_test_reply",
                "test-node",
                "agent-1",
                "write the file",
                || {},
            )
            .await
            .unwrap()
            .record;
        let task_id = task.id.clone();

        let wait = wait_for_live_agent_reply(
            &app_state,
            watch_state,
            since,
            &task_id,
            None,
            Duration::from_secs(1),
        );
        let complete = async {
            tokio::time::sleep(Duration::from_millis(25)).await;
            app_state
                .interactions
                .reply_agent_message("agent-1", &task_id, ReplyStatus::Done, "{\"ok\":true}")
                .await
                .expect("complete automation task")
        };

        let (reply, _) = tokio::join!(wait, complete);

        let reply = reply.expect("structured reply should complete automation node");
        assert_eq!(reply.status, ReplyStatus::Done);
        assert_eq!(reply.body, "{\"ok\":true}");
    }

    #[tokio::test]
    async fn live_agent_reply_wait_ignores_printed_reply_command_after_idle() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let app_state = crate::state::AppState::new();
        let watch_state = Arc::new(Mutex::new(crate::state::AgentWatchState::new(
            "agent-1".to_string(),
            16,
            4096,
        )));
        let since = watch_state
            .lock()
            .expect("watch state lock")
            .latest_cursor();
        let task = app_state
            .interactions
            .admit_host_automation_task(
                "wf_test_marker",
                "test-node",
                "agent-1",
                "write the file",
                || {},
            )
            .await
            .unwrap()
            .record;
        let task_id = task.id.clone();
        {
            let mut guard = watch_state.lock().expect("watch state lock");
            guard.push_transcript(wardian_core::control::WatchTranscriptMessage {
                role: "assistant".to_string(),
                text: format!(
                    "Final automation output\n\nwardian reply {task_id} --status done --stdin"
                ),
                provider: "gemini".to_string(),
                turn_id: None,
                source: Some("gemini_log".to_string()),
                provider_provenance: None,
            });
            guard.push_event("status", serde_json::json!({ "status": "idle" }));
        }

        let error = wait_for_live_agent_reply(
            &app_state,
            watch_state,
            since,
            &task_id,
            None,
            Duration::from_millis(10),
        )
        .await
        .expect_err("printed reply command should not complete automation task");

        assert!(error.contains("timed out waiting for live agent automation reply"));
        assert!(app_state
            .interactions
            .structured_reply(&task_id)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn live_agent_reply_wait_survives_watch_cursor_rollover() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let app_state = crate::state::AppState::new();
        let watch_state = Arc::new(Mutex::new(crate::state::AgentWatchState::new(
            "agent-1".to_string(),
            2,
            4096,
        )));
        let since = watch_state
            .lock()
            .expect("watch state lock")
            .latest_cursor();
        let task = app_state
            .interactions
            .admit_host_automation_task(
                "wf_test_cursor_rollover",
                "test-node",
                "agent-1",
                "write the file",
                || {},
            )
            .await
            .unwrap()
            .record;
        let task_id = task.id.clone();
        {
            let mut guard = watch_state.lock().expect("watch state lock");
            guard.push_event("status", serde_json::json!({ "status": "processing" }));
            guard.push_transcript(wardian_core::control::WatchTranscriptMessage {
                role: "assistant".to_string(),
                text: "working".to_string(),
                provider: "mock".to_string(),
                turn_id: None,
                source: None,
                provider_provenance: None,
            });
            guard.push_output(b"still working");
        }

        let wait = wait_for_live_agent_reply(
            &app_state,
            watch_state,
            since,
            &task_id,
            None,
            Duration::from_secs(1),
        );
        let complete = async {
            tokio::time::sleep(Duration::from_millis(25)).await;
            app_state
                .interactions
                .reply_agent_message("agent-1", &task_id, ReplyStatus::Done, "{\"ok\":true}")
                .await
                .expect("complete automation task")
        };

        let (reply, _) = tokio::join!(wait, complete);

        let reply = reply.expect("cursor rollover should not fail structured reply waits");
        assert_eq!(reply.status, ReplyStatus::Done);
        assert_eq!(reply.body, "{\"ok\":true}");
    }
    async fn ready_spec(
        state: &crate::state::AppState,
        run: &str,
        policy: BusyPolicy,
    ) -> LiveAgentRunSpec {
        use crate::automation::resolve::{choose_agent_route, PlannedAgentRoute};
        use wardian_core::models::AgentConversationMode;

        let (first, target) = crate::control::registered_agent_admission(state, "receiver")
            .await
            .unwrap();
        assert_eq!(first, AgentAdmission::Ready);
        let PlannedAgentRoute::OpenSession(busy_policy) =
            choose_agent_route(AgentConversationMode::Current, policy, first)
        else {
            panic!("ready current conversation must use the live route");
        };
        LiveAgentRunSpec {
            run_id: run.into(),
            node: "work".into(),
            session_id: "receiver".into(),
            prompt: "wait for idle".into(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(2),
            deadline_ms: chrono::Utc::now().timestamp_millis() + 2000,
            busy_policy,
            target: Some(target),
            inbox_agent: None,
        }
    }

    async fn idle_receiver() -> crate::state::AppState {
        let state = crate::state::AppState::new();
        let agent = crate::control::tests::test_agent("receiver", "Receiver", "Test");
        *agent.current_status.lock().unwrap() = "Idle".into();
        state.agents.lock().await.insert("receiver".into(), agent);
        state
    }

    fn host_visits() -> Vec<(String, String)> {
        wardian_core::db::agent_messaging::with_db(|conn| {
            let mut query = conn.prepare(
                "SELECT h.run_id,h.interaction_id FROM agent_message_host_tasks h
                JOIN agent_message_availability a ON a.interaction_id=h.interaction_id
                WHERE a.recipient='receiver' ORDER BY a.sequence",
            )?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn ready_waiters_exclude_each_other_until_the_exact_reply() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let state = idle_receiver().await;
        let left = ready_spec(&state, "first", BusyPolicy::Wait).await;
        let right = ready_spec(&state, "second", BusyPolicy::Wait).await;
        // Both have selected Ready. Park the real mailbox writer with the
        // first inside lifecycle exclusion, and keep the worker unscheduled.
        let gate = state.interactions.hold_mailbox_admission().await;
        let mut one = std::pin::pin!(admit_live_task_for_run(&state, &left, None));
        let mut two = std::pin::pin!(admit_live_task_for_run(&state, &right, None));
        assert!(futures_util::poll!(&mut one).is_pending());
        assert!(state.try_lock_agent_lifecycle("receiver").await.is_none());
        assert!(futures_util::poll!(&mut two).is_pending());
        drop(gate);
        let first = one.await.unwrap();
        tokio::time::advance(Duration::from_millis(50)).await;
        assert!(futures_util::poll!(&mut two).is_pending());
        assert!(state.try_lock_agent_lifecycle("receiver").await.is_some());
        drop(state.interactions.hold_mailbox_admission().await);
        let peer = crate::control::tests::test_agent("peer", "Peer", "Test");
        *peer.current_status.lock().unwrap() = "Idle".into();
        state.agents.lock().await.insert("peer".into(), peer);
        let mut peer = ready_spec(&state, "independent", BusyPolicy::Wait).await;
        peer.session_id = "peer".into();
        peer.target = Some(
            crate::control::registered_agent_admission(&state, "peer")
                .await
                .unwrap()
                .1,
        );
        let parallel = admit_live_task_for_run(&state, &peer, None).await.unwrap();
        assert!(state
            .interactions
            .expire_pending_host_task(&parallel.task_id)
            .await
            .unwrap());
        for policy in [BusyPolicy::Fail, BusyPolicy::Skip] {
            let spec = ready_spec(&state, "refused", policy).await;
            let err = admit_live_task_for_run(&state, &spec, None)
                .await
                .err()
                .unwrap();
            assert_eq!(err.skipped_reason().is_some(), policy == BusyPolicy::Skip);
            assert!(err.0.contains("target_processing"));
        }
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.record.id, first.task_id);
        tokio::time::advance(Duration::from_millis(50)).await;
        assert!(futures_util::poll!(&mut two).is_pending());
        state
            .interactions
            .finish_agent_task(&claim, "provider_visible")
            .await
            .unwrap();
        assert!(state
            .interactions
            .reply_agent_message("other", &first.task_id, ReplyStatus::Done, "wrong")
            .await
            .is_err());
        tokio::time::advance(Duration::from_millis(50)).await;
        assert!(futures_util::poll!(&mut two).is_pending());
        let mut expected = vec![("first".to_string(), first.task_id.clone())];
        assert_eq!(host_visits(), expected);
        state
            .interactions
            .reply_agent_message("receiver", &first.task_id, ReplyStatus::Done, "first only")
            .await
            .unwrap();
        let second = two.await.unwrap();
        assert_ne!(second.task_id, first.task_id);
        let persisted = wardian_core::db::agent_messaging::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT host_deadline_ms FROM agent_message_delivery WHERE interaction_id=?1",
                [&second.task_id],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .unwrap();
        assert_eq!(persisted, right.deadline_ms);
        expected.push(("second".into(), second.task_id.clone()));
        assert_eq!(host_visits(), expected);
        assert!(state
            .interactions
            .expire_pending_host_task(&second.task_id)
            .await
            .unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn early_host_reply_finishes_step_but_only_exact_turn_closure_reopens_task_claims() {
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = idle_receiver().await;
        let mailbox = &state.interactions;
        let generation = mailbox
            .start_provider_input_generation(
                "receiver",
                wardian_core::control::ProviderInputReadiness::Ready,
                None,
            )
            .await
            .generation;
        let spec = ready_spec(&state, "first", BusyPolicy::Wait).await;
        let first = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let claim = mailbox
            .claim_agent_task("receiver", generation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.record.id, first.task_id);
        mailbox
            .prepare_agent_codex_task_root(&claim, "receiver", "session")
            .await
            .unwrap();
        mailbox
            .reply_agent_message("receiver", &first.task_id, ReplyStatus::Done, "early")
            .await
            .unwrap();
        assert_eq!(
            mailbox.structured_reply(&first.task_id).await.unwrap().body,
            "early"
        );
        // The workflow can drop its permit even before the provider ACK.
        drop(first);
        let fail = ready_spec(&state, "fail", BusyPolicy::Fail).await;
        assert!(admit_live_task_for_run(&state, &fail, None)
            .await
            .err()
            .unwrap()
            .0
            .contains("target_processing"));
        let queue = ready_spec(&state, "queued", BusyPolicy::Queue).await;
        let second = admit_live_task_for_run(&state, &queue, None).await.unwrap();
        let peer = mailbox
            .admit_agent_message(wardian_core::db::agent_messaging::Admission {
                sender: "peer",
                recipient: "receiver",
                message: "ordinary",
                idempotency_key: None,
                task: true,
                generation,
            })
            .await
            .unwrap()
            .record
            .id;
        assert!(mailbox
            .claim_exact_background_task("receiver", generation, &peer)
            .await
            .unwrap()
            .is_none());
        let binding = mailbox
            .bind_agent_task_turn(&claim, "session", "turn", "start")
            .await
            .unwrap();
        // Poll only the waiter outside this test task's cooperative budget.
        // A scheduler yield after the preceding mailbox operations must not
        // look like a missed notification. No time advances between polls.
        let mut waiting = std::pin::pin!(tokio::task::unconstrained(wait_for_live_turn(
            &state,
            "receiver",
            &second.task_id
        )));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let mut wrong = binding.clone();
        wrong.provider_turn_id = "unrelated".into();
        assert!(mailbox
            .complete_agent_task_turn(&wrong, ReplyStatus::Done, "other", None)
            .await
            .is_err());
        assert!(mailbox
            .claim_agent_task("receiver", generation)
            .await
            .unwrap()
            .is_none());
        assert!(mailbox
            .claim_exact_background_task("receiver", generation, &peer)
            .await
            .unwrap()
            .is_none());
        assert!(mailbox
            .receive_agent_messages("receiver", None, None, 100)
            .await
            .unwrap()
            .messages
            .is_empty());
        assert!(futures_util::poll!(&mut waiting).is_pending());

        assert!(mailbox
            .complete_agent_task_turn(&binding, ReplyStatus::Done, "later", None)
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            mailbox
                .structured_reply(&binding.request_id)
                .await
                .unwrap()
                .body,
            "early"
        );
        use wardian_core::db::agent_messaging as store;
        assert!(store::with_db(|conn| store::host_turn_settled(conn, &binding)).unwrap());
        assert!(matches!(
            futures_util::poll!(&mut waiting),
            std::task::Poll::Ready(Ok(()))
        ));
        assert!(mailbox
            .expire_pending_host_task(&second.task_id)
            .await
            .unwrap());
        assert_eq!(
            mailbox
                .claim_exact_background_task("receiver", generation, &peer)
                .await
                .unwrap()
                .unwrap()
                .record
                .id,
            peer
        );
    }

    #[tokio::test(start_paused = true)]
    async fn uncertain_host_survives_restart_and_blocks_queue_handoff() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let id = {
            let state = idle_receiver().await;
            let spec = ready_spec(&state, "before", BusyPolicy::Wait).await;
            let first = admit_live_task_for_run(&state, &spec, None).await.unwrap();
            let claim = state
                .interactions
                .claim_agent_task("receiver", 0)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(claim.record.id, first.task_id);
            state
                .interactions
                .finish_agent_task(&claim, "uncertain")
                .await
                .unwrap();
            assert!(!state
                .interactions
                .expire_pending_host_task(&first.task_id)
                .await
                .unwrap());
            first.task_id
        };
        let runs = tempfile::tempdir().unwrap();
        assert!(crate::automation::runs::fail_interrupted_runs(runs.path()).is_empty());
        let state = idle_receiver().await;
        let mut wait = ready_spec(&state, "deadline", BusyPolicy::Wait).await;
        wait.deadline = tokio::time::Instant::now() + Duration::from_millis(75);
        assert!(admit_live_task_for_run(&state, &wait, None)
            .await
            .err()
            .unwrap()
            .0
            .contains("timed out"));
        let finished = tokio::time::Instant::now();
        assert!(finished >= wait.deadline && finished <= wait.deadline + Duration::from_millis(2));
        assert_eq!(host_visits(), vec![("before".to_string(), id.clone())]);

        let spec = ready_spec(&state, "queued", BusyPolicy::Queue).await;
        let next = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        assert_ne!(next.task_id, id);
        let mut turn = std::pin::pin!(wait_for_live_turn(&state, "receiver", &next.task_id));
        assert!(futures_util::poll!(&mut turn).is_pending());
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .is_none());
        state
            .interactions
            .reply_agent_message("receiver", &id, ReplyStatus::Done, "late")
            .await
            .unwrap();
        assert!(matches!(
            futures_util::poll!(&mut turn),
            std::task::Poll::Ready(Ok(()))
        ));
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.record.id, next.task_id);
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .is_none());
        assert_eq!(host_visits().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn unavailable_or_reassigned_receiver_cannot_inherit_a_visit() {
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = idle_receiver().await;
        let spec = ready_spec(&state, "owner", BusyPolicy::Wait).await;
        let task = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let spec = ready_spec(&state, "cancel", BusyPolicy::Wait).await;
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("cancel.marker");
        let mut cancelled = std::pin::pin!(admit_live_task_for_run(&state, &spec, Some(&marker)));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        std::fs::write(&marker, b"cancelled").unwrap();
        assert!(cancelled.await.err().unwrap().0.contains("cancelled"));
        let other = ready_spec(&state, "other", BusyPolicy::Wait).await;
        let mut waiting = std::pin::pin!(admit_live_task_for_run(&state, &other, None));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let agent = state.agents.lock().await.remove("receiver").unwrap();
        assert!(waiting.await.is_err());
        agent.config.lock().unwrap().resume_session = Some("different".into());
        state.agents.lock().await.insert("receiver".into(), agent);
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .is_none());
        assert!(state
            .interactions
            .expire_pending_host_task(&task.task_id)
            .await
            .unwrap());
        assert_eq!(host_visits().len(), 1);

        let spec = ready_spec(&state, "shutdown", BusyPolicy::Wait).await;
        let _active = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let mut pending = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
        assert!(futures_util::poll!(&mut pending).is_pending());
        state.interactions.shutdown_host_tasks().await;
        assert!(pending.await.err().unwrap().0.contains("shutting down"));
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .is_none());
        assert_eq!(host_visits().len(), 2);
        assert!(wardian_core::db::agent_messaging::with_db(|conn| {
            wardian_core::db::agent_messaging::pending_host_visits(conn, "receiver")
        })
        .unwrap()
        .is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn closed_visit_releases_only_after_proven_prewrite_return() {
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = idle_receiver().await;
        let spec = ready_spec(&state, "expired", BusyPolicy::Wait).await;
        let first = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert!(!state
            .interactions
            .expire_pending_host_task(&first.task_id)
            .await
            .unwrap());
        let spec = ready_spec(&state, "next", BusyPolicy::Wait).await;
        let mut waiting = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        state
            .interactions
            .release_agent_message_before_write(&claim)
            .await
            .unwrap();
        let second = waiting.await.unwrap();
        assert_ne!(second.task_id, first.task_id);
        drop(second);
        let spec = ready_spec(&state, "last", BusyPolicy::Wait).await;
        let third = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        assert_eq!(
            state
                .interactions
                .claim_agent_task("receiver", 0)
                .await
                .unwrap()
                .unwrap()
                .record
                .id,
            third.task_id
        );
        assert_eq!(host_visits().len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn worker_contention_rearms_only_the_original_pending_head() {
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = idle_receiver().await;
        let spec = ready_spec(&state, "retry", BusyPolicy::Wait).await;
        let task = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let retry = || wait_for_live_retry(&state, "receiver", &task.task_id, &task.permit.0);
        // The worker observes a transient miss before its caller even
        // starts waiting for a retry. There is no subsequent status event.
        let roster = state.agents.lock().await;
        assert!(state
            .interactions
            .next_dispatchable_task_id("receiver", true)
            .await
            .unwrap()
            .is_none());
        drop(roster);
        tokio::time::timeout(Duration::from_millis(100), retry())
            .await
            .unwrap()
            .unwrap();
        let roster = state.agents.lock().await;
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .is_none());
        drop(roster);
        tokio::time::timeout(Duration::from_millis(100), retry())
            .await
            .unwrap()
            .unwrap();
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.record.id, task.task_id);
        // Another Wait owns lifecycle briefly after dispatch dropped its
        // guard. No second wake until the exact prewrite claim is returned.
        let parked = state
            .interactions
            .automation_task_fence(&claim)
            .await
            .unwrap()
            .unwrap()
            .detached();
        let competing = state.lock_agent_lifecycle("receiver").await;
        assert!(matches!(
            parked.acquire_write(None),
            Err("automation_task_contended")
        ));
        drop(competing);
        let mut wake = std::pin::pin!(retry());
        assert!(futures_util::poll!(&mut wake).is_pending());
        tokio::time::advance(Duration::from_millis(50)).await;
        assert!(futures_util::poll!(&mut wake).is_pending());
        state
            .interactions
            .release_agent_message_before_write(&claim)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_millis(100), wake)
            .await
            .unwrap()
            .unwrap();
        let second = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.record.id, task.task_id);
        assert_ne!(claim.token, second.token);
        assert!(!parked.is_open());
        let claim = second;
        let renewed = state
            .interactions
            .automation_task_fence(&claim)
            .await
            .unwrap()
            .unwrap()
            .detached();
        assert!(renewed.is_open());
        // Even a delayed signal after handoff cannot cause another wake.
        let roster = state.agents.lock().await;
        assert!(!task.permit.0.is_open());
        drop(roster);
        state
            .interactions
            .finish_agent_task(&claim, "uncertain")
            .await
            .unwrap();
        assert!(!renewed.is_open());
        assert!(tokio::time::timeout(Duration::from_millis(300), retry())
            .await
            .is_err());
        assert_eq!(host_visits().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn live_automation_rechecks_the_selected_policy_at_final_admission() {
        use crate::control::test_support::next_pending_task_id;
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        let agent = crate::control::tests::test_agent("receiver", "Receiver", "Test");
        let status = agent.current_status.clone();
        state.agents.lock().await.insert("receiver".into(), agent);
        let next = || next_pending_task_id("receiver").unwrap();

        for (run, policy, becomes_busy) in [
            ("ready", BusyPolicy::Skip, false),
            ("waiting", BusyPolicy::Wait, true),
            ("queued", BusyPolicy::Queue, true),
            ("skipped", BusyPolicy::Skip, true),
            ("failed", BusyPolicy::Fail, true),
        ] {
            *status.lock().unwrap() = "Idle".into();
            let spec = ready_spec(&state, run, policy).await;
            // The real lifecycle lock is the barrier between route selection
            // and the final check. No wall-clock sleeps or provider are needed.
            let gate = state.try_lock_agent_lifecycle("receiver").await.unwrap();
            let mut admission = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
            assert!(futures_util::poll!(&mut admission).is_pending());
            drop(gate);
            // Force a second interleaving after the lifecycle check saw
            // Ready but before the mailbox has acquired write authority.
            let mailbox = state.interactions.hold_mailbox_admission().await;
            tokio::time::advance(Duration::from_millis(50)).await;
            assert!(futures_util::poll!(&mut admission).is_pending());
            assert!(state.try_lock_agent_lifecycle("receiver").await.is_none());
            if becomes_busy {
                *status.lock().unwrap() = "Processing".into();
            }
            drop(mailbox);
            if policy == BusyPolicy::Wait {
                tokio::time::advance(Duration::from_millis(50)).await;
                assert!(futures_util::poll!(&mut admission).is_pending());
                assert!(next().is_none());
                *status.lock().unwrap() = "Idle".into();
            }
            if becomes_busy && matches!(policy, BusyPolicy::Skip | BusyPolicy::Fail) {
                let err = admission.await.err().expect("no busy task");
                assert_eq!(err.skipped_reason().is_some(), policy == BusyPolicy::Skip);
                assert!(err.0.contains("target_processing"), "{err}");
            } else {
                let task = admission.await.unwrap();
                assert_eq!(next().as_deref(), Some(task.task_id.as_str()));
                assert!(state
                    .interactions
                    .expire_pending_host_task(&task.task_id)
                    .await
                    .unwrap());
            }
            assert!(next().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn live_admission_cannot_outlive_its_original_run_or_conversation() {
        use crate::control::test_support::next_pending_task_id;
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        let agent = || crate::control::tests::test_agent("receiver", "Receiver", "Test");
        let first = agent();
        let status = first.current_status.clone();
        *status.lock().unwrap() = "Idle".into();
        state.agents.lock().await.insert("receiver".into(), first);
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("cancel.marker");

        let spec = ready_spec(&state, "deadline", BusyPolicy::Wait).await;
        *status.lock().unwrap() = "Processing".into();
        let mut wait = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
        assert!(futures_util::poll!(&mut wait).is_pending());
        tokio::time::advance(spec.deadline - tokio::time::Instant::now()).await;
        *status.lock().unwrap() = "Idle".into();
        assert!(wait.await.err().unwrap().0.contains("timed out"));

        let spec = ready_spec(&state, "cancel", BusyPolicy::Queue).await;
        let gate = state.try_lock_agent_lifecycle("receiver").await.unwrap();
        let mut pending = std::pin::pin!(admit_live_task_for_run(&state, &spec, Some(&marker)));
        assert!(futures_util::poll!(&mut pending).is_pending());
        std::fs::write(&marker, b"cancelled").unwrap();
        drop(gate);
        assert!(pending.await.err().unwrap().0.contains("cancelled"));

        let spec = ready_spec(&state, "generation", BusyPolicy::Wait).await;
        *status.lock().unwrap() = "Processing".into();
        let mut reset = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
        assert!(futures_util::poll!(&mut reset).is_pending());
        state
            .interactions
            .start_provider_input_generation(
                "receiver",
                wardian_core::control::ProviderInputReadiness::Ready,
                None,
            )
            .await;
        *status.lock().unwrap() = "Idle".into();
        assert!(reset
            .await
            .err()
            .unwrap()
            .0
            .contains("conversation changed"));

        let spec = ready_spec(&state, "conversation", BusyPolicy::Queue).await;
        let mailbox = state.interactions.hold_mailbox_admission().await;
        let mut changed = std::pin::pin!(admit_live_task_for_run(&state, &spec, None));
        assert!(futures_util::poll!(&mut changed).is_pending());
        let config = state.agents.lock().await["receiver"].config.clone();
        config.lock().unwrap().resume_session = Some("other".into());
        drop(mailbox);
        assert!(changed
            .await
            .err()
            .unwrap()
            .0
            .contains("conversation changed"));

        let spec = ready_spec(&state, "replacement", BusyPolicy::Skip).await;
        let replacement = agent();
        replacement.config.lock().unwrap().resume_session = Some("other".into());
        *replacement.current_status.lock().unwrap() = "Idle".into();
        state
            .agents
            .lock()
            .await
            .insert("receiver".into(), replacement);
        let err = admit_live_task_for_run(&state, &spec, None)
            .await
            .err()
            .unwrap();
        assert!(err.skipped_reason().is_none());
        assert!(err.0.contains("conversation changed"));
        assert!(next_pending_task_id("receiver").unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn pause_fences_pending_and_parked_live_visits_through_recovery() {
        use wardian_core::agent_lifecycle_intent as intent;
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let state = idle_receiver().await;
        state
            .agents
            .lock()
            .await
            .get_mut("receiver")
            .unwrap()
            .runtime_generation = Some(42);
        let spec = ready_spec(&state, "writer", BusyPolicy::Wait).await;
        let task = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        let parked = state
            .interactions
            .automation_task_fence(&claim)
            .await
            .unwrap()
            .unwrap()
            .detached();
        assert!(parked.is_open());
        let queued = ready_spec(&state, "queue", BusyPolicy::Queue).await;
        let next = admit_live_task_for_run(&state, &queued, None)
            .await
            .unwrap();
        let selected = ready_spec(&state, "selected", BusyPolicy::Queue).await;
        let lifecycle = state.lock_agent_lifecycle("receiver").await;
        assert!(!parked.is_open());
        let pause = intent::record_agent_pause(
            "receiver",
            None,
            intent::PauseTarget {
                host_incarnation: [1; 16],
                runtime_generation: Some(42),
            },
        )
        .unwrap();
        drop(lifecycle);
        assert!(!parked.is_open());
        assert!(admit_live_task_for_run(&state, &selected, None)
            .await
            .is_err());
        // The exact old-host recovery CAS confirms the stop. Paused remains
        // authoritative even while projection still reads Idle.
        let exact = intent::inspect_unbound_pause("receiver").unwrap().unwrap();
        intent::confirm_unbound_pause_recovery(
            "receiver",
            &exact,
            uuid::Uuid::from_bytes([2; 16]),
            chrono::Utc::now() + chrono::Duration::minutes(1),
        )
        .unwrap();
        assert!(
            intent::inspect_unbound_pause("receiver")
                .unwrap()
                .unwrap()
                .stop_confirmed
        );
        assert!(!parked.is_open());
        state
            .interactions
            .finish_agent_task(&claim, "failed_before_submit")
            .await
            .unwrap();
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .is_err());
        intent::advance_agent_lifecycle_intent(
            "receiver",
            Some(pause.revision),
            intent::AgentLifecycleIntent::Active,
        )
        .unwrap();
        assert!(!parked.is_open());
        assert!(state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .is_err());
        assert!(state
            .interactions
            .expire_pending_host_task(&next.task_id)
            .await
            .unwrap());
        assert!(!state
            .interactions
            .expire_pending_host_task(&task.task_id)
            .await
            .unwrap());
        assert_eq!(host_visits().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn startup_status_replacement_and_input_generation_revoke_parked_writes() {
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = idle_receiver().await;
        state
            .agents
            .lock()
            .await
            .get_mut("receiver")
            .unwrap()
            .runtime_generation = Some(42);
        for change in ["status", "runtime", "provider"] {
            let spec = ready_spec(&state, change, BusyPolicy::Wait).await;
            let task = admit_live_task_for_run(&state, &spec, None).await.unwrap();
            let claim = state
                .interactions
                .claim_agent_task("receiver", 0)
                .await
                .unwrap()
                .unwrap();
            let parked = state
                .interactions
                .automation_task_fence(&claim)
                .await
                .unwrap()
                .unwrap();
            assert!(parked.is_open());
            match change {
                // Startup handoff can keep the generation and config while
                // publishing a different status owner.
                "status" => {
                    state
                        .agents
                        .lock()
                        .await
                        .get_mut("receiver")
                        .unwrap()
                        .current_status = Arc::new(Mutex::new("Idle".into()))
                }
                "runtime" => {
                    state
                        .agents
                        .lock()
                        .await
                        .get_mut("receiver")
                        .unwrap()
                        .runtime_generation = Some(43)
                }
                _ => {
                    state
                        .interactions
                        .start_provider_input_generation(
                            "receiver",
                            wardian_core::control::ProviderInputReadiness::Ready,
                            None,
                        )
                        .await;
                }
            }
            assert!(!parked.is_open());
            state
                .interactions
                .release_agent_message_before_write(&claim)
                .await
                .unwrap();
            assert!(state
                .interactions
                .expire_pending_host_task(&task.task_id)
                .await
                .unwrap());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn canonical_automation_timeout_preserves_uncertainty_and_accepts_late_reply() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        let agent = crate::control::tests::test_agent("receiver", "Receiver", "Test");
        let status = agent.current_status.clone();
        *status.lock().unwrap() = "Idle".into();
        state.agents.lock().await.insert("receiver".into(), agent);
        let spec = ready_spec(&state, "timeout-run", BusyPolicy::Queue).await;
        *status.lock().unwrap() = "Processing".into();
        let task = admit_live_task_for_run(&state, &spec, None).await.unwrap();
        *status.lock().unwrap() = "Idle".into();
        let claim = state
            .interactions
            .claim_agent_task("receiver", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.record.id, task.task_id);
        state
            .interactions
            .finish_agent_task(&claim, "uncertain")
            .await
            .unwrap();
        let watch = task.watch_state.clone();
        let cursor = task.cursor.clone();
        // Before expiry the original permit is still open. Uncertainty itself
        // must exclude another claim, including a background wakeup.
        for live in [true, false] {
            assert!(state
                .interactions
                .next_dispatchable_task_id("receiver", live)
                .await
                .unwrap()
                .is_none());
        }
        let before = state.interactions.interaction(&task.task_id).await.unwrap();
        let error = wait_for_live_agent_reply(
            &state,
            watch.clone(),
            cursor.clone(),
            &task.task_id,
            None,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert!(error.contains(&task.task_id));
        assert!(!state
            .interactions
            .expire_pending_host_task(&task.task_id)
            .await
            .unwrap());
        assert_eq!(
            state.interactions.interaction(&task.task_id).await.unwrap(),
            before
        );
        assert!(state
            .interactions
            .structured_reply(&task.task_id)
            .await
            .is_none());
        assert!(
            state
                .interactions
                .claim_agent_task("receiver", 0)
                .await
                .unwrap()
                .is_none(),
            "timeout cannot replay uncertain work"
        );
        assert!(state
            .interactions
            .receive_agent_messages("receiver", None, None, 100)
            .await
            .unwrap()
            .messages
            .is_empty());
        state
            .interactions
            .reply_agent_message(
                "receiver",
                &task.task_id,
                ReplyStatus::Done,
                "late correlated result",
            )
            .await
            .unwrap();
        let reply =
            wait_for_live_agent_reply(&state, watch, cursor, &task.task_id, None, Duration::ZERO)
                .await
                .unwrap();
        assert_eq!(
            automation_reply_result(&spec.node, reply).unwrap(),
            "late correlated result"
        );
    }

    #[tokio::test]
    async fn canonical_automation_reply_status_controls_node_result() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let state = crate::state::AppState::new();
        for status in [ReplyStatus::Done, ReplyStatus::Blocked, ReplyStatus::Failed] {
            let task = state
                .interactions
                .admit_host_automation_task("status-run", "node", "receiver", "work", || {})
                .await
                .unwrap();
            let replied = state
                .interactions
                .reply_agent_message("receiver", &task.record.id, status.clone(), "node output")
                .await
                .unwrap();
            let result = automation_reply_result("node", replied.reply);
            match status {
                ReplyStatus::Done => assert_eq!(result.unwrap(), "node output"),
                ReplyStatus::Blocked | ReplyStatus::Failed => {
                    let error = result.unwrap_err();
                    assert!(error.contains(&task.record.id));
                    assert!(error.contains("node output"));
                }
            }
        }
    }
}

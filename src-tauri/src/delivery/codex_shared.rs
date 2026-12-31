//! A generation-bound connection to a broker-owned Codex app-server.
//!
//! This module never discovers another daemon, starts a turn during connection,
//! retries a written request, or answers an interactive approval request.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex as StdMutex,
};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, oneshot, watch, Mutex};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

mod completion;
mod diagnostics;
mod final_items;
mod launch_config;
mod launch_model;
mod owner;
use owner::initial_checkpoint;
mod proxy;
mod proxy_input;
mod recovery_wire;
use recovery_wire::{RecoveryReadGate, RecoveryRequestLease};
#[cfg(test)]
mod startup_tests;
mod stderr_capture;
mod task_delivery;
mod task_receipts;
#[cfg(test)]
pub(crate) mod test_support;
mod version;
#[cfg(test)]
pub(crate) use owner::spawn_codex_owner_at_lease_boundary;
pub(crate) use owner::StartupWait;
pub use owner::{CodexSharedOwner, CodexThreadExit, CodexTuiAttachment};

// Erase only the split writer, preserving each transport's handshake buffers.
type SocketWriter = Box<
    dyn futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin + Send,
>;
type PendingReply = oneshot::Sender<Result<Value, CodexSharedError>>;
pub(super) const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy)]
enum RequestAuthority<'a> {
    Automation(&'a super::admission::AutomationTaskFence),
    NativeInput {
        client: Option<&'a crate::remote::client_messages::ClientSendAuthority>,
        deadline_at: Option<&'a str>,
    },
    Recovery {
        lease: RecoveryRequestLease<'a>,
        native_id: &'a str,
    },
}

/// A request can be uncertain even when the socket write returned an error.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexSharedError {
    pub code: String,
    pub message: String,
    pub provider_boundary_crossed: bool,
}

impl std::fmt::Display for CodexSharedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl CodexSharedError {
    pub(crate) fn registered_start_error(error: &crate::manager::HeadlessRunError) -> Self {
        if error.cancelled_before_submit() {
            Self::startup_interrupted("cancelled_before_submit")
        } else if error.failed_before_submit() {
            Self::unsupported(error.message())
        } else {
            Self::uncertain(error.message())
        }
    }

    pub(super) fn startup_interrupted(code: &'static str) -> Self {
        Self {
            code: code.into(),
            message: code.into(),
            provider_boundary_crossed: false,
        }
    }
}

impl std::error::Error for CodexSharedError {}

impl CodexSharedError {
    fn connection_pending(message: impl Into<String>) -> Self {
        Self {
            code: "connection_pending".into(),
            message: message.into(),
            provider_boundary_crossed: false,
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            code: "unsupported".into(),
            message: message.into(),
            provider_boundary_crossed: false,
        }
    }

    pub(crate) fn uncertain(message: impl Into<String>) -> Self {
        Self {
            code: "submitted_unconfirmed".into(),
            message: message.into(),
            provider_boundary_crossed: true,
        }
    }
}

/// Transport evidence, never a claim that the model consumed a message.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexSharedReceipt {
    pub wardian_agent_id: String,
    pub generation: u64,
    pub provider_session_id: String,
    /// Actual initialize-reported version, never the minimum supported version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_version: Option<String>,
    pub provider_turn_id: Option<String>,
    /// Exact task admission operation. Information injection has no admission mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_mode: Option<String>,
    pub delivery_state: String,
    pub interruption_confirmed: bool,
    pub message_id: Option<String>,
}

const SETTINGS_NOTIFICATION_CAPACITY: usize = 32;

/// The exact provider/thread/client identity captured before a settings write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexSettingsBinding {
    pub agent_id: String,
    pub generation: u64,
    pub thread_id: String,
}

/// A canonical settings notification observed after the operation's send fence.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CodexSettingsNotification {
    sequence: u64,
    thread_id: String,
    model: String,
    effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexSettingsUpdate {
    pub binding: CodexSettingsBinding,
    pub model: String,
    pub effort: String,
    pub notification_sequence: u64,
}

impl CodexSettingsNotification {
    fn from_value(value: &Value, sequence: u64) -> Option<Self> {
        if value["method"] != "thread/settings/updated" {
            return None;
        }
        let params = &value["params"];
        let thread_id = params["threadId"].as_str()?.trim();
        let settings = &params["threadSettings"];
        let model = settings["model"].as_str()?.trim();
        let effort = settings["effort"]
            .as_str()
            .or_else(|| settings["reasoningEffort"].as_str())?
            .trim();
        if thread_id.is_empty() || model.is_empty() || effort.is_empty() {
            return None;
        }
        Some(Self {
            sequence,
            thread_id: thread_id.to_owned(),
            model: model.to_owned(),
            effort: effort.to_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThreadRuntimeStatus {
    Active,
    ActionRequired,
    Idle,
}

fn thread_runtime_status(status: &Value) -> Option<ThreadRuntimeStatus> {
    match status["type"].as_str()? {
        "idle" => Some(ThreadRuntimeStatus::Idle),
        "active" => {
            let waiting_for_user = status["activeFlags"].as_array().is_some_and(|flags| {
                flags.iter().any(|flag| {
                    matches!(
                        flag.as_str(),
                        Some("waitingOnApproval" | "waitingOnUserInput")
                    )
                })
            });
            Some(if waiting_for_user {
                ThreadRuntimeStatus::ActionRequired
            } else {
                ThreadRuntimeStatus::Active
            })
        }
        _ => None,
    }
}

#[derive(Debug, Default)]
pub(crate) struct Observation {
    provider_version: Option<String>,
    thread_id: Option<String>,
    recovery_input_pending: bool,
    thread_runtime_status: Option<ThreadRuntimeStatus>,
    activity_revision: u64,
    active_turn: Option<String>,
    idle_reconciled_turn: Option<String>,
    completed_turn: Option<(String, String)>,
    turn_answers: HashMap<String, final_items::CompletedMessages>,
    task_receipts: task_receipts::TaskReceipts,
    closed: bool,
    stopped: bool,
    completions: completion::TurnCompletions,
    finished_turns: std::collections::VecDeque<FinishedTurn>,
    finished_sequence: u64,
}

/// Bound on finished turns retained for observers that wake after several
/// turns were coalesced into one notification.
const FINISHED_TURN_HISTORY: usize = 64;

/// One turn's terminal outcome, numbered in completion order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinishedTurn {
    pub(crate) sequence: u64,
    pub(crate) turn_id: String,
    pub(crate) status: String,
    pub(crate) answer: String,
}

/// Activity comes from the bound owner's runtime status, with exact turn events
/// retaining their turn identity for receipt and interrupt operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CodexTurnActivity {
    Pending,
    Processing(String),
    ProcessingWithoutTurn,
    Idle(String),
    IdleWithoutTurn,
    ActionRequiredWithoutTurn,
    Closed,
    Stopped,
}

impl Observation {
    /// Finished turns after `cursor`, oldest first; sequences start at 1. A watch receiver sees only
    /// the latest observation, so this lets it report every turn that
    /// finished between two wake-ups.
    pub(crate) fn finished_turns_after(&self, cursor: u64) -> Vec<FinishedTurn> {
        self.finished_turns
            .iter()
            .filter(|turn| turn.sequence > cursor)
            .cloned()
            .collect()
    }

    fn has_terminal_evidence(&self, turn_id: &str) -> bool {
        self.completions.contains(turn_id)
            && self
                .completions
                .subscribe(turn_id)
                .is_ok_and(|result| result.borrow().is_some())
    }

    /// An intentional close must not turn a healthy session red. Preserve an
    /// already-observed unexpected disconnect so later cleanup cannot mask it.
    fn stop(&mut self) {
        if !self.closed {
            self.stopped = true;
        }
        self.close();
    }
    fn close(&mut self) {
        self.closed = true;
        self.completions.close();
    }

    fn set_thread_runtime_status(&mut self, status: ThreadRuntimeStatus) {
        if self.thread_runtime_status != Some(status) {
            self.activity_revision = self.activity_revision.saturating_add(1);
        }
        match status {
            ThreadRuntimeStatus::Idle => {
                if let Some(turn_id) = self.active_turn.take() {
                    self.idle_reconciled_turn = Some(turn_id);
                }
            }
            ThreadRuntimeStatus::Active | ThreadRuntimeStatus::ActionRequired => {
                self.completed_turn = None;
                self.idle_reconciled_turn = None;
            }
        }
        self.thread_runtime_status = Some(status);
    }

    pub(crate) fn activity(&self) -> CodexTurnActivity {
        if self.stopped {
            CodexTurnActivity::Stopped
        } else if self.closed {
            CodexTurnActivity::Closed
        } else if self.thread_runtime_status == Some(ThreadRuntimeStatus::ActionRequired) {
            CodexTurnActivity::ActionRequiredWithoutTurn
        } else if let Some(id) = &self.active_turn {
            CodexTurnActivity::Processing(id.clone())
        } else if self.thread_runtime_status == Some(ThreadRuntimeStatus::Active) {
            CodexTurnActivity::ProcessingWithoutTurn
        } else if let Some((id, _)) = &self.completed_turn {
            CodexTurnActivity::Idle(id.clone())
        } else if self.thread_runtime_status == Some(ThreadRuntimeStatus::Idle) {
            CodexTurnActivity::IdleWithoutTurn
        } else {
            // An empty idle server is not proof that its TUI is ready for input.
            CodexTurnActivity::Pending
        }
    }

    pub(crate) fn activity_revision(&self) -> u64 {
        self.activity_revision
    }

    /// Only the bound native thread can change interrupt or completion evidence.
    fn observe(&mut self, value: &Value) {
        let params = &value["params"];
        if params["threadId"].as_str() != self.thread_id.as_deref() || self.thread_id.is_none() {
            return;
        }
        self.task_receipts.observe(value);
        if value["method"] == "thread/status/changed" {
            if let Some(status) = thread_runtime_status(&params["status"]) {
                self.set_thread_runtime_status(status);
            }
            return;
        }
        if value["method"] == "item/completed" {
            if let Some(turn_id) = params["turnId"].as_str() {
                if self.has_terminal_evidence(turn_id) {
                    return;
                }
                self.turn_answers
                    .entry(turn_id.to_owned())
                    .or_default()
                    .observe(&params["item"]);
            }
            return;
        }
        let Some(turn_id) = params["turn"]["id"].as_str() else {
            return;
        };
        match value["method"].as_str() {
            Some("turn/started") => {
                if self.has_terminal_evidence(turn_id) {
                    return;
                }
                self.completions.start(turn_id);
                self.activity_revision = self.activity_revision.saturating_add(1);
                self.completed_turn = None;
                self.set_thread_runtime_status(ThreadRuntimeStatus::Active);
                self.active_turn = Some(turn_id.to_owned());
                self.turn_answers.entry(turn_id.to_owned()).or_default();
            }
            Some("turn/completed") => {
                let was_active = self.active_turn.as_deref() == Some(turn_id);
                if let Some(status) = params["turn"]["status"].as_str() {
                    if was_active {
                        self.active_turn = None;
                        self.set_thread_runtime_status(ThreadRuntimeStatus::Idle);
                    }
                    let belongs_to_visible_lifecycle =
                        was_active || self.idle_reconciled_turn.as_deref() == Some(turn_id);
                    if belongs_to_visible_lifecycle {
                        self.completed_turn = Some((turn_id.to_owned(), status.to_owned()));
                        self.idle_reconciled_turn = None;
                    }
                    let answer = self
                        .turn_answers
                        .remove(turn_id)
                        .unwrap_or_default()
                        .answer();
                    if self.completions.finish(turn_id, status, &answer) {
                        self.finished_sequence += 1;
                        self.finished_turns.push_back(FinishedTurn {
                            sequence: self.finished_sequence,
                            turn_id: turn_id.to_owned(),
                            status: status.to_owned(),
                            answer,
                        });
                        if self.finished_turns.len() > FINISHED_TURN_HISTORY {
                            self.finished_turns.pop_front();
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Sole protocol connection used by the native broker for this owner generation.
/// The reader runs while idle as well as during broker- and TUI-originated turns.
pub struct CodexSharedClient {
    agent_id: String,
    generation: u64,
    writer: Mutex<Option<SocketWriter>>,
    background_input: std::sync::OnceLock<BackgroundWriteFence>,
    registered_writer:
        std::sync::OnceLock<std::sync::Weak<super::registered_process::RegisteredProcessOwnership>>,
    recovery_reads: Arc<RecoveryReadGate>,
    pending: Arc<StdMutex<HashMap<String, PendingReply>>>,
    observation: watch::Sender<Observation>,
    settings_sequence: Arc<AtomicU64>,
    settings_notifications: broadcast::Sender<CodexSettingsNotification>,
    initial_notifications: broadcast::Sender<initial_checkpoint::Event>,
    initial_activity_sequence: Arc<AtomicU64>,
    reader: Mutex<Option<tokio::task::JoinHandle<()>>>,
    proxy: Option<proxy::OwnedProxy>,
}

struct BackgroundWriteFence {
    owner: std::sync::Weak<crate::delivery::native_broker::CodexBackgroundStart>,
    deadline: tokio::time::Instant,
}

impl std::fmt::Debug for CodexSharedClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexSharedClient")
            .field("agent_id", &self.agent_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl CodexSharedClient {
    pub(crate) fn fence_background_input(
        &self,
        start: &Arc<crate::delivery::native_broker::CodexBackgroundStart>,
        deadline: tokio::time::Instant,
    ) -> Result<(), CodexSharedError> {
        self.background_input
            .set(BackgroundWriteFence {
                owner: Arc::downgrade(start),
                deadline,
            })
            .map_err(|_| {
                CodexSharedError::unsupported("Codex background input already has an owner")
            })
    }

    async fn background_input_permit(
        &self,
        method: &str,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, CodexSharedError> {
        let Some(fence) = self
            .background_input
            .get()
            .filter(|_| matches!(method, "turn/start" | "turn/steer" | "thread/inject_items"))
        else {
            return Ok(None);
        };
        let owner = fence
            .owner
            .upgrade()
            .ok_or_else(|| CodexSharedError::unsupported("Codex background input owner ended"))?;
        let permit = owner.publication.clone().lock_owned().await;
        if owner.is_cancelled() {
            return Err(CodexSharedError::startup_interrupted(
                "cancelled_before_submit",
            ));
        }
        if tokio::time::Instant::now() >= fence.deadline {
            return Err(CodexSharedError::startup_interrupted("deadline_expired"));
        }
        Ok(Some(permit))
    }
    pub(super) fn identity(&self) -> (&str, u64) {
        (&self.agent_id, self.generation)
    }

    pub(crate) fn observations(&self) -> watch::Receiver<Observation> {
        self.observation.subscribe()
    }

    /// Hold one activity revision over a synchronous retirement commit.
    pub(crate) fn with_activity_revision<T>(
        &self,
        expected: &CodexTurnActivity,
        revision: u64,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let observed = self.observation.borrow();
        let result = (observed.activity() == *expected && observed.activity_revision() == revision)
            .then(commit);
        drop(observed);
        result
    }

    /// Connect only to the caller's already-created IPv4 loopback endpoint.
    /// A token is supplied by that owner; it is never read from a global daemon.
    pub async fn connect(
        agent_id: String,
        generation: u64,
        endpoint: &str,
        token: &str,
    ) -> Result<Arc<Self>, CodexSharedError> {
        validate_endpoint(endpoint)?;
        if token.is_empty() {
            return Err(CodexSharedError::unsupported(
                "owned endpoint token is missing",
            ));
        }
        let mut request = endpoint
            .into_client_request()
            .map_err(|_| CodexSharedError::unsupported("invalid owned endpoint"))?;
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {token}")
                .parse()
                .map_err(|_| CodexSharedError::unsupported("invalid endpoint credential"))?,
        );
        let (socket, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .map_err(|_| CodexSharedError::connection_pending("owned endpoint connection timed out"))?
        .map_err(|error| match error {
            tokio_tungstenite::tungstenite::Error::Io(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                CodexSharedError::connection_pending("owned endpoint is not ready")
            }
            _ => CodexSharedError::unsupported("owned endpoint rejected the connection"),
        })?;
        Ok(Self::from_connected(agent_id, generation, socket, None))
    }

    /// Reuse identical framing, observations and pending-reply semantics for all
    /// connected transports. No protocol request is sent by this constructor.
    fn from_connected<S>(
        agent_id: String,
        generation: u64,
        socket: WebSocketStream<S>,
        proxy: Option<proxy::OwnedProxy>,
    ) -> Arc<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (writer, mut reader) = socket.split();
        let pending: Arc<StdMutex<HashMap<String, PendingReply>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let (observation, _) = watch::channel(Observation::default());
        let (settings_notifications, _) = broadcast::channel(SETTINGS_NOTIFICATION_CAPACITY);
        let (initial_notifications, _) = broadcast::channel(SETTINGS_NOTIFICATION_CAPACITY);
        let initial_activity_sequence = Arc::new(AtomicU64::new(0));
        let settings_sequence = Arc::new(AtomicU64::new(0));
        let replies = pending.clone();
        let observations = observation.clone();
        let notification_sender = settings_notifications.clone();
        let notification_sequence = settings_sequence.clone();
        let initial_sender = initial_notifications.clone();
        let initial_activity = initial_activity_sequence.clone();
        let proxy_stop = proxy.as_ref().map(proxy::OwnedProxy::stop_signal);
        let recovery_reads = Arc::new(RecoveryReadGate::default());
        let read_gate = recovery_reads.clone();
        let task = tokio::spawn(async move {
            let mut close_reason = "provider connection ended".to_owned();
            while let Some(message) = read_gate.next(&mut reader).await {
                let message = match message {
                    Ok(message) => message,
                    Err(error) => {
                        close_reason = format!("provider connection ended: {error}");
                        break;
                    }
                };
                match message {
                    Message::Text(text) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else {
                            break;
                        };
                        let sequence = if value.get("method").is_some() {
                            notification_sequence.fetch_add(1, Ordering::AcqRel) + 1
                        } else {
                            0
                        };
                        if let Some(event) = initial_checkpoint::Event::from_value(&value, sequence)
                        {
                            if event.blocks_update() {
                                initial_activity.fetch_add(1, Ordering::AcqRel);
                            }
                            let _ = initial_sender.send(event);
                        }
                        if let Some(id) = value["id"].as_str() {
                            // Server requests (approvals) are deliberately not answered.
                            if value.get("method").is_none() {
                                if let Some(reply) = replies.lock().unwrap().remove(id) {
                                    // An admitted RPC can precede turn/started. It
                                    // establishes a completion slot, never activity.
                                    if let Some(id) = value["result"]["turn"]["id"]
                                        .as_str()
                                        .or_else(|| value["result"]["turnId"].as_str())
                                    {
                                        observations
                                            .send_modify(|state| state.completions.start(id));
                                    }
                                    let _ = reply.send(Ok(value));
                                }
                            }
                        } else {
                            if let Some(notification) =
                                CodexSettingsNotification::from_value(&value, sequence)
                            {
                                let _ = notification_sender.send(notification);
                            }
                            observations.send_modify(|current| current.observe(&value));
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            observations.send_modify(Observation::close);
            let _ = initial_sender.send(initial_checkpoint::Event::Disconnected);
            for (_, reply) in replies.lock().unwrap().drain() {
                let _ = reply.send(Err(CodexSharedError::uncertain(close_reason.clone())));
            }
            if let Some(stop) = proxy_stop {
                stop.send_replace(true);
            }
        });
        Arc::new(Self {
            agent_id,
            generation,
            writer: Mutex::new(Some(Box::new(writer))),
            background_input: std::sync::OnceLock::new(),
            registered_writer: std::sync::OnceLock::new(),
            recovery_reads,
            pending,
            observation,
            settings_sequence,
            settings_notifications,
            initial_notifications,
            initial_activity_sequence,
            reader: Mutex::new(Some(task)),
            proxy,
        })
    }

    fn bind_registered_writer(
        &self,
        ownership: &Arc<super::registered_process::RegisteredProcessOwnership>,
    ) -> Result<(), CodexSharedError> {
        self.registered_writer
            .set(Arc::downgrade(ownership))
            .map_err(|_| CodexSharedError::unsupported("registered writer already bound"))
    }

    fn validate_registered_write(&self) -> Result<(), CodexSharedError> {
        if let Some(ownership) = self.registered_writer.get() {
            ownership
                .upgrade()
                .ok_or_else(|| CodexSharedError::unsupported("registered writer was retired"))?
                .validate_write()
                .map_err(|error| CodexSharedError::registered_start_error(&error))?;
        }
        Ok(())
    }

    /// Attach using identity, policy and live state without transferring archived
    /// turns. The normal TUI and Wardian archive own history presentation.
    async fn resume_metadata(&self, mut params: Value) -> Result<Value, CodexSharedError> {
        params["excludeTurns"] = json!(true);
        self.request_with_timeout("thread/resume", params, STARTUP_TIMEOUT)
            .await
    }

    /// Initialize one connection and verify the installed version and exact owned home.
    pub async fn initialize(
        &self,
        expected_home: &std::path::Path,
    ) -> Result<String, CodexSharedError> {
        self.initialize_with_timeout(expected_home, Some(STARTUP_TIMEOUT))
            .await
    }

    /// Cold native indexing has no progress protocol or fixed-duration bound.
    /// The owner must keep this wait cancellable and reap its child on exit.
    pub(super) async fn initialize_queued(
        &self,
        expected_home: &std::path::Path,
    ) -> Result<String, CodexSharedError> {
        self.initialize_with_timeout(expected_home, None).await
    }

    async fn initialize_with_timeout(
        &self,
        expected_home: &std::path::Path,
        timeout: Option<Duration>,
    ) -> Result<String, CodexSharedError> {
        let result = self
            .request_with_optional_timeout(
                "initialize",
                json!({
                    "clientInfo": {"name": "wardian", "version": env!("CARGO_PKG_VERSION")},
                    "capabilities": {"experimentalApi": true}
                }),
                timeout,
            )
            .await?;
        let user_agent = result["userAgent"].as_str().unwrap_or_default();
        let version = version::supported_version(user_agent)?;
        let actual = result["codexHome"]
            .as_str()
            .and_then(|path| std::fs::canonicalize(path).ok());
        let expected = std::fs::canonicalize(expected_home).ok();
        if actual.is_none() || actual != expected {
            return Err(CodexSharedError::unsupported(
                "app-server home does not match owner habitat",
            ));
        }
        {
            let mut writer = self.writer.lock().await;
            self.validate_registered_write()?;
            writer
                .as_mut()
                .ok_or_else(|| CodexSharedError::unsupported("provider writer unavailable"))?
                .send(Message::Text(
                    json!({"method":"initialized"}).to_string().into(),
                ))
                .await
                .map_err(|_| {
                    CodexSharedError::uncertain("initialization notification write failed")
                })?;
        }
        self.observation
            .send_modify(|state| state.provider_version = Some(version.clone()));
        Ok(version)
    }

    /// Exercise the actual no-turn protocol with legitimate integration context
    /// before exposing a ready owner or attaching the TUI. An eligible version
    /// alone is insufficient. No model turn or fabricated tool call is submitted.
    pub(super) async fn install_initial_context(
        &self,
        context: &str,
    ) -> Result<(), CodexSharedError> {
        let receipt = self.receipt("initializing")?;
        let result = self.request_with_timeout("thread/inject_items", json!({
            "threadId":receipt.provider_session_id,"items":[{
                "type":"message","role":"developer",
                "content":[{"type":"input_text","text":context}]
            }]
        }), STARTUP_TIMEOUT).await.map_err(|error| CodexSharedError {
            code: "unsupported".into(),
            message: format!("Codex {} failed required no-turn thread/inject_items capability validation: {}", receipt.provider_version.as_deref().unwrap_or("unknown"), error.message),
            provider_boundary_crossed: error.provider_boundary_crossed,
        })?;
        if !result.is_object() {
            return Err(CodexSharedError::unsupported(
                "Codex thread/inject_items returned an incompatible acknowledgement",
            ));
        }
        Ok(())
    }

    /// Set binding exclusively from a successful thread/start or thread/resume response.
    pub fn bind(&self, result: &Value) -> Result<String, CodexSharedError> {
        self.bind_with_input_gate(result, false)
    }

    pub(super) fn bind_with_input_gate(
        &self,
        result: &Value,
        recovery_input_pending: bool,
    ) -> Result<String, CodexSharedError> {
        let thread = &result["thread"];
        let id = thread["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| CodexSharedError::unsupported("native thread identity is missing"))?;
        if thread["canAcceptDirectInput"] != true {
            return Err(CodexSharedError::unsupported(
                "native thread did not confirm direct-input capability",
            ));
        }
        let existing = self.observation.borrow().thread_id.clone();
        if existing.as_deref().is_some_and(|existing| existing != id) {
            return Err(CodexSharedError::unsupported(
                "native thread identity changed",
            ));
        }
        self.observation.send_modify(|state| {
            state.thread_id = Some(id.to_owned());
            state.recovery_input_pending = recovery_input_pending;
            state.completed_turn = None;
            state.thread_runtime_status = None;
            if let Some(status) = thread_runtime_status(&thread["status"]) {
                state.set_thread_runtime_status(status);
            }
        });
        Ok(id.to_owned())
    }

    /// Raw protocol acceptance only. Callers must persist admission before invoking it.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CodexSharedError> {
        self.request_with_timeout(method, params, Duration::from_secs(30))
            .await
    }

    pub fn settings_binding(&self) -> Result<CodexSettingsBinding, CodexSharedError> {
        let observation = self.observation.borrow();
        if observation.recovery_input_pending {
            return Err(CodexSharedError::unsupported(
                "Codex recovery registration is pending",
            ));
        }
        let thread_id = observation
            .thread_id
            .clone()
            .ok_or_else(|| CodexSharedError::unsupported("owner thread unbound"))?;
        if observation.closed {
            return Err(CodexSharedError::unsupported("owner connection closed"));
        }
        Ok(CodexSettingsBinding {
            agent_id: self.agent_id.clone(),
            generation: self.generation,
            thread_id,
        })
    }

    fn settings_binding_is_current(&self, binding: &CodexSettingsBinding) -> bool {
        binding.agent_id == self.agent_id
            && binding.generation == self.generation
            && !self.observation.borrow().closed
            && self.observation.borrow().thread_id.as_deref() == Some(binding.thread_id.as_str())
    }

    /// Update the bound thread's future-turn model and reasoning effort.
    ///
    /// The waiter is subscribed before the request is written. A matching
    /// post-fence notification and the request acknowledgement are both
    /// required before this operation reports Applied. Notification lag,
    /// disconnect, timeout, or a conflicting update remains uncertain and is
    /// never replayed.
    pub async fn update_thread_settings(
        &self,
        binding: &CodexSettingsBinding,
        model: &str,
        effort: &str,
    ) -> Result<CodexSettingsUpdate, CodexSharedError> {
        if binding.agent_id != self.agent_id || binding.generation != self.generation {
            return Err(CodexSharedError::unsupported(
                "settings binding does not match this Codex client",
            ));
        }
        if self.observation.borrow().thread_id.as_deref() != Some(binding.thread_id.as_str()) {
            return Err(CodexSharedError::unsupported(
                "settings binding thread is stale",
            ));
        }
        let mut notifications = self.settings_notifications.subscribe();
        let send_fence = self.settings_sequence.load(Ordering::Acquire);
        let request = self.request_with_timeout(
            "thread/settings/update",
            json!({
                "threadId": binding.thread_id,
                "model": model,
                "effort": effort,
            }),
            Duration::from_secs(30),
        );
        tokio::pin!(request);
        let mut acknowledged = false;
        let mut matching: Option<CodexSettingsNotification> = None;
        loop {
            if !self.settings_binding_is_current(binding) {
                return Err(CodexSharedError::uncertain(
                    "settings binding changed during submission",
                ));
            }
            if acknowledged {
                if let Some(notification) = matching.take() {
                    return Ok(CodexSettingsUpdate {
                        binding: binding.clone(),
                        model: notification.model,
                        effort: notification.effort,
                        notification_sequence: notification.sequence,
                    });
                }
            }
            tokio::select! {
                result = &mut request, if !acknowledged => {
                    result?;
                    if !self.settings_binding_is_current(binding) {
                        return Err(CodexSharedError::uncertain(
                            "settings binding changed after acknowledgement",
                        ));
                    }
                    acknowledged = true;
                }
                event = notifications.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            return Err(CodexSharedError::uncertain(
                                "settings notification stream lagged; acknowledgement is unconfirmed",
                            ));
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            return Err(CodexSharedError::uncertain(
                                "settings notification stream closed",
                            ));
                        }
                    };
                    if event.sequence <= send_fence || event.thread_id != binding.thread_id {
                        continue;
                    }
                    if !self.settings_binding_is_current(binding) {
                        return Err(CodexSharedError::uncertain(
                            "settings binding changed while observing notification",
                        ));
                    }
                    if event.model == model && event.effort == effort {
                        matching = Some(event);
                    } else {
                        return Err(CodexSharedError::uncertain(
                            "a conflicting settings notification was observed",
                        ));
                    }
                }
            }
        }
    }

    pub(super) async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CodexSharedError> {
        self.request_with_optional_timeout(method, params, Some(timeout))
            .await
    }

    async fn attachment_request(
        &self,
        method: &str,
        params: Value,
        native_id: &str,
        lease: Option<RecoveryRequestLease<'_>>,
        initial_activity: Option<u64>,
    ) -> Result<Value, CodexSharedError> {
        let authority = lease.map(|lease| RequestAuthority::Recovery { lease, native_id });
        self.request_with_fences_and_authority(
            method,
            params,
            Some(STARTUP_TIMEOUT),
            None,
            initial_activity,
            authority,
        )
        .await
    }

    async fn request_with_optional_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, CodexSharedError> {
        self.request_with_activity(method, params, timeout, None)
            .await
    }

    /// Recheck task activity after waiting for the writer, before any provider write.
    async fn request_with_activity(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        expected_activity: Option<&CodexTurnActivity>,
    ) -> Result<Value, CodexSharedError> {
        self.request_with_fences(method, params, timeout, expected_activity, None)
            .await
    }

    /// Initial private settings writes also fence activity observed while
    /// waiting for the writer. They never temporarily bind a startup client.
    async fn request_with_fences(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        expected_activity: Option<&CodexTurnActivity>,
        initial_activity: Option<u64>,
    ) -> Result<Value, CodexSharedError> {
        self.request_with_fences_and_authority(
            method,
            params,
            timeout,
            expected_activity,
            initial_activity,
            None,
        )
        .await
    }

    async fn request_with_fences_and_authority(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        expected_activity: Option<&CodexTurnActivity>,
        initial_activity: Option<u64>,
        authority: Option<RequestAuthority<'_>>,
    ) -> Result<Value, CodexSharedError> {
        if self.observation.borrow().closed {
            return Err(CodexSharedError::unsupported(
                "provider connection is closed",
            ));
        }
        let id = format!("wardian:{}", uuid::Uuid::new_v4());
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let payload = json!({"id":id,"method":method,"params":params});
        let deadline = tokio::time::Instant::now() + timeout.unwrap_or(STARTUP_TIMEOUT);
        let written = tokio::time::timeout_at(deadline, async {
            let mut writer = self.writer.lock().await;
            if initial_activity.is_some_and(|expected| {
                self.initial_activity_sequence.load(Ordering::Acquire) != expected
                    || self.observation.borrow().thread_id.is_some()
                    || self.observation.borrow().closed
            }) {
                return Err(CodexSharedError::unsupported(
                    "Codex initial checkpoint changed before write; not replayed",
                ));
            }
            if expected_activity
                .is_some_and(|expected| self.observation.borrow().activity() != *expected)
            {
                return Err(CodexSharedError {
                    code: "task_activity_deferred".into(),
                    message: "Codex task activity changed before write; not replayed".into(),
                    provider_boundary_crossed: false,
                });
            }
            let _authority_permit = match authority {
                Some(RequestAuthority::NativeInput {
                    client: Some(authority),
                    ..
                }) => Some(authority.acquire().await.map_err(|code| CodexSharedError {
                    code: code.to_string(),
                    message: code.to_string(),
                    provider_boundary_crossed: false,
                })?),
                _ => None,
            };
            let _background_input = self.background_input_permit(method).await?;
            if let Some(RequestAuthority::NativeInput {
                deadline_at: Some(deadline),
                ..
            }) = authority
            {
                if chrono::DateTime::parse_from_rfc3339(deadline)
                    .map_or(true, |deadline| chrono::Utc::now() >= deadline)
                {
                    return Err(CodexSharedError {
                        code: "deadline_expired".into(),
                        message: "deadline_expired".into(),
                        provider_boundary_crossed: false,
                    });
                }
            }
            self.validate_registered_write()?;
            let _automation_permit = match authority {
                Some(RequestAuthority::Automation(fence)) => fence.acquire_write(None).map_err(|code| CodexSharedError {
                    code: code.into(),
                    message: "Live task could not acquire the Codex writer".into(),
                    provider_boundary_crossed:false,
                })?,
                _ => None,
            };
            self.observation.send_modify(|state| {
                state.task_receipts.issue(&id, method, &payload["params"]);
            });
            let message = Message::Text(payload.to_string().into());
            if let Some(RequestAuthority::Recovery { lease, native_id }) = authority {
                return self
                    .send_recovery_effect(&mut writer, lease, native_id, message)
                    .await;
            }
            // Issuing the receipt may have waited on an observer. Keep both
            // guards until send finishes, and release before awaiting the RPC.
            if matches!(authority, Some(RequestAuthority::Automation(fence)) if !fence.still_owned()) {
                return Err(CodexSharedError {
                    code:"automation_task_closed".into(),
                    message:"Automation task closed before socket submission".into(),
                    provider_boundary_crossed:false,
                });
            }
            writer
                .as_mut()
                .ok_or_else(|| CodexSharedError::unsupported("provider writer unavailable"))?
                .send(message)
                .await
                .map_err(|_| {
                    CodexSharedError::uncertain("provider request write failed; not replayed")
                })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            self.pending.lock().unwrap().remove(&id);
            return Err(match written {
                Ok(Err(error)) => error,
                _ => CodexSharedError::uncertain("provider request write timed out; not replayed"),
            });
        }
        let result = if timeout.is_some() {
            tokio::time::timeout_at(deadline, rx).await.map_err(|_| {
                CodexSharedError::uncertain("provider acknowledgement timed out; not replayed")
            })
        } else {
            Ok(rx.await)
        };
        self.pending.lock().unwrap().remove(&id);
        let value =
            result?.map_err(|_| CodexSharedError::uncertain("provider reply channel ended"))??;
        if let Some(error) = value.get("error") {
            if value.get("result").is_none()
                && diagnostics::stale_steer_rejection(method, &payload["params"], error)
            {
                return Err(CodexSharedError {
                    code: "stale_turn_rejected".into(),
                    message: "Codex rejected steering because the requested turn is no longer active; not replayed".into(),
                    provider_boundary_crossed: false,
                });
            }
            return Err(CodexSharedError {
                code: "provider_rejected".into(),
                message: diagnostics::rejection_message(method, error).into(),
                provider_boundary_crossed: true,
            });
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| CodexSharedError::uncertain("provider reply has no result"))
    }

    pub(crate) fn receipt(&self, state: &str) -> Result<CodexSharedReceipt, CodexSharedError> {
        self.binding_receipt(state, false)
    }

    pub(super) fn attached_receipt(&self) -> Result<CodexSharedReceipt, CodexSharedError> {
        self.binding_receipt("owner_ready", true)
    }

    fn binding_receipt(
        &self,
        state: &str,
        allow_pending: bool,
    ) -> Result<CodexSharedReceipt, CodexSharedError> {
        let observation = self.observation.borrow();
        if observation.closed {
            return Err(CodexSharedError::unsupported("owner connection closed"));
        }
        if observation.recovery_input_pending && !allow_pending {
            return Err(CodexSharedError::unsupported(
                "Codex recovery registration is pending",
            ));
        }
        Ok(CodexSharedReceipt {
            wardian_agent_id: self.agent_id.clone(),
            generation: self.generation,
            provider_version: observation.provider_version.clone(),
            provider_session_id: observation
                .thread_id
                .clone()
                .ok_or_else(|| CodexSharedError::unsupported("owner thread unbound"))?,
            provider_turn_id: observation.active_turn.clone(),
            admission_mode: None,
            delivery_state: state.into(),
            interruption_confirmed: false,
            message_id: None,
        })
    }

    pub(crate) fn activate_recovery_input(
        &self,
        publication: &crate::manager::RegistrationPublicationState,
        publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let native_id = publication.committed_recovery_native_id(&self.agent_id)?;
        let mut result = Err("Captured Codex input owner is no longer current".into());
        self.observation.send_if_modified(|observation| {
            if observation.closed
                || !observation.recovery_input_pending
                || observation.thread_id.as_deref() != Some(native_id)
            {
                return false;
            }
            result = publish();
            if result.is_ok() {
                observation.recovery_input_pending = false;
                true
            } else {
                false
            }
        });
        result
    }

    pub(crate) fn recovery_thread_is_idle(&self, session: &str) -> bool {
        let observation = self.observation.borrow();
        observation.thread_id.as_deref() == Some(session)
            && matches!(
                observation.activity(),
                CodexTurnActivity::Idle(_) | CodexTurnActivity::IdleWithoutTurn
            )
    }

    /// Append genuine host-delivered peer context with no fabricated model tool call.
    pub async fn push(&self, context: Value) -> Result<CodexSharedReceipt, CodexSharedError> {
        let mut receipt = self.receipt("provider_accepted")?;
        self.request(
            "thread/inject_items",
            json!({"threadId":receipt.provider_session_id,
            "items":[{"type":"function_call_output", "call_id":null,
                "name":"wardian_inbox_delivery", "namespace":"wardian",
            "output":context.to_string()}]}),
        )
        .await?;
        // inject_items acknowledges a thread append, not a particular active turn.
        receipt.provider_turn_id = None;
        Ok(receipt)
    }

    pub(super) async fn native_message_with_authority(
        &self,
        message_id: &str,
        body: &str,
        client_send_authority: Option<&crate::remote::client_messages::ClientSendAuthority>,
        deadline_at: Option<&str>,
    ) -> Result<CodexSharedReceipt, CodexSharedError> {
        let mut receipt = self.receipt("provider_accepted")?;
        let result = self
            .request_with_fences_and_authority(
                "turn/start",
                json!({"threadId":receipt.provider_session_id,
                    "clientUserMessageId":message_id,
                    "input":[{"type":"text","text":body}]}),
                Some(Duration::from_secs(30)),
                None,
                None,
                Some(RequestAuthority::NativeInput {
                    client: client_send_authority,
                    deadline_at,
                }),
            )
            .await?;
        let turn_id = result["turn"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                CodexSharedError::uncertain(
                    "Codex returned no correlated turn identity; not replayed",
                )
            })?;
        receipt.provider_turn_id = Some(turn_id.to_owned());
        receipt.message_id = Some(message_id.to_owned());
        if let Some(ownership) = self.registered_writer.get() {
            let ownership = ownership.upgrade().ok_or_else(|| {
                CodexSharedError::uncertain(
                    "Registered Codex ownership disappeared before acceptance publication",
                )
            })?;
            ownership
                .record_acceptance_for_interaction(message_id)
                .map_err(|error| CodexSharedError::uncertain(error.to_string()))?;
        }
        Ok(receipt)
    }

    /// Admit a canonical peer task using active-turn admission or a new idle turn.
    pub async fn followup(
        &self,
        message_id: &str,
        context: &str,
    ) -> Result<CodexSharedReceipt, CodexSharedError> {
        self.admit_task(message_id, context, None).await
    }

    pub(crate) async fn followup_with_automation_fence(
        &self,
        message_id: &str,
        context: &str,
        fence: &super::admission::AutomationTaskFence,
    ) -> Result<CodexSharedReceipt, CodexSharedError> {
        self.admit_task(message_id, context, Some(fence)).await
    }

    /// Observe exact terminal status and completed-item final text, including completion before acknowledgement.
    pub async fn wait_for_turn(
        &self,
        turn_id: &str,
        timeout: Duration,
    ) -> Result<(String, String), CodexSharedError> {
        tokio::time::timeout(timeout, self.observe_turn(turn_id))
            .await
            .map_err(|_| CodexSharedError::uncertain("turn completion timed out; not replayed"))?
    }

    /// Keep one exact subscription until terminal evidence or observation loss.
    /// The lifetime of a live turn is independent of any caller's wait budget.
    pub(crate) async fn observe_turn(
        &self,
        turn_id: &str,
    ) -> Result<(String, String), CodexSharedError> {
        let mut completed = self.observation.borrow().completions.subscribe(turn_id)?;
        loop {
            if let Some(result) = completed.borrow_and_update().clone() {
                return result;
            }
            completed
                .changed()
                .await
                .map_err(|_| CodexSharedError::uncertain("completion observation ended"))?;
        }
    }

    /// Return the exact turn's authoritative final item text and unchanged terminal status.
    /// Commentary, tools and streaming deltas never contribute to automatic replies.
    pub async fn wait_for_final_result(
        &self,
        turn_id: &str,
        timeout: Duration,
    ) -> Result<(String, String), CodexSharedError> {
        self.wait_for_turn(turn_id, timeout).await
    }

    /// Never substitutes Escape or process termination for an exact native interrupt.
    pub async fn interrupt(&self) -> Result<CodexSharedReceipt, CodexSharedError> {
        self.interrupt_expected(None).await
    }

    pub(crate) async fn interrupt_expected(
        &self,
        expected_turn: Option<&str>,
    ) -> Result<CodexSharedReceipt, CodexSharedError> {
        let mut receipt = self.receipt("no_active_turn")?;
        if expected_turn
            .is_some_and(|expected| receipt.provider_turn_id.as_deref() != Some(expected))
        {
            return Err(CodexSharedError::unsupported(
                "requested turn is no longer the observed active turn",
            ));
        }
        let Some(turn_id) = receipt.provider_turn_id.clone() else {
            return Ok(receipt);
        };
        if self.observation.borrow().active_turn.as_deref() != Some(turn_id.as_str()) {
            return self.receipt("no_active_turn");
        }
        self.request(
            "turn/interrupt",
            json!({"threadId":receipt.provider_session_id,"turnId":turn_id}),
        )
        .await?;
        receipt.delivery_state = "interrupt_requested".into();
        let confirmation = self
            .wait_for_turn(&turn_id, Duration::from_secs(10))
            .await
            .is_ok_and(|(status, _)| status == "interrupted");
        if confirmation {
            receipt.delivery_state = "interrupted".into();
            receipt.interruption_confirmed = true;
        }
        Ok(receipt)
    }

    /// Close this connection and join its proxy, if any. The containing native
    /// owner must separately await the app-server child (a different process).
    pub async fn close(&self) {
        self.observation.send_modify(Observation::stop);
        // Signal before any await: a cancelled close cannot leave the proxy alive
        // behind a blocked writer. Loopback retains its graceful close behavior.
        if let Some(proxy) = &self.proxy {
            proxy.stop();
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            if let Some(writer) = self.writer.lock().await.as_mut() {
                let _ = writer.close().await;
            }
        })
        .await;
        let mut reader_slot = self.reader.lock().await;
        if let Some(reader) = reader_slot.as_mut() {
            reader.abort();
            let _ = reader.await;
        }
        reader_slot.take();
        drop(reader_slot);
        for (_, reply) in self.pending.lock().unwrap().drain() {
            let _ = reply.send(Err(CodexSharedError::uncertain("owner closed")));
        }
        if let Some(proxy) = &self.proxy {
            proxy.close().await;
        }
    }
}

impl Drop for CodexSharedClient {
    fn drop(&mut self) {
        if let Some(proxy) = &self.proxy {
            proxy.stop();
        }
        if let Some(reader) = self.reader.get_mut().take() {
            reader.abort();
        }
    }
}

fn validate_endpoint(endpoint: &str) -> Result<(), CodexSharedError> {
    let Some(address) = endpoint.strip_prefix("ws://") else {
        return Err(CodexSharedError::unsupported(
            "owner endpoint must be loopback ws",
        ));
    };
    let parsed = address.parse::<std::net::SocketAddr>().ok();
    if parsed.is_none_or(|address| {
        address.ip() != std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) || address.port() == 0
    }) {
        return Err(CodexSharedError::unsupported(
            "owner endpoint must be exact IPv4 loopback and nonzero port",
        ));
    }
    Ok(())
}

#[cfg(test)]
impl CodexSharedClient {
    pub(super) async fn hold_test_writer(&self) -> impl Sized + '_ {
        self.writer.lock().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl CodexSharedClient {
        pub(crate) async fn unbound_input_test_client(
            agent_id: &str,
            generation: u64,
        ) -> (Arc<Self>, tokio::io::DuplexStream) {
            let (client, peer) = tokio::io::duplex(4096);
            let socket = WebSocketStream::from_raw_socket(
                client,
                tokio_tungstenite::tungstenite::protocol::Role::Client,
                None,
            )
            .await;
            (
                Self::from_connected(agent_id.to_owned(), generation, socket, None),
                peer,
            )
        }
    }

    #[tokio::test(start_paused = true)]
    async fn live_automation_rechecks_cancellation_after_waiting_for_codex_writer() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("cancel.marker");
        let fence = crate::delivery::admission::AutomationTaskFence::new(
            1,
            tokio::time::Instant::now() + Duration::from_secs(2),
            Some(marker.clone()),
        );
        let (client, peer) =
            CodexSharedClient::unbound_input_test_client("automation-agent", 1).await;
        let mut peer = WebSocketStream::from_raw_socket(
            peer,
            tokio_tungstenite::tungstenite::protocol::Role::Server,
            None,
        )
        .await;
        let writer = client.writer.lock().await;
        let mut pending = std::pin::pin!(client.request_with_fences_and_authority(
            "turn/start",
            json!({"threadId":"synthetic-conversation"}),
            None,
            None,
            None,
            Some(RequestAuthority::Automation(&fence)),
        ));
        assert!(futures_util::poll!(&mut pending).is_pending());
        std::fs::write(marker, "cancelled").unwrap();
        drop(writer);
        let refused = pending.await.unwrap_err();
        assert_eq!(refused.code, "automation_task_closed");
        assert!(!refused.provider_boundary_crossed);
        assert!(futures_util::poll!(peer.next()).is_pending());
    }

    #[tokio::test(start_paused = true)]
    async fn live_automation_pause_while_parked_at_codex_writer_sends_no_bytes() {
        use wardian_core::agent_lifecycle_intent::{record_agent_pause, PauseTarget};
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = crate::state::AppState::new();
        let id = "automation-agent";
        let mut agent = crate::control::tests::test_agent(id, "Synthetic", "Test");
        agent.runtime_generation = Some(7);
        *agent.current_status.lock().unwrap() = "Idle".into();
        agent.config.lock().unwrap().provider = "codex".into();
        state.agents.lock().await.insert(id.into(), agent);
        state
            .interactions
            .start_provider_input_generation(
                id,
                wardian_core::control::ProviderInputReadiness::Ready,
                None,
            )
            .await;
        let (_, target) = crate::control::registered_agent_admission(&state, id)
            .await
            .unwrap();
        let fence = crate::delivery::admission::AutomationTaskFence::new(
            1,
            tokio::time::Instant::now() + Duration::from_secs(2),
            None,
        )
        .bind(target, chrono::Utc::now().timestamp_millis() + 2000)
        .detached();
        assert!(fence.is_open());
        let (client, peer) = CodexSharedClient::unbound_input_test_client(id, 1).await;
        let mut peer = WebSocketStream::from_raw_socket(
            peer,
            tokio_tungstenite::tungstenite::protocol::Role::Server,
            None,
        )
        .await;
        // The duplex buffer holds 4096 bytes. Backpressure proves both
        // guards live through socket submission, but not the RPC reply.
        let generation = state
            .interactions
            .provider_generation_cell(id, false)
            .await
            .unwrap();
        let mut sending = std::pin::pin!(client.request_with_fences_and_authority(
            "turn/start",
            json!({"threadId":"synthetic-conversation","input":"x".repeat(16384)}),
            Some(Duration::from_secs(2)),
            None,
            None,
            Some(RequestAuthority::Automation(&fence)),
        ));
        assert!(futures_util::poll!(&mut sending).is_pending());
        assert!(state.try_lock_agent_lifecycle(id).await.is_none());
        assert!(generation.try_lock().is_err());
        let frame = tokio::select! {
            result=&mut sending => panic!("unexpected response before receipt: {result:?}"),
            frame=peer.next() => frame.unwrap().unwrap(),
        };
        assert!(futures_util::poll!(&mut sending).is_pending());
        assert!(state.try_lock_agent_lifecycle(id).await.is_some());
        assert!(generation.try_lock().is_ok());
        let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        peer.send(Message::Text(
            json!({"id":request["id"],"result":{}}).to_string().into(),
        ))
        .await
        .unwrap();
        sending.await.unwrap();

        let writer = client.writer.lock().await;
        let mut pending = std::pin::pin!(client.request_with_fences_and_authority(
            "turn/start",
            json!({"threadId":"synthetic-conversation"}),
            None,
            None,
            None,
            Some(RequestAuthority::Automation(&fence)),
        ));
        assert!(futures_util::poll!(&mut pending).is_pending());
        let guard = state.lock_agent_lifecycle(id).await;
        record_agent_pause(
            id,
            None,
            PauseTarget {
                host_incarnation: [1; 16],
                runtime_generation: Some(7),
            },
        )
        .unwrap();
        drop(guard);
        drop(writer);
        let refused = pending.await.unwrap_err();
        assert_eq!(refused.code, "automation_task_closed");
        assert!(!refused.provider_boundary_crossed);
        assert!(futures_util::poll!(peer.next()).is_pending());
    }

    #[tokio::test]
    async fn recovery_attachment_effects_recheck_lease_after_waiting_for_writer() {
        use crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity;
        use crate::manager::RegistrationPublicationState;
        use wardian_core::conversation_lease::{self, CodexRecoveryLeaseScope};

        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        for method in ["thread/inject_items", "thread/resume"] {
            let agent_id = uuid::Uuid::new_v4().to_string();
            let native_id = uuid::Uuid::new_v4().to_string();
            let lease = acquire_agent_lifecycle_transition_lease_for_identity(
                &agent_id,
                "attachment",
                "codex",
                "",
                "fixture",
            )
            .unwrap();
            assert!(conversation_lease::refresh_codex_recovery_lease_persisted(
                lease.owner(),
                chrono::Duration::minutes(20),
                CodexRecoveryLeaseScope::Attach {
                    agent_id: &agent_id,
                    native_id: &native_id
                },
            )
            .unwrap());
            let publication = RegistrationPublicationState::for_recovery(
                lease.owner().clone(),
                agent_id.clone(),
                native_id.clone(),
            );
            let (client, peer) = CodexSharedClient::unbound_input_test_client(&agent_id, 1).await;
            let mut peer = WebSocketStream::from_raw_socket(
                peer,
                tokio_tungstenite::tungstenite::protocol::Role::Server,
                None,
            )
            .await;
            let writer = client.writer.lock().await;
            let effect = client.attachment_request(
                method,
                json!({"threadId": native_id}),
                &native_id,
                Some(RecoveryRequestLease::Attaching(&publication)),
                None,
            );
            tokio::pin!(effect);
            assert!(futures_util::poll!(&mut effect).is_pending());

            let mut leases = conversation_lease::load_leases_checked().unwrap();
            leases
                .iter_mut()
                .find(|entry| entry.owner() == *lease.owner())
                .unwrap()
                .expires_at = (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
            conversation_lease::save_leases(&leases).unwrap();
            let pause = acquire_agent_lifecycle_transition_lease_for_identity(
                &agent_id,
                "attachment",
                "codex",
                &native_id,
                "pause",
            )
            .unwrap();
            assert_ne!(pause.owner(), lease.owner());
            assert!(!publication.recovery_lease_lost());
            drop(writer);
            let error = effect.await.unwrap_err();
            assert!(!error.provider_boundary_crossed);
            assert!(publication.recovery_lease_lost());
            assert!(tokio::time::timeout(Duration::from_millis(35), peer.next())
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn recovery_lease_loss_discards_buffered_attachment_bytes_on_close() {
        use crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity;
        use crate::manager::RegistrationPublicationState;
        use tokio::io::AsyncReadExt;
        use wardian_core::conversation_lease::{self, CodexRecoveryLeaseScope};

        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let agent_id = uuid::Uuid::new_v4().to_string();
        let native_id = uuid::Uuid::new_v4().to_string();
        let lease = acquire_agent_lifecycle_transition_lease_for_identity(
            &agent_id,
            "attachment",
            "codex",
            "",
            "fixture",
        )
        .unwrap();
        assert!(conversation_lease::refresh_codex_recovery_lease_persisted(
            lease.owner(),
            chrono::Duration::minutes(20),
            CodexRecoveryLeaseScope::Attach {
                agent_id: &agent_id,
                native_id: &native_id
            },
        )
        .unwrap());
        let publication = RegistrationPublicationState::for_recovery(
            lease.owner().clone(),
            agent_id.clone(),
            native_id.clone(),
        );
        let (io, mut peer) = tokio::io::duplex(64);
        let socket = WebSocketStream::from_raw_socket(
            io,
            tokio_tungstenite::tungstenite::protocol::Role::Client,
            None,
        )
        .await;
        let client = CodexSharedClient::from_connected(agent_id, 1, socket, None);
        let write = client.attachment_request(
            "thread/inject_items",
            json!({"threadId": native_id, "data": "x".repeat(4_096)}),
            &native_id,
            Some(RecoveryRequestLease::Attaching(&publication)),
            None,
        );
        tokio::pin!(write);
        assert!(futures_util::poll!(&mut write).is_pending());

        let mut leases = conversation_lease::load_leases_checked().unwrap();
        leases
            .iter_mut()
            .find(|entry| entry.owner() == *lease.owner())
            .unwrap()
            .expires_at = (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
        conversation_lease::save_leases(&leases).unwrap();
        let error = write.await.unwrap_err();
        assert!(error.provider_boundary_crossed);
        assert!(publication.recovery_lease_lost());

        let mut received = Vec::new();
        let (_, read) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(client.close(), peer.read_to_end(&mut received))
        })
        .await
        .expect("abandoned private transport did not close");
        assert_eq!(
            read.unwrap(),
            64,
            "closing must not flush the buffered request tail"
        );
    }

    impl CodexSharedClient {
        /// Submit ordinary native input without presenting it as a canonical peer task.
        /// Broker records retain the full envelope; the provider gets the literal body
        /// and its diagnostic client message identity, not an MCP reply request ID.
        async fn native_message(
            &self,
            message_id: &str,
            body: &str,
        ) -> Result<CodexSharedReceipt, CodexSharedError> {
            let mut receipt = self.receipt("provider_accepted")?;
            let result = self
                .request(
                    "turn/start",
                    json!({"threadId":receipt.provider_session_id,
                        "clientUserMessageId":message_id,
                        "input":[{"type":"text","text":body}]}),
                )
                .await?;
            receipt.provider_turn_id = result["turn"]["id"].as_str().map(str::to_owned);
            receipt.message_id = Some(message_id.to_owned());
            Ok(receipt)
        }
    }

    #[test]
    fn intentional_owner_shutdown_does_not_mask_an_unexpected_disconnect() {
        let mut normal = Observation::default();
        normal.stop();
        normal.close(); // the socket reader can observe EOF after close starts
        assert_eq!(normal.activity(), CodexTurnActivity::Stopped);

        let mut unexpected = Observation::default();
        unexpected.close();
        unexpected.stop(); // cleanup must preserve the original failure
        assert_eq!(unexpected.activity(), CodexTurnActivity::Closed);
    }

    #[tokio::test]
    async fn resumed_idle_status_is_observed_without_loading_turn_history() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let request: Value =
                    serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(request["method"], "thread/resume");
                assert_eq!(request["params"]["excludeTurns"], true);
                socket
                    .send(Message::Text(
                        json!({
                            "id": request["id"],
                            "result": {
                                "thread": {
                                    "id": "owned",
                                    "canAcceptDirectInput": true,
                                    "status": {"type": "idle"},
                                    "turns": []
                                }
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                assert!(matches!(
                    socket.next().await,
                    Some(Ok(Message::Close(_))) | None
                ));
            });

            let client =
                CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token")
                    .await
                    .unwrap();
            let response = client
                .resume_metadata(json!({"threadId": "owned"}))
                .await
                .unwrap();
            assert_eq!(response["thread"]["turns"], json!([]));
            client.bind(&response).unwrap();

            assert_eq!(
                client.observation.borrow().activity(),
                CodexTurnActivity::IdleWithoutTurn,
                "the live idle status must reconcile a prior Busy observation"
            );
            assert!(client
                .receipt("reconciled")
                .unwrap()
                .provider_turn_id
                .is_none());

            client.close().await;
            server.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn resumed_active_status_needs_an_exact_turn_event_before_interrupt() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let (bound_tx, bound_rx) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let request: Value =
                    serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(request["method"], "thread/resume");
                assert_eq!(request["params"]["excludeTurns"], true);
                socket
                    .send(Message::Text(
                        json!({
                            "id": request["id"],
                            "result": {
                                "thread": {
                                    "id": "owned",
                                    "canAcceptDirectInput": true,
                                    "status": {"type": "active", "activeFlags": []},
                                    "turns": []
                                }
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                bound_rx.await.unwrap();
                socket
                    .send(Message::Text(
                        json!({
                            "method": "turn/started",
                            "params": {"threadId": "owned", "turn": {"id": "active-turn"}}
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let interrupt: Value =
                    serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(interrupt["method"], "turn/interrupt");
                assert_eq!(
                    interrupt["params"],
                    json!({"threadId": "owned", "turnId": "active-turn"})
                );
                for value in [
                    json!({"id": interrupt["id"], "result": {}}),
                    json!({
                        "method": "turn/completed",
                        "params": {
                            "threadId": "owned",
                            "turn": {"id": "active-turn", "status": "interrupted"}
                        }
                    }),
                ] {
                    socket
                        .send(Message::Text(value.to_string().into()))
                        .await
                        .unwrap();
                }
                assert!(matches!(
                    socket.next().await,
                    Some(Ok(Message::Close(_))) | None
                ));
            });

            let client =
                CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token")
                    .await
                    .unwrap();
            let response = client
                .resume_metadata(json!({"threadId": "owned"}))
                .await
                .unwrap();
            client.bind(&response).unwrap();
            assert_eq!(
                client.observation.borrow().activity(),
                CodexTurnActivity::ProcessingWithoutTurn
            );
            assert!(client
                .receipt("active-without-id")
                .unwrap()
                .provider_turn_id
                .is_none());

            let mut observations = client.observations();
            bound_tx.send(()).unwrap();
            loop {
                let activity = observations.borrow_and_update().activity();
                if activity == CodexTurnActivity::Processing("active-turn".into()) {
                    break;
                }
                observations.changed().await.unwrap();
            }
            let receipt = client.interrupt().await.unwrap();
            assert_eq!(receipt.provider_turn_id.as_deref(), Some("active-turn"));
            assert!(receipt.interruption_confirmed);

            client.close().await;
            server.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn eligible_newer_version_still_requires_actual_no_turn_capability_ack() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for response in [json!({"result":{}}), json!({"result":null}), json!({"error":{"code":-32601,"message":"method not found"}})] {
                let expected_success = response["result"].is_object();
                let test_home = tempfile::tempdir().unwrap();
                let owned_home = test_home.path().canonicalize().unwrap();
                let reported_home = owned_home.clone();
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("ws://{}", listener.local_addr().unwrap());
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let init: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                    assert_eq!(init["method"], "initialize");
                    socket.send(Message::Text(json!({"id":init["id"],"result":{"userAgent":"wardian/0.154.0 (simulated server)","codexHome":reported_home}}).to_string().into())).await.unwrap();
                    let initialized: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                    assert_eq!(initialized["method"], "initialized");
                    let inject: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                    assert_eq!(inject["method"], "thread/inject_items");
                    assert_eq!(inject["params"]["threadId"], "owned");
                    assert_eq!(inject["params"]["items"], json!([{"type":"message","role":"developer","content":[{"type":"input_text","text":"legitimate managed integration context"}]}]));
                    let mut reply = response;
                    reply["id"] = inject["id"].clone();
                    socket.send(Message::Text(reply.to_string().into())).await.unwrap();
                    // Neither rejection nor success may trigger a model turn,
                    // alternative composer delivery, or uncertain replay.
                    assert!(matches!(socket.next().await, Some(Ok(Message::Close(_))) | None));
                });
                let client = CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token").await.unwrap();
                assert_eq!(client.initialize(&owned_home).await.unwrap(), "0.154.0");
                assert!(client.bind(&json!({"thread":{"id":"owned","turns":[]}})).is_err());
                client.bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}})).unwrap();
                assert_eq!(client.receipt("initializing").unwrap().provider_version.as_deref(), Some("0.154.0"));
                let result = client.install_initial_context("legitimate managed integration context").await;
                assert_eq!(result.is_ok(), expected_success);
                if let Err(error) = result { assert_eq!(error.code, "unsupported"); }
                assert_eq!(client.observation.borrow().activity(), CodexTurnActivity::Pending);
                client.close().await;
                server.await.unwrap();
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn ordinary_native_input_preserves_literal_body_identity_and_uncertain_boundary() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for close_before_ack in [false, true] {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("ws://{}", listener.local_addr().unwrap());
                let body = "  Human task: wait for the peer reply.\nLiteral λ中, \\\"quoted\\\", {request_id: not-a-frame}\n";
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let request: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                    assert_eq!(request["method"], "turn/start");
                    assert_eq!(request["params"], json!({
                        "threadId":"owned",
                        "clientUserMessageId":"int_initial",
                        "input":[{"type":"text","text":body}]
                    }));
                    assert!(request["params"].get("toolOutput").is_none());
                    if close_before_ack {
                        socket.close(None).await.unwrap();
                        // A written request without acknowledgement stays uncertain;
                        // the client must not reconnect and replay ordinary input.
                        assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
                    } else {
                        for value in [
                            json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"input-turn"}}}),
                            json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"input-turn","status":"completed"}}}),
                            json!({"id":request["id"],"result":{"turn":{"id":"input-turn"}}}),
                        ] {
                            socket.send(Message::Text(value.to_string().into())).await.unwrap();
                        }
                        // Completion does not synthesize a followup or peer reply.
                        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_))) | None));
                    }
                });
                let client = CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token").await.unwrap();
                client.bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}})).unwrap();
                let result = client.native_message("int_initial", body).await;
                if close_before_ack {
                    let error = result.unwrap_err();
                    assert_eq!(error.code, "submitted_unconfirmed");
                    assert!(error.provider_boundary_crossed);
                } else {
                    let receipt = result.unwrap();
                    assert_eq!(receipt.message_id.as_deref(), Some("int_initial"));
                    assert_eq!(receipt.wardian_agent_id, "wardian-id");
                    assert_eq!(receipt.generation, 7);
                    assert_eq!(receipt.provider_session_id, "owned");
                    assert_eq!(receipt.provider_turn_id.as_deref(), Some("input-turn"));
                    assert_eq!(client.wait_for_turn("input-turn", Duration::from_secs(1)).await.unwrap().0, "completed");
                }
                client.close().await;
                server.await.unwrap();
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn admitted_rpc_before_started_reserves_completion_without_active_evidence() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let (advance_tx, advance_rx) = oneshot::channel();
            let frame = json!({"schema_version":1,"sender":"peer","recipient":"wardian-id","kind":"task","interaction_id":"task-id","body":"  literal\nUnicode λ\t  ","request_id":"task-id"}).to_string();
            let expected_frame = frame.clone();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let request: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                assert_eq!(request["method"], "turn/start");
                let expected: Value = serde_json::from_str(&expected_frame).unwrap();
                assert_eq!(request["params"]["clientUserMessageId"], "task-id");
                assert_eq!(request["params"]["input"], json!([{"type":"text", "text":expected["body"]}]));
                assert!(request["params"].get("toolOutput").is_none());
                assert!(request["params"]["additionalContext"].is_object());
                socket.send(Message::Text(json!({"id":request["id"],"result":{"turn":{"id":"late","status":"inProgress"}}}).to_string().into())).await.unwrap();
                advance_rx.await.unwrap();
                for value in [
                    json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"late"}}}),
                    json!({"method":"item/completed","params":{"threadId":"owned","turnId":"late","item":{"id":"answer","type":"agentMessage","phase":"final_answer","text":"exact answer"}}}),
                    json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"late","status":"completed"}}}),
                ] { socket.send(Message::Text(value.to_string().into())).await.unwrap(); }
                let _ = socket.next().await;
            });
            let client = CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token").await.unwrap();
            client.bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"status":{"type":"idle"},"turns":[]}})).unwrap();
            let receipt = client.followup("task-id", &frame).await.unwrap();
            assert_eq!(receipt.provider_turn_id.as_deref(), Some("late"));
            assert_eq!(client.observation.borrow().activity(), CodexTurnActivity::IdleWithoutTurn);
            assert!(client.receipt("observed").unwrap().provider_turn_id.is_none());
            let completed = client.observation.borrow().completions.subscribe("late").unwrap();
            assert!(completed.borrow().is_none());
            advance_tx.send(()).unwrap();
            assert_eq!(client.wait_for_turn("late", Duration::from_secs(1)).await.unwrap(), ("completed".into(), "exact answer".into()));
            client.close().await;
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn idle_push_and_tui_turns_share_continuous_exact_turn_observation() {
        // An owned local protocol peer exercises the actual client pump, not a
        // provider/model. The retained fixture separately proves native shape.
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let (advance_tx, advance_rx) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let push: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                assert_eq!(push["method"], "thread/inject_items");
                assert_eq!(push["params"]["threadId"], "owned");
                let item = &push["params"]["items"][0];
                assert_eq!(item["call_id"], Value::Null);
                assert_eq!(item["name"], "wardian_inbox_delivery");
                assert_eq!(item["namespace"], "wardian");
                assert_eq!(item["type"], "function_call_output");
                assert!(item["output"].is_string());
                // These turn events originated in the attached TUI, with no
                // broker turn/start request. Queue both before the client wakes.
                for value in [
                    json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"previous"}}}),
                    json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"previous","status":"completed"}}}),
                    json!({"id":push["id"],"result":{}}),
                ] { socket.send(Message::Text(value.to_string().into())).await.unwrap(); }
                advance_rx.await.unwrap();
                socket.send(Message::Text(json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"tui-active"}}}).to_string().into())).await.unwrap();
                let interrupt: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                assert_eq!(interrupt["method"], "turn/interrupt");
                assert_eq!(interrupt["params"], json!({"threadId":"owned","turnId":"tui-active"}));
                for value in [
                    json!({"id":interrupt["id"],"result":{}}),
                    json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"tui-active","status":"interrupted"}}}),
                    json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"next"}}}),
                    json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"next","status":"completed"}}}),
                ] { socket.send(Message::Text(value.to_string().into())).await.unwrap(); }
                let _ = socket.next().await;
            });
            let client = CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token").await.unwrap();
            client.bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}})).unwrap();
            let mut observations = client.observations();
            let receipt = client.push(json!({"message_id":"info","context":"literal information"})).await.unwrap();
            assert!(receipt.provider_turn_id.is_none());
            assert_eq!(observations.borrow().activity(), CodexTurnActivity::Idle("previous".into()));
            advance_tx.send(()).unwrap();
            loop {
                if observations.borrow_and_update().activity() == CodexTurnActivity::Processing("tui-active".into()) { break; }
                observations.changed().await.unwrap();
            }
            let receipt = client.interrupt().await.unwrap();
            assert_eq!(receipt.provider_turn_id.as_deref(), Some("tui-active"));
            assert!(receipt.interruption_confirmed);
            assert_eq!(client.wait_for_turn("previous", Duration::from_secs(1)).await.unwrap().0, "completed");
            client.close().await;
            server.await.unwrap();
        }).await.unwrap();
    }

    #[test]
    fn owner_endpoint_rejects_daemons_and_foreign_addresses() {
        assert!(validate_endpoint("ws://127.0.0.1:12345").is_ok());
        for endpoint in [
            "ws://localhost:12345",
            "ws://0.0.0.0:12345",
            "ws://127.0.0.1:0",
            "unix://",
            "ws://127.0.0.1:12345/path",
            "wss://example.com:443",
        ] {
            assert!(validate_endpoint(endpoint).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn coalesced_observers_recover_every_finished_turn_once() {
        let mut state = Observation {
            thread_id: Some("owned".into()),
            ..Default::default()
        };
        let cursor = 0;
        for (turn, answer) in [("first", "first answer"), ("second", "second answer")] {
            state.observe(
                &json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":turn}}}),
            );
            state.observe(&json!({
                "method":"item/completed",
                "params":{"threadId":"owned","turnId":turn,"item":{"id":format!("{turn}-item"),"type":"agentMessage","phase":"final_answer","text":answer}}
            }));
            state.observe(&json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":turn,"status":"completed"}}}));
        }
        // A repeated terminal notification is not a second completion.
        state.observe(&json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"second","status":"completed"}}}));

        // One wake-up after both turns finished still sees the first turn,
        // although the live activity now only names the second.
        assert_eq!(state.activity(), CodexTurnActivity::Idle("second".into()));
        let finished = state.finished_turns_after(cursor);
        assert_eq!(
            finished
                .iter()
                .map(|turn| (
                    turn.turn_id.as_str(),
                    turn.status.as_str(),
                    turn.answer.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                ("first", "completed", "first answer"),
                ("second", "completed", "second answer"),
            ]
        );
        assert!(state.finished_turns_after(finished[1].sequence).is_empty());
    }

    #[test]
    fn idle_activity_revision_records_an_intervening_approval() {
        let mut state = Observation {
            thread_id: Some("owned".into()),
            ..Default::default()
        };
        let idle = json!({"method":"thread/status/changed","params":{"threadId":"owned","status":{"type":"idle"}}});
        state.observe(&idle);
        let original = state.activity_revision();
        assert_eq!(state.activity(), CodexTurnActivity::IdleWithoutTurn);
        state.observe(&idle);
        assert_eq!(state.activity_revision(), original);
        state.observe(&json!({"method":"thread/status/changed","params":{"threadId":"owned","status":{"type":"active","activeFlags":["waitingOnApproval"]}}}));
        assert_eq!(
            state.activity(),
            CodexTurnActivity::ActionRequiredWithoutTurn
        );
        state.observe(&idle);
        assert_eq!(state.activity(), CodexTurnActivity::IdleWithoutTurn);
        assert!(state.activity_revision() > original);
    }

    #[tokio::test]
    async fn dormancy_commit_rejects_approval_during_provisional_hold() {
        let (client, _peer) = CodexSharedClient::unbound_input_test_client("agent", 7).await;
        client.observation.send_modify(|observed| {
            observed.thread_id = Some("owned".into());
            observed.set_thread_runtime_status(ThreadRuntimeStatus::Idle);
        });
        let revision = client.observation.borrow().activity_revision();
        let (hold_ready, before_commit) = oneshot::channel();
        let worker = client.clone();
        let attempt = tokio::spawn(async move {
            before_commit.await.unwrap();
            worker.with_activity_revision(&CodexTurnActivity::IdleWithoutTurn, revision, || {
                panic!("an unresolved native approval cannot commit dormancy")
            })
        });
        client.observation.send_modify(|observed| observed.observe(&json!({
            "method":"thread/status/changed",
            "params":{"threadId":"owned","status":{"type":"active","activeFlags":["waitingOnApproval"]}}
        })));
        hold_ready.send(()).unwrap();
        assert!(attempt.await.unwrap().is_none());
    }

    #[test]
    fn only_bound_native_turn_controls_interrupt_evidence() {
        let mut state = Observation {
            thread_id: Some("owned".into()),
            ..Default::default()
        };
        state.observe(
            &json!({"method":"turn/started","params":{"threadId":"foreign","turn":{"id":"x"}}}),
        );
        assert!(state.active_turn.is_none());
        state.observe(
            &json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"old"}}}),
        );
        state.observe(&json!({
            "method":"item/completed",
            "params":{"threadId":"owned","turnId":"old","item":{"id":"old-item","type":"agentMessage","text":"old answer"}}
        }));
        state.observe(
            &json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"current"}}}),
        );
        state.observe(&json!({
            "method":"item/completed",
            "params":{"threadId":"owned","turnId":"current","item":{"id":"current-item","type":"agentMessage","text":"current answer"}}
        }));
        state.observe(&json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"old","status":"interrupted"}}}));
        assert_eq!(
            state.completions.subscribe("old").unwrap().borrow().clone(),
            Some(Ok(("interrupted".into(), "old answer".into())))
        );
        assert_eq!(state.active_turn.as_deref(), Some("current"));
        assert_eq!(
            state.activity(),
            CodexTurnActivity::Processing("current".into())
        );
        state.observe(&json!({"method":"turn/completed","params":{"threadId":"owned","turn":{"id":"current","status":"interrupted"}}}));
        assert!(state.active_turn.is_none());
        assert_eq!(
            state.completed_turn,
            Some(("current".into(), "interrupted".into()))
        );
        assert_eq!(
            state
                .completions
                .subscribe("current")
                .unwrap()
                .borrow()
                .clone(),
            Some(Ok(("interrupted".into(), "current answer".into())))
        );
    }

    #[test]
    fn idle_thread_status_clears_active_identity_but_keeps_late_completion_exact() {
        let mut state = Observation {
            thread_id: Some("owned".into()),
            ..Default::default()
        };
        state.observe(
            &json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"current"}}}),
        );
        assert_eq!(
            state.activity(),
            CodexTurnActivity::Processing("current".into())
        );

        state.observe(&json!({
            "method":"thread/status/changed",
            "params":{"threadId":"owned","status":{"type":"idle"}}
        }));
        assert!(state.active_turn.is_none());
        assert_eq!(state.activity(), CodexTurnActivity::IdleWithoutTurn);

        state.observe(&json!({
            "method":"turn/completed",
            "params":{"threadId":"owned","turn":{"id":"current","status":"completed"}}
        }));
        assert_eq!(
            state.completed_turn,
            Some(("current".into(), "completed".into()))
        );
        assert_eq!(
            state
                .completions
                .subscribe("current")
                .unwrap()
                .borrow()
                .clone(),
            Some(Ok(("completed".into(), String::new())))
        );
    }

    #[test]
    fn status_only_active_then_idle_retires_the_previous_completion() {
        let mut state = Observation {
            thread_id: Some("owned".into()),
            ..Default::default()
        };
        state.observe(
            &json!({"method":"turn/started","params":{"threadId":"owned","turn":{"id":"previous"}}}),
        );
        state.observe(&json!({
            "method":"turn/completed",
            "params":{"threadId":"owned","turn":{"id":"previous","status":"completed"}}
        }));
        assert_eq!(state.activity(), CodexTurnActivity::Idle("previous".into()));

        state.observe(&json!({
            "method":"thread/status/changed",
            "params":{"threadId":"owned","status":{"type":"active","activeFlags":[]}}
        }));
        assert!(state.completed_turn.is_none());
        assert_eq!(state.activity(), CodexTurnActivity::ProcessingWithoutTurn);

        state.observe(&json!({
            "method":"thread/status/changed",
            "params":{"threadId":"owned","status":{"type":"idle"}}
        }));
        assert!(state.completed_turn.is_none());
        assert_eq!(state.activity(), CodexTurnActivity::IdleWithoutTurn);

        state.observe(&json!({
            "method":"turn/completed",
            "params":{"threadId":"owned","turn":{"id":"previous","status":"completed"}}
        }));
        assert!(state.completed_turn.is_none());
        assert_eq!(state.activity(), CodexTurnActivity::IdleWithoutTurn);
    }

    #[tokio::test]
    async fn settings_update_requires_ack_and_post_send_matching_notification() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(request["method"], "thread/settings/update");
            assert_eq!(
                request["params"],
                json!({"threadId":"owned","model":"target","effort":"high"})
            );
            socket
                .send(Message::Text(
                    json!({"method":"thread/settings/updated","params":{
                        "threadId":"owned",
                        "threadSettings":{"model":"target","effort":"high"}
                    }})
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    json!({"id":request["id"],"result":{}}).to_string().into(),
                ))
                .await
                .unwrap();
            let _ = socket.next().await;
        });
        let client =
            CodexSharedClient::connect("wardian-id".into(), 7, &endpoint, "test-owned-token")
                .await
                .unwrap();
        client
            .bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}}))
            .unwrap();
        let binding = client.settings_binding().unwrap();
        let update = client
            .update_thread_settings(&binding, "target", "high")
            .await
            .unwrap();
        assert_eq!(update.binding, binding);
        assert_eq!(update.model, "target");
        assert_eq!(update.effort, "high");
        assert!(update.notification_sequence > 0);
        client.close().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn settings_update_reports_provider_rejection_from_rpc_json() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(request["method"], "thread/settings/update");
            socket
                .send(Message::Text(
                    json!({"id":request["id"],"error":{"message":"settings rejected"}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        });
        let client =
            CodexSharedClient::connect("wardian-id".into(), 8, &endpoint, "test-owned-token")
                .await
                .unwrap();
        client
            .bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}}))
            .unwrap();
        let binding = client.settings_binding().unwrap();
        let error = client
            .update_thread_settings(&binding, "target", "high")
            .await
            .expect_err("provider rejection must remain a failed result");
        assert_eq!(error.code, "provider_rejected");
        client.close().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn settings_update_reports_unknown_when_rpc_closes_before_ack() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(request["method"], "thread/settings/update");
            socket.send(Message::Close(None)).await.unwrap();
        });
        let client =
            CodexSharedClient::connect("wardian-id".into(), 9, &endpoint, "test-owned-token")
                .await
                .unwrap();
        client
            .bind(&json!({"thread":{"id":"owned","canAcceptDirectInput":true,"turns":[]}}))
            .unwrap();
        let binding = client.settings_binding().unwrap();
        let error = client
            .update_thread_settings(&binding, "target", "high")
            .await
            .expect_err("lost acknowledgement must remain unknown");
        assert_eq!(error.code, "submitted_unconfirmed");
        client.close().await;
        server.await.unwrap();
    }
}

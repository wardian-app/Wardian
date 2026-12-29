use crate::delivery::opencode_http::OpenCodeHttpLaunchPlan;
use crate::providers::antigravity::{
    changed_workspace_conversation, AntigravityConversationMessage, AntigravityProvider,
};
use crate::providers::claude::{
    classify_claude_user_event, claude_output_has_bypass_permissions_consent_prompt,
    effective_claude_permission_mode, ClaudeUserEventKind,
};
use crate::providers::codex::CodexProvider;
use crate::providers::transcript::{
    bind_mock_watch_message, bind_pi_watch_message, extract_transcript_message,
    CodexWatchBindingState,
};
use crate::providers::{claude_trust, ProviderFactory};
use crate::state::{ActiveAgent, AgentWatchState, AppState};
use crate::utils::fs::*;
use crate::utils::logging::{log_debug, log_terminal_trace_bytes, log_terminal_trace_note};
use crate::utils::PtyUtf8Decoder;
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek, Write};
use tauri::{AppHandle, Emitter, Manager};
use wardian_core::control::{ProviderInputReadiness, WatchTranscriptMessage};
use wardian_core::models::{
    AgentChatRole, AgentConfig, AgentEvent, ProviderConfig, TerminalSnapshot,
};

use super::codex_onboarding::{
    finalize_synchronous_codex, CodexAttachmentCompletion, CodexAttachmentCompletionContext,
    SpawnPublication, SpawnedAgent, SynchronousCodexFinalizationContext,
};
use super::codex_terminal_theme::CodexTerminalThemeProbeResponder;
#[cfg(windows)]
use super::conpty_startup::ConptyStartupProbeResponder;

use super::claude::{
    claude_accepted_sessions, claude_log_paths, claude_permission_hook_matches_session,
    claude_project_dirs, claude_session_log, discover_claude_log_for_session_name,
};
use super::codex::{codex_provider_session_is_excluded, codex_session_file_path};
use super::opencode::{
    opencode_interactive_env, opencode_status_from_title, OpenCodeSessionDiscovery,
};
use super::session_identity::{
    apply_provider_identity, expected_caller_owned_identity, ProviderIdentityOutcome,
};
use super::{
    apply_agent_event, apply_agent_event_with_policy, apply_agent_status_event,
    apply_agent_status_event_with_policy, apply_terminal_identity_env, debug_preview_bytes,
    extract_terminal_titles, finalize_interactive_spawn_args, interactive_provider_args,
    interactive_provider_cwd, interactive_provider_launch, set_agent_status,
    ProviderStatusEventPolicy,
};
use crate::providers::gemini::gemini_status_from_title;

const OUTPUT_READY_EMIT_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);
const ANTIGRAVITY_TRANSCRIPT_OVERLAP_STEPS: u64 = 16;
const PROVIDER_SPAWN_LEASE_DURATION: chrono::Duration = chrono::Duration::minutes(20);
const PROVIDER_SPAWN_LEASE_HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(60);
const CLAUDE_TRUST_CONFIRMATION_NOT_STARTED: u8 = 0;
const CLAUDE_TRUST_CONFIRMATION_PENDING: u8 = 1;
const CLAUDE_TRUST_CONFIRMATION_CONFIRMED: u8 = 2;
const CLAUDE_TRUST_CONFIRMATION_FAILED: u8 = 3;
const CLAUDE_TRUST_PROMPT_SETTLE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(2_500);
const CLAUDE_TRUST_SELECTION_SETTLE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(400);
const CLAUDE_TRUST_SELECTION_POLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(50);
const CLAUDE_TRUST_SELECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug)]
pub(crate) enum StartupRestoreSpawnError {
    ConversationConflict {
        lease: Box<wardian_core::conversation_lease::ConversationLease>,
        message: String,
    },
    Other(String),
}

impl StartupRestoreSpawnError {
    pub(crate) fn conflict_lease(
        &self,
    ) -> Option<&wardian_core::conversation_lease::ConversationLease> {
        match self {
            Self::ConversationConflict { lease, .. } => Some(lease.as_ref()),
            Self::Other(_) => None,
        }
    }
}

impl std::fmt::Display for StartupRestoreSpawnError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConversationConflict { message, .. } => formatter.write_str(message),
            Self::Other(error) => formatter.write_str(error),
        }
    }
}

impl From<String> for StartupRestoreSpawnError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for StartupRestoreSpawnError {
    fn from(error: &str) -> Self {
        Self::Other(error.to_string())
    }
}

fn complete_jsonl_record(pending: &mut String, fragment: &str) -> Option<String> {
    pending.push_str(fragment);
    pending.ends_with('\n').then(|| std::mem::take(pending))
}

fn interactive_provider_launch_cwd(
    provider: &str,
    session_id: &str,
    habitat_root: Option<&std::path::Path>,
    workspace_cwd: &std::path::Path,
    provider_cwd: &std::path::Path,
    is_restored: bool,
) -> Result<std::path::PathBuf, String> {
    if provider == "pi" && (is_restored || provider_cwd == workspace_cwd) {
        // A habitat alias changes the path Pi uses as its saved project
        // identity, including when it resolves to the same workspace. A fresh
        // long-path session is the exception: it starts in the habitat and
        // records the short alias as its project identity.
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            if provider_cwd.as_os_str().encode_wide().count() > 258 {
                return Err("Pi's saved project directory exceeds the Windows PTY launch path limit; restoring from a short alias would change Pi's project identity and prompt to fork the session".into());
            }
        }
        return Ok(provider_cwd.to_path_buf());
    }
    Ok(crate::utils::codex_home::prepare_habitat_cwd_alias(
        session_id,
        habitat_root,
        workspace_cwd,
        provider_cwd,
    )?
    .unwrap_or_else(|| provider_cwd.to_path_buf()))
}

fn pi_session_project_cwd(
    agent_id: &str,
    workspace_cwd: &std::path::Path,
    habitat_root: Option<&std::path::Path>,
    session_file: Option<&std::path::Path>,
    is_restored: bool,
) -> std::path::PathBuf {
    if is_restored && session_file.is_some() {
        if let Some(session_file) = session_file {
            use std::io::BufRead;
            if let Ok(file) = std::fs::File::open(session_file) {
                let mut header = String::new();
                if std::io::BufReader::new(file).read_line(&mut header).is_ok() {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&header) {
                        if let Some(saved) = parsed.get("cwd").and_then(|cwd| cwd.as_str()) {
                            let saved = std::path::Path::new(saved);
                            if saved == workspace_cwd {
                                return workspace_cwd.to_path_buf();
                            }
                            if let Some(habitat_workspace) =
                                habitat_root.map(super::habitat_workspace_cwd)
                            {
                                if saved == habitat_workspace {
                                    return habitat_workspace;
                                }
                            }
                            if habitat_root.is_some_and(|root| {
                                crate::utils::codex_home::is_owned_habitat_workspace_alias(
                                    agent_id, root, saved,
                                )
                            }) {
                                return saved.to_path_buf();
                            }
                        }
                    }
                }
            }
        }
        return workspace_cwd.to_path_buf();
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if workspace_cwd.as_os_str().encode_wide().count() > 258 {
            if let Some(habitat_root) = habitat_root {
                return super::habitat_workspace_cwd(habitat_root);
            }
        }
    }
    workspace_cwd.to_path_buf()
}

/// The caller owns publication after the spawn watcher starts. Cancellation
/// before roster commit must stop renewal without claiming provider exit.
pub(crate) struct SpawnPublicationDisposition {
    failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    committed: bool,
}

impl SpawnPublicationDisposition {
    pub(crate) fn new() -> Self {
        Self {
            failed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            committed: false,
        }
    }

    pub(crate) fn failure_signal(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.failed.clone()
    }

    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }

    pub(crate) fn fail(&mut self) {
        self.failed
            .store(true, std::sync::atomic::Ordering::Release);
        self.committed = true;
    }
}

impl Drop for SpawnPublicationDisposition {
    fn drop(&mut self) {
        if !self.committed {
            self.failed
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

#[derive(Default)]
struct SpawnPublicationGate {
    unpublished_failure: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    registration: Option<std::sync::Arc<RegistrationPublicationState>>,
    pi_bridge: Option<std::sync::Arc<crate::delivery::pi_bridge::PiBridgeOwner>>,
    codex_launch_context: Option<std::sync::Arc<crate::utils::codex_home::CodexLaunchContext>>,
    startup_ready_wake: Option<std::sync::Arc<StartupReadinessLeaseWake>>,
    recovery_heartbeat: Option<std::sync::Arc<crate::commands::agent::LifecycleLeaseHeartbeat>>,
    recovery_handoff: Option<RecoveryLeaseHandoff>,
    reclaim_dead_provider_spawn_owner: bool,
}

struct StartupReadinessLeaseWake {
    input_generation: u64,
    published: std::sync::atomic::AtomicBool,
    lease_released: std::sync::atomic::AtomicBool,
    dispatch_claimed: std::sync::atomic::AtomicBool,
    dispatch: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl SpawnPublicationGate {
    fn persist_spawned_process(&self, config: &AgentConfig, process_id: Option<u32>) {
        if self
            .registration
            .as_ref()
            .is_some_and(|state| state.is_recovery())
        {
            // Recovery still owes a durable commit and an exact activation.
            // The offline CLI reads this summary even without the app owner.
            return;
        }
        let _ = wardian_core::db::update_agent_status(
            &config.session_id,
            if config.is_off { "Off" } else { "Idle" },
            process_id,
        );
    }
}

struct RecoveryLeaseHandoff {
    native_id: String,
    result: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// Registration may put a runtime in the map before its roster and provider
/// attachment are committed. Cancellation and errors must stop lease renewal.
#[derive(Default)]
pub(crate) struct RegistrationPublicationState {
    phase: std::sync::atomic::AtomicU8,
    recovery: Option<recovery_publication::RecoveryPublication>,
    /// Present while a durable Codex attempt can still be cancelled.
    pub(crate) startup: Option<std::sync::Arc<StartupAttempt>>,
}

impl RegistrationPublicationState {
    const PENDING: u8 = 0;
    const COMMITTED: u8 = 1;
    const FAILED: u8 = 2;

    pub(crate) fn commit(&self) {
        debug_assert!(self.recovery.is_none());
        self.set_committed();
    }

    fn set_committed(&self) {
        let _ = self.phase.compare_exchange(
            Self::PENDING,
            Self::COMMITTED,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        );
    }

    pub(crate) fn fail(&self) {
        let _recovery_commit = self.recovery.as_ref().map(|recovery| recovery.lock());
        self.set_failed();
    }

    fn set_failed(&self) {
        let _ = self.phase.compare_exchange(
            Self::PENDING,
            Self::FAILED,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        );
    }

    fn state(&self) -> u8 {
        self.phase.load(std::sync::atomic::Ordering::Acquire)
    }
}

mod antigravity_status;
#[path = "spawn/pause_handoff.rs"]
mod pause_handoff;
#[path = "spawn/recovery_publication.rs"]
mod recovery_publication;
#[path = "spawn/startup_lease.rs"]
mod startup_lease;
use crate::spawn_operations::startup::{StartupAttempt, StartupProcess};

#[cfg(test)]
impl RegistrationPublicationState {
    pub(crate) fn mark_recovery_committed_for_test(&self) {
        self.set_committed();
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.state() == Self::FAILED
    }
}

/// Build the shared-owner TUI invocation without config overrides, preserving
/// Codex's ordinary local-daemon discovery for both fresh and resumed threads.
pub(super) fn codex_shared_tui_args(
    mut prefix_args: Vec<String>,
    permission_args: &[String],
    model_override: Option<&str>,
    expected_resume_id: Option<&str>,
    workspace: &std::path::Path,
) -> Vec<String> {
    prefix_args.extend_from_slice(permission_args);
    if let Some(model) = model_override {
        prefix_args.extend(["--model".into(), model.into()]);
    }
    if let Some(id) = expected_resume_id {
        prefix_args.extend(["resume".into(), id.into()]);
    }
    prefix_args.extend(["--cd".into(), workspace.to_string_lossy().into_owned()]);
    prefix_args
}

type PendingMemoryInjection = (
    wardian_core::memory::MemoryStore,
    wardian_core::memory::CompiledMemoryBrief,
    String,
    String,
);

/// Retain Pi generation cleanup across fallible PTY setup after the bridge
/// plan has transferred ownership to the broker. The reader thread disarms
/// this guard once it can dispose the generation on process exit.
struct PiBridgeSpawnGuard {
    broker: std::sync::Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
    agent_id: String,
    generation: u64,
    armed: bool,
}

fn pi_bridge_child_handoff_code(process_id: Option<u32>) -> &'static str {
    match process_id {
        Some(process_id) if process_id != 0 => "process_registered",
        Some(_) => "process_id_zero",
        None => "process_id_unavailable",
    }
}

impl PiBridgeSpawnGuard {
    fn new(
        broker: std::sync::Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
        agent_id: String,
        generation: u64,
    ) -> Self {
        Self {
            broker,
            agent_id,
            generation,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PiBridgeSpawnGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let broker = self.broker.clone();
        let agent_id = self.agent_id.clone();
        let generation = self.generation;
        tauri::async_runtime::spawn(async move {
            let _ = broker
                .dispose_pi_generation(&agent_id, Some(generation))
                .await;
        });
    }
}

fn record_pending_memory_injection(
    pending: &mut Option<PendingMemoryInjection>,
    agent_id: &str,
    provider: &str,
) -> bool {
    let Some((store, brief, workspace, process_key)) = pending.take() else {
        return false;
    };
    if let Err(error) = store.record_injection(
        &wardian_core::memory::MemoryActor::agent(agent_id),
        agent_id,
        Some(&workspace),
        provider,
        &process_key,
        &brief,
    ) {
        log_debug(&format!(
            "[Wardian] memory injection receipt unavailable for {agent_id}: {error}"
        ));
    }
    true
}

fn opencode_http_conflicting_custom_arg(argument: &str) -> bool {
    let argument = argument.trim().to_ascii_lowercase();
    matches!(
        argument.as_str(),
        "serve"
            | "attach"
            | "run"
            | "acp"
            | "--hostname"
            | "--port"
            | "--session"
            | "--continue"
            | "--fork"
            | "--dir"
            | "--config"
    ) || argument.starts_with("--hostname=")
        || argument.starts_with("--port=")
        || argument.starts_with("--session=")
        || argument.starts_with("--dir=")
        || argument.starts_with("--config=")
}

fn opencode_http_launch_identity_is_valid(session: Option<&str>) -> bool {
    session.is_none_or(|session| {
        session.starts_with("ses_")
            && session.len() <= 256
            && session
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

/// Reserve the per-generation listener before every ordinary OpenCode TUI
/// spawn. A fresh TUI has no provider identity yet, so its pending owner is
/// rebound only after the launch-scoped discovery returns one exact session.
async fn prepare_opencode_http_launch(
    app_state: &AppState,
    config: &AgentConfig,
    provider_generation: u64,
) -> Option<OpenCodeHttpLaunchPlan> {
    if config.provider != "opencode"
        || !opencode_http_launch_identity_is_valid(config.resume_session.as_deref())
    {
        return None;
    }
    let custom_args = match config.custom_args.as_deref().map(str::trim) {
        Some(custom) if !custom.is_empty() => shlex::split(custom)?,
        _ => Vec::new(),
    };
    if custom_args
        .iter()
        .any(|argument| opencode_http_conflicting_custom_arg(argument))
    {
        return None;
    }
    let runtime_generation = app_state
        .terminal_sessions
        .next_runtime_generation(&config.session_id)
        .await
        .ok()?;
    let requested_port = config
        .opencode_config()
        .port
        .or(config.opencode_port)
        .filter(|port| *port != 0);
    let listener = std::net::TcpListener::bind(("127.0.0.1", requested_port.unwrap_or(0))).ok()?;
    let port = listener.local_addr().ok()?.port();
    drop(listener);
    let plan = OpenCodeHttpLaunchPlan::new(provider_generation, runtime_generation, port).ok()?;
    Some(plan)
}

async fn wait_for_opencode_http_listener(
    app: &AppHandle,
    agent_id: &str,
    runtime_generation: u64,
    endpoint: &reqwest::Url,
) -> bool {
    let Some(port) = endpoint.port() else {
        return false;
    };
    let address = format!("127.0.0.1:{port}");
    for _ in 0..120 {
        let runtime_matches = app
            .state::<AppState>()
            .terminal_sessions
            .broker_state(agent_id)
            .await
            .is_ok_and(|state| state.runtime_generation == runtime_generation);
        if !runtime_matches {
            return false;
        }
        if tokio::net::TcpStream::connect(&address).await.is_ok() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    false
}

struct OpenCodeHttpLaunchContext {
    app: AppHandle,
    broker: std::sync::Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
    agent_id: String,
    plan: OpenCodeHttpLaunchPlan,
    provider_session_id: String,
    process_id: u32,
    workspace: std::path::PathBuf,
    config_fingerprint: String,
    runtime_generation: u64,
    provider_generation: u64,
}

async fn register_opencode_http_after_launch(context: OpenCodeHttpLaunchContext) {
    let OpenCodeHttpLaunchContext {
        app,
        broker,
        agent_id,
        plan,
        provider_session_id,
        process_id,
        workspace,
        config_fingerprint,
        runtime_generation,
        provider_generation,
    } = context;
    let endpoint = plan.endpoint().clone();
    if !wait_for_opencode_http_listener(&app, &agent_id, runtime_generation, &endpoint).await {
        broker
            .fail_opencode_http(&agent_id, provider_generation)
            .await;
        return;
    }

    let process_identity = format!("pid:{process_id}:runtime:{runtime_generation}");
    let listener_identity = format!(
        "loopback:127.0.0.1:{}:pid:{process_id}:runtime:{runtime_generation}",
        endpoint.port().unwrap_or_default()
    );
    if let Err(error) = broker
        .register_opencode_http(
            agent_id.clone(),
            plan,
            provider_session_id,
            process_identity,
            listener_identity,
            workspace,
            config_fingerprint,
        )
        .await
    {
        broker
            .fail_opencode_http(&agent_id, provider_generation)
            .await;
        log_debug(&format!(
            "[Wardian] OpenCode HTTP owner unavailable after launch: {error}"
        ));
        return;
    }

    // Owner registration can complete after the provider's one startup/idle
    // observation. Reuse the canonical status trigger so a task that remained
    // pending during the handshake gets one dispatch opportunity without
    // bypassing the normal busy, generation, or claim checks.
    let state = app.state::<crate::state::AppState>();
    crate::control::dispatch_agent_messaging_from_status_observation(
        Some(&app),
        state.inner(),
        &agent_id,
    )
    .await;
}

/// Selects the verified Antigravity conversation created by this launch for
/// log discovery and whether it should be persisted as the resume identity.
/// A workspace mapping that existed before launch belongs to the prior
/// provider conversation, so it must not be replayed by a fresh launch.
/// Where the mock provider mirrors its event stream.
///
/// Real providers are observed through a log they own, and the chat transcript
/// reads normalized events back from that log alone. The mock provider writes
/// only to the PTY, so without a log of its own its tool calls could never
/// reach the transcript and the chat surface stayed untestable offline.
fn mock_transcript_log_path(session_id: &str) -> Option<std::path::PathBuf> {
    // Reuses the conversations directory's own safety check on the id rather
    // than joining an unvalidated path component under the Wardian home.
    wardian_core::paths::agent_conversations_dir(session_id)
        .and_then(|dir| dir.parent().map(|agent_dir| agent_dir.to_path_buf()))
        .map(|dir| dir.join("mock-transcript.jsonl"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PiLogBaseline {
    path: std::path::PathBuf,
    cursor: PiLogCursor,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PiLogCursor {
    offset: u64,
    identity: Option<PiFileIdentity>,
    boundary_start: u64,
    boundary: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PiFileIdentity(std::sync::Arc<same_file::Handle>);

fn pi_file_identity(file: &std::fs::File) -> Option<PiFileIdentity> {
    same_file::Handle::from_file(file.try_clone().ok()?)
        .ok()
        .map(|identity| PiFileIdentity(std::sync::Arc::new(identity)))
}

fn pi_log_boundary(file: &mut std::fs::File, offset: u64) -> Option<(u64, Vec<u8>)> {
    const BOUNDARY_BYTES: u64 = 4096;
    let boundary_start = offset.saturating_sub(BOUNDARY_BYTES);
    let boundary_len = offset.saturating_sub(boundary_start);
    file.seek(std::io::SeekFrom::Start(boundary_start)).ok()?;
    let mut boundary = Vec::new();
    std::io::Read::by_ref(file)
        .take(boundary_len)
        .read_to_end(&mut boundary)
        .ok()?;
    (boundary.len() as u64 == boundary_len).then_some((boundary_start, boundary))
}

fn refresh_pi_log_boundary(file: &mut std::fs::File, cursor: &mut PiLogCursor) -> Option<()> {
    let (boundary_start, boundary) = pi_log_boundary(file, cursor.offset)?;
    cursor.boundary_start = boundary_start;
    cursor.boundary = boundary;
    Some(())
}

fn pi_log_baseline_for_path(path: std::path::PathBuf) -> Option<PiLogBaseline> {
    let mut file = std::fs::File::open(&path).ok()?;
    let metadata = file.metadata().ok()?;
    let mut cursor = PiLogCursor {
        offset: metadata.len(),
        identity: pi_file_identity(&file),
        ..Default::default()
    };
    refresh_pi_log_boundary(&mut file, &mut cursor)?;
    Some(PiLogBaseline { path, cursor })
}

fn open_pi_log_at_cursor(
    path: &std::path::Path,
    cursor: &mut PiLogCursor,
) -> Option<std::fs::File> {
    let mut file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let identity = pi_file_identity(&file);
    let identity_changed = cursor
        .identity
        .as_ref()
        .zip(identity.as_ref())
        .is_some_and(|(before, after)| before != after);
    let boundary_changed = if cursor.boundary.is_empty() {
        false
    } else {
        let boundary_end = cursor
            .boundary_start
            .saturating_add(cursor.boundary.len() as u64);
        if metadata.len() < boundary_end {
            true
        } else {
            file.seek(std::io::SeekFrom::Start(cursor.boundary_start))
                .ok()?;
            let mut current_boundary = vec![0; cursor.boundary.len()];
            file.read_exact(&mut current_boundary).ok()?;
            current_boundary != cursor.boundary
        }
    };
    let reset = identity_changed || boundary_changed || metadata.len() < cursor.offset;
    if reset {
        cursor.offset = 0;
        cursor.boundary_start = 0;
        cursor.boundary.clear();
    }
    cursor.identity = identity;
    file.seek(std::io::SeekFrom::Start(cursor.offset)).ok()?;
    Some(file)
}

fn antigravity_watcher_conversation(
    existing: Option<String>,
    workspace_before: Option<&str>,
    discover: impl FnOnce() -> Option<String>,
) -> (Option<String>, bool) {
    if existing.is_some() {
        return (existing, false);
    }

    let discovered = discover();
    let conversation_id = changed_workspace_conversation(workspace_before, discovered.as_deref());
    let capture_identity = conversation_id.is_some();
    (conversation_id, capture_identity)
}

#[derive(Default)]
struct OutputReadyEmitGate {
    last_emit_at: Option<std::time::Instant>,
    delayed_emit_scheduled: bool,
}

impl OutputReadyEmitGate {
    fn after_buffer_append(&mut self, now: std::time::Instant) -> OutputReadyEmitAction {
        let elapsed = self
            .last_emit_at
            .map(|last_emit_at| now.saturating_duration_since(last_emit_at));
        if elapsed.is_none_or(|elapsed| elapsed >= OUTPUT_READY_EMIT_MIN_INTERVAL) {
            self.last_emit_at = Some(now);
            self.delayed_emit_scheduled = false;
            return OutputReadyEmitAction::EmitNow;
        }

        if self.delayed_emit_scheduled {
            return OutputReadyEmitAction::Suppress;
        }

        self.delayed_emit_scheduled = true;
        OutputReadyEmitAction::ScheduleAfter(OUTPUT_READY_EMIT_MIN_INTERVAL - elapsed.unwrap())
    }

    fn finish_delayed_emit(&mut self, buffer_has_output: bool, now: std::time::Instant) -> bool {
        self.delayed_emit_scheduled = false;
        if !buffer_has_output {
            return false;
        }

        let elapsed = self
            .last_emit_at
            .map(|last_emit_at| now.saturating_duration_since(last_emit_at));
        if elapsed.is_none_or(|elapsed| elapsed >= OUTPUT_READY_EMIT_MIN_INTERVAL) {
            self.last_emit_at = Some(now);
            return true;
        }

        false
    }
}

#[derive(Debug, PartialEq, Eq)]
enum OutputReadyEmitAction {
    EmitNow,
    ScheduleAfter(std::time::Duration),
    Suppress,
}

#[derive(Default)]
struct AntigravityUserTurnReceiptTracker {
    initialized: bool,
    last_step_index: Option<u64>,
}

#[derive(Default)]
struct AntigravityTranscriptTracker {
    initialized: bool,
    observed_text: HashMap<(u64, &'static str), String>,
    latest_step_index: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AntigravityFileWatermark {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AntigravityDatabaseWatermark {
    database: AntigravityFileWatermark,
    wal: Option<AntigravityFileWatermark>,
}

fn antigravity_file_watermark(path: &std::path::Path) -> Option<AntigravityFileWatermark> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(AntigravityFileWatermark {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn antigravity_database_watermark(path: &std::path::Path) -> Option<AntigravityDatabaseWatermark> {
    let database = antigravity_file_watermark(path)?;
    let file_name = path.file_name()?.to_string_lossy();
    let wal = antigravity_file_watermark(&path.with_file_name(format!("{file_name}-wal")));
    Some(AntigravityDatabaseWatermark { database, wal })
}

fn startup_prompt_is_ready(
    provider: &str,
    startup_prompt_pending: bool,
    startup_screen: Option<&str>,
) -> bool {
    provider != "codex"
        && startup_prompt_pending
        && startup_screen.is_some_and(|output| {
            crate::control::provider_output_has_startup_ready_prompt(provider, output)
        })
}

fn claude_trust_flow_blocks_readiness(trust_state: u8) -> bool {
    matches!(
        trust_state,
        CLAUDE_TRUST_CONFIRMATION_PENDING | CLAUDE_TRUST_CONFIRMATION_FAILED
    )
}

fn claude_trust_reader_should_mark_action_needed(trust_state: u8, assigned_prompt: bool) -> bool {
    assigned_prompt && !claude_trust_flow_blocks_readiness(trust_state)
}

fn claude_assigned_trust_prompt_for_reader(
    provider: &str,
    auto_confirm: bool,
    display_path: Option<&str>,
    startup_screen: Option<&str>,
) -> bool {
    let (Some(display_path), Some(startup_screen)) = (display_path, startup_screen) else {
        return false;
    };
    provider == "claude"
        && auto_confirm
        && claude_trust_screen_displays_workspace(startup_screen, display_path)
}

#[derive(Default)]
struct ClaudeTrustActionIntent {
    revision: Option<u64>,
    invalidated: bool,
}

fn claude_trust_action_intent_is_current<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    revision: u64,
) -> bool {
    let state = app.state::<AppState>();
    current_status
        .lock()
        .is_ok_and(|status| status.eq_ignore_ascii_case("Action Needed"))
        && state.status_intent_revision(session_id, current_status) == revision
        && state
            .status_intent_status(session_id, current_status)
            .is_some_and(|intent| intent.eq_ignore_ascii_case("Action Needed"))
}

impl ClaudeTrustActionIntent {
    fn observe_assigned_paint<R: tauri::Runtime>(
        &mut self,
        app: &AppHandle<R>,
        session_id: &str,
        current_status: &std::sync::Arc<std::sync::Mutex<String>>,
        assigned_prompt: bool,
    ) -> Option<u64> {
        if !assigned_prompt || self.invalidated {
            return None;
        }
        if let Some(revision) = self.revision {
            if claude_trust_action_intent_is_current(app, session_id, current_status, revision) {
                return Some(revision);
            }
            self.revision = None;
            self.invalidated = true;
            return None;
        }

        let Some(revision) = crate::manager::set_agent_status_and_get_intent(
            app,
            session_id,
            current_status,
            "Action Needed",
        ) else {
            self.invalidated = true;
            return None;
        };
        if !claude_trust_action_intent_is_current(app, session_id, current_status, revision) {
            self.invalidated = true;
            return None;
        }
        self.revision = Some(revision);
        Some(revision)
    }
}

fn startup_prompt_ready_for_reader(
    provider: &str,
    startup_prompt_pending: bool,
    trust_state: u8,
    startup_screen: Option<&str>,
) -> bool {
    !claude_trust_flow_blocks_readiness(trust_state)
        && startup_prompt_is_ready(provider, startup_prompt_pending, startup_screen)
}

/// How many times a reader re-resolves a screen it could not read, and how long
/// it waits between attempts. Bounded so an unreadable OpenCode screen cannot hold a
/// task open indefinitely, and slow enough that a provider still painting gets
/// several chances to settle.
const STARTUP_READINESS_RECHECK_ATTEMPTS: usize = 10;
const STARTUP_READINESS_RECHECK_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(500);

/// Whether the reader must re-resolve its startup screen later.
///
/// The reader only evaluates readiness when a chunk arrives. When the current
/// screen cannot be resolved on the chunk that carried the ready prompt, that
/// evaluation is lost, and a provider now sitting at its composer emits nothing
/// further to trigger another. Startup then stays pending for the life of the
/// session. This recheck is limited to OpenCode; other providers have distinct
/// trust and attachment gates that this path does not own.
fn startup_readiness_needs_recheck(
    provider: &str,
    startup_prompt_pending: bool,
    screen_resolved: bool,
) -> bool {
    startup_prompt_pending && !screen_resolved && provider == "opencode"
}

/// Re-evaluate the current OpenCode screen after a chunk's snapshot failed.
/// The runtime identity and normal composer predicate remain mandatory on
/// every attempt; elapsed time alone cannot establish readiness.
async fn wait_for_opencode_startup_screen(
    broker: &crate::state::terminal_session::TerminalSessionBroker,
    session_id: &str,
    runtime_generation: u64,
    attempts: usize,
    interval: std::time::Duration,
) -> bool {
    for _ in 0..attempts {
        tokio::time::sleep(interval).await;
        let ready = broker
            .snapshot(session_id)
            .await
            .ok()
            .filter(|snapshot| snapshot.runtime_generation == runtime_generation)
            .is_some_and(|snapshot| {
                crate::control::provider_output_has_startup_ready_prompt(
                    "opencode",
                    &snapshot.visible_grid,
                )
            });
        if ready {
            return true;
        }
    }
    false
}

/// Release the reader's startup-only title gate after its async recheck
/// successfully published readiness.
fn finish_startup_pending_after_recheck(
    startup_prompt_pending: &mut bool,
    recheck_published: &std::sync::atomic::AtomicBool,
) {
    if recheck_published.load(std::sync::atomic::Ordering::Acquire) {
        *startup_prompt_pending = false;
    }
}

fn finish_claude_trust_readiness(
    trust_state: &std::sync::atomic::AtomicU8,
    readiness_claimed: &std::sync::atomic::AtomicBool,
    wake_queued_delivery: impl FnOnce(),
) -> bool {
    if !readiness_claimed.load(std::sync::atomic::Ordering::Acquire)
        || trust_state
            .compare_exchange(
                CLAUDE_TRUST_CONFIRMATION_PENDING,
                CLAUDE_TRUST_CONFIRMATION_CONFIRMED,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
    {
        return false;
    }
    wake_queued_delivery();
    true
}

fn claim_startup_readiness(claimed: &std::sync::atomic::AtomicBool) -> bool {
    claimed
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_ok()
}

/// A rejected delayed publication leaves the startup claim available for the
/// reader or another current-runtime observation.
fn finish_startup_readiness_claim(claimed: &std::sync::atomic::AtomicBool, published: bool) {
    if !published {
        claimed.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// A ready chunk may arrive while another startup publisher owns the claim.
/// Recheck the current screen after that publisher finishes, including after
/// a rejected publication, so the last chunk is not the only chance to ready.
async fn retry_startup_readiness<Check, CheckFuture, Publish, PublishFuture>(
    claimed: &std::sync::atomic::AtomicBool,
    attempts: usize,
    mut check_ready: Check,
    mut publish: Publish,
) -> bool
where
    Check: FnMut() -> CheckFuture,
    CheckFuture: std::future::Future<Output = bool>,
    Publish: FnMut() -> PublishFuture,
    PublishFuture: std::future::Future<Output = bool>,
{
    let mut remaining = attempts;
    let mut rechecks_after_handoff = 2;
    while remaining > 0 {
        remaining -= 1;
        if !check_ready().await {
            continue;
        }
        if !claim_startup_readiness(claimed) {
            if rechecks_after_handoff > 0 {
                rechecks_after_handoff -= 1;
                remaining = attempts;
            }
            continue;
        }
        let published = publish().await;
        finish_startup_readiness_claim(claimed, published);
        if published {
            return true;
        }
        if rechecks_after_handoff > 0 {
            rechecks_after_handoff -= 1;
            remaining = attempts;
        }
    }
    false
}

impl AntigravityTranscriptTracker {
    fn minimum_step_index(&self) -> Option<u64> {
        self.latest_step_index
            .map(|index| index.saturating_sub(ANTIGRAVITY_TRANSCRIPT_OVERLAP_STEPS))
    }

    /// Projects provider-authored SQLite messages once. Restored agents first
    /// position at existing history, while fresh agents expose messages already
    /// present when Wardian discovers the provider-owned conversation.
    fn observe(
        &mut self,
        messages: &[AntigravityConversationMessage],
        skip_existing: bool,
    ) -> Vec<WatchTranscriptMessage> {
        let positioning_restored_history = !self.initialized && skip_existing;
        let mut projected = Vec::new();

        for message in messages {
            self.latest_step_index = Some(
                self.latest_step_index
                    .map_or(message.step_index, |current| {
                        current.max(message.step_index)
                    }),
            );
            let role = match message.role {
                AgentChatRole::User => "user",
                AgentChatRole::Assistant => "assistant",
                AgentChatRole::System => "system",
                AgentChatRole::Tool => "tool",
            };
            let key = (message.step_index, role);
            let changed = self.observed_text.get(&key) != Some(&message.text);
            self.observed_text.insert(key, message.text.clone());
            if changed && !positioning_restored_history {
                projected.push(WatchTranscriptMessage {
                    role: role.to_string(),
                    text: message.text.clone(),
                    provider: "antigravity".to_string(),
                    turn_id: None,
                    source: Some("antigravity_sqlite".to_string()),
                    provider_provenance: None,
                });
            }
        }

        if let Some(minimum_step_index) = self.minimum_step_index() {
            self.observed_text
                .retain(|(step_index, _), _| *step_index >= minimum_step_index);
        }
        self.initialized = true;
        projected
    }
}

fn should_auto_confirm_antigravity_workspace_trust(
    provider_name: &str,
    enabled: bool,
    already_confirmed: bool,
    output: &str,
) -> bool {
    let output = output.to_ascii_lowercase();
    provider_name == "antigravity"
        && enabled
        && !already_confirmed
        && output.contains("do you trust the contents of this project?")
        && output.contains("requires permission to read, edit, and execute files here")
}

fn should_auto_confirm_claude_bypass_permissions(
    provider_name: &str,
    enabled: bool,
    already_confirmed: bool,
    output: &str,
) -> bool {
    provider_name == "claude"
        && enabled
        && !already_confirmed
        && claude_output_has_bypass_permissions_consent_prompt(output)
}

fn claude_trust_display_path_for_assigned_workspace(
    provider_name: &str,
    configured_workspace: &str,
    assigned_workspace: &std::path::Path,
    launch_cwd: &std::path::Path,
) -> Option<String> {
    if provider_name != "claude" || configured_workspace.trim().is_empty() {
        return None;
    }

    let configured = std::path::Path::new(configured_workspace)
        .canonicalize()
        .ok()?;
    let assigned = assigned_workspace.canonicalize().ok()?;
    let launched = launch_cwd.canonicalize().ok()?;
    (assigned.is_dir() && configured == assigned && assigned == launched)
        .then(|| launch_cwd.to_string_lossy().into_owned())
}

fn normalized_claude_trust_path(path: &str) -> String {
    let path = path
        .trim()
        .trim_matches(|character| matches!(character, '"' | '\'' | '`'));
    #[cfg(windows)]
    {
        let normalized = path
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if normalized.ends_with(':') {
            format!("{normalized}\\")
        } else {
            normalized
        }
    }
    #[cfg(not(windows))]
    {
        let normalized = path.trim_end_matches('/');
        if normalized.is_empty() && path.starts_with('/') {
            "/".to_string()
        } else {
            normalized.to_string()
        }
    }
}

fn claude_trust_screen_row_text(line: &str) -> &str {
    line.trim_matches(|character: char| {
        character.is_whitespace() || matches!(character, '│' | '┃' | '|')
    })
}

fn claude_trust_screen_displays_workspace(output: &str, display_path: &str) -> bool {
    // visible_grid comes from vt100::Screen::contents(), which joins rows
    // flagged as soft-wrapped. Keep explicit newlines as hard boundaries;
    // only a standalone label may consume its path row with at most one blank
    // row between them. Never join partial text across hard row boundaries.
    let expected = normalized_claude_trust_path(display_path);
    let cleaned = crate::utils::strip_ansi_controls(output);
    let lines = cleaned.lines().collect::<Vec<_>>();
    let Some(question) = lines.iter().enumerate().position(|(index, _)| {
        crate::control::startup_readiness::claude_workspace_trust_question_span(&lines, index)
            .is_some()
    }) else {
        return false;
    };
    lines.iter().enumerate().any(|(index, line)| {
        if index >= question {
            return false;
        }
        let line = claude_trust_screen_row_text(line)
            .trim_matches(|character| matches!(character, '"' | '\'' | '`'));
        let Some(path) = line.strip_prefix("Accessing workspace:") else {
            return false;
        };
        let path_row = |line: &str| {
            normalized_claude_trust_path(claude_trust_screen_row_text(line)) == expected
        };
        let path_index = if path_row(path) {
            Some(index)
        } else if path.trim().is_empty() {
            if lines.get(index + 1).is_some_and(|line| path_row(line)) {
                Some(index + 1)
            } else if lines
                .get(index + 1)
                .is_some_and(|line| claude_trust_screen_row_text(line).is_empty())
                && lines.get(index + 2).is_some_and(|line| path_row(line))
            {
                Some(index + 2)
            } else {
                None
            }
        } else {
            None
        };
        let Some(path_index) = path_index else {
            return false;
        };
        path_index < question
            && question - path_index <= 2
            && lines[path_index + 1..question]
                .iter()
                .all(|line| claude_trust_screen_row_text(line).is_empty())
    })
}

fn claude_trust_snapshots_are_stable(
    before: &TerminalSnapshot,
    after: &TerminalSnapshot,
    runtime_generation: u64,
    display_path: &str,
    selection: (bool, bool),
) -> bool {
    before.runtime_generation == runtime_generation
        && after.runtime_generation == runtime_generation
        && before.sequence_barrier == after.sequence_barrier
        && before.visible_grid == after.visible_grid
        && [before, after].into_iter().all(|snapshot| {
            claude_trust_screen_displays_workspace(&snapshot.visible_grid, display_path)
                && crate::control::startup_readiness::claude_workspace_trust_prompt_selection(
                    &snapshot.visible_grid,
                ) == Some(selection)
        })
}

fn claude_startup_ready_snapshots_are_stable(
    before: &TerminalSnapshot,
    after: &TerminalSnapshot,
    runtime_generation: u64,
) -> bool {
    before.runtime_generation == runtime_generation
        && after.runtime_generation == runtime_generation
        && before.sequence_barrier == after.sequence_barrier
        && before.visible_grid == after.visible_grid
        && [before, after].into_iter().all(|snapshot| {
            crate::control::provider_output_has_startup_ready_prompt(
                "claude",
                &snapshot.visible_grid,
            )
        })
}

fn claude_assigned_trust_menu_is_current(output: &str, display_path: &str) -> bool {
    claude_trust_screen_displays_workspace(output, display_path)
        && crate::control::startup_readiness::claude_workspace_trust_prompt_selection(output)
            .is_some()
}

#[derive(Clone, Copy)]
struct ClaudeTrustSelectionWait {
    selection: (bool, bool),
    wait_for_selection: bool,
    settle_interval: std::time::Duration,
    expected_input_sequence: Option<u64>,
}

async fn wait_for_claude_trust_selection(
    terminal_sessions: &crate::state::terminal_session::TerminalSessionBroker,
    session_id: &str,
    runtime_generation: u64,
    display_path: &str,
    wait: ClaudeTrustSelectionWait,
) -> Result<crate::state::terminal_session::TerminalReadinessObservation, String> {
    let deadline = tokio::time::Instant::now() + CLAUDE_TRUST_SELECTION_TIMEOUT;
    loop {
        let before = tokio::time::timeout_at(
            deadline,
            terminal_sessions.readiness_observation(session_id),
        )
        .await
        .map_err(|_| "Claude trust screen timed out".to_string())?
        .map_err(|error| format!("Claude trust screen unavailable: {error}"))?;
        if wait
            .expected_input_sequence
            .is_some_and(|expected| before.input_sequence != expected)
        {
            return Err("opposing terminal input arrived during Claude trust confirmation".into());
        }
        let before_snapshot = &before.snapshot;
        if before_snapshot.runtime_generation != runtime_generation {
            return Err("Claude trust runtime generation changed".to_string());
        }
        if !claude_trust_screen_displays_workspace(&before_snapshot.visible_grid, display_path) {
            return Err("Claude trust prompt or assigned workspace changed".to_string());
        }

        let observed = crate::control::startup_readiness::claude_workspace_trust_prompt_selection(
            &before_snapshot.visible_grid,
        );
        if observed != Some(wait.selection) {
            if !wait.wait_for_selection {
                return Err("Claude trust selection changed before it settled".to_string());
            }
            tokio::time::timeout_at(
                deadline,
                tokio::time::sleep(CLAUDE_TRUST_SELECTION_POLL_INTERVAL),
            )
            .await
            .map_err(|_| "Claude trust selection timed out".to_string())?;
            continue;
        }

        tokio::time::timeout_at(deadline, tokio::time::sleep(wait.settle_interval))
            .await
            .map_err(|_| "Claude trust screen did not settle".to_string())?;
        let after = tokio::time::timeout_at(
            deadline,
            terminal_sessions.readiness_observation(session_id),
        )
        .await
        .map_err(|_| "Claude trust screen timed out".to_string())?
        .map_err(|error| format!("Claude trust screen unavailable: {error}"))?;
        if wait
            .expected_input_sequence
            .is_some_and(|expected| after.input_sequence != expected)
        {
            return Err("opposing terminal input arrived during Claude trust confirmation".into());
        }
        let after_snapshot = &after.snapshot;
        if after_snapshot.runtime_generation != runtime_generation {
            return Err("Claude trust runtime generation changed".to_string());
        }
        if !claude_trust_screen_displays_workspace(&after_snapshot.visible_grid, display_path) {
            return Err("Claude trust prompt or assigned workspace changed".to_string());
        }
        if crate::control::startup_readiness::claude_workspace_trust_prompt_selection(
            &after_snapshot.visible_grid,
        ) != Some(wait.selection)
        {
            return Err("Claude trust selection changed while settling".to_string());
        }
        if claude_trust_snapshots_are_stable(
            before_snapshot,
            after_snapshot,
            runtime_generation,
            display_path,
            wait.selection,
        ) && before.input_sequence == after.input_sequence
        {
            return Ok(after);
        }
    }
}

async fn send_claude_trust_key(
    terminal_sessions: std::sync::Arc<crate::state::terminal_session::TerminalSessionBroker>,
    expected: crate::state::terminal_session::TerminalReadinessObservation,
    key: &'static [u8],
    owner_is_current: &std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<crate::state::terminal_session::TerminalReadinessObservation, String> {
    if !owner_is_current() {
        return Err("Claude trust status intent changed before input".to_string());
    }
    let owner_is_current = owner_is_current.clone();
    terminal_sessions
        .send_privileged_input_if_readiness_current(
            expected,
            key.to_vec(),
            Box::new(move || owner_is_current()),
        )
        .await
        .map_err(|error| format!("Claude trust input rejected: {error}"))
}

async fn wait_for_claude_startup_ready_prompt(
    terminal_sessions: &crate::state::terminal_session::TerminalSessionBroker,
    session_id: &str,
    runtime_generation: u64,
    display_path: &str,
    expected_input_sequence: u64,
) -> Result<crate::state::terminal_session::TerminalReadinessObservation, String> {
    wait_for_claude_startup_ready_prompt_with_timing(
        terminal_sessions,
        session_id,
        runtime_generation,
        display_path,
        ClaudeStartupReadyPromptTiming {
            timeout: CLAUDE_TRUST_SELECTION_TIMEOUT,
            settle_interval: CLAUDE_TRUST_SELECTION_SETTLE_INTERVAL,
            poll_interval: CLAUDE_TRUST_SELECTION_POLL_INTERVAL,
            expected_input_sequence: Some(expected_input_sequence),
        },
    )
    .await
}

#[derive(Clone, Copy)]
struct ClaudeStartupReadyPromptTiming {
    timeout: std::time::Duration,
    settle_interval: std::time::Duration,
    poll_interval: std::time::Duration,
    expected_input_sequence: Option<u64>,
}

async fn wait_for_claude_startup_ready_prompt_with_timing(
    terminal_sessions: &crate::state::terminal_session::TerminalSessionBroker,
    session_id: &str,
    runtime_generation: u64,
    display_path: &str,
    timing: ClaudeStartupReadyPromptTiming,
) -> Result<crate::state::terminal_session::TerminalReadinessObservation, String> {
    let deadline = tokio::time::Instant::now() + timing.timeout;
    loop {
        let before = tokio::time::timeout_at(
            deadline,
            terminal_sessions.readiness_observation(session_id),
        )
        .await
        .map_err(|_| "Claude ready prompt timed out after trust confirmation".to_string())?
        .map_err(|error| format!("Claude ready screen unavailable: {error}"))?;
        if timing
            .expected_input_sequence
            .is_some_and(|expected| before.input_sequence != expected)
        {
            return Err("opposing terminal input arrived after Claude trust confirmation".into());
        }
        let before_snapshot = &before.snapshot;
        if before_snapshot.runtime_generation != runtime_generation {
            return Err("Claude trust runtime generation changed after confirmation".to_string());
        }
        if crate::control::provider_output_has_startup_ready_prompt(
            "claude",
            &before_snapshot.visible_grid,
        ) {
            tokio::time::timeout_at(deadline, tokio::time::sleep(timing.settle_interval))
                .await
                .map_err(|_| {
                    "Claude ready prompt did not settle after trust confirmation".to_string()
                })?;
            let after = tokio::time::timeout_at(
                deadline,
                terminal_sessions.readiness_observation(session_id),
            )
            .await
            .map_err(|_| "Claude ready prompt timed out after trust confirmation".to_string())?
            .map_err(|error| format!("Claude ready screen unavailable: {error}"))?;
            if timing
                .expected_input_sequence
                .is_some_and(|expected| after.input_sequence != expected)
            {
                return Err(
                    "opposing terminal input arrived after Claude trust confirmation".into(),
                );
            }
            let after_snapshot = &after.snapshot;
            if after_snapshot.runtime_generation != runtime_generation {
                return Err(
                    "Claude trust runtime generation changed after confirmation".to_string()
                );
            }
            if before.input_sequence == after.input_sequence
                && claude_startup_ready_snapshots_are_stable(
                    before_snapshot,
                    after_snapshot,
                    runtime_generation,
                )
            {
                return Ok(after);
            }
        } else if crate::control::provider_output_requires_startup_action(
            "claude",
            &before_snapshot.visible_grid,
        ) && !claude_assigned_trust_menu_is_current(
            &before_snapshot.visible_grid,
            display_path,
        ) {
            return Err("Claude displayed another startup action after trust confirmation".into());
        }
        tokio::time::timeout_at(deadline, tokio::time::sleep(timing.poll_interval))
            .await
            .map_err(|_| "Claude ready prompt timed out after trust confirmation".to_string())?;
    }
}

async fn confirm_claude_workspace_trust(
    terminal_sessions: std::sync::Arc<crate::state::terminal_session::TerminalSessionBroker>,
    session_id: String,
    runtime_generation: u64,
    display_path: String,
    owner_is_current: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<crate::state::terminal_session::TerminalReadinessObservation, String> {
    let no_selection = wait_for_claude_trust_selection(
        &terminal_sessions,
        &session_id,
        runtime_generation,
        &display_path,
        ClaudeTrustSelectionWait {
            selection: (true, false),
            wait_for_selection: false,
            settle_interval: CLAUDE_TRUST_PROMPT_SETTLE_INTERVAL,
            expected_input_sequence: None,
        },
    )
    .await?;
    let selected_yes = send_claude_trust_key(
        terminal_sessions.clone(),
        no_selection,
        b"\x1b[B",
        &owner_is_current,
    )
    .await?;
    let selected_yes = wait_for_claude_trust_selection(
        &terminal_sessions,
        &session_id,
        runtime_generation,
        &display_path,
        ClaudeTrustSelectionWait {
            selection: (false, true),
            wait_for_selection: true,
            settle_interval: CLAUDE_TRUST_SELECTION_SETTLE_INTERVAL,
            expected_input_sequence: Some(selected_yes.input_sequence),
        },
    )
    .await?;
    let after_enter = send_claude_trust_key(
        terminal_sessions.clone(),
        selected_yes,
        b"\r",
        &owner_is_current,
    )
    .await?;
    wait_for_claude_startup_ready_prompt(
        &terminal_sessions,
        &session_id,
        runtime_generation,
        &display_path,
        after_enter.input_sequence,
    )
    .await
}

struct ClaudeTrustReadinessHandoff {
    app: AppHandle,
    session_id: String,
    observation: crate::control::startup_readiness::ProviderStartupObservation,
    trust_state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    readiness_claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_memory_injection: std::sync::Arc<std::sync::Mutex<Option<PendingMemoryInjection>>>,
    startup_readiness_wake: std::sync::Arc<StartupReadinessLeaseWake>,
    ready_snapshot: crate::state::terminal_session::TerminalReadinessObservation,
}

async fn publish_claude_trust_readiness(
    handoff: ClaudeTrustReadinessHandoff,
) -> Result<(), String> {
    let ClaudeTrustReadinessHandoff {
        app,
        session_id,
        observation,
        trust_state,
        readiness_claimed,
        pending_memory_injection,
        startup_readiness_wake,
        ready_snapshot,
    } = handoff;
    if !claim_startup_readiness(&readiness_claimed) {
        return Err("Claude startup readiness was already claimed".to_string());
    }

    let state = app.state::<AppState>();
    let owner_trust_state = trust_state.clone();
    let owner_readiness_claimed = readiness_claimed.clone();
    let owner_can_commit: std::sync::Arc<dyn Fn() -> bool + Send + Sync> =
        std::sync::Arc::new(move || {
            owner_readiness_claimed.load(std::sync::atomic::Ordering::Acquire)
                && owner_trust_state.load(std::sync::atomic::Ordering::Acquire)
                    == CLAUDE_TRUST_CONFIRMATION_PENDING
        });
    let committed_app = app.clone();
    let committed_session_id = session_id.clone();
    let committed_status = observation.current_status.clone();
    let committed_runtime_generation = observation.runtime_generation;
    let committed_trust_state = trust_state.clone();
    let committed_readiness_claimed = readiness_claimed.clone();
    let committed_memory_injection = pending_memory_injection.clone();
    let committed_wake = startup_readiness_wake.clone();
    let on_committed: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
        if let Ok(mut pending) = committed_memory_injection.lock() {
            record_pending_memory_injection(&mut pending, &committed_session_id, "claude");
        }
        let finalized = finish_claude_trust_readiness(
            &committed_trust_state,
            &committed_readiness_claimed,
            || {},
        );
        debug_assert!(finalized);
        committed_wake
            .published
            .store(true, std::sync::atomic::Ordering::Release);

        let app = committed_app.clone();
        let session_id = committed_session_id.clone();
        let status = committed_status.clone();
        let runtime_generation = committed_runtime_generation;
        let wake = committed_wake.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            wake_after_startup_lease_release(
                state.inner(),
                &session_id,
                &status,
                runtime_generation,
                &wake,
            )
            .await;
        });
    });
    if let Err(reason) =
        crate::control::startup_readiness::publish_startup_readiness_from_action_needed(
            &app,
            state.inner(),
            &session_id,
            &observation,
            ready_snapshot,
            owner_can_commit,
            on_committed,
        )
        .await
    {
        readiness_claimed.store(false, std::sync::atomic::Ordering::Release);
        return Err(format!(
            "Claude startup readiness rejected: {}",
            reason.diagnostic_code()
        ));
    }
    Ok(())
}

impl AntigravityUserTurnReceiptTracker {
    /// Positions restored agents at their existing history while allowing a
    /// fresh conversation to acknowledge a user step already present by the
    /// time the watcher first observes the database.
    fn observe(&mut self, latest_step_index: Option<u64>, skip_existing: bool) -> bool {
        if !self.initialized {
            self.initialized = true;
            if skip_existing {
                self.last_step_index = latest_step_index;
                return false;
            }
        }

        let Some(latest_step_index) = latest_step_index else {
            return false;
        };
        if self
            .last_step_index
            .is_some_and(|last_step_index| latest_step_index < last_step_index)
        {
            self.last_step_index = Some(latest_step_index);
            return false;
        }
        if self
            .last_step_index
            .is_some_and(|last_step_index| latest_step_index == last_step_index)
        {
            return false;
        }

        self.last_step_index = Some(latest_step_index);
        true
    }
}

fn codex_cleared_provider_sessions(config: &AgentConfig) -> Vec<String> {
    config.codex_config().cleared_provider_sessions
}

#[cfg(target_os = "macos")]
use super::macos_extended_path;
#[cfg(windows)]
use super::{app_process_supervisor_active, assign_pid_to_job, create_kill_on_close_job};

pub(super) fn capture_init_timestamp(
    event: &AgentEvent,
    init_timestamp: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
) {
    let AgentEvent::Init { timestamp, .. } = event else {
        return;
    };
    let Some(timestamp) = timestamp else {
        return;
    };
    if let Ok(mut current) = init_timestamp.lock() {
        if current.is_none() {
            *current = Some(timestamp.clone());
        }
    }
}

pub(super) fn handle_provider_init_event(
    provider: &str,
    event: &AgentEvent,
    config: &std::sync::Arc<std::sync::Mutex<AgentConfig>>,
    init_timestamp: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
) -> Result<ProviderIdentityOutcome, String> {
    let AgentEvent::Init { session_id, .. } = event else {
        return Err(format!(
            "{provider} identity validation requires an initialization event"
        ));
    };

    let outcome = {
        let mut config = config
            .lock()
            .map_err(|_| format!("{provider} session configuration is unavailable"))?;
        if matches!(provider, "codex" | "opencode" | "antigravity")
            && config
                .resume_session
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
        {
            return Err(format!(
                "{provider} initialization has no pre-bound provider identity"
            ));
        }
        apply_provider_identity(provider, &mut config, session_id)?
    };
    capture_init_timestamp(event, init_timestamp);
    Ok(outcome)
}

fn mock_init_confirms_bootstrap(
    provider: &str,
    outcome: ProviderIdentityOutcome,
    event: &AgentEvent,
    expected_session: Option<&str>,
) -> bool {
    provider == "mock"
        && outcome == ProviderIdentityOutcome::Confirmed
        && matches!(event, AgentEvent::Init { session_id, .. } if expected_session == Some(session_id.trim()))
}

fn handle_provider_init_with_spawn_lease(
    provider: &str,
    event: &AgentEvent,
    config: &std::sync::Arc<std::sync::Mutex<AgentConfig>>,
    init_timestamp: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
    bootstrap_complete: &std::sync::atomic::AtomicBool,
) -> Result<ProviderIdentityOutcome, String> {
    let outcome = handle_provider_init_event(provider, event, config, init_timestamp)?;
    // Mock has no later prompt/readiness signal. Its validated, caller-owned
    // Init is the authoritative bootstrap boundary for this exact spawn.
    let confirmed = {
        let config = config
            .lock()
            .map_err(|_| format!("{provider} session configuration is unavailable"))?;
        mock_init_confirms_bootstrap(
            provider,
            outcome,
            event,
            expected_caller_owned_identity(&config),
        )
    };
    if confirmed {
        bootstrap_complete.store(true, std::sync::atomic::Ordering::Release);
    }
    Ok(outcome)
}

fn codex_status_log_session(config: &AgentConfig) -> Option<String> {
    let cleared_provider_sessions = codex_cleared_provider_sessions(config);
    let candidate = config
        .resume_session
        .clone()
        .filter(|value| !value.trim().is_empty())?;

    if codex_provider_session_is_excluded(&candidate, &cleared_provider_sessions) {
        return None;
    }
    Some(candidate)
}

fn claude_status_log_session(config: &AgentConfig) -> String {
    config
        .resume_session
        .as_deref()
        .or(config.fresh_provider_session_id.as_deref())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(config.session_id.as_str())
        .to_string()
}

fn provider_spawn_session_identity(config: &AgentConfig) -> &str {
    config
        .resume_session
        .as_deref()
        .filter(|session| !session.trim().is_empty())
        .or_else(|| {
            config
                .fresh_provider_session_id
                .as_deref()
                .filter(|session| !session.trim().is_empty())
        })
        .unwrap_or_default()
        .trim()
}

fn acquire_provider_spawn_lease_for_startup(
    config: &AgentConfig,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    acquire_provider_spawn_lease_with_candidate_check_at_typed(
        config,
        chrono::Utc::now(),
        None,
        check_provider_spawn_candidates,
    )
}

fn acquire_provider_spawn_lease_for_restore(
    config: &AgentConfig,
    expected_clear: Option<&wardian_core::conversation_lease::ConversationLease>,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    acquire_provider_spawn_lease_for_restore_at_typed(
        config,
        chrono::Utc::now(),
        expected_clear,
        crate::utils::process::process_is_definitely_gone,
        check_provider_spawn_candidates,
    )
}

fn acquire_provider_spawn_lease_with_candidate_check_at_typed(
    config: &AgentConfig,
    now: chrono::DateTime<chrono::Utc>,
    expected_clear: Option<&wardian_core::conversation_lease::ConversationLease>,
    check_candidates: impl FnOnce(&AgentConfig) -> Result<(), String>,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    acquire_provider_spawn_lease_at_typed(
        config,
        now,
        expected_clear,
        false,
        |_| false,
        check_candidates,
    )
}

fn acquire_provider_spawn_lease_for_restore_at_typed(
    config: &AgentConfig,
    now: chrono::DateTime<chrono::Utc>,
    expected_clear: Option<&wardian_core::conversation_lease::ConversationLease>,
    process_is_gone: impl FnMut(u32) -> bool,
    check_candidates: impl FnOnce(&AgentConfig) -> Result<(), String>,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    acquire_provider_spawn_lease_at_typed(
        config,
        now,
        expected_clear,
        true,
        process_is_gone,
        check_candidates,
    )
}

fn acquire_provider_spawn_lease_at_typed(
    config: &AgentConfig,
    now: chrono::DateTime<chrono::Utc>,
    expected_clear: Option<&wardian_core::conversation_lease::ConversationLease>,
    reclaim_dead_owner: bool,
    process_is_gone: impl FnMut(u32) -> bool,
    check_candidates: impl FnOnce(&AgentConfig) -> Result<(), String>,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    let now_rfc3339 = now.to_rfc3339();
    let lease = wardian_core::conversation_lease::ConversationLease {
        agent_id: config.session_id.clone(),
        provider: config.provider.clone(),
        resume_session: provider_spawn_session_identity(config).to_string(),
        owner_kind: "provider_spawn".to_string(),
        owner_id: format!("{}:{}", std::process::id(), uuid::Uuid::new_v4()),
        acquisition_id: uuid::Uuid::new_v4().to_string(),
        owner_node_id: None,
        mode: "lifecycle_transition".to_string(),
        started_at: now_rfc3339.clone(),
        heartbeat_at: now_rfc3339.clone(),
        expires_at: (now + PROVIDER_SPAWN_LEASE_DURATION).to_rfc3339(),
    };

    let acquisition = if reclaim_dead_owner {
        wardian_core::conversation_lease::try_acquire_restore_lease(
            lease.clone(),
            &now_rfc3339,
            expected_clear,
            process_is_gone,
        )
    } else {
        match expected_clear {
            Some(expected) => {
                wardian_core::conversation_lease::try_acquire_lease_after_lifecycle_transition(
                    lease.clone(),
                    &now_rfc3339,
                    expected,
                )
            }
            None => {
                wardian_core::conversation_lease::try_acquire_lease(lease.clone(), &now_rfc3339)
            }
        }
    };
    match acquisition.map_err(|error| {
        StartupRestoreSpawnError::Other(format!(
            "provider startup was withheld because conversation ownership could not be verified: {error}"
        ))
    })? {
        wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Acquired => {
            let guard =
                wardian_core::conversation_lease::PersistedConversationLeaseGuard::new(&lease);
            check_candidates(config).map_err(StartupRestoreSpawnError::Other)?;
            Ok(guard)
        }
        wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Conflict(lease) => {
            Err(StartupRestoreSpawnError::ConversationConflict {
                message: format!(
                    "provider startup was withheld because conversation {} is leased by {} {} ({})",
                    config.session_id, lease.owner_kind, lease.owner_id, lease.mode
                ),
                lease,
            })
        }
    }
}

pub(crate) fn check_provider_spawn_candidates(config: &AgentConfig) -> Result<(), String> {
    let candidates = crate::utils::process::find_wardian_provider_process_candidates(
        &config.session_id,
        &config.provider,
        Some(std::process::id()),
    );
    if let Some(pid) = candidates.first() {
        return Err(format!(
            "provider startup was withheld because a matching provider process candidate already exists (PID {pid})"
        ));
    }
    Ok(())
}

fn validate_inherited_provider_spawn_lease_for_startup(
    config: &AgentConfig,
    guard: &wardian_core::conversation_lease::PersistedConversationLeaseGuard,
) -> Result<(), StartupRestoreSpawnError> {
    let now = chrono::Utc::now();
    let now_rfc3339 = now.to_rfc3339();
    if guard.owner().owner_kind == "provider_spawn" {
        match wardian_core::conversation_lease::validate_provider_spawn_lease_persisted(
            guard.owner(),
            &config.session_id,
            &config.provider,
            provider_spawn_session_identity(config),
            &now_rfc3339,
        )
        .map_err(StartupRestoreSpawnError::Other)?
        {
            wardian_core::conversation_lease::ProviderSpawnLeaseValidationOutcome::Valid => {}
            wardian_core::conversation_lease::ProviderSpawnLeaseValidationOutcome::Conflict(lease) => return Err(StartupRestoreSpawnError::ConversationConflict {
                message: format!(
                    "provider startup was withheld because saved conversation is leased by {} {} ({})",
                    lease.owner_kind, lease.owner_id, lease.mode
                ),
                lease,
            }),
            wardian_core::conversation_lease::ProviderSpawnLeaseValidationOutcome::NotActive => {
                return Err(StartupRestoreSpawnError::Other("provider startup was withheld because its exact provider-spawn lease is no longer active for this agent and provider".to_string()));
            }
        }
    } else {
        match wardian_core::conversation_lease::retarget_lifecycle_lease_persisted(
            guard.owner(),
            &config.session_id,
            &config.provider,
            provider_spawn_session_identity(config),
            &now_rfc3339,
            &(now + PROVIDER_SPAWN_LEASE_DURATION).to_rfc3339(),
        )
        .map_err(StartupRestoreSpawnError::Other)?
        {
            wardian_core::conversation_lease::ConversationLeaseRetargetOutcome::Retargeted => {}
            wardian_core::conversation_lease::ConversationLeaseRetargetOutcome::Conflict(lease) => return Err(StartupRestoreSpawnError::ConversationConflict {
                message: format!(
                    "provider startup was withheld because saved conversation is leased by {} {} ({})",
                    lease.owner_kind, lease.owner_id, lease.mode
                ),
                lease,
            }),
            wardian_core::conversation_lease::ConversationLeaseRetargetOutcome::NotActive => {
                return Err(StartupRestoreSpawnError::Other("provider startup was withheld because its exact lifecycle lease is no longer active for this agent and provider".to_string()));
            }
        }
    }
    check_provider_spawn_candidates(config).map_err(StartupRestoreSpawnError::Other)
}

pub(crate) fn provider_spawn_lease_for_startup(
    config: &AgentConfig,
    inherited_lease: Option<wardian_core::conversation_lease::PersistedConversationLeaseGuard>,
    reclaim_dead_provider_spawn_owner: bool,
) -> Result<
    wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    StartupRestoreSpawnError,
> {
    match inherited_lease {
        Some(lease) => {
            validate_inherited_provider_spawn_lease_for_startup(config, &lease)?;
            Ok(lease)
        }
        None if reclaim_dead_provider_spawn_owner => {
            acquire_provider_spawn_lease_for_restore(config, None)
        }
        None => acquire_provider_spawn_lease_for_startup(config),
    }
}

pub(crate) fn acquire_restore_retry_spawn_lease_for_startup(
    expected_saved_configs: &[AgentConfig],
    launch_config: &AgentConfig,
    expected_clear: Option<&wardian_core::conversation_lease::ConversationLease>,
) -> Result<
    Option<wardian_core::conversation_lease::PersistedConversationLeaseGuard>,
    StartupRestoreSpawnError,
> {
    let roster = wardian_core::agent_replacement::acquire_agent_roster_barrier(true)
        .map_err(|error| StartupRestoreSpawnError::Other(error.to_string()))?
        .ok_or_else(|| {
            StartupRestoreSpawnError::Other("Agent roster barrier is unavailable".to_string())
        })?;
    let home = super::get_wardian_home().ok_or_else(|| {
        StartupRestoreSpawnError::Other("Could not locate Wardian home".to_string())
    })?;
    let state_path = home.join("settings").join("state.json");
    let state_json = std::fs::read_to_string(state_path)
        .map_err(|error| StartupRestoreSpawnError::Other(error.to_string()))?;
    let saved_configs = serde_json::from_str::<Vec<AgentConfig>>(&state_json)
        .map_err(|error| StartupRestoreSpawnError::Other(error.to_string()))?;
    let Some(current_saved_config) = saved_configs
        .iter()
        .find(|config| config.session_id == launch_config.session_id)
    else {
        return Ok(None);
    };
    let saved_configs_match = expected_saved_configs.iter().any(|expected| {
        if expected.session_id != launch_config.session_id {
            return false;
        }
        match (
            serde_json::to_value(current_saved_config),
            serde_json::to_value(expected),
        ) {
            (Ok(current), Ok(expected)) => current == expected,
            _ => false,
        }
    });
    if current_saved_config.is_off || !saved_configs_match {
        return Ok(None);
    }

    if let Some(expected) = expected_clear {
        if !crate::startup_restore::matching_clear_restore_lease(current_saved_config, expected)
            || !crate::startup_restore::matching_clear_restore_lease(launch_config, expected)
            || roster
                .has_pending_replacement_for(&launch_config.session_id)
                .map_err(|error| StartupRestoreSpawnError::Other(error.to_string()))?
        {
            return Ok(None);
        }
    }

    acquire_provider_spawn_lease_for_restore_at_typed(
        launch_config,
        chrono::Utc::now(),
        expected_clear,
        crate::utils::process::process_is_definitely_gone,
        check_provider_spawn_candidates,
    )
    .map(Some)
}

/// Persist a successful delayed restore only while its saved configuration is
/// still one of the exact snapshots selected before the retry began.
pub(crate) fn persist_restore_retry_config_if_unchanged(
    expected_saved_configs: &[AgentConfig],
    restored_config: &AgentConfig,
) -> Result<bool, String> {
    let _roster = wardian_core::agent_replacement::acquire_agent_roster_barrier(true)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Agent roster barrier is unavailable".to_string())?;
    let home =
        super::get_wardian_home().ok_or_else(|| "Could not locate Wardian home".to_string())?;
    let state_path = home.join("settings").join("state.json");
    let state_json = std::fs::read_to_string(&state_path).map_err(|error| error.to_string())?;
    let mut saved_configs =
        serde_json::from_str::<Vec<AgentConfig>>(&state_json).map_err(|error| error.to_string())?;
    let Some(current_saved_config) = saved_configs
        .iter_mut()
        .find(|config| config.session_id == restored_config.session_id)
    else {
        return Ok(false);
    };
    let saved_configs_match = expected_saved_configs.iter().any(|expected| {
        if expected.session_id != restored_config.session_id {
            return false;
        }
        match (
            serde_json::to_value(&*current_saved_config),
            serde_json::to_value(expected),
        ) {
            (Ok(current), Ok(expected)) => current == expected,
            _ => false,
        }
    });
    if current_saved_config.is_off || !saved_configs_match {
        return Ok(false);
    }
    if matches!(
        (
            serde_json::to_value(&*current_saved_config),
            serde_json::to_value(restored_config),
        ),
        (Ok(current), Ok(restored)) if current == restored
    ) {
        return Ok(true);
    }

    *current_saved_config = restored_config.clone();
    super::try_save_state_snapshot_for_home(&home, &saved_configs)?;
    Ok(true)
}

pub(crate) async fn prepare_codex_owner_after_reservation<T, F, Fut>(
    config: &AgentConfig,
    inherited_lease: Option<wardian_core::conversation_lease::PersistedConversationLeaseGuard>,
    recovery_heartbeat: Option<&crate::commands::agent::LifecycleLeaseHeartbeat>,
    reclaim_dead_provider_spawn_owner: bool,
    prepare: F,
) -> Result<
    (
        wardian_core::conversation_lease::PersistedConversationLeaseGuard,
        T,
    ),
    StartupRestoreSpawnError,
>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    // Native owner preparation can start a provider writer before the PTY
    // exists. Reserve and scan first, then retain exclusion through any
    // cancellation or uncertain failure during owner preparation.
    let mut lease = if let Some(heartbeat) = recovery_heartbeat {
        let lease = inherited_lease
            .filter(|lease| lease.owner() == heartbeat.owner())
            .ok_or_else(|| {
                StartupRestoreSpawnError::Other("Codex recovery lease handoff changed".into())
            })?;
        heartbeat.ensure_codex_recovery_scope(
            "retarget Codex recovery",
            wardian_core::conversation_lease::CodexRecoveryLeaseScope::Attach {
                agent_id: &config.session_id,
                native_id: provider_spawn_session_identity(config),
            },
        )?;
        check_provider_spawn_candidates(config)?;
        lease
    } else {
        provider_spawn_lease_for_startup(
            config,
            inherited_lease,
            reclaim_dead_provider_spawn_owner,
        )?
    };
    lease.retain_on_drop();
    let owner = if recovery_heartbeat.is_some() {
        prepare().await
    } else {
        startup_lease::renew_while(lease.owner(), prepare(), startup_lease::renew).await
    }
    .map_err(StartupRestoreSpawnError::Other)?;
    Ok((lease, owner))
}

fn provider_spawn_lease_should_release(status: &str) -> bool {
    matches!(status, "Idle" | "Error" | "Off")
}

fn release_provider_spawn_lease_after_readiness<R: tauri::Runtime>(
    mut lease: wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    current_status: std::sync::Arc<std::sync::Mutex<String>>,
    session_id: String,
    bootstrap_complete: std::sync::Arc<std::sync::atomic::AtomicBool>,
    app: AppHandle<R>,
    runtime_generation: u64,
    mut gate: SpawnPublicationGate,
) -> tokio::task::JoinHandle<()> {
    if let Some(bridge) = gate.pi_bridge.take() {
        // The returned handle observes completion. Aborting that observer must
        // not drop the owned lease or cancel retained child cleanup.
        let worker = tokio::spawn(pi_startup::monitor(
            lease,
            pi_startup::PiStartupContext {
                status: current_status,
                session_id,
                bootstrap: bootstrap_complete,
                app,
                runtime_generation,
                gate,
                bridge,
            },
        ));
        return tokio::spawn(async move {
            let _ = worker.await;
        });
    }
    tokio::spawn(async move {
        let owner = lease.owner().clone();
        use wardian_core::conversation_lease::CodexRecoveryLeaseScope;
        let recovery_native = match (gate.recovery_heartbeat.take(), gate.recovery_handoff.take()) {
            (Some(heartbeat), Some(handoff)) => {
                let result = heartbeat.ensure_codex_recovery_scope(
                    "hand off Codex recovery",
                    CodexRecoveryLeaseScope::Exact {
                        agent_id: &session_id,
                        native_id: &handoff.native_id,
                    },
                );
                let accepted = result.is_ok();
                // The first watcher renewal above runs while the preparation
                // heartbeat still owns renewal. Only now may it stop.
                drop(heartbeat);
                let _ = handoff.result.send(result);
                if !accepted {
                    lease.retain_until_expiry();
                    return;
                }
                Some(handoff.native_id)
            }
            (None, None) => None,
            _ => {
                lease.retain_until_expiry();
                return;
            }
        };
        let mut last_renewal = tokio::time::Instant::now();
        loop {
            if gate
                .unpublished_failure
                .as_ref()
                .is_some_and(|failed| failed.load(std::sync::atomic::Ordering::Acquire))
                || gate.registration.as_ref().is_some_and(|state| {
                    state.state() == RegistrationPublicationState::FAILED
                        || state.recovery_cleaning_up()
                })
            {
                log_debug(&format!(
                    "[Wardian] Unpublished provider for {session_id} retains conversation exclusion until lease expiry"
                ));
                lease.retain_until_expiry();
                return;
            }
            let status = current_status
                .lock()
                .map(|status| status.clone())
                .unwrap_or_else(|_| "Error".to_string());
            let bootstrap_observed = bootstrap_complete.load(std::sync::atomic::Ordering::Acquire);
            let ready = provider_spawn_lease_should_release(&status) || bootstrap_observed;
            let readiness_committed = gate.startup_ready_wake.as_ref().is_none_or(|readiness| {
                readiness
                    .published
                    .load(std::sync::atomic::Ordering::Acquire)
            }) || matches!(status.as_str(), "Error" | "Off");
            let committed = gate.registration.as_ref().is_none_or(|state| {
                state.state() == RegistrationPublicationState::COMMITTED
                    && state.recovery_allows_release()
            });
            if ready && committed && readiness_committed {
                let state = app.state::<AppState>();
                let (published_generation, same_status_arc) = {
                    let agents = state.agents.lock().await;
                    let published = agents.get(&session_id);
                    (
                        published.and_then(|agent| agent.runtime_generation),
                        published.is_some_and(|agent| {
                            std::sync::Arc::ptr_eq(&agent.current_status, &current_status)
                        }),
                    )
                };
                let published = published_generation == Some(runtime_generation) && same_status_arc;
                if published {
                    match lease.release() {
                        Ok(()) => {
                            if let Some(readiness) = gate.startup_ready_wake.as_ref() {
                                readiness
                                    .lease_released
                                    .store(true, std::sync::atomic::Ordering::Release);
                                wake_after_startup_lease_release(
                                    &state,
                                    &session_id,
                                    &current_status,
                                    runtime_generation,
                                    readiness,
                                )
                                .await;
                            }
                        }
                        Err(error) => {
                            log_debug(&format!(
                                "[Wardian] Provider startup lease release failed for {session_id}: {error}"
                            ));
                        }
                    }
                    break;
                }
            }
            // No readiness wake: the input of a paused runtime is sealed.
            if committed
                && pause_handoff::pause_owns_runtime(
                    &app.state::<AppState>(),
                    &session_id,
                    &current_status,
                    runtime_generation,
                )
                .await
            {
                if let Err(error) = lease.release() {
                    log_debug(&format!(
                        "[Wardian] Startup lease handoff to Pause failed for {session_id}: {error}"
                    ));
                }
                break;
            }

            if last_renewal.elapsed() >= PROVIDER_SPAWN_LEASE_HEARTBEAT {
                let now = chrono::Utc::now();
                let renewed = if let Some(native_id) = &recovery_native {
                    if let Some(publication) = gate
                        .registration
                        .as_ref()
                        .filter(|state| state.is_recovery())
                    {
                        publication.renew_recovery_lease().map(|()| true)
                    } else {
                        wardian_core::conversation_lease::refresh_codex_recovery_lease_persisted(
                            &owner,
                            PROVIDER_SPAWN_LEASE_DURATION,
                            CodexRecoveryLeaseScope::Exact {
                                agent_id: &session_id,
                                native_id,
                            },
                        )
                    }
                } else {
                    wardian_core::conversation_lease::renew_lease_owner_persisted(
                        &owner,
                        &now.to_rfc3339(),
                        &(now + PROVIDER_SPAWN_LEASE_DURATION).to_rfc3339(),
                    )
                };
                match renewed {
                    Ok(true) => last_renewal = tokio::time::Instant::now(),
                    Ok(false) => {
                        log_debug(&format!(
                            "[Wardian] Provider startup lease expired before readiness for {session_id}"
                        ));
                        break;
                    }
                    Err(error) => {
                        log_debug(&format!(
                            "[Wardian] Provider startup lease renewal failed for {session_id}: {error}"
                        ));
                        break;
                    }
                }
            }

            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        drop(lease);
    })
}

async fn wake_after_startup_lease_release(
    state: &AppState,
    session_id: &str,
    current_status: &std::sync::Arc<std::sync::Mutex<String>>,
    runtime_generation: u64,
    readiness: &StartupReadinessLeaseWake,
) {
    use wardian_core::control::{ProviderInputReadiness, ProviderReadyEvidence};

    if !readiness
        .published
        .load(std::sync::atomic::Ordering::Acquire)
        || !readiness
            .lease_released
            .load(std::sync::atomic::Ordering::Acquire)
        || !current_status
            .lock()
            .is_ok_and(|status| status.eq_ignore_ascii_case("Idle"))
    {
        return;
    }
    let input_ready = state
        .interactions
        .provider_input_state(session_id)
        .await
        .is_some_and(|input| {
            input.generation == readiness.input_generation
                && input.state == ProviderInputReadiness::Ready
                && matches!(
                    input.ready_evidence,
                    Some(
                        ProviderReadyEvidence::PromptDetected
                            | ProviderReadyEvidence::ProviderEvent
                    )
                )
        });
    if !input_ready {
        return;
    }
    let same_runtime = {
        let agents = state.agents.lock().await;
        agents.get(session_id).is_some_and(|agent| {
            agent.runtime_generation == Some(runtime_generation)
                && std::sync::Arc::ptr_eq(&agent.current_status, current_status)
        })
    };
    if same_runtime
        && current_status
            .lock()
            .is_ok_and(|status| status.eq_ignore_ascii_case("Idle"))
        && readiness
            .dispatch_claimed
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
    {
        (readiness.dispatch)();
    }
}

#[cfg(test)]
pub(crate) use tests::start_recovery_registration_watcher_fixture;

fn pty_status_event_policy_for_provider(provider_name: &str) -> ProviderStatusEventPolicy {
    match provider_name {
        "claude" => ProviderStatusEventPolicy::PreserveActionRequiredUntilTurnCompleted,
        "codex" => ProviderStatusEventPolicy::PreserveActionRequired,
        "mock" => ProviderStatusEventPolicy::RequireTurnCompleted,
        _ => ProviderStatusEventPolicy::Normal,
    }
}

#[cfg(test)]
fn line_event_status_for_pty_provider(
    provider_name: &str,
    current_status: &str,
    event: &AgentEvent,
) -> Option<&'static str> {
    super::provider_status_from_event(
        current_status,
        event,
        pty_status_event_policy_for_provider(provider_name),
    )
}

/// Publish first native discovery only for the current runtime, before saving
/// it. Lifecycle and roster exclusion bind the receipt to this exact config Arc.
fn bind_first_runtime_identity<R: tauri::Runtime>(
    app: &AppHandle<R>,
    expected_config: &std::sync::Arc<std::sync::Mutex<AgentConfig>>,
    generation: u64,
    native_id: &str,
    folder: Option<&str>,
) -> Option<AgentConfig> {
    let result: Result<Option<AgentConfig>, String> = tauri::async_runtime::block_on(async {
        let state = app.state::<AppState>();
        let agent_id = expected_config
            .lock()
            .map_err(|error| error.to_string())?
            .session_id
            .clone();
        let lifecycle = state.lock_agent_lifecycle(&agent_id).await;
        let barrier = super::roster_io::acquire_roster_barrier().await?;
        let current = {
            let agents = state.agents.lock().await;
            agents.get(&agent_id).is_some_and(|active| {
                std::sync::Arc::ptr_eq(&active.config, expected_config)
                    && active.runtime_generation == Some(generation)
            })
        };
        if !current {
            return Ok(None);
        }
        let mut config = expected_config
            .lock()
            .map_err(|error| error.to_string())?
            .clone();
        if config
            .resume_session
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        {
            return Ok(None);
        }
        let provider = config.provider.clone();
        apply_provider_identity(&provider, &mut config, native_id)?;
        config.fresh_provider_session_id = None;
        if let Some(folder) = folder {
            config.folder = folder.to_string();
        }
        let native_id = native_id.to_string();
        let receipt_agent = agent_id.clone();
        let receipt_native = native_id.clone();
        let correlated = tokio::task::spawn_blocking(move || {
            wardian_core::agent_spawn::record_first_native_binding(
                &receipt_agent,
                &provider,
                &receipt_native,
                generation,
            )
        })
        .await
        .map_err(|error| error.to_string())??;
        let mut configs = {
            let agents = state.agents.lock().await;
            let order = state.agent_order.lock().await;
            super::state_configs_snapshot(&agents, &order)
        };
        let proposed = configs
            .iter_mut()
            .find(|saved| saved.session_id == agent_id)
            .ok_or("Current first-native target is missing")?;
        *proposed = config.clone();
        let expected_config = expected_config.clone();
        let home = crate::utils::get_wardian_home().ok_or("Wardian home is unavailable")?;
        let published = super::roster_io::run_roster_io(barrier, move || {
            let _lifecycle = lifecycle;
            // Keep the live binding unassigned until the strict write and
            // receipt finalize. A failed write leaves the same watcher retryable.
            super::try_save_state_snapshot_for_home(&home, &configs)?;
            if correlated
                && !wardian_core::agent_spawn::mark_first_native_published(
                    &agent_id, &native_id, generation,
                )?
            {
                return Err("First-native receipt lost its publication fence".into());
            }
            *expected_config.lock().map_err(|error| error.to_string())? = config.clone();
            Ok(config)
        })
        .await?;
        Ok(Some(published))
    });
    match result {
        Ok(config) => config,
        Err(error) => {
            log_debug(&format!(
                "[WARDIAN] First provider identity publication retained: {error}"
            ));
            None
        }
    }
}

/// Persists the admitted live roster after an identity watcher releases its config lock.
pub(crate) fn persist_runtime_agent_configs<R: tauri::Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    // Identity watchers run after releasing configuration locks. Admission must
    // precede the live snapshot so a queued watcher cannot overwrite newer state.
    if let Err(error) =
        tauri::async_runtime::block_on(super::roster_io::save_live_state(&state, ()))
    {
        super::log_debug(&format!(
            "[WARDIAN] Failed to persist runtime agent configs: {error}"
        ));
    }
}

pub(crate) async fn spawn_agent_for_startup_restore(
    app: AppHandle,
    config: AgentConfig,
    is_restored: bool,
    initial_timestamp: Option<String>,
    unpublished_failure: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<ActiveAgent, StartupRestoreSpawnError> {
    Ok(spawn_agent_inner(
        app,
        config,
        is_restored,
        initial_timestamp,
        SpawnPublication::Synchronous,
        None,
        SpawnPublicationGate {
            unpublished_failure: Some(unpublished_failure),
            registration: None,
            reclaim_dead_provider_spawn_owner: true,
            ..Default::default()
        },
    )
    .await?
    .active)
}

/// Continue a lifecycle operation's exact persisted exclusion through the
/// replacement provider's bootstrap and publication without a reacquisition gap.
pub async fn spawn_agent_with_lease(
    app: AppHandle,
    config: AgentConfig,
    is_restored: bool,
    initial_timestamp: Option<String>,
    lease: wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    unpublished_failure: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<ActiveAgent, String> {
    spawn_agent_with_lease_for_startup_restore(
        app,
        config,
        is_restored,
        initial_timestamp,
        lease,
        unpublished_failure,
    )
    .await
    .map_err(|error| error.to_string())
}

pub(crate) async fn spawn_agent_with_lease_for_startup_restore(
    app: AppHandle,
    config: AgentConfig,
    is_restored: bool,
    initial_timestamp: Option<String>,
    lease: wardian_core::conversation_lease::PersistedConversationLeaseGuard,
    unpublished_failure: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<ActiveAgent, StartupRestoreSpawnError> {
    Ok(spawn_agent_inner(
        app,
        config,
        is_restored,
        initial_timestamp,
        SpawnPublication::Synchronous,
        Some(lease),
        SpawnPublicationGate {
            unpublished_failure: Some(unpublished_failure),
            registration: None,
            ..Default::default()
        },
    )
    .await?
    .active)
}

pub(crate) async fn spawn_agent_provisionally_with_codex_context(
    app: AppHandle,
    config: AgentConfig,
    is_restored: bool,
    initial_timestamp: Option<String>,
    registration: std::sync::Arc<RegistrationPublicationState>,
    codex_launch_context: Option<std::sync::Arc<crate::utils::codex_home::CodexLaunchContext>>,
    inherited_lease: Option<crate::commands::agent::RecoveryRegistrationLease>,
) -> Result<SpawnedAgent, String> {
    let (lease, heartbeat) = inherited_lease
        .map(|recovery| (Some(recovery.lease), Some(recovery.heartbeat)))
        .unwrap_or_default();
    spawn_agent_inner(
        app,
        config,
        is_restored,
        initial_timestamp,
        SpawnPublication::Provisional,
        lease,
        SpawnPublicationGate {
            unpublished_failure: None,
            registration: Some(registration),
            codex_launch_context,
            recovery_heartbeat: heartbeat,
            ..Default::default()
        },
    )
    .await
    .map_err(|error| error.to_string())
}

pub(crate) async fn spawn_agent_for_registration_with_codex_context(
    app: AppHandle,
    config: AgentConfig,
    registration: std::sync::Arc<RegistrationPublicationState>,
    codex_launch_context: Option<std::sync::Arc<crate::utils::codex_home::CodexLaunchContext>>,
) -> Result<ActiveAgent, String> {
    Ok(spawn_agent_inner(
        app,
        config,
        false,
        None,
        SpawnPublication::Synchronous,
        None,
        SpawnPublicationGate {
            unpublished_failure: None,
            registration: Some(registration),
            codex_launch_context,
            ..Default::default()
        },
    )
    .await
    .map_err(|error| error.to_string())?
    .active)
}

async fn spawn_agent_inner(
    app: AppHandle,
    mut config: AgentConfig,
    is_restored: bool,
    initial_timestamp: Option<String>,
    publication: SpawnPublication,
    inherited_lease: Option<wardian_core::conversation_lease::PersistedConversationLeaseGuard>,
    mut gate: SpawnPublicationGate,
) -> Result<SpawnedAgent, StartupRestoreSpawnError> {
    let codex_launch_context = gate.codex_launch_context.take();
    if is_restored {
        let restore_session_id = config.session_id.clone();
        let excluded = tokio::task::spawn_blocking(move || {
            wardian_core::agent_spawn::restore_is_excluded(&restore_session_id)
        })
        .await
        .map_err(|error| {
            StartupRestoreSpawnError::Other(format!(
                "automatic restore is quarantined because durable spawn lookup failed: {error}"
            ))
        })?
        .map_err(|_| {
            StartupRestoreSpawnError::Other(
                "automatic restore is quarantined because durable spawn state is unavailable"
                    .to_string(),
            )
        })?;
        if excluded {
            return Err(format!(
                "automatic restore is quarantined by durable spawn operation for agent {}",
                config.session_id
            )
            .into());
        }
    }
    let spawn_started_at = std::time::Instant::now();
    super::validate_session_values_for_launch(
        &config.session_id,
        config.resume_session.as_deref(),
    )?;
    let provider = ProviderFactory::resolve(&config.provider)?;
    crate::providers::readiness::ensure_provider_available_for_launch(&config.provider)?;
    if config.provider == "pi" {
        let home = crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
        super::codex_stop::await_quiescent(&home, &config.session_id).await?;
    }

    let cwd = if publication == SpawnPublication::Provisional && inherited_lease.is_some() {
        crate::utils::fs::validate_exact_spawn_workspace(&config.folder)?
    } else {
        crate::utils::fs::resolve_cwd(&config.folder, &config.session_id)
    };
    let antigravity_database_baseline = if config.provider == "antigravity"
        && config
            .resume_session
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        AntigravityProvider::antigravity_home()
            .map(|home| AntigravityProvider::conversation_database_ids(&home))
            .unwrap_or_default()
    } else {
        Default::default()
    };

    let expected_folder = if config.folder.is_empty() {
        cwd.to_string_lossy().to_string()
    } else {
        config.folder.clone()
    };

    // Phase 2: Record/Update agent in SQLite with explicit ISO 8601 timestamp
    let born_to_save = initial_timestamp
        .clone()
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let project = wardian_core::db::project_name_from_workspace(&expected_folder);
    if let Err(error) = wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
        session_id: &config.session_id,
        session_name: &config.session_name,
        description: &config.description,
        agent_class: &config.agent_class,
        provider: &config.provider,
        workspace: Some(&expected_folder),
        project: project.as_deref(),
        is_off: config.is_off,
        created_at: Some(&born_to_save),
    }) {
        let detail = error.to_string();
        if detail.to_ascii_lowercase().contains("unique") {
            return Err(format!(
                "An agent with the name '{}' already exists; choose a different name.",
                config.session_name
            )
            .into());
        }
        super::log_debug(&format!(
            "[WARDIAN] Failed to persist agent metadata during spawn: {detail}"
        ));
    }

    let app_state = app.state::<AppState>();
    if config.is_off {
        app_state
            .interactions
            .start_provider_input_generation(
                &config.session_id,
                ProviderInputReadiness::Unavailable,
                None,
            )
            .await;
        let _ = wardian_core::db::update_agent_status(&config.session_id, "Off", None);
        let session_id = config.session_id.clone();

        return Ok(SpawnedAgent::without_completion(ActiveAgent {
            config: std::sync::Arc::new(std::sync::Mutex::new(config)),
            child_process: None,
            background_processes: Vec::new(),
            memory_capability: None,
            runtime_generation: None,
            process_id: None,
            query_count: std::sync::Arc::new(std::sync::Mutex::new(0)),
            init_timestamp: std::sync::Arc::new(std::sync::Mutex::new(Some(born_to_save))),
            last_query_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
            current_status: std::sync::Arc::new(std::sync::Mutex::new("Off".to_string())),
            last_status_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            watch_state: std::sync::Arc::new(std::sync::Mutex::new(AgentWatchState::new(
                session_id, 4096, 262_144,
            ))),
            terminal_title: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
            last_output_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_path: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_last_modified: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(windows)]
            job_object: None,
        }));
    }

    let mut pi_launch_plan = (config.provider == "pi")
        .then(|| pi_history::PiLaunchPlan::prepare(&config))
        .transpose()?;
    let provider_generation = app_state
        .interactions
        .start_provider_input_generation(&config.session_id, ProviderInputReadiness::Booting, None)
        .await
        .generation;

    let config_lock = std::sync::Arc::new(std::sync::Mutex::new(config.clone()));

    let live_conversation_started_at =
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    crate::commands::terminal::log_terminal_runtime_diagnostics_once();

    let pty_system = NativePtySystem::default();

    let initial_geometry = app_state
        .terminal_sessions
        .spawn_geometry(&config.session_id)
        .await
        .map_err(|error| format!("Failed to read terminal spawn geometry: {error}"))?
        .unwrap_or(wardian_core::models::TerminalGeometry { cols: 80, rows: 24 });
    let (initial_cols, initial_rows) = (initial_geometry.cols, initial_geometry.rows);

    let pair = pty_system
        .openpty(PtySize {
            rows: initial_rows,
            cols: initial_cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("Failed to open pty: {}", e))?;

    let (bin, mut provider_args) = provider.get_executable();
    let pi_receipt = if config.provider == "pi" {
        Some(super::pi_receipt::Receipt::prepare(&config)?)
    } else {
        None
    };
    let memory_process_key = if is_restored {
        config
            .resume_session
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| config.session_id.clone())
    } else {
        format!("fresh:{}:{born_to_save}", config.session_id)
    };
    let memory_enabled = crate::utils::memory_feature_enabled();
    let memory_brief_at = std::time::Instant::now();
    let memory_setup = if memory_enabled {
        match wardian_core::memory::MemoryStore::from_default_home() {
            Ok(store) => match store.compile_brief(
                &wardian_core::memory::MemoryActor::agent(&config.session_id),
                &config.session_id,
                Some(&expected_folder),
                &config.provider,
                &memory_process_key,
                is_restored,
                12_000,
            ) {
                Ok(brief) => Some((store, brief)),
                Err(error) => {
                    log_debug(&format!(
                        "[Wardian] memory recall unavailable for {}: {error}",
                        config.session_id
                    ));
                    None
                }
            },
            Err(error) => {
                log_debug(&format!(
                    "[Wardian] memory store unavailable for {}: {error}",
                    config.session_id
                ));
                None
            }
        }
    } else {
        None
    };
    let memory_brief_ms = memory_brief_at.elapsed().as_millis();
    // Codex config projection belongs to the exclusive owner, after recovery.
    // The manager only needs neutral habitat/instructions before owner creation.
    let habitat_at = std::time::Instant::now();
    let habitat_root = if config.provider == "codex" {
        Some(crate::utils::fs::prepare_habitat_workspace(
            &cwd,
            &config.agent_class,
            &config.session_id,
        )?)
    } else {
        prepare_provider_habitat(
            &config.provider,
            &cwd,
            &config.agent_class,
            Some(&config.session_id),
        )?
    };
    let habitat_ms = habitat_at.elapsed().as_millis();
    let mut memory_append_ms = 0;
    if let Some(root) = habitat_root.as_ref() {
        if memory_enabled {
            let append_at = std::time::Instant::now();
            crate::utils::fs::append_habitat_memory_instructions(
                root,
                memory_setup.as_ref().and_then(|(_, brief)| {
                    (!brief.is_empty).then_some(brief.context_text.as_str())
                }),
            )?;
            memory_append_ms = append_at.elapsed().as_millis();
        }
        if !crate::utils::fs::provider_uses_projected_workspace(&config.provider) {
            let include = root.to_string_lossy().to_string();
            let includes = config
                .system_include_directories
                .get_or_insert_with(Vec::new);
            if !includes.contains(&include) {
                includes.push(include);
            }
        }
    }
    let pi_resume_session_file = pi_launch_plan
        .as_ref()
        .and_then(|plan| plan.resume_path().map(std::path::Path::to_owned));
    let pi_has_saved_session = is_restored && pi_resume_session_file.is_some();
    let provider_cwd = if config.provider == "pi" {
        pi_session_project_cwd(
            &config.session_id,
            &cwd,
            habitat_root.as_deref(),
            pi_resume_session_file.as_deref(),
            is_restored,
        )
    } else {
        interactive_provider_cwd(&config.provider, &cwd, habitat_root.as_deref(), None)
    };
    // Keep provider_cwd as the logical workspace for arguments, config and
    // records; only the OS process cwd may use the short habitat alias.
    let launch_cwd = interactive_provider_launch_cwd(
        &config.provider,
        &config.session_id,
        habitat_root.as_deref(),
        &cwd,
        &provider_cwd,
        pi_has_saved_session,
    )?;
    let claude_workspace_trust_display_path = claude_trust_display_path_for_assigned_workspace(
        &config.provider,
        &config.folder,
        &cwd,
        &launch_cwd,
    );
    let antigravity_workspace_before = if config.provider == "antigravity"
        && config
            .resume_session
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        let excluded = config.antigravity_config().cleared_conversations;
        AntigravityProvider::antigravity_home().and_then(|home| {
            AntigravityProvider::verified_conversation_for_workspace(
                &home,
                &provider_cwd,
                &excluded,
            )
        })
    } else {
        None
    };
    let claude_roots = if config.provider == "claude" {
        dirs::home_dir()
            .map(|home| claude_project_dirs(&home, &expected_folder))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let fresh_claude_log_paths = if config.fresh_provider_session_id.is_some() {
        claude_log_paths(&claude_roots)
    } else {
        std::collections::HashSet::new()
    };

    // A Claude launch records Stop rounds only when Claude supplies a
    // supported turn verdict and Wardian may own its telemetry export. Claude
    // Code currently supplies none, so the launch only prunes old records.
    let claude_turn_ended = if config.provider == "claude" {
        match super::claude_turn_ended::TurnEndedLaunch::prepare(&config) {
            Ok(launch) => {
                provider_args.push("--plugin-dir".to_string());
                provider_args.push(launch.plugin_dir().to_string_lossy().to_string());
                Some(launch)
            }
            Err(error) => {
                log_debug(&format!(
                    "[Wardian] Native Claude turn-ended observation unavailable: {error}"
                ));
                None
            }
        }
    } else {
        None
    };
    let mut claude_verdict_launch = if config.provider == "claude" {
        Some(super::claude_verdict::launch::VerdictLaunch::prepare(
            &config.session_id,
            &provider_cwd,
            &claude_accepted_sessions(&config),
        )?)
    } else {
        None
    };
    let claude_hook = match claude_verdict_launch.as_ref() {
        Some(launch) => Some(ensure_claude_permission_hook(
            &config.session_id,
            launch.hook_capture().as_ref(),
        )?),
        None => None,
    };
    // Configured optional directories whose real path is exactly the configured
    // path are granted through launch settings, which Claude applies without its
    // interactive directory trust prompt. Every other one stays `--add-dir`.
    let claude_optional_directories = claude_trust::optional_directories_for_launch(&config);
    let approved_directories = claude_optional_directories
        .as_ref()
        .map(|directories| directories.approved.as_slice())
        .unwrap_or_default();
    if let Some(settings) = claude_trust::settings_with_approved_directories(
        claude_hook.as_ref().map(|hook| hook.settings_arg.as_str()),
        approved_directories,
    )? {
        provider_args.push("--settings".to_string());
        provider_args.push(settings);
    }

    let background_processes = Vec::new();
    let is_resume = config
        .resume_session
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    let mut spawn_args = if config.provider == "codex" {
        if let Some(context) = codex_launch_context.as_deref() {
            CodexProvider::new().get_spawn_args_with_effective_policy(
                &config,
                is_resume,
                context.effective_policy(),
            )
        } else {
            provider.get_spawn_args(&config, is_resume)
        }
    } else {
        let launch_config =
            claude_trust::launch_config(&config, claude_optional_directories.as_ref());
        provider.get_spawn_args(&launch_config, is_resume)
    };
    if let Some(plan) = &pi_launch_plan {
        plan.apply_args(&mut spawn_args)?;
    }
    let spawn_args = finalize_interactive_spawn_args(
        &config.provider,
        is_restored,
        &config.resume_session,
        spawn_args,
    );
    provider_args.extend(spawn_args);
    if config.provider == "codex" && memory_enabled {
        let runtime_instructions = wardian_memory_instructions(
            memory_setup
                .as_ref()
                .and_then(|(_, brief)| (!brief.is_empty).then_some(brief.context_text.as_str())),
        );
        CodexProvider::new()
            .insert_developer_instructions_arg(&mut provider_args, &runtime_instructions);
    }
    if let Some(receipt) = &pi_receipt {
        receipt.append_args(&mut provider_args);
    }
    provider_args = interactive_provider_args(&config.provider, &provider_cwd, &cwd, provider_args);

    let mut opencode_http_plan = if config.provider == "opencode" {
        prepare_opencode_http_launch(&app_state, &config, provider_generation).await
    } else {
        None
    };
    if let Some(plan) = opencode_http_plan.as_ref() {
        provider_args.extend(plan.network_args());
    }
    let opencode_http_config_fingerprint = opencode_http_plan.as_ref().map(|_| {
        let mut binding_config = config.clone();
        binding_config.folder = expected_folder.clone();
        crate::delivery::native_broker::opencode_http_config_fingerprint(&binding_config, &cwd)
    });
    if let (Some(_plan), Some(config_fingerprint)) = (
        opencode_http_plan.as_ref(),
        opencode_http_config_fingerprint.as_ref(),
    ) {
        app_state
            .native_delivery
            .prepare_opencode_http(
                &config.session_id,
                provider_generation,
                config_fingerprint.clone(),
            )
            .await
            .map_err(|error| format!("Failed to reserve OpenCode native ownership: {error}"))?;
    }

    let startup = gate
        .registration
        .as_ref()
        .and_then(|state| state.startup.clone());
    let attachment_at = std::time::Instant::now();
    let (mut spawn_lease, codex_attachment) = if config.provider == "codex" {
        let (lease, attachment) = prepare_codex_owner_after_reservation(
            &config,
            inherited_lease,
            gate.recovery_heartbeat.as_deref(),
            gate.reclaim_dead_provider_spawn_owner,
            || async {
                app_state
                    .native_delivery
                    .prepare_codex_tui(
                        crate::delivery::native_broker::NativeSessionSpec {
                            target_agent_id: config.session_id.clone(),
                            provider: "codex".into(),
                            generation: provider_generation,
                            workspace: provider_cwd.clone(),
                            config: config.clone(),
                        },
                        codex_launch_context.clone(),
                        gate.recovery_heartbeat.clone(),
                        startup.clone(),
                    )
                    .await
                    .map_err(|error| error.to_string())
            },
        )
        .await?;
        (lease, Some(attachment))
    } else {
        (
            provider_spawn_lease_for_startup(
                &config,
                inherited_lease,
                gate.reclaim_dead_provider_spawn_owner,
            )?,
            None,
        )
    };
    let mut codex_attach_guard = codex_attachment.as_ref().map(|_| {
        super::codex_shared::CodexAttachGuard::new(
            app_state.native_delivery.clone(),
            config.session_id.clone(),
            provider_generation,
        )
    });
    if let Some(attachment) = codex_attachment.as_ref() {
        // Both clients read the aligned private home; ordinary local discovery
        // requires no CLI key/value config overrides and no --remote mode.
        provider_args = codex_shared_tui_args(
            provider.get_executable().1,
            &attachment.permission_args,
            attachment.model_override.as_deref(),
            attachment.expected_resume_id.as_deref(),
            &provider_cwd,
        );
    }
    let attachment_ms = attachment_at.elapsed().as_millis();
    let mut pi_attachment = if config.provider == "pi" && is_restored {
        if let Some(session_file) = pi_resume_session_file {
            let extension_path =
                match crate::delivery::pi_bridge::PiBridgeLaunchPlan::materialize_extension(
                    &session_file,
                    provider_generation,
                ) {
                    Ok(path) => Some(path),
                    Err(error) => {
                        return Err(
                            format!("Pi bridge preparation failed before launch: {error}").into(),
                        );
                    }
                };
            if let Some(extension_path) = extension_path {
                match app_state
                    .native_delivery
                    .prepare_pi_tui(
                        crate::delivery::native_broker::NativeSessionSpec {
                            target_agent_id: config.session_id.clone(),
                            provider: "pi".into(),
                            generation: provider_generation,
                            workspace: provider_cwd.clone(),
                            config: config.clone(),
                        },
                        session_file,
                        extension_path,
                    )
                    .await
                {
                    Ok(plan) => Some(plan),
                    Err(error) => {
                        return Err(
                            format!("Pi bridge preparation failed before launch: {error}").into(),
                        );
                    }
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(attachment) = pi_attachment.as_ref() {
        provider_args.push("-e".into());
        provider_args.push(attachment.extension_path().to_string_lossy().into_owned());
    }
    if let Some(plan) = &pi_launch_plan {
        plan.validate_args(&provider_args)?;
    }
    let launch_spec = interactive_provider_launch(&config.provider, &bin, &provider_args)?;
    log_debug(&format!(
        "[Wardian] PTY spawn: provider={} exe={} arg_count={} cwd={}",
        config.provider,
        launch_spec.executable,
        launch_spec.args.len(),
        provider_cwd.display()
    ));
    // Everything above happens before the provider process exists, so it is the
    // part of perceived spawn latency Wardian itself owns.
    log_debug(&format!(
        "[Wardian] Spawn prelaunch timing provider={} session={} memory_brief_ms={} habitat_ms={} memory_append_ms={} attachment_ms={} prelaunch_total_ms={}",
        config.provider,
        config.session_id,
        memory_brief_ms,
        habitat_ms,
        memory_append_ms,
        attachment_ms,
        spawn_started_at.elapsed().as_millis(),
    ));
    let mut cmd = CommandBuilder::new(&launch_spec.executable);
    for arg in &launch_spec.args {
        cmd.arg(arg);
    }
    cmd.cwd(&launch_cwd);
    apply_terminal_identity_env(&mut cmd);
    super::apply_managed_cli_path_to_pty(&mut cmd);
    super::apply_interactive_provider_runtime_env(&config.provider, &mut cmd)?;
    cmd.env("WARDIAN_SESSION_ID", &config.session_id);
    let memory_capability = memory_enabled
        .then(|| super::issue_memory_capability(&config.session_id))
        .flatten();
    if let Some(capability) = memory_capability.as_ref() {
        cmd.env(
            wardian_core::memory::MEMORY_CAPABILITY_ENV,
            capability.token(),
        );
    }
    for (key, value) in super::worktree_build_env(&config)? {
        cmd.env(key, value);
    }

    if let Some(attachment) = &codex_attachment {
        cmd.env("CODEX_HOME", &attachment.codex_home);
    } else if let Some(attachment) = pi_attachment.as_ref() {
        cmd.env(crate::delivery::pi_bridge::ENV_CONFIG, attachment.config());
    } else if config.provider == "opencode" {
        for (key, value) in opencode_interactive_env(&provider_cwd, &config)? {
            cmd.env(key, value);
        }
        if let Some(plan) = opencode_http_plan.as_ref() {
            for (key, value) in plan.environment() {
                cmd.env(key, value);
            }
        }
    } else if config.provider == "mock" {
        let provider_session_id = expected_caller_owned_identity(&config).ok_or_else(|| {
            "mock provider launch has no caller-owned session identity".to_string()
        })?;
        cmd.env("WARDIAN_MOCK_SESSION_ID", provider_session_id);

        let mut has_config_scenario = false;
        let mut has_config_delay = false;
        if let ProviderConfig::Mock(mock) = &config.provider_config {
            if let Some(scenario) = mock.scenario.as_deref().filter(|value| !value.is_empty()) {
                cmd.env("WARDIAN_MOCK_SCENARIO", scenario);
                has_config_scenario = true;
            }
            if let Some(delay_ms) = mock.delay_ms {
                cmd.env("WARDIAN_MOCK_DELAY_MS", delay_ms.to_string());
                has_config_delay = true;
            }
        }
        for key in [
            "WARDIAN_MOCK_SCENARIO",
            "WARDIAN_MOCK_DELAY_MS",
            "WARDIAN_MOCK_SCRIPT",
        ] {
            if (key == "WARDIAN_MOCK_SCENARIO" && has_config_scenario)
                || (key == "WARDIAN_MOCK_DELAY_MS" && has_config_delay)
            {
                continue;
            }
            if let Ok(value) = std::env::var(key) {
                cmd.env(key, value);
            }
        }

        // Mirrors the event stream to a provider log so the chat transcript can
        // read it back, matching how every real provider is observed.
        if let Some(path) = mock_transcript_log_path(&config.session_id) {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::remove_file(&path);
            cmd.env("WARDIAN_MOCK_LOG", &path);
        }
    }
    #[cfg(target_os = "macos")]
    cmd.env("PATH", macos_extended_path());

    log_debug(&format!(
        "[Wardian] Spawning {} agent. Session: {}, Resume: {}, Restored: {}",
        provider.name(),
        config.session_id,
        config
            .resume_session
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty()),
        is_restored
    ));

    // A restored Pi process can append its first turn immediately after spawn.
    // Capture the existing transcript boundary while the provider is still
    // unable to write, then start the watcher from that exact byte offset.
    if let Some(plan) = &mut pi_launch_plan {
        plan.revalidate()?;
    }
    let pi_log_baseline = pi_launch_plan
        .as_ref()
        .and_then(|plan| plan.resume_path())
        .and_then(|path| pi_log_baseline_for_path(path.to_owned()));
    if pi_launch_plan
        .as_ref()
        .is_some_and(|plan| plan.resume_path().is_some())
        && pi_log_baseline.is_none()
    {
        return Err("Pi restored history baseline unavailable".into());
    }

    // The lifecycle lease keeps this prediction stable until broker registration.
    // Provider-input generations are independent and must not name mod assets.
    let claude_mod_generation = if config.provider == "claude" {
        let home = crate::utils::fs::get_wardian_home()
            .ok_or_else(|| "Failed to determine Claude delivery generation home".to_string())?;
        let existing_generation =
            wardian_core::claude_mod::ClaudeModLaunchPlan::highest_existing_generation(
                &home,
                &config.session_id,
            )
            .map_err(|error| format!("Failed to inspect Claude delivery generations: {error}"))?;
        let runtime_generation = app_state
            .terminal_sessions
            .next_runtime_generation_after(&config.session_id, existing_generation)
            .await
            .map_err(|error| format!("Failed to determine Claude runtime generation: {error}"))?;
        match crate::delivery::claude_mod::materialize_launch(&config, runtime_generation).and_then(
            |path| super::append_claude_plugin_dirs(cmd.get_env("CLAUDE_CODE_PLUGIN_DIRS"), &path),
        ) {
            Ok(plugin_dirs) => {
                cmd.env("CLAUDE_CODE_PLUGIN_DIRS", plugin_dirs);
                Some(runtime_generation)
            }
            Err(error) => {
                log_debug(&format!(
                    "[Wardian] Claude delivery mod unavailable for session {} runtime {}: {}; using terminal fallback",
                    config.session_id, runtime_generation, error
                ));
                None
            }
        }
    } else {
        None
    };

    // The transition lease acquired before native owner preparation remains
    // held through PTY creation and publication.
    #[cfg(windows)]
    let contained_job = if matches!(config.provider.as_str(), "claude" | "codex") {
        Some(crate::utils::process::RuntimeProcessJob::prepare(&mut cmd)?)
    } else {
        None
    };
    if let Some(context) = codex_launch_context.as_deref() {
        context.revalidate()?;
    }
    let recovering = gate
        .registration
        .as_ref()
        .is_some_and(|state| state.is_recovery());
    // A cancellable attempt needs the same exact Job, terminal and owner join.
    let captured_stop = if recovering || startup.is_some() {
        let attachment = codex_attachment
            .as_ref()
            .ok_or("Codex startup has no prepared owner")?;
        let recovery_home =
            crate::utils::fs::get_wardian_home().ok_or("Could not locate Wardian home")?;
        let stop = super::codex_stop::prepare_stop(&recovery_home, &config.session_id)?
            .with_recovery_terminal_cleanup(app_state.terminal_sessions.clone())?
            .with_recovery_owner(app_state.native_delivery.clone(), attachment.generation);
        Some(match &startup {
            Some(startup) => stop.with_startup(startup.clone()),
            None => stop,
        })
    } else {
        None
    };
    if let Some(startup) = &startup {
        startup.begin(StartupProcess::Terminal)?;
    }
    let launch = || {
        // Provider records written after this instant belong to this runtime.
        (
            chrono::Utc::now().timestamp_millis(),
            pair.slave.spawn_command(cmd),
        )
    };
    let (provider_launched_at_ms, child_result) =
        if let Some(heartbeat) = gate.recovery_heartbeat.as_deref() {
            heartbeat.with_exact_codex_recovery_effect(
                "start Codex recovery TUI",
                &config.session_id,
                provider_spawn_session_identity(&config),
                launch,
            )?
        } else {
            launch()
        };
    let child = match child_result {
        Ok(child) => child,
        Err(error) => {
            if opencode_http_plan.is_some() {
                app_state
                    .native_delivery
                    .fail_opencode_http(&config.session_id, provider_generation)
                    .await;
            }
            if let Some(attachment) = pi_attachment.as_ref() {
                attachment.owner().close();
            }
            return Err(format!("Failed to spawn command: {}", error).into());
        }
    };
    // After spawn_command succeeds, later setup errors and async cancellation
    // cannot prove the provider exited. The watcher explicitly releases this
    // exact guard only after published readiness.
    spawn_lease.retain_on_drop();

    let child = if let Some(receipt) = &pi_receipt {
        receipt.own_child(child)
    } else {
        child
    };
    let mut child = super::codex_shared::StartingCodexTui::new(
        child,
        codex_attachment.as_ref().map(|attachment| {
            (
                app_state.native_delivery.clone(),
                config.session_id.clone(),
                attachment.generation,
            )
        }),
    );
    let stop_captured = captured_stop.is_some();
    if let Some(registration) = captured_stop {
        child.retain_recovery_stop(config.clone(), registration);
    }
    if publication == SpawnPublication::Synchronous || recovering {
        if let Some(guard) = codex_attach_guard.as_mut() {
            // StartingCodexTui now owns joined PTY + owner cleanup on every error.
            guard.attached();
        }
    }
    let process_id = child.process_id();
    if pi_attachment.is_some() {
        log_debug(&format!(
            "[Wardian] Pi bridge stage=listener_child_handoff code={}",
            pi_bridge_child_handoff_code(process_id)
        ));
    }
    if let Some(attachment) = pi_attachment.as_mut() {
        if let Some(process_id) = process_id {
            attachment.register_process(process_id);
            attachment.attached();
        } else {
            attachment.owner().close();
            let _ = app_state
                .native_delivery
                .dispose_pi_generation(&config.session_id, Some(provider_generation))
                .await;
        }
    }
    let mut pi_spawn_guard = pi_attachment.as_ref().and_then(|_| {
        process_id.map(|_| {
            PiBridgeSpawnGuard::new(
                app_state.native_delivery.clone(),
                config.session_id.clone(),
                provider_generation,
            )
        })
    });

    gate.persist_spawned_process(&config, process_id);

    #[cfg(windows)]
    let mut job_object = {
        if contained_job.is_some() {
            contained_job
        } else if app_process_supervisor_active() {
            None
        } else if let Ok(job) = create_kill_on_close_job("agent fallback") {
            if let Some(pid) = process_id {
                if let Err(err) = assign_pid_to_job(&job, pid, "agent fallback") {
                    log_debug(&format!(
                        "[Wardian] Failed to assign session {} PID {} to fallback job: {}",
                        config.session_id, pid, err
                    ));
                }
            }
            Some(crate::utils::process::RuntimeProcessJob::fallback(job))
        } else {
            None
        }
    };
    #[cfg(windows)]
    if stop_captured {
        child.retain_recovery_job(job_object.take());
    }
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("Failed to get pty reader: {}", e))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("Failed to get pty writer: {}", e))?;
    let codex_reader_alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let defer_codex_startup_readiness =
        config.provider == "codex" && publication == SpawnPublication::Provisional;
    let watch_state = std::sync::Arc::new(std::sync::Mutex::new(AgentWatchState::new(
        config.session_id.clone(),
        4096,
        262_144,
    )));
    // Share the runtime's attachment gate with status, readiness and terminal
    // admission before any producer can address the provisional terminal.
    let codex_attachment_ready = {
        let mut watch_state = watch_state
            .lock()
            .map_err(|_| "Agent watch state lock unavailable".to_string())?;
        watch_state.bind_live_chat(&live_conversation_started_at);
        watch_state.model_tracker =
            super::telemetry::model::ModelTracker::new(provider_launched_at_ms);
        watch_state.set_codex_attachment_ready(!defer_codex_startup_readiness);
        watch_state.codex_attachment_ready_flag()
    };
    let pty_master: crate::state::terminal_session::SharedPtyMaster =
        std::sync::Arc::new(std::sync::Mutex::new(pair.master));
    drop(pair.slave);

    let (tx, mut rx) = tokio::sync::mpsc::channel::<
        crate::state::terminal_session::NativeTerminalWriteRequest,
    >(256);
    let terminal_runtime = crate::state::terminal_session::native_terminal_runtime(tx, pty_master);
    let terminal_runtime = match config.provider.as_str() {
        "codex" => terminal_runtime.ignore_scrollback_erase(),
        "pi" => terminal_runtime.reset_parser_on_scrollback_erase(),
        _ => terminal_runtime,
    };
    let terminal_runtime = if gate
        .registration
        .as_ref()
        .is_some_and(|state| state.is_recovery())
    {
        terminal_runtime.gate_external_input(codex_attachment_ready.clone())
    } else {
        terminal_runtime
    };
    let terminal_sessions = &app_state.terminal_sessions;
    let runtime_generation = if stop_captured {
        terminal_sessions
            .start_or_replace_runtime_captured(
                &config.session_id,
                terminal_runtime,
                initial_geometry,
                |generation| child.retain_terminal(terminal_sessions.clone(), generation),
            )
            .await
    } else {
        terminal_sessions
            .start_or_replace_runtime(&config.session_id, terminal_runtime, initial_geometry)
            .await
    }
    .map_err(|error| format!("Failed to start terminal session broker: {error}"))?;
    child
        .runtime(app_state.terminal_sessions.clone(), runtime_generation)
        .await?;

    if config.provider == "claude" {
        crate::delivery::claude_mod::resume_observers(&app, &config, provider_generation);
    }

    if claude_mod_generation.is_some_and(|expected| expected != runtime_generation) {
        log_debug("[Wardian] Claude delivery mod runtime generation mismatch; refusing session publication");
        return Err("Claude delivery mod runtime generation changed during launch".into());
    }

    if matches!(config.provider.as_str(), "opencode" | "antigravity") {
        let native_config = config.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || {
                wardian_core::agent_spawn::record_first_native_runtime(
                    &native_config,
                    runtime_generation,
                    is_restored,
                )
            })
            .await,
            Ok(Ok(()))
        ) {
            log_debug("[WARDIAN] First provider runtime evidence unavailable");
        }
    }

    if config.resume_session.is_some() {
        if let (Some(plan), Some(process_id), Some(provider_session_id), Some(config_fingerprint)) = (
            opencode_http_plan.take(),
            process_id,
            config.resume_session.clone(),
            opencode_http_config_fingerprint,
        ) {
            tauri::async_runtime::spawn(register_opencode_http_after_launch(
                OpenCodeHttpLaunchContext {
                    app: app.clone(),
                    broker: app_state.native_delivery.clone(),
                    agent_id: config.session_id.clone(),
                    plan,
                    provider_session_id,
                    process_id,
                    workspace: cwd.clone(),
                    config_fingerprint,
                    runtime_generation,
                    provider_generation,
                },
            ));
        }
    }
    if let Some(receipt) = &pi_receipt {
        receipt.bind(runtime_generation);
    }
    // Startup requires provider evidence before accepting mailbox input. Both
    // PTY threads keep this exact runtime's status cell across replacement.
    let current_status = std::sync::Arc::new(std::sync::Mutex::new("Starting".to_string()));
    // Existing provider readers supply the clock. Keep one trailing observation
    // during capture and coalesce bursts without postponing a continuous stream.
    let (capture_hint, mut hints) = tokio::sync::mpsc::channel::<()>(1);
    let capture_app = app.clone();
    let capture_session = config.session_id.clone();
    let capture_status = current_status.clone();
    tauri::async_runtime::spawn(async move {
        while hints.recv().await.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let _ = hints.try_recv();
            let started = std::time::Instant::now();
            crate::commands::background_capture::capture_watcher_change(
                &capture_app.state::<AppState>(),
                &capture_session,
                &capture_status,
            )
            .await;
            // Archive reconciliation can get expensive with age. Space out
            // sustained writes in proportion to the work they actually took.
            let cooldown = started.elapsed().saturating_mul(4).clamp(
                std::time::Duration::from_millis(350),
                crate::TELEMETRY_INTERVAL,
            );
            tokio::time::sleep(cooldown).await;
        }
    });
    let writer_status = current_status.clone();
    let writer_app = app.clone();
    let mut antigravity_status =
        antigravity_status::AntigravityStatusProbe::for_provider(&config.provider);
    let antigravity_interrupt_fence = antigravity_status
        .as_ref()
        .map(|probe| probe.interrupt_fence.clone());
    let sid_for_input = config.session_id.clone();
    let provider_name_for_input = config.provider.clone();

    std::thread::spawn(move || {
        while let Some(input) = rx.blocking_recv() {
            use crate::state::terminal_session::NativeTerminalWriteError;
            let bytes = input.bytes.as_slice();
            if provider_name_for_input == "opencode" {
                log_debug(&format!(
                    "[Wardian] OpenCode PTY input for session {}: {}",
                    sid_for_input,
                    debug_preview_bytes(bytes, 128)
                ));
            }
            log_terminal_trace_bytes(&sid_for_input, &provider_name_for_input, "IN", bytes);
            let mut write =
                || input.write_with(|bytes| writer.write_all(bytes).and_then(|_| writer.flush()));
            let write_result = if let Some(interrupt_fence) = &antigravity_interrupt_fence {
                interrupt_fence
                    .write_input(
                        writer_app.state::<AppState>().inner(),
                        &sid_for_input,
                        &writer_status,
                        bytes,
                        write,
                    )
                    .map(|observation| {
                        if let Some((sequence, revision)) = observation {
                            super::schedule_agent_status_observation(
                                &writer_app,
                                &sid_for_input,
                                &writer_status,
                                "Idle".into(),
                                sequence,
                                revision,
                            );
                        }
                    })
            } else {
                write()
            };
            match write_result {
                Ok(()) => {
                    let _ = input.completion.send(Ok(()));
                }
                Err(
                    error @ (NativeTerminalWriteError::AutomationTaskClosed
                    | NativeTerminalWriteError::RuntimeInputSealed),
                ) => {
                    let _ = input.completion.send(Err(error));
                }
                Err(NativeTerminalWriteError::Io(error)) => {
                    let _ = input
                        .completion
                        .send(Err(NativeTerminalWriteError::Io(error.clone())));
                    log_terminal_trace_note(
                        &sid_for_input,
                        &provider_name_for_input,
                        &format!("PTY input write failed: {error}"),
                    );
                    break;
                }
            }
        }
        log_terminal_trace_note(
            &sid_for_input,
            &provider_name_for_input,
            "input channel closed",
        );
    });

    let sid_out = config.session_id.clone();
    let provider_name_for_pty = config.provider.clone();
    let query_count = std::sync::Arc::new(std::sync::Mutex::new(0));
    let query_count_clone = query_count.clone();
    let init_timestamp = std::sync::Arc::new(std::sync::Mutex::new(Some(born_to_save)));
    let init_timestamp_clone = init_timestamp.clone();
    let current_status_clone = current_status.clone();
    let spawn_bootstrap_complete = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let startup_observation = crate::control::startup_readiness::ProviderStartupObservation {
        input_generation: provider_generation,
        runtime_generation,
        current_status: current_status.clone(),
        startup_action_intent_revision: None,
    };
    let reader_alive = codex_reader_alive.clone();
    let reader_attachment_ready = codex_attachment_ready.clone();
    let watch_state_clone = watch_state.clone();
    let pty_capture = capture_hint.clone();
    let terminal_title = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let terminal_title_clone = terminal_title.clone();
    let last_output_at = std::sync::Arc::new(std::sync::Mutex::new(None));
    let last_output_at_clone = last_output_at.clone();
    let initial_log_path = pi_log_baseline
        .as_ref()
        .map(|baseline| baseline.path.clone());
    let log_path = std::sync::Arc::new(std::sync::Mutex::new(initial_log_path));
    // The mock provider writes its event stream to a file it owns, so its log
    // path is known up front and needs no discovery watcher. Without this the
    // chat transcript sees nothing for a mock agent: normalized tool events
    // are only ever read back from a provider log.
    if config.provider == "mock" {
        if let Some(path) = mock_transcript_log_path(&config.session_id) {
            if let Ok(mut lock) = log_path.lock() {
                *lock = Some(path);
            }
        }
    }
    // PTY reader thread: uses provider.parse_output() for event classification
    let pty_app = app.clone();
    let pty_provider = provider.clone();
    let sid_for_pty = sid_out.clone();
    let pty_emit_app = app.clone();
    let terminal_theme_for_pty = app_state.terminal_theme();
    let terminal_sessions = app_state.terminal_sessions.clone();
    let reader_runtime_generation = runtime_generation;
    let pty_spawn_bootstrap_complete = spawn_bootstrap_complete.clone();
    let codex_reader_owner = codex_attachment.as_ref().map(|_| {
        (
            app_state.native_delivery.clone(),
            config.session_id.clone(),
            provider_generation,
        )
    });
    let pty_config = config_lock.clone();
    let mock_log_path_for_pty = log_path.clone();
    let auto_confirm_antigravity_workspace_trust = config.provider == "antigravity"
        && config
            .antigravity_config()
            .dangerously_skip_permissions
            .unwrap_or(true);
    let auto_confirm_claude_bypass_permissions = config.provider == "claude"
        && effective_claude_permission_mode(config.claude_config().permission_mode.as_deref())
            == "bypassPermissions";
    let auto_confirm_claude_workspace_trust =
        config.provider == "claude" && claude_workspace_trust_display_path.is_some();
    let claude_workspace_trust_display_path = claude_workspace_trust_display_path.clone();
    let wake_app = app.clone();
    let wake_session_id = config.session_id.clone();
    let claude_trust_readiness_wake = std::sync::Arc::new(StartupReadinessLeaseWake {
        input_generation: provider_generation,
        published: std::sync::atomic::AtomicBool::new(false),
        lease_released: std::sync::atomic::AtomicBool::new(false),
        dispatch_claimed: std::sync::atomic::AtomicBool::new(false),
        dispatch: std::sync::Arc::new(move || {
            crate::control::spawn_agent_messaging_if_idle(&wake_app, &wake_session_id, "Idle");
        }),
    });
    if config.provider == "claude" {
        gate.startup_ready_wake = Some(claude_trust_readiness_wake.clone());
    }
    let claude_workspace_trust_state = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
        CLAUDE_TRUST_CONFIRMATION_NOT_STARTED,
    ));
    let reader_claude_workspace_trust_state = claude_workspace_trust_state.clone();
    // The reader or the trust watcher may own the final ready transition;
    // share the receipt so either path records it once before queued delivery.
    let pending_memory_injection =
        std::sync::Arc::new(std::sync::Mutex::new(memory_setup.map(|(store, brief)| {
            (store, brief, expected_folder.clone(), memory_process_key)
        })));
    let startup_readiness_claimed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // One recheck task per reader, however many chunks fail to resolve.
    let startup_readiness_recheck_started =
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let startup_readiness_recheck_published =
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pi_exit_broker = pi_attachment
        .as_ref()
        .map(|_| app_state.native_delivery.clone());
    let pi_exit_generation = provider_generation;
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        let mut current_line = String::new();
        let mut had_pty_output = false;
        let mut opencode_chunks_logged = 0usize;
        let mut codex_terminal_theme_responder = CodexTerminalThemeProbeResponder::default();
        #[cfg(windows)]
        let mut conpty_startup_responder = ConptyStartupProbeResponder::default();
        let mut startup_prompt_pending = true;
        let mut codex_choice_pending = false;
        let mut antigravity_workspace_trust_confirmed = false;
        let mut claude_bypass_permissions_confirmed = false;
        let mut claude_workspace_trust_started = false;
        let mut claude_trust_action_intent = ClaudeTrustActionIntent::default();
        let mut pty_decoder = PtyUtf8Decoder::new();
        let output_ready_emit_gate =
            std::sync::Arc::new(std::sync::Mutex::new(OutputReadyEmitGate::default()));
        let _codex_exit_guard = codex_reader_owner.map(|(broker, agent_id, generation)| {
            super::codex_shared::CodexAttachGuard::new(broker, agent_id, generation)
                .for_reader(reader_alive, reader_attachment_ready.clone())
        });
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    #[cfg(windows)]
                    {
                        let pending = conpty_startup_responder.finish();
                        if !pending.is_empty() {
                            let _ = crate::state::terminal_session::forward_terminal_output(
                                &terminal_sessions,
                                &sid_for_pty,
                                reader_runtime_generation,
                                &pending,
                            );
                            let _ = pty_emit_app.emit(
                                "agent-pty-output-ready",
                                serde_json::json!({ "session_id": sid_for_pty }),
                            );
                        }
                    }
                    log_terminal_trace_note(&sid_for_pty, &provider_name_for_pty, "pty EOF");
                    #[cfg(windows)]
                    if provider_name_for_pty == "claude" {
                        tauri::async_runtime::spawn(crate::delivery::claude_mod::finish_after_eof(
                            pty_app.clone(),
                            sid_for_pty.clone(),
                            reader_runtime_generation,
                        ));
                    }
                    if provider_name_for_pty == "opencode" {
                        log_debug(&format!(
                            "[Wardian] OpenCode PTY EOF for session {} (had_output={})",
                            sid_for_pty, had_pty_output
                        ));
                    }
                    // If the process exited immediately with no output, surface a
                    // diagnostic message so the terminal is not silently blank.
                    if !had_pty_output && provider_name_for_pty == "opencode" {
                        let msg = concat!(
                            "\r\n[Wardian] OpenCode exited without producing any output.\r\n",
                            "Possible causes:\r\n",
                            "  - generated OpenCode runtime config is invalid (check ~/.wardian/wardian_debug.log)\r\n",
                            "  - OpenCode binary not found or failed to start\r\n",
                            "  - Authentication/config error in OpenCode\r\n",
                            "Check ~/.wardian/wardian_debug.log for the exact command and config used.\r\n",
                        );
                        let _ = crate::state::terminal_session::forward_terminal_output(
                            &terminal_sessions,
                            &sid_for_pty,
                            reader_runtime_generation,
                            msg.as_bytes(),
                        );
                        let _ = pty_emit_app.emit(
                            "agent-pty-output-ready",
                            serde_json::json!({ "session_id": sid_for_pty }),
                        );
                    }
                    break;
                }
                Ok(n) => {
                    // Take the status epoch before publishing these bytes.
                    // Broker admission may wait behind the next input write.
                    let antigravity_epoch = antigravity_status
                        .as_ref()
                        .map(|probe| probe.interrupt_fence.epoch());
                    finish_startup_pending_after_recheck(
                        &mut startup_prompt_pending,
                        &startup_readiness_recheck_published,
                    );
                    crate::utils::runtime_profile::record_event(
                        crate::utils::runtime_profile::RuntimeMetric::PtyRead,
                        n as u64,
                    );
                    #[cfg(windows)]
                    let (startup_response, presentation_output) =
                        conpty_startup_responder.process_chunk(&buf[..n]);
                    #[cfg(not(windows))]
                    let presentation_output = &buf[..n];
                    #[cfg(windows)]
                    if let Some(response) = startup_response {
                        if let Err(error) = terminal_sessions.send_privileged_input_blocking(
                            &sid_for_pty,
                            reader_runtime_generation,
                            response.to_vec(),
                        ) {
                            log_terminal_trace_note(
                                &sid_for_pty,
                                &provider_name_for_pty,
                                &format!("ConPTY startup reply failed: {error}"),
                            );
                        }
                    }
                    if let Err(error) = crate::state::terminal_session::forward_terminal_output(
                        &terminal_sessions,
                        &sid_for_pty,
                        reader_runtime_generation,
                        &presentation_output,
                    ) {
                        log_terminal_trace_note(
                            &sid_for_pty,
                            &provider_name_for_pty,
                            &format!("broker rejected PTY reader output: {error}"),
                        );
                        break;
                    }
                    let pty_postprocess_profile =
                        crate::utils::runtime_profile::RuntimeProfileSpan::wall(
                            crate::utils::runtime_profile::RuntimeMetric::PtyPostprocess,
                        );
                    if provider_name_for_pty == "opencode" && opencode_chunks_logged < 40 {
                        log_debug(&format!(
                            "[Wardian] OpenCode PTY chunk {} for session {}: {}",
                            opencode_chunks_logged + 1,
                            sid_for_pty,
                            debug_preview_bytes(&buf[0..n], 256)
                        ));
                        opencode_chunks_logged += 1;
                    }
                    had_pty_output = true;
                    codex_terminal_theme_responder.respond_to_output(
                        &terminal_sessions,
                        &sid_for_pty,
                        reader_runtime_generation,
                        &provider_name_for_pty,
                        &buf[0..n],
                        &terminal_theme_for_pty,
                    );
                    if let Ok(mut watch_state) = watch_state_clone.lock() {
                        watch_state.push_output(&buf[0..n]);
                    }
                    log_terminal_trace_bytes(
                        &sid_for_pty,
                        &provider_name_for_pty,
                        "OUT",
                        &buf[0..n],
                    );
                    let text = pty_decoder.decode_chunk(&buf[0..n]);
                    let startup_output = if startup_prompt_pending {
                        watch_state_clone.lock().ok().and_then(|watch_state| {
                            watch_state
                                .snapshot_since(None, None)
                                .ok()
                                .map(|snapshot| snapshot.output.text)
                        })
                    } else {
                        None
                    };
                    let startup_screen = if provider_name_for_pty == "codex"
                        || (startup_prompt_pending
                            && matches!(
                                provider_name_for_pty.as_str(),
                                "claude" | "opencode" | "pi"
                            )) {
                        // Output was applied to the broker above. Read its current
                        // screen so chunk boundaries and erased startup messages
                        // cannot promote readiness or keep it blocked forever.
                        tauri::async_runtime::block_on(terminal_sessions.snapshot(&sid_for_pty))
                            .ok()
                            .filter(|snapshot| {
                                snapshot.runtime_generation == reader_runtime_generation
                            })
                            .map(|snapshot| snapshot.visible_grid)
                    } else {
                        startup_output.clone()
                    };
                    let trust_state = reader_claude_workspace_trust_state
                        .load(std::sync::atomic::Ordering::Acquire);
                    let trust_flow_blocks_readiness =
                        claude_trust_flow_blocks_readiness(trust_state);
                    let startup_ready = startup_prompt_ready_for_reader(
                        &provider_name_for_pty,
                        startup_prompt_pending,
                        trust_state,
                        startup_screen.as_deref(),
                    );
                    // OpenCode can stop writing after its ready composer was
                    // drawn. If this chunk could not resolve the current screen,
                    // recheck that exact runtime without sending provider input.
                    if startup_readiness_needs_recheck(
                        &provider_name_for_pty,
                        startup_prompt_pending,
                        startup_screen.is_some(),
                    ) && !startup_readiness_recheck_started
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                    {
                        let recheck_broker = terminal_sessions.clone();
                        let recheck_session = sid_for_pty.clone();
                        let recheck_app = pty_app.clone();
                        let recheck_status = current_status_clone.clone();
                        let recheck_observation = startup_observation.clone();
                        let recheck_claimed = startup_readiness_claimed.clone();
                        let recheck_published = startup_readiness_recheck_published.clone();
                        let recheck_memory_injection = pending_memory_injection.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = recheck_app.state::<AppState>();
                            let published = retry_startup_readiness(
                                &recheck_claimed,
                                STARTUP_READINESS_RECHECK_ATTEMPTS,
                                || wait_for_opencode_startup_screen(
                                    &recheck_broker,
                                    &recheck_session,
                                    reader_runtime_generation,
                                    1,
                                    STARTUP_READINESS_RECHECK_INTERVAL,
                                ),
                                || crate::control::startup_readiness::
                                    publish_startup_readiness_from_starting(
                                        state.inner(),
                                        &recheck_session,
                                        &recheck_observation,
                                        wardian_core::control::ProviderReadyEvidence::PromptDetected,
                                        || async {
                                            crate::control::startup_readiness::opencode_current_screen_is_ready(
                                                state.inner(), &recheck_session,
                                            ).await.unwrap_or(false)
                                        },
                                        |next_status| set_agent_status(
                                            &recheck_app,
                                            &recheck_session,
                                            &recheck_status,
                                            next_status,
                                        ),
                                    ),
                            ).await;
                            if published {
                                if let Ok(mut pending) = recheck_memory_injection.lock() {
                                    record_pending_memory_injection(
                                        &mut pending,
                                        &recheck_session,
                                        "opencode",
                                    );
                                }
                                recheck_published.store(true, std::sync::atomic::Ordering::Release);
                                crate::control::spawn_agent_messaging_if_idle(
                                    &recheck_app,
                                    &recheck_session,
                                    "Idle",
                                );
                            }
                        });
                    }
                    let assigned_claude_trust_prompt = claude_assigned_trust_prompt_for_reader(
                        &provider_name_for_pty,
                        auto_confirm_claude_workspace_trust,
                        claude_workspace_trust_display_path.as_deref(),
                        startup_screen.as_deref(),
                    );
                    if startup_ready {
                        let claimed = !defer_codex_startup_readiness
                            && claim_startup_readiness(&startup_readiness_claimed);
                        if provider_name_for_pty != "opencode" {
                            startup_prompt_pending = false;
                            if let Ok(mut pending) = pending_memory_injection.lock() {
                                record_pending_memory_injection(
                                    &mut pending,
                                    &sid_for_pty,
                                    &provider_name_for_pty,
                                );
                            }
                        }
                        if claimed {
                            let readiness_app = pty_app.clone();
                            let readiness_session_id = sid_for_pty.clone();
                            let observation = startup_observation.clone();
                            if provider_name_for_pty == "opencode" {
                                let readiness_status = current_status_clone.clone();
                                let readiness_claimed = startup_readiness_claimed.clone();
                                let readiness_published =
                                    startup_readiness_recheck_published.clone();
                                let readiness_memory_injection = pending_memory_injection.clone();
                                tauri::async_runtime::spawn(async move {
                                    let state = readiness_app.state::<AppState>();
                                    let mut published = crate::control::startup_readiness::
                                        publish_startup_readiness_from_starting(
                                            state.inner(),
                                            &readiness_session_id,
                                            &observation,
                                            wardian_core::control::ProviderReadyEvidence::PromptDetected,
                                            || async {
                                                crate::control::startup_readiness::opencode_current_screen_is_ready(
                                                    state.inner(), &readiness_session_id,
                                                ).await.unwrap_or(false)
                                            },
                                            |next_status| set_agent_status(
                                                &readiness_app,
                                                &readiness_session_id,
                                                &readiness_status,
                                                next_status,
                                            ),
                                        )
                                        .await;
                                    finish_startup_readiness_claim(&readiness_claimed, published);
                                    if !published {
                                        published = retry_startup_readiness(
                                            &readiness_claimed,
                                            STARTUP_READINESS_RECHECK_ATTEMPTS,
                                            || wait_for_opencode_startup_screen(
                                                &state.terminal_sessions,
                                                &readiness_session_id,
                                                observation.runtime_generation,
                                                1,
                                                STARTUP_READINESS_RECHECK_INTERVAL,
                                            ),
                                            || crate::control::startup_readiness::
                                                publish_startup_readiness_from_starting(
                                                    state.inner(),
                                                    &readiness_session_id,
                                                    &observation,
                                                    wardian_core::control::ProviderReadyEvidence::PromptDetected,
                                                    || async {
                                                        crate::control::startup_readiness::opencode_current_screen_is_ready(
                                                            state.inner(), &readiness_session_id,
                                                        ).await.unwrap_or(false)
                                                    },
                                                    |next_status| set_agent_status(
                                                        &readiness_app,
                                                        &readiness_session_id,
                                                        &readiness_status,
                                                        next_status,
                                                    ),
                                                ),
                                        ).await;
                                    }
                                    if published {
                                        if let Ok(mut pending) = readiness_memory_injection.lock() {
                                            record_pending_memory_injection(
                                                &mut pending,
                                                &readiness_session_id,
                                                "opencode",
                                            );
                                        }
                                        readiness_published
                                            .store(true, std::sync::atomic::Ordering::Release);
                                        crate::control::spawn_agent_messaging_if_idle(
                                            &readiness_app,
                                            &readiness_session_id,
                                            "Idle",
                                        );
                                    }
                                });
                            } else {
                                set_agent_status(
                                    &pty_app,
                                    &sid_for_pty,
                                    &current_status_clone,
                                    "Idle",
                                );
                                let is_claude_startup = provider_name_for_pty == "claude";
                                let readiness_wake = claude_trust_readiness_wake.clone();
                                let readiness_status = current_status_clone.clone();
                                let readiness_runtime_generation = reader_runtime_generation;
                                tauri::async_runtime::spawn(async move {
                                    let state = readiness_app.state::<AppState>();
                                    let published =
                                        crate::control::startup_readiness::publish_startup_readiness(
                                            (!is_claude_startup).then_some(&readiness_app),
                                            state.inner(),
                                            &readiness_session_id,
                                            &observation,
                                            wardian_core::control::ProviderReadyEvidence::PromptDetected,
                                        )
                                        .await;
                                    if is_claude_startup {
                                        if published {
                                            readiness_wake
                                                .published
                                                .store(true, std::sync::atomic::Ordering::Release);
                                            wake_after_startup_lease_release(
                                                state.inner(),
                                                &readiness_session_id,
                                                &readiness_status,
                                                readiness_runtime_generation,
                                                &readiness_wake,
                                            )
                                            .await;
                                        }
                                    } else {
                                        crate::control::spawn_agent_messaging_if_idle(
                                            &readiness_app,
                                            &readiness_session_id,
                                            "Idle",
                                        );
                                    }
                                });
                            }
                        }
                    } else if claude_trust_reader_should_mark_action_needed(
                        trust_state,
                        assigned_claude_trust_prompt,
                    ) {
                        let trust_action_intent_revision = claude_trust_action_intent
                            .observe_assigned_paint(
                                &pty_app,
                                &sid_for_pty,
                                &current_status_clone,
                                assigned_claude_trust_prompt,
                            );
                        if let Some(trust_intent_revision) =
                            trust_action_intent_revision.filter(|_| {
                                !claude_workspace_trust_started
                                    && startup_screen.as_deref().is_some_and(|output| {
                                        crate::control::startup_readiness::
                                            claude_workspace_trust_prompt_selects_no(output)
                                    })
                            })
                        {
                            claude_workspace_trust_started = true;
                            reader_claude_workspace_trust_state.store(
                                CLAUDE_TRUST_CONFIRMATION_PENDING,
                                std::sync::atomic::Ordering::Release,
                            );
                            if let Some(display_path) = claude_workspace_trust_display_path.clone()
                            {
                                let trust_broker = terminal_sessions.clone();
                                let trust_session = sid_for_pty.clone();
                                let trust_state = reader_claude_workspace_trust_state.clone();
                                let trust_app = pty_app.clone();
                                let mut trust_observation = startup_observation.clone();
                                trust_observation.startup_action_intent_revision =
                                    Some(trust_intent_revision);
                                let trust_intent_app = pty_app.clone();
                                let trust_intent_session = sid_for_pty.clone();
                                let trust_intent_status = current_status_clone.clone();
                                let trust_intent_is_current: std::sync::Arc<
                                    dyn Fn() -> bool + Send + Sync,
                                > = std::sync::Arc::new(move || {
                                    claude_trust_action_intent_is_current(
                                        &trust_intent_app,
                                        &trust_intent_session,
                                        &trust_intent_status,
                                        trust_intent_revision,
                                    )
                                });
                                let trust_memory_injection = pending_memory_injection.clone();
                                let trust_readiness_claimed = startup_readiness_claimed.clone();
                                let trust_readiness_wake = claude_trust_readiness_wake.clone();
                                tauri::async_runtime::spawn(async move {
                                    match confirm_claude_workspace_trust(
                                        trust_broker.clone(),
                                        trust_session.clone(),
                                        reader_runtime_generation,
                                        display_path,
                                        trust_intent_is_current,
                                    )
                                    .await
                                    {
                                        Ok(ready_snapshot) => match publish_claude_trust_readiness(
                                            ClaudeTrustReadinessHandoff {
                                                app: trust_app,
                                                session_id: trust_session.clone(),
                                                observation: trust_observation,
                                                trust_state: trust_state.clone(),
                                                readiness_claimed: trust_readiness_claimed,
                                                pending_memory_injection: trust_memory_injection,
                                                startup_readiness_wake: trust_readiness_wake,
                                                ready_snapshot,
                                            },
                                        )
                                        .await
                                        {
                                            Ok(()) => {}
                                            Err(error) => {
                                                trust_state.store(
                                                    CLAUDE_TRUST_CONFIRMATION_FAILED,
                                                    std::sync::atomic::Ordering::Release,
                                                );
                                                log_debug(&format!(
                                                        "[WARDIAN] Claude workspace trust readiness stopped for session {} at generation {}: {}",
                                                        trust_session,
                                                        reader_runtime_generation,
                                                        error
                                                    ));
                                            }
                                        },
                                        Err(error) => {
                                            trust_state.store(
                                                CLAUDE_TRUST_CONFIRMATION_FAILED,
                                                std::sync::atomic::Ordering::Release,
                                            );
                                            log_debug(&format!(
                                                "[WARDIAN] Claude workspace trust confirmation stopped for session {} at generation {}: {}",
                                                trust_session, reader_runtime_generation, error
                                            ));
                                        }
                                    }
                                });
                            } else {
                                reader_claude_workspace_trust_state.store(
                                    CLAUDE_TRUST_CONFIRMATION_FAILED,
                                    std::sync::atomic::Ordering::Release,
                                );
                            }
                        }
                    } else if trust_flow_blocks_readiness {
                        // The assigned prompt set Action Needed before trust
                        // confirmation became pending. Preserve status here:
                        // the watcher owns it through failure or publication,
                        // including when this reader sample is stale.
                    } else if startup_screen.as_deref().is_some_and(|output| {
                        should_auto_confirm_claude_bypass_permissions(
                            &provider_name_for_pty,
                            auto_confirm_claude_bypass_permissions,
                            claude_bypass_permissions_confirmed,
                            output,
                        )
                    }) {
                        match terminal_sessions.send_privileged_input_blocking(
                            &sid_for_pty,
                            reader_runtime_generation,
                            b"\x1b[B\r".to_vec(),
                        ) {
                            Ok(()) => claude_bypass_permissions_confirmed = true,
                            Err(error) => {
                                log_debug(&format!(
                                    "[WARDIAN] Failed to confirm Claude bypass-permissions consent for {}: {}",
                                    sid_for_pty, error
                                ));
                                set_agent_status(
                                    &pty_app,
                                    &sid_for_pty,
                                    &current_status_clone,
                                    "Action Needed",
                                );
                            }
                        }
                    } else if startup_output.as_deref().is_some_and(|output| {
                        should_auto_confirm_antigravity_workspace_trust(
                            &provider_name_for_pty,
                            auto_confirm_antigravity_workspace_trust,
                            antigravity_workspace_trust_confirmed,
                            output,
                        )
                    }) {
                        match terminal_sessions.send_privileged_input_blocking(
                            &sid_for_pty,
                            reader_runtime_generation,
                            vec![b'\r'],
                        ) {
                            Ok(()) => antigravity_workspace_trust_confirmed = true,
                            Err(error) => {
                                log_debug(&format!(
                                    "[WARDIAN] Failed to confirm Antigravity workspace trust for {}: {}",
                                    sid_for_pty, error
                                ));
                                set_agent_status(
                                    &pty_app,
                                    &sid_for_pty,
                                    &current_status_clone,
                                    "Action Needed",
                                );
                            }
                        }
                    } else if startup_screen.as_deref().is_some_and(|output| {
                        crate::control::provider_output_requires_startup_action(
                            &provider_name_for_pty,
                            output,
                        )
                    }) {
                        set_agent_status(
                            &pty_app,
                            &sid_for_pty,
                            &current_status_clone,
                            "Action Needed",
                        );
                    }
                    if provider_name_for_pty == "codex" {
                        if let Some(screen) = startup_screen.as_deref() {
                            if crate::delivery::codex_menu::current_screen_requires_choice(screen) {
                                codex_choice_pending = true;
                            } else if codex_choice_pending
                                && reader_attachment_ready
                                    .load(std::sync::atomic::Ordering::Acquire)
                                && crate::control::provider_output_has_ready_prompt("codex", screen)
                            {
                                codex_choice_pending = false;
                                let choice_app = pty_app.clone();
                                let choice_session = sid_for_pty.clone();
                                let observation = startup_observation.clone();
                                tauri::async_runtime::spawn(async move {
                                    let state = choice_app.state::<AppState>();
                                    crate::control::codex_menu_status::restore_after_choice(
                                        &choice_app,
                                        state.inner(),
                                        &choice_session,
                                        &observation,
                                    )
                                    .await;
                                });
                            }
                        }
                    }
                    if let Ok(mut stamp) = last_output_at_clone.lock() {
                        *stamp = Some(std::time::SystemTime::now());
                    }

                    if let (Some(probe), Some(epoch)) = (&mut antigravity_status, antigravity_epoch)
                    {
                        probe.observe(&pty_app, &sid_for_pty, &current_status_clone, epoch, &text);
                    }

                    // Process stream events to capture Session ID / Status changes
                    // Use a simple line-based approach for stream-json events
                    for line in text.lines() {
                        if let Some(event) = pty_provider.parse_output(line) {
                            if matches!(&event, AgentEvent::Init { .. }) {
                                if let Err(error) = handle_provider_init_with_spawn_lease(
                                    &provider_name_for_pty,
                                    &event,
                                    &pty_config,
                                    &init_timestamp_clone,
                                    &pty_spawn_bootstrap_complete,
                                ) {
                                    log_debug(&format!(
                                        "[WARDIAN] Rejected {} initialization identity: {}",
                                        provider_name_for_pty, error
                                    ));
                                    set_agent_status(
                                        &pty_app,
                                        &sid_for_pty,
                                        &current_status_clone,
                                        "Error",
                                    );
                                    return;
                                }
                            }
                            apply_agent_status_event_with_policy(
                                &pty_app,
                                &sid_for_pty,
                                event,
                                &current_status_clone,
                                pty_status_event_policy_for_provider(&provider_name_for_pty),
                            );
                        }
                    }

                    if let Some(title) = extract_terminal_titles(&text).into_iter().last() {
                        if provider_name_for_pty == "opencode" {
                            log_debug(&format!(
                                "[Wardian] OpenCode backend title for session {}: {}",
                                sid_for_pty, title
                            ));
                        }
                        if let Ok(mut current_title) = terminal_title_clone.lock() {
                            *current_title = title.clone();
                        }
                        if provider_name_for_pty == "opencode" {
                            // Titles describe turns only after the canonical
                            // composer has ended startup. A generic title can
                            // arrive while the resumed session is still loading.
                            if let Some(next_status) = (!startup_prompt_pending)
                                .then(|| opencode_status_from_title(&title))
                                .flatten()
                            {
                                set_agent_status(
                                    &pty_emit_app,
                                    &sid_for_pty,
                                    &current_status_clone,
                                    next_status,
                                );
                            }
                        } else if provider_name_for_pty == "gemini" {
                            if let Some(next_status) = gemini_status_from_title(&title) {
                                set_agent_status(
                                    &pty_emit_app,
                                    &sid_for_pty,
                                    &current_status_clone,
                                    next_status,
                                );
                            }
                        }
                    }
                    let output_ready_action = output_ready_emit_gate
                        .lock()
                        .map(|mut gate| gate.after_buffer_append(std::time::Instant::now()))
                        .unwrap_or(OutputReadyEmitAction::Suppress);
                    match output_ready_action {
                        OutputReadyEmitAction::EmitNow => {
                            let _ = pty_emit_app.emit(
                                "agent-pty-output-ready",
                                serde_json::json!({ "session_id": sid_for_pty }),
                            );
                        }
                        OutputReadyEmitAction::ScheduleAfter(delay) => {
                            let delayed_app = pty_emit_app.clone();
                            let delayed_session_id = sid_for_pty.clone();
                            let delayed_gate = output_ready_emit_gate.clone();
                            tauri::async_runtime::spawn(async move {
                                tokio::time::sleep(delay).await;
                                let should_emit = delayed_gate
                                    .lock()
                                    .map(|mut gate| {
                                        gate.finish_delayed_emit(true, std::time::Instant::now())
                                    })
                                    .unwrap_or(false);
                                if should_emit {
                                    let _ = delayed_app.emit(
                                        "agent-pty-output-ready",
                                        serde_json::json!({ "session_id": delayed_session_id }),
                                    );
                                }
                            });
                        }
                        OutputReadyEmitAction::Suppress => {}
                    }
                    current_line.push_str(&text);
                    loop {
                        if let Some(start) = current_line.find('{') {
                            let slice = &current_line[start..];
                            let mut stream = serde_json::Deserializer::from_str(slice)
                                .into_iter::<serde_json::Value>();
                            match stream.next() {
                                Some(Ok(parsed)) => {
                                    // Use provider to classify the raw JSON into an AgentEvent
                                    let raw_line = parsed.to_string();
                                    if provider_name_for_pty == "mock" {
                                        let _ = pty_capture.try_send(());
                                    }
                                    if let Some(mut message) = extract_transcript_message(
                                        &provider_name_for_pty,
                                        &raw_line,
                                    ) {
                                        if provider_name_for_pty == "mock" {
                                            if let (Ok(config), Ok(path)) =
                                                (pty_config.lock(), mock_log_path_for_pty.lock())
                                            {
                                                if let (Some(expected), Some(path)) = (
                                                    config.fresh_provider_session_id.as_deref(),
                                                    path.as_ref(),
                                                ) {
                                                    bind_mock_watch_message(
                                                        &mut message,
                                                        expected,
                                                        &path.to_string_lossy(),
                                                    );
                                                }
                                            }
                                        }
                                        if let Ok(mut watch_state) = watch_state_clone.lock() {
                                            watch_state.push_transcript(message);
                                        }
                                    }
                                    if let Some(event) = pty_provider.parse_output(&raw_line) {
                                        if matches!(&event, AgentEvent::Init { .. }) {
                                            if let Err(error) =
                                                handle_provider_init_with_spawn_lease(
                                                    &provider_name_for_pty,
                                                    &event,
                                                    &pty_config,
                                                    &init_timestamp_clone,
                                                    &pty_spawn_bootstrap_complete,
                                                )
                                            {
                                                log_debug(&format!(
                                                    "[WARDIAN] Rejected {} initialization identity: {}",
                                                    provider_name_for_pty, error
                                                ));
                                                set_agent_status(
                                                    &pty_app,
                                                    &sid_for_pty,
                                                    &current_status_clone,
                                                    "Error",
                                                );
                                                return;
                                            }
                                        }

                                        apply_agent_event_with_policy(
                                            &pty_app,
                                            &sid_for_pty,
                                            event,
                                            &query_count_clone,
                                            &init_timestamp_clone,
                                            &current_status_clone,
                                            pty_status_event_policy_for_provider(
                                                &provider_name_for_pty,
                                            ),
                                        );
                                    }
                                    let _ = pty_emit_app.emit("agent-json-event", serde_json::json!({ "session_id": sid_out, "data": parsed }));
                                    let consumed = stream.byte_offset();
                                    current_line = current_line[start + consumed..].to_string();
                                    continue;
                                }
                                _ => break,
                            }
                        }
                        break;
                    }
                    if current_line.len() > 10000 {
                        current_line.clear();
                    }
                    pty_postprocess_profile.finish(n as u64);
                }
                Err(err) => {
                    log_terminal_trace_note(
                        &sid_for_pty,
                        &provider_name_for_pty,
                        &format!("pty read error: {}", err),
                    );
                    break;
                }
            }
        }
        // Process terminated (EOF or error) — mark status as Off
        set_agent_status(&pty_app, &sid_for_pty, &current_status_clone, "Off");
        if provider_name_for_pty == "pi" {
            if let Some(broker) = pi_exit_broker {
                let agent_id = sid_for_pty.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = broker
                        .dispose_pi_generation(&agent_id, Some(pi_exit_generation))
                        .await;
                });
            }
        }
    });
    if let Some(guard) = pi_spawn_guard.as_mut() {
        guard.disarm();
    }

    let mut codex_attachment_completion = None;
    if let Some(attachment) = &codex_attachment {
        if publication == SpawnPublication::Synchronous {
            config = finalize_synchronous_codex(SynchronousCodexFinalizationContext {
                native_delivery: &app_state.native_delivery,
                session_id: &config.session_id,
                provider_generation: attachment.generation,
                child: &mut child,
                config_lock: &config_lock,
                codex_attachment_ready: &codex_attachment_ready,
                codex_reader_alive: &codex_reader_alive,
                watch_state: &watch_state,
            })
            .await?;
            app_state
                .interactions
                .record_provider_input_state(
                    &config.session_id,
                    provider_generation,
                    ProviderInputReadiness::Ready,
                    None,
                )
                .await;
            set_agent_status(&app, &config.session_id, &current_status, "Idle");
        }
    }
    if codex_attachment.is_some() && publication == SpawnPublication::Synchronous {
        let observations = app_state
            .native_delivery
            .codex_observations(&config.session_id, provider_generation)
            .await
            .map_err(|error| error.to_string())?;
        super::codex_shared::observe_turn_activity(
            app.clone(),
            config.session_id.clone(),
            runtime_generation,
            current_status.clone(),
            observations,
        );
    }
    if config.provider == "codex" {
        let watcher_capture = capture_hint.clone();
        let watcher_app = app.clone();
        let watcher_provider = provider.clone();
        let watcher_session = config.session_id.clone();
        let watcher_query_count = query_count.clone();
        let watcher_init_timestamp = init_timestamp.clone();
        let watcher_current_status = current_status.clone();
        let watcher_log_path = log_path.clone();
        let watcher_config = config_lock.clone();
        let watcher_watch_state = watch_state.clone();
        let watcher_skip_existing_log = is_restored;
        let watcher_runtime_generation = runtime_generation;
        // A resumed rollout is re-read from its start; only turns finishing
        // after this runtime launched are new Inbox completions.
        let watcher_completions_since = provider_launched_at_ms;
        let wardian_agent_dir = get_wardian_home()
            .map(|home| home.join("agents").join(&watcher_session))
            .filter(|path| path.exists())
            .map(|path| path.to_string_lossy().to_string());

        std::thread::spawn(move || {
            let mut offset: u64 = 0;
            let mut last_lookup_session = String::new();
            let mut last_log_path: Option<std::path::PathBuf> = None;
            let mut codex_watch_binding = CodexWatchBindingState::default();
            let mut positioned_initial_log = !watcher_skip_existing_log;
            loop {
                let current = watcher_current_status
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_else(|e| e.into_inner().clone());
                if current == "Off" {
                    break;
                }
                let watcher_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                    crate::utils::runtime_profile::RuntimeMetric::CodexWatcherPoll,
                );

                let path = {
                    let lookup_session = watcher_config
                        .lock()
                        .ok()
                        .and_then(|cfg| codex_status_log_session(&cfg));
                    let mut lock = watcher_log_path.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(lookup_session) = lookup_session {
                        if last_lookup_session != lookup_session {
                            *lock = None;
                            offset = 0;
                            last_log_path = None;
                            codex_watch_binding.reset();
                            positioned_initial_log = !watcher_skip_existing_log;
                            last_lookup_session = lookup_session.clone();
                        }
                        if lock.is_none() {
                            *lock = codex_session_file_path(
                                &lookup_session,
                                wardian_agent_dir.as_deref(),
                            );
                        }
                        lock.clone()
                    } else {
                        *lock = None;
                        offset = 0;
                        last_lookup_session.clear();
                        last_log_path = None;
                        codex_watch_binding.reset();
                        None
                    }
                };

                if let Some(path) = path {
                    if last_log_path.as_ref() != Some(&path) {
                        codex_watch_binding.reset();
                        last_log_path = Some(path.clone());
                    }
                    codex_watch_binding
                        .set_source(&last_lookup_session, path.to_string_lossy().as_ref());
                    if let Ok(mut out) = watcher_log_path.lock() {
                        *out = Some(path.clone());
                    }
                    if let Ok(mut file) = std::fs::File::open(&path) {
                        if let Ok(metadata) = file.metadata() {
                            if metadata.len() < offset {
                                offset = 0;
                                codex_watch_binding.reset();
                                codex_watch_binding.set_source(
                                    &last_lookup_session,
                                    path.to_string_lossy().as_ref(),
                                );
                            }
                            if !positioned_initial_log {
                                offset = metadata.len();
                                positioned_initial_log = true;
                            }
                        }
                        if file.seek(std::io::SeekFrom::Start(offset)).is_ok() {
                            let mut reader = std::io::BufReader::new(file);
                            let mut line = String::new();
                            loop {
                                line.clear();
                                let read = reader.read_line(&mut line).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                crate::utils::runtime_profile::record_event(
                                    crate::utils::runtime_profile::RuntimeMetric::ProviderLogRead,
                                    read as u64,
                                );
                                offset += read as u64;
                                let _ = watcher_capture.try_send(());
                                if let Ok(parsed) =
                                    serde_json::from_str::<serde_json::Value>(line.trim())
                                {
                                    let raw_line = parsed.to_string();
                                    let event = watcher_provider.parse_output(&raw_line);
                                    codex_watch_binding.observe_record(&raw_line, event.as_ref());
                                    if let Some(completion) =
                                        super::turn_completion::codex_rollout_turn_completion(
                                            &parsed,
                                            watcher_completions_since,
                                        )
                                    {
                                        super::turn_completion::publish_turn_completion(
                                            &watcher_app,
                                            &watcher_session,
                                            "codex",
                                            Some(watcher_runtime_generation),
                                            completion,
                                        );
                                    }
                                    if let Some(message) =
                                        codex_watch_binding.extract_message(&raw_line)
                                    {
                                        if let Ok(mut watch_state) = watcher_watch_state.lock() {
                                            watch_state.push_file_transcript(message);
                                        }
                                    }
                                    if let Some(event) = event {
                                        apply_agent_event_with_policy(
                                            &watcher_app,
                                            &watcher_session,
                                            event,
                                            &watcher_query_count,
                                            &watcher_init_timestamp,
                                            &watcher_current_status,
                                            pty_status_event_policy_for_provider("codex"),
                                        );
                                    }
                                    let _ = watcher_app.emit(
                                        "agent-json-event",
                                        serde_json::json!({ "session_id": watcher_session, "data": parsed }),
                                    );
                                } else {
                                    codex_watch_binding.reset();
                                }
                            }
                        }
                    }
                } else if last_log_path.take().is_some() {
                    codex_watch_binding.reset();
                }

                watcher_profile.finish(0);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });
    } else if config.provider == "pi" {
        let watcher_app = app.clone();
        let watcher_provider = provider.clone();
        let watcher_session = config.session_id.clone();
        let watcher_config = config_lock.clone();
        let watcher_query_count = query_count.clone();
        let watcher_init_timestamp = init_timestamp.clone();
        let watcher_current_status = current_status.clone();
        let watcher_log_path = log_path.clone();
        let watcher_watch_state = watch_state.clone();
        let watcher_capture = capture_hint.clone();
        let watcher_initial_cursor = pi_log_baseline
            .as_ref()
            .map(|baseline| baseline.cursor.clone())
            .unwrap_or_default();
        let watcher_plan = pi_launch_plan.take().expect("Pi launch plan prepared");

        let receipt = pi_receipt.clone().expect("Pi receipt prepared");
        let watcher_receipt = receipt.clone();
        let receipt_broker = app_state.terminal_sessions.clone();
        let receipt_executor = tokio::runtime::Handle::current();
        let watcher = std::thread::spawn(move || {
            let mut cursor = watcher_initial_cursor;
            let mut history = pi_history::HistoryConfirmation::default();
            let mut history_path = None;
            loop {
                let current = watcher_current_status
                    .lock()
                    .map(|status| status.clone())
                    .unwrap_or_else(|error| error.into_inner().clone());
                if current == "Off" || watcher_receipt.stopped() {
                    break;
                }
                let watcher_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                    crate::utils::runtime_profile::RuntimeMetric::PiWatcherPoll,
                );

                watcher_receipt.poll(
                    &receipt_broker,
                    &receipt_executor,
                    &watcher_watch_state,
                    &watcher_query_count,
                    &watcher_app,
                    &watcher_current_status,
                );

                let provider_session_id = watcher_config
                    .lock()
                    .ok()
                    .and_then(|config| expected_caller_owned_identity(&config).map(str::to_string));
                let path = provider_session_id.as_deref().and_then(|_| {
                    let cached = watcher_log_path
                        .lock()
                        .ok()
                        .and_then(|path| path.clone())
                        .filter(|path| path.is_file())
                        .filter(|path| watcher_plan.admits(path));
                    cached.or_else(|| watcher_plan.session_file())
                });

                if let Some(path) = path {
                    if let Ok(mut stored_path) = watcher_log_path.lock() {
                        *stored_path = Some(path.clone());
                    }
                    if let Some(file) = open_pi_log_at_cursor(&path, &mut cursor) {
                        if cursor.offset == 0 || history_path.as_ref() != Some(&path) {
                            history.reset(&path);
                            history_path = Some(path.clone());
                        }
                        let mut reader = std::io::BufReader::new(file);
                        let mut line = String::new();
                        while let Some(read) =
                            pi_history::read_complete_record(&mut reader, &mut line)
                        {
                            crate::utils::runtime_profile::record_event(
                                crate::utils::runtime_profile::RuntimeMetric::ProviderLogRead,
                                read as u64,
                            );
                            cursor.offset += read as u64;
                            let _ = watcher_capture.try_send(());
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed)
                            else {
                                continue;
                            };
                            let raw_line = parsed.to_string();
                            if let Some(id) = provider_session_id.as_deref() {
                                history.observe(&parsed, id);
                            }
                            if let Some(mut message) = extract_transcript_message("pi", &raw_line) {
                                if let Some(provider_session_id) = provider_session_id.as_deref() {
                                    bind_pi_watch_message(
                                        &mut message,
                                        provider_session_id,
                                        path.to_string_lossy().as_ref(),
                                    );
                                }
                                if let Ok(mut watch_state) = watcher_watch_state.lock() {
                                    watch_state.push_file_transcript(message);
                                }
                            }
                            if let Some(event) = watcher_provider.parse_output(&raw_line) {
                                if matches!(&event, AgentEvent::Init { .. }) {
                                    match handle_provider_init_event(
                                        "pi",
                                        &event,
                                        &watcher_config,
                                        &watcher_init_timestamp,
                                    ) {
                                        Ok(_) => {}
                                        Err(error) => {
                                            log_debug(&format!(
                                                "[WARDIAN] Rejected Pi initialization identity: {error}"
                                            ));
                                            set_agent_status(
                                                &watcher_app,
                                                &watcher_session,
                                                &watcher_current_status,
                                                "Error",
                                            );
                                            break;
                                        }
                                    }
                                }
                                // Hook owns starts/counts. Keep both transcript projection and
                                // raw JSON emission when the buffered user record arrives later.
                                if let Some(event) = super::pi_receipt::log_activity(event) {
                                    apply_agent_event(
                                        &watcher_app,
                                        &watcher_session,
                                        event,
                                        &watcher_query_count,
                                        &watcher_init_timestamp,
                                        &watcher_current_status,
                                    );
                                }
                            }
                            let _ = watcher_app.emit(
                                "agent-json-event",
                                serde_json::json!({
                                    "session_id": watcher_session,
                                    "data": parsed,
                                }),
                            );
                        }
                        let mut file = reader.into_inner();
                        let _ = refresh_pi_log_boundary(&mut file, &mut cursor);
                        if history.confirmed(&path) {
                            if let Some(id) = provider_session_id.as_deref() {
                                let state = watcher_app.state::<AppState>();
                                if let Err(error) =
                                    receipt_executor.block_on(pi_history::publish_resume_identity(
                                        &state,
                                        &watcher_config,
                                        runtime_generation,
                                        id,
                                    ))
                                {
                                    log_debug(&format!(
                                        "[WARDIAN] Pi history publication remains pending: {error}"
                                    ));
                                }
                            }
                        }
                    }
                }
                watcher_profile.finish(0);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            watcher_receipt.stop();
        });
        receipt.retain_watcher(watcher);
    } else if config.provider == "claude" {
        let watcher_app = app.clone();
        let watcher_provider = provider.clone();
        let watcher_session = config.session_id.clone();
        let launch_session = claude_status_log_session(&config);
        let mut watcher_can_capture_fresh_identity = config.fresh_provider_session_id.is_some();
        let watcher_session_name = config.session_name.clone();
        let watcher_config = config_lock.clone();
        let watcher_query_count = query_count.clone();
        let watcher_init_timestamp = init_timestamp.clone();
        let watcher_current_status = current_status.clone();
        let watcher_log_path = log_path.clone();
        let watcher_fresh_claude_log_paths = fresh_claude_log_paths;
        let watcher_capture = capture_hint.clone();
        let watcher_watch_state = watch_state.clone();
        let watcher_skip_existing_log = is_restored;
        let hook_event_log = claude_hook.as_ref().map(|hook| hook.event_log_path.clone());
        let waiting_for_permission = std::sync::Arc::new(std::sync::Mutex::new(false));
        let log_waiting_for_permission = waiting_for_permission.clone();

        std::thread::spawn(move || {
            let mut offset: u64 = 0;
            let mut positioned_initial_log = !watcher_skip_existing_log;
            let mut pending_provider_line = String::new();
            let mut previous_path = None;
            loop {
                let current = watcher_current_status
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_else(|e| e.into_inner().clone());
                if current == "Off" {
                    break;
                }
                let watcher_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                    crate::utils::runtime_profile::RuntimeMetric::ClaudeWatcherPoll,
                );

                let session = claude_status_log_session(
                    &watcher_config.lock().unwrap_or_else(|e| e.into_inner()),
                );
                let path = match claude_session_log(&claude_roots, &session) {
                    Ok(Some(path)) if !watcher_fresh_claude_log_paths.contains(&path) => Some(path),
                    Ok(None) if watcher_can_capture_fresh_identity && session == launch_session => {
                        discover_claude_log_for_session_name(
                            &claude_roots,
                            &watcher_session_name,
                            &watcher_fresh_claude_log_paths,
                        )
                        .and_then(|(path, provider_session_id)| {
                            {
                                let mut cfg = watcher_config.lock().ok()?;
                                if claude_status_log_session(&cfg) != launch_session {
                                    return None;
                                }
                                cfg.resume_session = Some(provider_session_id);
                                cfg.fresh_provider_session_id = None;
                            }
                            persist_runtime_agent_configs(&watcher_app);
                            Some(path)
                        })
                    }
                    _ => None,
                };
                if path.is_some() {
                    watcher_can_capture_fresh_identity = false;
                }
                *watcher_log_path.lock().unwrap_or_else(|e| e.into_inner()) = path.clone();
                if let Some(path) = path {
                    if previous_path.as_ref() != Some(&path) {
                        offset = 0;
                        pending_provider_line.clear();
                        previous_path = Some(path.clone());
                    }
                    if let Ok(mut file) = std::fs::File::open(&path) {
                        if let Ok(metadata) = file.metadata() {
                            if metadata.len() < offset {
                                offset = 0;
                                positioned_initial_log = true;
                                pending_provider_line.clear();
                            }
                            if !positioned_initial_log {
                                offset = metadata.len();
                                positioned_initial_log = true;
                            }
                        }
                        if file.seek(std::io::SeekFrom::Start(offset)).is_ok() {
                            let mut reader = std::io::BufReader::new(file);
                            let mut line = String::new();
                            loop {
                                line.clear();
                                let read = reader.read_line(&mut line).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                crate::utils::runtime_profile::record_event(
                                    crate::utils::runtime_profile::RuntimeMetric::ProviderLogRead,
                                    read as u64,
                                );
                                offset += read as u64;
                                let Some(record) =
                                    complete_jsonl_record(&mut pending_provider_line, &line)
                                else {
                                    break;
                                };
                                let raw_line = record.trim();
                                let _ = watcher_capture.try_send(());
                                let message = extract_transcript_message("claude", raw_line);
                                if let Some(message) = message {
                                    if let Ok(mut watch_state) = watcher_watch_state.lock() {
                                        watch_state.push_file_transcript(message.clone());
                                    }
                                }
                                if let Some(event) = watcher_provider.parse_output(raw_line) {
                                    let mut waiting = log_waiting_for_permission
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if *waiting {
                                        match event {
                                            AgentEvent::UserQuery | AgentEvent::Generating => {
                                                if let Ok(parsed) =
                                                    serde_json::from_str::<serde_json::Value>(
                                                        line.trim(),
                                                    )
                                                {
                                                    let is_tool_result =
                                                        parsed.get("type").and_then(|v| v.as_str())
                                                            == Some("user")
                                                            && classify_claude_user_event(&parsed)
                                                                == ClaudeUserEventKind::ToolResult;
                                                    if is_tool_result {
                                                        *waiting = false;
                                                        apply_agent_status_event_with_policy(
                                                            &watcher_app,
                                                            &watcher_session,
                                                            event,
                                                            &watcher_current_status,
                                                            pty_status_event_policy_for_provider(
                                                                "claude",
                                                            ),
                                                        );
                                                    }
                                                }
                                            }
                                            AgentEvent::ModelResponse => {
                                                *waiting = false;
                                                apply_agent_status_event_with_policy(
                                                    &watcher_app,
                                                    &watcher_session,
                                                    event,
                                                    &watcher_current_status,
                                                    pty_status_event_policy_for_provider("claude"),
                                                );
                                            }
                                            AgentEvent::ActionRequired { .. } => {
                                                apply_agent_status_event_with_policy(
                                                    &watcher_app,
                                                    &watcher_session,
                                                    event,
                                                    &watcher_current_status,
                                                    pty_status_event_policy_for_provider("claude"),
                                                );
                                            }
                                            AgentEvent::TurnCompleted
                                            | AgentEvent::TurnInterrupted => {
                                                *waiting = false;
                                                apply_agent_status_event_with_policy(
                                                    &watcher_app,
                                                    &watcher_session,
                                                    event,
                                                    &watcher_current_status,
                                                    pty_status_event_policy_for_provider("claude"),
                                                );
                                            }
                                            AgentEvent::Init { .. }
                                            | AgentEvent::TurnStarted { .. }
                                            | AgentEvent::Unknown => {}
                                        }
                                    } else {
                                        apply_agent_event_with_policy(
                                            &watcher_app,
                                            &watcher_session,
                                            event,
                                            &watcher_query_count,
                                            &watcher_init_timestamp,
                                            &watcher_current_status,
                                            pty_status_event_policy_for_provider("claude"),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                watcher_profile.finish(0);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });

        if let Some(hook_event_log) = hook_event_log {
            let hook_app = app.clone();
            let hook_session = config.session_id.clone();
            let hook_runtime_generation = runtime_generation;
            let hook_accepted_sessions = claude_accepted_sessions(&config);
            let mut verdict_tracker = claude_verdict_launch
                .take()
                .map(|launch| launch.into_tracker(hook_accepted_sessions.clone()));
            let hook_current_status = current_status.clone();
            let hook_waiting_for_permission = waiting_for_permission.clone();

            std::thread::spawn(move || {
                let mut offset = 0;
                loop {
                    let current = hook_current_status
                        .lock()
                        .map(|s| s.clone())
                        .unwrap_or_else(|e| e.into_inner().clone());
                    if current == "Off" {
                        break;
                    }
                    let watcher_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                        crate::utils::runtime_profile::RuntimeMetric::ClaudeHookPoll,
                    );

                    if let Ok(mut file) = std::fs::File::open(&hook_event_log) {
                        if let Ok(metadata) = file.metadata() {
                            if metadata.len() < offset {
                                offset = 0;
                            }
                        }
                        if file.seek(std::io::SeekFrom::Start(offset)).is_ok() {
                            let mut reader = std::io::BufReader::new(file);
                            let mut line = String::new();
                            loop {
                                line.clear();
                                let read = reader.read_line(&mut line).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                crate::utils::runtime_profile::record_event(
                                    crate::utils::runtime_profile::RuntimeMetric::ProviderLogRead,
                                    read as u64,
                                );
                                offset += read as u64;
                                if let Ok(parsed) =
                                    serde_json::from_str::<serde_json::Value>(line.trim())
                                {
                                    if !hook_accepted_sessions.iter().any(|session_id| {
                                        claude_permission_hook_matches_session(&parsed, session_id)
                                    }) {
                                        continue;
                                    }
                                    if let Ok(mut waiting) = hook_waiting_for_permission.lock() {
                                        *waiting = true;
                                    }
                                    let tool_name = parsed
                                        .get("tool_name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("Tool approval required")
                                        .to_string();
                                    apply_agent_status_event(
                                        &hook_app,
                                        &hook_session,
                                        AgentEvent::ActionRequired {
                                            message: tool_name.clone(),
                                        },
                                        &hook_current_status,
                                    );
                                    let _ = hook_app.emit(
                                        "agent-json-event",
                                        serde_json::json!({
                                            "session_id": hook_session,
                                            "data": {
                                                "type": "system",
                                                "subtype": "permission_request",
                                                "tool_name": tool_name,
                                            }
                                        }),
                                    );
                                }
                            }
                        }
                    }

                    if let Some(tracker) = verdict_tracker.as_mut() {
                        for settled in tracker.poll() {
                            super::emit_settled_claude_completion(
                                &hook_app,
                                &hook_session,
                                hook_runtime_generation,
                                &settled,
                                tracker.dir().to_path_buf(),
                            );
                        }
                    }

                    watcher_profile.finish(0);
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            });
        }
    } else if config.provider == "antigravity" {
        let watcher_app = app.clone();
        let watcher_provider = provider.clone();
        let watcher_session = config.session_id.clone();
        let watcher_query_count = query_count.clone();
        let watcher_init_timestamp = init_timestamp.clone();
        let watcher_current_status = current_status.clone();
        let watcher_log_path = log_path.clone();
        let watcher_capture = capture_hint.clone();
        let watcher_config = config_lock.clone();
        let watcher_generation = runtime_generation;
        let watcher_watch_state = watch_state.clone();
        let watcher_skip_existing_log = is_restored;
        let watcher_workspace = provider_cwd.clone();
        let watcher_workspace_before = antigravity_workspace_before.clone();
        let watcher_database_baseline = antigravity_database_baseline;

        std::thread::spawn(move || {
            let mut offset: u64 = 0;
            let mut positioned_initial_log = !watcher_skip_existing_log;
            let mut last_conversation_id = String::new();
            let mut user_turn_receipt_tracker = AntigravityUserTurnReceiptTracker::default();
            let mut transcript_tracker = AntigravityTranscriptTracker::default();
            let mut database_watermark = None;
            loop {
                let current = watcher_current_status
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_else(|e| e.into_inner().clone());
                if current == "Off" {
                    break;
                }
                let watcher_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                    crate::utils::runtime_profile::RuntimeMetric::AntigravityWatcherPoll,
                );

                let home = AntigravityProvider::antigravity_home();
                let (conversation_id, captured_identity) = {
                    let cfg = watcher_config.lock().unwrap_or_else(|e| e.into_inner());
                    let existing = cfg
                        .resume_session
                        .as_ref()
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty());
                    let (conversation_id, capture_identity) = antigravity_watcher_conversation(
                        existing,
                        watcher_workspace_before.as_deref(),
                        || {
                            let excluded = cfg.antigravity_config().cleared_conversations;
                            home.as_ref().and_then(|home| {
                                AntigravityProvider::fresh_database_conversation_for_workspace(
                                    home,
                                    &watcher_workspace,
                                    &watcher_database_baseline,
                                    &excluded,
                                )
                                .or_else(|| {
                                    AntigravityProvider::verified_conversation_for_workspace(
                                        home,
                                        &watcher_workspace,
                                        &excluded,
                                    )
                                })
                            })
                        },
                    );
                    (conversation_id, capture_identity)
                };
                if captured_identity {
                    if let Some(id) = conversation_id.as_deref() {
                        if bind_first_runtime_identity(
                            &watcher_app,
                            &watcher_config,
                            watcher_generation,
                            id,
                            None,
                        )
                        .is_none()
                        {
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            continue;
                        }
                    }
                }

                let path = conversation_id.as_deref().and_then(|conversation_id| {
                    let cached = watcher_log_path
                        .lock()
                        .ok()
                        .and_then(|path| path.clone())
                        .filter(|path| last_conversation_id == conversation_id && path.is_file());
                    cached.or_else(|| {
                        home.as_ref().and_then(|home| {
                            AntigravityProvider::conversation_log_path(home, conversation_id)
                        })
                    })
                });

                if let Some(conversation_id) = conversation_id.as_deref() {
                    if last_conversation_id != conversation_id {
                        offset = 0;
                        positioned_initial_log = !watcher_skip_existing_log;
                        user_turn_receipt_tracker = AntigravityUserTurnReceiptTracker::default();
                        transcript_tracker = AntigravityTranscriptTracker::default();
                        database_watermark = None;
                        last_conversation_id = conversation_id.to_string();
                    }
                }

                let database_path = if path
                    .as_ref()
                    .is_some_and(|path| path.extension().is_some_and(|extension| extension == "db"))
                {
                    path.clone()
                } else if path.is_none() {
                    conversation_id.as_deref().and_then(|conversation_id| {
                        home.as_ref().and_then(|home| {
                            let database = AntigravityProvider::conversation_database_path(
                                home,
                                conversation_id,
                            );
                            database.is_file().then_some(database)
                        })
                    })
                } else {
                    None
                };

                if let Some(database_path) = database_path.as_ref() {
                    let observed_watermark = antigravity_database_watermark(database_path);
                    let source_changed = observed_watermark.is_none()
                        || database_watermark.as_ref() != observed_watermark.as_ref();
                    if source_changed {
                        // Preserve the watermark seen before the query. If the
                        // provider commits during this read, the next poll sees
                        // the newer file/WAL state and cannot miss that change.
                        database_watermark = observed_watermark;
                        if let Ok(latest_step_index) =
                            AntigravityProvider::latest_user_message_step_index(database_path)
                        {
                            if user_turn_receipt_tracker
                                .observe(latest_step_index, watcher_skip_existing_log)
                            {
                                apply_agent_event(
                                    &watcher_app,
                                    &watcher_session,
                                    AgentEvent::UserQuery,
                                    &watcher_query_count,
                                    &watcher_init_timestamp,
                                    &watcher_current_status,
                                );
                            }
                        }
                        if let Ok(messages) =
                            AntigravityProvider::conversation_messages_from_database_since(
                                database_path,
                                transcript_tracker.minimum_step_index(),
                            )
                        {
                            let projected =
                                transcript_tracker.observe(&messages, watcher_skip_existing_log);
                            if !projected.is_empty() {
                                if let Ok(mut watch_state) = watcher_watch_state.lock() {
                                    for message in projected {
                                        watch_state.push_file_transcript(message);
                                    }
                                }
                            }
                        }
                    }
                }

                if let (Some(_conversation_id), Some(path)) = (conversation_id, path) {
                    if let Ok(mut out) = watcher_log_path.lock() {
                        *out = Some(path.clone());
                    }
                    // Current Antigravity keeps interactive history in SQLite.
                    // The database projection above feeds live watch state; the
                    // streaming watcher below remains for legacy JSONL logs.
                    if path.extension().is_some_and(|extension| extension == "db") {
                        watcher_profile.finish(0);
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        continue;
                    }
                    if let Ok(mut file) = std::fs::File::open(&path) {
                        if let Ok(metadata) = file.metadata() {
                            if metadata.len() < offset {
                                offset = 0;
                                positioned_initial_log = true;
                            }
                            if !positioned_initial_log {
                                offset = metadata.len();
                                positioned_initial_log = true;
                            }
                        }
                        if file.seek(std::io::SeekFrom::Start(offset)).is_ok() {
                            let mut reader = std::io::BufReader::new(file);
                            let mut line = String::new();
                            loop {
                                line.clear();
                                let read = reader.read_line(&mut line).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                crate::utils::runtime_profile::record_event(
                                    crate::utils::runtime_profile::RuntimeMetric::ProviderLogRead,
                                    read as u64,
                                );
                                offset += read as u64;
                                let _ = watcher_capture.try_send(());
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(parsed) =
                                    serde_json::from_str::<serde_json::Value>(trimmed)
                                {
                                    let raw_line = parsed.to_string();
                                    if let Some(message) =
                                        extract_transcript_message("antigravity", &raw_line)
                                    {
                                        if let Ok(mut watch_state) = watcher_watch_state.lock() {
                                            watch_state.push_file_transcript(message);
                                        }
                                    }
                                    if let Some(event) = watcher_provider.parse_output(&raw_line) {
                                        apply_agent_event(
                                            &watcher_app,
                                            &watcher_session,
                                            event,
                                            &watcher_query_count,
                                            &watcher_init_timestamp,
                                            &watcher_current_status,
                                        );
                                    }
                                    let _ = watcher_app.emit(
                                        "agent-json-event",
                                        serde_json::json!({ "session_id": watcher_session, "data": parsed }),
                                    );
                                }
                            }
                        }
                    }
                }

                watcher_profile.finish(0);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });
    }

    // OpenCode creates a provider-owned session only once its interactive TUI
    // begins a turn. Capture that local identity instead of bootstrapping it
    // with an extra `opencode run` model request, then bind the listener that
    // was reserved before this same child was spawned.
    if config.provider == "opencode" && config.resume_session.is_none() {
        let mut fresh_opencode_http_plan = opencode_http_plan.take();
        let fresh_process_id = process_id;
        let fresh_runtime_generation = runtime_generation;
        let fresh_provider_generation = provider_generation;
        let fresh_broker = app_state.native_delivery.clone();
        let fresh_app = app.clone();
        let fresh_expected_folder = expected_folder.clone();
        let fresh_workspace = cwd.clone();
        let watcher_app = app.clone();
        let watcher_config = config_lock.clone();
        let watcher_current_status = current_status.clone();
        let watcher_workspace = cwd.clone();
        let watcher_session = config.session_id.clone();
        let started_after_ms = chrono::Utc::now().timestamp_millis();
        let mut discovery = OpenCodeSessionDiscovery::default();
        let mut pending_native_id = None;
        std::thread::spawn(move || loop {
            let current = watcher_current_status
                .lock()
                .map(|status| status.clone())
                .unwrap_or_default();
            if current == "Off" {
                break;
            }
            pending_native_id = pending_native_id.take().or_else(|| {
                discovery.poll(
                    &current,
                    &watcher_workspace,
                    started_after_ms,
                    &watcher_session,
                )
            });
            if let Some(provider_session_id) = pending_native_id.as_deref() {
                let binding_config = bind_first_runtime_identity(
                    &watcher_app,
                    &watcher_config,
                    fresh_runtime_generation,
                    provider_session_id,
                    Some(&fresh_expected_folder),
                );
                let Some(mut binding_config) = binding_config else {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                };
                let Some(plan) = fresh_opencode_http_plan.take() else {
                    break;
                };
                let Some(process_id) = fresh_process_id else {
                    tauri::async_runtime::block_on(
                        fresh_broker
                            .fail_opencode_http(&watcher_session, fresh_provider_generation),
                    );
                    break;
                };
                let provider_session_id = binding_config
                    .resume_session
                    .clone()
                    .expect("fresh OpenCode discovery set resume_session");
                let config_fingerprint = {
                    binding_config.folder = fresh_expected_folder.clone();
                    crate::delivery::native_broker::opencode_http_config_fingerprint(
                        &binding_config,
                        &fresh_workspace,
                    )
                };
                tauri::async_runtime::block_on(async move {
                    if let Err(error) = fresh_broker
                        .prepare_opencode_http(
                            &watcher_session,
                            fresh_provider_generation,
                            config_fingerprint.clone(),
                        )
                        .await
                    {
                        log_debug(&format!(
                            "[Wardian] OpenCode HTTP fresh owner preparation failed: {error}"
                        ));
                        fresh_broker
                            .fail_opencode_http(&watcher_session, fresh_provider_generation)
                            .await;
                        return;
                    }
                    register_opencode_http_after_launch(OpenCodeHttpLaunchContext {
                        app: fresh_app,
                        broker: fresh_broker,
                        agent_id: watcher_session,
                        plan,
                        provider_session_id,
                        process_id,
                        workspace: fresh_workspace,
                        config_fingerprint,
                        runtime_generation: fresh_runtime_generation,
                        provider_generation: fresh_provider_generation,
                    })
                    .await;
                });
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        });
    }

    // ── OpenCode log-file watcher ─────────────────────────────────────────
    {
        let mut cfg = config_lock.lock().unwrap();
        cfg.folder = expected_folder;
    }

    if publication == SpawnPublication::Synchronous {
        if let Some(guard) = codex_attach_guard.as_mut() {
            guard.attached();
        }
    }
    if let Some(launch) = claude_turn_ended {
        launch.observe(app.clone(), runtime_generation, current_status.clone());
    }
    gate.pi_bridge = pi_attachment.as_ref().map(|plan| plan.owner());
    let recovery_handoff = gate.recovery_heartbeat.as_ref().map(|_| {
        let (handoff, result) = tokio::sync::oneshot::channel();
        gate.recovery_handoff = Some(RecoveryLeaseHandoff {
            native_id: provider_spawn_session_identity(&config).to_owned(),
            result: handoff,
        });
        result
    });
    release_provider_spawn_lease_after_readiness(
        spawn_lease,
        current_status.clone(),
        config.session_id.clone(),
        spawn_bootstrap_complete,
        app.clone(),
        runtime_generation,
        gate,
    );
    if let Some(result) = recovery_handoff {
        result
            .await
            .map_err(|_| "Codex recovery lease watcher ended before handoff".to_string())??;
    }
    #[cfg(windows)]
    let job_object = job_object.or_else(|| child.take_recovery_job());
    let active = ActiveAgent {
        config: config_lock.clone(),
        child_process: Some(child.attached()),
        background_processes,
        memory_capability,
        runtime_generation: Some(runtime_generation),
        process_id,
        query_count,
        init_timestamp,
        last_query_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
        current_status: current_status.clone(),
        last_status_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        watch_state: watch_state.clone(),
        terminal_title,
        last_output_at,
        log_path,
        log_last_modified: std::sync::Arc::new(std::sync::Mutex::new(None)),
        #[cfg(windows)]
        job_object,
    };
    if publication == SpawnPublication::Provisional {
        codex_attachment_completion = codex_attachment.as_ref().map(|attachment| {
            CodexAttachmentCompletion::new(CodexAttachmentCompletionContext {
                app: app.clone(),
                session_id: config.session_id.clone(),
                provider_generation: attachment.generation,
                runtime_generation,
                process_id,
                config_lock,
                current_status: current_status.clone(),
                watch_state,
                native_delivery: app_state.native_delivery.clone(),
                codex_attachment_ready,
                codex_reader_alive,
                cleanup_guard: codex_attach_guard.take(),
            })
        });
    }
    Ok(SpawnedAgent {
        active,
        completion: codex_attachment_completion,
    })
}

pub async fn resize_pty(
    session_id: String,
    cols: u16,
    rows: u16,
    state: &AppState,
) -> Result<(), String> {
    if cols < 10 {
        return Ok(());
    }
    let geometry = wardian_core::models::TerminalGeometry { cols, rows };
    match state
        .terminal_sessions
        .resize_legacy(&session_id, geometry)
        .await
    {
        Ok(result)
            if result.decision.status
                == wardian_core::models::TerminalLeaseDecisionStatus::Accepted =>
        {
            Ok(())
        }
        Ok(result) => Err(format!(
            "Terminal resize lease rejected: {}",
            result
                .decision
                .reason
                .map(|reason| format!("{reason:?}"))
                .unwrap_or_else(|| "unknown".to_string())
        )),
        Err(crate::state::terminal_session::TerminalBrokerError::SessionNotFound) => {
            let agents = state.agents.lock().await;
            if !agents.contains_key(&session_id) {
                return Err(format!("Agent {} not found", session_id));
            }
            drop(agents);
            state
                .terminal_sessions
                .remember_deferred_geometry(&session_id, "legacy-resize-adapter", geometry)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
#[path = "spawn/pause_handoff_tests.rs"]
mod pause_handoff_tests;

#[cfg(test)]
#[path = "spawn/pi_startup_tests.rs"]
mod pi_startup_tests;

#[path = "spawn/pi_startup.rs"]
mod pi_startup;

#[path = "spawn/pi_history.rs"]
mod pi_history;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::pi::PiProvider;
    use wardian_core::models::{AgentProvider, CodexProviderConfig, ProviderConfig};

    async fn render_test_terminal_screen(
        broker: &std::sync::Arc<crate::state::terminal_session::TerminalSessionBroker>,
        session_id: &str,
        runtime_generation: u64,
        screen: &str,
    ) {
        let broker = broker.clone();
        let session_id = session_id.to_string();
        let output = format!("\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n")).into_bytes();
        tokio::task::spawn_blocking(move || {
            broker.process_output_blocking(&session_id, runtime_generation, output)
        })
        .await
        .unwrap()
        .unwrap();
    }

    pub(crate) fn start_recovery_registration_watcher_fixture<R: tauri::Runtime>(
        lease: crate::commands::agent::RecoveryRegistrationLease,
        config: &AgentConfig,
        app: AppHandle<R>,
        current_status: std::sync::Arc<std::sync::Mutex<String>>,
        generation: u64,
        publication: std::sync::Arc<RegistrationPublicationState>,
    ) -> (
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Receiver<Result<(), String>>,
    ) {
        let (result, handoff) = tokio::sync::oneshot::channel();
        let watcher = release_provider_spawn_lease_after_readiness(
            lease.lease,
            current_status,
            config.session_id.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            app,
            generation,
            SpawnPublicationGate {
                registration: Some(publication),
                recovery_heartbeat: Some(lease.heartbeat),
                recovery_handoff: Some(RecoveryLeaseHandoff {
                    native_id: provider_spawn_session_identity(config).to_owned(),
                    result,
                }),
                ..Default::default()
            },
        );
        (watcher, handoff)
    }

    #[tokio::test]
    async fn recovery_provisional_spawn_does_not_publish_idle_or_pid_to_offline_cli() {
        use wardian_core::db::{self, AgentUpsert};

        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            session_name: "provisional-recovery".into(),
            provider: "codex".into(),
            ..AgentConfig::default()
        };
        db::upsert_agent(&AgentUpsert {
            session_id: &config.session_id,
            session_name: &config.session_name,
            description: "",
            agent_class: "fixture",
            provider: "codex",
            workspace: None,
            project: None,
            is_off: false,
            created_at: None,
        })
        .unwrap();
        let lease = crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity(
            &config.session_id,
            &config.session_name,
            "codex",
            "",
            "fixture",
        )
        .unwrap();
        let publication = SpawnPublicationGate {
            registration: Some(std::sync::Arc::new(
                RegistrationPublicationState::for_recovery(
                    lease.owner().clone(),
                    config.session_id.clone(),
                    uuid::Uuid::new_v4().to_string(),
                ),
            )),
            ..SpawnPublicationGate::default()
        };
        let lookup = || {
            db::get_db_conn(|conn| {
                Ok(wardian_core::identity::resolve_by_name_or_uuid(
                    conn,
                    &config.session_id,
                )?)
            })
            .unwrap()
        };

        publication.persist_spawned_process(&config, Some(42_424));
        let provisional = lookup();
        assert_eq!(provisional.status, "unknown");
        assert_eq!(provisional.pid, None);

        SpawnPublicationGate::default().persist_spawned_process(&config, Some(42_424));
        let ordinary = lookup();
        assert_eq!(ordinary.status, "idle");
        assert_eq!(ordinary.pid, Some(42_424));
    }

    fn pi_log_baseline(
        session_dir: &std::path::Path,
        provider_session_id: &str,
    ) -> Option<PiLogBaseline> {
        let path = PiProvider::session_file(session_dir, provider_session_id)?;
        pi_log_baseline_for_path(path)
    }

    #[test]
    fn claude_jsonl_reader_waits_for_the_complete_record() {
        let mut pending = String::new();
        assert_eq!(complete_jsonl_record(&mut pending, r#"{"type":"res"#), None);
        assert_eq!(
            complete_jsonl_record(&mut pending, "ult\"}\n"),
            Some(r#"{"type":"result"}"#.to_string() + "\n")
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn pi_restore_keeps_the_saved_project_directory() {
        let dir = tempfile::tempdir().expect("test directory");
        let workspace = dir.path().join("workspace");
        let habitat = dir.path().join("habitat");
        let habitat_workspace = super::super::habitat_workspace_cwd(&habitat);
        let session = dir.path().join("session.jsonl");

        for saved in [&workspace, &habitat_workspace] {
            std::fs::write(
                &session,
                format!(
                    "{{\"type\":\"session\",\"id\":\"pi-test\",\"cwd\":{}}}\n",
                    serde_json::to_string(&saved.to_string_lossy()).expect("project path")
                ),
            )
            .expect("session header");
            assert_eq!(
                pi_session_project_cwd(
                    "pi-agent",
                    &workspace,
                    Some(&habitat),
                    Some(&session),
                    true
                ),
                saved.clone()
            );
            assert_eq!(
                interactive_provider_launch_cwd(
                    "pi",
                    "pi-agent",
                    Some(&habitat),
                    &workspace,
                    saved,
                    true,
                )
                .expect("launch path"),
                saved.clone()
            );
        }
    }

    #[test]
    fn pi_restore_rejects_an_unrelated_saved_project_directory() {
        let dir = tempfile::tempdir().expect("test directory");
        let workspace = dir.path().join("workspace");
        let habitat = dir.path().join("habitat");
        let session = dir.path().join("session.jsonl");
        std::fs::write(
            &session,
            "{\"type\":\"session\",\"id\":\"pi-test\",\"cwd\":\"C:/other-project\"}\n",
        )
        .expect("session header");
        assert_eq!(
            pi_session_project_cwd("pi-agent", &workspace, Some(&habitat), Some(&session), true),
            workspace
        );
    }

    #[cfg(windows)]
    #[test]
    fn fresh_pi_long_workspace_uses_habitat_project_identity() {
        let dir = tempfile::tempdir().expect("test directory");
        let workspace = dir.path().join("w".repeat(260));
        let habitat = dir.path().join("habitat");
        let habitat_workspace = super::super::habitat_workspace_cwd(&habitat);
        assert_eq!(
            pi_session_project_cwd("pi-agent", &workspace, Some(&habitat), None, false),
            habitat_workspace
        );
        // A Wardian agent may be restored before Pi writes its first JSONL.
        let provider_cwd =
            pi_session_project_cwd("pi-agent", &workspace, Some(&habitat), None, true);
        assert_eq!(provider_cwd, habitat_workspace);
        assert_eq!(
            interactive_provider_launch_cwd(
                "pi",
                "pi-agent",
                Some(&habitat),
                &workspace,
                &provider_cwd,
                false,
            )
            .expect("fresh Pi launch path"),
            habitat_workspace
        );
    }

    #[test]
    fn codex_status_log_session_does_not_use_latest_fallback() {
        let config = AgentConfig {
            provider: "codex".to_string(),
            resume_session: None,
            provider_config: ProviderConfig::Codex(CodexProviderConfig {
                cleared_provider_sessions: vec!["provider-session-1".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        };

        let log_session = codex_status_log_session(&config);

        assert_eq!(log_session, None);
        assert_eq!(config.resume_session, None);
        assert_eq!(
            config.codex_config().cleared_provider_sessions,
            vec!["provider-session-1".to_string()]
        );
    }

    #[test]
    fn claude_status_log_session_prefers_the_provider_identity() {
        let config = AgentConfig {
            provider: "claude".to_string(),
            session_id: "wardian-session".to_string(),
            resume_session: Some("provider-session".to_string()),
            fresh_provider_session_id: Some("fresh-provider-session".to_string()),
            ..Default::default()
        };

        assert_eq!(claude_status_log_session(&config), "provider-session");

        let fresh_config = AgentConfig {
            resume_session: None,
            ..config
        };
        assert_eq!(
            claude_status_log_session(&fresh_config),
            "fresh-provider-session"
        );
    }

    #[test]
    fn provider_spawn_lease_excludes_cross_process_execution_at_launch_boundary() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let now = chrono::Utc::now();
        let now_rfc3339 = now.to_rfc3339();
        let config = AgentConfig {
            session_id: "agent-1".into(),
            provider: "codex".into(),
            resume_session: Some("resume-1".into()),
            ..Default::default()
        };

        let spawn_lease =
            acquire_provider_spawn_lease_for_startup(&config).expect("spawn reservation");
        let background_lease = wardian_core::conversation_lease::ConversationLease {
            agent_id: config.session_id.clone(),
            provider: config.provider.clone(),
            resume_session: "resume-1".into(),
            owner_kind: "automation_run".into(),
            owner_id: "run-1".into(),
            acquisition_id: "background-acquisition".into(),
            owner_node_id: Some("agent-1".into()),
            mode: "background_resume".into(),
            started_at: now_rfc3339.clone(),
            heartbeat_at: now_rfc3339.clone(),
            expires_at: (now + chrono::Duration::minutes(5)).to_rfc3339(),
        };
        let outcome = wardian_core::conversation_lease::try_acquire_lease(
            background_lease.clone(),
            &now_rfc3339,
        )
        .expect("competing background acquisition");
        assert!(matches!(
            outcome,
            wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Conflict(_)
        ));

        drop(spawn_lease);
        wardian_core::conversation_lease::try_acquire_lease(background_lease.clone(), &now_rfc3339)
            .expect("background lease after launch reservation release");
        assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());
    }

    #[test]
    fn restore_admission_reclaims_a_dead_app_lease_while_ordinary_admission_does_not() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let now = chrono::Utc::now();
        let make_stale =
            |config: &AgentConfig, pid: u32| wardian_core::conversation_lease::ConversationLease {
                agent_id: config.session_id.clone(),
                provider: config.provider.clone(),
                resume_session: provider_spawn_session_identity(config).to_string(),
                owner_kind: "provider_spawn".into(),
                owner_id: format!("{pid}:{}", uuid::Uuid::new_v4()),
                acquisition_id: uuid::Uuid::new_v4().to_string(),
                owner_node_id: None,
                mode: "lifecycle_transition".into(),
                started_at: now.to_rfc3339(),
                heartbeat_at: now.to_rfc3339(),
                expires_at: (now + chrono::Duration::minutes(20)).to_rfc3339(),
            };

        let restore_config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "claude".into(),
            resume_session: Some("restore-session".into()),
            ..Default::default()
        };
        let dead_owner_pid = 987_654_321;
        let stale = make_stale(&restore_config, dead_owner_pid);
        wardian_core::conversation_lease::save_leases(std::slice::from_ref(&stale))
            .expect("persist isolated stale lease");
        let lease = acquire_provider_spawn_lease_for_restore_at_typed(
            &restore_config,
            now,
            None,
            |pid| pid == dead_owner_pid,
            |_| Ok(()),
        )
        .expect("restore should reclaim confirmed dead owner");
        let leases = wardian_core::conversation_lease::load_leases_checked().unwrap();
        assert!(!leases.contains(&stale));
        let acquired_owner = lease.owner().clone();
        assert!(leases.iter().any(|saved| saved.owner() == acquired_owner));
        drop(lease);

        let ordinary_config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "claude".into(),
            resume_session: Some("ordinary-session".into()),
            ..Default::default()
        };
        let stale = make_stale(&ordinary_config, dead_owner_pid);
        wardian_core::conversation_lease::save_leases(std::slice::from_ref(&stale))
            .expect("persist isolated stale lease");
        assert!(acquire_provider_spawn_lease_with_candidate_check_at_typed(
            &ordinary_config,
            now,
            None,
            |_| Ok(()),
        )
        .is_err());
        assert_eq!(
            wardian_core::conversation_lease::load_leases_checked().unwrap(),
            vec![stale]
        );
    }

    #[test]
    fn provider_spawn_candidate_still_blocks_after_lease_acquisition() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let config = AgentConfig {
            session_id: "candidate-blocked-agent".into(),
            provider: "codex".into(),
            resume_session: Some("candidate-blocked-session".into()),
            ..Default::default()
        };
        let candidate_check_ran = std::sync::atomic::AtomicBool::new(false);

        let error = acquire_provider_spawn_lease_with_candidate_check_at_typed(
            &config,
            chrono::Utc::now(),
            None,
            |checked_config| {
                assert_eq!(checked_config.session_id, config.session_id);
                candidate_check_ran.store(true, std::sync::atomic::Ordering::Release);
                Err("provider startup was withheld because a matching provider process candidate already exists (PID 42)".into())
            },
        )
        .expect_err("a process candidate must still block launch");

        assert!(error
            .to_string()
            .contains("process candidate already exists"));
        assert!(candidate_check_ran.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            wardian_core::conversation_lease::load_leases_checked()
                .expect("read lease store")
                .is_empty(),
            "failed candidate validation releases its temporary spawn lease"
        );
    }

    async fn failed_restore_placeholder(
        state: &crate::state::AppState,
        config: &AgentConfig,
    ) -> std::sync::Arc<std::sync::Mutex<String>> {
        let publication =
            crate::startup_restore::RestorePublication::begin(state, &config.session_id)
                .await
                .expect("initial restore claim");
        let status = publication
            .publish(
                state,
                crate::restored_agent_without_process(
                    config.clone(),
                    "Error",
                    "provider restore was withheld".into(),
                    None,
                    None,
                ),
            )
            .await;
        drop(publication);
        status
    }

    fn lifecycle_restore_lease(
        config: &AgentConfig,
        now: chrono::DateTime<chrono::Utc>,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> wardian_core::conversation_lease::ConversationLease {
        wardian_core::conversation_lease::ConversationLease {
            agent_id: config.session_id.clone(),
            provider: config.provider.clone(),
            resume_session: config.resume_session.clone().unwrap_or_default(),
            owner_kind: "agent_lifecycle".into(),
            owner_id: "resume:restore-retry-fixture".into(),
            acquisition_id: "restore-retry-acquisition".into(),
            owner_node_id: None,
            mode: "lifecycle_transition".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: expires_at.to_rfc3339(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn restore_retry_acquires_spawn_lease_after_previous_restore_owner_releases() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let now = chrono::Utc::now();
        let expires_at = now + chrono::Duration::seconds(60);
        let mut initial_lease = lifecycle_restore_lease(&config, now, expires_at);
        initial_lease.owner_kind = "provider_spawn".into();
        initial_lease.owner_id = "81884:stale-restore-attempt".into();
        wardian_core::conversation_lease::try_acquire_lease(
            initial_lease.clone(),
            &now.to_rfc3339(),
        )
        .expect("persist initial lifecycle lease");
        let conflict = acquire_provider_spawn_lease_with_candidate_check_at_typed(
            &config,
            now,
            None,
            check_provider_spawn_candidates,
        )
        .expect_err("the active lifecycle lease must block the first restore attempt");
        let conflict_lease = conflict
            .conflict_lease()
            .expect("provider admission returns the exact conflicting lease");
        let retry_lease =
            crate::startup_restore::retryable_lifecycle_restore_lease(&config, conflict_lease)
                .expect("active lifecycle lease schedules the retry");
        let state = std::sync::Arc::new(crate::state::AppState::new());
        let expected_status = failed_restore_placeholder(&state, &config).await;
        assert_eq!(*expected_status.lock().unwrap(), "Error");
        let expected_config = config.clone();
        let task_config = config.clone();
        let task_state = state.clone();
        let retry_now = now + chrono::Duration::milliseconds(1);
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_for_task = attempts.clone();
        let task_status = expected_status.clone();
        let retry = tokio::spawn(async move {
            crate::startup_restore::retry_once_after_lifecycle_lease_clear(
                &task_state,
                &expected_config,
                &task_status,
                move || async move {
                    wardian_core::conversation_lease::release_lease_owner_persisted(
                        &retry_lease.owner(),
                    )
                    .expect("release the previous lifecycle operation");
                    true
                },
                || async { Some(()) },
                move |publication, ()| async move {
                    attempts_for_task.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                    let acquired = acquire_provider_spawn_lease_with_candidate_check_at_typed(
                        &task_config,
                        retry_now,
                        None,
                        check_provider_spawn_candidates,
                    );
                    drop(publication);
                    acquired.map(drop).map_err(|error| error.to_string())
                },
            )
            .await
        });

        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        assert!(retry.await.unwrap().expect("retry attempt").is_ok());
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Acquire), 1);
        let leases =
            wardian_core::conversation_lease::load_leases_checked().expect("read lease store");
        assert!(wardian_core::conversation_lease::find_active_conflict(
            &leases,
            &config.session_id,
            config.resume_session.as_deref().unwrap_or_default(),
            &retry_now.to_rfc3339(),
        )
        .is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn clear_restore_retry_candidate_check_still_blocks_after_the_wait() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let now = chrono::Utc::now();
        let expires_at = now + chrono::Duration::seconds(60);
        let mut initial_lease = lifecycle_restore_lease(&config, now, expires_at);
        initial_lease.owner_id = format!("clear:{}", uuid::Uuid::new_v4());
        wardian_core::conversation_lease::try_acquire_lease(
            initial_lease.clone(),
            &now.to_rfc3339(),
        )
        .expect("persist initial lifecycle lease");
        let retry_lease =
            crate::startup_restore::retryable_lifecycle_restore_lease(&config, &initial_lease)
                .expect("active lifecycle lease schedules the retry");
        let released_owner = retry_lease.owner();
        let state = std::sync::Arc::new(crate::state::AppState::new());
        let expected_status = failed_restore_placeholder(&state, &config).await;
        let expected_config = config.clone();
        let task_config = config.clone();
        let task_state = state.clone();
        let retry_now = now + chrono::Duration::milliseconds(1);
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_for_task = attempts.clone();
        let task_status = expected_status.clone();
        let retry = tokio::spawn(async move {
            crate::startup_restore::retry_once_after_lifecycle_lease_clear(
                &task_state,
                &expected_config,
                &task_status,
                move || async move {
                    wardian_core::conversation_lease::release_lease_owner_persisted(
                        &released_owner,
                    )
                    .expect("release the previous lifecycle operation");
                    true
                },
                || async { Some(()) },
                move |publication, ()| async move {
                    attempts_for_task.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                    let error = acquire_provider_spawn_lease_with_candidate_check_at_typed(
                        &task_config,
                        retry_now,
                        Some(&retry_lease),
                        |_| {
                            Err("provider startup was withheld because a matching provider process candidate already exists (PID 42)".into())
                        },
                    )
                    .expect_err("the candidate check must still block launch")
                    .to_string();
                    drop(publication);
                    error
                },
            )
            .await
        });

        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        let error = retry.await.unwrap().expect("retry attempt");
        assert!(error.contains("process candidate already exists"));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Acquire), 1);
        let leases =
            wardian_core::conversation_lease::load_leases_checked().expect("read lease store");
        assert!(wardian_core::conversation_lease::find_active_conflict(
            &leases,
            &config.session_id,
            config.resume_session.as_deref().unwrap_or_default(),
            &retry_now.to_rfc3339(),
        )
        .is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn codex_recovery_lease_renews_while_owner_preparation_is_parked() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            session_name: "parked-recovery".into(),
            provider: "codex".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let lease = crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity(
            &config.session_id,
            &config.session_name,
            "codex",
            "",
            "fixture",
        )
        .unwrap();
        let owner = lease.owner().clone();
        let heartbeat = std::sync::Arc::new(
            crate::commands::agent::LifecycleLeaseHeartbeat::start_codex_recovery(owner.clone()),
        );
        let read_lease = || {
            wardian_core::conversation_lease::load_leases_checked()
                .unwrap()
                .into_iter()
                .find(|lease| lease.owner() == owner)
                .unwrap()
        };
        let (entered, parked) = tokio::sync::oneshot::channel();
        let (release, continue_preparation) = tokio::sync::oneshot::channel();
        let preparation = prepare_codex_owner_after_reservation(
            &config,
            Some(lease),
            Some(&heartbeat),
            false,
            || async {
                entered.send(()).unwrap();
                continue_preparation.await.unwrap();
                Ok(())
            },
        );
        let observe = async {
            parked.await.unwrap();
            let before = read_lease();
            assert_eq!(
                Some(before.resume_session.as_str()),
                config.resume_session.as_deref()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            tokio::time::advance(std::time::Duration::from_secs(61)).await;
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            let after = read_lease();
            release.send(()).unwrap();
            (before, after)
        };
        let (result, (before, after)) = tokio::join!(preparation, observe);
        let (lease, ()) = result.unwrap();
        assert!(
            chrono::DateTime::parse_from_rfc3339(&after.expires_at).unwrap()
                > chrono::DateTime::parse_from_rfc3339(&before.expires_at).unwrap(),
            "the exact retargeted acquisition must renew while owner preparation waits",
        );
        assert_eq!(before.owner(), after.owner());
        assert_eq!(before.resume_session, after.resume_session);

        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let registration = std::sync::Arc::new(RegistrationPublicationState::default());
        let weak_heartbeat = std::sync::Arc::downgrade(&heartbeat);
        let (handoff, joined) = tokio::sync::oneshot::channel();
        let watcher = release_provider_spawn_lease_after_readiness(
            lease,
            std::sync::Arc::new(std::sync::Mutex::new("Booting".into())),
            config.session_id,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            app.handle().clone(),
            1,
            SpawnPublicationGate {
                registration: Some(registration.clone()),
                recovery_heartbeat: Some(heartbeat),
                recovery_handoff: Some(RecoveryLeaseHandoff {
                    native_id: config.resume_session.unwrap(),
                    result: handoff,
                }),
                ..Default::default()
            },
        );
        joined.await.unwrap().unwrap();
        assert!(weak_heartbeat.upgrade().is_none());
        let handoff_lease = read_lease();
        std::thread::sleep(std::time::Duration::from_millis(10));
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        let watcher_lease = read_lease();
        assert!(
            chrono::DateTime::parse_from_rfc3339(&watcher_lease.expires_at).unwrap()
                > chrono::DateTime::parse_from_rfc3339(&handoff_lease.expires_at).unwrap()
        );
        assert_eq!(watcher_lease.owner(), owner);
        assert_eq!(watcher_lease.resume_session, before.resume_session);
        registration.fail();
        watcher.await.unwrap();
    }

    #[tokio::test]
    async fn codex_native_owner_preparation_runs_only_after_spawn_reservation() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "codex".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let (mut lease, owner) =
            prepare_codex_owner_after_reservation(&config, None, None, false, || async {
                let leases = wardian_core::conversation_lease::load_leases_checked()?;
                assert!(leases.iter().any(|entry| {
                    entry.agent_id == config.session_id && entry.mode == "lifecycle_transition"
                }));
                Ok("prepared")
            })
            .await
            .expect("prepare after reservation");
        assert_eq!(owner, "prepared");
        lease.release().expect("release test reservation");

        let now = chrono::Utc::now();
        let background = wardian_core::conversation_lease::ConversationLease {
            agent_id: config.session_id.clone(),
            provider: config.provider.clone(),
            resume_session: config.resume_session.clone().unwrap(),
            owner_kind: "automation_run".into(),
            owner_id: "other-writer".into(),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: None,
            mode: "background_resume".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(5)).to_rfc3339(),
        };
        assert!(matches!(
            wardian_core::conversation_lease::try_acquire_lease(background, &now.to_rfc3339())
                .expect("competing writer lease"),
            wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Acquired
        ));
        let prepared = std::sync::atomic::AtomicBool::new(false);
        let result = prepare_codex_owner_after_reservation(&config, None, None, false, || async {
            prepared.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        })
        .await;
        assert!(result.is_err());
        assert!(!prepared.load(std::sync::atomic::Ordering::Acquire));

        let cancelled_config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "codex".into(),
            resume_session: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            prepare_codex_owner_after_reservation(&cancelled_config, None, None, false, || async {
                std::future::pending::<Result<(), String>>().await
            }),
        )
        .await;
        assert!(cancelled.is_err());
        assert!(wardian_core::conversation_lease::load_leases_checked()
            .expect("retained lease after cancellation")
            .iter()
            .any(|entry| entry.agent_id == cancelled_config.session_id
                && entry.mode == "lifecycle_transition"));
    }

    #[tokio::test]
    async fn active_persisted_headless_lease_keeps_restore_headless_and_blocks_spawn() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            session_name: "restore-active-headless".into(),
            provider: "codex".into(),
            resume_session: Some("resume-1".into()),
            ..Default::default()
        };
        wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
            session_id: &config.session_id,
            session_name: &config.session_name,
            description: "",
            agent_class: "Coder",
            provider: &config.provider,
            workspace: None,
            project: None,
            is_off: false,
            created_at: None,
        })
        .expect("insert isolated persisted agent");
        wardian_core::db::update_agent_status(&config.session_id, "Processing...", Some(424242))
            .expect("persist old PID");

        let now = chrono::Utc::now();
        let lease = wardian_core::conversation_lease::ConversationLease {
            agent_id: config.session_id.clone(),
            provider: config.provider.clone(),
            resume_session: "resume-1".into(),
            owner_kind: "automation_run".into(),
            owner_id: "run-1".into(),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: Some(config.session_id.clone()),
            mode: "background_resume".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(5)).to_rfc3339(),
        };
        assert!(matches!(
            wardian_core::conversation_lease::try_acquire_lease(lease.clone(), &now.to_rfc3339())
                .expect("persist active headless lease"),
            wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Acquired
        ));

        let leases = wardian_core::conversation_lease::load_leases_checked()
            .expect("read active headless lease");
        crate::reconcile_headless_agents(&leases)
            .await
            .expect("reconcile active headless execution");
        let persisted = wardian_core::db::get_all_agents()
            .expect("read reconciled agents")
            .into_iter()
            .find(|agent| agent.session_id == config.session_id)
            .expect("reconciled agent exists");
        assert_eq!(persisted.last_status.as_deref(), Some("Headless"));
        assert_eq!(persisted.last_pid, None);
        assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());
    }

    #[test]
    fn provider_spawn_lease_waits_for_readiness_or_terminal_failure() {
        for status in ["Starting", "Processing", "Action Needed"] {
            assert!(
                !provider_spawn_lease_should_release(status),
                "lease must remain while provider status is {status}"
            );
        }
        for status in ["Idle", "Error", "Off"] {
            assert!(
                provider_spawn_lease_should_release(status),
                "lease should release after provider status is {status}"
            );
        }
    }

    #[test]
    fn native_mock_init_shape_parses_across_pty_chunks_and_confirms_bootstrap() {
        let provider_session = "e2e-remote-gateway-diagnostic";
        let config = std::sync::Arc::new(std::sync::Mutex::new(AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some(provider_session.into()),
            ..Default::default()
        }));
        let init_timestamp = std::sync::Arc::new(std::sync::Mutex::new(None));
        let bootstrap = std::sync::atomic::AtomicBool::new(false);
        // The native fixture writes an Init JSON line followed by a ready
        // marker. Split the JSON where a PTY read may end.
        let first = format!(
            "\x1b[0m{{\"type\":\"init\",\"session_id\":\"{provider_session}\",\"timestamp\":\"2026-09-24T00:00:00.000Z\""
        );
        let mut current_line = first;
        assert!(serde_json::Deserializer::from_str(
            &current_line[current_line.find('{').unwrap()..]
        )
        .into_iter::<serde_json::Value>()
        .next()
        .is_none_or(|result| result.is_err()));
        current_line.push_str("}\r\nREMOTE_BROKER_READY\r\n");
        let json_start = current_line.find('{').expect("Init object start");
        let mut stream = serde_json::Deserializer::from_str(&current_line[json_start..])
            .into_iter::<serde_json::Value>();
        let raw = stream
            .next()
            .expect("complete Init")
            .expect("valid Init")
            .to_string();
        let event = crate::providers::MockProvider::new()
            .parse_output(&raw)
            .expect("mock Init event");
        assert_eq!(
            handle_provider_init_with_spawn_lease(
                "mock",
                &event,
                &config,
                &init_timestamp,
                &bootstrap,
            ),
            Ok(ProviderIdentityOutcome::Confirmed)
        );
        assert!(bootstrap.load(std::sync::atomic::Ordering::Acquire));
    }

    #[tokio::test]
    async fn validated_mock_init_releases_spawn_lease_only_after_exact_publication() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some("mock-provider-session".into()),
            ..Default::default()
        };
        let spawn_lease =
            acquire_provider_spawn_lease_for_startup(&config).expect("spawn reservation");
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let current_status = std::sync::Arc::new(std::sync::Mutex::new("Starting".to_string()));
        let config_lock = std::sync::Arc::new(std::sync::Mutex::new(config.clone()));
        let init_timestamp = std::sync::Arc::new(std::sync::Mutex::new(None));
        let bootstrap_complete = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        release_provider_spawn_lease_after_readiness(
            spawn_lease,
            current_status.clone(),
            config.session_id.clone(),
            bootstrap_complete.clone(),
            app.handle().clone(),
            7,
            SpawnPublicationGate::default(),
        );
        let provider = crate::providers::MockProvider::new();
        let rejected = provider
            .parse_output(r#"{"type":"init","session_id":"other-session"}"#)
            .expect("mock Init event");

        assert!(handle_provider_init_with_spawn_lease(
            "mock",
            &rejected,
            &config_lock,
            &init_timestamp,
            &bootstrap_complete,
        )
        .is_err());
        assert!(!bootstrap_complete.load(std::sync::atomic::Ordering::Acquire));
        assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());

        let accepted = provider
            .parse_output(r#"{"type":"init","session_id":"mock-provider-session"}"#)
            .expect("mock Init event");
        assert!(matches!(
            handle_provider_init_with_spawn_lease(
                "mock",
                &accepted,
                &config_lock,
                &init_timestamp,
                &bootstrap_complete,
            ),
            Ok(ProviderIdentityOutcome::Confirmed)
        ));
        assert!(!mock_init_confirms_bootstrap(
            "mock",
            ProviderIdentityOutcome::Captured,
            &accepted,
            Some("mock-provider-session"),
        ));
        assert!(bootstrap_complete.load(std::sync::atomic::Ordering::Acquire));
        assert!(!provider_spawn_lease_should_release("Starting"));
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        assert!(
            acquire_provider_spawn_lease_for_startup(&config).is_err(),
            "Init before publication must keep the lease"
        );
        *current_status.lock().unwrap() = "Idle".to_string();
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        assert!(
            acquire_provider_spawn_lease_for_startup(&config).is_err(),
            "Idle before publication must keep the lease"
        );
        *current_status.lock().unwrap() = "Error".to_string();
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        assert!(
            acquire_provider_spawn_lease_for_startup(&config).is_err(),
            "a failed replacement before publication retains uncertain ownership"
        );
        *current_status.lock().unwrap() = "Starting".to_string();

        let mut published = agent_without_pty();
        published.config = config_lock;
        published.current_status = current_status;
        published.runtime_generation = Some(6);
        app.state::<AppState>()
            .agents
            .lock()
            .await
            .insert(config.session_id.clone(), published);
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        assert!(
            acquire_provider_spawn_lease_for_startup(&config).is_err(),
            "another runtime generation must not release the lease"
        );
        app.state::<AppState>()
            .agents
            .lock()
            .await
            .get_mut(&config.session_id)
            .unwrap()
            .runtime_generation = Some(7);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while wardian_core::conversation_lease::load_leases_checked()
            .expect("lease store")
            .iter()
            .any(|lease| lease.owner_kind == "provider_spawn")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "lease stayed reserved"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        let _replacement = acquire_provider_spawn_lease_for_startup(&config)
            .expect("validated and published mock runtime releases its reservation");
    }

    #[tokio::test]
    async fn startup_queue_wake_waits_for_readiness_and_lease_then_dispatches_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tauri::Manager;
        use tokio::sync::mpsc;
        use wardian_core::control::{ProviderInputReadiness, ProviderReadyEvidence};

        let home = crate::control::test_support::TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        for (case, ready_before_release, provider_event_first) in [
            ("ready-first", true, false),
            ("release-first", false, false),
            ("provisional-idle", false, false),
            ("provider-event-first", false, true),
        ] {
            let session_id = format!("startup-queue-{case}");
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let state = app.state::<AppState>();
            let runtime_generation = state
                .terminal_sessions
                .start_or_replace_runtime(
                    &session_id,
                    crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| {
                        Ok(())
                    }),
                    wardian_core::models::TerminalGeometry {
                        cols: 100,
                        rows: 30,
                    },
                )
                .await
                .unwrap();
            let config = AgentConfig {
                session_id: session_id.clone(),
                session_name: session_id.clone(),
                provider: "mock".into(),
                folder: home.path().to_string_lossy().into_owned(),
                resume_session: Some(format!("mock-{case}")),
                ..Default::default()
            };
            let status = std::sync::Arc::new(std::sync::Mutex::new("Idle".to_string()));
            let mut recipient = agent_without_pty();
            recipient.config = std::sync::Arc::new(std::sync::Mutex::new(config.clone()));
            recipient.current_status = status.clone();
            recipient.runtime_generation = Some(runtime_generation);
            let sender = agent_without_pty();
            {
                let mut sender_config = sender.config.lock().unwrap();
                sender_config.session_id = "startup-queue-sender".into();
                sender_config.session_name = "Startup queue sender".into();
            }
            {
                let mut agents = state.agents.lock().await;
                agents.insert(session_id.clone(), recipient);
                agents.insert("startup-queue-sender".into(), sender);
            }
            let ready = state
                .interactions
                .start_provider_input_generation(
                    &session_id,
                    ProviderInputReadiness::Ready,
                    Some(ProviderReadyEvidence::PromptDetected),
                )
                .await;
            if provider_event_first {
                state
                    .interactions
                    .record_provider_input_status_observation(
                        &session_id,
                        1,
                        ready.generation,
                        ProviderInputReadiness::Ready,
                        Some(ProviderReadyEvidence::ProviderEvent),
                    )
                    .await;
                assert_eq!(
                    state
                        .interactions
                        .provider_input_state(&session_id)
                        .await
                        .unwrap()
                        .ready_evidence,
                    Some(ProviderReadyEvidence::ProviderEvent)
                );
            }
            let admitted = state
                .interactions
                .admit_agent_message(wardian_core::db::agent_messaging::Admission {
                    sender: "startup-queue-sender",
                    recipient: &session_id,
                    message: "deliver once after startup lease release",
                    idempotency_key: None,
                    task: true,
                    generation: ready.generation,
                })
                .await
                .unwrap();
            let dispatch_count = std::sync::Arc::new(AtomicUsize::new(0));
            let callback_count = dispatch_count.clone();
            let app_for_dispatch = app.handle().clone();
            let recipient_for_dispatch = session_id.clone();
            let (dispatch_done_tx, dispatch_done_rx) = tokio::sync::oneshot::channel();
            let dispatch_done = std::sync::Arc::new(std::sync::Mutex::new(Some(dispatch_done_tx)));
            let dispatch_done_for_callback = dispatch_done.clone();
            let wake = std::sync::Arc::new(StartupReadinessLeaseWake {
                input_generation: ready.generation,
                published: std::sync::atomic::AtomicBool::new(ready_before_release),
                lease_released: std::sync::atomic::AtomicBool::new(false),
                dispatch_claimed: std::sync::atomic::AtomicBool::new(false),
                dispatch: std::sync::Arc::new(move || {
                    callback_count.fetch_add(1, Ordering::AcqRel);
                    let app = app_for_dispatch.clone();
                    let recipient = recipient_for_dispatch.clone();
                    let done = dispatch_done_for_callback.clone();
                    tauri::async_runtime::spawn(async move {
                        let state = app.state::<AppState>();
                        crate::control::dispatch_agent_messaging_from_status_observation(
                            None, &state, &recipient,
                        )
                        .await;
                        if let Ok(mut done) = done.lock() {
                            if let Some(done) = done.take() {
                                let _ = done.send(());
                            }
                        }
                    });
                }),
            });
            let mut lease = acquire_provider_spawn_lease_for_startup(&config).unwrap();
            let owner = lease.owner().clone();
            if case == "release-first" {
                lease.release().expect("release exact startup lease");
                wake.lease_released.store(true, Ordering::Release);
            } else {
                let watcher = release_provider_spawn_lease_after_readiness(
                    lease,
                    status.clone(),
                    session_id.clone(),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    app.handle().clone(),
                    runtime_generation,
                    SpawnPublicationGate {
                        startup_ready_wake: Some(wake.clone()),
                        ..Default::default()
                    },
                );
                if case == "provisional-idle" {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    assert!(
                        wardian_core::conversation_lease::load_leases_checked()
                            .unwrap()
                            .iter()
                            .any(|lease| lease.owner() == owner),
                        "visible Idle cannot release the lease before readiness commits"
                    );
                    assert_eq!(dispatch_count.load(Ordering::Acquire), 0);
                    wake.published.store(true, Ordering::Release);
                } else if case == "provider-event-first" {
                    // The scheduled Idle status observation can replace the
                    // prompt evidence before readiness and lease release meet.
                    wake.published.store(true, Ordering::Release);
                }
                tokio::time::timeout(std::time::Duration::from_secs(3), watcher)
                    .await
                    .expect("startup lease watcher releases the published runtime")
                    .expect("startup lease watcher completes");
            }
            assert!(
                !wardian_core::conversation_lease::load_leases_checked()
                    .unwrap()
                    .iter()
                    .any(|lease| lease.owner() == owner),
                "the exact startup lease is released before the queue opportunity"
            );

            if case == "release-first" {
                assert_eq!(dispatch_count.load(Ordering::Acquire), 0);
                wake.published.store(true, Ordering::Release);
                wake_after_startup_lease_release(
                    &state,
                    &session_id,
                    &status,
                    runtime_generation,
                    &wake,
                )
                .await;
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), dispatch_done_rx)
                .await
                .expect("canonical queue dispatch completes")
                .expect("dispatch completion signal");
            wake_after_startup_lease_release(
                &state,
                &session_id,
                &status,
                runtime_generation,
                &wake,
            )
            .await;
            assert_eq!(dispatch_count.load(Ordering::Acquire), 1);
            let mut submitted = Vec::new();
            while let Ok(bytes) = input_rx.try_recv() {
                submitted.extend(bytes);
            }
            let submitted = String::from_utf8(submitted).unwrap();
            assert_eq!(
                submitted
                    .matches("deliver once after startup lease release")
                    .count(),
                1,
                "case={case}: the exact queued payload is submitted once"
            );
            assert_eq!(
                submitted.bytes().filter(|byte| *byte == b'\r').count(),
                1,
                "case={case}: the composer submit key is sent once"
            );
            assert_eq!(
                wardian_core::db::agent_messaging::with_db(|conn| {
                    Ok(conn.query_row(
                        "SELECT owner FROM agent_message_delivery WHERE interaction_id=?1",
                        [&admitted.record.id],
                        |row| row.get::<_, String>(0),
                    )?)
                })
                .unwrap(),
                "uncertain",
                "the isolated PTY proves one submit, but has no provider receipt"
            );
        }
    }

    #[tokio::test]
    async fn unpublished_replacement_failure_stops_renewal_but_keeps_fence_until_expiry() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some("failed-provider-session".into()),
            ..Default::default()
        };
        let lease = acquire_provider_spawn_lease_for_startup(&config).expect("spawn reservation");
        let owner = lease.owner().clone();
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = release_provider_spawn_lease_after_readiness(
            lease,
            std::sync::Arc::new(std::sync::Mutex::new("Error".to_string())),
            config.session_id.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            app.handle().clone(),
            9,
            SpawnPublicationGate {
                unpublished_failure: Some(failed.clone()),
                registration: None,
                ..Default::default()
            },
        );
        assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());
        failed.store(true, std::sync::atomic::Ordering::Release);
        tokio::time::timeout(std::time::Duration::from_secs(2), watcher)
            .await
            .expect("watcher stops after unpublished failure")
            .expect("watcher completed");
        let retained = wardian_core::conversation_lease::load_leases_checked()
            .expect("retained lease")
            .into_iter()
            .find(|lease| lease.owner() == owner)
            .expect("uncertain lease remains persisted");
        assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());

        let retry_at = chrono::DateTime::parse_from_rfc3339(&retained.expires_at)
            .unwrap()
            .with_timezone(&chrono::Utc)
            + chrono::Duration::seconds(1);
        let mut retry = retained;
        retry.owner_id = "retry-after-expiry".into();
        retry.acquisition_id = uuid::Uuid::new_v4().to_string();
        retry.started_at = retry_at.to_rfc3339();
        retry.heartbeat_at = retry.started_at.clone();
        retry.expires_at = (retry_at + PROVIDER_SPAWN_LEASE_DURATION).to_rfc3339();
        assert!(matches!(
            wardian_core::conversation_lease::try_acquire_lease(retry, &retry_at.to_rfc3339())
                .expect("retry after expiry"),
            wardian_core::conversation_lease::ConversationLeaseAcquireOutcome::Acquired
        ));
    }

    #[tokio::test]
    async fn cancelled_caller_after_watcher_handoff_retains_finite_spawn_lease() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            provider: "mock".into(),
            resume_session: Some("cancelled-publication".into()),
            ..Default::default()
        };
        let lease = acquire_provider_spawn_lease_for_startup(&config).expect("spawn reservation");
        let owner = lease.owner().clone();
        let original_expiry = wardian_core::conversation_lease::load_leases_checked()
            .unwrap()
            .into_iter()
            .find(|entry| entry.owner() == owner)
            .unwrap()
            .expires_at;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let app_handle = app.handle().clone();
        let (ready, received) = tokio::sync::oneshot::channel();
        let caller = tokio::spawn(async move {
            let disposition = SpawnPublicationDisposition::new();
            let watcher = release_provider_spawn_lease_after_readiness(
                lease,
                std::sync::Arc::new(std::sync::Mutex::new("Starting".to_string())),
                config.session_id,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                app_handle,
                9,
                SpawnPublicationGate {
                    unpublished_failure: Some(disposition.failure_signal()),
                    registration: None,
                    ..Default::default()
                },
            );
            ready.send(watcher).unwrap();
            std::future::pending::<()>().await;
        });
        let watcher = received.await.expect("watcher handoff");
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        tokio::time::timeout(std::time::Duration::from_secs(2), watcher)
            .await
            .expect("cancelled publication stops watcher renewal")
            .expect("watcher completed");
        let retained = wardian_core::conversation_lease::load_leases_checked()
            .unwrap()
            .into_iter()
            .find(|entry| entry.owner() == owner)
            .expect("uncertain provider lease remains");
        assert_eq!(retained.expires_at, original_expiry);
    }

    #[tokio::test]
    async fn registration_waits_for_commit_and_failed_publication_stops_renewal() {
        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        for (kind, fail) in [
            ("ordinary", false),
            ("ordinary", true),
            ("provisional", false),
            ("provisional", true),
        ] {
            let config = AgentConfig {
                session_id: uuid::Uuid::new_v4().to_string(),
                provider: "mock".into(),
                resume_session: Some(format!("{kind}-{fail}-registration")),
                ..Default::default()
            };
            let lease =
                acquire_provider_spawn_lease_for_startup(&config).expect("registration lease");
            let owner = lease.owner().clone();
            let publication = std::sync::Arc::new(RegistrationPublicationState::default());
            let status = std::sync::Arc::new(std::sync::Mutex::new("Idle".to_string()));
            let mut agent = agent_without_pty();
            agent.config = std::sync::Arc::new(std::sync::Mutex::new(config.clone()));
            agent.current_status = status.clone();
            agent.runtime_generation = Some(42);
            app.state::<AppState>()
                .agents
                .lock()
                .await
                .insert(config.session_id.clone(), agent);
            let watcher = release_provider_spawn_lease_after_readiness(
                lease,
                status,
                config.session_id.clone(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                app.handle().clone(),
                42,
                SpawnPublicationGate {
                    unpublished_failure: None,
                    registration: Some(publication.clone()),
                    ..Default::default()
                },
            );
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            assert!(
                acquire_provider_spawn_lease_for_startup(&config).is_err(),
                "{kind} Idle before registration commit must retain exclusion"
            );
            if fail {
                publication.fail();
            } else {
                publication.commit();
            }
            tokio::time::timeout(std::time::Duration::from_secs(2), watcher)
                .await
                .expect("watcher disposition")
                .expect("watcher completed");
            let persisted = wardian_core::conversation_lease::load_leases_checked()
                .expect("lease store")
                .into_iter()
                .find(|lease| lease.owner() == owner);
            assert_eq!(persisted.is_some(), fail, "{kind} publication disposition");
            if fail {
                assert!(acquire_provider_spawn_lease_for_startup(&config).is_err());
            }
        }
    }

    #[tokio::test]
    async fn orphan_marked_python_server_does_not_block_restore_or_get_terminated() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};

        struct OwnedTestServer(Child);

        impl Drop for OwnedTestServer {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let _home = crate::control::test_support::TestWardianHome::new_async().await;
        let config = AgentConfig {
            session_id: uuid::Uuid::new_v4().to_string(),
            session_name: "restore-orphan-server".into(),
            provider: "codex".into(),
            ..Default::default()
        };
        wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
            session_id: &config.session_id,
            session_name: &config.session_name,
            description: "",
            agent_class: "Coder",
            provider: &config.provider,
            workspace: None,
            project: None,
            is_off: false,
            created_at: None,
        })
        .expect("insert isolated persisted agent");
        wardian_core::db::update_agent_status(&config.session_id, "Headless", Some(424242))
            .expect("persist stale Headless status and PID");

        let ready_path = _home.path().join("python-http-server.port");
        let stderr_path = _home.path().join("python-http-server.stderr");
        let stderr = std::fs::File::create(&stderr_path).expect("create Python stderr log");
        const PYTHON_HTTP_SERVER: &str = concat!(
            "from http.server import HTTPServer, SimpleHTTPRequestHandler\n",
            "import os\n",
            "server = HTTPServer(('127.0.0.1', 0), SimpleHTTPRequestHandler)\n",
            "with open(os.environ['WARDIAN_TEST_READY_PATH'], 'w', encoding='ascii') as ready:\n",
            "    ready.write(str(server.server_port))\n",
            "    ready.flush()\n",
            "server.serve_forever()\n",
        );
        let mut server = OwnedTestServer(
            Command::new(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
            .args(["-u", "-c", PYTHON_HTTP_SERVER])
            .env("WARDIAN_SESSION_ID", &config.session_id)
            .env("WARDIAN_TEST_READY_PATH", &ready_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("spawn isolated marked Python HTTP server"),
        );
        // Five seconds flaked on a loaded Windows CI runner; leave Python
        // startup headroom while keeping this fixture wait finite and diagnosable.
        const PYTHON_HTTP_SERVER_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
        let startup_started = Instant::now();
        let deadline = startup_started + PYTHON_HTTP_SERVER_STARTUP_TIMEOUT;
        let port = loop {
            if let Some(status) = server.0.try_wait().expect("poll test server") {
                let stderr = std::fs::read_to_string(&stderr_path)
                    .unwrap_or_else(|error| format!("<could not read stderr: {error}>"));
                panic!("fixture server exited before readiness ({status}); stderr:\n{stderr}");
            }
            let port = std::fs::read_to_string(&ready_path)
                .ok()
                .and_then(|value| value.trim().parse::<u16>().ok());
            if let Some(port) = port {
                if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    break port;
                }
            }
            if Instant::now() >= deadline {
                let _ = server.0.kill();
                let _ = server.0.wait();
                let stderr = std::fs::read_to_string(&stderr_path)
                    .unwrap_or_else(|error| format!("<could not read stderr: {error}>"));
                panic!(
                    "fixture server did not publish a bound port and accept TCP within {:?}; stderr:\n{stderr}",
                    startup_started.elapsed()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        };

        let persisted = wardian_core::db::get_all_agents()
            .expect("read persisted agents")
            .into_iter()
            .find(|agent| agent.session_id == config.session_id)
            .expect("persisted agent exists");
        assert_eq!(persisted.last_status.as_deref(), Some("Headless"));
        assert_eq!(persisted.last_pid, Some(424242));
        assert!(
            crate::utils::process::find_wardian_provider_process_candidates(
                &config.session_id,
                &config.provider,
                Some(std::process::id()),
            )
            .is_empty(),
            "the marked Python server is not a provider process candidate"
        );

        crate::reconcile_headless_agents(&[])
            .await
            .expect("reconcile stale Headless status from empty lease store");
        let reconciled = wardian_core::db::get_all_agents()
            .expect("read reconciled agents")
            .into_iter()
            .find(|agent| agent.session_id == config.session_id)
            .expect("reconciled agent exists");
        assert_eq!(reconciled.last_status.as_deref(), Some("Off"));
        assert_eq!(reconciled.last_pid, None);

        // This is the production pre-spawn gate. The fixture does not launch a
        // Tauri PTY or real Codex provider; it proves recovery reaches that
        // boundary while the unrelated marked server remains alive and serving.
        let spawn_lease = acquire_provider_spawn_lease_for_startup(&config)
            .expect("provider spawn gate should admit restore");
        drop(spawn_lease);
        assert!(server
            .0
            .try_wait()
            .expect("poll surviving test server")
            .is_none());

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("reconnect to server");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set bounded test read");
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("request HTTP response");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .expect("read HTTP response");
        assert!(response.starts_with("HTTP/1.0 200") || response.starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn pi_bridge_child_handoff_diagnostic_distinguishes_pid_states() {
        assert_eq!(pi_bridge_child_handoff_code(Some(42)), "process_registered");
        assert_eq!(pi_bridge_child_handoff_code(Some(0)), "process_id_zero");
        assert_eq!(pi_bridge_child_handoff_code(None), "process_id_unavailable");
    }

    #[test]
    fn opencode_http_launch_accepts_fresh_identity_then_rejects_invalid_identity() {
        assert!(opencode_http_launch_identity_is_valid(None));
        assert!(opencode_http_launch_identity_is_valid(Some("ses_exact")));
        assert!(!opencode_http_launch_identity_is_valid(Some("ses/other")));
        assert!(!opencode_http_launch_identity_is_valid(Some(
            "wardian-agent"
        )));
    }

    #[test]
    fn restored_pi_baseline_preserves_events_appended_before_first_watcher_poll() {
        let dir = tempfile::tempdir().expect("Pi session directory");
        let path = dir.path().join("session.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session\",\"id\":\"pi-session\"}\n",
                "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":\"old\",\"stopReason\":\"stop\"}}\n",
            ),
        )
        .expect("existing Pi transcript");
        let baseline = pi_log_baseline(dir.path(), "pi-session").expect("Pi baseline");

        let mut append = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("append Pi turn before watcher starts");
        writeln!(
            append,
            "{{\"type\":\"message_end\",\"message\":{{\"role\":\"assistant\",\"content\":\"new\",\"stopReason\":\"stop\"}}}}"
        )
        .expect("new Pi turn");
        drop(append);

        let mut cursor = baseline.cursor;
        let mut file = open_pi_log_at_cursor(&baseline.path, &mut cursor).expect("positioned log");
        let mut observed = String::new();
        file.read_to_string(&mut observed).expect("new Pi events");

        assert!(!observed.contains("old"));
        assert!(observed.contains("new"));
    }

    #[test]
    fn restored_pi_cursor_resets_for_larger_same_path_replacement() {
        let dir = tempfile::tempdir().expect("Pi session directory");
        let path = dir.path().join("session.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session\",\"id\":\"pi-session\"}\n",
                "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":\"old\",\"stopReason\":\"stop\"}}\n",
            ),
        )
        .expect("existing Pi transcript");
        let baseline = pi_log_baseline(dir.path(), "pi-session").expect("Pi baseline");
        let replacement = dir.path().join("replacement.jsonl");
        let new_content = format!(
            "{}{}{}",
            "{\"type\":\"session\",\"id\":\"pi-session\"}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":\"new\",\"stopReason\":\"stop\"}}\n",
            "x".repeat(baseline.cursor.offset as usize),
        );
        std::fs::write(&replacement, new_content).expect("replacement Pi transcript");
        std::fs::remove_file(&path).expect("remove old Pi transcript");
        std::fs::rename(&replacement, &path).expect("replace Pi transcript at same path");

        let mut cursor = baseline.cursor;
        let mut file = open_pi_log_at_cursor(&baseline.path, &mut cursor).expect("replacement log");
        let mut observed = String::new();
        file.read_to_string(&mut observed)
            .expect("replacement Pi events");

        assert_eq!(cursor.offset, 0);
        assert!(observed.contains("new"));
        assert!(!observed.contains("old"));
    }

    #[test]
    fn restored_pi_cursor_resets_for_in_place_rewrite_after_prefix() {
        let dir = tempfile::tempdir().expect("Pi session directory");
        let path = dir.path().join("session.jsonl");
        let padding = "x".repeat(8192);
        let old_content = format!(
            "{}{{\"type\":\"padding\",\"content\":\"{}\"}}\n{}",
            "{\"type\":\"session\",\"id\":\"pi-session\"}\n",
            padding,
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":\"old\",\"stopReason\":\"stop\"}}\n",
        );
        std::fs::write(&path, &old_content).expect("existing Pi transcript");
        let baseline = pi_log_baseline(dir.path(), "pi-session").expect("Pi baseline");
        let new_content = old_content.replace("\"content\":\"old\"", "\"content\":\"new\"");
        assert_eq!(new_content.len(), old_content.len());
        assert_eq!(&new_content[..4096], &old_content[..4096]);
        std::fs::write(&path, new_content).expect("in-place Pi transcript rewrite");

        let mut cursor = baseline.cursor;
        let mut file = open_pi_log_at_cursor(&baseline.path, &mut cursor).expect("rewritten log");
        let mut observed = String::new();
        file.read_to_string(&mut observed)
            .expect("rewritten Pi events");
        let assistant_messages = observed
            .lines()
            .filter_map(|line| extract_transcript_message("pi", line))
            .collect::<Vec<_>>();

        assert_eq!(cursor.offset, 0);
        assert!(assistant_messages
            .iter()
            .any(|message| message.text == "new"));
        assert!(!assistant_messages
            .iter()
            .any(|message| message.text == "old"));
    }

    #[test]
    fn first_native_discovery_rejects_stale_config_and_generation_before_publication() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let state = app.state::<AppState>();
        let mut active = agent_without_pty();
        active.runtime_generation = Some(7);
        let agent_id = uuid::Uuid::new_v4().to_string();
        *active.config.lock().unwrap() = AgentConfig {
            session_id: agent_id.clone(),
            session_name: "native-owned".into(),
            provider: "opencode".into(),
            agent_class: "Coder".into(),
            folder: "workspace".into(),
            ..Default::default()
        };
        let expected = active.config.clone();
        let foreign = std::sync::Arc::new(std::sync::Mutex::new(expected.lock().unwrap().clone()));
        let original = expected.lock().unwrap().clone();
        let operation_id = uuid::Uuid::new_v4().to_string();
        let request = wardian_core::agent_spawn::AgentSpawnRequest {
            provider: "opencode".into(),
            class: "Coder".into(),
            name: Some(original.session_name.clone()),
            workspace: Some(original.folder.clone()),
            model: None,
            reasoning_effort: None,
        };
        wardian_core::agent_spawn::admit(&operation_id, &request, &agent_id, None).unwrap();
        let attempt = wardian_core::agent_spawn::claim_queued(&operation_id)
            .unwrap()
            .unwrap()
            .attempt_id
            .unwrap();
        wardian_core::agent_spawn::set_prepared_identity(
            &operation_id,
            &attempt,
            "Coder",
            "workspace",
        )
        .unwrap();
        wardian_core::agent_spawn::mark_launching(&operation_id, &attempt).unwrap();
        wardian_core::agent_spawn::record_first_native_runtime(&original, 7, false).unwrap();
        wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
            session_id: &agent_id,
            session_name: &original.session_name,
            description: "",
            agent_class: "Coder",
            provider: "opencode",
            workspace: Some("workspace"),
            project: None,
            is_off: false,
            created_at: None,
        })
        .unwrap();
        assert!(wardian_core::agent_spawn::mark_registered(&operation_id, &attempt, None).unwrap());
        super::super::try_save_state_snapshot_unlocked(std::slice::from_ref(&original)).unwrap();
        tauri::async_runtime::block_on(state.agents.lock()).insert(agent_id.clone(), active);
        assert!(
            bind_first_runtime_identity(app.handle(), &foreign, 7, "ses_owned", None).is_none()
        );
        assert!(
            bind_first_runtime_identity(app.handle(), &expected, 8, "ses_owned", None).is_none()
        );
        assert!(expected.lock().unwrap().resume_session.is_none());
        let (entered, _entered_rx) = tokio::sync::oneshot::channel();
        let (started, _started_rx) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        drop(release);
        let failed = super::super::ROSTER_IO_PROBE.sync_scope(
            std::cell::RefCell::new(Some(super::super::RosterIoProbe {
                entered,
                started,
                release: release_rx,
            })),
            || bind_first_runtime_identity(app.handle(), &expected, 7, "ses_owned", None),
        );
        assert!(failed.is_none());
        let pending = wardian_core::agent_spawn::plan(&operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            pending.first_native_session_id.as_deref(),
            Some("ses_owned")
        );
        assert!(!pending.first_native_published);
        assert!(wardian_core::agent_spawn::restore_is_excluded(&agent_id).unwrap());
        assert!(expected.lock().unwrap().resume_session.is_none());
        let saved = crate::spawn_operations::persisted_roster().unwrap();
        assert!(saved[0].resume_session.is_none());
        wardian_core::agent_spawn::recover_first_native_bindings(&saved).unwrap();
        assert!(
            !wardian_core::agent_spawn::plan(&operation_id)
                .unwrap()
                .unwrap()
                .first_native_published
        );
        let bound =
            bind_first_runtime_identity(app.handle(), &expected, 7, "ses_owned", None).unwrap();
        assert!(
            wardian_core::agent_spawn::plan(&operation_id)
                .unwrap()
                .unwrap()
                .first_native_published
        );
        assert!(!wardian_core::agent_spawn::restore_is_excluded(&agent_id).unwrap());
        assert_eq!(bound.resume_session.as_deref(), Some("ses_owned"));
        assert_eq!(
            crate::spawn_operations::persisted_roster().unwrap()[0]
                .resume_session
                .as_deref(),
            Some("ses_owned")
        );
        let mut replacement = agent_without_pty();
        replacement.runtime_generation = Some(8);
        *replacement.config.lock().unwrap() = bound;
        tauri::async_runtime::block_on(state.agents.lock()).insert(agent_id, replacement);
        assert!(
            bind_first_runtime_identity(app.handle(), &expected, 7, "ses_other", None).is_none()
        );
    }

    pub(super) fn agent_without_pty() -> crate::state::ActiveAgent {
        crate::state::ActiveAgent {
            config: std::sync::Arc::new(std::sync::Mutex::new(AgentConfig::default())),
            child_process: None,
            background_processes: Vec::new(),
            memory_capability: None,
            runtime_generation: None,
            process_id: None,
            query_count: std::sync::Arc::new(std::sync::Mutex::new(0)),
            init_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
            last_query_timestamp: std::sync::Arc::new(std::sync::Mutex::new(None)),
            current_status: std::sync::Arc::new(std::sync::Mutex::new("Restoring".to_string())),
            last_status_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            watch_state: std::sync::Arc::new(std::sync::Mutex::new(
                crate::state::AgentWatchState::new("restoring-agent".to_string(), 4096, 262_144),
            )),
            terminal_title: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
            last_output_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_path: std::sync::Arc::new(std::sync::Mutex::new(None)),
            log_last_modified: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(windows)]
            job_object: None,
        }
    }

    #[test]
    fn active_agent_lease_survives_reader_lifecycle_until_runtime_drop() {
        let temp = tempfile::tempdir().unwrap();
        let store = wardian_core::memory::MemoryStore::open(temp.path().join("memory.db")).unwrap();
        let lease = store.issue_process_capability("agent-a").unwrap();
        let token = lease.token().to_string();
        let mut agent = agent_without_pty();
        agent.memory_capability = Some(lease);

        // PTY readers hold no revoker. A reader/broker exit therefore leaves
        // the provider runtime's ActiveAgent-owned authority intact.
        assert!(store.validate_capability("agent-a", &token).unwrap());
        drop(agent);
        assert!(!store.validate_capability("agent-a", &token).unwrap());
    }

    // A resize that arrives while the agent is still a "Restoring" placeholder
    // is retained by the broker and seeds the native runtime when spawn begins.
    #[tokio::test]
    async fn resize_without_pty_records_size_for_spawn() {
        let state = AppState::new();
        state
            .agents
            .lock()
            .await
            .insert("restoring-agent".to_string(), agent_without_pty());

        let result = resize_pty("restoring-agent".to_string(), 124, 30, &state).await;

        assert!(result.is_ok());
        assert_eq!(
            state
                .terminal_sessions
                .spawn_geometry("restoring-agent")
                .await
                .expect("spawn geometry"),
            Some(wardian_core::models::TerminalGeometry {
                cols: 124,
                rows: 30
            })
        );
    }

    #[tokio::test]
    async fn resize_unknown_agent_still_errors() {
        let state = AppState::new();
        let result = resize_pty("missing".to_string(), 124, 30, &state).await;
        assert!(result.is_err());
        assert_eq!(
            state
                .terminal_sessions
                .spawn_geometry("missing")
                .await
                .expect("missing geometry"),
            None
        );
    }

    #[test]
    fn codex_line_status_preserves_action_needed_until_completion() {
        assert_eq!(
            line_event_status_for_pty_provider(
                "codex",
                "Idle",
                &AgentEvent::ActionRequired {
                    message: "approve command".to_string(),
                },
            ),
            Some("Action Needed")
        );
        assert_eq!(
            line_event_status_for_pty_provider("codex", "Action Needed", &AgentEvent::Generating),
            None
        );
        assert_eq!(
            line_event_status_for_pty_provider(
                "codex",
                "Action Needed",
                &AgentEvent::TurnCompleted,
            ),
            Some("Idle")
        );
    }

    #[test]
    fn mock_line_status_waits_for_explicit_turn_completion() {
        assert_eq!(
            line_event_status_for_pty_provider("mock", "Processing...", &AgentEvent::ModelResponse),
            None
        );
        assert_eq!(
            line_event_status_for_pty_provider("mock", "Processing...", &AgentEvent::TurnCompleted),
            Some("Idle")
        );
    }

    #[test]
    fn output_ready_emit_gate_coalesces_repeats_after_throttle() {
        let mut gate = OutputReadyEmitGate::default();
        let start = std::time::Instant::now();

        assert_eq!(
            gate.after_buffer_append(start),
            OutputReadyEmitAction::EmitNow
        );
        assert_eq!(
            gate.after_buffer_append(start + OUTPUT_READY_EMIT_MIN_INTERVAL / 2),
            OutputReadyEmitAction::ScheduleAfter(OUTPUT_READY_EMIT_MIN_INTERVAL / 2)
        );
        assert_eq!(
            gate.after_buffer_append(start + OUTPUT_READY_EMIT_MIN_INTERVAL / 2),
            OutputReadyEmitAction::Suppress
        );
        assert!(gate.finish_delayed_emit(true, start + OUTPUT_READY_EMIT_MIN_INTERVAL));
    }

    #[test]
    fn antigravity_workspace_trust_auto_confirmation_is_exact_and_one_shot() {
        let prompt = "Do you trust the contents of this project?\nAntigravity CLI requires permission to read, edit, and execute files here.";
        assert!(should_auto_confirm_antigravity_workspace_trust(
            "antigravity",
            true,
            false,
            prompt,
        ));
        assert!(!should_auto_confirm_antigravity_workspace_trust(
            "antigravity",
            false,
            false,
            prompt,
        ));
        assert!(!should_auto_confirm_antigravity_workspace_trust(
            "antigravity",
            true,
            true,
            prompt,
        ));
        assert!(!should_auto_confirm_antigravity_workspace_trust(
            "antigravity",
            true,
            false,
            "Requesting permission for: run_shell_command",
        ));
    }

    #[test]
    fn claude_bypass_permissions_consent_auto_confirmation_is_exact_and_one_shot() {
        let prompt = "WARNING: Claude Code running in Bypass Permissions mode\nBy proceeding, you accept all responsibility for actions taken while running in Bypass Permissions mode.\nNo, exit\nYes, I accept";
        assert!(should_auto_confirm_claude_bypass_permissions(
            "claude", true, false, prompt,
        ));
        assert!(!should_auto_confirm_claude_bypass_permissions(
            "claude", false, false, prompt,
        ));
        assert!(!should_auto_confirm_claude_bypass_permissions(
            "claude", true, true, prompt,
        ));
        assert!(!should_auto_confirm_claude_bypass_permissions(
            "antigravity",
            true,
            false,
            prompt,
        ));
        assert!(!should_auto_confirm_claude_bypass_permissions(
            "claude",
            true,
            false,
            "Allow Bash command? Yes / No",
        ));
    }

    #[test]
    fn claude_trust_confirmation_requires_a_stable_same_generation_screen() {
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let no_screen = format!(
            "Accessing workspace: {display_path}\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        let yes_screen = no_screen
            .replace("❯ No, exit", "No, exit")
            .replace("  Yes, I trust this folder", "❯ Yes, I trust this folder");
        let snapshot =
            |runtime_generation, sequence_barrier, visible_grid: String| TerminalSnapshot {
                snapshot_id: "test-snapshot".to_string(),
                session_id: "test-session".to_string(),
                runtime_generation,
                sequence_barrier,
                geometry: wardian_core::models::TerminalGeometry { rows: 12, cols: 80 },
                alternate_screen: false,
                terminal_state_base64: String::new(),
                visible_grid,
                scrollback: Vec::new(),
                formatted_scrollback: Vec::new(),
            };

        let stable_no = snapshot(7, 10, no_screen.clone());
        assert!(claude_trust_snapshots_are_stable(
            &stable_no,
            &stable_no,
            7,
            display_path,
            (true, false),
        ));
        let stable_yes = snapshot(7, 11, yes_screen.clone());
        assert!(claude_trust_snapshots_are_stable(
            &stable_yes,
            &stable_yes,
            7,
            display_path,
            (false, true),
        ));
        assert!(!claude_trust_snapshots_are_stable(
            &stable_yes,
            &snapshot(7, 12, yes_screen.clone()),
            7,
            display_path,
            (false, true),
        ));
        assert!(!claude_trust_snapshots_are_stable(
            &stable_yes,
            &snapshot(8, 11, yes_screen.clone()),
            7,
            display_path,
            (false, true),
        ));
        assert!(!claude_trust_snapshots_are_stable(
            &stable_yes,
            &snapshot(7, 12, no_screen),
            7,
            display_path,
            (false, true),
        ));
        assert!(!claude_trust_snapshots_are_stable(
            &stable_yes,
            &snapshot(
                7,
                11,
                yes_screen.replace(display_path, r"C:\Wardian\other-workspace"),
            ),
            7,
            display_path,
            (false, true),
        ));
    }

    #[test]
    fn claude_watcher_publication_wins_over_stale_reader_status_sample() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let trust_state = std::sync::atomic::AtomicU8::new(CLAUDE_TRUST_CONFIRMATION_PENDING);
        let readiness_claimed = std::sync::atomic::AtomicBool::new(false);
        let composer = "Claude Code v2.1.283\n❯ Try ask Claude\n────────\nHaiku 4.5 | workspace | /rc\n⏵⏵ bypass permissions on (shift+tab to cycle)";
        let mut startup_prompt_pending = true;
        assert!(claude_trust_reader_should_mark_action_needed(
            CLAUDE_TRUST_CONFIRMATION_NOT_STARTED,
            true,
        ));
        let mut status = "Action Needed";
        let publications = AtomicUsize::new(0);
        let wakes = AtomicUsize::new(0);

        // Suspend the reader after it samples pending trust and an unclaimed
        // readiness handoff. The watcher can publish before that stale reader
        // sample resumes.
        let stale_reader_trust_state = trust_state.load(Ordering::Acquire);
        let stale_reader_claimed = readiness_claimed.load(Ordering::Acquire);
        assert_eq!(stale_reader_trust_state, CLAUDE_TRUST_CONFIRMATION_PENDING);
        assert!(!stale_reader_claimed);

        let watcher_claimed = claim_startup_readiness(&readiness_claimed);
        assert!(watcher_claimed);
        // A repaint while the watcher is claimed still cannot let the reader
        // consume startup readiness or change the watcher's status.
        assert!(!startup_prompt_ready_for_reader(
            "claude",
            startup_prompt_pending,
            trust_state.load(Ordering::Acquire),
            Some(composer),
        ));
        assert!(!claude_trust_reader_should_mark_action_needed(
            trust_state.load(Ordering::Acquire),
            true,
        ));
        assert_eq!(status, "Action Needed");
        assert!(startup_prompt_pending);

        // The watcher publishes Idle and wakes queued delivery while the
        // original reader sample remains suspended.
        if watcher_claimed {
            publications.fetch_add(1, Ordering::Relaxed);
            status = "Idle";
        }
        assert!(finish_claude_trust_readiness(
            &trust_state,
            &readiness_claimed,
            || {
                wakes.fetch_add(1, Ordering::Relaxed);
            },
        ));

        // Resume the reader with its stale PENDING sample. It must preserve
        // the watcher's Idle status even though its old claim sample was false.
        if claude_trust_reader_should_mark_action_needed(stale_reader_trust_state, true) {
            status = "Action Needed";
        }
        assert_eq!(status, "Idle");

        if startup_prompt_ready_for_reader(
            "claude",
            startup_prompt_pending,
            trust_state.load(Ordering::Acquire),
            Some(composer),
        ) {
            startup_prompt_pending = false;
            if claim_startup_readiness(&readiness_claimed) {
                status = "Idle";
                publications.fetch_add(1, Ordering::Relaxed);
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        }
        assert!(!startup_prompt_pending);
        assert_eq!(status, "Idle");
        assert_eq!(publications.load(Ordering::Relaxed), 1);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(!claude_trust_reader_should_mark_action_needed(
            CLAUDE_TRUST_CONFIRMATION_FAILED,
            true,
        ));
        assert!(!finish_claude_trust_readiness(
            &trust_state,
            &readiness_claimed,
            || {
                wakes.fetch_add(1, Ordering::Relaxed);
            },
        ));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn claude_ready_waiter_allows_the_assigned_trust_menu_until_repaint() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, _input_rx) = tokio::sync::mpsc::channel(1);
        let generation = broker
            .start_or_replace_runtime(
                "trust-waiter",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let trust_menu = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "trust-waiter",
                generation,
                format!("\x1b[2J\x1b[H{}", trust_menu.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();

        let waiter_broker = broker.clone();
        let waiter = tokio::spawn(async move {
            wait_for_claude_startup_ready_prompt(
                &waiter_broker,
                "trust-waiter",
                generation,
                display_path,
                0,
            )
            .await
        });
        tokio::time::sleep(CLAUDE_TRUST_SELECTION_POLL_INTERVAL * 2).await;
        assert!(
            !waiter.is_finished(),
            "the assigned menu is still repainting"
        );

        let composer = "Claude Code v2.1.283\n❯ Try ask Claude\n────────\nHaiku 4.5 | workspace | /rc\n⏵⏵ bypass permissions on (shift+tab to cycle)";
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "trust-waiter",
                generation,
                format!("\x1b[2J\x1b[H{}", composer.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("ready composer should settle")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn claude_ready_waiter_rejects_a_distinct_startup_action() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, _input_rx) = tokio::sync::mpsc::channel(1);
        let generation = broker
            .start_or_replace_runtime(
                "trust-waiter-action",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "trust-waiter-action",
                generation,
                b"\x1b[2J\x1b[HAllow external CLAUDE.md file imports?\r\nNo, disable external imports\r\nYes, allow external imports"
                    .to_vec(),
            )
        })
        .await
        .unwrap()
        .unwrap();

        let error = wait_for_claude_startup_ready_prompt(
            &broker,
            "trust-waiter-action",
            generation,
            r"C:\Wardian\agents\test-agent\habitat\workspace",
            0,
        )
        .await
        .unwrap_err();
        assert!(error.contains("another startup action"));
    }

    #[tokio::test]
    async fn claude_ready_waiter_times_out_while_assigned_trust_prompt_remains() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(2);
        let generation = broker
            .start_or_replace_runtime(
                "trust-waiter-timeout",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let trust_menu = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "trust-waiter-timeout",
                generation,
                format!("\x1b[2J\x1b[H{}", trust_menu.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();

        let error = wait_for_claude_startup_ready_prompt_with_timing(
            &broker,
            "trust-waiter-timeout",
            generation,
            display_path,
            ClaudeStartupReadyPromptTiming {
                timeout: std::time::Duration::from_millis(20),
                settle_interval: std::time::Duration::from_millis(2),
                poll_interval: std::time::Duration::from_millis(2),
                expected_input_sequence: Some(0),
            },
        )
        .await
        .unwrap_err();
        assert!(error.contains("timed out after trust confirmation"));
        assert!(input_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn claude_trust_reader_carries_its_status_proof_across_header_and_options_paints() {
        use crate::control::test_support::TestWardianHome;
        use crate::state::terminal_session::TerminalRuntimeHandles;
        use wardian_core::control::ProviderInputReadiness;

        let _home = TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let state = app.state::<AppState>();
        let session_id = "claude-trust-two-paints";
        wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
            session_id,
            session_name: session_id,
            description: "",
            agent_class: "Coder",
            provider: "claude",
            workspace: None,
            project: None,
            is_off: false,
            created_at: None,
        })
        .expect("persist the fixture agent for status publication");
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(4);
        let runtime_generation = state
            .terminal_sessions
            .start_or_replace_runtime(
                session_id,
                TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let input_generation = state
            .interactions
            .start_provider_input_generation(session_id, ProviderInputReadiness::Booting, None)
            .await
            .generation;
        let (current_status, watch_state) = {
            let mut agent = agent_without_pty();
            agent.runtime_generation = Some(runtime_generation);
            agent.config.lock().unwrap().provider = "claude".to_string();
            *agent.current_status.lock().unwrap() = "Starting".to_string();
            let status = agent.current_status.clone();
            let watch_state = agent.watch_state.clone();
            state
                .agents
                .lock()
                .await
                .insert(session_id.to_string(), agent);
            (status, watch_state)
        };
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let header_only = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?"
        );
        render_test_terminal_screen(
            &state.terminal_sessions,
            session_id,
            runtime_generation,
            &header_only,
        )
        .await;
        let header = state
            .terminal_sessions
            .snapshot(session_id)
            .await
            .unwrap()
            .visible_grid;
        assert!(claude_assigned_trust_prompt_for_reader(
            "claude",
            true,
            Some(display_path),
            Some(&header),
        ));
        assert!(
            !crate::control::startup_readiness::claude_workspace_trust_prompt_selects_no(&header)
        );

        let mut intent = ClaudeTrustActionIntent::default();
        let first_revision = intent
            .observe_assigned_paint(&app.handle().clone(), session_id, &current_status, true)
            .expect("the first assigned trust paint owns Action Needed");
        assert!(claude_trust_action_intent_is_current(
            &app.handle().clone(),
            session_id,
            &current_status,
            first_revision,
        ));

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if state
                    .interactions
                    .provider_input_state(session_id)
                    .await
                    .is_some_and(|input| input.state == ProviderInputReadiness::ActionRequired)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the committed Action Needed observation should reach provider input state");

        let observation_cursor_before_publish = watch_state.lock().unwrap().latest_cursor();
        let sequence_before_publish = state
            .status_observation_sequences
            .lock()
            .unwrap()
            .get(session_id)
            .copied()
            .unwrap_or_default();
        crate::manager::publish_agent_status_with_observers(
            &app.handle().clone(),
            session_id,
            &current_status,
            |_, _, _, _| {},
            |app, session_id, current_status, status, status_sequence, status_revision| {
                crate::manager::schedule_agent_status_observation_inner(
                    app,
                    session_id,
                    current_status,
                    crate::manager::AgentStatusObservationSchedule {
                        status,
                        status_sequence,
                        status_revision,
                        input_generation: None,
                        queue_dispatch: None,
                    },
                );
            },
        );
        assert_eq!(
            state.status_intent_revision(session_id, &current_status),
            first_revision,
            "republishing the exact committed Action Needed Arc must retain its intent revision"
        );
        assert!(claude_trust_action_intent_is_current(
            &app.handle().clone(),
            session_id,
            &current_status,
            first_revision,
        ));
        assert_eq!(
            state
                .status_observation_sequences
                .lock()
                .unwrap()
                .get(session_id)
                .copied(),
            Some(sequence_before_publish + 1),
            "same-value publication must still allocate its observation sequence"
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if watch_state.lock().unwrap().latest_cursor() != observation_cursor_before_publish
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("same-value publication should still schedule its ordinary observer");
        assert_eq!(
            state.remote_agent_status(session_id).as_deref(),
            Some("Action Needed")
        );
        let persisted_status = wardian_core::db::get_db_conn(|conn| {
            Ok(
                wardian_core::db::get_agent_by_session_id_with_conn(conn, session_id)?
                    .and_then(|agent| agent.last_status),
            )
        })
        .expect("read published status from the fixture database");
        assert_eq!(persisted_status.as_deref(), Some("Action Needed"));

        let trust_menu = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        render_test_terminal_screen(
            &state.terminal_sessions,
            session_id,
            runtime_generation,
            &trust_menu,
        )
        .await;
        let complete_menu = state
            .terminal_sessions
            .snapshot(session_id)
            .await
            .unwrap()
            .visible_grid;
        assert!(claude_assigned_trust_prompt_for_reader(
            "claude",
            true,
            Some(display_path),
            Some(&complete_menu),
        ));
        assert!(
            crate::control::startup_readiness::claude_workspace_trust_prompt_selects_no(
                &complete_menu
            )
        );

        let second_revision = intent
            .observe_assigned_paint(&app.handle().clone(), session_id, &current_status, true)
            .expect("the options paint must retain the first paint's trust proof");
        assert_eq!(second_revision, first_revision);
        assert_eq!(
            state.status_intent_revision(session_id, &current_status),
            first_revision,
            "the repeated paint must not reserve a new status intent"
        );

        let owner_app = app.handle().clone();
        let owner_session = session_id.to_string();
        let owner_status = current_status.clone();
        let owner_is_current: std::sync::Arc<dyn Fn() -> bool + Send + Sync> =
            std::sync::Arc::new(move || {
                claude_trust_action_intent_is_current(
                    &owner_app,
                    &owner_session,
                    &owner_status,
                    first_revision,
                )
            });
        let confirmation_broker = state.terminal_sessions.clone();
        let confirmation_session = session_id.to_string();
        let confirmation_path = display_path.to_string();
        let confirmation_owner = owner_is_current.clone();
        let confirmation = tokio::spawn(async move {
            confirm_claude_workspace_trust(
                confirmation_broker,
                confirmation_session,
                runtime_generation,
                confirmation_path,
                confirmation_owner,
            )
            .await
        });
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), input_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            b"\x1b[B".to_vec()
        );

        let yes_screen = complete_menu
            .replace("❯ No, exit", "No, exit")
            .replace("  Yes, I trust this folder", "❯ Yes, I trust this folder");
        render_test_terminal_screen(
            &state.terminal_sessions,
            session_id,
            runtime_generation,
            &yes_screen,
        )
        .await;
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), input_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            b"\r".to_vec()
        );

        let composer = "Claude Code v2.1.283\n❯ Try ask Claude\n────────\nHaiku 4.5 | workspace | /rc\n⏵⏵ bypass permissions on (shift+tab to cycle)";
        render_test_terminal_screen(
            &state.terminal_sessions,
            session_id,
            runtime_generation,
            composer,
        )
        .await;
        let ready_snapshot = tokio::time::timeout(std::time::Duration::from_secs(3), confirmation)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(input_rx.try_recv().is_err(), "trust keys must be sent once");

        let observation = crate::control::startup_readiness::ProviderStartupObservation {
            input_generation,
            runtime_generation,
            current_status: current_status.clone(),
            startup_action_intent_revision: Some(second_revision),
        };
        crate::control::startup_readiness::publish_startup_readiness_from_action_needed(
            &app.handle().clone(),
            state.inner(),
            session_id,
            &observation,
            ready_snapshot,
            owner_is_current,
            std::sync::Arc::new(|| {}),
        )
        .await
        .expect("the production handoff should publish the confirmed current prompt");
        assert_eq!(*current_status.lock().unwrap(), "Idle");
        assert_eq!(
            state
                .interactions
                .provider_input_state(session_id)
                .await
                .unwrap()
                .state,
            ProviderInputReadiness::Ready
        );
        assert!(state.status_intent_revision(session_id, &current_status) > first_revision);
        assert!(state
            .status_intent_status(session_id, &current_status)
            .is_some_and(|status| status.eq_ignore_ascii_case("Idle")));
    }

    #[tokio::test]
    async fn claude_trust_reader_rejects_a_later_status_intent_replacing_its_proof() {
        use crate::control::test_support::TestWardianHome;
        use crate::state::terminal_session::TerminalRuntimeHandles;

        let _home = TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let state = app.state::<AppState>();
        let session_id = "claude-trust-replaced-intent";
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(2);
        let runtime_generation = state
            .terminal_sessions
            .start_or_replace_runtime(
                session_id,
                TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let mut agent = agent_without_pty();
        agent.runtime_generation = Some(runtime_generation);
        agent.config.lock().unwrap().provider = "claude".to_string();
        *agent.current_status.lock().unwrap() = "Starting".to_string();
        let current_status = agent.current_status.clone();
        state
            .agents
            .lock()
            .await
            .insert(session_id.to_string(), agent);

        let mut intent = ClaudeTrustActionIntent::default();
        let revision = intent
            .observe_assigned_paint(&app.handle().clone(), session_id, &current_status, true)
            .expect("first trust paint establishes the proof");

        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let trust_menu = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        render_test_terminal_screen(
            &state.terminal_sessions,
            session_id,
            runtime_generation,
            &trust_menu,
        )
        .await;

        let owner_app = app.handle().clone();
        let owner_session = session_id.to_string();
        let owner_status = current_status.clone();
        let owner_is_current: std::sync::Arc<dyn Fn() -> bool + Send + Sync> =
            std::sync::Arc::new(move || {
                claude_trust_action_intent_is_current(
                    &owner_app,
                    &owner_session,
                    &owner_status,
                    revision,
                )
            });
        let confirmation_broker = state.terminal_sessions.clone();
        let confirmation_session = session_id.to_string();
        let confirmation_path = display_path.to_string();
        let confirmation_owner = owner_is_current.clone();
        let confirmation = tokio::spawn(async move {
            confirm_claude_workspace_trust(
                confirmation_broker,
                confirmation_session,
                runtime_generation,
                confirmation_path,
                confirmation_owner,
            )
            .await
        });

        {
            let _status = current_status.lock().unwrap();
            state.reserve_status_intent(session_id, &current_status, "Action Needed");
        }
        assert_ne!(
            state.status_intent_revision(session_id, &current_status),
            revision
        );
        assert!(intent
            .observe_assigned_paint(&app.handle().clone(), session_id, &current_status, true)
            .is_none());
        assert!(!claude_trust_action_intent_is_current(
            &app.handle().clone(),
            session_id,
            &current_status,
            revision,
        ));
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(4), confirmation)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .contains("status intent changed before input")
        );
        assert!(
            input_rx.try_recv().is_err(),
            "stale proof admits no trust keys"
        );
    }

    #[tokio::test]
    async fn claude_trust_confirmation_sends_each_key_once_before_ready() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(4);
        let session_id = "trust-confirm-once";
        let generation = broker
            .start_or_replace_runtime(
                session_id,
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    rows: 24,
                    cols: 120,
                },
            )
            .await
            .unwrap();
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let trust_menu = format!(
            "Accessing workspace: {display_path}\n\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder"
        );
        let initial_trust_menu = trust_menu.clone();
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                session_id,
                generation,
                format!("\x1b[2J\x1b[H{}", initial_trust_menu.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();

        let confirmation_broker = broker.clone();
        let confirmation_session = session_id.to_string();
        let confirmation_path = display_path.to_string();
        let confirmation = tokio::spawn(async move {
            confirm_claude_workspace_trust(
                confirmation_broker,
                confirmation_session,
                generation,
                confirmation_path,
                std::sync::Arc::new(|| true),
            )
            .await
        });
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(4), input_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            b"\x1b[B".to_vec()
        );

        let yes_screen = trust_menu
            .replace("❯ No, exit", "No, exit")
            .replace("  Yes, I trust this folder", "❯ Yes, I trust this folder");
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                session_id,
                generation,
                format!("\x1b[2J\x1b[H{}", yes_screen.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), input_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            b"\r".to_vec()
        );

        let composer = "Claude Code v2.1.283\n❯ Try ask Claude\n────────\nHaiku 4.5 | workspace | /rc\n⏵⏵ bypass permissions on (shift+tab to cycle)";
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                session_id,
                generation,
                format!("\x1b[2J\x1b[H{}", composer.replace('\n', "\r\n")).into_bytes(),
            )
        })
        .await
        .unwrap()
        .unwrap();
        let ready_snapshot = tokio::time::timeout(std::time::Duration::from_secs(2), confirmation)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(crate::control::provider_output_has_startup_ready_prompt(
            "claude",
            &ready_snapshot.snapshot.visible_grid
        ));
        assert!(
            input_rx.try_recv().is_err(),
            "trust keys must not be replayed"
        );
    }

    #[test]
    fn claude_workspace_trust_matches_assigned_path_wrapped_across_grid_rows() {
        let display_path = format!(
            r"C:\Wardian\agents\claude-folder-trust-1444\habitat\workspace\{}",
            "project-0123456789012345678901234567890123456789"
        );
        let prompt = "Quick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open source project, or work from your team). If not, take a moment to review what's in this folder first.\r\nClaude Code'll be able to read, edit, and execute files here.\r\n❯ No, exit\r\nYes, I trust this folder";
        let mut terminal = vt100::Parser::new(12, 80, 0);
        terminal.process(format!("Accessing workspace: {display_path}\r\n{prompt}").as_bytes());
        let visible_grid = terminal.screen().contents();

        assert!(claude_trust_screen_displays_workspace(
            &visible_grid,
            &display_path
        ));
        assert!(!claude_trust_screen_displays_workspace(
            &visible_grid,
            r"C:\Wardian\agents\other-agent\habitat\workspace",
        ));
    }

    #[test]
    fn claude_trust_matches_the_2_1_283_current_screen() {
        let display_path = r"C:\Wardian\agents\test-agent\habitat\workspace";
        let screen = format!(
            "\n────────────────────────────────────────────────────────────────\nAccessing workspace:\n\n{display_path}\n\nQuick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open source project, or work from your team). If not, take a moment to review what's\nin this folder first.\n\nClaude Code'll be able to read, edit, and execute files here.\n\nSecurity guide\n\n❯ No, exit\n  Yes, I trust this folder\n\nEnter to confirm · Esc to cancel"
        );

        assert!(crate::control::provider_output_requires_startup_action(
            "claude", &screen
        ));
        assert!(claude_trust_screen_displays_workspace(
            &screen,
            display_path
        ));
        assert!(
            crate::control::startup_readiness::claude_workspace_trust_prompt_selects_no(&screen,)
        );
        assert!(!claude_trust_screen_displays_workspace(
            &screen,
            r"C:\Wardian\agents\other-agent\habitat\workspace",
        ));
    }

    #[test]
    fn claude_workspace_trust_requires_an_explicit_assigned_workspace() {
        let assigned = tempfile::tempdir().expect("assigned workspace");
        let unrelated = tempfile::tempdir().expect("unrelated workspace");
        let assigned_path = assigned.path().to_string_lossy().into_owned();

        assert_eq!(
            claude_trust_display_path_for_assigned_workspace(
                "claude",
                &assigned_path,
                assigned.path(),
                assigned.path(),
            ),
            Some(assigned_path.clone()),
        );
        assert!(claude_trust_display_path_for_assigned_workspace(
            "claude",
            "",
            assigned.path(),
            assigned.path(),
        )
        .is_none());
        assert!(claude_trust_display_path_for_assigned_workspace(
            "codex",
            &assigned_path,
            assigned.path(),
            assigned.path(),
        )
        .is_none());
        assert!(claude_trust_display_path_for_assigned_workspace(
            "claude",
            &assigned_path,
            assigned.path(),
            unrelated.path(),
        )
        .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn claude_workspace_trust_accepts_a_habitat_link_to_the_assigned_workspace() {
        use std::os::unix::fs::symlink;

        let assigned = tempfile::tempdir().expect("assigned workspace");
        let habitat = tempfile::tempdir().expect("habitat");
        let alias = habitat.path().join("workspace");
        symlink(assigned.path(), &alias).expect("workspace link");

        assert_eq!(
            claude_trust_display_path_for_assigned_workspace(
                "claude",
                &assigned.path().to_string_lossy(),
                assigned.path(),
                &alias,
            ),
            Some(alias.to_string_lossy().into_owned()),
        );
    }
    #[test]
    fn claude_startup_prompt_rejects_pending_remote_connection() {
        use crate::control::provider_output_has_startup_ready_prompt as ready;
        assert!(!ready(
            "claude",
            "Claude Code v2.1.263\n❯ Try ask Claude\nshift+tab to cycle · /rc connecting…",
        ));
        assert!(!ready(
            "claude",
            "https://claude.ai/code/session_01ABC?from=cli /rc"
        ));
        assert!(ready(
            "claude",
            "Claude Code v2.1.263\n❯ Try ask Claude\nshift+tab to cycle · /rc",
        ));
    }

    #[test]
    fn claude_startup_readiness_uses_canonical_screen_after_partial_repaint() {
        let partial_repaint = "\x1b[4;1H\x1b[2KHaiku 4.5 | workspace | /rc";
        let canonical_screen = "Claude Code v2.1.270\n❯ Try fix typecheck errors\n────────\nHaiku 4.5 | workspace | /rc\n⏵⏵ bypass permissions on (shift+tab to cycle)";

        assert!(!startup_prompt_is_ready(
            "claude",
            true,
            Some(partial_repaint),
        ));
        assert!(startup_prompt_is_ready(
            "claude",
            true,
            Some(canonical_screen),
        ));
        assert!(!startup_prompt_is_ready(
            "claude",
            false,
            Some(canonical_screen),
        ));
    }

    #[tokio::test]
    async fn startup_readiness_tracks_canonical_screen_across_partial_repaints() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(1);
        let generation = broker
            .start_or_replace_runtime(
                "startup",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    cols: 120,
                    rows: 24,
                },
            )
            .await
            .unwrap();
        for (provider, repaint, expected_ready) in [
            ("codex", "│ model: loading │\r\nResuming session…\r\n›", false),
            ("codex", "\x1b[1;10Hgpt-5.4-mini\x1b[K\x1b[2;1H\x1b[2K", true),
            ("claude", "\x1b[2J\x1b[HClaude Code v2.1.263\r\n❯ Try fix typecheck errors", false),
            ("claude", "\r\n────────\r\nHaiku 4.5 | workspace | /rc connecting…\r\n⏵⏵ bypass permissions on (shift+tab to cycle)", false),
            ("claude", "\x1b[4;1H\x1b[2KHaiku 4.5 | workspace | /rc", true),
            ("pi", "\x1b[2J\x1b[Hpi v0.84.2\r\n────────────────\r\n<workspace-root>/habitat/workspace (test/provider-conformanc...\r\n$0.000 (sub) 0.0%/272k (auto) (openai-codex) gpt-5.4-mini • medium", true),
            ("pi", "\x1b[2J\x1b[Hpi v0.84.2\r\n────────────────\r\n<workspace-root>/habitat/workspace\r\nLoading model…", false),
            ("opencode", "\x1b[2J\x1b[HLoading session...\r\nAsk anything...\r\nBuild  mimo-v2.5-free\r\nctrl+p commands", false),
            ("opencode", "\x1b[1;1H\x1b[2K", true),
            ("opencode", "\x1b[1;1HPermission required", false),
            ("opencode", "\x1b[1;1H\x1b[2K", true),
        ] {
            let output_broker = broker.clone();
            tokio::task::spawn_blocking(move || {
                output_broker.process_output_blocking("startup", generation, repaint.as_bytes().to_vec())
            }).await.unwrap().unwrap();
            let screen = broker.snapshot("startup").await.unwrap();
            assert_eq!(
                crate::control::provider_output_has_startup_ready_prompt(provider, &screen.visible_grid),
                expected_ready,
                "{provider}: {}", screen.visible_grid,
            );
        }
        assert!(
            input_rx.try_recv().is_err(),
            "observing startup never submits input"
        );
    }

    /// #1456: the reader evaluates readiness only when a chunk arrives. If the
    /// chunk carrying the ready prompt cannot resolve a screen, that evaluation
    /// is lost and a provider parked at its composer sends nothing further, so
    /// startup stays pending for the life of the session.
    #[tokio::test]
    async fn unresolvable_startup_screen_is_rechecked_instead_of_pinning_startup() {
        let broker =
            std::sync::Arc::new(crate::state::terminal_session::TerminalSessionBroker::default());
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(1);
        let generation = broker
            .start_or_replace_runtime(
                "recheck",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    cols: 120,
                    rows: 24,
                },
            )
            .await
            .unwrap();

        // The chunk that carries the ready composer is applied to the broker.
        let ready = "[2J[HAsk anything...
Build  mimo-v2.5-free
ctrl+p commands";
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking("recheck", generation, ready.as_bytes().to_vec())
        })
        .await
        .unwrap()
        .unwrap();

        // The screen is genuinely ready now.
        let settled = broker.snapshot("recheck").await.unwrap();
        assert!(crate::control::provider_output_has_startup_ready_prompt(
            "opencode",
            &settled.visible_grid
        ));

        // The reader could not resolve it on that chunk, so its evaluation
        // yields false and startup stays pending. This is the observed failure.
        let mut startup_prompt_pending = true;
        assert!(!startup_prompt_ready_for_reader(
            "opencode",
            startup_prompt_pending,
            CLAUDE_TRUST_CONFIRMATION_NOT_STARTED,
            None,
        ));
        assert!(startup_prompt_pending, "startup is still waiting");
        assert!(startup_readiness_needs_recheck(
            "opencode",
            startup_prompt_pending,
            false,
        ));

        // Exercise the actual bounded broker recheck, including the runtime
        // identity guard, rather than merely rerunning the prompt predicate.
        let interval = std::time::Duration::from_millis(1);
        assert!(
            wait_for_opencode_startup_screen(&broker, "recheck", generation, 1, interval).await,
            "a settled current composer completes the lost evaluation"
        );
        assert!(
            !wait_for_opencode_startup_screen(&broker, "missing", generation, 1, interval).await,
            "a missing screen cannot authorize readiness"
        );
        assert!(
            !wait_for_opencode_startup_screen(&broker, "recheck", generation + 1, 1, interval)
                .await,
            "a replaced runtime cannot authorize the old reader"
        );
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "recheck",
                generation,
                b"\x1b[2J\x1b[HLoading session...".to_vec(),
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert!(
            !wait_for_opencode_startup_screen(&broker, "recheck", generation, 1, interval).await,
            "an unready current screen cannot authorize readiness"
        );
        assert!(!startup_readiness_needs_recheck("claude", true, false));
        assert!(!startup_readiness_needs_recheck("pi", true, false));

        // The async publication wakes the reader's title gate on its next
        // chunk; a failed publication must leave that gate in place.
        let recheck_published = std::sync::atomic::AtomicBool::new(false);
        finish_startup_pending_after_recheck(&mut startup_prompt_pending, &recheck_published);
        assert!(startup_prompt_pending);
        recheck_published.store(true, std::sync::atomic::Ordering::Release);
        finish_startup_pending_after_recheck(&mut startup_prompt_pending, &recheck_published);
        assert!(!startup_prompt_pending);

        assert!(
            input_rx.try_recv().is_err(),
            "rechecking startup never submits input"
        );
    }

    #[test]
    fn rejected_startup_publication_releases_claim_for_current_runtime() {
        let claimed = std::sync::atomic::AtomicBool::new(false);
        assert!(claim_startup_readiness(&claimed));
        assert!(!claim_startup_readiness(&claimed));
        finish_startup_readiness_claim(&claimed, false);
        assert!(claim_startup_readiness(&claimed));
        finish_startup_readiness_claim(&claimed, true);
        assert!(!claim_startup_readiness(&claimed));
    }

    #[tokio::test]
    async fn ready_chunk_while_recheck_claimed_is_published_without_more_output() {
        let broker = crate::state::terminal_session::TerminalSessionBroker::default();
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel(1);
        let generation = broker
            .start_or_replace_runtime(
                "handoff",
                crate::state::terminal_session::TerminalRuntimeHandles::new(input_tx, |_| Ok(())),
                wardian_core::models::TerminalGeometry {
                    cols: 120,
                    rows: 24,
                },
            )
            .await
            .unwrap();
        let broker = std::sync::Arc::new(broker);
        let output_broker = broker.clone();
        tokio::task::spawn_blocking(move || {
            output_broker.process_output_blocking(
                "handoff",
                generation,
                b"\x1b[2J\x1b[HAsk anything...\r\nBuild  mimo-v2.5-free\r\nctrl+p commands"
                    .to_vec(),
            )
        })
        .await
        .unwrap()
        .unwrap();
        let initial_sequence = broker.snapshot("handoff").await.unwrap().sequence_barrier;
        let claimed = std::sync::atomic::AtomicBool::new(false);
        let reader_observed = std::sync::atomic::AtomicBool::new(false);
        let publications = std::sync::atomic::AtomicUsize::new(0);
        assert!(
            retry_startup_readiness(
                &claimed,
                1,
                || wait_for_opencode_startup_screen(
                    &broker,
                    "handoff",
                    generation,
                    1,
                    std::time::Duration::from_millis(1),
                ),
                || {
                    let attempt = publications.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let claimed = &claimed;
                    let reader_observed = &reader_observed;
                    async move {
                        if attempt == 0 {
                            assert!(
                                !claim_startup_readiness(claimed),
                                "reader sees the last ready chunk while recheck owns the claim"
                            );
                            reader_observed.store(true, std::sync::atomic::Ordering::Release);
                            false
                        } else {
                            true
                        }
                    }
                },
            )
            .await
        );
        assert!(reader_observed.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(publications.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            broker.snapshot("handoff").await.unwrap().sequence_barrier,
            initial_sequence
        );
        assert!(input_rx.try_recv().is_err());
    }

    #[test]
    fn antigravity_user_turn_receipt_tracker_skips_restored_history_and_deduplicates() {
        let mut tracker = AntigravityUserTurnReceiptTracker::default();

        assert!(!tracker.observe(Some(8), true));
        assert!(!tracker.observe(Some(8), true));
        assert!(tracker.observe(Some(12), true));
        assert!(!tracker.observe(Some(12), true));
    }

    #[test]
    fn antigravity_user_turn_receipt_tracker_accepts_first_fresh_step() {
        let mut tracker = AntigravityUserTurnReceiptTracker::default();

        assert!(!tracker.observe(None, false));
        assert!(tracker.observe(Some(4), false));
        assert!(!tracker.observe(Some(4), false));
    }

    fn antigravity_message(
        step_index: u64,
        role: AgentChatRole,
        text: &str,
    ) -> AntigravityConversationMessage {
        AntigravityConversationMessage {
            step_index,
            source: None,
            role,
            text: text.to_string(),
        }
    }

    #[test]
    fn antigravity_transcript_tracker_projects_fresh_messages_and_changed_steps_once() {
        let mut tracker = AntigravityTranscriptTracker::default();
        let initial = vec![
            antigravity_message(2, AgentChatRole::User, "Run the check."),
            antigravity_message(3, AgentChatRole::Assistant, "Working."),
        ];

        let projected = tracker.observe(&initial, false);
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].role, "user");
        assert_eq!(projected[1].text, "Working.");
        assert!(tracker.observe(&initial, false).is_empty());

        let changed = vec![
            initial[0].clone(),
            antigravity_message(3, AgentChatRole::Assistant, "Finished."),
        ];
        let projected = tracker.observe(&changed, false);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].text, "Finished.");
        assert_eq!(projected[0].source.as_deref(), Some("antigravity_sqlite"));
    }

    #[test]
    fn antigravity_transcript_tracker_positions_restored_history_before_projecting_new_rows() {
        let mut tracker = AntigravityTranscriptTracker::default();
        let history = vec![antigravity_message(
            8,
            AgentChatRole::Assistant,
            "Historical answer.",
        )];

        assert!(tracker.observe(&history, true).is_empty());
        let current = vec![
            history[0].clone(),
            antigravity_message(9, AgentChatRole::User, "New request."),
        ];
        let projected = tracker.observe(&current, true);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].text, "New request.");
    }

    #[test]
    fn antigravity_transcript_tracker_bounds_retained_history_to_the_overlap() {
        let mut tracker = AntigravityTranscriptTracker::default();
        let messages = (0..64)
            .map(|index| antigravity_message(index, AgentChatRole::Assistant, "progress"))
            .collect::<Vec<_>>();

        tracker.observe(&messages, false);

        assert_eq!(tracker.latest_step_index, Some(63));
        assert_eq!(tracker.minimum_step_index(), Some(47));
        assert!(tracker
            .observed_text
            .keys()
            .all(|(step_index, _)| *step_index >= 47));
        assert!(tracker.observed_text.len() <= 17);
    }

    #[test]
    fn antigravity_database_watermark_changes_with_database_or_wal_content() {
        let temp = tempfile::tempdir().expect("temp dir");
        let database = temp.path().join("conversation.db");
        let wal = temp.path().join("conversation.db-wal");
        std::fs::write(&database, b"database").expect("write database");

        let initial = antigravity_database_watermark(&database).expect("initial watermark");
        assert_eq!(
            antigravity_database_watermark(&database),
            Some(initial.clone())
        );

        std::fs::write(&wal, b"wal").expect("write wal");
        let with_wal = antigravity_database_watermark(&database).expect("wal watermark");
        assert_ne!(with_wal, initial);

        std::fs::write(&database, b"database-expanded").expect("update database");
        let expanded = antigravity_database_watermark(&database).expect("expanded watermark");
        assert_ne!(expanded, with_wal);
    }

    #[test]
    fn antigravity_fresh_launch_ignores_preexisting_workspace_mapping() {
        let (conversation_id, capture_identity) =
            antigravity_watcher_conversation(None, Some("conversation-123"), || {
                Some("conversation-123".to_string())
            });

        assert_eq!(conversation_id, None);
        assert!(!capture_identity);
    }

    #[test]
    fn antigravity_restored_identity_skips_conversation_discovery() {
        let discovery_called = std::cell::Cell::new(false);

        let (conversation_id, capture_identity) = antigravity_watcher_conversation(
            Some("restored-conversation".to_string()),
            None,
            || {
                discovery_called.set(true);
                Some("different-conversation".to_string())
            },
        );

        assert_eq!(conversation_id.as_deref(), Some("restored-conversation"));
        assert!(!capture_identity);
        assert!(!discovery_called.get());
    }

    #[test]
    fn opencode_composer_readiness_records_receipt_and_enables_resume_delta() {
        let temp = tempfile::tempdir().unwrap();
        let store = wardian_core::memory::MemoryStore::open(temp.path().join("memory.db")).unwrap();
        let agent_id = "opencode-memory-agent";
        let workspace = temp.path().to_string_lossy().to_string();
        let process_key = "opencode-provider-session";
        store
            .save(
                &wardian_core::memory::MemoryActor::Operator,
                wardian_core::memory::SaveMemoryRequest {
                    agent_id: agent_id.into(),
                    workspace: Some(workspace.clone()),
                    kind: wardian_core::memory::MemoryKind::Stable,
                    text: "Initial OpenCode memory".into(),
                    evidence_excerpt: "Established before interactive startup.".into(),
                    sources: vec![],
                    idempotency_key: None,
                },
            )
            .unwrap();
        let brief = store
            .compile_brief(
                &wardian_core::memory::MemoryActor::agent(agent_id),
                agent_id,
                Some(&workspace),
                "opencode",
                process_key,
                false,
                8_000,
            )
            .unwrap();
        let mut pending = Some((store, brief, workspace.clone(), process_key.into()));

        let title_event = "\u{1b}]0;OpenCode\u{7}";
        let title = extract_terminal_titles(title_event)
            .into_iter()
            .last()
            .expect("OpenCode title");
        assert!(!crate::control::provider_output_has_startup_ready_prompt(
            "opencode", &title
        ));
        assert!(pending.is_some());
        assert!(crate::control::provider_output_has_startup_ready_prompt(
            "opencode",
            "Ask anything...\nBuild  mimo-v2.5-free\nctrl+p commands",
        ));
        assert!(record_pending_memory_injection(
            &mut pending,
            agent_id,
            "opencode"
        ));
        assert!(!record_pending_memory_injection(
            &mut pending,
            agent_id,
            "opencode"
        ));
        assert!(pending.is_none());

        let store = wardian_core::memory::MemoryStore::open(temp.path().join("memory.db")).unwrap();
        assert_eq!(
            store
                .list_events(&wardian_core::memory::MemoryActor::Operator, agent_id,)
                .unwrap()
                .into_iter()
                .filter(|event| event.action == "loaded")
                .count(),
            1
        );
        store
            .save(
                &wardian_core::memory::MemoryActor::Operator,
                wardian_core::memory::SaveMemoryRequest {
                    agent_id: agent_id.into(),
                    workspace: Some(workspace.clone()),
                    kind: wardian_core::memory::MemoryKind::Current,
                    text: "Later OpenCode memory".into(),
                    evidence_excerpt: "Established after the startup receipt.".into(),
                    sources: vec![],
                    idempotency_key: None,
                },
            )
            .unwrap();
        let resumed = store
            .compile_brief(
                &wardian_core::memory::MemoryActor::agent(agent_id),
                agent_id,
                Some(&workspace),
                "opencode",
                process_key,
                true,
                8_000,
            )
            .unwrap();
        assert_eq!(
            resumed.kind,
            wardian_core::memory::MemoryBriefKind::ResumeDelta
        );
        assert!(resumed.context_text.contains("Later OpenCode memory"));
        assert!(!resumed.context_text.contains("Initial OpenCode memory"));
    }
}

use wardian_cli::control_client::{build_runtime, send_request};
pub(crate) use wardian_cli::control_client::{
    messaging, require_current_message_origin, ControlEndpointError,
};

use std::{
    fmt,
    io::{self, Write},
    time::{Duration, Instant},
};

use wardian_core::browser::{
    BrowserActionResult, BrowserGetResult, BrowserScreenshotResult, BrowserSessionSummary,
    ConsoleEntry, PageSnapshot,
};
use wardian_core::control::{
    AgentDoctorResponse, AgentListResponse, AgentResponse, AgentSpawnAdmissionResponse,
    AgentSpawnOperationResponse, AgentUpdateResponse, AgentWatchResponse,
    AgentWorktreeListResponse, AgentWorktreeMutationResponse, AgentWorktreeSummary,
    AutomationRunResponse, ControlRequest, ConversationListResponse, ConversationShowResponse,
    InboxListResponse, InboxNotificationPayload, InboxNotificationResponse, MessageOrigin,
    NativeDeliveryCapabilitiesResponse, NativeDeliveryInspectResponse,
};
use wardian_core::identity::AgentIdentity;

const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
const CONTROL_INBOX_TIMEOUT: Duration = Duration::from_secs(10);
const CONTROL_GIT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const CONTROL_DIAGNOSTIC_TIMEOUT: Duration = Duration::from_secs(15);
const CONTROL_MUTATION_TIMEOUT: Duration = Duration::from_secs(30);

struct AgentWatchRequest<'a> {
    target: &'a str,
    since: Option<&'a str>,
    until: Option<&'a str>,
    include: Vec<String>,
    tail_bytes: Option<usize>,
    follow: bool,
    timeout: Duration,
    output_echo_guard: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ControlOperation {
    AgentList,
    OwnerRosterProof,
    ControllerAutomationLookup,
    AgentDoctor,
    AgentDelete,
    AgentRename,
    AgentRestart,
    AgentNewSession,
    AgentReleaseHold,
    AgentPauseRecovery,
    AgentAdoptArchive,
    AgentArchiveVacancy,
    AgentPause,
    AgentResume,
    AgentModels,
    AgentSpawnAsync,
    AgentSpawnRecover,
    AgentSpawnGet,
    AgentSpawnWait {
        requested: Duration,
    },
    AgentUpdate,
    AgentClone,
    AgentWorktreeList,
    AgentWorktreeEnable,
    AgentWorktreeJoin,
    AgentWorktreeDisable,
    ConversationList,
    ConversationShow,
    InboxList,
    ArtifactPresent,
    ArtifactShow,
    ArtifactReviewShow,
    WatchlistsChanged,
    TopologyMutate,
    RemoteClientPairingOffer,
    AutomationRun,
    Delivery {
        requested: Duration,
    },
    NotifyCreate,
    NotifyWait {
        requested: Duration,
    },
    AgentWatch {
        requested: Duration,
        target: String,
        until: String,
    },
    /// Any `wardian browser` call. The budget is the call's own, because a
    /// `wait` is bounded by its `--timeout-ms` while an `open` is bounded by
    /// how long a browser takes to start.
    Browser {
        requested: Duration,
    },
}

#[derive(Debug)]
pub struct WaitTimeoutError {
    target: String,
    until: String,
    last_status: String,
}

impl WaitTimeoutError {
    pub fn new(target: &str, until: &str, last_status: &str) -> Self {
        Self {
            target: target.to_string(),
            until: until.to_string(),
            last_status: last_status.to_string(),
        }
    }
}

impl fmt::Display for WaitTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "timed out waiting for {} to reach {}; last status: {}",
            self.target, self.until, self.last_status
        )
    }
}

impl std::error::Error for WaitTimeoutError {}

#[derive(Debug)]
pub struct WatchTimeoutError {
    target: String,
    until: String,
    last_status: String,
}

impl WatchTimeoutError {
    pub fn new(target: &str, until: &str, last_status: &str) -> Self {
        Self {
            target: target.to_string(),
            until: until.to_string(),
            last_status: last_status.to_string(),
        }
    }
}

impl fmt::Display for WatchTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "timed out watching {} for {}; last status: {}",
            self.target, self.until, self.last_status
        )
    }
}

impl std::error::Error for WatchTimeoutError {}

#[derive(Debug)]
pub struct WaitTargetNotFoundError {
    target: String,
}

impl WaitTargetNotFoundError {
    pub fn new(target: &str) -> Self {
        Self {
            target: target.to_string(),
        }
    }
}

impl fmt::Display for WaitTargetNotFoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "agent not found: {}", self.target)
    }
}

impl std::error::Error for WaitTargetNotFoundError {}

pub struct AutomationRunRequest {
    pub path: String,
    pub provider: Option<String>,
    pub workspace: Option<String>,
    pub input: serde_json::Value,
    pub bindings: std::collections::HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

pub fn list_agents() -> io::Result<Vec<AgentIdentity>> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentList,
        send_request(ControlRequest::AgentList),
    )?;
    let response: AgentListResponse =
        serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(response.agents)
}

pub fn owner_roster_proof(requested_agent_ids: Vec<String>) -> io::Result<serde_json::Value> {
    let token = std::env::var("WARDIAN_CONTROLLER_TOKEN").map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "WARDIAN_CONTROLLER_TOKEN is required",
        )
    })?;
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::OwnerRosterProof,
        send_request(ControlRequest::OwnerRosterProof {
            token: wardian_core::control::ControllerSecret::new(token),
            requested_agent_ids,
        }),
    )
}

/// Send exactly one controller automation request. Dropping the client
/// connection on timeout gives no launch or no-effect evidence.
pub fn controller_automation(request: ControlRequest) -> io::Result<serde_json::Value> {
    let operation = match &request {
        ControlRequest::ControllerAutomationLaunch { .. } => ControlOperation::AutomationRun,
        ControlRequest::ControllerAutomationLookup { .. } => {
            ControlOperation::ControllerAutomationLookup
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected controller automation",
            ))
        }
    };
    let runtime = build_runtime()?;
    timeout_block(&runtime, operation, send_request(request))
}

/// Ask the app to issue one offer; never retry or persist the returned secret.
pub fn remote_client_pairing_offer(client_origin: &str) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::RemoteClientPairingOffer,
        send_request(ControlRequest::RemoteClientPairingOffer {
            client_origin: client_origin.to_string(),
        }),
    )
}

/// Topology is the control plane's single writer: every mutation is
/// authorized and persisted by the app, never by the CLI directly.
pub fn topology_link(
    a: &str,
    b: &str,
    caller_session_id: Option<&str>,
) -> io::Result<wardian_core::control::TopologyMutationResponse> {
    topology_mutate(ControlRequest::TopologyLink {
        a: a.to_string(),
        b: b.to_string(),
        caller_session_id: caller_session_id.map(str::to_string),
    })
}

pub fn topology_unlink(
    a: &str,
    b: &str,
    caller_session_id: Option<&str>,
) -> io::Result<wardian_core::control::TopologyMutationResponse> {
    topology_mutate(ControlRequest::TopologyUnlink {
        a: a.to_string(),
        b: b.to_string(),
        caller_session_id: caller_session_id.map(str::to_string),
    })
}

pub fn topology_ignore(
    a: &str,
    b: &str,
    caller_session_id: Option<&str>,
) -> io::Result<wardian_core::control::TopologyMutationResponse> {
    topology_mutate(ControlRequest::TopologyIgnore {
        a: a.to_string(),
        b: b.to_string(),
        caller_session_id: caller_session_id.map(str::to_string),
    })
}

pub fn topology_unignore(
    a: &str,
    b: &str,
    caller_session_id: Option<&str>,
) -> io::Result<wardian_core::control::TopologyMutationResponse> {
    topology_mutate(ControlRequest::TopologyUnignore {
        a: a.to_string(),
        b: b.to_string(),
        caller_session_id: caller_session_id.map(str::to_string),
    })
}

fn topology_mutate(
    request: ControlRequest,
) -> io::Result<wardian_core::control::TopologyMutationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::TopologyMutate,
        send_request(request),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn agent_doctor(target: &str) -> io::Result<AgentDoctorResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentDoctor,
        send_request(ControlRequest::AgentDoctor {
            target: target.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_delete(target: &str, confirm_name: &str, force: bool) -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentDelete,
        send_request(ControlRequest::AgentDelete {
            target: target.to_string(),
            confirm_name: confirm_name.to_string(),
            force,
        }),
    )
    .map(|_| ())
}

pub fn agent_rename(target: &str, name: &str) -> io::Result<AgentUpdateResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentRename,
        send_request(ControlRequest::AgentRename {
            target: target.to_string(),
            name: name.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn agent_restart(target: &str) -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentRestart,
        send_request(ControlRequest::AgentRestart {
            target: target.to_string(),
        }),
    )
    .map(|_| ())
}

pub fn agent_pause(target: &str) -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentPause,
        send_request(ControlRequest::AgentPause {
            target: target.to_string(),
        }),
    )
    .map(|_| ())
}

/// Request the desktop New Session lifecycle without a resume fallback.
pub fn agent_new_session(target: &str) -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentNewSession,
        send_request(ControlRequest::AgentNewSession {
            target: target.to_string(),
        }),
    )
    .map(|_| ())
}

/// Submit one explicit attestation; an older app rejection is terminal.
pub fn agent_release_hold(
    target: &str,
    acquisition_id: &str,
    operator_verified_exit: bool,
) -> io::Result<wardian_core::control::AgentReleaseHoldResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentReleaseHold,
        send_request(ControlRequest::AgentReleaseHold {
            target: target.to_string(),
            acquisition_id: acquisition_id.to_string(),
            operator_verified_exit,
            origin: require_current_message_origin().ok(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

/// Submit a local Pause recovery request with no offline fallback.
pub(crate) fn pause_recovery(request: ControlRequest) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentPauseRecovery,
        send_request(request),
    )
}

/// Submit recorded approval once; retries retain the caller's authorization ID.
pub fn agent_adopt_archive(
    target: &str,
    request: wardian_core::control::ArchiveAdoptionRequest,
) -> io::Result<wardian_core::control::ArchiveAdoptionResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentAdoptArchive,
        send_request(ControlRequest::AgentAdoptArchive {
            target: target.to_string(),
            request,
            origin: require_current_message_origin().ok(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

/// Submit one vacancy authorization to the desktop; errors never permit an offline write.
pub fn agent_archive_vacancy(
    target: &str,
    request: wardian_core::control::ArchiveVacancyRequest,
) -> io::Result<wardian_core::control::ArchiveVacancyResponse> {
    request
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentArchiveVacancy,
        send_request(ControlRequest::AgentArchiveVacancy {
            target: target.to_string(),
            request,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_resume(target: &str) -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentResume,
        send_request(ControlRequest::AgentResume {
            target: target.to_string(),
        }),
    )
    .map(|_| ())
}

pub fn agent_spawn_admit(
    operation_id: &str,
    request: wardian_core::agent_spawn::AgentSpawnRequest,
) -> io::Result<AgentSpawnAdmissionResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnAsync,
        send_request(ControlRequest::AgentSpawnAsync {
            operation_id: operation_id.to_string(),
            request,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_spawn_operation(operation_id: &str) -> io::Result<AgentSpawnOperationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnGet,
        send_request(ControlRequest::AgentSpawnOperationGet {
            operation_id: operation_id.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_spawn_wait(
    operation_id: &str,
    timeout: Duration,
) -> io::Result<AgentSpawnOperationResponse> {
    let runtime = build_runtime()?;
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnWait { requested: timeout },
        send_request(ControlRequest::AgentSpawnOperationWait {
            operation_id: operation_id.to_string(),
            timeout_ms,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_spawn_recover(
    request: wardian_core::agent_spawn::recovery::Request,
) -> io::Result<wardian_core::agent_spawn::recovery::Response> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnRecover,
        send_request(ControlRequest::AgentSpawnRecover { request }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_spawn_abandon(
    request: wardian_core::agent_spawn::recovery::abandon::Request,
) -> io::Result<wardian_core::agent_spawn::recovery::abandon::Receipt> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnRecover,
        send_request(ControlRequest::AgentSpawnAbandon { request }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn agent_spawn_cancel(
    operation_id: &str,
    expected_attempt: &str,
) -> io::Result<wardian_core::control::AgentSpawnAdmissionResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentSpawnRecover,
        send_request(ControlRequest::AgentSpawnCancel {
            operation_id: operation_id.to_string(),
            expected_attempt: expected_attempt.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

/// Persist the generated idempotency key before the request can reach the app.
pub fn persist_spawn_submission_receipt(operation_id: &str) -> io::Result<()> {
    let home = wardian_core::paths::wardian_home()
        .ok_or_else(|| io::Error::other("could not resolve Wardian home for spawn receipt"))?;
    let directory = home.join("spawn-submissions");
    std::fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join(format!("{operation_id}.json"));
    let receipt = serde_json::json!({
        "schema": 1,
        "operation_id": operation_id,
        "created_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    serde_json::to_writer(&mut file, &receipt)
        .map_err(|error| io::Error::other(error.to_string()))?;
    file.write_all(b"\n")?;
    file.sync_all()
}

pub fn agent_models(provider: &str, force_refresh: bool) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::AgentModels,
        send_request(ControlRequest::AgentModels {
            provider: provider.to_string(),
            force_refresh,
        }),
    )
}

pub fn agent_update(
    target: &str,
    class: Option<&str>,
    workspace: Option<&str>,
    description: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> io::Result<AgentUpdateResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentUpdate,
        send_request(ControlRequest::AgentUpdate {
            target: target.to_string(),
            class: class.map(str::to_string),
            workspace: workspace.map(str::to_string),
            description: description.map(str::to_string),
            model: model.map(|value| Some(value.to_string())),
            reasoning_effort: reasoning_effort.map(|value| Some(value.to_string())),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn agent_clone(target: &str, name: Option<&str>) -> io::Result<AgentIdentity> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentClone,
        send_request(ControlRequest::AgentClone {
            target: target.to_string(),
            name: name.map(str::to_string),
        }),
    )?;
    let resp: AgentResponse =
        serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(resp.agent)
}

pub fn agent_worktree_list() -> io::Result<Vec<AgentWorktreeSummary>> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentWorktreeList,
        send_request(ControlRequest::AgentWorktreeList),
    )?;
    let resp: AgentWorktreeListResponse =
        serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(resp.worktrees)
}

pub fn agent_worktree_enable(
    target: &str,
    name: Option<&str>,
) -> io::Result<AgentWorktreeMutationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentWorktreeEnable,
        send_request(ControlRequest::AgentWorktreeEnable {
            target: target.to_string(),
            name: name.map(str::to_string),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn agent_worktree_join(
    target: &str,
    worktree: &str,
) -> io::Result<AgentWorktreeMutationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentWorktreeJoin,
        send_request(ControlRequest::AgentWorktreeJoin {
            target: target.to_string(),
            worktree: worktree.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn agent_worktree_disable(target: &str) -> io::Result<AgentWorktreeMutationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentWorktreeDisable,
        send_request(ControlRequest::AgentWorktreeDisable {
            target: target.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn conversation_list(
    agent: Option<&str>,
    scope_all: bool,
) -> io::Result<ConversationListResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::ConversationList,
        send_request(ControlRequest::ConversationList {
            agent: agent.map(str::to_string),
            scope_all,
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn conversation_show(conversation_id: &str) -> io::Result<ConversationShowResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::ConversationShow,
        send_request(ControlRequest::ConversationShow {
            conversation_id: conversation_id.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn inbox_list_page(
    offset: usize,
    types: Vec<String>,
    sources: Vec<String>,
    unread: bool,
    limit: usize,
) -> io::Result<InboxListResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::InboxList,
        send_request(ControlRequest::InboxList {
            offset,
            types,
            sources,
            unread,
            limit,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub fn artifact_present(
    path: &str,
    title: Option<&str>,
    description: Option<&str>,
    artifact_id: Option<&str>,
    force_new: bool,
    addressed_comment_ids: &[String],
    origin: MessageOrigin,
) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::ArtifactPresent,
        send_request(ControlRequest::ArtifactPresent {
            path: path.to_string(),
            title: title.map(str::to_string),
            description: description.map(str::to_string),
            artifact_id: artifact_id.map(str::to_string),
            force_new,
            addressed_comment_ids: addressed_comment_ids.to_vec(),
            origin,
        }),
    )
}

pub fn artifact_show(artifact_id: &str, version_id: Option<&str>) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::ArtifactShow,
        send_request(ControlRequest::ArtifactShow {
            artifact_id: artifact_id.to_string(),
            version_id: version_id.map(str::to_string),
        }),
    )
}

pub fn artifact_review_show(
    artifact_id: &str,
    review_id: Option<&str>,
    latest: bool,
) -> io::Result<serde_json::Value> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::ArtifactReviewShow,
        send_request(ControlRequest::ArtifactReviewShow {
            artifact_id: artifact_id.to_string(),
            review_id: review_id.map(str::to_string),
            latest,
        }),
    )
}

pub fn notify_watchlists_changed() -> io::Result<()> {
    let runtime = build_runtime()?;
    timeout_block(
        &runtime,
        ControlOperation::WatchlistsChanged,
        send_request(ControlRequest::WatchlistsChanged),
    )
    .map(|_| ())
}

pub fn automation_run(request: AutomationRunRequest) -> io::Result<AutomationRunResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AutomationRun,
        send_request(ControlRequest::AutomationRun {
            path: request.path,
            provider: request.provider,
            workspace: request.workspace,
            input: Some(request.input),
            bindings: Some(request.bindings),
            assignments: None,
            caller_agent_id: std::env::var("WARDIAN_SESSION_ID").ok(),
            memory_capability: std::env::var(wardian_core::memory::MEMORY_CAPABILITY_ENV).ok(),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

pub fn create_notification(
    notification: InboxNotificationPayload,
    origin: MessageOrigin,
) -> io::Result<InboxNotificationResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::NotifyCreate,
        send_request(ControlRequest::NotifyCreate {
            notification,
            origin,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn wait_for_notification(
    notification_id: &str,
    timeout: Duration,
) -> io::Result<InboxNotificationResponse> {
    let origin = require_current_message_origin()?;
    let timeout_ms = u64::try_from(timeout.as_millis()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "notification timeout is too large",
        )
    })?;
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::NotifyWait { requested: timeout },
        send_request(ControlRequest::NotifyWait {
            notification_id: notification_id.to_string(),
            timeout_ms: Some(timeout_ms),
            origin,
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

pub fn delivery_get(
    interaction_id: &str,
    evidence_limit: usize,
) -> io::Result<NativeDeliveryInspectResponse> {
    send_delivery_request(ControlRequest::DeliveryGet {
        interaction_id: interaction_id.to_string(),
        evidence_limit: Some(evidence_limit),
    })
}

pub fn delivery_cancel(interaction_id: &str) -> io::Result<NativeDeliveryInspectResponse> {
    send_delivery_request(ControlRequest::DeliveryCancel {
        interaction_id: interaction_id.to_string(),
    })
}

pub fn delivery_withdraw(interaction_id: &str) -> io::Result<NativeDeliveryInspectResponse> {
    send_delivery_request(ControlRequest::DeliveryWithdraw {
        interaction_id: interaction_id.to_string(),
    })
}

pub fn delivery_capabilities(target: &str) -> io::Result<NativeDeliveryCapabilitiesResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::Delivery {
            requested: CONTROL_MUTATION_TIMEOUT,
        },
        send_request(ControlRequest::DeliveryCapabilities {
            target: target.to_string(),
        }),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

fn send_delivery_request(request: ControlRequest) -> io::Result<NativeDeliveryInspectResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::Delivery {
            requested: CONTROL_MUTATION_TIMEOUT,
        },
        send_request(request),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

/// Wait for a matching status within one elapsed-time budget, including IPC and
/// polling sleeps. A zero budget expires without reading the endpoint.
pub fn wait_agent_until(target: &str, until: &str, timeout: Duration) -> io::Result<AgentIdentity> {
    wait_agent_until_after_snapshot(target, until, timeout, None)
}

pub fn agent_watch(
    target: &str,
    since: Option<&str>,
    until: Option<&str>,
    include: Vec<String>,
    tail_bytes: Option<usize>,
    follow: bool,
    timeout: Duration,
) -> io::Result<AgentWatchResponse> {
    agent_watch_with_output_echo_guard(AgentWatchRequest {
        target,
        since,
        until,
        include,
        tail_bytes,
        follow,
        timeout,
        output_echo_guard: None,
    })
}

fn agent_watch_with_output_echo_guard(
    request: AgentWatchRequest<'_>,
) -> io::Result<AgentWatchResponse> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::AgentWatch {
            requested: request.timeout,
            target: request.target.to_string(),
            until: request.until.unwrap_or("snapshot").to_string(),
        },
        send_request(ControlRequest::AgentWatch {
            target: request.target.to_string(),
            since: request.since.map(str::to_string),
            until: request.until.map(str::to_string),
            include: request.include,
            tail_bytes: request.tail_bytes,
            follow: request.follow,
            timeout_ms: Some(request.timeout.as_millis().try_into().unwrap_or(u64::MAX)),
            output_echo_guard: request.output_echo_guard.map(str::to_string),
        }),
    )?;
    serde_json::from_value(value).map_err(|e| io::Error::other(e.to_string()))
}

/// Wait for a newer matching observation, charging the initial cursor snapshot
/// and subsequent watch against the same elapsed-time budget.
pub fn wait_agent_until_next(
    target: &str,
    until: &str,
    timeout: Duration,
) -> io::Result<AgentWatchResponse> {
    wait_agent_until_next_with(target, until, timeout, |since, condition, budget| {
        let runtime = build_runtime()?;
        let remaining = budget.remaining().ok_or_else(wait_transport_timeout)?;
        let requested = if since.is_none() {
            remaining.min(Duration::from_secs(5))
        } else {
            remaining
        };
        let value = wait_transport(
            &runtime,
            budget,
            watch_timeout_for(requested),
            send_request(ControlRequest::AgentWatch {
                target: target.to_string(),
                since: since.map(str::to_string),
                until: condition.map(str::to_string),
                include: vec!["status".to_string()],
                tail_bytes: Some(4096),
                follow: false,
                timeout_ms: Some(requested.as_millis().try_into().unwrap_or(u64::MAX)),
                output_echo_guard: None,
            }),
        )?;
        serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
    })
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

fn timeout_block(
    runtime: &tokio::runtime::Runtime,
    operation: ControlOperation,
    fut: impl std::future::Future<Output = io::Result<serde_json::Value>>,
) -> io::Result<serde_json::Value> {
    let timeout = operation_timeout(&operation);
    match runtime.block_on(async { tokio::time::timeout(timeout, fut).await }) {
        Ok(result) => result,
        Err(_) => match operation {
            ControlOperation::AgentWatch { target, until, .. } => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                WatchTimeoutError::new(&target, &until, "unknown"),
            )),
            _ => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Wardian control endpoint timed out",
            )),
        },
    }
}

fn operation_timeout(operation: &ControlOperation) -> Duration {
    match operation {
        ControlOperation::AgentList | ControlOperation::AgentSpawnGet => CONTROL_TIMEOUT,
        ControlOperation::ControllerAutomationLookup => Duration::from_secs(5),
        ControlOperation::AgentDoctor | ControlOperation::OwnerRosterProof => {
            CONTROL_DIAGNOSTIC_TIMEOUT
        }
        ControlOperation::ConversationList
        | ControlOperation::ConversationShow
        | ControlOperation::ArtifactShow
        | ControlOperation::ArtifactReviewShow
        | ControlOperation::WatchlistsChanged => CONTROL_TIMEOUT,
        ControlOperation::InboxList => CONTROL_INBOX_TIMEOUT,
        ControlOperation::AgentDelete
        | ControlOperation::AgentRename
        | ControlOperation::AgentRestart
        | ControlOperation::AgentNewSession
        | ControlOperation::AgentReleaseHold
        | ControlOperation::AgentPauseRecovery
        | ControlOperation::AgentAdoptArchive
        | ControlOperation::AgentArchiveVacancy
        | ControlOperation::AgentPause
        | ControlOperation::AgentResume
        | ControlOperation::AgentModels
        | ControlOperation::AgentSpawnAsync
        | ControlOperation::AgentSpawnRecover
        | ControlOperation::AgentUpdate
        | ControlOperation::AgentClone
        | ControlOperation::AgentWorktreeEnable
        | ControlOperation::AgentWorktreeJoin
        | ControlOperation::AgentWorktreeDisable
        | ControlOperation::AutomationRun
        | ControlOperation::ArtifactPresent
        | ControlOperation::NotifyCreate
        | ControlOperation::TopologyMutate
        | ControlOperation::RemoteClientPairingOffer => CONTROL_MUTATION_TIMEOUT,
        ControlOperation::Delivery { requested } => watch_timeout_for(*requested),
        ControlOperation::AgentSpawnWait { requested } => watch_timeout_for(*requested),
        ControlOperation::AgentWorktreeList => CONTROL_GIT_DISCOVERY_TIMEOUT,
        ControlOperation::AgentWatch { requested, .. } => watch_timeout_for(*requested),
        ControlOperation::NotifyWait { requested } => watch_timeout_for(*requested),
        ControlOperation::Browser { requested } => watch_timeout_for(*requested),
    }
}

fn watch_timeout_for(requested: Duration) -> Duration {
    requested + Duration::from_secs(5)
}

// ---------------------------------------------------------------------------
// wardian browser
// ---------------------------------------------------------------------------

/// Budget for a browser call that does not block on a page condition.
const BROWSER_TIMEOUT: Duration = Duration::from_secs(45);

/// Sends one browser control request and decodes its response.
fn browser_request<T: serde::de::DeserializeOwned>(
    request: ControlRequest,
    requested: Duration,
) -> io::Result<T> {
    let runtime = build_runtime()?;
    let value = timeout_block(
        &runtime,
        ControlOperation::Browser { requested },
        send_request(request),
    )?;
    serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))
}

/// The agent this terminal belongs to, used to scope `browser open` by default.
pub fn current_session_id() -> Option<String> {
    std::env::var("WARDIAN_SESSION_ID")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[allow(clippy::too_many_arguments)]
pub fn browser_open(
    url: Option<String>,
    agent: Option<String>,
    workspace: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    detached: bool,
    blank: bool,
) -> io::Result<BrowserSessionSummary> {
    browser_request(
        ControlRequest::BrowserOpen {
            url,
            agent,
            workspace,
            width,
            height,
            detached,
            blank,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_list() -> io::Result<Vec<BrowserSessionSummary>> {
    browser_request(ControlRequest::BrowserList, BROWSER_TIMEOUT)
}

pub fn browser_close(target: &str) -> io::Result<serde_json::Value> {
    browser_request(
        ControlRequest::BrowserClose {
            target: target.to_string(),
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_navigate(target: &str, action: &str) -> io::Result<BrowserSessionSummary> {
    browser_request(
        ControlRequest::BrowserNavigate {
            target: target.to_string(),
            action: action.to_string(),
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_get(
    target: &str,
    field: &str,
    selector: Option<String>,
) -> io::Result<BrowserGetResult> {
    browser_request(
        ControlRequest::BrowserGet {
            target: target.to_string(),
            field: field.to_string(),
            selector,
        },
        BROWSER_TIMEOUT,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn browser_wait(
    target: &str,
    load_state: Option<String>,
    selector: Option<String>,
    text: Option<String>,
    url_contains: Option<String>,
    function: Option<String>,
    timeout_ms: Option<u64>,
) -> io::Result<BrowserSessionSummary> {
    // The client budget must outlast the server's own wait, or the CLI would
    // report a transport timeout instead of the page condition that failed.
    let requested = Duration::from_millis(timeout_ms.unwrap_or(15_000));
    browser_request(
        ControlRequest::BrowserWait {
            target: target.to_string(),
            load_state,
            selector,
            text,
            url_contains,
            function,
            timeout_ms,
        },
        requested,
    )
}

pub fn browser_snapshot(target: &str, interactive: bool) -> io::Result<PageSnapshot> {
    browser_request(
        ControlRequest::BrowserSnapshot {
            target: target.to_string(),
            interactive,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_act(
    target: &str,
    element_ref: &str,
    action: &str,
    value: Option<String>,
    snapshot_after: bool,
) -> io::Result<BrowserActionResult> {
    browser_request(
        ControlRequest::BrowserAct {
            target: target.to_string(),
            element_ref: element_ref.to_string(),
            action: action.to_string(),
            value,
            snapshot_after,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_screenshot(
    target: &str,
    path: &str,
    full_page: bool,
) -> io::Result<BrowserScreenshotResult> {
    browser_request(
        ControlRequest::BrowserScreenshot {
            target: target.to_string(),
            path: path.to_string(),
            full_page,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_viewport(
    target: &str,
    width: Option<u32>,
    height: Option<u32>,
    reset: bool,
) -> io::Result<BrowserSessionSummary> {
    browser_request(
        ControlRequest::BrowserViewport {
            target: target.to_string(),
            width,
            height,
            reset,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_eval(target: &str, expression: &str) -> io::Result<serde_json::Value> {
    browser_request(
        ControlRequest::BrowserEval {
            target: target.to_string(),
            expression: expression.to_string(),
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_console(
    target: &str,
    level: Option<String>,
    clear: bool,
) -> io::Result<Vec<ConsoleEntry>> {
    browser_request(
        ControlRequest::BrowserConsole {
            target: target.to_string(),
            level,
            clear,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_network(
    target: &str,
    action: wardian_core::browser::NetworkAction,
) -> io::Result<serde_json::Value> {
    browser_request(
        ControlRequest::BrowserNetwork {
            target: target.to_string(),
            action,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_cookies(
    target: &str,
    action: wardian_core::browser::CookieAction,
) -> io::Result<Vec<wardian_core::browser::BrowserCookie>> {
    browser_request(
        ControlRequest::BrowserCookies {
            target: target.to_string(),
            action,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_storage(
    target: &str,
    area: wardian_core::browser::StorageArea,
    action: wardian_core::browser::StorageAction,
) -> io::Result<serde_json::Value> {
    browser_request(
        ControlRequest::BrowserStorage {
            target: target.to_string(),
            area,
            action,
        },
        BROWSER_TIMEOUT,
    )
}

pub fn browser_downloads(
    target: &str,
    clear: bool,
) -> io::Result<Vec<wardian_core::browser::DownloadRecord>> {
    browser_request(
        ControlRequest::BrowserDownloads {
            target: target.to_string(),
            clear,
        },
        BROWSER_TIMEOUT,
    )
}

struct WaitBudget {
    started_at: Instant,
    timeout: Duration,
}

impl WaitBudget {
    fn new(timeout: Duration) -> Self {
        Self {
            started_at: Instant::now(),
            timeout,
        }
    }

    fn remaining(&self) -> Option<Duration> {
        self.timeout
            .checked_sub(self.started_at.elapsed())
            .filter(|remaining| !remaining.is_zero())
    }
}

fn wait_transport_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Wardian control endpoint timed out",
    )
}

/// Limit the actual IPC future, not just the interval between requests. Runtime
/// construction and previous reads have already consumed part of the budget.
fn wait_transport<T>(
    runtime: &tokio::runtime::Runtime,
    budget: &WaitBudget,
    operation_limit: Duration,
    future: impl std::future::Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let remaining = budget.remaining().ok_or_else(wait_transport_timeout)?;
    let result = runtime
        .block_on(async { tokio::time::timeout(remaining.min(operation_limit), future).await })
        .map_err(|_| wait_transport_timeout())?;
    if result.is_ok() && budget.remaining().is_none() {
        return Err(wait_transport_timeout());
    }
    result
}

fn wait_agent_until_next_with<F>(
    target: &str,
    until: &str,
    timeout: Duration,
    mut watch: F,
) -> io::Result<AgentWatchResponse>
where
    F: FnMut(Option<&str>, Option<&str>, &WaitBudget) -> io::Result<AgentWatchResponse>,
{
    let budget = WaitBudget::new(timeout);
    let timeout_error = |status: &str| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            WatchTimeoutError::new(target, &format!("status:{until}"), status),
        )
    };
    budget.remaining().ok_or_else(|| timeout_error("unknown"))?;
    let initial = watch(None, None, &budget).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            timeout_error("unknown")
        } else {
            error
        }
    })?;
    budget
        .remaining()
        .ok_or_else(|| timeout_error(&initial.agent.status))?;
    let result = watch(
        Some(&initial.cursor),
        Some(&format!("status:{until}")),
        &budget,
    )
    .map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            timeout_error(&initial.agent.status)
        } else {
            error
        }
    })?;
    budget
        .remaining()
        .ok_or_else(|| timeout_error(&result.agent.status))?;
    Ok(result)
}

fn wait_agent_until_after_snapshot(
    target: &str,
    until: &str,
    timeout: Duration,
    initial_snapshot: Option<AgentIdentity>,
) -> io::Result<AgentIdentity> {
    wait_agent_until_after_snapshot_with(
        target,
        until,
        timeout,
        initial_snapshot,
        wait_target_snapshot,
        std::thread::sleep,
    )
}

fn wait_agent_until_after_snapshot_with<F, S>(
    target: &str,
    until: &str,
    timeout: Duration,
    initial_snapshot: Option<AgentIdentity>,
    mut snapshot: F,
    mut sleep: S,
) -> io::Result<AgentIdentity>
where
    F: FnMut(&str, &WaitBudget) -> io::Result<AgentIdentity>,
    S: FnMut(Duration),
{
    let budget = WaitBudget::new(timeout);
    let initial_status = initial_snapshot.as_ref().map(|agent| agent.status.as_str());
    let mut observed_away_from_initial = initial_status.is_none_or(|status| status != until);
    let mut last_status = initial_status.unwrap_or("unknown").to_string();
    let timeout_error = |status: &str| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            WaitTimeoutError::new(target, until, status),
        )
    };

    loop {
        budget
            .remaining()
            .ok_or_else(|| timeout_error(&last_status))?;
        let agent = snapshot(target, &budget).map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut && budget.remaining().is_none() {
                timeout_error(&last_status)
            } else {
                error
            }
        })?;
        let status = agent.status.as_str();
        last_status = status.to_string();
        // A slow snapshot is not a timely observation, even when it matches.
        budget.remaining().ok_or_else(|| timeout_error(status))?;

        if initial_status == Some(until) && status != until {
            observed_away_from_initial = true;
        }

        if status == until
            && (observed_away_from_initial
                || initial_snapshot
                    .as_ref()
                    .is_some_and(|initial| status_marker_changed(initial, &agent)))
        {
            return Ok(agent);
        }

        if matches!(status, "error" | "off") && status != until {
            return Err(io::Error::other(format!(
                "agent {target} reached terminal status {status} before {until}"
            )));
        }

        let remaining = budget.remaining().ok_or_else(|| timeout_error(status))?;
        sleep(Duration::from_millis(250).min(remaining));
    }
}

fn status_marker_changed(initial: &AgentIdentity, current: &AgentIdentity) -> bool {
    initial.uuid == current.uuid
        && initial.status == current.status
        && initial.last_status_at != current.last_status_at
}

fn wait_target_snapshot(target: &str, budget: &WaitBudget) -> io::Result<AgentIdentity> {
    if target == "all" || target.starts_with("class:") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wait requires a single agent name or uuid",
        ));
    }

    let runtime = build_runtime()?;
    let value = wait_transport(
        &runtime,
        budget,
        CONTROL_TIMEOUT,
        send_request(ControlRequest::AgentList),
    )?;
    let response: AgentListResponse =
        serde_json::from_value(value).map_err(|error| io::Error::other(error.to_string()))?;
    response
        .agents
        .into_iter()
        .find(|agent| agent.uuid == target || agent.name == target)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                WaitTargetNotFoundError::new(target),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_mutations_use_longer_control_timeout() {
        assert!(operation_timeout(&ControlOperation::AgentSpawnAsync) > CONTROL_TIMEOUT);
        assert_eq!(
            operation_timeout(&ControlOperation::AgentNewSession),
            CONTROL_MUTATION_TIMEOUT
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentUpdate),
            CONTROL_MUTATION_TIMEOUT
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentModels),
            CONTROL_MUTATION_TIMEOUT
        );
        assert!(operation_timeout(&ControlOperation::AgentClone) > CONTROL_TIMEOUT);
    }

    #[test]
    fn release_hold_unsupported_endpoint_error_is_terminal() {
        let runtime = build_runtime().unwrap();
        let error = timeout_block(
            &runtime,
            ControlOperation::AgentReleaseHold,
            std::future::ready(Err(io::Error::other(ControlEndpointError::new(
                "bad_request",
                "older desktop does not support agent_release_hold",
            )))),
        )
        .unwrap_err();
        let endpoint = error
            .get_ref()
            .unwrap()
            .downcast_ref::<ControlEndpointError>()
            .unwrap();
        assert_eq!(endpoint.code(), "bad_request");
        assert!(
            serde_json::from_value::<wardian_core::control::AgentReleaseHoldResponse>(
                serde_json::json!({"schema":1, "ok":true}),
            )
            .is_err()
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentReleaseHold),
            CONTROL_MUTATION_TIMEOUT
        );
    }

    #[test]
    fn archive_adoption_unsupported_endpoint_error_is_terminal() {
        let runtime = build_runtime().unwrap();
        let error = timeout_block(
            &runtime,
            ControlOperation::AgentAdoptArchive,
            std::future::ready(Err(io::Error::other(ControlEndpointError::new(
                "bad_request",
                "older desktop does not support agent_adopt_archive",
            )))),
        )
        .unwrap_err();
        let endpoint = error
            .get_ref()
            .unwrap()
            .downcast_ref::<ControlEndpointError>()
            .unwrap();
        assert_eq!(endpoint.code(), "bad_request");
        assert_eq!(
            endpoint.to_string(),
            "older desktop does not support agent_adopt_archive"
        );
        assert!(
            serde_json::from_value::<wardian_core::control::ArchiveAdoptionResponse>(
                serde_json::json!({"schema": 1, "ok": true}),
            )
            .is_err()
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentAdoptArchive),
            CONTROL_MUTATION_TIMEOUT
        );
    }

    #[test]
    fn worktree_mutations_use_longer_control_timeout() {
        assert_eq!(
            operation_timeout(&ControlOperation::AgentWorktreeEnable),
            CONTROL_MUTATION_TIMEOUT
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentWorktreeJoin),
            CONTROL_MUTATION_TIMEOUT
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentWorktreeDisable),
            CONTROL_MUTATION_TIMEOUT
        );
    }

    #[test]
    fn archive_vacancy_uses_mutation_budget_and_preserves_older_endpoint_rejection() {
        let runtime = build_runtime().unwrap();
        let error = timeout_block(
            &runtime,
            ControlOperation::AgentArchiveVacancy,
            std::future::ready(Err(io::Error::other(ControlEndpointError::new(
                "bad_request",
                "older desktop does not support agent_archive_vacancy",
            )))),
        )
        .unwrap_err();
        let endpoint = error
            .get_ref()
            .unwrap()
            .downcast_ref::<ControlEndpointError>()
            .unwrap();
        assert_eq!(endpoint.code(), "bad_request");
        assert_eq!(
            endpoint.to_string(),
            "older desktop does not support agent_archive_vacancy"
        );
        assert_eq!(
            operation_timeout(&ControlOperation::AgentArchiveVacancy),
            CONTROL_MUTATION_TIMEOUT
        );
    }

    #[test]
    fn worktree_list_uses_git_discovery_timeout() {
        let timeout = operation_timeout(&ControlOperation::AgentWorktreeList);

        assert!(timeout > CONTROL_TIMEOUT);
        assert!(timeout < CONTROL_MUTATION_TIMEOUT);
    }

    #[test]
    fn agent_doctor_outlives_fast_read_timeout() {
        let timeout = operation_timeout(&ControlOperation::AgentDoctor);

        assert_eq!(timeout, CONTROL_DIAGNOSTIC_TIMEOUT);
        assert!(timeout > CONTROL_TIMEOUT);
    }

    #[test]
    fn delivery_uses_requested_timeout_plus_slack() {
        let requested = Duration::from_secs(30);
        assert_eq!(
            operation_timeout(&ControlOperation::Delivery { requested }),
            watch_timeout_for(requested)
        );
    }

    #[test]
    fn agent_list_keeps_short_control_timeout() {
        assert_eq!(
            operation_timeout(&ControlOperation::AgentList),
            CONTROL_TIMEOUT
        );
    }

    #[test]
    fn conversation_control_operations_keep_short_timeout() {
        assert_eq!(
            operation_timeout(&ControlOperation::ConversationList),
            CONTROL_TIMEOUT
        );
        assert_eq!(
            operation_timeout(&ControlOperation::ConversationShow),
            CONTROL_TIMEOUT
        );
    }

    #[test]
    fn inbox_list_has_a_bounded_deadline_for_assembled_live_pages() {
        assert_eq!(
            operation_timeout(&ControlOperation::InboxList),
            CONTROL_INBOX_TIMEOUT
        );
        assert!(CONTROL_INBOX_TIMEOUT > CONTROL_TIMEOUT);
    }

    #[test]
    fn agent_watch_operation_timeout_includes_requested_timeout_plus_slack() {
        let requested = Duration::from_secs(30);
        let actual = operation_timeout(&ControlOperation::AgentWatch {
            requested,
            target: "Wardian-Codex".to_string(),
            until: "output:OK".to_string(),
        });

        assert!(actual > requested);
        assert!(actual < requested + Duration::from_secs(10));
    }

    #[test]
    fn wait_target_rejects_multi_target_selectors() {
        let error =
            wait_target_snapshot("all", &WaitBudget::new(Duration::from_secs(1))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    fn agent(status: &str, last_status_at: Option<&str>) -> AgentIdentity {
        AgentIdentity {
            name: "reviewer-a1".to_string(),
            uuid: "uuid-1".to_string(),
            description: String::new(),
            class: "Reviewer".to_string(),
            provider: "codex".to_string(),
            status: status.to_string(),
            pid: Some(42),
            started_at: Some("2026-05-07T12:00:00.000Z".to_string()),
            workspace: Some("D:/Development/Wardian".to_string()),
            last_status_at: last_status_at.map(str::to_string),
            status_source: wardian_core::identity::StatusSource::Live,
            visibility: None,
        }
    }

    #[test]
    fn wait_after_send_accepts_fast_return_to_initial_status_when_timestamp_changes() {
        let initial = agent("idle", Some("2026-05-07T12:00:00.000Z"));
        let completed = agent("idle", Some("2026-05-07T12:00:01.000Z"));

        let result = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::from_secs(1),
            Some(initial),
            |_, _| Ok(completed.clone()),
            |_| {},
        )
        .unwrap();

        assert_eq!(
            result.last_status_at.as_deref(),
            Some("2026-05-07T12:00:01.000Z")
        );
    }

    #[test]
    fn wait_target_not_found_uses_typed_error() {
        let error = wait_agent_until_after_snapshot_with(
            "ghost",
            "idle",
            Duration::from_secs(1),
            None,
            |_, _| {
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    WaitTargetNotFoundError::new("ghost"),
                ))
            },
            |_| {},
        )
        .unwrap_err();

        assert!(error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<WaitTargetNotFoundError>())
            .is_some());
    }

    #[test]
    fn wait_rejects_a_matching_snapshot_received_after_the_budget() {
        let error = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(30),
            None,
            |_, _| {
                std::thread::sleep(Duration::from_millis(60));
                Ok(agent("idle", None))
            },
            |_| panic!("a late matching snapshot must time out without polling"),
        )
        .unwrap_err();
        let timeout = error
            .get_ref()
            .unwrap()
            .downcast_ref::<WaitTimeoutError>()
            .unwrap();
        assert_eq!(timeout.last_status, "idle");
    }

    #[test]
    fn wait_caps_poll_sleep_and_does_not_start_another_expired_read() {
        let mut reads = 0;
        let mut sleeps = 0;
        let error = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(100),
            None,
            |_, _| {
                reads += 1;
                Ok(agent("processing", None))
            },
            |duration| {
                sleeps += 1;
                assert!(duration <= Duration::from_millis(100));
                std::thread::sleep(duration);
            },
        )
        .unwrap_err();
        assert_eq!(reads, 1);
        assert_eq!(sleeps, 1);
        assert!(error.get_ref().unwrap().is::<WaitTimeoutError>());
    }

    #[test]
    fn wait_preserves_immediate_matches_and_terminal_status_failures() {
        for status in ["idle", "error", "off"] {
            let result = wait_agent_until_after_snapshot_with(
                "reviewer-a1",
                "idle",
                Duration::from_secs(30),
                None,
                |_, _| Ok(agent(status, None)),
                |_| panic!("matching or terminal snapshots must not poll"),
            );
            if status == "idle" {
                assert_eq!(result.unwrap().status, "idle");
            } else {
                assert!(result.unwrap_err().to_string().contains("terminal status"));
            }
        }
    }

    #[test]
    fn wait_zero_budget_does_not_contact_the_endpoint() {
        let error = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::ZERO,
            None,
            |_, _| panic!("zero budget must not start a read"),
            |_| panic!("zero budget must not sleep"),
        )
        .unwrap_err();
        assert!(error.get_ref().unwrap().is::<WaitTimeoutError>());
        let error = wait_agent_until_next_with("reviewer-a1", "idle", Duration::ZERO, |_, _, _| {
            panic!("zero budget must not obtain an initial cursor")
        })
        .unwrap_err();
        assert!(error.get_ref().unwrap().is::<WatchTimeoutError>());
    }

    #[test]
    fn wait_transport_uses_remaining_budget_instead_of_operation_timeout() {
        let runtime = build_runtime().unwrap();
        let budget = WaitBudget::new(Duration::from_millis(10));
        let error = wait_transport(&runtime, &budget, CONTROL_TIMEOUT, async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn wait_preserves_early_endpoint_timeout_but_types_budget_expiration() {
        let runtime = build_runtime().unwrap();
        let early = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::from_secs(30),
            None,
            |_, _| Err(wait_transport_timeout()),
            |_| panic!("failed reads must not poll"),
        )
        .unwrap_err();
        assert_eq!(early.kind(), io::ErrorKind::TimedOut);
        assert!(!early.get_ref().unwrap().is::<WaitTimeoutError>());

        let expired = wait_agent_until_after_snapshot_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(10),
            None,
            |_, budget| {
                wait_transport(
                    &runtime,
                    budget,
                    CONTROL_TIMEOUT,
                    std::future::pending::<io::Result<AgentIdentity>>(),
                )
            },
            |_| panic!("exhausted transport budget must not poll"),
        )
        .unwrap_err();
        assert!(expired.get_ref().unwrap().is::<WaitTimeoutError>());
    }

    fn wait_snapshot(cursor: &str) -> AgentWatchResponse {
        AgentWatchResponse {
            schema: 1,
            agent: wardian_core::control::WatchAgentSnapshot {
                uuid: "uuid-1".into(),
                name: "reviewer-a1".into(),
                provider: "codex".into(),
                status: "idle".into(),
                last_status_at: None,
            },
            cursor: cursor.into(),
            events: Vec::new(),
            output: wardian_core::control::WatchOutput {
                cursor: cursor.into(),
                text: String::new(),
                truncated: false,
                omitted_bytes: 0,
            },
            transcript: None,
            raw_output: None,
            delivery: wardian_core::control::WatchDeliverySnapshot {
                delivery: Vec::new(),
            },
        }
    }

    #[test]
    fn wait_next_initial_snapshot_consumes_the_same_budget() {
        let mut calls = 0;
        let error = wait_agent_until_next_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(30),
            |since, condition, _| {
                calls += 1;
                assert!(since.is_none());
                assert!(condition.is_none());
                std::thread::sleep(Duration::from_millis(60));
                Ok(wait_snapshot("initial"))
            },
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(error.get_ref().unwrap().is::<WatchTimeoutError>());
    }

    #[test]
    fn wait_next_preserves_cursor_and_reduces_followup_budget() {
        let timeout = Duration::from_secs(30);
        let mut calls = 0;
        let result = wait_agent_until_next_with(
            "reviewer-a1",
            "idle",
            timeout,
            |since, condition, budget| {
                calls += 1;
                if calls == 1 {
                    assert!(since.is_none());
                    assert!(condition.is_none());
                    std::thread::sleep(Duration::from_millis(20));
                    Ok(wait_snapshot("initial"))
                } else {
                    assert_eq!(since, Some("initial"));
                    assert_eq!(condition, Some("status:idle"));
                    assert!(budget.remaining().unwrap() <= timeout - Duration::from_millis(20));
                    Ok(wait_snapshot("next"))
                }
            },
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.cursor, "next");
    }

    #[test]
    fn wait_next_rejects_a_late_matching_followup() {
        let mut calls = 0;
        let error = wait_agent_until_next_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(100),
            |since, _, _| {
                calls += 1;
                if since.is_some() {
                    std::thread::sleep(Duration::from_millis(150));
                }
                Ok(wait_snapshot("cursor"))
            },
        )
        .unwrap_err();
        assert_eq!(calls, 2);
        assert!(error.get_ref().unwrap().is::<WatchTimeoutError>());
    }

    #[test]
    fn wait_next_initial_transport_is_cancelled_at_the_shared_deadline() {
        let runtime = build_runtime().unwrap();
        let mut calls = 0;
        let error = wait_agent_until_next_with(
            "reviewer-a1",
            "idle",
            Duration::from_millis(10),
            |_, _, budget| {
                calls += 1;
                wait_transport(
                    &runtime,
                    budget,
                    watch_timeout_for(Duration::from_secs(5)),
                    std::future::pending::<io::Result<AgentWatchResponse>>(),
                )
            },
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(error.get_ref().unwrap().is::<WatchTimeoutError>());
    }
}

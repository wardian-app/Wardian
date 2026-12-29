use crate::conversations::{
    ConversationIndexEntry, ConversationManifest, ConversationNarrativeRecord,
};
use crate::identity::AgentIdentity;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
pub const CONTROL_SCHEMA: u8 = 1;
const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

fn deserialize_optional_setting<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ControlRequest {
    /// Create an operator-requested, origin-bound companion-client pairing offer.
    RemoteClientPairingOffer {
        client_origin: String,
    },
    AgentMessaging {
        request: crate::agent_messaging::AgentMessagingRequest,
        origin: MessageOrigin,
    },
    ControllerMessaging {
        request: crate::agent_messaging::AgentMessagingRequest,
        token: ControllerSecret,
        resource: String,
    },
    AgentList,
    /// Complete registry evidence, available only through the live local owner.
    OwnerRosterProof {
        token: ControllerSecret,
        #[serde(default)]
        requested_agent_ids: Vec<String>,
    },
    ControllerAutomationLaunch {
        token: ControllerSecret,
        request: Box<crate::db::automation_reservations::LaunchRequest>,
    },
    ControllerAutomationLookup {
        token: ControllerSecret,
        request: Box<crate::db::automation_reservations::LookupRequest>,
    },
    AgentDelete {
        target: String,
        confirm_name: String,
        #[serde(default)]
        force: bool,
    },
    AgentRename {
        target: String,
        name: String,
    },
    AgentRestart {
        target: String,
    },
    /// Run the desktop New Session lifecycle, preserving the agent and archives.
    AgentNewSession {
        target: String,
    },
    /// Explicit operator authorization; a negative process scan is not exit proof.
    AgentReleaseHold {
        target: String,
        acquisition_id: String,
        operator_verified_exit: bool,
        #[serde(default)]
        origin: Option<MessageOrigin>,
    },
    /// Read the exact ordinary unbound Pause tuple.
    AgentPauseRecoveryStatus {
        agent_id: uuid::Uuid,
    },
    /// Attest independently verified writer exit for that exact Pause.
    AgentRecoverPause {
        agent_id: uuid::Uuid,
        expected: crate::agent_lifecycle_intent::UnboundPauseRecovery,
        original_provider_session: String,
        exit_evidence_ref: String,
        operator_verified_exit: bool,
        #[serde(default)]
        origin: Option<MessageOrigin>,
    },
    /// Adopt one archive range using recorded operator approval and a stable authorization ID.
    AgentAdoptArchive {
        target: String,
        request: ArchiveAdoptionRequest,
        #[serde(default)]
        origin: Option<MessageOrigin>,
    },
    /// Authorize one proven archive sequence vacancy using recorded operator approval.
    AgentArchiveVacancy {
        target: String,
        request: ArchiveVacancyRequest,
    },
    AgentPause {
        target: String,
    },
    AgentResume {
        target: String,
    },
    AgentModels {
        provider: String,
        #[serde(default)]
        force_refresh: bool,
    },
    AgentSpawn {
        provider: String,
        class: String,
        name: Option<String>,
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
    },
    /// Admit a durable spawn with a client-known idempotency key.
    AgentSpawnAsync {
        operation_id: String,
        request: crate::agent_spawn::AgentSpawnRequest,
    },
    AgentSpawnOperationGet {
        operation_id: String,
    },
    AgentSpawnOperationWait {
        operation_id: String,
        timeout_ms: u64,
    },
    AgentSpawnRecover {
        request: crate::agent_spawn::recovery::Request,
    },
    AgentSpawnAbandon {
        request: crate::agent_spawn::recovery::abandon::Request,
    },
    /// Cancel one exact Codex attempt whose provider owner is still starting.
    AgentSpawnCancel {
        operation_id: String,
        expected_attempt: String,
    },
    AgentUpdate {
        target: String,
        class: Option<String>,
        workspace: Option<String>,
        description: Option<String>,
        /// Outer None is omitted/Unchanged; Some(None) is explicit Default.
        #[serde(
            default,
            deserialize_with = "deserialize_optional_setting",
            skip_serializing_if = "Option::is_none"
        )]
        model: Option<Option<String>>,
        /// Outer None is omitted/Unchanged; Some(None) is explicit Default.
        #[serde(
            default,
            deserialize_with = "deserialize_optional_setting",
            skip_serializing_if = "Option::is_none"
        )]
        reasoning_effort: Option<Option<String>>,
    },
    AgentDoctor {
        target: String,
    },
    AgentClone {
        target: String,
        name: Option<String>,
    },
    AgentWorktreeList,
    AgentWorktreeEnable {
        target: String,
        name: Option<String>,
    },
    AgentWorktreeJoin {
        target: String,
        worktree: String,
    },
    AgentWorktreeDisable {
        target: String,
    },
    /// `a`/`b` are pre-resolved agent UUIDs (name resolution happens
    /// client-side); `caller_session_id` is the caller's `WARDIAN_SESSION_ID`,
    /// or `None` outside a managed session. The control plane is the sole
    /// writer of `topology.json` and decides authorization from this field
    /// rather than trusting a client-side check.
    TopologyLink {
        a: String,
        b: String,
        caller_session_id: Option<String>,
    },
    TopologyUnlink {
        a: String,
        b: String,
        caller_session_id: Option<String>,
    },
    TopologyIgnore {
        a: String,
        b: String,
        caller_session_id: Option<String>,
    },
    TopologyUnignore {
        a: String,
        b: String,
        caller_session_id: Option<String>,
    },
    ConversationList {
        agent: Option<String>,
        #[serde(default)]
        scope_all: bool,
    },
    ConversationShow {
        conversation_id: String,
    },
    InboxList {
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        types: Vec<String>,
        #[serde(default)]
        sources: Vec<String>,
        #[serde(default)]
        unread: bool,
        #[serde(default = "default_inbox_page_limit")]
        limit: usize,
    },
    ArtifactPresent {
        path: String,
        title: Option<String>,
        description: Option<String>,
        artifact_id: Option<String>,
        #[serde(default)]
        force_new: bool,
        #[serde(default)]
        addressed_comment_ids: Vec<String>,
        origin: MessageOrigin,
    },
    ArtifactShow {
        artifact_id: String,
        version_id: Option<String>,
    },
    ArtifactReviewShow {
        artifact_id: String,
        review_id: Option<String>,
        #[serde(default)]
        latest: bool,
    },
    WatchlistsChanged,
    NotifyCreate {
        notification: InboxNotificationPayload,
        origin: MessageOrigin,
    },
    NotifyWait {
        notification_id: String,
        timeout_ms: Option<u64>,
        origin: MessageOrigin,
    },
    DeliveryGet {
        interaction_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence_limit: Option<usize>,
    },
    DeliveryCancel {
        interaction_id: String,
    },
    DeliveryWithdraw {
        interaction_id: String,
    },
    DeliveryCapabilities {
        target: String,
    },
    AgentWatch {
        target: String,
        since: Option<String>,
        until: Option<String>,
        include: Vec<String>,
        tail_bytes: Option<usize>,
        follow: bool,
        timeout_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_echo_guard: Option<String>,
    },
    AutomationRun {
        path: String,
        provider: Option<String>,
        workspace: Option<String>,
        input: Option<serde_json::Value>,
        bindings: Option<HashMap<String, String>>,
        assignments: Option<crate::models::AutomationAssignments>,
        /// Managed-process identity used only to authenticate automation memory
        /// authority. The server validates it with `memory_capability` and
        /// never trusts `input.agent_id` as a principal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller_agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory_capability: Option<String>,
    },
    /// Opens a browser session and, unless detached, a surface presenting it.
    BrowserOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// Owning agent. Defaults to the caller's `WARDIAN_SESSION_ID`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Open the runtime without opening a workbench surface for it.
        #[serde(default)]
        detached: bool,
        /// Skip the workspace address guess and open blank.
        #[serde(default)]
        blank: bool,
    },
    BrowserList,
    BrowserClose {
        target: String,
    },
    /// `back`, `forward`, `reload`, `stop`, or a URL to navigate to.
    BrowserNavigate {
        target: String,
        action: String,
    },
    BrowserGet {
        target: String,
        field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
    BrowserWait {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        load_state: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url_contains: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        function: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    BrowserSnapshot {
        target: String,
        #[serde(default)]
        interactive: bool,
    },
    BrowserAct {
        target: String,
        element_ref: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default)]
        snapshot_after: bool,
    },
    BrowserScreenshot {
        target: String,
        path: String,
        #[serde(default)]
        full_page: bool,
    },
    BrowserViewport {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default)]
        reset: bool,
    },
    BrowserEval {
        target: String,
        expression: String,
    },
    BrowserConsole {
        target: String,
        /// Keep only entries at this level. `error`, `warning`, or `info`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<String>,
        /// Empty the buffer after reading it.
        #[serde(default)]
        clear: bool,
    },
    /// Read, inspect, or empty the session's network ledger.
    BrowserNetwork {
        target: String,
        action: crate::browser::NetworkAction,
    },
    /// Read or mutate the cookies held by the session's isolated profile.
    BrowserCookies {
        target: String,
        action: crate::browser::CookieAction,
    },
    /// Read or mutate one web-storage area at the page's own origin.
    BrowserStorage {
        target: String,
        area: crate::browser::StorageArea,
        action: crate::browser::StorageAction,
    },
    BrowserDownloads {
        target: String,
        /// Forget the recorded downloads. The files themselves stay on disk.
        #[serde(default)]
        clear: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageOrigin {
    WardianAgent {
        session_id: String,
        /// Optional native caller thread. Legacy clients omit this; a provider
        /// session ID can be shared by a root and its forks and is insufficient.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_thread_id: Option<String>,
    },
}

impl MessageOrigin {
    /// Construct an agent origin for operations without native caller provenance.
    pub fn wardian_agent(session_id: impl Into<String>) -> Self {
        Self::WardianAgent {
            session_id: session_id.into(),
            provider_thread_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageInputMode {
    #[default]
    Message,
    Command,
    ApprovalAction,
}

impl MessageInputMode {
    pub fn is_message(&self) -> bool {
        matches!(self, Self::Message)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueuePolicy {
    #[default]
    QueueIfBusy,
    LiveOnly,
    MailboxOnly,
}

impl QueuePolicy {
    pub fn is_queue_if_busy(&self) -> bool {
        matches!(self, Self::QueueIfBusy)
    }
}

/// Provider-neutral delivery controls shared by ask and notify/send. These
/// fields are owned by Wardian and never projected as provider topology.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrchestrationDeliveryOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u64>,
    #[serde(default)]
    pub operation: crate::native_transport::NativeMessageOperation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeDeliveryInspectResponse {
    pub schema: u8,
    pub record: crate::native_transport::NativeDeliveryRecord,
    pub evidence: Vec<crate::native_transport::NativeDeliveryEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeDeliveryCapabilitiesResponse {
    pub schema: u8,
    pub target_agent_id: String,
    pub broker_queue_withdrawal: bool,
    pub broker_queue_replacement: bool,
    pub native_negotiated: bool,
    pub capabilities: crate::native_transport::NativeTransportCapabilities,
    pub candidate_capabilities: crate::native_transport::NativeTransportCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<crate::native_transport::NativeSessionBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ApprovalAction {
    Accept,
    Reject,
    Select { option: String },
    FreeText { text: String },
}

/// A persisted live-surface mailbox entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MailboxMessageRecord {
    pub id: String,
    pub interaction_id: String,
    pub target_session_id: String,
    pub body: String,
    pub input_mode: MessageInputMode,
    pub queue_policy: QueuePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_action: Option<ApprovalAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MessageOrigin>,
    pub created_at: String,
    pub status: MailboxMessageStatus,
    pub phase: MailboxDeliveryPhase,
}

/// The durable state of a mailbox entry.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MailboxMessageStatus {
    Pending,
    InFlight,
    Delivered,
    Failed,
}

impl MailboxMessageStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::Failed)
    }
}

/// The furthest safe delivery phase Wardian has recorded for a mailbox entry.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MailboxDeliveryPhase {
    Queued,
    Dispatching,
    Submitted,
    Terminal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentListResponse {
    pub schema: u8,
    pub agents: Vec<AgentIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSpawnAdmissionResponse {
    pub schema: u8,
    pub operation: crate::agent_spawn::AgentSpawnOperation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSpawnOperationResponse {
    pub schema: u8,
    pub operation: crate::agent_spawn::AgentSpawnOperation,
    pub timed_out: bool,
    #[serde(default)]
    pub availability: AgentSpawnAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_agent: Option<AgentIdentity>,
}

/// Current authoritative roster evidence, independent of historical registration.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentSpawnAvailability {
    NotRegistered,
    Current,
    Missing,
    Incompatible,
    #[default]
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentUpdateResponse {
    pub schema: u8,
    pub ok: bool,
    pub agent: AgentIdentity,
    pub updated_fields: Vec<String>,
    pub restart_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexPluginDiagnostic {
    pub selector: String,
    pub installed: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentDoctorResponse {
    pub schema: u8,
    pub agent: AgentIdentity,
    pub applicable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_home: Option<String>,
    pub plugins: Vec<CodexPluginDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_inspection_error: Option<String>,
    pub launch_flags: Vec<String>,
    pub restart_required: bool,
    pub reasons: Vec<String>,
    /// Provider-owned compose state when Wardian can distinguish it without
    /// mutating the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_input_state: Option<String>,
    /// Identity-preserving operator action for a diagnosed input fault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
}

impl AgentListResponse {
    pub fn new(agents: Vec<AgentIdentity>) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            agents,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationListResponse {
    pub schema: u8,
    pub conversations: Vec<ConversationIndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxListResponse {
    pub schema: u8,
    pub items: Vec<serde_json::Value>,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

/// Maximum Inbox cursor accepted by live control requests. Keeping the cursor
/// bounded prevents source projections from allocating based on untrusted
/// offsets while still allowing agents to page through a large Inbox.
pub const MAX_INBOX_OFFSET: usize = 100_000;
pub const MAX_INBOX_PAGE_LIMIT: usize = 200;

impl InboxListResponse {
    pub fn new(items: Vec<serde_json::Value>, truncated: bool, next_offset: Option<usize>) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            items,
            truncated,
            next_offset,
        }
    }
}

fn default_inbox_page_limit() -> usize {
    MAX_INBOX_PAGE_LIMIT
}

impl ConversationListResponse {
    pub fn new(conversations: Vec<ConversationIndexEntry>) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            conversations,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationShowResponse {
    pub schema: u8,
    pub manifest: ConversationManifest,
    pub conversation: Vec<ConversationNarrativeRecord>,
}

impl ConversationShowResponse {
    pub fn new(
        manifest: ConversationManifest,
        conversation: Vec<ConversationNarrativeRecord>,
    ) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            manifest,
            conversation,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyMutationResponse {
    pub schema: u8,
    pub ok: bool,
    pub action: String,
    pub a: String,
    pub b: String,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OkResponse {
    pub schema: u8,
    pub ok: bool,
}

/// Durable target for an operator to match against independent exit evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentPauseRecoveryStatusResponse {
    pub schema: u8,
    pub agent_id: uuid::Uuid,
    pub pause: crate::agent_lifecycle_intent::UnboundPauseRecovery,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRecoverPauseResponse {
    pub schema: u8,
    pub ok: bool,
    pub agent_id: uuid::Uuid,
    pub revision: i64,
    pub authorization_id: String,
    pub pause_projection_pending: bool,
}

/// Exact hold released after a durable operator authorization was recorded.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentReleaseHoldResponse {
    pub schema: u8,
    pub ok: bool,
    pub agent_id: String,
    pub provider: String,
    pub resume_session: String,
    pub acquisition_id: String,
    pub authorization_id: String,
    /// The exact hold was released. Retry Pause to refresh the saved status.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pause_projection_pending: bool,
}

/// Native source identity captured when the operator approved the archive range.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveAdoptionNativeIdentity {
    pub platform: String,
    pub primary: u64,
    pub secondary: u64,
}

/// Recorded user approval for one exact archive range. OS identity alone is not consent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveAdoptionRequest {
    /// Reuse this ID when retrying the same authorization for idempotent adoption.
    pub authorization_id: String,
    pub conversation_id: String,
    pub provider_session: String,
    pub source_path: String,
    pub start_offset: u64,
    pub end_offset: u64,
    pub native_identity: ArchiveAdoptionNativeIdentity,
    pub approval_reference: String,
    pub approval_text: String,
}

/// Desktop-authoritative outcome for a scoped archive adoption authorization.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveAdoptionResponse {
    pub schema: u8,
    pub ok: bool,
    pub agent_id: String,
    pub authorization_id: String,
    pub conversation_id: String,
    pub start_offset: u64,
    pub end_offset: u64,
    pub status: String,
}

/// Recorded operator approval to account for one absent archive sequence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveVacancyRequest {
    pub conversation_id: String,
    pub sequence: u64,
    pub authorization_id: String,
    pub approval_reference: String,
    pub approval_text: String,
}

impl ArchiveVacancyRequest {
    /// Validate the wire boundary before resolving an agent or invoking archive authority.
    /// The authority must independently revalidate approval and current vacancy evidence.
    pub fn validate(&self) -> Result<(), String> {
        if self.conversation_id.len() > 255
            || self.conversation_id.trim() != self.conversation_id
            || !crate::paths::is_safe_path_component(&self.conversation_id)
        {
            return Err(
                "conversation_id must be a safe path component of at most 255 bytes".into(),
            );
        }
        if self.sequence == 0 {
            return Err("sequence must be greater than zero".into());
        }
        uuid::Uuid::parse_str(&self.authorization_id)
            .map_err(|_| "authorization_id must be a UUID".to_string())?;
        for (name, value, limit) in [
            ("approval_reference", &self.approval_reference, 4096),
            ("approval_text", &self.approval_text, 16384),
        ] {
            if value.trim().is_empty() || value.len() > limit {
                return Err(format!(
                    "{name} must contain 1 to {limit} bytes of recorded approval"
                ));
            }
        }
        Ok(())
    }
}

/// Result of the desktop's authoritative vacancy authorization, including retry outcomes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveVacancyResponse {
    pub schema: u8,
    pub agent_id: String,
    pub conversation_id: String,
    pub sequence: u64,
    pub created: bool,
    pub adoption_regrant_required: bool,
    pub reason: String,
}

impl OkResponse {
    pub fn new() -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            ok: true,
        }
    }
}

impl Default for OkResponse {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AutomationRunLaunchStatus {
    Started,
    ValidationFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutomationRunResponse {
    pub schema: u8,
    pub ok: bool,
    pub executor: String,
    pub status: AutomationRunLaunchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blueprint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<serde_json::Value>,
}

impl AutomationRunResponse {
    pub fn started(
        executor: impl Into<String>,
        run_id: impl Into<String>,
        blueprint_id: impl Into<String>,
        run_dir: impl Into<String>,
    ) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            ok: true,
            executor: executor.into(),
            status: AutomationRunLaunchStatus::Started,
            run_id: Some(run_id.into()),
            blueprint_id: Some(blueprint_id.into()),
            run_dir: Some(run_dir.into()),
            diagnostics: None,
        }
    }

    pub fn validation_failed(executor: impl Into<String>, diagnostics: serde_json::Value) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            ok: false,
            executor: executor.into(),
            status: AutomationRunLaunchStatus::ValidationFailed,
            run_id: None,
            blueprint_id: None,
            run_dir: None,
            diagnostics: Some(diagnostics),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryErrorDetail {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryDetail {
    pub uuid: String,
    pub name: String,
    pub provider: String,
    pub runtime_state: String,
    pub delivery_state: String,
    #[serde(default)]
    pub input_mode: MessageInputMode,
    #[serde(default, skip_serializing_if = "QueuePolicy::is_queue_if_busy")]
    pub queue_policy: QueuePolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DeliveryErrorDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReplyStatus {
    Done,
    Blocked,
    Failed,
}

/// A user-facing Inbox item created by a Wardian-managed agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InboxNotificationKind {
    Update,
    Approval,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxNotificationPayload {
    pub kind: InboxNotificationKind,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxNotificationDecision {
    pub choice: String,
    pub resolved_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxNotificationResponse {
    pub schema: u8,
    pub notification_id: String,
    pub status: InteractionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<InboxNotificationDecision>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    Message,
    Task,
    Reply,
    Notification,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractionStatus {
    Created,
    Queued,
    Delivering,
    Delivered,
    AwaitingReply,
    Completed,
    Failed,
    Expired,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractionTriggerPolicy {
    NotifyOnly,
    StartTurn,
    ReplyRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "storage", rename_all = "snake_case")]
pub enum InteractionBodyRef {
    Inline { body: String },
    File { path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InteractionRecord {
    pub id: String,
    pub kind: InteractionKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_session_id: Option<String>,
    pub target_session_ids: Vec<String>,
    pub status: InteractionStatus,
    pub trigger_policy: InteractionTriggerPolicy,
    pub body_ref: InteractionBodyRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_interaction_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryTransportKind {
    LiveSurface,
    HeadlessProcess,
    NativeProvider,
    ProviderHook,
    ProviderPlugin,
    LocalControl,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InteractionDeliveryAttemptRecord {
    pub id: String,
    pub interaction_id: String,
    pub target_session_id: String,
    pub transport: DeliveryTransportKind,
    pub generation: u64,
    pub runtime_state: String,
    pub delivery_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DeliveryErrorDetail>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderInputReadiness {
    Unknown,
    Booting,
    Ready,
    Busy,
    ActionRequired,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderReadyEvidence {
    ProviderEvent,
    PromptDetected,
    TitleDetected,
    ManualStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderInputState {
    pub session_id: String,
    pub generation: u64,
    pub state: ProviderInputReadiness,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_evidence: Option<ProviderReadyEvidence>,
    pub observed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StructuredReply {
    pub request_id: String,
    pub status: ReplyStatus,
    pub body: String,
    pub target_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    pub replied_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchEvent {
    pub cursor: String,
    pub kind: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchOutput {
    pub cursor: String,
    pub text: String,
    pub truncated: bool,
    pub omitted_bytes: usize,
}

/// Producer claim of one mirrored observation, requiring host session/source
/// verification and a verified acquired record before it can be paired.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchMirrorIdentity {
    pub observation_id: String,
    pub incarnation: String,
    pub logged: bool,
    /// Locally derived raw-object digest used only to reject conflicting claims.
    pub payload_sha256: String,
}

/// Provider session, source, and turn identity binding for a watched message.
/// Absence of this value leaves the watch observation unbound to native logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchTranscriptProvenance {
    pub provider_session_id: String,
    pub source_path: String,
    pub provider_turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<WatchMirrorIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchTranscriptMessage {
    pub role: String,
    pub text: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_provenance: Option<WatchTranscriptProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchTranscript {
    pub cursor: String,
    pub messages: Vec<WatchTranscriptMessage>,
    pub latest_text: String,
    pub truncated: bool,
    pub omitted_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchDeliverySnapshot {
    pub delivery: Vec<DeliveryDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchAgentSnapshot {
    pub uuid: String,
    pub name: String,
    pub provider: String,
    pub status: String,
    pub last_status_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentWatchResponse {
    pub schema: u8,
    pub agent: WatchAgentSnapshot,
    pub cursor: String,
    pub events: Vec<WatchEvent>,
    pub output: WatchOutput,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<WatchTranscript>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<WatchOutput>,
    pub delivery: WatchDeliverySnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentResponse {
    pub schema: u8,
    pub agent: AgentIdentity,
}

impl AgentResponse {
    pub fn new(agent: AgentIdentity) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            agent,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWorktreeSummary {
    pub id: String,
    pub name: String,
    pub source_folder: String,
    pub worktree_folder: String,
    pub member_agent_ids: Vec<String>,
    #[serde(default)]
    pub can_delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWorktreeListResponse {
    pub schema: u8,
    pub worktrees: Vec<AgentWorktreeSummary>,
}

impl AgentWorktreeListResponse {
    pub fn new(worktrees: Vec<AgentWorktreeSummary>) -> Self {
        Self {
            schema: CONTROL_SCHEMA,
            worktrees,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWorktreeMutationResponse {
    pub schema: u8,
    pub ok: bool,
    pub action: String,
    pub agent: AgentIdentity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktreeSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_worktree: Option<AgentWorktreeSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_workspace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_workspace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub cleared_session: bool,
}

pub fn endpoint_key() -> Option<String> {
    let home = crate::paths::wardian_home()?;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in home.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    Some(format!("{hash:016x}"))
}

#[cfg(windows)]
pub fn pipe_name() -> Option<String> {
    endpoint_key().map(|key| format!(r"\\.\pipe\wardian-control-{key}"))
}

#[cfg(unix)]
pub fn socket_path() -> Option<std::path::PathBuf> {
    crate::paths::wardian_home().map(|home| home.join("run").join("control.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_provenance_defaults_absent_mirror_and_round_trips_claim() {
        let legacy = serde_json::json!({
            "provider_session_id": "mock-session", "source_path": "", "provider_turn_id": ""
        });
        let mut provenance: WatchTranscriptProvenance =
            serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(provenance.mirror, None);
        assert_eq!(serde_json::to_value(&provenance).unwrap(), legacy);

        provenance.mirror = Some(WatchMirrorIdentity {
            observation_id: "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc:1".to_string(),
            incarnation: "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc".to_string(),
            logged: false,
            payload_sha256: "a".repeat(64),
        });
        let restored = serde_json::from_value::<WatchTranscriptProvenance>(
            serde_json::to_value(&provenance).unwrap(),
        )
        .unwrap();
        assert_eq!(restored, provenance);
    }

    #[test]
    fn artifact_present_request_serializes_origin_and_repeated_addresses() {
        let request = ControlRequest::ArtifactPresent {
            path: "/workspace/report.md".to_string(),
            title: Some("Report".to_string()),
            description: None,
            artifact_id: None,
            force_new: false,
            addressed_comment_ids: vec!["comment-1".to_string(), "comment-2".to_string()],
            origin: MessageOrigin::WardianAgent {
                session_id: "session-1".to_string(),
                provider_thread_id: None,
            },
        };

        let value = serde_json::to_value(&request).expect("serialize");
        assert_eq!(value["command"], "artifact_present");
        assert_eq!(value["origin"]["kind"], "wardian_agent");
        assert_eq!(value["addressed_comment_ids"][1], "comment-2");
        assert_eq!(
            serde_json::from_value::<ControlRequest>(value).expect("roundtrip"),
            request
        );
    }

    #[test]
    fn notification_requests_keep_structured_approval_fields() {
        let request = ControlRequest::NotifyCreate {
            notification: InboxNotificationPayload {
                kind: InboxNotificationKind::Approval,
                title: "Deploy production".to_string(),
                body: "Deployment is ready".to_string(),
                proposed_action: Some("Deploy the release".to_string()),
                risk: Some("Changes live traffic".to_string()),
                choices: vec!["Deploy".to_string(), "Do not deploy".to_string()],
                expires_at: Some("2026-07-21T13:00:00.000Z".to_string()),
            },
            origin: MessageOrigin::WardianAgent {
                session_id: "session-1".to_string(),
                provider_thread_id: None,
            },
        };

        let value = serde_json::to_value(&request).expect("serialize");
        assert_eq!(value["command"], "notify_create");
        assert_eq!(value["notification"]["kind"], "approval");
        assert_eq!(value["notification"]["choices"][1], "Do not deploy");
        assert_eq!(
            serde_json::from_value::<ControlRequest>(value).expect("roundtrip"),
            request
        );
    }

    #[test]
    fn list_response_uses_current_schema() {
        let response = AgentListResponse::new(Vec::new());
        assert_eq!(response.schema, CONTROL_SCHEMA);
    }

    #[test]
    fn endpoint_key_is_stable_for_home_path() {
        let _guard = crate::tests::env_lock();
        std::env::set_var("WARDIAN_HOME", "D:/Development/Wardian/.tmp/live-status");
        assert_eq!(endpoint_key().as_deref(), Some("50403db71b810eba"));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn agent_delete_request_serializes_exact_name_confirmation() {
        let req = ControlRequest::AgentDelete {
            target: "uuid-1".to_string(),
            confirm_name: "coder-a1".to_string(),
            force: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""command":"agent_delete""#));
        assert!(json.contains(r#""confirm_name":"coder-a1""#));
        assert!(json.contains(r#""force":false"#));
    }

    #[test]
    fn agent_rename_request_serializes_new_name() {
        let req = ControlRequest::AgentRename {
            target: "coder-a1".to_string(),
            name: "release-coder".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""command":"agent_rename""#));
        assert!(json.contains(r#""name":"release-coder""#));
    }

    #[test]
    fn topology_link_request_serializes_optional_caller() {
        let req = ControlRequest::TopologyLink {
            a: "uuid-1".to_string(),
            b: "uuid-2".to_string(),
            caller_session_id: Some("uuid-1".to_string()),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""command":"topology_link""#));
        assert!(json.contains(r#""caller_session_id":"uuid-1""#));
        assert_eq!(serde_json::from_str::<ControlRequest>(&json).unwrap(), req);

        let operator_req = ControlRequest::TopologyUnlink {
            a: "uuid-1".to_string(),
            b: "uuid-2".to_string(),
            caller_session_id: None,
        };
        let operator_json = serde_json::to_string(&operator_req).unwrap();
        assert!(operator_json.contains(r#""command":"topology_unlink""#));
        assert!(operator_json.contains(r#""caller_session_id":null"#));
    }

    #[test]
    fn topology_mutation_response_serializes_current_schema() {
        let response = TopologyMutationResponse {
            schema: CONTROL_SCHEMA,
            ok: true,
            action: "ignore".to_string(),
            a: "uuid-1".to_string(),
            b: "uuid-2".to_string(),
            changed: true,
        };
        let json = serde_json::to_string(&response).unwrap();
        assert!(json.contains(r#""action":"ignore""#));
        assert!(json.contains(r#""changed":true"#));
    }

    #[test]
    fn agent_restart_request_serializes_with_target() {
        let req = ControlRequest::AgentRestart {
            target: "coder-a1".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""command":"agent_restart""#));
        assert!(json.contains(r#""target":"coder-a1""#));
    }

    #[test]
    fn agent_new_session_request_requires_target_and_round_trips() {
        let json = r#"{"command":"agent_new_session","target":"coder-a1"}"#;
        let request: ControlRequest = serde_json::from_str(json).unwrap();
        assert_eq!(
            request,
            ControlRequest::AgentNewSession {
                target: "coder-a1".to_string(),
            }
        );
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
        assert!(
            serde_json::from_str::<ControlRequest>(r#"{"command":"agent_new_session"}"#).is_err()
        );
    }

    #[test]
    fn release_hold_wire_contract_requires_exact_authorization_fields() {
        let value = serde_json::json!({"command":"agent_release_hold", "target":"coder-a1",
            "acquisition_id":"exact", "operator_verified_exit":true});
        let request: ControlRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(
            matches!(request, ControlRequest::AgentReleaseHold { ref acquisition_id, operator_verified_exit: true, origin: None, .. } if acquisition_id == "exact")
        );
        assert_eq!(
            serde_json::to_value(&request).unwrap()["command"],
            "agent_release_hold"
        );
        for field in ["target", "acquisition_id", "operator_verified_exit"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<ControlRequest>(missing).is_err());
        }
    }

    #[test]
    fn archive_adoption_request_round_trips_exact_scope_and_approval() {
        let value = serde_json::json!({
            "command": "agent_adopt_archive", "target": "coder-a1",
            "request": {
                "authorization_id": "a5f6ad8a-0ac5-4ec2-99e0-b856663594a8",
                "conversation_id": "conversation-1",
                "provider_session": "89b85617-bcad-4d38-8329-67d3297d7c94",
                "source_path": "/archive/session.jsonl", "start_offset": 123, "end_offset": 456,
                "native_identity": {"platform": "unix", "primary": u64::MAX, "secondary": 17},
                "approval_reference": "recorded-user-approval-1",
                "approval_text": "I approve adopting exactly this range."
            }
        });
        let request: ControlRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(
            &request,
            ControlRequest::AgentAdoptArchive { origin: None, .. }
        ));
        let mut expected = value.clone();
        expected["origin"] = serde_json::Value::Null;
        assert_eq!(serde_json::to_value(&request).unwrap(), expected);
        for origin in [
            None,
            Some(MessageOrigin::WardianAgent {
                session_id: "managed-actor".into(),
                provider_thread_id: None,
            }),
        ] {
            let mut with_origin = value.clone();
            with_origin["origin"] = serde_json::to_value(origin).unwrap();
            let request: ControlRequest = serde_json::from_value(with_origin.clone()).unwrap();
            assert_eq!(serde_json::to_value(&request).unwrap(), with_origin);
        }
        for field in ["target", "request"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<ControlRequest>(missing).is_err());
        }
        for field in value["request"].as_object().unwrap().keys() {
            let mut missing = value.clone();
            missing["request"].as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<ControlRequest>(missing).is_err(),
                "{field}"
            );
        }
        for field in ["platform", "primary", "secondary"] {
            let mut missing = value.clone();
            missing["request"]["native_identity"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(
                serde_json::from_value::<ControlRequest>(missing).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn archive_vacancy_request_round_trips_exact_scope_and_approval() {
        let value = serde_json::json!({
            "command": "agent_archive_vacancy", "target": "coder-a1",
            "request": {
                "conversation_id": "conversation-1", "sequence": 17,
                "authorization_id": "a5f6ad8a-0ac5-4ec2-99e0-b856663594a8",
                "approval_reference": "recorded-user-approval-1",
                "approval_text": "I approve exactly this vacancy.\nKeep this text verbatim."
            }
        });
        let request: ControlRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        for field in ["target", "request"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<ControlRequest>(missing).is_err());
        }
        for field in value["request"].as_object().unwrap().keys() {
            let mut missing = value.clone();
            missing["request"].as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<ControlRequest>(missing).is_err(),
                "{field}"
            );
        }
        let ControlRequest::AgentArchiveVacancy { request, .. } = request else {
            panic!("expected archive vacancy")
        };
        request.validate().unwrap();
        for (field, invalid) in [
            ("authorization_id", serde_json::json!("not-a-uuid")),
            ("conversation_id", serde_json::json!("../conversation-1")),
            ("conversation_id", serde_json::json!(" conversation-1 ")),
            ("conversation_id", serde_json::json!("x".repeat(256))),
            ("sequence", serde_json::json!(0)),
            ("approval_reference", serde_json::json!(" \t")),
            ("approval_text", serde_json::json!("\n")),
            ("approval_reference", serde_json::json!("x".repeat(4097))),
            ("approval_text", serde_json::json!("x".repeat(16385))),
        ] {
            let mut invalid_request = value["request"].clone();
            invalid_request[field] = invalid;
            let request: ArchiveVacancyRequest = serde_json::from_value(invalid_request).unwrap();
            assert!(request.validate().is_err(), "{field}");
        }
    }

    #[test]
    fn archive_vacancy_response_round_trips_and_requires_the_authoritative_verdict() {
        let value = serde_json::json!({
            "schema": CONTROL_SCHEMA, "agent_id": "agent-1",
            "conversation_id": "conversation-1", "sequence": 17, "created": true,
            "adoption_regrant_required": true, "reason": "sequence_vacancy_authorized"
        });
        let response: ArchiveVacancyResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), value);
        assert!(serde_json::from_value::<ArchiveVacancyResponse>(
            serde_json::json!({"schema": 1, "ok": true})
        )
        .is_err());
    }

    #[test]
    fn archive_adoption_response_round_trips() {
        let response = ArchiveAdoptionResponse {
            schema: CONTROL_SCHEMA,
            ok: true,
            agent_id: "agent-1".into(),
            authorization_id: "a5f6ad8a-0ac5-4ec2-99e0-b856663594a8".into(),
            conversation_id: "conversation-1".into(),
            start_offset: 123,
            end_offset: 456,
            status: "adopted".into(),
        };
        let json = serde_json::to_string(&response).unwrap();
        assert_eq!(
            serde_json::from_str::<ArchiveAdoptionResponse>(&json).unwrap(),
            response
        );
        assert!(serde_json::from_value::<ArchiveAdoptionResponse>(
            serde_json::json!({"schema": 1, "ok": true})
        )
        .is_err());
    }

    #[test]
    fn agent_spawn_request_serializes_provider_and_class() {
        let req = ControlRequest::AgentSpawn {
            provider: "codex".to_string(),
            class: "Reviewer".to_string(),
            name: Some("CLI-Codex-Review".to_string()),
            workspace: Some("D:/Development/Wardian".to_string()),
            model: Some("gpt-5.6-sol".to_string()),
            reasoning_effort: Some("high".to_string()),
        };
        let json = serde_json::to_string(&req).unwrap();

        assert!(json.contains(r#""command":"agent_spawn""#));
        assert!(json.contains(r#""provider":"codex""#));
        assert!(json.contains(r#""class":"Reviewer""#));
        assert!(json.contains(r#""model":"gpt-5.6-sol""#));
        assert!(json.contains(r#""reasoning_effort":"high""#));
    }

    #[test]
    fn durable_spawn_protocol_has_separate_admission_get_and_wait_commands() {
        let request = crate::agent_spawn::AgentSpawnRequest {
            provider: "codex".into(),
            class: "Reviewer".into(),
            name: Some("reviewer-a1".into()),
            workspace: Some("<workspace>".into()),
            model: None,
            reasoning_effort: None,
        };
        let admission = ControlRequest::AgentSpawnAsync {
            operation_id: "135f2570-fb38-4b35-9af9-dd9e576e8cc1".into(),
            request,
        };
        let json = serde_json::to_string(&admission).unwrap();
        assert!(json.contains(r#""command":"agent_spawn_async""#));
        assert!(json.contains(r#""operation_id":"135f2570-fb38-4b35-9af9-dd9e576e8cc1""#));
        assert!(serde_json::from_str::<ControlRequest>(&json).is_ok());

        for (request, command) in [
            (
                ControlRequest::AgentSpawnOperationGet {
                    operation_id: "135f2570-fb38-4b35-9af9-dd9e576e8cc1".into(),
                },
                "agent_spawn_operation_get",
            ),
            (
                ControlRequest::AgentSpawnOperationWait {
                    operation_id: "135f2570-fb38-4b35-9af9-dd9e576e8cc1".into(),
                    timeout_ms: 15_000,
                },
                "agent_spawn_operation_wait",
            ),
            (
                ControlRequest::AgentSpawnCancel {
                    operation_id: "135f2570-fb38-4b35-9af9-dd9e576e8cc1".into(),
                    expected_attempt: "attempt".into(),
                },
                "agent_spawn_cancel",
            ),
        ] {
            assert!(serde_json::to_string(&request).unwrap().contains(command));
        }
    }

    #[test]
    fn agent_models_request_serializes_refresh_intent() {
        let req = ControlRequest::AgentModels {
            provider: "codex".to_string(),
            force_refresh: true,
        };
        let json = serde_json::to_string(&req).unwrap();

        assert!(json.contains(r#""command":"agent_models""#));
        assert!(json.contains(r#""provider":"codex""#));
        assert!(json.contains(r#""force_refresh":true"#));
    }

    #[test]
    fn legacy_agent_spawn_request_deserializes_without_model_fields() {
        let request: ControlRequest = serde_json::from_str(
            r#"{"command":"agent_spawn","provider":"codex","class":"Reviewer","name":null,"workspace":null}"#,
        )
        .expect("legacy spawn request");

        assert!(matches!(
            request,
            ControlRequest::AgentSpawn {
                model: None,
                reasoning_effort: None,
                ..
            }
        ));
    }

    #[test]
    fn agent_update_request_and_response_serialize_live_changes() {
        let req = ControlRequest::AgentUpdate {
            target: "coder-a1".to_string(),
            class: Some("Reviewer".to_string()),
            workspace: Some("D:/Development/Wardian".to_string()),
            description: Some("Reviews release changes".to_string()),
            model: Some(Some("gpt-5.6-sol".to_string())),
            reasoning_effort: Some(Some("high".to_string())),
        };
        let request_json = serde_json::to_string(&req).unwrap();

        assert!(request_json.contains(r#""command":"agent_update""#));
        assert!(request_json.contains(r#""target":"coder-a1""#));
        assert!(request_json.contains(r#""class":"Reviewer""#));
        assert!(request_json.contains(r#""workspace":"D:/Development/Wardian""#));
        assert!(request_json.contains(r#""description":"Reviews release changes""#));
        assert!(request_json.contains(r#""model":"gpt-5.6-sol""#));
        assert!(request_json.contains(r#""reasoning_effort":"high""#));

        let response = AgentUpdateResponse {
            schema: CONTROL_SCHEMA,
            ok: true,
            agent: AgentIdentity {
                name: "coder-a1".to_string(),
                uuid: "uuid-1".to_string(),
                description: "Reviews release changes".to_string(),
                class: "Reviewer".to_string(),
                provider: "codex".to_string(),
                status: "idle".to_string(),
                pid: None,
                started_at: None,
                workspace: Some("D:/Development/Wardian".to_string()),
                last_status_at: None,
                status_source: crate::identity::StatusSource::Live,
                visibility: None,
            },
            updated_fields: vec![
                "class".to_string(),
                "workspace".to_string(),
                "description".to_string(),
                "model".to_string(),
                "reasoning_effort".to_string(),
            ],
            restart_required: true,
            settings: None,
        };
        let response_json = serde_json::to_string(&response).unwrap();

        assert!(response_json.contains(
            r#""updated_fields":["class","workspace","description","model","reasoning_effort"]"#
        ));
        assert!(response_json.contains(r#""restart_required":true"#));
    }

    #[test]
    fn agent_update_patch_distinguishes_omitted_from_explicit_default() {
        let omitted: ControlRequest = serde_json::from_str(
            r#"{"command":"agent_update","target":"agent-1","class":null,"workspace":null,"description":null}"#,
        )
        .unwrap();
        assert!(matches!(
            omitted,
            ControlRequest::AgentUpdate {
                model: None,
                reasoning_effort: None,
                ..
            }
        ));

        let explicit_default: ControlRequest = serde_json::from_str(
            r#"{"command":"agent_update","target":"agent-1","model":null,"reasoning_effort":null}"#,
        )
        .unwrap();
        assert!(matches!(
            explicit_default,
            ControlRequest::AgentUpdate {
                model: Some(None),
                reasoning_effort: Some(None),
                ..
            }
        ));

        let empty_flags: ControlRequest = serde_json::from_str(
            r#"{"command":"agent_update","target":"agent-1","model":"","reasoning_effort":""}"#,
        )
        .unwrap();
        assert!(matches!(
            empty_flags,
            ControlRequest::AgentUpdate {
                model: Some(Some(model)),
                reasoning_effort: Some(Some(reasoning_effort)),
                ..
            } if model.is_empty() && reasoning_effort.is_empty()
        ));
    }

    #[test]
    fn agent_doctor_request_and_response_serialize_without_sensitive_config() {
        let request = ControlRequest::AgentDoctor {
            target: "electrical-1".to_string(),
        };
        let request_json = serde_json::to_string(&request).unwrap();
        assert!(request_json.contains(r#""command":"agent_doctor""#));
        assert!(request_json.contains(r#""target":"electrical-1""#));

        let response = AgentDoctorResponse {
            schema: CONTROL_SCHEMA,
            agent: AgentIdentity {
                name: "Electrical".to_string(),
                uuid: "agent-1".to_string(),
                description: String::new(),
                class: "Electrical Engineer".to_string(),
                provider: "codex".to_string(),
                status: "idle".to_string(),
                pid: None,
                started_at: None,
                workspace: Some("D:/workspace".to_string()),
                last_status_at: None,
                status_source: crate::identity::StatusSource::Live,
                visibility: None,
            },
            applicable: true,
            codex_home: Some("D:/wardian/agents/agent-1/habitat/.codex".to_string()),
            plugins: vec![CodexPluginDiagnostic {
                selector: "documents@openai-primary-runtime".to_string(),
                installed: true,
                enabled: true,
            }],
            plugin_inspection_error: None,
            launch_flags: vec!["--no-alt-screen".to_string()],
            restart_required: false,
            reasons: Vec::new(),
            provider_input_state: Some("no_stalled_composer_detected".to_string()),
            recovery: None,
        };
        let response_json = serde_json::to_string(&response).unwrap();
        assert!(response_json.contains("documents@openai-primary-runtime"));
        assert!(!response_json.contains("auth.json"));
    }

    #[test]
    fn retired_peer_wire_requests_are_rejected() {
        for command in [
            "send_message",
            "ask",
            "ask_many",
            "submit_reply",
            "delivery_replace",
        ] {
            let wire = serde_json::json!({"command": command, "target": "agent", "message": "stale", "request_id": "old", "status": "done", "body": "old"});
            let error = serde_json::from_value::<ControlRequest>(wire).unwrap_err();
            assert!(
                error.to_string().contains("unknown variant"),
                "{command}: {error}"
            );
        }
    }

    #[test]
    fn ok_response_serializes() {
        let resp = OkResponse::new();
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains(r#""ok":true"#));
        assert!(json.contains(r#""schema":1"#));
    }

    #[test]
    fn agent_watch_request_serializes_single_target_options() {
        let req = ControlRequest::AgentWatch {
            target: "Wardian-Codex".to_string(),
            since: Some("57244fa9-2b9c-4b45-ba32-6919d2786c29:0000000000000042".to_string()),
            until: Some("status:idle".to_string()),
            include: vec!["status".to_string(), "output".to_string()],
            tail_bytes: Some(4096),
            follow: false,
            timeout_ms: Some(30_000),
            output_echo_guard: None,
        };

        let json = serde_json::to_string(&req).unwrap();

        assert!(json.contains(r#""command":"agent_watch""#));
        assert!(json.contains(r#""target":"Wardian-Codex""#));
        assert!(json.contains(r#""until":"status:idle""#));
        assert!(!json.contains(r#""output_echo_guard""#));
    }

    #[test]
    fn agent_watch_request_can_carry_internal_output_echo_guard() {
        let req = ControlRequest::AgentWatch {
            target: "Wardian-Codex".to_string(),
            since: Some("agent-1:0000000000000001".to_string()),
            until: Some("output:AUTO_TEST_2_DONE".to_string()),
            include: vec!["status".to_string(), "output".to_string()],
            tail_bytes: Some(4096),
            follow: false,
            timeout_ms: Some(30_000),
            output_echo_guard: Some("Say AUTO_TEST_2_DONE".to_string()),
        };

        let json = serde_json::to_string(&req).unwrap();
        let roundtrip: ControlRequest = serde_json::from_str(&json).unwrap();

        assert!(json.contains(r#""output_echo_guard":"Say AUTO_TEST_2_DONE""#));
        assert_eq!(roundtrip, req);
    }

    #[test]
    fn agent_watch_response_serializes_clean_output_without_raw_output_by_default() {
        let response = AgentWatchResponse {
            schema: CONTROL_SCHEMA,
            agent: WatchAgentSnapshot {
                uuid: "agent-1".to_string(),
                name: "CoderOne".to_string(),
                provider: "codex".to_string(),
                status: "idle".to_string(),
                last_status_at: None,
            },
            cursor: "agent-1:0000000000000002".to_string(),
            events: Vec::new(),
            output: WatchOutput {
                cursor: "agent-1:0000000000000002".to_string(),
                text: "clean answer".to_string(),
                truncated: false,
                omitted_bytes: 0,
            },
            transcript: Some(WatchTranscript {
                cursor: "agent-1:0000000000000002".to_string(),
                messages: vec![WatchTranscriptMessage {
                    role: "assistant".to_string(),
                    text: "clean answer".to_string(),
                    provider: "codex".to_string(),
                    turn_id: Some("turn-1".to_string()),
                    source: Some("response_item".to_string()),
                    provider_provenance: None,
                }],
                latest_text: "clean answer".to_string(),
                truncated: false,
                omitted_bytes: 0,
            }),
            raw_output: None,
            delivery: WatchDeliverySnapshot {
                delivery: Vec::new(),
            },
        };

        let json = serde_json::to_value(&response).unwrap();

        assert_eq!(json["output"]["text"], "clean answer");
        assert_eq!(json["transcript"]["latest_text"], "clean answer");
        assert!(json.get("raw_output").is_none());
    }

    #[test]
    fn agent_watch_response_serializes_raw_output_when_requested() {
        let response = AgentWatchResponse {
            schema: CONTROL_SCHEMA,
            agent: WatchAgentSnapshot {
                uuid: "agent-1".to_string(),
                name: "CoderOne".to_string(),
                provider: "codex".to_string(),
                status: "idle".to_string(),
                last_status_at: None,
            },
            cursor: "agent-1:0000000000000002".to_string(),
            events: Vec::new(),
            output: WatchOutput {
                cursor: "agent-1:0000000000000002".to_string(),
                text: "red".to_string(),
                truncated: false,
                omitted_bytes: 0,
            },
            transcript: None,
            raw_output: Some(WatchOutput {
                cursor: "agent-1:0000000000000002".to_string(),
                text: "\u{1b}[31mred\u{1b}[0m".to_string(),
                truncated: false,
                omitted_bytes: 0,
            }),
            delivery: WatchDeliverySnapshot {
                delivery: Vec::new(),
            },
        };

        let json = serde_json::to_value(&response).unwrap();

        assert_eq!(json["output"]["text"], "red");
        assert_eq!(json["raw_output"]["text"], "\u{1b}[31mred\u{1b}[0m");
    }

    #[test]
    fn interaction_record_serializes_stable_fields() {
        let record = InteractionRecord {
            id: "int_001".to_string(),
            kind: InteractionKind::Task,
            sender_session_id: Some("source-1".to_string()),
            target_session_ids: vec!["agent-1".to_string()],
            status: InteractionStatus::AwaitingReply,
            trigger_policy: InteractionTriggerPolicy::ReplyRequired,
            body_ref: InteractionBodyRef::Inline {
                body: "review this".to_string(),
            },
            parent_interaction_id: None,
            created_at: "2026-05-25T00:00:00.000Z".to_string(),
            updated_at: "2026-05-25T00:00:01.000Z".to_string(),
            completed_at: None,
        };

        let json = serde_json::to_string(&record).unwrap();

        assert!(json.contains(r#""id":"int_001""#));
        assert!(json.contains(r#""kind":"task""#));
        assert!(json.contains(r#""status":"awaiting_reply""#));
        assert!(json.contains(r#""trigger_policy":"reply_required""#));
    }

    #[test]
    fn provider_input_state_serializes_generation_and_evidence() {
        let state = ProviderInputState {
            session_id: "agent-1".to_string(),
            generation: 7,
            state: ProviderInputReadiness::Ready,
            ready_evidence: Some(ProviderReadyEvidence::PromptDetected),
            observed_at: "2026-05-25T00:00:00.000Z".to_string(),
        };

        let json = serde_json::to_string(&state).unwrap();

        assert!(json.contains(r#""generation":7"#));
        assert!(json.contains(r#""state":"ready""#));
        assert!(json.contains(r#""ready_evidence":"prompt_detected""#));
    }

    #[test]
    fn agent_worktree_requests_serialize() {
        let list = serde_json::to_string(&ControlRequest::AgentWorktreeList).unwrap();
        assert!(list.contains(r#""command":"agent_worktree_list""#));

        let enable = serde_json::to_string(&ControlRequest::AgentWorktreeEnable {
            target: "coder-a1".to_string(),
            name: Some("review fixes".to_string()),
        })
        .unwrap();
        assert!(enable.contains(r#""command":"agent_worktree_enable""#));
        assert!(enable.contains(r#""target":"coder-a1""#));
        assert!(enable.contains(r#""name":"review fixes""#));

        let join = serde_json::to_string(&ControlRequest::AgentWorktreeJoin {
            target: "coder-a1".to_string(),
            worktree: "D:/repo/worktrees/review".to_string(),
        })
        .unwrap();
        assert!(join.contains(r#""command":"agent_worktree_join""#));
        assert!(join.contains(r#""worktree":"D:/repo/worktrees/review""#));

        let disable = serde_json::to_string(&ControlRequest::AgentWorktreeDisable {
            target: "coder-a1".to_string(),
        })
        .unwrap();
        assert!(disable.contains(r#""command":"agent_worktree_disable""#));
    }

    #[test]
    fn conversation_requests_serialize() {
        let list = serde_json::to_string(&ControlRequest::ConversationList {
            agent: Some("agent-1".to_string()),
            scope_all: true,
        })
        .unwrap();
        assert!(list.contains(r#""command":"conversation_list""#));
        assert!(list.contains(r#""agent":"agent-1""#));
        assert!(list.contains(r#""scope_all":true"#));

        let default_list: ControlRequest =
            serde_json::from_str(r#"{"command":"conversation_list"}"#).unwrap();
        assert_eq!(
            default_list,
            ControlRequest::ConversationList {
                agent: None,
                scope_all: false,
            }
        );

        let show = serde_json::to_string(&ControlRequest::ConversationShow {
            conversation_id: "conv_20260615_agent_1".to_string(),
        })
        .unwrap();
        let roundtrip: ControlRequest = serde_json::from_str(&show).unwrap();

        assert!(show.contains(r#""command":"conversation_show""#));
        assert!(show.contains(r#""conversation_id":"conv_20260615_agent_1""#));
        assert_eq!(
            roundtrip,
            ControlRequest::ConversationShow {
                conversation_id: "conv_20260615_agent_1".to_string(),
            }
        );
    }

    #[test]
    fn inbox_list_request_and_response_use_current_schema() {
        let request = ControlRequest::InboxList {
            offset: 200,
            types: vec!["agent_update".to_string()],
            sources: vec!["interaction_store".to_string()],
            unread: true,
            limit: 25,
        };
        let value = serde_json::to_value(&request).expect("serialize");
        assert_eq!(value["command"], "inbox_list");
        assert_eq!(value["offset"], 200);
        assert_eq!(value["limit"], 25);
        assert_eq!(
            serde_json::from_value::<ControlRequest>(value).expect("roundtrip"),
            request
        );

        let response = InboxListResponse::new(
            vec![serde_json::json!({
                "id": "item-1",
                "type": "agent_update",
            })],
            true,
            Some(400),
        );
        assert_eq!(response.schema, CONTROL_SCHEMA);
        assert_eq!(response.items[0]["id"], "item-1");
        assert!(response.truncated);
        assert_eq!(response.next_offset, Some(400));
    }

    #[test]
    fn agent_worktree_response_serializes_automation_fields() {
        let response = AgentWorktreeMutationResponse {
            schema: CONTROL_SCHEMA,
            ok: true,
            action: "enable".to_string(),
            agent: AgentResponse::new(AgentIdentity {
                name: "coder-a1".to_string(),
                uuid: "uuid-1".to_string(),
                description: String::new(),
                class: "Coder".to_string(),
                provider: "codex".to_string(),
                status: "processing".to_string(),
                pid: None,
                started_at: None,
                workspace: Some("D:/repo/worktrees/review".to_string()),
                last_status_at: None,
                status_source: crate::identity::StatusSource::Live,
                visibility: None,
            })
            .agent,
            worktree: Some(AgentWorktreeSummary {
                id: "D:/repo/worktrees/review".to_string(),
                name: "review".to_string(),
                source_folder: "D:/repo".to_string(),
                worktree_folder: "D:/repo/worktrees/review".to_string(),
                member_agent_ids: vec!["uuid-1".to_string()],
                can_delete: false,
            }),
            previous_worktree: None,
            previous_workspace: Some("D:/repo".to_string()),
            current_workspace: Some("D:/repo/worktrees/review".to_string()),
            branch_name: Some("wardian/review".to_string()),
            cleared_session: true,
        };

        let json = serde_json::to_string(&response).unwrap();

        assert!(json.contains(r#""schema":1"#));
        assert!(json.contains(r#""action":"enable""#));
        assert!(json.contains(r#""source_folder":"D:/repo""#));
        assert!(json.contains(r#""member_agent_ids":["uuid-1"]"#));
        assert!(json.contains(r#""can_delete":false"#));
        assert!(json.contains(r#""cleared_session":true"#));
    }

    #[test]
    fn automation_run_request_serializes_live_launch_options() {
        let req = ControlRequest::AutomationRun {
            path: "<absolute-workspace-path>/library/automations/autoreview.md".to_string(),
            provider: Some("codex".to_string()),
            workspace: Some("<absolute-workspace-path>".to_string()),
            input: Some(serde_json::json!({ "target": "HEAD" })),
            bindings: Some(std::collections::HashMap::from([(
                "reviewer".to_string(),
                "codex".to_string(),
            )])),
            assignments: None,
            caller_agent_id: None,
            memory_capability: None,
        };

        let json = serde_json::to_string(&req).unwrap();
        let roundtrip: ControlRequest = serde_json::from_str(&json).unwrap();

        assert!(json.contains(r#""command":"automation_run""#));
        assert!(json
            .contains(r#""path":"<absolute-workspace-path>/library/automations/autoreview.md""#));
        assert!(json.contains(r#""provider":"codex""#));
        assert!(json.contains(r#""bindings":{"reviewer":"codex"}"#));
        assert_eq!(roundtrip, req);
    }

    #[test]
    fn automation_run_response_serializes_live_start_contract() {
        let response = AutomationRunResponse::started(
            "live",
            "run-1",
            "autoreview",
            "<absolute-workspace-path>/logs/automations/autoreview/run-1",
        );

        let json = serde_json::to_string(&response).unwrap();
        let roundtrip: AutomationRunResponse = serde_json::from_str(&json).unwrap();

        assert!(json.contains(r#""schema":1"#));
        assert!(json.contains(r#""executor":"live""#));
        assert!(json.contains(r#""status":"started""#));
        assert_eq!(roundtrip, response);
    }

    #[test]
    fn delivery_detail_splits_runtime_and_delivery_state() {
        let detail = DeliveryDetail {
            uuid: "agent-1".to_string(),
            name: "CoderOne".to_string(),
            provider: "codex".to_string(),
            runtime_state: "live_pty_available".to_string(),
            delivery_state: "submitted".to_string(),
            input_mode: MessageInputMode::Message,
            queue_policy: QueuePolicy::QueueIfBusy,
            message_id: None,
            delivery_phase: None,
            observed_state: None,
            reason: None,
            profile: None,
            error: None,
        };

        let json = serde_json::to_string(&detail).unwrap();

        assert!(json.contains(r#""runtime_state":"live_pty_available""#));
        assert!(json.contains(r#""delivery_state":"submitted""#));
    }

    #[test]
    fn delivery_detail_serializes_rich_delivery_fields() {
        let detail = DeliveryDetail {
            uuid: "agent-1".to_string(),
            name: "CoderOne".to_string(),
            provider: "codex".to_string(),
            runtime_state: "live_pty_available".to_string(),
            delivery_state: "submitted".to_string(),
            input_mode: MessageInputMode::ApprovalAction,
            queue_policy: QueuePolicy::MailboxOnly,
            message_id: Some("msg_1".to_string()),
            delivery_phase: Some("submit".to_string()),
            observed_state: Some("submitted_observed".to_string()),
            reason: Some("target_processing".to_string()),
            profile: Some("codex".to_string()),
            error: None,
        };

        let json = serde_json::to_string(&detail).unwrap();

        assert!(json.contains(r#""queue_policy":"mailbox_only""#));
        assert!(json.contains(r#""message_id":"msg_1""#));
        assert!(json.contains(r#""delivery_phase":"submit""#));
        assert!(json.contains(r#""observed_state":"submitted_observed""#));
        assert!(json.contains(r#""reason":"target_processing""#));
        assert!(json.contains(r#""profile":"codex""#));
    }

    #[test]
    fn delivery_attempt_record_serializes_transport_kind() {
        let record = InteractionDeliveryAttemptRecord {
            id: "attempt_1".to_string(),
            interaction_id: "int_1".to_string(),
            target_session_id: "agent-1".to_string(),
            transport: DeliveryTransportKind::LiveSurface,
            generation: 7,
            runtime_state: "live_pty_available".to_string(),
            delivery_state: "submit_sent_unconfirmed".to_string(),
            delivery_phase: Some("submit_key_sent".to_string()),
            observed_state: Some("bytes_sent".to_string()),
            reason: None,
            error: None,
            created_at: "2026-06-07T00:00:00.000Z".to_string(),
            updated_at: "2026-06-07T00:00:00.000Z".to_string(),
        };

        let json = serde_json::to_string(&record).expect("serialize attempt");

        assert!(json.contains(r#""transport":"live_surface""#));
        assert!(json.contains(r#""delivery_state":"submit_sent_unconfirmed""#));
    }

    #[test]
    fn delivery_transport_kind_deserializes_headless_process() {
        let value: DeliveryTransportKind =
            serde_json::from_str(r#""headless_process""#).expect("deserialize transport kind");

        assert_eq!(value, DeliveryTransportKind::HeadlessProcess);
    }
}

/// Authentication material on the local control pipe; never print in diagnostics.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ControllerSecret(String);
impl ControllerSecret {
    pub fn new(token: String) -> Self {
        Self(token)
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for ControllerSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ControllerSecret([REDACTED])")
    }
}
/// Derive a bounded canonical admission key while retaining typed request-ID separation.
pub fn controller_request_key(mailbox_owner: &str, request_id: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{mailbox_owner}:{:x}",
        Sha256::digest(request_id.as_bytes())
    )
}

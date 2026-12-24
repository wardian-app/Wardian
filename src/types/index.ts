export type ProviderName = "claude" | "codex" | "gemini" | "antigravity" | "opencode" | "pi" | "mock";
export type UserFacingProviderName = "claude" | "codex" | "gemini" | "antigravity" | "opencode" | "pi";

export type GridCardDisplayMode = "terminal" | "chat";

/** Optional identity of the generated row committed by this submission. */
export interface ChatInputReceipt {
    chat_event_id: string;
    chat_agent_id: string;
    chat_conversation_id: string;
    chat_source_epoch: string | null;
}

export type ChatReceiptFields = Partial<{ [K in keyof ChatInputReceipt]: ChatInputReceipt[K] | null }>;

export interface PromptDeliveryDetail extends ChatReceiptFields {
    uuid: string;
    name: string;
    provider: string;
    runtime_state: string;
    delivery_state: string;
    input_mode?: "message" | "command" | "approval_action";
    queue_policy?: "queue_if_busy" | "live_only" | "mailbox_only";
    message_id?: string;
    delivery_phase?: string;
    observed_state?: string;
    reason?: string;
    profile?: string;
    error?: {
        code: string;
        message: string;
    };
}

export type AgentChatEventKind =
    | "message"
    | "tool_call"
    | "tool_result"
    | "approval"
    | "status"
    | "terminal_output"
    | "memory"
    | "error";

export type AgentChatRole = "user" | "assistant" | "system" | "tool";

export type AgentChatStatus =
    | "running"
    | "succeeded"
    | "failed"
    | "action_required"
    | "cancelled"
    | "idle"
    | "processing"
    | "unknown";

export interface AgentChatEvent {
    id: string;
    session_id: string;
    provider: string;
    kind: AgentChatEventKind;
    role: AgentChatRole | null;
    text: string | null;
    title: string | null;
    status: AgentChatStatus | null;
    turn_id: string | null;
    source: string | null;
    command: string | null;
    exit_code: number | null;
    path: string | null;
    language: string | null;
    created_at: string | null;
    sequence: number | null;
    metadata: Record<string, unknown>;
}

export interface AgentChatPage {
    session_id: string;
    conversation_id: string | null;
    generation: string | null;
    source_epoch: string | null;
    /** Trusted recent-preview owner, never canonical identity or renewal authority. */
    recent_admission?: string | null;
    /** Complete owned archive read under a native capture stop; no source renewal authority. */
    archive_read_ready?: boolean;
    /** Owned answer outside Desktop Recent's contiguous page, independent of turn membership. */
    latest_answer?: AgentChatEvent | null;
    revision: string;
    /** Optional producer presentation from this same committed view. */
    presentation?: ChatPresentation;
    events: AgentChatEvent[];
    next_before: string | null;
    unchanged: boolean;
    reset: boolean;
    /** Backend confirmation that this response honored an older-page frontier. */
    older_page?: boolean;
    progress: string;
    aliases: { observation_id: string; canonical_id: string }[];
    removed_ids: string[];
    detail: AgentChatDetail | null;
    revalidated_ids?: string[] | null;
    bytes_read: number;
    records_decoded: number;
}

export interface AgentChatDetail {
    event_id: string;
    text: string;
    next: string | null;
    complete: boolean;
}

/** Interpret payload only after recognizing the version; unknown versions use legacy events. */
export interface ChatPresentation {
    version: number;
    payload: ChatPresentationV1 | Record<string, unknown> | unknown[] | string | number | boolean | null;
}

/** Scope, revision, aliases, removals and bounded cursors come from the enclosing page. */
export interface ChatPresentationV1 {
    turns: ChatPresentedTurn[];
    items: ChatPresentedItem[];
    state_event_refs: { event_id: string; turn_key: string }[];
    legacy_turns: ChatLegacyTurn[];
    detail: ChatStepDetail | null;
    /** Producer-owned recent continuity, without detail, Older, or renewal authority. */
    preview_bridge?: { admission_id: string; canonical_head: string;
      replaces?: { admission_id: string; generation: string } } | null;
}

export type ChatTurnStatus = "running" | "completed" | "action_required" | "failed" | "cancelled" | "incomplete" | "unknown";
export type ChatStepStatus = ChatTurnStatus;

export interface ChatPresentedTurn {
    turn_key: string;
    order_key: string;
    membership_complete: boolean;
    /** Exact membership of the admitted live prefix, separate from terminal closure. */
    prefix_attributed?: boolean;
    status: ChatTurnStatus;
    /** References in this bounded page, not necessarily the whole turn. */
    prompt_item_keys: string[];
    answer_item_keys: string[];
    references_complete: boolean;
    duration_ms: number | null;
    reported_changes: { file_count: number; evidence_ref: string } | null;
    /** Producer totals include unloaded steps. */
    step_count: number;
    answer_recorded: boolean;
    failed_step_count: number;
    counts_complete: boolean;
}

export type ChatEvidenceIdentity =
    | { kind: "source"; source_key: string; source_epoch: string; record_key: string }
    | { kind: "submission"; submission_id: string };

export interface ChatLegacyTurn {
    turn_key: string;
    order_key: string;
    event_refs: string[];
    kind: "unmigrated" | "earlier_activity";
    membership_complete: boolean;
}

export interface ChatPresentedItem {
    item_key: string;
    turn_key: string;
    order_key: string;
    kind: "prompt" | "step" | "narration" | "answer";
    provenance: "pending" | "provisional" | "canonical";
    evidence: ChatEvidenceIdentity;
    evidence_version: string;
    admission_id: string | null;
    submission_status: "queued" | "delivered" | "failed" | "cancelled" | "uncertain" | null;
    event_refs: string[];
    preview: { text: string; attachment_refs: string[] } | null;
    step: ChatPresentedStep | null;
}

export interface ChatPresentedStep {
    tool_name: string;
    category: "shell" | "read" | "browser" | "edit" | "tool";
    description: string;
    status: ChatStepStatus;
    summary: string | null;
    invocation_ref: string | null;
    result_ref: string | null;
    approval_ref: string | null;
    detail_availability: "pending" | "available" | "unavailable";
    detail_ref: string | null;
}

/** Single retained tail; there is no continuation to accumulate in Chat state. */
export interface ChatStepDetail {
    step_key: string;
    revision: string;
    text: string;
    input_text: string | null;
    input_truncated: boolean;
    result_summary: string | null;
    format: "text" | "json";
    pending: boolean;
    unavailable: boolean;
    complete: boolean;
    truncated_before: boolean;
    total_bytes: number | null;
}

export interface ProviderReadiness {
    provider: UserFacingProviderName;
    display_name: string;
    available: boolean;
    executable: string | null;
    reason: string | null;
}

export interface ClaudeProviderConfig {
    type: "claude";
    reasoning_effort?: string;
    permission_mode?: "manual" | "acceptEdits" | "plan" | "auto" | "dontAsk" | "bypassPermissions";
    max_turns?: number;
    tools?: string[];
    allowed_tools?: string[];
    disallowed_tools?: string[];
    append_system_prompt?: string;
    mcp_config?: string;
    strict_mcp_config?: boolean;
}

export interface GeminiProviderConfig {
    type: "gemini";
    sandbox?: boolean;
    yolo?: boolean;
    approval_mode?: "default" | "auto_edit" | "yolo" | "plan" | string;
    policy?: string[];
    admin_policy?: string[];
    experimental_acp?: boolean;
    allowed_mcp_server_names?: string[];
    extensions?: string[];
    screen_reader?: boolean;
    output_format?: "text" | "json" | "stream-json";
}

export interface CodexProviderConfig {
    type: "codex";
    reasoning_effort?: string;
    sandbox_mode?: "read-only" | "workspace-write" | "danger-full-access";
    approval_policy?: "untrusted" | "on-request" | "approve-for-me" | "never";
    profile?: string;
    full_auto?: boolean;
    search?: boolean;
    skip_git_repo_check?: boolean;
    ephemeral?: boolean;
    cleared_provider_sessions?: string[];
}

export interface AntigravityProviderConfig {
    type: "antigravity";
    reasoning_effort?: string;
    sandbox?: boolean;
    dangerously_skip_permissions?: boolean;
    mode?: "accept-edits" | "plan";
    agent?: string;
    print_timeout?: string;
}

export interface OpenCodeProviderConfig {
    type: "opencode";
    agent?: string;
    auto?: boolean;
    port?: number;
}

export interface PiProviderConfig {
    type: "pi";
    reasoning_effort?: "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";
    project_trust?: "approve" | "ignore";
    tools?: string[];
    exclude_tools?: string[];
    no_tools?: boolean;
    offline?: boolean;
}

export interface MockProviderConfig {
    type: "mock";
}

export interface ProviderModelOption {
    id: string;
    display_name: string;
    effort_options: string[];
    default_effort: string | null;
    is_default: boolean;
}

export interface ProviderModelCatalog {
    provider: string;
    version: string | null;
    source: "live_catalog" | "provider_aliases" | "unavailable";
    models: ProviderModelOption[];
    refresh_error: string | null;
}

export interface AgentModelSelectionUpdateResult {
    config: AgentConfig;
    live_application: "applied" | "deferred" | "failed" | "unknown";
    live_error: string | null;
    model?: AgentSettingUpdateResult;
    reasoning_effort?: AgentSettingUpdateResult;
    restart_required?: boolean;
    runtime_binding?: AgentRuntimeBinding | null;
}

export type AgentSettingIntent = "unchanged" | "set" | "default";
export type AgentSettingLiveStatus = "unchanged" | "applied" | "deferred" | "failed" | "unknown";

export interface AgentSettingUpdateResult {
    intent: AgentSettingIntent;
    desired_value: string | null;
    live_status: AgentSettingLiveStatus;
    effective_value?: string;
    reason: string;
}

export interface AgentRuntimeBinding {
    agent_id: string;
    generation: number;
    thread_id: string;
    provider: string;
}

export interface UnknownProviderConfig {
    type: string;
    [key: string]: unknown;
}

export type ProviderConfig =
    | ClaudeProviderConfig
    | GeminiProviderConfig
    | CodexProviderConfig
    | AntigravityProviderConfig
    | OpenCodeProviderConfig
    | PiProviderConfig
    | MockProviderConfig;

export interface AgentConfig {
    session_id: string;
    session_name: string;
    description?: string;
    agent_class: string;
    folder: string;
    resume_session?: string;
    is_off: boolean;
    provider?: ProviderName | string;
    debug?: boolean;
    model?: string;
    provider_config?: ProviderConfig | UnknownProviderConfig;

    // Legacy flat provider fields accepted from older persisted configs.
    sandbox?: boolean;
    yolo?: boolean;
    approval_mode?: "default" | "auto_edit" | "yolo" | "plan";
    policy?: string[];
    experimental_acp?: boolean;
    allowed_mcp_server_names?: string[];
    extensions?: string[];
    include_directories?: string[];
    system_include_directories?: string[];
    screen_reader?: boolean;
    output_format?: "text" | "json" | "stream-json";
    custom_args?: string;
    session_persistence?: "default" | "fresh" | "resume";
    dormancy_idle_seconds?: number | null;
    conversation_logging?: "default" | "enabled" | "disabled";

    // Claude-specific fields
    permission_mode?: ClaudeProviderConfig["permission_mode"] | "default" | "auto-accept";
    max_turns?: number;
    allowed_tools?: string[];
    disallowed_tools?: string[];
    append_system_prompt?: string;
    mcp_config?: string;

    // Codex-specific fields
    codex_sandbox_mode?: "read-only" | "workspace-write" | "danger-full-access";
    codex_approval_policy?: "untrusted" | "on-request" | "approve-for-me" | "never";
    codex_profile?: string;
    codex_full_auto?: boolean;
    codex_search?: boolean;
    codex_skip_git_repo_check?: boolean;
    codex_ephemeral?: boolean;
    codex_cleared_provider_sessions?: string[];

    // OpenCode-specific fields
    opencode_agent?: string;
    opencode_port?: number;

    // Git isolation
    git_worktree?: boolean;
    git_worktree_source?: string;
    git_worktree_folder?: string;

}

export interface GitFileEntry {
    path: string;
    status: string;
    is_staged: boolean;
}

export interface GitStatusResult {
    branch: string;
    upstream: string | null;
    has_upstream: boolean;
    files: GitFileEntry[];
    files_truncated?: boolean;
    next_file_offset?: number | null;
    ahead: number;
    behind: number;
    rebase_in_progress?: boolean;
}

export interface GitLogEntry {
    hash: string;
    message: string;
    author: string;
    date: string;
    parent_hashes?: string[];
    refs?: string[];
}

export interface GitBranchSummary {
    name: string;
    current: boolean;
}

export interface GitCommitChangeEntry {
    path: string;
    status: string;
}

export interface GitStashEntry {
    selector: string;
    message: string;
}

export interface AgentWorktreeSummary {
    id: string;
    name: string;
    source_folder: string;
    worktree_folder: string;
    member_agent_ids: string[];
    can_delete: boolean;
}

export * from "./automation";
export * from "./remote";
export * from "./files";
export * from "./browser";

export interface AgentJsonEvent {
    session_id: string;
    data: unknown;
}

export interface AgentStatusUpdate {
    session_id: string;
    current_status: string;
}

/** Inbox alert class: the event types that can raise a desktop or sound alert. */
export type QueueEventType = "action_needed" | "agent_completed" | "automation_completed" | "automation_failed";

/** Inbox filter category. Every Inbox item belongs to exactly one. */
export type QueueFilterCategory = QueueEventType | "approval_request" | "agent_update";

export interface QueuePreferences {
    visible_event_types: Record<QueueFilterCategory, boolean>;
    /** Show only unread items. */
    unread_only: boolean;
    desktop_notifications: Record<QueueEventType, boolean>;
    sound_notifications: Record<QueueEventType, boolean>;
    sound_volume: number;
}

export interface ProviderQuestionOption {
    label: string;
    description?: string;
}

export interface ProviderQuestionPrompt {
    id?: string;
    header?: string;
    prompt: string;
    options: ProviderQuestionOption[];
}

export interface ProviderQuestion {
    provider: "codex" | "claude";
    call_id: string;
    questions: ProviderQuestionPrompt[];
}

/** Run-time workflow source. The saved name remains available after deletion. */
export interface AutomationInboxAgent {
    session_id?: string;
    name: string;
}

export interface QueueItem {
    id: string;
    type: "action_needed" | "agent_completed" | "agent_turn_ended" | "automation_completed" | "agent_update" | "approval_request";
    timestamp: number;
    read: boolean;
    /** Internal durable marker used to keep cleared automation runs out of Inbox. */
    dismissed?: boolean;
    evidence_id?: string;
    evidence_source?: "provider_runtime" | "interaction_store" | "live_runtime";
    // agent fields
    agent_session_id?: string;
    agent_name?: string;
    // automation fields
    automation_id?: string;
    automation_run_id?: string;
    automation_name?: string;
    automation_agent?: AutomationInboxAgent | null;
    /** Verified membership in one startup recovery decision. */
    restart_recovery?: {
        version: number;
        decision_id: string;
        event_id: string;
        event_seq: number;
    } | null;
    status?: "completed" | "failed";
    error?: string;
    // shared
    summary?: string;
    /** Full provider-authored final response for durable completion records. */
    response_text?: string;
    /** Native turn-end evidence does not assert successful task completion. */
    turn_outcome?: "unknown" | "aborted";
    provider_reason?: string | null;
    provider_session_id?: string;
    provider_turn_id?: string;
    /**
     * Where a completion's timestamp came from: Claude's settled-Stop-hooks
     * telemetry event, the legacy Claude Stop-hook outbox file, the provider
     * log record, or the moment Wardian observed the provider's completion
     * event.
     */
    timestamp_source?:
      | "claude_mod_turn_complete"
      | "claude_stop_hooks_settled_event"
      | "hook_outbox_mtime"
      | "processing_time_fallback"
      | "provider_log_timestamp"
      | "provider_event_observed";
    provider_choice_sent?: string;
    provider_choice_pending?: string;
    provider_question?: ProviderQuestion;
    // durable user-facing notification fields
    inbox_notification_id?: string;
    notification_status?: "completed" | "awaiting_reply" | "expired";
    notification_title?: string;
    proposed_action?: string;
    risk?: string;
    approval_choices?: string[];
    approval_decision?: string;
    expires_at?: string;
    automation_approval?: {
      blueprint_id: string;
      blueprint_path: string;
      run_id: string;
      node: string;
    };
}

export interface GridLayout {
    column_tracks: number[]; // Relative weights (e.g. [1, 1] for 50/50)
    row_height: number;      // Fixed height for all rows in pixels
}

export type AgentsOverviewMode = "auto" | "grid" | "single";
export type AgentsOverviewMultiAgentMode = Exclude<AgentsOverviewMode, "single">;

export type AgentsOverviewSurfaceState = {
    mode: AgentsOverviewMode;
    last_multi_agent_mode: AgentsOverviewMultiAgentMode;
    focused_agent_id: string | null;
    search_query: string;
    status_filter: string[];
};

export interface TopologyEdgeDto {
  a: string;
  b: string;
  origin: string; // "manual" | "rule:<rule-id>:<instance>"
}

export interface TopologySnapshot {
  edges: TopologyEdgeDto[];
  ignored_pairs: [string, string][];
  fallback_groups: string[][];
}

export interface PairActivityEntry {
  a: string;
  b: string;
  last_message_at: string;
  active_ask: boolean;
  awaiting_reply_from: string | null;
}

export interface PairActivityResult {
    pairs: PairActivityEntry[];
    truncated: boolean;
    next_offset?: number | null;
}

/** Provider evidence, separate from the saved AgentConfig.model. */
export interface ObservedModel {
    model: string;
    source: "selected" | "last_turn";
    provider: string;
    provider_session_id: string;
    generation: number;
}

export interface AgentTelemetry {
    runtime_generation?: number | null;
    observed_model?: ObservedModel | null;
    session_id: string;
    cpu_usage: number;
    memory_mb: number;
    uptime_seconds: number;
    query_count: number;
    init_timestamp: string | null;
    last_query_timestamp?: string | null;
    current_status: string;
    log_path: string | null;
}

export interface AppTelemetry {
    cpu_usage: number;
    memory_mb: number;
}

export interface AgentClassDefinition {
    name: string;
    description: string;
    is_default: boolean;
    instruction_content?: string;
    assigned_skills?: string[];
}

export interface LibraryItemMetadata {
    id: string;
    tags: string[];
    is_starred: boolean;
    last_used?: string;
}

// --- Unified library index (Task 5 DTOs) -----------------------------------
// Mirrors wardian_core::models::library and wardian_core::library::deployments
// exactly; property names are snake_case to match Rust serde output directly.

export type LibrarySectionId = 'skills' | 'prompts' | 'automations' | 'classes' | 'mcps';
export type LibraryEntryKind = 'skill' | 'prompt' | 'automation' | 'class';

export interface LibraryEntry {
    kind: LibraryEntryKind;
    path: string;
    entry_ref: string;
    name: string;
    description: string;
    tags: string[];
    is_starred: boolean;
    deployment_count: number;
    error?: string | null;
}

export interface LibraryIndexFolder {
    path: string;
    name: string;
    children: (LibraryIndexFolder | LibraryEntry)[];
}

export interface LibrarySection {
    tree: LibraryIndexFolder;
    stubbed: boolean;
    truncated?: boolean;
}

export interface DeploymentTarget {
    target_type: 'user' | 'class' | 'agent';
    target_id: string;
    linked: boolean;
}

export interface OrphanDeployment {
    target_type: string;
    target_id: string;
    skill_name: string;
}

export interface SkillDeployment {
    target_type: string;
    target_id: string;
}

export interface LibraryIndex {
    sections: Record<LibrarySectionId, LibrarySection>;
    deployments: Record<string, DeploymentTarget[]>;
    orphans: OrphanDeployment[];
}

export function isLibraryEntry(node: LibraryIndexFolder | LibraryEntry): node is LibraryEntry {
    return 'entry_ref' in node;
}

export interface DeployedSkillRef {
    name: string;
    source_path?: string | null;
}

export type CloneMode = "fresh" | "profile" | "custom";

export interface CloneFileTreeNode {
    name: string;
    path: string;
    kind: "file" | "directory";
    children: CloneFileTreeNode[];
}

/** @ipcContract Mirrors the Rust request struct of the same name. */
export interface CloneProfileSelection {
    files: string[];
    skills: DeployedSkillRef[];
}

export interface AgentClonePreview {
    source_session_id: string;
    source_session_name: string;
    suggested_session_name: string;
    provider: string;
    agent_class: string;
    folder: string;
    files: CloneFileTreeNode;
    default_selected_files: string[];
    skills: DeployedSkillRef[];
    default_selected_skills: DeployedSkillRef[];
}

// --- Canonical workbench V1 DTOs ------------------------------------------

export type WorkbenchDocumentV1 = {
    schema_version: 1;
    revision: number;
    saved_at: string;
    root: WorkbenchNodeV1;
    groups: Record<string, WorkbenchGroupV1>;
    surfaces: Record<string, WorkbenchSurfaceV1>;
    active_group_id: string;
    recently_closed: ClosedSurfaceV1[];
    shell: WorkbenchShellV1;
};

export type WorkbenchNodeV1 =
    | { kind: "group"; group_id: string }
    | {
        kind: "split";
        node_id: string;
        direction: "horizontal" | "vertical";
        ratio: number;
        first: WorkbenchNodeV1;
        second: WorkbenchNodeV1;
    };

export type WorkbenchGroupV1 = {
    group_id: string;
    surface_ids: string[];
    active_surface_id: string | null;
};

export type WorkbenchPresentationProvenanceV1 = {
    kind: "explicit_duplicate";
    duplicate_surface_id: string;
    partner_surface_id: string | null;
    provisional_resource_key: string;
};

export type WorkbenchSurfaceV1 = {
    surface_id: string;
    surface_type: string;
    resource_key?: string;
    presentation_provenance?: WorkbenchPresentationProvenanceV1;
    state_schema_version: number;
    state: unknown;
};

export type ClosedSurfaceV1 = {
    surface: WorkbenchSurfaceV1;
    previous_group_id: string;
    previous_index: number;
};

export type WorkbenchShellV1 = {
    left_sidebar_collapsed: boolean;
    left_sidebar_width: number;
    right_sidebar_collapsed: boolean;
    right_sidebar_width: number;
    bottom_terminal_open: boolean;
    bottom_terminal_height: number;
};

export type WorkbenchValidationError = {
    path: string;
    message: string;
};

export type WorkbenchValidationResult =
    | {
        valid: true;
        document: WorkbenchDocumentV1;
    }
    | {
        valid: false;
        errors: WorkbenchValidationError[];
    };

export type WorkbenchCommandResult =
    | {
        accepted: true;
        document: WorkbenchDocumentV1;
    }
    | {
        accepted: false;
        document: WorkbenchDocumentV1;
        errors: WorkbenchValidationError[];
    };

// --- Workbench surface registry contracts ---------------------------------

export type SurfaceState = unknown;
export type SurfaceType = string;
export type SurfaceIcon = string;

export type SurfaceRenderPolicy =
    | "keep_alive"
    | "suspend_when_hidden"
    | "recreate_from_state";

export type SurfaceOpenPolicy = "singleton" | "focus_resource" | "allow_multiple";
export type SurfaceRuntimePolicy = "view_only" | "runtime_backed";
export type SurfaceClosePolicy = "close_view" | "confirm_if_dirty";
export type CloseDecision = "allow" | "cancel";

export type OpenSurfaceRequest = {
    readonly surface_type: SurfaceType;
    readonly resource_key?: string;
    readonly state?: SurfaceState;
    readonly group_id?: string;
    readonly duplicate?: boolean;
};

export type SurfaceRestoreResult<TState extends SurfaceState = SurfaceState> =
    | { readonly ok: true; readonly state: TState }
    | { readonly ok: false; readonly error: string };

export type SerializedSurfaceState = {
    readonly state_schema_version: number;
    readonly state: unknown;
};

export type SurfaceCommandDefinition = {
    readonly command_id: string;
    readonly title: string;
    readonly accessibility_label?: string;
};

export type SurfaceBadge = {
    readonly badge_id: string;
    readonly label: string;
    readonly value?: string;
};

export type SurfacePresentationMetadata = {
    readonly title: string;
    readonly icon: SurfaceIcon;
    readonly commands: readonly SurfaceCommandDefinition[];
    readonly badges: readonly SurfaceBadge[];
};

export type SurfaceDefinition<TState extends SurfaceState = SurfaceState> = {
    readonly type: SurfaceType;
    readonly title: (surface: WorkbenchSurfaceV1) => string;
    readonly icon: SurfaceIcon;
    /** Optional surface-aware tab icon. The static icon remains launcher/fallback metadata. */
    readonly presentation_icon?: (surface: WorkbenchSurfaceV1) => SurfaceIcon;
    /** Optional runtime source that invalidates tab presentation metadata. */
    readonly presentation_subscribe?: (listener: () => void) => () => void;
    /** Synchronizes lightweight metadata for all currently open presentations of this type. */
    readonly presentation_sync?: (surfaces: readonly WorkbenchSurfaceV1[]) => void;
    readonly render_policy: SurfaceRenderPolicy;
    readonly open_policy: SurfaceOpenPolicy;
    readonly runtime_policy: SurfaceRuntimePolicy;
    readonly close_policy: SurfaceClosePolicy;
    readonly state_schema_version: number;
    readonly max_state_bytes: number;
    readonly resource_key?: (request: OpenSurfaceRequest) => string | undefined;
    readonly resolve_existing?: (
        request: OpenSurfaceRequest,
        candidates: readonly WorkbenchSurfaceV1[],
    ) => string | undefined;
    readonly default_state: () => TState;
    readonly serialize_state: (state: TState) => unknown;
    readonly restore_state: (value: unknown, version: number) => SurfaceRestoreResult<TState>;
    /** Optional generic contract for surfaces that support replaceable preview tabs. */
    readonly transient_state?: {
        readonly is_transient: (state: TState) => boolean;
        readonly pin: (state: TState) => TState;
    };
    readonly commands: readonly SurfaceCommandDefinition[];
    readonly badges?: (surface: WorkbenchSurfaceV1) => readonly SurfaceBadge[];
};

// --- Authoritative terminal session broker DTOs ---------------------------

export type TerminalGeometry = {
    rows: number;
    cols: number;
};

export type TerminalClientKind = "desktop" | "remote";
export type TerminalVisibility = "visible" | "hidden";
export type TerminalRenderState = "mounted" | "suspended";
export type TerminalRequestedInteraction = "interactive" | "read_only";
export type TerminalInteractionCapability = "interactive" | "read_only";
export type TerminalRuntimeState = "live" | "paused" | "terminated";

export type TerminalPresentationRegistration = {
    presentation_id: string;
    session_id: string;
    client_kind: TerminalClientKind;
    desired_geometry: TerminalGeometry | null;
    visibility: TerminalVisibility;
    render_state: TerminalRenderState;
    requested_interaction: TerminalRequestedInteraction;
    observed_lease_epoch: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalPresentationUpdateRequest = {
    presentation_id: string;
    session_id: string;
    runtime_generation: number;
    desired_geometry: TerminalGeometry | null;
    visibility: TerminalVisibility;
    render_state: TerminalRenderState;
    requested_interaction: TerminalRequestedInteraction;
    observed_lease_epoch: number;
};

export type TerminalPresentationState = {
    presentation_id: string;
    client_kind: TerminalClientKind;
    desired_geometry: TerminalGeometry | null;
    visibility: TerminalVisibility;
    render_state: TerminalRenderState;
    interaction_capability: TerminalInteractionCapability;
    interaction_sequence: number;
    requires_resync: boolean;
};

export type TerminalPendingActivationState = {
    presentation_id: string;
    previous_owner_presentation_id: string | null;
    runtime_generation: number;
    lease_epoch: number;
    activation_id: string;
};

export type TerminalBrokerState = {
    session_id: string;
    runtime_generation: number;
    lease_epoch: number;
    stream_sequence: number;
    interaction_sequence: number;
    geometry: TerminalGeometry;
    owner_presentation_id: string | null;
    pending_activation: TerminalPendingActivationState | null;
    runtime_state: TerminalRuntimeState;
};

export type TerminalPresentationRegistrationResult = {
    presentation: TerminalPresentationState;
    broker_state: TerminalBrokerState;
    initial_snapshot: TerminalSnapshot;
};

export type TerminalPresentationUpdateResult = {
    presentation: TerminalPresentationState;
    broker_state: TerminalBrokerState;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalPresentationViewportRequest = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    cols: number;
    rows: number;
};

export type TerminalLeaseIdentity = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    lease_epoch: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalActivationBeginRequest = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    observed_lease_epoch: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalActivationAckRequest = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    lease_epoch: number;
    activation_id: string;
};

export type TerminalLeaseDecisionStatus = "accepted" | "rejected";
export type TerminalLeaseRejectionReason =
    | "runtime_unavailable"
    | "generation_changed"
    | "lease_epoch_changed"
    | "presentation_not_found"
    | "presentation_ineligible"
    | "pending_activation"
    | "not_owner"
    | "stale_activation"
    | "resync_not_required"
    | "stale_owner_resync"
    | "stale_geometry_sequence";

export type TerminalLeaseDecision = {
    status: TerminalLeaseDecisionStatus;
    reason: TerminalLeaseRejectionReason | null;
    runtime_generation: number;
    lease_epoch: number;
    owner_presentation_id: string | null;
};

export type TerminalActivationBeginResult = {
    decision: TerminalLeaseDecision;
    activation_id: string | null;
    snapshot: TerminalSnapshot | null;
    sequence_barrier: number;
};

export type TerminalActivationAckResult = {
    decision: TerminalLeaseDecision;
    broker_state: TerminalBrokerState;
    snapshot: TerminalSnapshot | null;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalOwnerResyncBeginRequest = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    lease_epoch: number;
};

export type TerminalOwnerResyncBeginResult = {
    decision: TerminalLeaseDecision;
    resync_id: string | null;
    snapshot: TerminalSnapshot | null;
    sequence_barrier: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalOwnerResyncAckRequest = {
    session_id: string;
    presentation_id: string;
    runtime_generation: number;
    lease_epoch: number;
    resync_id: string;
};

export type TerminalOwnerResyncAckResult = {
    decision: TerminalLeaseDecision;
    broker_state: TerminalBrokerState;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalInputRequest = {
    lease: TerminalLeaseIdentity;
    bytes: number[];
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalGeometryRequest = {
    lease: TerminalLeaseIdentity;
    geometry_sequence: number;
    geometry: TerminalGeometry;
};

export type TerminalGeometryCommitResult = {
    decision: TerminalLeaseDecision;
    geometry_sequence: number;
    geometry: TerminalGeometry;
    snapshot: TerminalSnapshot | null;
};

export type TerminalSnapshot = {
    snapshot_id: string;
    session_id: string;
    runtime_generation: number;
    sequence_barrier: number;
    geometry: TerminalGeometry;
    terminal_state_base64: string;
    alternate_screen?: boolean;
    visible_grid: string;
    scrollback: string[];
    formatted_scrollback?: string[];
};

export type TerminalBrokerEvent = {
    sequence: number;
    runtime_generation: number;
} & (
    | { type: "output"; bytes: number[] }
    | {
        type: "geometry";
        geometry: TerminalGeometry;
        geometry_sequence: number;
    }
    | {
        type: "ownership";
        owner_presentation_id: string | null;
        lease_epoch: number;
        activation_id: string | null;
    }
    | { type: "lifecycle"; lifecycle: TerminalSessionLifecycleEvent }
);

export type TerminalSessionLifecycleEvent =
    | "runtime_started"
    | "runtime_paused"
    | "runtime_resumed"
    | "runtime_replaced"
    | "runtime_terminated";

export type TerminalSessionLifecycleNotification = {
    session_id: string;
    runtime_generation: number;
    lifecycle: TerminalSessionLifecycleEvent;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalEventSubscriptionRequest = {
    session_id: string;
    consumer_id: string;
    client_kind: TerminalClientKind;
    runtime_generation: number;
};

export type TerminalEventSubscriptionResult = {
    broker_state: TerminalBrokerState;
    initial_snapshot: TerminalSnapshot;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalEventReadRequest = {
    session_id: string;
    consumer_id: string;
    runtime_generation: number;
    after_sequence: number;
    max_events: number;
    max_bytes: number;
};

export type TerminalEventBatchStatus =
    | "events"
    | "gap"
    | "generation_changed"
    | "terminated";

export type TerminalEventBatch = {
    status: TerminalEventBatchStatus;
    runtime_generation: number;
    events: TerminalBrokerEvent[];
    next_sequence: number;
    available_from_sequence: number;
    latest_sequence: number;
    recovery_snapshot: TerminalSnapshot | null;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalEventAckRequest = {
    session_id: string;
    consumer_id: string;
    runtime_generation: number;
    applied_sequence: number;
};

export type TerminalEventAckResult = {
    accepted_sequence: number;
    latest_sequence: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type TerminalEventUnsubscribeRequest = {
    session_id: string;
    consumer_id: string;
};

export type TerminalEventsReady = {
    session_id: string;
    runtime_generation: number;
    latest_sequence: number;
};

export type ChangeReviewBaseline =
    | "last_effective_turn"
    | "conversation_start"
    | "branch_point"
    | "head"
    | "unreviewed";

export type ChangeReviewPrefs = {
    schema: 1;
    baseline: ChangeReviewBaseline;
};

export type ChangeReviewEvidence = "attributed" | "inferred";
export type ChangeReviewChangeKind = "added" | "modified" | "deleted" | "renamed" | "untracked";

export type ChangeReviewFileEntry = {
    path: string;
    change_kind: ChangeReviewChangeKind;
    old_path: string | null;
    insertions: number | null;
    deletions: number | null;
    evidence: ChangeReviewEvidence;
    agent_ids: string[];
    turn_indices: number[];
    binary: boolean;
    truncated: boolean;
    reviewed: boolean;
};

export type ChangeReviewSummary = {
    schema: 1;
    baseline: ChangeReviewBaseline;
    baseline_ref: string | null;
    from_turn_index: number | null;
    to_turn_index: number | null;
    files: ChangeReviewFileEntry[];
    computed_at: string;
    truncated: boolean;
    /**
     * True when a pinned baseline has drifted far enough to be worth
     * re-anchoring. Measured in turns and paths, never in bytes held: both
     * counters below are byproducts of building this summary, while bytes
     * uniquely held by the pin would need a repository-wide object walk.
     */
    diverged: boolean;
    turns_since_baseline: number | null;
    paths_since_baseline: number;
};

export type ChangeReviewReviewedPath = {
    path: string;
    change_kind: ChangeReviewChangeKind;
    insertions: number | null;
    deletions: number | null;
};

export type ChangeReviewWatermark = {
    schema: 1;
    agent_id: string;
    workspace: string;
    reviewed_turn_index: number;
    reviewed_at: string;
    reviewed_head: string | null;
    reviewed_paths: ChangeReviewReviewedPath[];
    /**
     * Snapshot commit captured at the moment of review. Resolved by the backend,
     * not sent by the pane. It is the content anchor Phase 1 lacked: with it, a
     * file edited and then reverted to its reviewed content reads as unchanged.
     */
    reviewed_snapshot?: string | null;
};

export type ChangeReviewLoadResponse = {
    summary: ChangeReviewSummary;
    git_available: boolean;
    head_ref: string | null;
    /**
     * Absolute repository root the summary's paths are relative to.
     *
     * Git reports paths relative to the repository root regardless of the
     * directory the command ran in, so this — not the requested `cwd` — is what
     * an entry's path must be joined onto. `null` when the workspace is not a
     * git repository, where paths came from turn records and are relative to
     * the requested `cwd`.
     */
    workspace_root: string | null;
    skipped_turn_records: number;
};

/**
 * Workspace roots one agent has written under.
 *
 * Read from turn records rather than from change review: change review
 * attributes a path only to agents whose *conversation* ran in that repository,
 * so an agent writing across a boundary is invisible to it. Garden uses this to
 * seat coordinating districts nearer the middle of the ring lattice.
 */
export type AgentReachEntry = {
    agent_id: string;
    /** Roots the agent wrote under, spelled exactly as they were requested. */
    roots: string[];
};

export type AgentReachResponse = {
    schema: 1;
    /** Agents with at least one matched root, sorted by id. */
    agents: AgentReachEntry[];
    /** Turn records that could not be parsed — "unreadable", not "wrote nowhere". */
    skipped_turn_records: number;
};

/** @ipcContract Mirrors the Rust request struct of the same name. */
export type GitNumstatEntry = {
    path: string;
    old_path: string | null;
    insertions: number | null;
    deletions: number | null;
    binary: boolean;
};

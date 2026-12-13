use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wardian_core::models::chat::{
    AgentChatEvent, AgentChatEventKind, AgentChatRole, AgentChatStatus,
};

use crate::providers::claude::{
    classify_claude_user_event, claude_context_purpose, claude_provider_causal_ref,
    ClaudeUserEventKind,
};

const MAX_PENDING_NORMALIZED_EVENTS: usize = 256;
pub(crate) const MAX_TOOL_REQUEST_ROOTS: usize = 1_024;
const MAX_SEEN_GEMINI_MESSAGES: usize = 4_096;
const MAX_NORMALIZATION_STATE_BYTES: usize = 1024 * 1024;
pub(crate) const PROVIDER_RAW_LINE_METADATA_KEY: &str = "_wardian_provider_raw_line";
const CODEX_DISPLAY_TEXT_SHA256: &str = "codex_display_text_sha256";
const CODEX_DISPLAY_TEXT_BYTES: &str = "codex_display_text_bytes";
pub(crate) const CODEX_DISPLAY_IDENTITY_SHA256: &str = "chat_display_identity_sha256";
pub(crate) const PROVIDER_LOG_ROW_OFFSET_METADATA_KEY: &str = "provider_log_row_offset";
pub(crate) const PROVIDER_EVENT_ID_METADATA_KEY: &str = "provider_event_id";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TranscriptNormalizationState {
    next_sequence: u64,
    request_root_id: Option<String>,
    codex_provider_turn_id: Option<String>,
    #[serde(default)]
    mock_provider_session: Option<String>,
    #[serde(default)]
    codex_user_mirror_pending: bool,
    #[serde(default)]
    codex_user_mirror_identity: Option<CodexUserMirrorIdentity>,
    pending_events: Vec<AgentChatEvent>,
    pending_context_indices: Vec<usize>,
    tool_request_roots: HashMap<String, ToolRequestRootState>,
    seen_gemini_messages: HashSet<String>,
    #[serde(default)]
    turn_membership: super::chat_turn_membership::State,
}

impl Default for TranscriptNormalizationState {
    fn default() -> Self {
        Self {
            next_sequence: 1,
            request_root_id: None,
            codex_provider_turn_id: None,
            mock_provider_session: None,
            codex_user_mirror_pending: false,
            codex_user_mirror_identity: None,
            pending_events: Vec::new(),
            pending_context_indices: Vec::new(),
            tool_request_roots: HashMap::new(),
            seen_gemini_messages: HashSet::new(),
            turn_membership: Default::default(),
        }
    }
}

/// Binds one identified request to its mirror without persisting prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CodexUserMirrorIdentity {
    provider_turn_id: String,
    request_root_id: String,
    text_sha256: String,
}

impl TranscriptNormalizationState {
    /// Actual Mock log header identity, independent of producer mirror claims.
    pub(crate) fn mock_provider_session(&self) -> Option<&str> {
        self.mock_provider_session.as_deref()
    }

    /// Fit the saved state within its byte bound, evicting the oldest tool
    /// roots first. Roots are a bounded cache: shedding them costs only the
    /// attribution of very late tool context, while rejecting the state would
    /// stop capture without progress. Anything else that is too large still
    /// fails.
    pub(crate) fn fit_serialized_size(&mut self) -> Result<(), String> {
        loop {
            let size = serde_json::to_vec(self)
                .map_err(|error| {
                    format!("provider transcript state could not be measured: {error}")
                })?
                .len();
            if size <= MAX_NORMALIZATION_STATE_BYTES || self.tool_request_roots.is_empty() {
                break;
            }
            let mut excess = size - MAX_NORMALIZATION_STATE_BYTES;
            let mut oldest = self
                .tool_request_roots
                .iter()
                .map(|(tool_id, root)| {
                    (
                        root.observed_sequence,
                        tool_id.clone(),
                        serialized_tool_root_len(tool_id, root),
                    )
                })
                .collect::<Vec<_>>();
            oldest.sort();
            for (_, tool_id, len) in oldest {
                if excess == 0 {
                    break;
                }
                self.tool_request_roots.remove(&tool_id);
                excess = excess.saturating_sub(len);
            }
        }
        self.validate_serialized_size()
    }

    pub(crate) fn validate_serialized_size(&self) -> Result<(), String> {
        if serde_json::to_vec(self)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_NORMALIZATION_STATE_BYTES
        {
            return Err("provider transcript continuation-state byte limit exceeded".into());
        }
        Ok(())
    }
    pub(crate) fn next_sequence(&self) -> u64 {
        self.next_sequence
    }

    /// Keep source coordinates with deferred rows across a cursor commit.
    pub(crate) fn visit_pending_events(&mut self, visit: &mut impl FnMut(&mut AgentChatEvent)) {
        for event in &mut self.pending_events {
            visit(event);
        }
    }

    pub(crate) fn has_pending_events(&self) -> bool {
        !self.pending_events.is_empty()
    }

    pub(crate) fn pending_events(&self) -> &[AgentChatEvent] {
        &self.pending_events
    }

    pub(crate) fn pending_events_mut(&mut self) -> &mut [AgentChatEvent] {
        &mut self.pending_events
    }

    /// A native final answer ends the wait for preceding host context. Release
    /// it as system context without assigning a request or certifying a turn.
    /// Old continuations can also contain the start of another pending turn.
    pub(crate) fn release_pending_codex_finals(&mut self) -> Vec<AgentChatEvent> {
        let Some(last_final) = self.pending_events.iter().rposition(is_codex_final_answer) else {
            return Vec::new();
        };
        let end = self
            .pending_context_indices
            .iter()
            .copied()
            .find(|index| *index > last_final)
            .unwrap_or(self.pending_events.len())
            .min(self.pending_events.len());
        let mut released = self.pending_events.drain(..end).collect::<Vec<_>>();
        self.pending_context_indices.retain_mut(|index| {
            if *index < end {
                released[*index].role = Some(AgentChatRole::System);
                false
            } else {
                *index -= end;
                true
            }
        });
        for event in &mut released {
            if let Some(metadata) = event.metadata.as_object_mut() {
                metadata.remove(PROVIDER_RAW_LINE_METADATA_KEY);
            }
        }
        released
    }

    pub(crate) fn attach_pending_row_offsets(&mut self, row_offsets: &[u64], first_sequence: u64) {
        for event in &mut self.pending_events {
            if event.metadata[PROVIDER_LOG_ROW_OFFSET_METADATA_KEY].is_number() {
                continue;
            }
            if let Some(offset) = event
                .sequence
                .and_then(|sequence| sequence.checked_sub(first_sequence))
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| row_offsets.get(index))
            {
                event.metadata[PROVIDER_LOG_ROW_OFFSET_METADATA_KEY] = json!(offset);
            }
        }
    }
}

fn is_codex_final_answer(event: &AgentChatEvent) -> bool {
    event.provider == "codex"
        && event.kind == AgentChatEventKind::Message
        && event.role == Some(AgentChatRole::Assistant)
        && matches!(
            event.source.as_deref(),
            Some("response_item" | "event_msg" | "item.completed")
        )
        && event.metadata["provider_phase"] == "final_answer"
}

fn pending_codex_context_turn_id(state: &TranscriptNormalizationState) -> Option<String> {
    let mut turn_id: Option<String> = None;
    for index in &state.pending_context_indices {
        let context_turn_id = state
            .pending_events
            .get(*index)
            .and_then(|context| metadata_string(&context.metadata, "provider_turn_id"))?;
        if turn_id
            .as_deref()
            .is_some_and(|known_turn_id| known_turn_id != context_turn_id)
        {
            return None;
        }
        turn_id.get_or_insert(context_turn_id);
    }
    turn_id
}

fn release_codex_pending_events_before_turn_context(
    state: &mut TranscriptNormalizationState,
    next_turn_id: Option<&str>,
) -> Vec<AgentChatEvent> {
    let pending_context_indices = state
        .pending_context_indices
        .drain(..)
        .collect::<HashSet<_>>();
    let mut released = Vec::new();
    let mut retained = Vec::new();
    let mut retained_context_indices = Vec::new();

    for (index, mut event) in std::mem::take(&mut state.pending_events)
        .into_iter()
        .enumerate()
    {
        let is_context = pending_context_indices.contains(&index);
        let matches_next_turn = next_turn_id.is_some_and(|turn_id| {
            metadata_string(&event.metadata, "provider_turn_id").as_deref() == Some(turn_id)
        });
        if matches_next_turn {
            if is_context {
                retained_context_indices.push(retained.len());
            }
            retained.push(event);
        } else {
            if is_context {
                event.role = Some(AgentChatRole::System);
            }
            released.push(event);
        }
    }

    state.pending_events = retained;
    state.pending_context_indices = retained_context_indices;
    released
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ToolRequestRootState {
    request_root_id: Option<String>,
    is_skill: bool,
    /// Normalizer sequence of the tool call. The oldest roots are evicted
    /// first. Roots saved before this field existed read as 0 and are written
    /// back without it, so resuming an old state never grows it.
    #[serde(default, skip_serializing_if = "is_unsequenced")]
    observed_sequence: u64,
}

fn is_unsequenced(sequence: &u64) -> bool {
    *sequence == 0
}

fn serialized_tool_root_len(tool_id: &str, root: &ToolRequestRootState) -> usize {
    // Key, colon, value and separating comma in the serialized map.
    serde_json::to_string(tool_id).map_or(tool_id.len() + 2, |key| key.len())
        + serde_json::to_string(root).map_or(0, |value| value.len())
        + 2
}

/// Keep the most recently observed tool roots within the saved-state bound.
///
/// A long session makes far more tool calls than the bound, and a root is only
/// needed until the context it causes arrives. Failing instead would end
/// capture for the rest of the session. Context injected for an evicted call,
/// like one never observed, keeps its explicit tool reference and receives no
/// request root. Ordinary tool results do not depend on this cache.
fn evict_oldest_tool_roots(roots: &mut HashMap<String, ToolRequestRootState>) {
    while roots.len() > MAX_TOOL_REQUEST_ROOTS {
        let Some(oldest) = roots
            .iter()
            .min_by(|(left_id, left), (right_id, right)| {
                (left.observed_sequence, left_id).cmp(&(right.observed_sequence, right_id))
            })
            .map(|(tool_id, _)| tool_id.clone())
        else {
            return;
        };
        roots.remove(&oldest);
    }
}

pub fn normalize_chat_lines(
    session_id: &str,
    provider: &str,
    lines: impl IntoIterator<Item = impl AsRef<str>>,
) -> Vec<AgentChatEvent> {
    let mut state = TranscriptNormalizationState::default();
    normalize_chat_lines_with_state(session_id, provider, lines, &mut state, true, false)
        .expect("unbounded whole-input normalization cannot exhaust continuation state")
}

pub(crate) fn normalize_chat_lines_with_state(
    session_id: &str,
    provider: &str,
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    state: &mut TranscriptNormalizationState,
    flush_pending: bool,
    enforce_limits: bool,
) -> Result<Vec<AgentChatEvent>, String> {
    let normalized_provider = normalize_provider(provider);
    let batch_start_sequence = state.next_sequence;
    let uses_tool_request_roots = normalized_provider == "claude";
    if !uses_tool_request_roots {
        // Only Claude archive identity is derived from its exact provider
        // line. Compact legacy pending Codex state before the bounded-size
        // check so historical copies do not exhaust the continuation budget.
        for event in &mut state.pending_events {
            if let Some(metadata) = event.metadata.as_object_mut() {
                metadata.remove(PROVIDER_RAW_LINE_METADATA_KEY);
            }
        }
        // Older saved Codex/Pi/etc. states may contain roots from the former
        // provider-agnostic cache. Clear only that obsolete correlation data;
        // request, pending-event, sequence, and native-turn state remain live.
        state.tool_request_roots.clear();
    }
    let mut events: Vec<AgentChatEvent> = Vec::new();
    if normalized_provider == "codex" {
        events.extend(state.release_pending_codex_finals());
    }

    for line in lines {
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.saturating_add(1);
        let raw_line = line.as_ref();
        if normalized_provider == "mock" {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw_line) {
                if parsed.get("type").and_then(Value::as_str) == Some("init") {
                    state.mock_provider_session = parsed
                        .get("session_id")
                        .and_then(Value::as_str)
                        .filter(|session| {
                            !session.is_empty()
                                && session.len() <= 128
                                && session.bytes().all(|byte| byte.is_ascii_graphic())
                        })
                        .map(str::to_string);
                }
            }
        }
        let turn_record = matches!(normalized_provider.as_str(), "codex" | "claude")
            .then(|| serde_json::from_str::<Value>(raw_line).ok())
            .flatten();
        let codex_turn_context = if normalized_provider == "codex" {
            turn_record
                .as_ref()
                .filter(|value| value.get("type").and_then(Value::as_str) == Some("turn_context"))
        } else {
            None
        };
        let codex_turn_context_id = codex_turn_context.as_ref().and_then(|value| {
            let top_level = value.get("turn_id").and_then(value_to_string);
            let payload = value
                .get("payload")
                .and_then(|payload| payload.get("turn_id"))
                .and_then(value_to_string);
            match (top_level, payload) {
                (Some(top_level), Some(payload)) if top_level != payload => None,
                (Some(turn_id), _) | (_, Some(turn_id)) => Some(turn_id),
                (None, None) => None,
            }
        });
        if normalized_provider == "codex" && codex_turn_context.is_some() {
            let pending_context_turn_id = pending_codex_context_turn_id(state);
            let repeats_current_turn = codex_turn_context_id.as_deref().is_some_and(|turn_id| {
                state.codex_provider_turn_id.as_deref() == Some(turn_id)
                    || (state.codex_provider_turn_id.is_none()
                        && pending_context_turn_id.as_deref() == Some(turn_id))
            });
            if !repeats_current_turn {
                // Keep explicitly matching next-turn rows; the new turn
                // context may follow its host context in the provider log.
                events.extend(release_codex_pending_events_before_turn_context(
                    state,
                    codex_turn_context_id.as_deref(),
                ));
                state.request_root_id = None;
                state.codex_provider_turn_id = codex_turn_context_id.clone();
                state.codex_user_mirror_pending = codex_turn_context_id.is_some();
                state.codex_user_mirror_identity = None;
            } else if state.codex_provider_turn_id.is_none() {
                // Startup host context can precede its first turn_context.
                // Its explicit native turn ID is enough to establish this
                // binding without releasing the pending context.
                state.request_root_id = None;
                state.codex_provider_turn_id = codex_turn_context_id.clone();
                state.codex_user_mirror_pending = codex_turn_context_id.is_some();
                state.codex_user_mirror_identity = None;
            }
        }
        let Some(mut event) =
            normalize_chat_line(session_id, normalized_provider.as_str(), raw_line, sequence)
        else {
            if let Some(raw) = &turn_record {
                state
                    .turn_membership
                    .observe(&normalized_provider, raw, None);
            }
            continue;
        };
        if enforce_limits && normalized_provider == "claude" {
            set_metadata_string(
                &mut event.metadata,
                PROVIDER_RAW_LINE_METADATA_KEY,
                raw_line,
            );
        } else if let Some(metadata) = event.metadata.as_object_mut() {
            metadata.remove(PROVIDER_RAW_LINE_METADATA_KEY);
        }

        if normalized_provider == "gemini"
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::Assistant)
        {
            let key = format!(
                "{}\n{}",
                event.turn_id.as_deref().unwrap_or(""),
                event.text.as_deref().unwrap_or("")
            );
            if !state.seen_gemini_messages.insert(key) {
                continue;
            }
        }

        let input_origin = metadata_string(&event.metadata, "input_origin");
        let mut provider_turn_id = metadata_string(&event.metadata, "provider_turn_id");
        let mut inherited_provider_turn_id = false;
        if normalized_provider == "codex"
            && input_origin.as_deref() == Some("human_input")
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::User)
            && matches!(event.source.as_deref(), Some("response_item" | "event_msg"))
        {
            if let Some(text) = event.text.as_deref() {
                set_metadata_string(
                    &mut event.metadata,
                    "codex_user_text_sha256",
                    &codex_user_text_sha256(text),
                );
            }
        }
        if normalized_provider == "codex"
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::Assistant)
            && matches!(event.source.as_deref(), Some("response_item" | "event_msg"))
        {
            if let Some(text) = event.text.as_deref() {
                set_metadata_string(
                    &mut event.metadata,
                    "codex_assistant_text_sha256",
                    &codex_content_sha256(text),
                );
            }
        }
        if normalized_provider == "codex"
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::Assistant)
            && event.source.as_deref() == Some("event_msg")
            && event.turn_id.is_none()
            && matches!(
                metadata_string(&event.metadata, "raw_type").as_deref(),
                Some("agent_message" | "assistant_message")
            )
            && metadata_string(&event.metadata, "provider_turn_id").is_none()
        {
            // Codex's assistant event_msg is an identity-less mirror. Reuse
            // the active turn binding already established for its user input;
            // the archive projection still requires a matching final item.
            if let Some(current_turn_id) = state.codex_provider_turn_id.as_deref() {
                set_metadata_string(&mut event.metadata, "provider_turn_id", current_turn_id);
            }
        }
        let has_codex_user_mirror_identity = state.codex_user_mirror_identity.is_some();
        let codex_user_mirror_identity = state
            .codex_user_mirror_identity
            .as_ref()
            .filter(|identity| {
                normalized_provider == "codex"
                    && input_origin.as_deref() == Some("human_input")
                    && event.kind == AgentChatEventKind::Message
                    && event.role == Some(AgentChatRole::User)
                    && event.source.as_deref() == Some("event_msg")
                    && state.codex_user_mirror_pending
                    && provider_turn_id
                        .as_deref()
                        .is_none_or(|turn_id| turn_id == identity.provider_turn_id)
                    && event
                        .text
                        .as_deref()
                        .is_some_and(|text| codex_user_text_sha256(text) == identity.text_sha256)
            })
            .cloned();
        let is_bound_codex_user_mirror = codex_user_mirror_identity.is_some();
        let is_unbound_codex_event_msg_user = normalized_provider == "codex"
            && input_origin.as_deref() == Some("human_input")
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::User)
            && event.source.as_deref() == Some("event_msg")
            && !is_bound_codex_user_mirror
            && (has_codex_user_mirror_identity
                || (state.request_root_id.is_some() && state.pending_context_indices.is_empty()));
        if is_unbound_codex_event_msg_user {
            state.codex_user_mirror_identity = None;
            state.codex_user_mirror_pending = false;
        }
        if normalized_provider == "codex"
            && input_origin.as_deref() == Some("human_input")
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::User)
            && event.source.as_deref() == Some("event_msg")
            && provider_turn_id.is_none()
            && is_bound_codex_user_mirror
        {
            // Codex gives the two exact observations different roots: Wardian
            // owns the response_item root, while event_msg carries its native
            // message ID. Keep that native root as provenance and use the
            // uniquely bound Wardian request root for the canonical input.
            let current_turn_id = &codex_user_mirror_identity
                .as_ref()
                .expect("bound Codex mirror has an identity")
                .provider_turn_id;
            if let Some(mirror_root) = metadata_string(&event.metadata, "request_root_id") {
                event.metadata["provider_mirror_request_root_ids"] =
                    serde_json::json!([mirror_root]);
            }
            set_metadata_string(&mut event.metadata, "provider_turn_id", current_turn_id);
            provider_turn_id = Some(current_turn_id.clone());
            inherited_provider_turn_id = true;
        }
        if matches!(input_origin.as_deref(), Some("human_input" | "agent_input")) {
            let codex_user_mirror_root = codex_user_mirror_identity
                .as_ref()
                .map(|identity| identity.request_root_id.clone());
            let root_id = codex_user_mirror_root
                .or_else(|| metadata_string(&event.metadata, "request_root_id"))
                .or_else(|| event.turn_id.clone())
                .or_else(|| (normalized_provider == "codex").then(|| event.id.clone()));
            if let Some(root_id) = root_id.as_deref() {
                set_metadata_string(&mut event.metadata, "request_root_id", root_id);
                if !is_unbound_codex_event_msg_user {
                    state.request_root_id = Some(root_id.to_string());
                }
            }

            if normalized_provider == "codex" && !is_unbound_codex_event_msg_user {
                let pending_turn_id = pending_codex_context_turn_id(state);
                let active_provider_turn_id = provider_turn_id
                    .clone()
                    .or_else(|| state.codex_provider_turn_id.clone())
                    .or(pending_turn_id);
                if let Some(root_id) = root_id.as_ref() {
                    for index in state.pending_context_indices.drain(..) {
                        if let Some(context) = state.pending_events.get_mut(index) {
                            let same_provider_turn =
                                active_provider_turn_id.as_deref().is_some_and(|turn_id| {
                                    metadata_string(&context.metadata, "provider_turn_id")
                                        .as_deref()
                                        == Some(turn_id)
                                });
                            if same_provider_turn {
                                set_metadata_string(
                                    &mut context.metadata,
                                    "request_root_id",
                                    root_id,
                                );
                                if metadata_string(&context.metadata, "causal_ref").is_none() {
                                    set_metadata_string(
                                        &mut context.metadata,
                                        "causal_ref",
                                        &format!("request:{root_id}"),
                                    );
                                }
                            } else {
                                context.role = Some(AgentChatRole::System);
                            }
                        }
                    }
                }
                state.codex_provider_turn_id = active_provider_turn_id.clone();
                state.codex_user_mirror_pending = active_provider_turn_id.is_some()
                    && !inherited_provider_turn_id
                    && event.source.as_deref() != Some("event_msg");
                if event.source.as_deref() == Some("response_item")
                    && event.role == Some(AgentChatRole::User)
                    && event.metadata["input_origin"] == "human_input"
                {
                    state.codex_user_mirror_identity = active_provider_turn_id
                        .zip(root_id.clone())
                        .zip(event.text.as_deref())
                        .map(|((provider_turn_id, request_root_id), text)| {
                            CodexUserMirrorIdentity {
                                provider_turn_id,
                                request_root_id,
                                text_sha256: codex_user_text_sha256(text),
                            }
                        });
                } else {
                    state.codex_user_mirror_identity = None;
                }
                events.append(&mut state.pending_events);
            }
        }

        if normalized_provider == "codex"
            && event.kind == AgentChatEventKind::Message
            && event.role == Some(AgentChatRole::Assistant)
        {
            state.codex_user_mirror_pending = false;
            state.codex_user_mirror_identity = None;
        }

        if uses_tool_request_roots && event.kind == AgentChatEventKind::ToolCall {
            if let Some(tool_id) = event.turn_id.clone() {
                let is_skill = metadata_string(&event.metadata, "tool_name")
                    .or_else(|| event.title.clone())
                    .is_some_and(|tool| tool.eq_ignore_ascii_case("skill"));
                state.tool_request_roots.insert(
                    tool_id,
                    ToolRequestRootState {
                        request_root_id: state.request_root_id.clone(),
                        is_skill,
                        observed_sequence: sequence,
                    },
                );
                evict_oldest_tool_roots(&mut state.tool_request_roots);
            }
        }

        if input_origin.as_deref() == Some("context_injection") {
            // Context caused by a tool whose call is no longer cached (evicted,
            // or never observed) keeps its explicit tool reference but is not
            // attributed to whichever request happens to be current.
            let mut tool_root_unknown = false;
            if uses_tool_request_roots {
                if let Some(causal_ref) = metadata_string(&event.metadata, "causal_ref") {
                    if let Some(tool_id) = causal_ref.strip_prefix("provider:tool_use:") {
                        tool_root_unknown = !state.tool_request_roots.contains_key(tool_id);
                        if let Some(tool_root) = state.tool_request_roots.get(tool_id).cloned() {
                            if let Some(root_id) = tool_root.request_root_id {
                                set_metadata_string(
                                    &mut event.metadata,
                                    "request_root_id",
                                    &root_id,
                                );
                                state.request_root_id = Some(root_id);
                            }
                            if tool_root.is_skill {
                                set_metadata_string(&mut event.metadata, "input_purpose", "skill");
                            }
                        }
                    }
                }
            }
            let provider_turn_matches = if normalized_provider == "codex" {
                match metadata_string(&event.metadata, "provider_turn_id") {
                    Some(context_turn) => {
                        state.codex_provider_turn_id.as_deref() == Some(context_turn.as_str())
                    }
                    None => true,
                }
            } else {
                true
            };
            if metadata_string(&event.metadata, "request_root_id").is_none()
                && provider_turn_matches
                && !tool_root_unknown
            {
                if let Some(root_id) = state.request_root_id.as_deref() {
                    set_metadata_string(&mut event.metadata, "request_root_id", root_id);
                }
            }
            if metadata_string(&event.metadata, "causal_ref").is_none()
                && metadata_string(&event.metadata, "request_root_id").is_some()
            {
                if let Some(root_id) = state.request_root_id.as_deref() {
                    set_metadata_string(
                        &mut event.metadata,
                        "causal_ref",
                        &format!("request:{root_id}"),
                    );
                }
            }
        }

        if let Some(raw) = &turn_record {
            state
                .turn_membership
                .observe(&normalized_provider, raw, Some(&mut event));
        }
        let pending_context = normalized_provider == "codex"
            && input_origin.as_deref() == Some("context_injection")
            && metadata_string(&event.metadata, "request_root_id").is_none()
            && metadata_string(&event.metadata, "provider_turn_id").is_some();
        if pending_context || !state.pending_events.is_empty() {
            let event_index = state.pending_events.len();
            state.pending_events.push(event);
            if pending_context {
                state.pending_context_indices.push(event_index);
            }
            if state
                .pending_events
                .last()
                .is_some_and(is_codex_final_answer)
            {
                events.extend(state.release_pending_codex_finals());
            }
        } else {
            events.push(event);
        }

        if enforce_limits {
            if state.pending_events.len() > MAX_PENDING_NORMALIZED_EVENTS {
                return Err("provider transcript pending-event limit exceeded".to_string());
            }
            if state.seen_gemini_messages.len() > MAX_SEEN_GEMINI_MESSAGES {
                return Err("provider transcript Gemini dedupe limit exceeded".to_string());
            }
        }
    }

    if flush_pending {
        events.append(&mut state.pending_events);
        state.pending_context_indices.clear();
    }
    if enforce_limits && normalized_provider == "codex" {
        for event in &mut state.pending_events {
            let has_source_coordinates = metadata_string(&event.metadata, "chat_source_ref")
                .is_some_and(|source_ref| !source_ref.is_empty())
                && event.metadata["chat_source_start"]
                    .as_u64()
                    .zip(event.metadata["chat_source_end"].as_u64())
                    .is_some_and(|(start, end)| start < end)
                && metadata_string(&event.metadata, "chat_source_epoch")
                    .is_some_and(|epoch| !epoch.is_empty());
            // New rows can be bound by this acquisition batch. Older rows need
            // their original native coordinates before discarding raw evidence.
            if event
                .sequence
                .is_some_and(|sequence| sequence >= batch_start_sequence)
                || has_source_coordinates
            {
                if let Some(metadata) = event.metadata.as_object_mut() {
                    metadata.remove(PROVIDER_RAW_LINE_METADATA_KEY);
                }
            }
        }
    }
    if enforce_limits {
        state.fit_serialized_size()?;
    }
    Ok(events)
}

pub fn normalize_chat_line(
    session_id: &str,
    provider: &str,
    raw_line: &str,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let provider = normalize_provider(provider);
    let raw_line = raw_line.trim();
    if raw_line.is_empty() {
        return None;
    }

    let parsed = match serde_json::from_str::<Value>(raw_line) {
        Ok(parsed) => parsed,
        Err(_) => return fallback_terminal_event(session_id, &provider, raw_line, sequence),
    };

    let mut event = match provider.as_str() {
        "codex" => normalize_codex(session_id, &provider, &parsed, sequence),
        "claude" => normalize_claude(session_id, &provider, &parsed, sequence),
        "gemini" => normalize_gemini(session_id, &provider, &parsed, sequence),
        "antigravity" => normalize_antigravity(session_id, &provider, &parsed, sequence),
        "opencode" => normalize_opencode(session_id, &provider, &parsed, sequence),
        "pi" => normalize_pi(session_id, &provider, &parsed, sequence),
        "mock" => normalize_mock(session_id, &provider, &parsed, sequence),
        _ => normalize_fallback_json(session_id, &provider, &parsed, raw_line, sequence),
    }?;
    if let Some(provider_event_id) = provider_log_event_id(&provider, &parsed) {
        event.metadata[PROVIDER_EVENT_ID_METADATA_KEY] = json!(provider_event_id);
    }
    Some(event)
}

/// Returns identifiers tied to one provider log record. Turn and request IDs
/// are intentionally excluded because they can identify several records.
fn provider_log_event_id(provider: &str, parsed: &Value) -> Option<String> {
    let value = match provider {
        "pi" => super::pi::provenance::message_entry_id(parsed),
        "claude" => parsed.get("uuid").and_then(value_to_string).or_else(|| {
            (str_field(parsed, "type") == Some("assistant"))
                .then(|| {
                    content_array(parsed.get("message").unwrap_or(parsed))?
                        .iter()
                        .find(|item| str_field(item, "type") == Some("tool_use"))
                        .and_then(|item| str_field(item, "id"))
                        .map(str::to_string)
                })
                .flatten()
        }),
        _ => None,
    }?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Exact pre-envelope-ID Pi message identity input. Keep the original nested
/// field precedence rather than guessing whether a modern envelope ID was new.
pub(crate) fn pi_original_legacy_turn_id(row: &Value) -> Option<String> {
    row.get("message").and_then(turn_id_from)
}

fn normalize_pi(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    match msg_type {
        "session" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Idle,
            msg_type,
            parsed,
        )),
        "agent_start" | "turn_start" | "message_start" | "message_update" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Processing,
            msg_type,
            parsed,
        )),
        "agent_end" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Succeeded,
            msg_type,
            parsed,
        )),
        "message" | "message_end" => {
            let message = parsed.get("message")?;
            match str_field(message, "role")? {
                "user" => message_event(
                    session_id,
                    provider,
                    sequence,
                    AgentChatRole::User,
                    text_from_value(message)?,
                    msg_type.into(),
                    super::pi::provenance::message_entry_id(parsed)
                        .or_else(|| turn_id_from(message)),
                    "message",
                ),
                "assistant" => {
                    if let Some(text) = text_from_value(message) {
                        return message_event(
                            session_id,
                            provider,
                            sequence,
                            AgentChatRole::Assistant,
                            text,
                            msg_type.into(),
                            super::pi::provenance::message_entry_id(parsed)
                                .or_else(|| turn_id_from(message)),
                            "message",
                        );
                    }
                    let tool = content_array(message)?
                        .iter()
                        .find(|block| str_field(block, "type") == Some("toolCall"))?;
                    let tool_name = str_field(tool, "name").unwrap_or("tool");
                    let input = tool.get("arguments").or_else(|| tool.get("input"));
                    let mut event = tool_call_event(
                        session_id,
                        provider,
                        sequence,
                        msg_type.into(),
                        first_string(&[tool.get("id"), message.get("id")]),
                        (tool_name == "bash")
                            .then(|| input.and_then(tool_input_command))
                            .flatten()
                            .map(str::to_string),
                        None,
                        tool_name,
                        AgentChatStatus::Running,
                    );
                    attach_tool_input_metadata(&mut event, tool_name, input);
                    Some(event)
                }
                "toolResult" | "bashExecution" => Some(event(
                    session_id,
                    provider,
                    sequence,
                    AgentChatEventKind::ToolResult,
                    EventFields {
                        role: Some(AgentChatRole::Tool),
                        text: text_from_value(message),
                        title: str_field(message, "toolName")
                            .or_else(|| str_field(message, "name"))
                            .map(str::to_string),
                        status: Some(
                            if message.get("isError").and_then(Value::as_bool) == Some(true) {
                                AgentChatStatus::Failed
                            } else {
                                AgentChatStatus::Succeeded
                            },
                        ),
                        turn_id: first_string(&[message.get("toolCallId"), message.get("id")]),
                        source: Some(msg_type.into()),
                        metadata: json!({"raw_type": "toolResult"}),
                        ..Default::default()
                    },
                )),
                _ => None,
            }
        }
        "tool_execution_start" => {
            let tool_name = str_field(parsed, "toolName").unwrap_or("tool");
            let input = parsed.get("args").or_else(|| parsed.get("input"));
            let mut event = tool_call_event(
                session_id,
                provider,
                sequence,
                msg_type.into(),
                first_string(&[parsed.get("toolCallId"), parsed.get("id")]),
                input.and_then(tool_input_command).map(str::to_string),
                None,
                tool_name,
                AgentChatStatus::Running,
            );
            attach_tool_input_metadata(&mut event, tool_name, input);
            Some(event)
        }
        "tool_execution_end" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::ToolResult,
            EventFields {
                role: Some(AgentChatRole::Tool),
                text: text_from_value(parsed),
                title: str_field(parsed, "toolName").map(str::to_string),
                status: Some(
                    if parsed.get("isError").and_then(Value::as_bool) == Some(true) {
                        AgentChatStatus::Failed
                    } else {
                        AgentChatStatus::Succeeded
                    },
                ),
                turn_id: first_string(&[parsed.get("toolCallId"), parsed.get("id")]),
                source: Some(msg_type.into()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        _ => None,
    }
}

pub fn visible_chat_text(role: &AgentChatRole, text: &str) -> Option<String> {
    visible_chat_text_impl(role, text, false)
}

fn visible_chat_text_impl(
    role: &AgentChatRole,
    text: &str,
    extract_user_request_from_original_text: bool,
) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut visible = trimmed.to_string();
    visible = remove_tag_block(&visible, "environment_context");
    visible = remove_tag_block(&visible, "ADDITIONAL_METADATA");
    visible = remove_tag_block(&visible, "USER_SETTINGS_CHANGE");
    visible = remove_tag_block(&visible, "subagent_notification");

    // Codex appends this internal provenance block to completed assistant
    // responses. Its lightweight `agent_message` event contains the same
    // visible response without the block, so retaining it would both expose
    // implementation metadata and prevent the two records from deduplicating.
    if *role == AgentChatRole::Assistant {
        visible = remove_tag_block(&visible, "oai-mem-citation");
    }

    if *role == AgentChatRole::User {
        let user_request_source = if extract_user_request_from_original_text {
            trimmed
        } else {
            visible.as_str()
        };
        if let Some(user_request) = extract_tag_block(user_request_source, "USER_REQUEST") {
            visible = user_request;
        }
        // Codex records an image or file prompt twice: once as a provider
        // response item with this inline transport marker and once as the
        // canonical event_msg/user_message. Remove the marker before the
        // shared merge boundary compares the two visible prompts.
        visible = remove_attachment_transport_markers(&visible);
        visible = visible
            .lines()
            .filter(|line| !is_internal_wardian_probe_line(line))
            .collect::<Vec<_>>()
            .join("\n");
    }

    let visible = visible.trim();
    if visible.is_empty() {
        return None;
    }

    Some(visible.to_string())
}

/// Applies provider-specific transport cleanup before common visible-text
/// normalization. The provider argument keeps transport markers scoped to the
/// adapter that emits them.
pub fn visible_chat_text_for_provider(
    provider: &str,
    role: &AgentChatRole,
    text: &str,
) -> Option<String> {
    let text = if provider.eq_ignore_ascii_case("claude") && *role == AgentChatRole::User {
        remove_wardian_delivery_envelope(text)
    } else {
        text.to_string()
    };
    visible_chat_text(role, &text)
}

/// Returns the visible text produced by the pre-provider-normalization
/// algorithm when cleanup changed a Claude user message. Callers use this only
/// to recognize event IDs written by older versions of the provider-log loader.
pub fn legacy_visible_chat_text_for_provider(
    provider: &str,
    role: &AgentChatRole,
    text: &str,
) -> Option<String> {
    if !provider.eq_ignore_ascii_case("claude") || *role != AgentChatRole::User {
        return None;
    }
    let cleaned = remove_wardian_delivery_envelope(text);
    (cleaned != text)
        .then(|| visible_chat_text_impl(role, text, true))
        .flatten()
}

fn remove_wardian_delivery_envelope(text: &str) -> String {
    let Some((header, body)) = text.split_once('\n') else {
        return text.to_string();
    };
    let Some(header_fields) = header.strip_prefix("[Wardian ") else {
        return text.to_string();
    };
    let Some(close_bracket) = header_fields.find(']') else {
        return text.to_string();
    };

    let required_fields = &header_fields[..close_bracket];
    let optional_fields = header_fields[close_bracket + 1..].trim();
    let mut fields = required_fields.split_whitespace();
    let required_keys = ["message_id", "interaction_id", "generation", "target"];
    let has_required_fields = required_keys.iter().all(|expected_key| {
        let Some(field) = fields.next() else {
            return false;
        };
        let Some((key, value)) = field.split_once('=') else {
            return false;
        };
        key == *expected_key && !value.is_empty()
    }) && fields.next().is_none();
    if !has_required_fields {
        return text.to_string();
    }

    let has_invalid_optional_field = optional_fields.split_whitespace().any(|field| {
        let Some((key, value)) = field.split_once('=') else {
            return true;
        };
        !matches!(key, "sender" | "reply_to" | "deadline") || value.is_empty()
    });
    if has_invalid_optional_field {
        return text.to_string();
    }

    body.to_string()
}

fn remove_attachment_transport_markers(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut remainder = text;

    loop {
        let Some(start) = ["<image ", "<file "]
            .into_iter()
            .filter_map(|tag| remainder.find(tag))
            .min()
        else {
            output.push_str(remainder);
            break;
        };

        output.push_str(&remainder[..start]);
        let Some(end_offset) = remainder[start..].find('>') else {
            output.push_str(&remainder[start..]);
            break;
        };
        let end = start + end_offset + 1;
        let marker = &remainder[start..end];
        let marker_lower = marker.to_ascii_lowercase();
        if !marker_lower.contains(" name=") || !marker_lower.contains(" path=") {
            output.push_str(marker);
        }
        remainder = remainder[end..].trim_start_matches([' ', '\t']);
    }

    output
}

fn is_internal_wardian_probe_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("WARDIAN_") && trimmed.ends_with("_PROBE")
}

fn normalize_codex(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    let mut event = match msg_type {
        "thread.started" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Status,
            EventFields {
                status: Some(AgentChatStatus::Idle),
                turn_id: str_field(parsed, "thread_id").map(str::to_string),
                source: Some(msg_type.to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        "turn.started" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Processing,
            msg_type,
            parsed,
        )),
        "turn.completed" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Succeeded,
            msg_type,
            parsed,
        )),
        "event_msg" => normalize_codex_payload(session_id, provider, parsed, "payload", sequence),
        "response_item" => {
            normalize_codex_payload(session_id, provider, parsed, "payload", sequence)
        }
        "item.completed" => normalize_codex_payload(session_id, provider, parsed, "item", sequence),
        _ => None,
    }?;
    if event.kind == AgentChatEventKind::Message {
        let payload = parsed.get(if msg_type == "item.completed" {
            "item"
        } else {
            "payload"
        });
        let explicit = [
            parsed.get("turn_id"),
            payload.and_then(|p| p.get("turn_id")),
            payload
                .and_then(|p| p.get("internal_chat_message_metadata_passthrough"))
                .and_then(|p| p.get("turn_id")),
        ];
        let mut binding = None;
        for value in explicit.into_iter().flatten() {
            let candidate = value_to_string(value);
            if candidate.is_none()
                || binding
                    .as_ref()
                    .is_some_and(|known| Some(known) != candidate.as_ref())
            {
                event.metadata["codex_display_turn_conflict"] = json!(true);
                break;
            }
            binding = candidate;
        }
        if event.metadata["codex_display_turn_conflict"] != true {
            if let Some(binding) = binding {
                set_metadata_string(&mut event.metadata, "provider_turn_id", &binding);
            }
        }
    }
    Some(event)
}

fn normalize_codex_payload(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    payload_key: &str,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let payload = parsed.get(payload_key)?;
    let payload_type = str_field(payload, "type")?;
    let source = str_field(parsed, "type").unwrap_or(payload_key).to_string();
    let turn_id = first_string(&[
        parsed.get("turn_id"),
        payload.get("turn_id"),
        payload.get("call_id"),
        payload.get("id"),
    ]);

    match payload_type {
        "user_message" => message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::User,
            text_from_value(payload)?,
            source,
            turn_id,
            payload_type,
        ),
        "agent_message" | "assistant_message" => {
            let mut event = message_event(
                session_id,
                provider,
                sequence,
                AgentChatRole::Assistant,
                text_from_value(payload)?,
                source,
                turn_id,
                payload_type,
            )?;
            if let Some(provider_turn_id) = codex_provider_turn_id(payload) {
                set_metadata_string(&mut event.metadata, "provider_turn_id", &provider_turn_id);
            }
            if let Some(phase) = str_field(payload, "phase") {
                set_metadata_string(&mut event.metadata, "provider_phase", phase);
            }
            Some(event)
        }
        "message" => {
            let role = role_from_str(str_field(payload, "role")?)?;
            if codex_response_item_user_context(payload, &source, &role) {
                let mut metadata = json!({
                    "raw_type": payload_type,
                    "input_origin": "context_injection",
                    "input_purpose": "context",
                    "context_observation": "provider_native",
                });
                if let Some(turn_id) = turn_id.as_deref() {
                    set_metadata_string(
                        &mut metadata,
                        "causal_ref",
                        &format!("provider:message:{turn_id}"),
                    );
                }
                if let Some(provider_turn_id) = codex_provider_turn_id(payload) {
                    set_metadata_string(&mut metadata, "provider_turn_id", &provider_turn_id);
                }
                return message_event_with_metadata(
                    session_id,
                    provider,
                    sequence,
                    role,
                    text_from_value(payload)?,
                    source,
                    turn_id,
                    metadata,
                );
            }
            let preserve_provider_turn_id =
                matches!(source.as_str(), "response_item" | "item.completed")
                    && matches!(role, AgentChatRole::User | AgentChatRole::Assistant);
            let is_assistant_response_item =
                matches!(source.as_str(), "response_item" | "item.completed")
                    && role == AgentChatRole::Assistant;
            let mut event = message_event(
                session_id,
                provider,
                sequence,
                role,
                text_from_value(payload)?,
                source,
                turn_id,
                payload_type,
            )?;
            if preserve_provider_turn_id {
                if let Some(provider_turn_id) = codex_provider_turn_id(payload) {
                    set_metadata_string(&mut event.metadata, "provider_turn_id", &provider_turn_id);
                }
            }
            if is_assistant_response_item {
                if let Some(phase) = str_field(payload, "phase") {
                    set_metadata_string(&mut event.metadata, "provider_phase", phase);
                }
            }
            Some(event)
        }
        "task_started" | "exec_command_begin" | "exec_command_start" => Some(tool_call_event(
            session_id,
            provider,
            sequence,
            source,
            turn_id,
            str_field(payload, "command").map(str::to_string),
            None,
            payload_type,
            AgentChatStatus::Running,
        )),
        "exec_approval_request" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Approval,
            EventFields {
                text: text_from_value(payload)
                    .or_else(|| str_field(payload, "command").map(str::to_string)),
                title: Some("Approval required".to_string()),
                status: Some(AgentChatStatus::ActionRequired),
                turn_id,
                source: Some(source),
                command: str_field(payload, "command").map(str::to_string),
                metadata: json!({"raw_type": payload_type}),
                ..Default::default()
            },
        )),
        "task_complete" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Succeeded,
            payload_type,
            payload,
        )),
        "function_call" | "custom_tool_call" => {
            let arguments = codex_tool_call_input(payload);
            let tool_name = str_field(payload, "name").unwrap_or(payload_type);
            let raw_input_text = codex_tool_call_raw_input_text(payload);
            let command = arguments
                .as_ref()
                .and_then(tool_input_command)
                .map(str::to_string);
            let needs_approval = arguments.as_ref().is_some_and(|value| {
                str_field(value, "sandbox_permissions") == Some("require_escalated")
            });
            let text = arguments
                .as_ref()
                .and_then(|value| str_field(value, "justification").map(str::to_string));
            let mut metadata = json!({"raw_type": payload_type, "tool_name": tool_name});
            if let Some(input_text) = raw_input_text {
                metadata["tool_input_text"] = json!(input_text);
            }
            let mut tool_event = event(
                session_id,
                provider,
                sequence,
                AgentChatEventKind::ToolCall,
                EventFields {
                    text,
                    title: Some(tool_name.to_string()),
                    status: Some(if needs_approval {
                        AgentChatStatus::ActionRequired
                    } else {
                        AgentChatStatus::Running
                    }),
                    turn_id,
                    source: Some(source),
                    command: command.clone(),
                    language: command.as_ref().map(|_| "shell".to_string()),
                    metadata,
                    ..Default::default()
                },
            );
            attach_tool_input_metadata(&mut tool_event, tool_name, arguments.as_ref());
            Some(tool_event)
        }
        "function_call_output" | "custom_tool_call_output" => {
            let raw_text = text_from_value(payload);
            let subagent_summary = raw_text.as_deref().and_then(subagent_completion_summary);
            Some(event(
                session_id,
                provider,
                sequence,
                AgentChatEventKind::ToolResult,
                EventFields {
                    role: Some(AgentChatRole::Tool),
                    text: subagent_summary.clone().or(raw_text),
                    title: subagent_summary
                        .as_ref()
                        .map(|_| "Subagent completed".to_string()),
                    status: Some(AgentChatStatus::Succeeded),
                    turn_id,
                    source: Some(source),
                    metadata: json!({"raw_type": payload_type}),
                    ..Default::default()
                },
            ))
        }
        _ => None,
    }
}

fn normalize_claude(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    match msg_type {
        "system" => normalize_claude_system(session_id, provider, parsed, sequence),
        "user" => match classify_claude_user_event(parsed) {
            ClaudeUserEventKind::RealQuery => {
                let message = parsed.get("message").unwrap_or(parsed);
                let mut event = message_event(
                    session_id,
                    provider,
                    sequence,
                    AgentChatRole::User,
                    text_from_value(message)?,
                    "stream_json".to_string(),
                    turn_id_from(message).or_else(|| turn_id_from(parsed)),
                    msg_type,
                )?;
                if let Some(causal_ref) = claude_provider_causal_ref(parsed) {
                    set_metadata_string(&mut event.metadata, "causal_ref", &causal_ref);
                }
                set_metadata_string(
                    &mut event.metadata,
                    "context_observation",
                    "provider_native",
                );
                Some(event)
            }
            ClaudeUserEventKind::ContextInjection => {
                let message = parsed.get("message").unwrap_or(parsed);
                let mut metadata = json!({
                    "raw_type": msg_type,
                    "input_origin": "context_injection",
                    "input_purpose": claude_context_purpose(parsed),
                    "context_observation": "provider_native",
                });
                if let Some(causal_ref) = claude_provider_causal_ref(parsed) {
                    set_metadata_string(&mut metadata, "causal_ref", &causal_ref);
                }
                message_event_with_metadata(
                    session_id,
                    provider,
                    sequence,
                    // Claude labels native context as a `user` message in
                    // stream-json, but it is provider-supplied context, not
                    // an operator prompt. Keep the provenance in metadata
                    // and use the system role so consumers do not split the
                    // transcript into a false turn.
                    AgentChatRole::System,
                    text_from_value(message)?,
                    "stream_json".to_string(),
                    turn_id_from(message).or_else(|| turn_id_from(parsed)),
                    metadata,
                )
            }
            ClaudeUserEventKind::ProviderInternal => {
                let message = parsed.get("message").unwrap_or(parsed);
                let mut metadata = json!({
                    "raw_type": msg_type,
                    "input_origin": "provider_internal",
                    "input_purpose": "internal",
                    "context_observation": "provider_native",
                });
                if let Some(causal_ref) = claude_provider_causal_ref(parsed) {
                    set_metadata_string(&mut metadata, "causal_ref", &causal_ref);
                }
                message_event_with_metadata(
                    session_id,
                    provider,
                    sequence,
                    // Interruption markers and other provider-internal
                    // messages must not participate in user-prompt matching
                    // or turn-boundary detection.
                    AgentChatRole::System,
                    text_from_value(message)?,
                    "stream_json".to_string(),
                    turn_id_from(message).or_else(|| turn_id_from(parsed)),
                    metadata,
                )
            }
            ClaudeUserEventKind::ToolResult => {
                let item = content_array(parsed.get("message").unwrap_or(parsed))?
                    .iter()
                    .find(|item| str_field(item, "type") == Some("tool_result"))?;
                Some(event(
                    session_id,
                    provider,
                    sequence,
                    AgentChatEventKind::ToolResult,
                    EventFields {
                        role: Some(AgentChatRole::Tool),
                        text: text_from_value(item),
                        status: Some(AgentChatStatus::Succeeded),
                        turn_id: str_field(item, "tool_use_id").map(str::to_string),
                        source: Some("stream_json".to_string()),
                        metadata: json!({"raw_type": "tool_result"}),
                        ..Default::default()
                    },
                ))
            }
            ClaudeUserEventKind::LocalCommand | ClaudeUserEventKind::Ignored => None,
        },
        "assistant" => normalize_claude_assistant(session_id, provider, parsed, sequence),
        "message_stream" | "progress" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Processing,
            msg_type,
            parsed,
        )),
        "result" => {
            let status = match str_field(parsed, "subtype").or_else(|| str_field(parsed, "status"))
            {
                Some("error") | Some("failed") => AgentChatStatus::Failed,
                Some("cancelled") | Some("canceled") => AgentChatStatus::Cancelled,
                _ => AgentChatStatus::Succeeded,
            };
            Some(event(
                session_id,
                provider,
                sequence,
                AgentChatEventKind::Status,
                EventFields {
                    text: text_from_value(parsed),
                    status: Some(status),
                    turn_id: turn_id_from(parsed),
                    source: Some("stream_json".to_string()),
                    metadata: json!({"raw_type": msg_type}),
                    ..Default::default()
                },
            ))
        }
        _ => None,
    }
}

fn normalize_claude_system(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    match str_field(parsed, "subtype")? {
        "init" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Status,
            EventFields {
                title: Some("Initialized".to_string()),
                status: Some(AgentChatStatus::Idle),
                turn_id: turn_id_from(parsed),
                source: Some("stream_json".to_string()),
                created_at: str_field(parsed, "timestamp").map(str::to_string),
                metadata: json!({"raw_type": "system", "subtype": "init"}),
                ..Default::default()
            },
        )),
        "permission_request" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Approval,
            EventFields {
                text: text_from_value(parsed),
                title: str_field(parsed, "tool_name")
                    .map(str::to_string)
                    .or_else(|| Some("Tool approval required".to_string())),
                status: Some(AgentChatStatus::ActionRequired),
                turn_id: turn_id_from(parsed),
                source: Some("stream_json".to_string()),
                command: str_field(parsed, "command").map(str::to_string),
                metadata: json!({"raw_type": "system", "subtype": "permission_request"}),
                ..Default::default()
            },
        )),
        "turn_duration" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Succeeded,
            "turn_duration",
            parsed,
        )),
        _ => None,
    }
}

fn normalize_claude_assistant(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let message = parsed.get("message").unwrap_or(parsed);
    if let Some(tool_use) = content_array(message).and_then(|items| {
        items
            .iter()
            .find(|item| str_field(item, "type") == Some("tool_use"))
    }) {
        let tool_name = str_field(tool_use, "name").unwrap_or("tool_use");
        let command = tool_use
            .get("input")
            .and_then(|input| str_field(input, "command").map(str::to_string));
        let mut event = tool_call_event(
            session_id,
            provider,
            sequence,
            "stream_json".to_string(),
            str_field(tool_use, "id")
                .map(str::to_string)
                .or_else(|| turn_id_from(message)),
            command,
            text_from_value(tool_use),
            tool_name,
            AgentChatStatus::Running,
        );
        event.metadata["tool_name"] = json!(tool_name);
        if let Some(input) = tool_use.get("input") {
            event.metadata["tool_input"] = input.clone();
            if let Some(file_path) = str_field(input, "file_path") {
                event.metadata["file_path"] = json!(file_path);
                if claude_tool_reads_file(tool_name) {
                    event.metadata["files_read"] = json!([file_path]);
                } else if claude_tool_writes_file(tool_name) {
                    event.metadata["files_written"] = json!([file_path]);
                }
            }
        }
        return Some(event);
    }

    if let Some(text) = text_from_value(message) {
        return message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::Assistant,
            text,
            "stream_json".to_string(),
            turn_id_from(message).or_else(|| turn_id_from(parsed)),
            "assistant",
        );
    }

    match str_field(message, "stop_reason") {
        Some("end_turn") | Some("stop_sequence") => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Succeeded,
            "assistant",
            message,
        )),
        Some("tool_use") => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Processing,
            "assistant",
            message,
        )),
        _ => None,
    }
}

fn claude_tool_reads_file(tool_name: &str) -> bool {
    tool_name.eq_ignore_ascii_case("Read")
}

fn claude_tool_writes_file(tool_name: &str) -> bool {
    matches!(
        tool_name.to_ascii_lowercase().as_str(),
        "edit" | "write" | "multiedit" | "notebookedit"
    )
}

fn normalize_gemini(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type").or_else(|| str_field(parsed, "role"))?;
    match msg_type {
        "init" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Status,
            EventFields {
                title: Some("Initialized".to_string()),
                status: Some(AgentChatStatus::Idle),
                turn_id: turn_id_from(parsed),
                source: Some("gemini_log".to_string()),
                created_at: str_field(parsed, "timestamp").map(str::to_string),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        "user" => message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::User,
            text_from_value(parsed)?,
            "gemini_log".to_string(),
            turn_id_from(parsed),
            msg_type,
        ),
        "message" => {
            let role = role_from_str(str_field(parsed, "role")?)?;
            if role == AgentChatRole::User {
                return message_event(
                    session_id,
                    provider,
                    sequence,
                    role,
                    text_from_value(parsed)?,
                    "gemini_log".to_string(),
                    turn_id_from(parsed),
                    msg_type,
                );
            }
            if !gemini_completed_message(parsed) {
                return None;
            }
            message_event(
                session_id,
                provider,
                sequence,
                role,
                text_from_value(parsed)?,
                "gemini_log".to_string(),
                turn_id_from(parsed),
                msg_type,
            )
        }
        "gemini" | "model" | "assistant" => {
            if !gemini_completed_message(parsed) {
                return None;
            }
            message_event(
                session_id,
                provider,
                sequence,
                AgentChatRole::Assistant,
                text_from_value(parsed)?,
                "gemini_log".to_string(),
                turn_id_from(parsed),
                msg_type,
            )
        }
        "tool_use" => {
            let tool_name = str_field(parsed, "tool_name").unwrap_or("tool_use");
            let mut tool = tool_call_event(
                session_id,
                provider,
                sequence,
                "gemini_log".to_string(),
                turn_id_from(parsed),
                str_field(parsed, "command").map(str::to_string),
                text_from_value(parsed),
                tool_name,
                AgentChatStatus::ActionRequired,
            );
            attach_tool_input_metadata(
                &mut tool,
                tool_name,
                parsed.get("args").or_else(|| parsed.get("input")),
            );
            Some(tool)
        }
        "tool_result" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::ToolResult,
            EventFields {
                role: Some(AgentChatRole::Tool),
                text: text_from_value(parsed),
                status: Some(
                    status_from_str(str_field(parsed, "status"))
                        .unwrap_or(AgentChatStatus::Succeeded),
                ),
                turn_id: turn_id_from(parsed),
                source: Some("gemini_log".to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        "result" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Status,
            EventFields {
                text: text_from_value(parsed),
                status: Some(
                    status_from_str(str_field(parsed, "status"))
                        .unwrap_or(AgentChatStatus::Unknown),
                ),
                turn_id: turn_id_from(parsed),
                source: Some("gemini_log".to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        _ => None,
    }
}

pub(super) fn normalize_antigravity(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    match msg_type {
        "USER_INPUT" => message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::User,
            text_from_value(parsed)?,
            "transcript".to_string(),
            step_index(parsed),
            msg_type,
        ),
        "PLANNER_RESPONSE" => {
            if str_field(parsed, "source") != Some("MODEL") {
                return None;
            }
            if let Some(tool_call) =
                antigravity_tool_call_event(session_id, provider, parsed, sequence)
            {
                return Some(tool_call);
            }
            if str_field(parsed, "status") != Some("DONE") {
                return Some(status_event(
                    session_id,
                    provider,
                    sequence,
                    AgentChatStatus::Processing,
                    msg_type,
                    parsed,
                ));
            }
            message_event(
                session_id,
                provider,
                sequence,
                AgentChatRole::Assistant,
                text_from_value(parsed)?,
                "transcript".to_string(),
                step_index(parsed),
                msg_type,
            )
        }
        "ASK_QUESTION" | "CODE_ACTION" | "GENERIC" | "GREP_SEARCH" | "LIST_DIRECTORY"
        | "READ_URL_CONTENT" | "RUN_COMMAND" | "SEARCH_WEB" | "VIEW_FILE" => {
            antigravity_tool_result_event(session_id, provider, parsed, sequence, msg_type)
        }
        _ => None,
    }
}

fn antigravity_tool_call_event(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let tool_call = parsed
        .get("tool_calls")
        .and_then(|value| value.as_array())
        .and_then(|items| items.iter().find(|item| item.is_object()))?;
    let tool_name = str_field(tool_call, "name").unwrap_or("tool_call");
    let args = tool_call.get("args");
    let file_paths = antigravity_tool_arg_paths(args);
    let metadata = antigravity_tool_metadata(tool_name, args, &file_paths);
    let command = args
        .and_then(|value| value.get("command"))
        .or_else(|| args.and_then(|value| value.get("CommandLine")))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    let text = command.clone().or_else(|| args.and_then(compact_json_text));

    Some(tool_call_event_with_metadata(
        session_id,
        provider,
        sequence,
        tool_name.to_string(),
        step_index(parsed),
        command,
        text,
        antigravity_tool_title(tool_name),
        AgentChatStatus::Running,
        metadata,
    ))
}

fn antigravity_tool_metadata(
    tool_name: &str,
    args: Option<&Value>,
    file_paths: &[String],
) -> Value {
    let mut metadata = serde_json::Map::new();
    metadata.insert("raw_type".to_string(), Value::String(tool_name.to_string()));
    metadata.insert(
        "tool_name".to_string(),
        Value::String(tool_name.to_string()),
    );
    if let Some(args) = args {
        metadata.insert("tool_input".to_string(), args.clone());
    }
    if let Some(first_path) = file_paths.first() {
        metadata.insert("file_path".to_string(), Value::String(first_path.clone()));
        let file_list_key = if antigravity_tool_reads_file(tool_name) {
            Some("files_read")
        } else if antigravity_tool_writes_file(tool_name) {
            Some("files_written")
        } else {
            None
        };
        if let Some(file_list_key) = file_list_key {
            metadata.insert(
                file_list_key.to_string(),
                Value::Array(
                    file_paths
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect::<Vec<_>>(),
                ),
            );
        }
    }
    Value::Object(metadata)
}

fn antigravity_tool_arg_paths(args: Option<&Value>) -> Vec<String> {
    let mut paths = Vec::new();
    let Some(args) = args.and_then(Value::as_object) else {
        return paths;
    };
    for key in [
        "AbsolutePath",
        "TargetFile",
        "FilePath",
        "file_path",
        "path",
        "uri",
        "fileUri",
    ] {
        if let Some(path) = args.get(key).and_then(tool_arg_string) {
            push_unique(&mut paths, path);
        }
    }
    paths
}

fn tool_arg_string(value: &Value) -> Option<String> {
    let mut text = value.as_str()?.trim().to_string();
    for _ in 0..3 {
        let trimmed = text.trim();
        if !(trimmed.starts_with('"') && trimmed.ends_with('"')) {
            break;
        }
        let Ok(decoded) = serde_json::from_str::<String>(trimmed) else {
            break;
        };
        text = decoded;
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

fn antigravity_tool_reads_file(tool_name: &str) -> bool {
    matches!(tool_name.to_ascii_lowercase().as_str(), "view_file")
}

fn antigravity_tool_writes_file(tool_name: &str) -> bool {
    matches!(
        tool_name.to_ascii_lowercase().as_str(),
        "write_to_file" | "replace_file_content" | "multi_replace_file_content"
    )
}

fn antigravity_tool_result_event(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
    msg_type: &str,
) -> Option<AgentChatEvent> {
    Some(event(
        session_id,
        provider,
        sequence,
        AgentChatEventKind::ToolResult,
        EventFields {
            text: text_from_value(parsed),
            title: Some(antigravity_tool_title(msg_type).to_string()),
            status: status_from_str(str_field(parsed, "status")).or(Some(AgentChatStatus::Unknown)),
            turn_id: step_index(parsed),
            source: Some(msg_type.to_string()),
            created_at: created_at(parsed),
            metadata: json!({"raw_type": msg_type}),
            ..Default::default()
        },
    ))
}

fn antigravity_tool_title(tool_name: &str) -> &'static str {
    match tool_name.to_ascii_uppercase().as_str() {
        "ASK_QUESTION" => "Ask question",
        "CODE_ACTION" => "Code action",
        "GENERIC" => "Generic action",
        "GREP_SEARCH" => "Search files",
        "LIST_DIRECTORY" => "List directory",
        "READ_URL_CONTENT" => "Read URL",
        "RUN_COMMAND" => "Run command",
        "SEARCH_WEB" => "Search web",
        "VIEW_FILE" => "View file",
        "WRITE_TO_FILE" => "Write file",
        "REPLACE_FILE_CONTENT" | "MULTI_REPLACE_FILE_CONTENT" => "Edit file",
        _ => "Tool call",
    }
}

fn normalize_opencode(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    match msg_type {
        "step_start" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Processing,
            msg_type,
            parsed,
        )),
        "text" => {
            let part = parsed.get("part").unwrap_or(parsed);
            message_event(
                session_id,
                provider,
                sequence,
                AgentChatRole::Assistant,
                text_from_value(part)?,
                "stream_json".to_string(),
                turn_id_from(parsed),
                msg_type,
            )
        }
        "tool_use" => {
            let part = parsed.get("part").unwrap_or(parsed);
            let tool_name = str_field(part, "name")
                .or_else(|| str_field(parsed, "tool"))
                .unwrap_or("tool_use");
            let mut event = tool_call_event(
                session_id,
                provider,
                sequence,
                "stream_json".to_string(),
                turn_id_from(parsed),
                str_field(part, "command").map(str::to_string).or_else(|| {
                    part.get("input")
                        .and_then(|input| str_field(input, "command").map(str::to_string))
                }),
                text_from_value(part),
                tool_name,
                AgentChatStatus::Running,
            );
            attach_tool_input_metadata(&mut event, tool_name, part.get("input"));
            Some(event)
        }
        "tool_result" => {
            let part = parsed.get("part").unwrap_or(parsed);
            Some(event(
                session_id,
                provider,
                sequence,
                AgentChatEventKind::ToolResult,
                EventFields {
                    role: Some(AgentChatRole::Tool),
                    text: text_from_value(part),
                    status: Some(AgentChatStatus::Succeeded),
                    turn_id: turn_id_from(parsed),
                    source: Some("stream_json".to_string()),
                    metadata: json!({"raw_type": msg_type}),
                    ..Default::default()
                },
            ))
        }
        "step_finish" => {
            let reason = parsed
                .get("part")
                .and_then(|part| str_field(part, "reason"))
                .unwrap_or("");
            let status = match reason {
                "stop" => AgentChatStatus::Succeeded,
                "tool-calls" => AgentChatStatus::Processing,
                _ => AgentChatStatus::Unknown,
            };
            Some(status_event(
                session_id, provider, sequence, status, msg_type, parsed,
            ))
        }
        "error" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Error,
            EventFields {
                text: text_from_value(parsed),
                status: Some(AgentChatStatus::Failed),
                turn_id: turn_id_from(parsed),
                source: Some("stream_json".to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        _ => None,
    }
}

/// Preserves a tool call's structured input on the normalized event.
///
/// Several providers describe a file edit only in the tool's input object and
/// emit no patch text at all, so discarding the input discards the change
/// itself. Path keys are scanned rather than assumed because providers disagree
/// on casing; the same list backs turn attribution in
/// `state/conversation_archive/turns.rs`.
fn attach_tool_input_metadata(event: &mut AgentChatEvent, tool_name: &str, input: Option<&Value>) {
    event.metadata["tool_name"] = json!(tool_name);

    let Some(input) = input.filter(|value| value.is_object()) else {
        return;
    };
    event.metadata["tool_input"] = input.clone();

    if event.command.is_none() {
        if let Some(command) = tool_input_command(input) {
            event.command = Some(command.to_string());
            event.language = Some("shell".to_string());
        }
    }

    let Some(path) = tool_input_file_path(input) else {
        return;
    };
    event.metadata["file_path"] = json!(path);
    if generic_tool_reads_file(tool_name) {
        event.metadata["files_read"] = json!([path]);
    } else if generic_tool_writes_file(tool_name) {
        event.metadata["files_written"] = json!([path]);
    }
}

/// Returns the command-like argument used by shell tools across providers.
///
/// Codex's current `exec` tool calls use `cmd`, while older and other provider
/// payloads use `command`. Keep the alias handling at normalization time so
/// every client receives the same canonical `AgentChatEvent.command` field.
fn tool_input_command(input: &Value) -> Option<&str> {
    ["command", "cmd", "CommandLine", "script"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|command| !command.is_empty())
}

fn tool_input_file_path(input: &Value) -> Option<String> {
    [
        "file_path",
        "filePath",
        "AbsolutePath",
        "TargetFile",
        "FilePath",
        "path",
        "uri",
        "fileUri",
    ]
    .iter()
    .find_map(|key| input.get(key).and_then(tool_arg_string))
}

fn generic_tool_reads_file(tool_name: &str) -> bool {
    matches!(
        tool_name.to_ascii_lowercase().as_str(),
        "read" | "read_file" | "readfile" | "view" | "view_file"
    )
}

fn generic_tool_writes_file(tool_name: &str) -> bool {
    matches!(
        tool_name.to_ascii_lowercase().as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "multi_edit"
            | "notebookedit"
            | "patch"
            | "apply_patch"
            | "create_file"
            | "write_file"
    )
}

fn normalize_mock(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    sequence: u64,
) -> Option<AgentChatEvent> {
    let msg_type = str_field(parsed, "type")?;
    let mut normalized = match msg_type {
        "init" => Some(status_event(
            session_id,
            provider,
            sequence,
            AgentChatStatus::Idle,
            msg_type,
            parsed,
        )),
        "user" => message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::User,
            text_from_value(parsed)?,
            msg_type.to_string(),
            turn_id_from(parsed),
            msg_type,
        ),
        "model" | "info" => message_event(
            session_id,
            provider,
            sequence,
            AgentChatRole::Assistant,
            text_from_value(parsed)?,
            msg_type.to_string(),
            turn_id_from(parsed),
            msg_type,
        ),
        "message" => message_event(
            session_id,
            provider,
            sequence,
            role_from_str(str_field(parsed, "role")?)?,
            text_from_value(parsed)?,
            msg_type.to_string(),
            turn_id_from(parsed),
            msg_type,
        ),
        "result" => Some(status_event(
            session_id,
            provider,
            sequence,
            status_from_str(str_field(parsed, "status")).unwrap_or(AgentChatStatus::Succeeded),
            msg_type,
            parsed,
        )),
        // The mock provider is the only offline way to exercise the chat
        // transcript's tool surface, so its tool calls carry real structured
        // input rather than a summary string.
        "tool_call" => {
            let tool_name = str_field(parsed, "tool_name").unwrap_or("tool_call");
            let mut tool = tool_call_event(
                session_id,
                provider,
                sequence,
                msg_type.to_string(),
                turn_id_from(parsed),
                str_field(parsed, "command").map(str::to_string),
                None,
                tool_name,
                AgentChatStatus::Running,
            );
            attach_tool_input_metadata(&mut tool, tool_name, parsed.get("input"));
            Some(tool)
        }
        "tool_result" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::ToolResult,
            EventFields {
                role: Some(AgentChatRole::Tool),
                text: text_from_value(parsed),
                title: str_field(parsed, "tool_name").map(str::to_string),
                status: Some(
                    status_from_str(str_field(parsed, "status"))
                        .unwrap_or(AgentChatStatus::Succeeded),
                ),
                turn_id: turn_id_from(parsed),
                source: Some(msg_type.to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        "action_required" => Some(event(
            session_id,
            provider,
            sequence,
            AgentChatEventKind::Approval,
            EventFields {
                text: text_from_value(parsed),
                title: Some("Action required".to_string()),
                status: Some(AgentChatStatus::ActionRequired),
                turn_id: turn_id_from(parsed),
                source: Some(msg_type.to_string()),
                metadata: json!({"raw_type": msg_type}),
                ..Default::default()
            },
        )),
        _ => None,
    }?;
    if matches!(msg_type, "message" | "model" | "info") {
        if let Some(provenance) = super::transcript::mock_mirror_provenance(parsed) {
            if let Some(mirror) = provenance.mirror {
                normalized.metadata["mock_observation_id"] = json!(mirror.observation_id);
                normalized.metadata["mock_provider_incarnation"] = json!(mirror.incarnation);
                normalized.metadata["mock_provider_session_id"] =
                    json!(provenance.provider_session_id);
                normalized.metadata["mock_mirror_logged"] = json!(mirror.logged);
                normalized.metadata["mock_observation_digest"] = json!(mirror.payload_sha256);
            }
        }
    }
    Some(normalized)
}

fn normalize_fallback_json(
    session_id: &str,
    provider: &str,
    parsed: &Value,
    raw_line: &str,
    sequence: u64,
) -> Option<AgentChatEvent> {
    if let Some(role) = str_field(parsed, "role").and_then(role_from_str) {
        return message_event(
            session_id,
            provider,
            sequence,
            role,
            text_from_value(parsed)?,
            "json".to_string(),
            turn_id_from(parsed),
            str_field(parsed, "type").unwrap_or("message"),
        );
    }

    fallback_terminal_event(session_id, provider, raw_line, sequence)
}

fn fallback_terminal_event(
    session_id: &str,
    provider: &str,
    raw_line: &str,
    sequence: u64,
) -> Option<AgentChatEvent> {
    if matches!(
        provider,
        "codex" | "claude" | "gemini" | "antigravity" | "opencode" | "pi" | "mock"
    ) {
        return None;
    }

    Some(event(
        session_id,
        provider,
        sequence,
        AgentChatEventKind::TerminalOutput,
        EventFields {
            text: Some(raw_line.to_string()),
            source: Some("terminal".to_string()),
            metadata: json!({}),
            ..Default::default()
        },
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps provider parser call sites readable while centralizing DTO defaults"
)]
fn message_event(
    session_id: &str,
    provider: &str,
    sequence: u64,
    role: AgentChatRole,
    text: String,
    source: String,
    turn_id: Option<String>,
    raw_type: &str,
) -> Option<AgentChatEvent> {
    let mut metadata = json!({"raw_type": raw_type});
    match &role {
        AgentChatRole::User => {
            set_metadata_string(&mut metadata, "input_origin", "human_input");
            set_metadata_string(&mut metadata, "input_purpose", "request");
            set_metadata_string(
                &mut metadata,
                "context_observation",
                if provider.eq_ignore_ascii_case("claude") || provider.eq_ignore_ascii_case("codex")
                {
                    "provider_native"
                } else {
                    "unreported"
                },
            );
            if let Some(turn_id) = turn_id.as_deref() {
                set_metadata_string(&mut metadata, "request_root_id", turn_id);
            }
        }
        AgentChatRole::System => {
            set_metadata_string(&mut metadata, "input_origin", "provider_internal");
            set_metadata_string(&mut metadata, "input_purpose", "internal");
        }
        AgentChatRole::Assistant | AgentChatRole::Tool => {}
    }
    message_event_with_metadata(
        session_id, provider, sequence, role, text, source, turn_id, metadata,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps provider parser call sites readable while centralizing DTO defaults"
)]
fn message_event_with_metadata(
    session_id: &str,
    provider: &str,
    sequence: u64,
    role: AgentChatRole,
    text: String,
    source: String,
    turn_id: Option<String>,
    mut metadata: Value,
) -> Option<AgentChatEvent> {
    let text = visible_chat_text_for_provider(provider, &role, &text)?;
    if provider.eq_ignore_ascii_case("codex")
        && matches!(role, AgentChatRole::User | AgentChatRole::Assistant)
    {
        // Capture the complete normalized narrative before archive retention or
        // page headers replace it with an excerpt. Transport/citation cleanup is
        // shared by both native forms; a preview must never be hashed as a body.
        set_metadata_string(
            &mut metadata,
            CODEX_DISPLAY_TEXT_SHA256,
            &codex_display_sha256(&text),
        );
        metadata[CODEX_DISPLAY_TEXT_BYTES] = json!(text.len());
    }
    Some(event(
        session_id,
        provider,
        sequence,
        AgentChatEventKind::Message,
        EventFields {
            role: Some(role),
            text: Some(text),
            turn_id,
            source: Some(source),
            metadata,
            ..Default::default()
        },
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps provider parser call sites readable while centralizing DTO defaults"
)]
fn tool_call_event(
    session_id: &str,
    provider: &str,
    sequence: u64,
    source: String,
    turn_id: Option<String>,
    command: Option<String>,
    text: Option<String>,
    title: &str,
    status: AgentChatStatus,
) -> AgentChatEvent {
    tool_call_event_with_metadata(
        session_id,
        provider,
        sequence,
        source,
        turn_id,
        command,
        text,
        title,
        status,
        json!({"raw_type": title}),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps provider parser call sites readable while centralizing DTO defaults"
)]
fn tool_call_event_with_metadata(
    session_id: &str,
    provider: &str,
    sequence: u64,
    source: String,
    turn_id: Option<String>,
    command: Option<String>,
    text: Option<String>,
    title: &str,
    status: AgentChatStatus,
    metadata: Value,
) -> AgentChatEvent {
    let language = command.as_ref().map(|_| "shell".to_string());
    event(
        session_id,
        provider,
        sequence,
        AgentChatEventKind::ToolCall,
        EventFields {
            text,
            title: Some(title.to_string()),
            status: Some(status),
            turn_id,
            source: Some(source),
            command,
            language,
            metadata,
            ..Default::default()
        },
    )
}

fn status_event(
    session_id: &str,
    provider: &str,
    sequence: u64,
    status: AgentChatStatus,
    raw_type: &str,
    parsed: &Value,
) -> AgentChatEvent {
    event(
        session_id,
        provider,
        sequence,
        AgentChatEventKind::Status,
        EventFields {
            text: text_from_value(parsed),
            status: Some(status),
            turn_id: turn_id_from(parsed).or_else(|| step_index(parsed)),
            source: Some(raw_type.to_string()),
            created_at: created_at(parsed),
            metadata: json!({"raw_type": raw_type}),
            ..Default::default()
        },
    )
}

struct EventFields {
    role: Option<AgentChatRole>,
    text: Option<String>,
    title: Option<String>,
    status: Option<AgentChatStatus>,
    turn_id: Option<String>,
    source: Option<String>,
    command: Option<String>,
    exit_code: Option<i32>,
    path: Option<String>,
    language: Option<String>,
    created_at: Option<String>,
    metadata: Value,
}

impl Default for EventFields {
    fn default() -> Self {
        Self {
            role: None,
            text: None,
            title: None,
            status: None,
            turn_id: None,
            source: None,
            command: None,
            exit_code: None,
            path: None,
            language: None,
            created_at: None,
            metadata: json!({}),
        }
    }
}

fn event(
    session_id: &str,
    provider: &str,
    sequence: u64,
    kind: AgentChatEventKind,
    fields: EventFields,
) -> AgentChatEvent {
    AgentChatEvent {
        id: format!("{session_id}:{sequence}"),
        session_id: session_id.to_string(),
        provider: provider.to_string(),
        kind,
        role: fields.role,
        text: fields.text,
        title: fields.title,
        status: fields.status,
        turn_id: fields.turn_id,
        source: fields.source,
        command: fields.command,
        exit_code: fields.exit_code,
        path: fields.path,
        language: fields.language,
        created_at: fields.created_at,
        sequence: Some(sequence),
        metadata: fields.metadata,
    }
}

fn text_from_value(value: &Value) -> Option<String> {
    for key in ["text", "content", "message", "summary", "result", "output"] {
        match value.get(key) {
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
            Some(Value::Array(items)) => {
                let text = text_from_array(items);
                if text.is_some() {
                    return text;
                }
            }
            _ => {}
        }
    }

    None
}

fn compact_json_text(value: &Value) -> Option<String> {
    let text = serde_json::to_string(value).ok()?;
    (!text.trim().is_empty() && text != "null").then_some(text)
}

fn text_from_array(items: &[Value]) -> Option<String> {
    let parts = items
        .iter()
        .filter_map(|item| match item {
            Value::String(text) => Some(text.trim()),
            Value::Object(_) => item
                .get("text")
                .or_else(|| item.get("content"))
                .and_then(|value| value.as_str())
                .map(str::trim),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();

    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn extract_tag_block(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].trim().to_string())
}

fn remove_tag_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut rest = text;
    let mut output = String::new();

    while let Some(start) = rest.find(&open) {
        output.push_str(&rest[..start]);
        let after_open = start + open.len();
        if let Some(end) = rest[after_open..].find(&close) {
            rest = &rest[after_open + end + close.len()..];
        } else {
            rest = &rest[after_open..];
            break;
        }
    }

    output.push_str(rest);
    output
}

fn subagent_completion_summary(text: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(text).ok()?;
    let status = parsed.get("status")?.as_object()?;
    status.values().find_map(|entry| {
        entry
            .get("completed")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    })
}

fn content_array(value: &Value) -> Option<&Vec<Value>> {
    value.get("content").and_then(|content| content.as_array())
}

fn gemini_completed_message(value: &Value) -> bool {
    value.get("tokens").is_some()
        || value.get("usage").is_some()
        || value.get("finishReason").is_some()
        || value.get("finish_reason").is_some()
        || value.get("is_final").and_then(|value| value.as_bool()) == Some(true)
}

fn role_from_str(value: &str) -> Option<AgentChatRole> {
    match value.to_ascii_lowercase().as_str() {
        "user" => Some(AgentChatRole::User),
        "assistant" | "model" => Some(AgentChatRole::Assistant),
        "system" => Some(AgentChatRole::System),
        "tool" => Some(AgentChatRole::Tool),
        _ => None,
    }
}

fn status_from_str(value: Option<&str>) -> Option<AgentChatStatus> {
    match value?.to_ascii_lowercase().as_str() {
        "running" => Some(AgentChatStatus::Running),
        "success" | "succeeded" | "done" | "completed" => Some(AgentChatStatus::Succeeded),
        "failure" | "failed" | "error" => Some(AgentChatStatus::Failed),
        "action_required" | "action needed" | "approval_required" => {
            Some(AgentChatStatus::ActionRequired)
        }
        "cancelled" | "canceled" => Some(AgentChatStatus::Cancelled),
        "idle" => Some(AgentChatStatus::Idle),
        "processing" | "working" => Some(AgentChatStatus::Processing),
        "unknown" => Some(AgentChatStatus::Unknown),
        _ => None,
    }
}

fn normalize_provider(provider: &str) -> String {
    provider.trim().to_ascii_lowercase()
}

fn metadata_string(metadata: &Value, key: &str) -> Option<String> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

/// Complementary native forms of a Codex narrative, never physical identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodexDisplaySide {
    UserRequest,
    UserMirror,
    AssistantLive,
    AssistantFinal,
}

fn codex_display_sha256(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn codex_display_string<'a>(event: &'a AgentChatEvent, key: &str) -> Option<&'a str> {
    event
        .metadata
        .get(key)?
        .as_str()
        .filter(|value| !value.trim().is_empty())
}

fn codex_display_optional_string<'a>(
    event: &'a AgentChatEvent,
    key: &str,
) -> Option<Option<&'a str>> {
    match event.metadata.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(_) => codex_display_string(event, key).map(Some),
    }
}

fn codex_display_text_evidence(event: &AgentChatEvent) -> Option<(String, u64)> {
    match (
        event.metadata.get(CODEX_DISPLAY_TEXT_SHA256),
        event.metadata.get(CODEX_DISPLAY_TEXT_BYTES),
    ) {
        (None, None) => {
            // Old unabridged native rows can still qualify by exact text. An
            // archive excerpt or a caller-clipped header cannot supply that proof.
            if !event.metadata["text_excerpt"].is_null()
                || !event.metadata["text_artifact_refs"].is_null()
            {
                return None;
            }
            let text = event
                .text
                .as_deref()
                .filter(|text| !text.trim().is_empty())?;
            Some((codex_display_sha256(text), text.len() as u64))
        }
        (Some(digest), Some(bytes)) => {
            let digest = digest.as_str()?;
            let bytes = bytes.as_u64().filter(|bytes| *bytes > 0)?;
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return None;
            }
            if let Some(text) = event.text.as_deref() {
                // Recheck any complete body that is still available. Shorter
                // previews rely on the caller-trusted pre-retention digest.
                if text.len() as u64 > bytes
                    || (text.len() as u64 == bytes && codex_display_sha256(text) != digest)
                {
                    return None;
                }
            }
            Some((digest.to_owned(), bytes))
        }
        _ => None,
    }
}

/// Returns a deterministic candidate bucket and its native display form.
///
/// Callers must admit native coordinates/epoch and partition by owned conversation
/// before using this evidence. Digests are trusted only from this normalizer's
/// full native output or its retained archive metadata, never arbitrary input or
/// clipped headers without that metadata. Optional scope/session/epoch evidence
/// must agree in presence and value; a common positive log path is always required.
/// Equal keys do not prove occurrence uniqueness, physical identity or eligibility.
pub(crate) fn codex_display_evidence(event: &AgentChatEvent) -> Option<(String, CodexDisplaySide)> {
    if event.provider != "codex"
        || event.session_id.trim().is_empty()
        || event.kind != AgentChatEventKind::Message
        || event.metadata["provider_log"] != true
        || event.metadata["generated"] == true
        || event.metadata["codex_display_turn_conflict"] == true
    {
        return None;
    }
    let mut commentary_domain = false;
    let side = match (
        event.role.as_ref(),
        event.source.as_deref(),
        codex_display_string(event, "raw_type"),
    ) {
        (Some(AgentChatRole::User), Some("response_item"), Some("message")) => {
            CodexDisplaySide::UserRequest
        }
        (Some(AgentChatRole::User), Some("event_msg"), Some("user_message")) => {
            CodexDisplaySide::UserMirror
        }
        (
            Some(AgentChatRole::Assistant),
            Some("event_msg"),
            Some("agent_message" | "assistant_message"),
        ) if event.turn_id.is_none()
            && matches!(
                codex_display_optional_string(event, "provider_phase")?,
                None | Some("final_answer")
            ) =>
        {
            CodexDisplaySide::AssistantLive
        }
        (
            Some(AgentChatRole::Assistant),
            Some("event_msg"),
            Some("agent_message" | "assistant_message"),
        ) if event.turn_id.is_none()
            && codex_display_string(event, "provider_phase") == Some("commentary") =>
        {
            commentary_domain = true;
            CodexDisplaySide::AssistantLive
        }
        (Some(AgentChatRole::Assistant), Some("response_item"), Some("message"))
            if event
                .turn_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
                && codex_display_string(event, "provider_phase") == Some("commentary") =>
        {
            commentary_domain = true;
            CodexDisplaySide::AssistantFinal
        }
        (Some(AgentChatRole::Assistant), Some("response_item"), Some("message"))
        | (
            Some(AgentChatRole::Assistant),
            Some("item.completed"),
            Some("message" | "agent_message" | "assistant_message"),
        ) if event
            .turn_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            && codex_display_string(event, "provider_phase") == Some("final_answer") =>
        {
            CodexDisplaySide::AssistantFinal
        }
        _ => return None,
    };
    let role = match side {
        CodexDisplaySide::UserRequest | CodexDisplaySide::UserMirror => {
            if codex_display_string(event, "input_origin") != Some("human_input")
                || codex_display_string(event, "input_purpose") != Some("request")
                || codex_display_string(event, "request_root_id").is_none()
            {
                return None;
            }
            // Native mirror and response_item roots can differ; neither is
            // rewritten and they are not part of the common narrative bucket.
            "user"
        }
        CodexDisplaySide::AssistantLive | CodexDisplaySide::AssistantFinal => "assistant",
    };
    let log_path = codex_display_string(event, "log_path")?;
    let turn = codex_display_string(event, "provider_turn_id")?;
    let conversation = codex_display_optional_string(event, "conversation_archive_id")?;
    let native_session = codex_display_optional_string(event, "provider_session_id")?;
    let source_path = codex_display_optional_string(event, "source_path")?;
    let epoch = codex_display_optional_string(event, "chat_source_epoch")?;
    let (text_digest, text_bytes) = codex_display_text_evidence(event)?;
    let domain = if commentary_domain {
        "codex-display-v1-commentary"
    } else {
        "codex-display-v1"
    };
    // JSON framing prevents separator-containing identities from sharing a key.
    let key = serde_json::to_string(&json!([
        domain,
        event.session_id,
        "codex",
        "message",
        role,
        log_path,
        turn,
        conversation,
        native_session,
        source_path,
        epoch,
        text_digest,
        text_bytes,
    ]))
    .ok()?;
    Some((key, side))
}

#[cfg(test)]
/// Digest the complete evidence before the bounded source reader clips string metadata.
pub(crate) fn codex_display_identity_sha256(event: &AgentChatEvent) -> Option<String> {
    let (evidence, _) = codex_display_evidence(event)?;
    Some(codex_display_sha256(&evidence))
}

#[cfg(test)]
/// Reuse a digest produced by the bounded native reader after its fields have
/// been clipped. Call only after native source ownership has been validated.
pub(crate) fn codex_display_evidence_from_bounded_header(
    event: &AgentChatEvent,
) -> Option<(String, CodexDisplaySide)> {
    if event.metadata["chat_provisional"] != true
        || event.metadata["chat_source_ref"].as_str() != Some(event.id.as_str())
        || event.metadata["chat_source_start"].as_u64().is_none()
        || event.metadata["chat_source_end"].as_u64().is_none()
    {
        return None;
    }
    let (_, side) = codex_display_evidence(event)?;
    let digest = event.metadata[CODEX_DISPLAY_IDENTITY_SHA256].as_str()?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    Some((digest.to_owned(), side))
}

/// Qualifies complementary narrative forms only. The caller must additionally
/// prove a unique admitted occurrence on each side within the owned source/epoch.
/// Retain both physical rows and IDs; this relation cannot advance capture cursors.
pub(crate) fn codex_display_pair(first: &AgentChatEvent, second: &AgentChatEvent) -> bool {
    let Some((first_key, first_side)) = codex_display_evidence(first) else {
        return false;
    };
    let Some((second_key, second_side)) = codex_display_evidence(second) else {
        return false;
    };
    first_key == second_key
        && matches!(
            (first_side, second_side),
            (CodexDisplaySide::UserRequest, CodexDisplaySide::UserMirror)
                | (CodexDisplaySide::UserMirror, CodexDisplaySide::UserRequest)
                | (
                    CodexDisplaySide::AssistantLive,
                    CodexDisplaySide::AssistantFinal
                )
                | (
                    CodexDisplaySide::AssistantFinal,
                    CodexDisplaySide::AssistantLive
                )
        )
}

fn codex_content_sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn codex_user_text_sha256(text: &str) -> String {
    codex_content_sha256(text)
}

pub(crate) fn codex_user_mirror_pair(first: &AgentChatEvent, second: &AgentChatEvent) -> bool {
    let (request, mirror) = match (first.source.as_deref(), second.source.as_deref()) {
        (Some("response_item"), Some("event_msg")) => (first, second),
        (Some("event_msg"), Some("response_item")) => (second, first),
        _ => return false,
    };
    if !request.provider.eq_ignore_ascii_case("codex")
        || !mirror.provider.eq_ignore_ascii_case("codex")
        || request.session_id != mirror.session_id
        || request.kind != AgentChatEventKind::Message
        || mirror.kind != AgentChatEventKind::Message
        || request.role != Some(AgentChatRole::User)
        || mirror.role != Some(AgentChatRole::User)
        || request.metadata["provider_log"] != true
        || mirror.metadata["provider_log"] != true
        || request.metadata["input_origin"] != "human_input"
        || mirror.metadata["input_origin"] != "human_input"
        || request.metadata["input_purpose"] != "request"
        || mirror.metadata["input_purpose"] != "request"
        || request.metadata["raw_type"] != "message"
        || mirror.metadata["raw_type"] != "user_message"
        || request.text.as_deref().is_some_and(str::is_empty)
        || mirror.text.as_deref().is_some_and(str::is_empty)
    {
        return false;
    }
    let same_nonempty_metadata = |key: &str| {
        metadata_string(&request.metadata, key)
            .zip(metadata_string(&mirror.metadata, key))
            .is_some_and(|(left, right)| left == right)
    };
    let same_optional_session = match (
        metadata_string(&request.metadata, "provider_session_id"),
        metadata_string(&mirror.metadata, "provider_session_id"),
    ) {
        (Some(request_session), Some(mirror_session)) => request_session == mirror_session,
        (None, None) => true,
        _ => false,
    };
    let request_digest = request
        .text
        .as_deref()
        .map(codex_user_text_sha256)
        .or_else(|| metadata_string(&request.metadata, "codex_user_text_sha256"));
    let mirror_digest = mirror
        .text
        .as_deref()
        .map(codex_user_text_sha256)
        .or_else(|| metadata_string(&mirror.metadata, "codex_user_text_sha256"));
    let exact_text_match = match (request.text.as_deref(), mirror.text.as_deref()) {
        (Some(request_text), Some(mirror_text)) => request_text == mirror_text,
        _ => request_digest
            .as_deref()
            .zip(mirror_digest.as_deref())
            .is_some_and(|(left, right)| left == right),
    };
    let distinct_roots_are_bound = metadata_string(&request.metadata, "request_root_id").is_some()
        && metadata_string(&mirror.metadata, "request_root_id").is_some();
    exact_text_match
        && request_digest.is_some()
        && request_digest == mirror_digest
        && same_nonempty_metadata("log_path")
        && same_optional_session
        && same_nonempty_metadata("provider_turn_id")
        && distinct_roots_are_bound
}

fn set_metadata_string(metadata: &mut Value, key: &str, value: &str) {
    if !metadata.is_object() {
        *metadata = json!({});
    }
    metadata[key] = json!(value);
}

fn codex_tool_call_input(payload: &Value) -> Option<Value> {
    json_object_or_encoded_json(payload.get("arguments"))
        .or_else(|| json_object_or_encoded_json(payload.get("input")))
}

fn codex_provider_turn_id(payload: &Value) -> Option<String> {
    payload
        .get("internal_chat_message_metadata_passthrough")
        .and_then(|value| str_field(value, "turn_id"))
        .map(str::to_string)
}

/// Classifies batched Codex host context using native content-kind metadata.
/// Records without trustworthy metadata retain the conservative context default;
/// explicit user content and legacy string content remain eligible user input.
pub(crate) fn codex_response_item_user_context(
    payload: &Value,
    source: &str,
    role: &AgentChatRole,
) -> bool {
    source == "response_item"
        && matches!(role, AgentChatRole::User)
        && matches!(payload.get("content"), Some(Value::Array(_)))
        && !codex_response_item_has_explicit_user_content(payload)
}

fn codex_response_item_has_explicit_user_content(payload: &Value) -> bool {
    let Some(content_item_kinds) = payload
        .get("internal_chat_message_metadata_passthrough")
        .and_then(|metadata| metadata.get("content_item_kinds"))
        .and_then(Value::as_array)
    else {
        return false;
    };

    !content_item_kinds.is_empty()
        && content_item_kinds.iter().all(|kind| {
            matches!(
                kind.as_str().map(str::trim),
                Some("user.text" | "user.image")
            )
        })
}

fn codex_tool_call_raw_input_text(payload: &Value) -> Option<String> {
    for key in ["input", "arguments"] {
        let Some(Value::String(raw)) = payload.get(key) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || parse_json_string(trimmed).is_some() {
            continue;
        }
        return Some(trimmed.to_string());
    }
    None
}

fn json_object_or_encoded_json(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Object(_)) => value.cloned(),
        Some(Value::String(raw)) => parse_json_string(raw),
        _ => None,
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(|value| value.as_str())
}

fn first_string(values: &[Option<&Value>]) -> Option<String> {
    values
        .iter()
        .filter_map(|value| value.and_then(value_to_string))
        .next()
}

fn value_to_string(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    value.as_u64().map(|number| number.to_string())
}

fn turn_id_from(value: &Value) -> Option<String> {
    first_string(&[
        value.get("turn_id"),
        value.get("id"),
        value.get("message_id"),
        value.get("uuid"),
        value.get("sessionID"),
        value.get("session_id"),
        value.get("request_id"),
        value.get("call_id"),
        value.get("tool_use_id"),
    ])
}

fn step_index(value: &Value) -> Option<String> {
    value.get("step_index").and_then(value_to_string)
}

fn created_at(value: &Value) -> Option<String> {
    first_string(&[
        value.get("created_at"),
        value.get("timestamp"),
        value.get("time"),
    ])
}

fn parse_json_string(value: &str) -> Option<Value> {
    serde_json::from_str(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_pending_context_raw_line_fits_the_continuation_budget() {
        let text = "x".repeat(600 * 1024);
        let context = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message", "id": "context-a", "role": "user",
                "content": [{"type": "input_text", "text": text}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-a", "content_item_kinds": ["agents_md.instructions"]
                }
            }
        })
        .to_string();
        let mut state = TranscriptNormalizationState::default();
        let result = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [context.as_str()],
            &mut state,
            false,
            true,
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(result.expect("bounded normalization").is_empty());
        assert_eq!(state.pending_events.len(), 1);
        assert!(state.pending_events[0].text.as_deref() == Some(text.as_str()));
        assert!(state.pending_events[0]
            .metadata
            .get(PROVIDER_RAW_LINE_METADATA_KEY)
            .is_none());
        assert!(
            serde_json::to_vec(&state).expect("measure state").len()
                <= MAX_NORMALIZATION_STATE_BYTES
        );
    }

    #[test]
    fn codex_legacy_pending_context_compacts_raw_evidence_without_inventing_coordinates() {
        let raw = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message", "id": "old-context-a", "role": "user",
                "content": [{"type": "input_text", "text": "Old pending context"}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-a", "content_item_kinds": ["agents_md.instructions"]
                }
            }
        })
        .to_string();
        let mut state = TranscriptNormalizationState::default();
        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [raw.as_str()],
            &mut state,
            false,
            false,
        )
        .expect("construct old pending state");
        assert_eq!(state.pending_events.len(), 1);
        state.pending_events[0].metadata[PROVIDER_RAW_LINE_METADATA_KEY] =
            serde_json::Value::String(raw.clone());
        let previous_id = state.pending_events[0].id.clone();
        let previous_sequence = state.pending_events[0].sequence;
        let restored: TranscriptNormalizationState = serde_json::from_str(
            &serde_json::to_string(&state).expect("persist old pending state"),
        )
        .expect("restore old pending state");
        let mut state = restored;
        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            std::iter::empty::<&str>(),
            &mut state,
            false,
            true,
        )
        .expect("compact bounded legacy continuation state");
        assert_eq!(state.pending_events.len(), 1);
        let pending = &state.pending_events[0];
        assert_eq!(pending.id, previous_id);
        assert_eq!(pending.sequence, previous_sequence);
        assert!(pending
            .metadata
            .get(PROVIDER_RAW_LINE_METADATA_KEY)
            .is_none());
        assert_eq!(pending.text.as_deref(), Some("Old pending context"));
        assert_eq!(pending.metadata["provider_turn_id"], "turn-a");
        assert_eq!(pending.metadata["input_origin"], "context_injection");
        assert!(pending.metadata.get("chat_source_ref").is_none());
        assert!(pending.metadata.get("chat_source_start").is_none());
        assert!(pending.metadata.get("chat_source_end").is_none());
        assert!(pending.metadata.get("request_root_id").is_none());

        state.pending_events[0].metadata["chat_source_ref"] = json!("native-source-ref");
        state.pending_events[0].metadata["chat_source_start"] = json!(55);
        state.pending_events[0].metadata["chat_source_end"] = json!(55 + raw.len());
        state.pending_events[0].metadata["chat_source_epoch"] = json!("native-source-epoch");
        let mut expected = state.clone();
        expected.pending_events[0]
            .metadata
            .as_object_mut()
            .unwrap()
            .remove(PROVIDER_RAW_LINE_METADATA_KEY);
        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            std::iter::empty::<&str>(),
            &mut state,
            false,
            true,
        )
        .expect("preserve independently qualified native coordinates");
        assert_eq!(state, expected);
    }

    fn one(provider: &str, line: &str) -> AgentChatEvent {
        normalize_chat_line("agent-1", provider, line, 7).expect("event")
    }

    fn qualify_codex_display(event: &mut AgentChatEvent) {
        event.metadata["provider_log"] = json!(true);
        event.metadata["log_path"] = json!("owned-codex.jsonl");
        event.metadata["provider_session_id"] = json!("native-session-a");
        event.metadata["conversation_archive_id"] = json!("conversation-a");
        event.metadata["chat_source_epoch"] = json!("epoch-a");
    }

    #[test]
    fn pi_original_legacy_turn_uses_nested_precedence_and_ignores_envelope() {
        assert_eq!(
            pi_original_legacy_turn_id(&json!({"id":"envelope", "message":{"role":"user"}})),
            None
        );
        assert_eq!(
            pi_original_legacy_turn_id(
                &json!({"id":"envelope", "message":{"turn_id":"original-turn", "id":"nested-id"}})
            )
            .as_deref(),
            Some("original-turn")
        );
        assert_eq!(
            pi_original_legacy_turn_id(
                &json!({"id":"envelope", "message":{"id":null, "message_id":"old-message"}})
            )
            .as_deref(),
            Some("old-message")
        );
    }

    fn codex_display_user_events(text: &str) -> (AgentChatEvent, AgentChatEvent) {
        let request = json!({
            "type": "response_item",
            "payload": {
                "type": "message", "id": "request-a", "role": "user",
                "content": [{"type": "input_text", "text": text}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-a", "content_item_kinds": ["user.text"]
                }
            }
        })
        .to_string();
        let mirror = json!({
            "type": "event_msg", "payload": {"type": "user_message", "message": text}
        })
        .to_string();
        let mut events = normalize_chat_lines("agent-1", "codex", [request, mirror]);
        assert_eq!(events.len(), 2);
        for event in &mut events {
            qualify_codex_display(event);
        }
        let mirror = events.pop().unwrap();
        (events.pop().unwrap(), mirror)
    }

    #[test]
    fn codex_display_user_mirror_qualifies_without_rewriting_physical_members() {
        let mut events = normalize_chat_lines(
            "agent-1",
            "codex",
            include_str!("fixtures/codex-user-input-mirror.jsonl").lines(),
        );
        assert_eq!(events.len(), 2);
        for (index, event) in events.iter_mut().enumerate() {
            qualify_codex_display(event);
            event.metadata["chat_source_ref"] = json!(format!("native-member-{index}"));
            event.metadata["chat_source_start"] = json!(index * 100);
            event.metadata["chat_source_end"] = json!(index * 100 + 50);
        }
        let before = events.clone();
        assert_eq!(
            events[0].metadata["request_root_id"],
            events[1].metadata["request_root_id"]
        );
        assert_ne!(
            events[0].metadata["chat_source_ref"],
            events[1].metadata["chat_source_ref"]
        );
        let (request_key, request_side) = codex_display_evidence(&events[0]).unwrap();
        let (mirror_key, mirror_side) = codex_display_evidence(&events[1]).unwrap();
        assert_eq!(request_key, mirror_key);
        assert_eq!(request_side, CodexDisplaySide::UserRequest);
        assert_eq!(mirror_side, CodexDisplaySide::UserMirror);
        assert!(codex_display_pair(&events[0], &events[1]));
        assert!(codex_display_pair(&events[1], &events[0]));
        assert_eq!(events, before);
    }

    #[test]
    fn codex_display_assistant_requires_an_identified_final_in_either_completion_form() {
        for (source, raw_type) in [
            ("response_item", "message"),
            ("item.completed", "message"),
            ("item.completed", "agent_message"),
        ] {
            let mut completion = json!({"type": source});
            let payload_key = if source == "item.completed" {
                "item"
            } else {
                "payload"
            };
            completion[payload_key] = json!({
                "type": raw_type, "role": "assistant", "id": "answer-a",
                "phase": "final_answer", "text": "abc\n<oai-mem-citation>internal</oai-mem-citation>",
                "internal_chat_message_metadata_passthrough": {"turn_id": "turn-a"}
            });
            let completion = completion.to_string();
            let mut events = normalize_chat_lines(
                "agent-1",
                "codex",
                [
                    r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                    r#"{"type":"event_msg","payload":{"type":"agent_message","message":"abc"}}"#,
                    completion.as_str(),
                ],
            );
            assert_eq!(events.len(), 2);
            for event in &mut events {
                qualify_codex_display(event);
            }
            let live = &events[0];
            let final_event = &events[1];
            assert_eq!(final_event.metadata["provider_turn_id"], "turn-a");
            assert_eq!(final_event.metadata["provider_phase"], "final_answer");
            assert_eq!(final_event.text.as_deref(), Some("abc"));
            assert_eq!(
                final_event.metadata[CODEX_DISPLAY_TEXT_SHA256],
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            assert_eq!(final_event.metadata[CODEX_DISPLAY_TEXT_BYTES], 3);
            assert_eq!(
                codex_display_evidence(live).unwrap().1,
                CodexDisplaySide::AssistantLive
            );
            assert_eq!(
                codex_display_evidence(final_event).unwrap().1,
                CodexDisplaySide::AssistantFinal
            );
            let final_key = serde_json::to_string(&json!([
                "codex-display-v1",
                "agent-1",
                "codex",
                "message",
                "assistant",
                "owned-codex.jsonl",
                "turn-a",
                "conversation-a",
                "native-session-a",
                Value::Null,
                "epoch-a",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                3
            ]))
            .unwrap();
            assert_eq!(codex_display_evidence(live).unwrap().0, final_key);
            assert_eq!(codex_display_evidence(final_event).unwrap().0, final_key);
            assert!(codex_display_pair(live, final_event));
            assert!(codex_display_pair(final_event, live));
            let mut explicit_final_live = live.clone();
            explicit_final_live.metadata["provider_phase"] = json!("final_answer");
            assert!(codex_display_pair(&explicit_final_live, final_event));
            assert_eq!(
                codex_display_evidence(&explicit_final_live).unwrap().0,
                final_key
            );
            for phase in [Value::Null, json!("commentary"), json!("")] {
                let mut incomplete = final_event.clone();
                incomplete.metadata["provider_phase"] = phase;
                assert!(!codex_display_pair(live, &incomplete));
            }
            let mut unidentified = final_event.clone();
            unidentified.turn_id = None;
            assert!(!codex_display_pair(live, &unidentified));
            let mut identified_live = live.clone();
            identified_live.turn_id = Some("another-native-item".into());
            assert!(!codex_display_pair(&identified_live, final_event));
            let mut commentary_live = live.clone();
            commentary_live.metadata["provider_phase"] = json!("commentary");
            assert!(!codex_display_pair(&commentary_live, final_event));
        }
    }

    #[test]
    fn codex_display_commentary_pairs_only_complementary_commentary_observations() {
        let mut events = normalize_chat_lines(
            "agent-1",
            "codex",
            [
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"shared commentary","phase":"commentary","internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"native-commentary-a","role":"assistant","phase":"commentary","text":"shared commentary","internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
            ],
        );
        assert_eq!(events.len(), 2);
        for event in &mut events {
            qualify_codex_display(event);
        }
        let mirror = &events[0];
        let item = &events[1];
        assert_eq!(mirror.source.as_deref(), Some("event_msg"));
        assert_eq!(mirror.turn_id, None);
        assert_eq!(item.source.as_deref(), Some("response_item"));
        assert_eq!(item.turn_id.as_deref(), Some("native-commentary-a"));
        assert_ne!(mirror.id, item.id);

        let (mirror_key, mirror_side) = codex_display_evidence(mirror).unwrap();
        let (item_key, item_side) = codex_display_evidence(item).unwrap();
        assert_eq!(mirror_key, item_key);
        assert!(mirror_key.starts_with("[\"codex-display-v1-commentary\","));
        assert_eq!(mirror_side, CodexDisplaySide::AssistantLive);
        assert_eq!(item_side, CodexDisplaySide::AssistantFinal);
        let original = events.clone();
        assert!(codex_display_pair(mirror, item));
        assert!(codex_display_pair(item, mirror));
        assert_eq!(events, original);

        let mut final_item = item.clone();
        final_item.metadata["provider_phase"] = json!("final_answer");
        assert!(!codex_display_pair(mirror, &final_item));
        assert!(!codex_display_pair(&final_item, mirror));
        let mut final_mirror = mirror.clone();
        final_mirror.metadata["provider_phase"] = json!("final_answer");
        assert!(!codex_display_pair(&final_mirror, item));
        assert!(!codex_display_pair(item, &final_mirror));

        let mut unknown_mirror = mirror.clone();
        unknown_mirror
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("provider_phase");
        assert!(codex_display_pair(&unknown_mirror, &final_item));
        assert!(codex_display_pair(&final_item, &unknown_mirror));
        assert!(codex_display_pair(&final_mirror, &final_item));

        let mut another_mirror = mirror.clone();
        another_mirror.id = "another-commentary-mirror".into();
        assert!(!codex_display_pair(mirror, &another_mirror));
        let mut another_item = item.clone();
        another_item.id = "another-commentary-item-observation".into();
        another_item.turn_id = Some("native-commentary-b".into());
        assert_ne!(item.turn_id, another_item.turn_id);
        assert!(!codex_display_pair(item, &another_item));
        assert!(codex_display_pair(mirror, &another_item));
        assert_eq!(
            [item, &another_item]
                .into_iter()
                .filter(|candidate| codex_display_pair(mirror, candidate))
                .count(),
            2,
            "native item IDs remain separate ambiguous candidates"
        );

        let mut missing_log = mirror.clone();
        missing_log
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("log_path");
        assert!(codex_display_evidence(&missing_log).is_none());
        assert!(!codex_display_pair(&missing_log, item));
        let mut missing_turn = item.clone();
        missing_turn
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("provider_turn_id");
        assert!(codex_display_evidence(&missing_turn).is_none());
        assert!(!codex_display_pair(mirror, &missing_turn));
        let mut unidentified_item = item.clone();
        unidentified_item.turn_id = None;
        assert!(codex_display_evidence(&unidentified_item).is_none());
        assert!(!codex_display_pair(mirror, &unidentified_item));
        let mut completed_commentary = item.clone();
        completed_commentary.source = Some("item.completed".into());
        assert!(codex_display_evidence(&completed_commentary).is_none());

        let mut unbound_mirror = mirror.clone();
        let mut unbound_item = item.clone();
        for event in [&mut unbound_mirror, &mut unbound_item] {
            event
                .metadata
                .as_object_mut()
                .unwrap()
                .remove("provider_session_id");
        }
        assert!(codex_display_pair(&unbound_mirror, &unbound_item));
        unbound_item.metadata["provider_session_id"] = json!("native-session-a");
        assert!(!codex_display_pair(&unbound_mirror, &unbound_item));
    }

    #[test]
    fn codex_display_explicit_live_turn_is_not_overwritten_by_active_turn() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"answer","internal_chat_message_metadata_passthrough":{"turn_id":"turn-b"}}}"#,
            ],
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].metadata["provider_turn_id"], "turn-b");
    }

    #[test]
    fn codex_display_rejects_missing_or_conflicting_scope_and_source_evidence() {
        let (request, mirror) = codex_display_user_events("same request");
        for (key, value) in [
            ("provider_log", json!(false)),
            ("generated", json!(true)),
            ("log_path", Value::Null),
            ("log_path", json!("foreign.jsonl")),
            ("log_path", json!(" ")),
            ("provider_turn_id", Value::Null),
            ("provider_turn_id", json!("turn-b")),
            ("provider_turn_id", json!(12)),
            ("provider_session_id", json!("session-b")),
            ("provider_session_id", Value::Null),
            ("conversation_archive_id", json!("conversation-b")),
            ("conversation_archive_id", Value::Null),
            ("chat_source_epoch", json!("epoch-b")),
            ("chat_source_epoch", Value::Null),
            ("source_path", json!("foreign.jsonl")),
            ("raw_type", json!("message")),
            ("input_origin", json!("context_injection")),
            ("input_purpose", json!("internal")),
            ("request_root_id", Value::Null),
        ] {
            let mut incompatible = mirror.clone();
            incompatible.metadata[key] = value;
            assert!(!codex_display_pair(&request, &incompatible), "{key}");
        }
        for key in ["log_path", "provider_turn_id", "raw_type"] {
            let mut unbound_request = request.clone();
            let mut unbound_mirror = mirror.clone();
            unbound_request
                .metadata
                .as_object_mut()
                .unwrap()
                .remove(key);
            unbound_mirror.metadata.as_object_mut().unwrap().remove(key);
            assert!(codex_display_evidence(&unbound_request).is_none(), "{key}");
            assert!(!codex_display_pair(&unbound_request, &unbound_mirror));
        }
        let mut wrong_agent = mirror.clone();
        wrong_agent.session_id = "agent-2".into();
        assert!(!codex_display_pair(&request, &wrong_agent));
        let mut wrong_provider = mirror.clone();
        wrong_provider.provider = "pi".into();
        assert!(!codex_display_pair(&request, &wrong_provider));
        let mut wrong_kind = mirror.clone();
        wrong_kind.kind = AgentChatEventKind::ToolResult;
        assert!(!codex_display_pair(&request, &wrong_kind));
        let mut wrong_role = mirror.clone();
        wrong_role.role = Some(AgentChatRole::System);
        assert!(!codex_display_pair(&request, &wrong_role));
        let mut no_source = mirror.clone();
        no_source.source = None;
        assert!(!codex_display_pair(&request, &no_source));
    }

    #[test]
    fn codex_display_optional_native_session_requires_matching_positive_evidence() {
        let (mut request, mut mirror) = codex_display_user_events("same request");
        request
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("provider_session_id");
        mirror
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("provider_session_id");
        // A common positive log binding supports native logs without session
        // metadata. One supplied session must never be treated as two agreeing.
        assert!(codex_display_pair(&request, &mirror));
        request.metadata["provider_session_id"] = json!("native-session-a");
        assert!(!codex_display_pair(&request, &mirror));
        mirror.metadata["provider_session_id"] = json!("native-session-a");
        assert!(codex_display_pair(&request, &mirror));
    }

    #[test]
    fn codex_display_repeated_occurrences_are_candidates_not_identity_or_uniqueness() {
        let (request, mirror) = codex_display_user_events("repeated request");
        let mut repeated_request = request.clone();
        repeated_request.id = "another-physical-request".into();
        repeated_request.turn_id = Some("another-native-request".into());
        repeated_request.metadata["request_root_id"] = json!("another-native-request");
        repeated_request.sequence = Some(400);
        assert!(!codex_display_pair(&request, &repeated_request));
        assert!(!codex_display_pair(&mirror, &mirror));
        // The caller's indexed source/occurrence counts must refuse this
        // ambiguous bucket; a pure pair predicate cannot certify those counts.
        assert_eq!(
            [&request, &repeated_request]
                .into_iter()
                .filter(|candidate| codex_display_pair(candidate, &mirror))
                .count(),
            2
        );
        let mut another_turn = mirror.clone();
        another_turn.metadata["provider_turn_id"] = json!("turn-b");
        assert!(!codex_display_pair(&request, &another_turn));
    }

    #[test]
    fn codex_display_long_text_digest_survives_retention_and_rejects_equal_excerpts() {
        let prefix = "same long narrative ".repeat(20_000);
        let original = format!("{prefix}original suffix");
        let different = format!("{prefix}changed! suffix");
        let (request, mut mirror) = codex_display_user_events(&original);
        let (_, mut conflicting) = codex_display_user_events(&different);
        assert_eq!(request.metadata[CODEX_DISPLAY_TEXT_BYTES], original.len());
        assert_eq!(
            request.metadata[CODEX_DISPLAY_TEXT_BYTES],
            conflicting.metadata[CODEX_DISPLAY_TEXT_BYTES]
        );
        assert_ne!(
            request.metadata[CODEX_DISPLAY_TEXT_SHA256],
            conflicting.metadata[CODEX_DISPLAY_TEXT_SHA256]
        );
        let excerpt = &prefix[..256];
        for event in [&mut mirror, &mut conflicting] {
            event.text = None;
            event.metadata["text_excerpt"] = json!(excerpt);
            event.metadata["text_artifact_refs"] = json!(["artifacts/body.txt"]);
        }
        let restored: AgentChatEvent =
            serde_json::from_slice(&serde_json::to_vec(&mirror).unwrap()).unwrap();
        assert!(codex_display_pair(&request, &restored));
        assert!(!codex_display_pair(&request, &conflicting));
        // Reusing the same preview as text also relies on the complete digest.
        mirror.text = Some(excerpt.into());
        conflicting.text = Some(excerpt.into());
        assert!(codex_display_pair(&request, &mirror));
        assert!(!codex_display_pair(&request, &conflicting));
        mirror
            .metadata
            .as_object_mut()
            .unwrap()
            .remove(CODEX_DISPLAY_TEXT_SHA256);
        mirror
            .metadata
            .as_object_mut()
            .unwrap()
            .remove(CODEX_DISPLAY_TEXT_BYTES);
        assert!(!codex_display_pair(&request, &mirror));
    }

    #[test]
    fn codex_display_digest_rejects_incomplete_invalid_or_conflicting_full_body_evidence() {
        let (request, mirror) = codex_display_user_events("abc");
        for (key, value) in [
            (CODEX_DISPLAY_TEXT_SHA256, json!("not-a-digest")),
            (CODEX_DISPLAY_TEXT_SHA256, Value::Null),
            (CODEX_DISPLAY_TEXT_BYTES, json!(0)),
            (CODEX_DISPLAY_TEXT_BYTES, json!("3")),
            (CODEX_DISPLAY_TEXT_BYTES, Value::Null),
        ] {
            let mut corrupt = mirror.clone();
            corrupt.metadata[key] = value;
            assert!(codex_display_evidence(&corrupt).is_none(), "{key}");
        }
        let mut changed_body = mirror.clone();
        changed_body.text = Some("abd".into());
        assert!(!codex_display_pair(&request, &changed_body));
        let mut old = mirror.clone();
        old.metadata
            .as_object_mut()
            .unwrap()
            .remove(CODEX_DISPLAY_TEXT_SHA256);
        old.metadata
            .as_object_mut()
            .unwrap()
            .remove(CODEX_DISPLAY_TEXT_BYTES);
        assert!(codex_display_pair(&request, &old));
        old.text = Some("different".into());
        assert!(!codex_display_pair(&request, &old));
    }

    #[test]
    fn claude_tool_roots_keep_the_newest_within_the_bound() {
        let mut state = TranscriptNormalizationState::default();
        // A root saved before roots carried a sequence is evicted first.
        state.tool_request_roots.insert(
            "legacy".to_string(),
            ToolRequestRootState {
                request_root_id: None,
                is_skill: false,
                observed_sequence: 0,
            },
        );
        let tool_count = MAX_TOOL_REQUEST_ROOTS + 5;
        let tool_calls = (0..tool_count)
            .map(|index| {
                format!(
                    r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"tool_use","name":"Bash","id":"call-{index}","input":{{"command":"true"}}}}]}}}}"#
                )
            })
            .collect::<Vec<_>>();

        normalize_chat_lines_with_state(
            "agent-1",
            "claude",
            tool_calls.iter(),
            &mut state,
            false,
            true,
        )
        .expect("normalize more tool calls than the saved-state bound");

        assert_eq!(state.tool_request_roots.len(), MAX_TOOL_REQUEST_ROOTS);
        assert!(!state.tool_request_roots.contains_key("legacy"));
        for evicted in 0..5 {
            assert!(!state
                .tool_request_roots
                .contains_key(&format!("call-{evicted}")));
        }
        assert!(state.tool_request_roots.contains_key("call-5"));
        assert!(state
            .tool_request_roots
            .contains_key(&format!("call-{}", tool_count - 1)));
        state
            .validate_serialized_size()
            .expect("bounded roots stay within the saved-state byte limit");
    }

    fn claude_tool_use(tool_id: &str, name: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{tool_id}","name":"{name}","input":{{}}}}]}}}}"#
        )
    }

    fn claude_skill_context(tool_id: &str) -> String {
        format!(
            r#"{{"type":"user","isMeta":true,"parent_tool_use_id":"{tool_id}","uuid":"context-{tool_id}","message":{{"role":"user","content":[{{"type":"text","text":"Base directory for this skill"}}]}}}}"#
        )
    }

    /// Request A starts a Skill call, request B makes `later_calls` more tool
    /// calls, and the state is saved and restored before the Skill's context
    /// arrives.
    fn skill_context_after_resume(later_calls: usize) -> AgentChatEvent {
        let mut first = vec![
            r#"{"type":"user","uuid":"request-a","message":{"role":"user","content":"First request."}}"#
                .to_string(),
            claude_tool_use("skill-a", "Skill"),
            r#"{"type":"user","uuid":"request-b","message":{"role":"user","content":"Second request."}}"#
                .to_string(),
        ];
        first.extend(
            (0..later_calls).map(|index| claude_tool_use(&format!("call-{index}"), "Bash")),
        );
        let mut state = TranscriptNormalizationState::default();
        normalize_chat_lines_with_state("agent-1", "claude", first.iter(), &mut state, false, true)
            .expect("normalize the requests");
        let mut resumed: TranscriptNormalizationState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        let mut events = normalize_chat_lines_with_state(
            "agent-1",
            "claude",
            [claude_skill_context("skill-a")].iter(),
            &mut resumed,
            false,
            true,
        )
        .expect("normalize the late Skill context");
        assert_eq!(events.len(), 1);
        events.remove(0)
    }

    #[test]
    fn claude_skill_context_keeps_its_request_across_resume() {
        let event = skill_context_after_resume(3);
        assert_eq!(event.metadata["input_origin"], "context_injection");
        assert_eq!(event.metadata["input_purpose"], "skill");
        assert_eq!(event.metadata["request_root_id"], "request-a");
        assert_eq!(event.metadata["causal_ref"], "provider:tool_use:skill-a");
    }

    #[test]
    fn claude_skill_context_after_eviction_is_not_given_the_current_request() {
        let event = skill_context_after_resume(MAX_TOOL_REQUEST_ROOTS);
        assert_eq!(event.metadata["input_origin"], "context_injection");
        assert_eq!(event.metadata["causal_ref"], "provider:tool_use:skill-a");
        assert_ne!(event.metadata["request_root_id"], "request-b");
        assert!(event.metadata.get("request_root_id").is_none());
    }

    #[test]
    fn near_cap_legacy_tool_roots_resume_without_growth_and_compact_to_fit() {
        // A state saved before roots carried a sequence, close to the byte cap.
        let mut saved = serde_json::to_value(TranscriptNormalizationState::default()).unwrap();
        let roots = saved["tool_request_roots"].as_object_mut().unwrap();
        for index in 0..MAX_TOOL_REQUEST_ROOTS {
            roots.insert(
                format!("{index:04}{}", "x".repeat(956)),
                serde_json::json!({ "request_root_id": "request-a", "is_skill": false }),
            );
        }
        let saved = serde_json::to_vec(&saved).unwrap();
        // Writing a zero sequence back for every root would pass the cap.
        assert!(saved.len() <= MAX_NORMALIZATION_STATE_BYTES);
        assert!(saved.len() + 22 * MAX_TOOL_REQUEST_ROOTS > MAX_NORMALIZATION_STATE_BYTES);

        let mut state: TranscriptNormalizationState = serde_json::from_slice(&saved).unwrap();
        assert_eq!(serde_json::to_vec(&state).unwrap().len(), saved.len());
        normalize_chat_lines_with_state(
            "agent-1",
            "claude",
            [r#"{"type":"assistant","message":{"content":[{"type":"text","text":"No tools."}]}}"#]
                .iter(),
            &mut state,
            false,
            true,
        )
        .expect("a batch without tool calls resumes the legacy state");

        // A new root that alone overflows the remaining budget evicts legacy
        // roots by bytes, oldest first, instead of rejecting the state.
        let large_id = format!("new-{}", "y".repeat(20_000));
        normalize_chat_lines_with_state(
            "agent-1",
            "claude",
            [claude_tool_use(&large_id, "Bash")].iter(),
            &mut state,
            false,
            true,
        )
        .expect("the bounded cache compacts to fit");
        assert!(serde_json::to_vec(&state).unwrap().len() <= MAX_NORMALIZATION_STATE_BYTES);
        assert!(state.tool_request_roots.contains_key(&large_id));
        assert!(state.tool_request_roots.len() < MAX_TOOL_REQUEST_ROOTS);
    }

    #[test]
    fn codex_tool_ids_survive_many_chunks_and_restart_without_tool_root_cache() {
        let tool_count = MAX_TOOL_REQUEST_ROOTS + 1;
        let tool_calls = (0..tool_count)
            .map(|index| {
                format!(
                    r#"{{"type":"response_item","payload":{{"type":"custom_tool_call","name":"shell_command","call_id":"call-{index}","input":{{"command":"true"}}}}}}"#
                )
            })
            .collect::<Vec<_>>();
        let tool_results = (0..tool_count)
            .map(|index| {
                format!(
                    r#"{{"type":"response_item","payload":{{"type":"custom_tool_call_output","call_id":"call-{index}","output":"passed"}}}}"#
                )
            })
            .collect::<Vec<_>>();

        let mut state = TranscriptNormalizationState::default();
        let mut events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            tool_calls.iter(),
            &mut state,
            false,
            true,
        )
        .expect("normalize Codex tool calls without a correlation cache");
        assert!(state.tool_request_roots.is_empty());

        let serialized = serde_json::to_string(&state).expect("serialize Codex continuation state");
        let mut restored: TranscriptNormalizationState =
            serde_json::from_str(&serialized).expect("restore Codex continuation state");
        events.extend(
            normalize_chat_lines_with_state(
                "agent-1",
                "codex",
                tool_results.iter(),
                &mut restored,
                false,
                true,
            )
            .expect("normalize Codex tool results after restart"),
        );

        assert_eq!(events.len(), tool_count * 2);
        assert!(restored.tool_request_roots.is_empty());
        for call_id in ["call-0", "call-1024"] {
            assert!(events.iter().any(|event| {
                event.kind == AgentChatEventKind::ToolCall
                    && event.turn_id.as_deref() == Some(call_id)
            }));
            assert!(events.iter().any(|event| {
                event.kind == AgentChatEventKind::ToolResult
                    && event.turn_id.as_deref() == Some(call_id)
            }));
        }
    }

    #[test]
    fn codex_context_for_next_turn_survives_boundary_after_restart() {
        let mut state = TranscriptNormalizationState::default();
        let first_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"assistant-a","role":"assistant","content":[{"type":"output_text","text":"Turn A answer"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"context-b","role":"user","content":[{"type":"input_text","text":"Turn B context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["agents_md.instructions"]}}}"#,
            ],
            &mut state,
            false,
            true,
        )
        .expect("hold turn A rows and early turn B context");
        assert!(first_events.is_empty());

        let persisted = serde_json::to_string(&state).expect("persist before turn boundary");
        let mut restored: TranscriptNormalizationState =
            serde_json::from_str(&persisted).expect("restore before turn boundary");
        let boundary_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [r#"{"type":"turn_context","payload":{"turn_id":"turn-b"}}"#],
            &mut restored,
            false,
            true,
        )
        .expect("release turn A rows and retain turn B context");

        assert_eq!(boundary_events.len(), 2);
        assert_eq!(boundary_events[0].text.as_deref(), Some("Turn A context"));
        assert_eq!(boundary_events[0].role, Some(AgentChatRole::System));
        assert!(boundary_events[0].metadata.get("request_root_id").is_none());
        assert_eq!(boundary_events[1].text.as_deref(), Some("Turn A answer"));
        assert_eq!(boundary_events[0].metadata["provider_turn_id"], "turn-a");
        assert!(restored.has_pending_events());
        assert_eq!(restored.pending_context_indices.len(), 1);
        assert_eq!(
            restored.pending_events[restored.pending_context_indices[0]]
                .text
                .as_deref(),
            Some("Turn B context")
        );

        let persisted = serde_json::to_string(&restored).expect("persist turn B context");
        let mut restored: TranscriptNormalizationState =
            serde_json::from_str(&persisted).expect("restore turn B context");
        let request_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [r#"{"type":"response_item","payload":{"type":"message","id":"request-b","role":"user","content":[{"type":"input_text","text":"Turn B request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["user.text"]}}}"#],
            &mut restored,
            false,
            true,
        )
        .expect("bind retained context to turn B input");

        assert_eq!(request_events.len(), 2);
        assert_eq!(request_events[0].text.as_deref(), Some("Turn B context"));
        assert_eq!(request_events[0].metadata["request_root_id"], "request-b");
        assert_eq!(request_events[1].metadata["request_root_id"], "request-b");
        assert!(!restored.has_pending_events());
    }

    #[test]
    fn codex_distinct_turn_context_releases_pending_events_across_batches_and_retries() {
        let first_batch = [
            r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"assistant-a","role":"assistant","content":[{"type":"output_text","text":"Turn A assistant"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"call-a","name":"shell_command","input":{"command":"true"}}}"#,
        ];
        let mut first_state = TranscriptNormalizationState::default();
        let first_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            first_batch,
            &mut first_state,
            false,
            true,
        )
        .expect("normalize first batch");
        assert!(first_events.is_empty());
        assert!(first_state.has_pending_events());

        let persisted = serde_json::to_string(&first_state).expect("persist continuation state");
        let restored: TranscriptNormalizationState =
            serde_json::from_str(&persisted).expect("restore continuation state");
        let second_batch = [
            r#"{"type":"turn_context","payload":{"turn_id":"turn-b"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"request-b","role":"user","content":[{"type":"input_text","text":"Turn B request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["user.text"]}}}"#,
        ];
        let mut second_state = restored.clone();
        let second_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            second_batch,
            &mut second_state,
            false,
            true,
        )
        .expect("normalize second batch");
        let mut retry_state = restored;
        let retry_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            second_batch,
            &mut retry_state,
            false,
            true,
        )
        .expect("retry second batch from the same persisted state");

        assert_eq!(retry_events, second_events);
        assert_eq!(retry_state, second_state);
        assert_eq!(second_events.len(), 4);
        assert_eq!(second_events[0].text.as_deref(), Some("Turn A context"));
        assert_eq!(second_events[0].role, Some(AgentChatRole::System));
        assert_eq!(
            second_events[0].metadata["input_origin"],
            "context_injection"
        );
        assert_eq!(second_events[0].metadata["provider_turn_id"], "turn-a");
        assert!(second_events[0].metadata.get("request_root_id").is_none());
        assert_eq!(second_events[0].id, "agent-1:2");
        assert_eq!(second_events[1].text.as_deref(), Some("Turn A assistant"));
        assert_eq!(second_events[1].id, "agent-1:3");
        assert_eq!(second_events[2].kind, AgentChatEventKind::ToolCall);
        assert_eq!(second_events[2].turn_id.as_deref(), Some("call-a"));
        assert_eq!(second_events[2].id, "agent-1:4");
        assert_eq!(second_events[3].text.as_deref(), Some("Turn B request"));
        assert_eq!(second_events[3].metadata["request_root_id"], "request-b");
        assert_eq!(second_events[3].id, "agent-1:6");
        assert!(!second_state.has_pending_events());
    }

    #[test]
    fn codex_repeated_same_turn_context_keeps_pending_binding_possible() {
        let mut state = TranscriptNormalizationState::default();
        let first_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
            ],
            &mut state,
            false,
            true,
        )
        .expect("normalize context before the request");
        assert!(first_events.is_empty());

        let events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"request-a","role":"user","content":[{"type":"input_text","text":"Turn A request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["user.text"]}}}"#,
            ],
            &mut state,
            false,
            true,
        )
        .expect("same-turn context remains eligible for binding");

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].text.as_deref(), Some("Turn A context"));
        assert_eq!(events[0].metadata["request_root_id"], "request-a");
        assert_eq!(
            events[0].metadata["causal_ref"],
            "provider:message:context-a"
        );
        assert_eq!(events[1].text.as_deref(), Some("Turn A request"));
        assert!(!state.has_pending_events());
    }

    #[test]
    fn codex_startup_fixture_context_before_turn_context_binds_after_restart() {
        let lines = include_str!("codex/tests/fixtures/startup-host-context.jsonl")
            .lines()
            .collect::<Vec<_>>();
        let mut state = TranscriptNormalizationState::default();
        let first_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            lines[..4].iter().copied(),
            &mut state,
            false,
            true,
        )
        .expect("normalize startup context before its turn context");
        assert!(first_events.is_empty());
        assert!(state.has_pending_events());
        assert_eq!(state.codex_provider_turn_id, None);

        let persisted = serde_json::to_string(&state).expect("persist pending startup context");
        let mut restored: TranscriptNormalizationState =
            serde_json::from_str(&persisted).expect("restore pending startup context");
        let request = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": "startup-request",
                "role": "user",
                "content": [{"type": "input_text", "text": "Inspect the startup state."}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "auto-compact-1",
                    "content_item_kinds": ["user.text"],
                },
            },
        })
        .to_string();
        let second_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [lines[4], request.as_str()],
            &mut restored,
            false,
            true,
        )
        .expect("match startup context with the later same-turn input");

        assert_eq!(second_events.len(), 2);
        assert_eq!(
            second_events[0].text.as_deref(),
            Some("# AGENTS.md instructions\nSanitized host instructions.")
        );
        assert_eq!(
            second_events[0].metadata["provider_turn_id"],
            "auto-compact-1"
        );
        assert_eq!(
            second_events[0].metadata["request_root_id"],
            "startup-request"
        );
        assert_eq!(
            second_events[1].metadata["request_root_id"],
            "startup-request"
        );
        assert!(!restored.has_pending_events());
    }

    #[test]
    fn codex_input_turn_identity_filters_pending_context_with_same_turn_control() {
        let context = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": "context-a",
                "role": "user",
                "content": [{"type": "input_text", "text": "Turn A context"}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-a",
                    "content_item_kinds": ["agents_md.instructions"],
                },
            },
        })
        .to_string();
        let turn_a_input = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": "request-a",
                "role": "user",
                "content": [{"type": "input_text", "text": "Turn A request"}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-a",
                    "content_item_kinds": ["user.text"],
                },
            },
        })
        .to_string();
        let turn_b_input = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": "request-b",
                "role": "user",
                "content": [{"type": "input_text", "text": "Turn B request"}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-b",
                    "content_item_kinds": ["user.text"],
                },
            },
        })
        .to_string();

        let mut distinct_state = TranscriptNormalizationState::default();
        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                context.as_str(),
            ],
            &mut distinct_state,
            false,
            true,
        )
        .expect("hold turn A context");
        let distinct_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [turn_b_input.as_str()],
            &mut distinct_state,
            false,
            true,
        )
        .expect("release incompatible context before turn B input");

        assert_eq!(distinct_events.len(), 2);
        assert_eq!(distinct_events[0].text.as_deref(), Some("Turn A context"));
        assert_eq!(distinct_events[0].metadata["provider_turn_id"], "turn-a");
        assert!(distinct_events[0].metadata.get("request_root_id").is_none());
        assert_eq!(distinct_events[0].role, Some(AgentChatRole::System));
        assert_eq!(distinct_events[1].metadata["request_root_id"], "request-b");
        assert!(!distinct_state.has_pending_events());

        let mut same_state = TranscriptNormalizationState::default();
        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                context.as_str(),
            ],
            &mut same_state,
            false,
            true,
        )
        .expect("hold same-turn context");
        let same_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [turn_a_input.as_str()],
            &mut same_state,
            false,
            true,
        )
        .expect("bind matching context to turn A input");
        assert_eq!(same_events.len(), 2);
        assert_eq!(same_events[0].metadata["request_root_id"], "request-a");
        assert_eq!(same_events[1].metadata["request_root_id"], "request-a");
        assert!(!same_state.has_pending_events());
    }

    #[test]
    fn codex_missing_or_ambiguous_turn_id_releases_prior_pending_context() {
        for boundary in [
            r#"{"type":"turn_context","payload":{"root_turn_id":"turn-b"}}"#,
            r#"{"type":"turn_context","turn_id":"turn-b","payload":{"turn_id":"turn-c"}}"#,
        ] {
            let mut state = TranscriptNormalizationState::default();
            normalize_chat_lines_with_state(
                "agent-1",
                "codex",
                [
                    r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
                    r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
                ],
                &mut state,
                false,
                true,
            )
            .expect("normalize initial pending context");

            let events = normalize_chat_lines_with_state(
                "agent-1",
                "codex",
                [
                    boundary,
                    r#"{"type":"event_msg","payload":{"type":"user_message","message":"Unbound next request"}}"#,
                ],
                &mut state,
                false,
                true,
            )
            .expect("ambiguous turn context is a boundary");

            assert_eq!(events.len(), 2);
            assert_eq!(events[0].text.as_deref(), Some("Turn A context"));
            assert_eq!(events[0].metadata["provider_turn_id"], "turn-a");
            assert!(events[0].metadata.get("request_root_id").is_none());
            assert_eq!(events[1].text.as_deref(), Some("Unbound next request"));
            assert_ne!(
                events[0].metadata.get("request_root_id"),
                events[1].metadata.get("request_root_id")
            );
            assert!(!state.has_pending_events());
        }
    }

    #[test]
    fn non_claude_normalization_clears_legacy_tool_roots_without_other_state_loss() {
        let mut state = TranscriptNormalizationState {
            next_sequence: 19,
            request_root_id: Some("request-root".to_string()),
            codex_provider_turn_id: Some("codex-turn".to_string()),
            codex_user_mirror_pending: true,
            pending_events: vec![one(
                "codex",
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"pending request"}}"#,
            )],
            pending_context_indices: vec![0],
            ..TranscriptNormalizationState::default()
        };
        state
            .seen_gemini_messages
            .insert("seen-message".to_string());
        state.tool_request_roots.insert(
            "legacy-tool".to_string(),
            ToolRequestRootState {
                request_root_id: Some("request-root".to_string()),
                is_skill: true,
                observed_sequence: 0,
            },
        );
        let mut expected = state.clone();
        expected.tool_request_roots.clear();

        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            std::iter::empty::<&str>(),
            &mut state,
            false,
            true,
        )
        .expect("clear legacy Codex tool roots");

        assert_eq!(state, expected);
    }

    #[test]
    fn codex_drops_raw_line_metadata_while_claude_keeps_it_for_stable_ids() {
        let mut codex_state = TranscriptNormalizationState::default();
        let codex_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [r#"{"type":"event_msg","payload":{"type":"user_message","message":"request"}}"#],
            &mut codex_state,
            true,
            true,
        )
        .expect("normalize Codex line");
        assert_eq!(codex_events.len(), 1);
        assert!(codex_events[0]
            .metadata
            .get(PROVIDER_RAW_LINE_METADATA_KEY)
            .is_none());

        let mut claude_state = TranscriptNormalizationState::default();
        let claude_events = normalize_chat_lines_with_state(
            "agent-1",
            "claude",
            [r#"{"type":"user","message":{"role":"user","content":"request"}}"#],
            &mut claude_state,
            true,
            true,
        )
        .expect("normalize Claude line");
        assert_eq!(claude_events.len(), 1);
        assert!(claude_events[0]
            .metadata
            .get(PROVIDER_RAW_LINE_METADATA_KEY)
            .is_some());
    }

    #[test]
    fn codex_upgrade_compacts_persisted_raw_lines_before_state_size_check() {
        let mut pending = one(
            "codex",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"pending"}}"#,
        );
        set_metadata_string(
            &mut pending.metadata,
            PROVIDER_RAW_LINE_METADATA_KEY,
            &"x".repeat(MAX_NORMALIZATION_STATE_BYTES),
        );
        let state = TranscriptNormalizationState {
            pending_events: vec![pending],
            ..TranscriptNormalizationState::default()
        };
        let persisted = serde_json::to_vec(&state).expect("persist legacy continuation state");
        let mut restored: TranscriptNormalizationState =
            serde_json::from_slice(&persisted).expect("restore legacy continuation state");

        normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            std::iter::empty::<&str>(),
            &mut restored,
            false,
            true,
        )
        .expect("legacy raw-line metadata is removed before enforcing the state cap");

        assert_eq!(restored.pending_events.len(), 1);
        assert!(restored.pending_events[0]
            .metadata
            .get(PROVIDER_RAW_LINE_METADATA_KEY)
            .is_none());
    }

    #[test]
    fn codex_continuation_state_byte_limit_still_rejects_large_live_state() {
        let mut pending = one(
            "codex",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"pending"}}"#,
        );
        pending.text = Some("x".repeat(MAX_NORMALIZATION_STATE_BYTES));
        let mut state = TranscriptNormalizationState {
            pending_events: vec![pending],
            ..TranscriptNormalizationState::default()
        };

        let error = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            std::iter::empty::<&str>(),
            &mut state,
            false,
            true,
        )
        .expect_err("large live continuation state remains over the cap");

        assert!(error.contains("continuation-state byte limit exceeded"));
    }

    #[test]
    fn codex_message_tool_and_approval_events_are_normalized() {
        let message = one(
            "codex",
            r#"{"type":"response_item","turn_id":"turn-1","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Codex answer"}]}}"#,
        );
        assert_eq!(message.kind, AgentChatEventKind::Message);
        assert_eq!(message.role, Some(AgentChatRole::Assistant));
        assert_eq!(message.text.as_deref(), Some("Codex answer"));
        assert_eq!(message.turn_id.as_deref(), Some("turn-1"));

        let tool = one(
            "codex",
            r#"{"type":"event_msg","payload":{"type":"exec_command_begin","command":"npm test","turn_id":"turn-1"}}"#,
        );
        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.command.as_deref(), Some("npm test"));
        assert_eq!(tool.status, Some(AgentChatStatus::Running));

        let approval = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell_command","arguments":"{\"command\":\"git status\",\"sandbox_permissions\":\"require_escalated\",\"justification\":\"Need git status\"}"}}"#,
        );
        assert_eq!(approval.kind, AgentChatEventKind::ToolCall);
        assert_eq!(approval.title.as_deref(), Some("shell_command"));
        assert_eq!(approval.status, Some(AgentChatStatus::ActionRequired));
        assert_eq!(approval.command.as_deref(), Some("git status"));
        assert_eq!(approval.text.as_deref(), Some("Need git status"));
        assert_eq!(approval.metadata["raw_type"], "function_call");
        assert_eq!(approval.metadata["tool_name"], "shell_command");
    }

    #[test]
    fn codex_response_item_user_context_attaches_to_the_canonical_request() {
        let lines = [
            r#"{"type":"response_item","payload":{"type":"message","id":"context-1","role":"user","content":[{"type":"input_text","text":"Host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"context-2","role":"user","content":[{"type":"input_text","text":"Skill context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Inspect the archive."}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"context-3","role":"user","content":[{"type":"input_text","text":"More host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#,
        ];

        let events = normalize_chat_lines("agent-1", "codex", lines);
        assert_eq!(events.len(), 4);
        assert!(events[..2].iter().all(|event| {
            event.metadata["input_origin"] == "context_injection"
                && event.metadata["input_purpose"] == "context"
                && event.metadata["context_observation"] == "provider_native"
                && event.metadata["request_root_id"] == "agent-1:3"
                && event.metadata["provider_turn_id"] == "codex-turn-1"
        }));
        assert_eq!(
            events[0].metadata["causal_ref"],
            "provider:message:context-1"
        );
        assert_eq!(events[2].role, Some(AgentChatRole::User));
        assert_eq!(events[2].metadata["input_origin"], "human_input");
        assert_eq!(events[2].metadata["context_observation"], "provider_native");
        assert_eq!(events[2].metadata["request_root_id"], "agent-1:3");
        assert_eq!(events[3].metadata["request_root_id"], "agent-1:3");
    }

    #[test]
    fn codex_explicit_user_content_is_not_treated_as_context() {
        let message = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"message","id":"native-request","role":"user","content":[{"type":"input_text","text":"Run the archive check."}],"internal_chat_message_metadata_passthrough":{"turn_id":"native-turn","content_item_kinds":["user.text"]}}}"#,
        );

        assert_eq!(message.role, Some(AgentChatRole::User));
        assert_eq!(message.turn_id.as_deref(), Some("native-request"));
        assert_eq!(message.metadata["input_origin"], "human_input");
        assert_eq!(message.metadata["input_purpose"], "request");
        assert_eq!(message.metadata["provider_turn_id"], "native-turn");
    }

    #[test]
    fn codex_user_mirror_inherits_the_current_native_turn_identity() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            include_str!("fixtures/codex-user-input-mirror.jsonl").lines(),
        );

        let users = events
            .iter()
            .filter(|event| event.role == Some(AgentChatRole::User))
            .collect::<Vec<_>>();
        assert_eq!(users.len(), 2);
        assert!(users.iter().all(|event| {
            event.metadata["input_origin"] == "human_input"
                && event.metadata["input_purpose"] == "request"
                && event.metadata["provider_turn_id"] == "provider-turn-a"
        }));
        assert_eq!(users[0].source.as_deref(), Some("response_item"));
        assert_eq!(users[1].source.as_deref(), Some("event_msg"));
        assert_eq!(users[0].text, users[1].text);
        assert_eq!(
            users[0].metadata["request_root_id"],
            users[1].metadata["request_root_id"]
        );
        assert_eq!(
            users[1].metadata["provider_mirror_request_root_ids"][0],
            "msg:provider-turn-a"
        );
    }

    #[test]
    fn codex_user_mirror_requires_exact_preceding_request_across_state_restart() {
        let mut state = TranscriptNormalizationState::default();
        let first = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"provider-turn-a"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"native-request-a","role":"user","content":[{"type":"input_text","text":"Inspect the archive."}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-a","content_item_kinds":["user.text"]}}}"#,
            ],
            &mut state,
            false,
            true,
        )
        .expect("normalize response_item request");
        let expected_root = first
            .iter()
            .find(|event| event.role == Some(AgentChatRole::User))
            .expect("response_item user request")
            .metadata["request_root_id"]
            .as_str()
            .expect("response_item request root")
            .to_string();

        let mut restored: TranscriptNormalizationState =
            serde_json::from_str(&serde_json::to_string(&state).expect("serialize state"))
                .expect("restore state");
        let mirror = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [r#"{"type":"event_msg","payload":{"type":"user_message","message":"Inspect the archive."}}"#],
            &mut restored,
            true,
            true,
        )
        .expect("normalize matching event_msg mirror");
        assert_eq!(mirror.len(), 1);
        assert_eq!(mirror[0].metadata["request_root_id"], expected_root);
        assert_eq!(mirror[0].metadata["provider_turn_id"], "provider-turn-a");

        let mut unbound_state = TranscriptNormalizationState {
            request_root_id: Some("active-request-root".to_string()),
            codex_provider_turn_id: Some("provider-turn-a".to_string()),
            codex_user_mirror_pending: true,
            ..TranscriptNormalizationState::default()
        };
        let unbound = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [r#"{"type":"event_msg","payload":{"type":"user_message","message":"Inspect the archive."}}"#],
            &mut unbound_state,
            true,
            true,
        )
        .expect("normalize unbound event_msg user message");
        assert_ne!(
            unbound[0].metadata["request_root_id"],
            "active-request-root"
        );
        assert_eq!(
            unbound_state.request_root_id.as_deref(),
            Some("active-request-root")
        );
        assert!(unbound_state.codex_user_mirror_identity.is_none());
    }

    #[test]
    fn codex_user_event_msg_with_changed_text_cannot_reuse_request_root() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            [
                r#"{"type":"turn_context","payload":{"turn_id":"provider-turn-a"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"native-request-a","role":"user","content":[{"type":"input_text","text":"Inspect the archive."}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-a","content_item_kinds":["user.text"]}}}"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Inspect another archive."}}"#,
            ],
        );
        let users = events
            .iter()
            .filter(|event| event.role == Some(AgentChatRole::User))
            .collect::<Vec<_>>();

        assert_eq!(users.len(), 2);
        assert_ne!(
            users[0].metadata["request_root_id"],
            users[1].metadata["request_root_id"]
        );
    }

    #[test]
    fn codex_assistant_mirror_and_final_item_keep_native_turn_context() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            [
                r#"{"type":"response_item","payload":{"type":"message","id":"request-a","role":"user","content":[{"type":"input_text","text":"Reply with the marker."}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-a","content_item_kinds":["user.text"]}}}"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Reply with the marker."}}"#,
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"same final answer"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","id":"answer-a","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"same final answer"}],"internal_chat_message_metadata_passthrough":{"turn_id":"provider-turn-a"}}}"#,
            ],
        );
        let assistants = events
            .iter()
            .filter(|event| event.role == Some(AgentChatRole::Assistant))
            .collect::<Vec<_>>();

        assert_eq!(assistants.len(), 2);
        assert_eq!(assistants[0].source.as_deref(), Some("event_msg"));
        assert_eq!(assistants[0].turn_id, None);
        assert_eq!(
            assistants[0].metadata["provider_turn_id"],
            "provider-turn-a"
        );
        assert_eq!(assistants[1].source.as_deref(), Some("response_item"));
        assert_eq!(assistants[1].turn_id.as_deref(), Some("answer-a"));
        assert_eq!(
            assistants[1].metadata["provider_turn_id"],
            "provider-turn-a"
        );
        assert_eq!(assistants[1].metadata["provider_phase"], "final_answer");
    }

    #[test]
    fn codex_retained_delivery_fixture_binds_turn_context_to_identityless_mirrors() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            include_str!("fixtures/codex-real-delivery-mirror.jsonl").lines(),
        );
        let assistants = events
            .iter()
            .filter(|event| event.role == Some(AgentChatRole::Assistant))
            .collect::<Vec<_>>();

        assert_eq!(assistants.len(), 2);
        assert_eq!(assistants[0].source.as_deref(), Some("event_msg"));
        assert_eq!(
            assistants[0].metadata["provider_turn_id"],
            "01a0a1e5-2f6d-7530-bebc-f44c8c299bb7"
        );
        assert_eq!(assistants[1].source.as_deref(), Some("response_item"));
        assert_eq!(assistants[1].metadata["provider_phase"], "final_answer");
    }

    #[test]
    fn codex_missing_turn_context_clears_previous_native_binding() {
        let events = normalize_chat_lines(
            "agent-1",
            "codex",
            include_str!("fixtures/codex-missing-turn-context.jsonl").lines(),
        );
        let assistants = events
            .iter()
            .filter(|event| event.role == Some(AgentChatRole::Assistant))
            .collect::<Vec<_>>();

        assert_eq!(assistants.len(), 1);
        assert_eq!(assistants[0].source.as_deref(), Some("event_msg"));
        assert!(assistants[0].metadata.get("provider_turn_id").is_none());
    }

    #[test]
    fn codex_explicit_context_content_kinds_remain_context() {
        let message = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"message","id":"native-context","role":"user","content":[{"type":"input_text","text":"Workspace instructions."}],"internal_chat_message_metadata_passthrough":{"turn_id":"native-turn","content_item_kinds":["agents_md.instructions","environments.environment_context"]}}}"#,
        );

        assert_eq!(message.role, Some(AgentChatRole::User));
        assert_eq!(message.metadata["input_origin"], "context_injection");
        assert_eq!(message.metadata["input_purpose"], "context");
        assert_eq!(message.metadata["provider_turn_id"], "native-turn");
    }

    #[test]
    fn codex_unknown_or_mixed_content_kinds_remain_context() {
        for content_item_kinds in [
            vec!["user.future"],
            vec!["user.text", "agents_md.instructions"],
        ] {
            let payload = json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "Unclassified content."}],
                "internal_chat_message_metadata_passthrough": {
                    "content_item_kinds": content_item_kinds,
                },
            });

            assert!(codex_response_item_user_context(
                &payload,
                "response_item",
                &AgentChatRole::User,
            ));
        }
    }

    #[test]
    fn codex_assistant_memory_citation_is_not_visible_chat_text() {
        let message = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Answer for the user.\n\n<oai-mem-citation>\n<citation_entries>\nMEMORY.md:1-1|note=[internal]\n</citation_entries>\n</oai-mem-citation>"}]}}"#,
        );

        assert_eq!(message.text.as_deref(), Some("Answer for the user."));
    }

    #[test]
    fn codex_tool_call_input_object_exposes_command() {
        let tool = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"shell_command","input":{"command":"Get-ChildItem src-tauri","sandbox_permissions":"read-only"}}}"#,
        );

        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.title.as_deref(), Some("shell_command"));
        assert_eq!(tool.command.as_deref(), Some("Get-ChildItem src-tauri"));
        assert_eq!(tool.language.as_deref(), Some("shell"));
        assert_eq!(tool.metadata["tool_name"], "shell_command");
    }

    #[test]
    fn codex_exec_tool_call_normalizes_cmd_as_the_command() {
        let tool = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{\"cmd\":\"rg -n AgentChatView src/features\"}"}}"#,
        );

        assert_eq!(tool.title.as_deref(), Some("exec"));
        assert_eq!(
            tool.command.as_deref(),
            Some("rg -n AgentChatView src/features")
        );
        assert_eq!(tool.language.as_deref(), Some("shell"));
        assert_eq!(
            tool.metadata["tool_input"]["cmd"],
            "rg -n AgentChatView src/features"
        );
    }

    #[test]
    fn pi_tool_execution_start_normalizes_command_from_tool_input() {
        let tool = one(
            "pi",
            r#"{"type":"tool_execution_start","toolName":"exec","toolCallId":"call-1","args":{"cmd":"npm test -- chat"}}"#,
        );

        assert_eq!(tool.command.as_deref(), Some("npm test -- chat"));
        assert_eq!(tool.language.as_deref(), Some("shell"));
    }

    #[test]
    fn codex_apply_patch_tool_call_preserves_raw_patch_input() {
        let tool = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: src-tauri/src/state/conversation_archive/turns.rs\n@@\n-old\n+new\n*** End Patch"}}"#,
        );

        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.title.as_deref(), Some("apply_patch"));
        assert_eq!(tool.text, None);
        assert_eq!(
            tool.metadata["tool_input_text"],
            "*** Begin Patch\n*** Update File: src-tauri/src/state/conversation_archive/turns.rs\n@@\n-old\n+new\n*** End Patch"
        );
    }

    #[test]
    fn codex_subagent_notifications_are_hidden_and_results_are_summarized() {
        assert!(normalize_chat_line(
            "agent-1",
            "codex",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"<subagent_notification>\n{\"agent_path\":\"agent-1\",\"status\":{\"completed\":\"The subagent was spawned successfully.\"}}\n</subagent_notification>"}}"#,
            1
        )
        .is_none());

        let result = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"function_call_output","output":"{\"status\":{\"019e\":{\"completed\":\"The subagent was spawned successfully.\"}},\"timed_out\":false}"}}"#,
        );

        assert_eq!(result.kind, AgentChatEventKind::ToolResult);
        assert_eq!(result.title.as_deref(), Some("Subagent completed"));
        assert_eq!(
            result.text.as_deref(),
            Some("The subagent was spawned successfully.")
        );
    }

    #[test]
    fn claude_messages_tools_and_local_commands_are_normalized_defensively() {
        let message = one(
            "claude",
            r#"{"type":"assistant","message":{"id":"msg-1","role":"assistant","content":[{"type":"text","text":"Claude answer"}]}}"#,
        );
        assert_eq!(message.kind, AgentChatEventKind::Message);
        assert_eq!(message.role, Some(AgentChatRole::Assistant));
        assert_eq!(message.text.as_deref(), Some("Claude answer"));
        assert_eq!(message.turn_id.as_deref(), Some("msg-1"));

        let string_message = one(
            "claude",
            r#"{"type":"assistant","message":{"id":"msg-2","role":"assistant","content":"String answer"}}"#,
        );
        assert_eq!(string_message.kind, AgentChatEventKind::Message);
        assert_eq!(string_message.text.as_deref(), Some("String answer"));

        let tool = one(
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool-1","name":"Bash","input":{"command":"git status"}}],"stop_reason":"tool_use"}}"#,
        );
        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.title.as_deref(), Some("Bash"));
        assert_eq!(tool.command.as_deref(), Some("git status"));

        assert!(normalize_chat_line(
            "agent-1",
            "claude",
            r#"{"type":"user","message":{"role":"user","content":"<local-command-stdout>Set model to Opus 4.6</local-command-stdout>"}}"#,
            8
        )
        .is_none());
    }

    #[test]
    fn claude_native_delivery_envelope_is_hidden_from_user_messages() {
        let message = one(
            "claude",
            r#"{"type":"user","session_id":"claude-1","message":{"role":"user","content":"[Wardian message_id=msg-1 interaction_id=ask-1 generation=7 target=agent-1] sender=agent-2 reply_to=parent-1 deadline=2026-09-05T12:00:00Z\nReview this patch"}}"#,
        );

        assert_eq!(message.kind, AgentChatEventKind::Message);
        assert_eq!(message.role, Some(AgentChatRole::User));
        assert_eq!(message.text.as_deref(), Some("Review this patch"));
    }

    #[test]
    fn claude_legacy_delivery_alias_preserves_nested_user_request_order() {
        let content = "[Wardian message_id=msg-1 interaction_id=ask-1 generation=7 target=agent-1]\n<environment_context>\n<USER_REQUEST>\nReview this patch\n</USER_REQUEST>\n</environment_context>\nVisible tail";
        let message = one(
            "claude",
            &serde_json::json!({
                "type": "user",
                "message": {"role": "user", "content": content}
            })
            .to_string(),
        );

        assert_eq!(message.text.as_deref(), Some("Visible tail"));
        assert_eq!(
            legacy_visible_chat_text_for_provider("claude", &AgentChatRole::User, content)
                .as_deref(),
            Some("Review this patch")
        );
    }

    #[test]
    fn claude_file_tool_calls_preserve_input_paths() {
        let read = one(
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool-read","name":"Read","input":{"file_path":"D:\\Development\\Wardian\\src-tauri\\src\\state\\conversation_archive\\turns.rs"}}],"stop_reason":"tool_use"}}"#,
        );
        assert_eq!(read.kind, AgentChatEventKind::ToolCall);
        assert_eq!(read.title.as_deref(), Some("Read"));
        assert_eq!(
            read.metadata["file_path"],
            r#"D:\Development\Wardian\src-tauri\src\state\conversation_archive\turns.rs"#
        );
        assert_eq!(
            read.metadata["tool_input"]["file_path"],
            r#"D:\Development\Wardian\src-tauri\src\state\conversation_archive\turns.rs"#
        );

        let edit = one(
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool-edit","name":"Edit","input":{"file_path":"docs/specs/2026-06-25-turns-jsonl-request-index.md","old_string":"old","new_string":"new"}}],"stop_reason":"tool_use"}}"#,
        );
        assert_eq!(edit.kind, AgentChatEventKind::ToolCall);
        assert_eq!(edit.title.as_deref(), Some("Edit"));
        assert_eq!(
            edit.metadata["file_path"],
            "docs/specs/2026-06-25-turns-jsonl-request-index.md"
        );
        assert_eq!(edit.metadata["tool_input"]["old_string"], "old");
    }

    #[test]
    fn gemini_ignores_partial_chunks_and_deduplicates_completed_messages() {
        assert!(normalize_chat_line(
            "agent-1",
            "gemini",
            r#"{"id":"gem-1","type":"model","content":"partial"}"#,
            1
        )
        .is_none());

        let lines = [
            r#"{"id":"gem-1","type":"model","content":"Gemini answer","tokens":{"total":4}}"#,
            r#"{"id":"gem-1","type":"model","content":"Gemini answer","tokens":{"total":4}}"#,
            r#"{"type":"tool_use","tool_name":"read_file"}"#,
        ];

        let events = normalize_chat_lines("agent-1", "gemini", lines);

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, AgentChatEventKind::Message);
        assert_eq!(events[0].text.as_deref(), Some("Gemini answer"));
        assert_eq!(events[1].kind, AgentChatEventKind::ToolCall);
        assert_eq!(events[1].status, Some(AgentChatStatus::ActionRequired));
    }

    #[test]
    fn whole_input_gemini_deduplication_keeps_late_references_beyond_capture_limit() {
        let mut lines = (0..=MAX_SEEN_GEMINI_MESSAGES)
            .map(|index| {
                format!(
                    r#"{{"id":"gem-{index}","type":"model","content":"Gemini answer {index}","tokens":{{"total":4}}}}"#
                )
            })
            .collect::<Vec<_>>();
        lines.push(
            r#"{"id":"gem-0","type":"model","content":"Gemini answer 0","tokens":{"total":4}}"#
                .to_string(),
        );

        let events = normalize_chat_lines("agent-1", "gemini", &lines);

        assert_eq!(events.len(), MAX_SEEN_GEMINI_MESSAGES + 1);
        assert_eq!(events[0].text.as_deref(), Some("Gemini answer 0"));
        assert_eq!(
            events.last().and_then(|event| event.text.as_deref()),
            Some("Gemini answer 4096")
        );
    }

    #[test]
    fn user_prompt_wrappers_are_removed_from_visible_messages() {
        let gemini_user = one(
            "gemini",
            r#"{"type":"user","content":"<USER_REQUEST>\nList 50 numbers.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is internal.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nThe user changed model.\n</USER_SETTINGS_CHANGE>"}"#,
        );
        assert_eq!(gemini_user.kind, AgentChatEventKind::Message);
        assert_eq!(gemini_user.role, Some(AgentChatRole::User));
        assert_eq!(gemini_user.text.as_deref(), Some("List 50 numbers."));

        let codex_user = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"Actual prompt\n<environment_context>\n{\"cwd\":\"D:\\Development\\Wardian\"}\n</environment_context>"}}"#,
        );
        assert_eq!(codex_user.text.as_deref(), Some("Actual prompt"));
    }

    #[test]
    fn user_attachment_transport_markers_are_removed_from_visible_messages() {
        let text = r#"<image name=[Image #1] path="C:\Temp\codex-clipboard.png"> Review this screenshot. [Image #1]"#;
        assert_eq!(
            visible_chat_text(&AgentChatRole::User, text).as_deref(),
            Some("Review this screenshot. [Image #1]")
        );

        let text =
            r#"Please inspect this file. <file name=[File #1] path="C:\Temp\notes.txt"> [File #1]"#;
        assert_eq!(
            visible_chat_text(&AgentChatRole::User, text).as_deref(),
            Some("Please inspect this file. [File #1]")
        );
    }

    #[test]
    fn internal_only_user_prompt_is_dropped() {
        assert!(normalize_chat_line(
            "agent-1",
            "gemini",
            r#"{"type":"user","content":"<USER_REQUEST>\nWARDIAN_ADD_DIR_PROBE\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ninternal\n</ADDITIONAL_METADATA>"}"#,
            1
        )
        .is_none());
    }

    #[test]
    fn wardian_named_user_content_is_not_broadly_filtered() {
        let message = one(
            "gemini",
            r#"{"type":"user","content":"<USER_REQUEST>\nWARDIAN_HOME is wrong\n</USER_REQUEST>"}"#,
        );

        assert_eq!(message.kind, AgentChatEventKind::Message);
        assert_eq!(message.role, Some(AgentChatRole::User));
        assert_eq!(message.text.as_deref(), Some("WARDIAN_HOME is wrong"));
    }

    #[test]
    fn antigravity_transcript_user_and_done_model_records_are_normalized() {
        let user = one(
            "antigravity",
            r#"{"step_index":0,"source":"USER_INPUT","type":"USER_INPUT","status":"DONE","content":"Build it"}"#,
        );
        assert_eq!(user.kind, AgentChatEventKind::Message);
        assert_eq!(user.role, Some(AgentChatRole::User));
        assert_eq!(user.turn_id.as_deref(), Some("0"));

        let assistant = one(
            "antigravity",
            r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-05-20T09:21:54Z","content":"Antigravity answer"}"#,
        );
        assert_eq!(assistant.kind, AgentChatEventKind::Message);
        assert_eq!(assistant.role, Some(AgentChatRole::Assistant));
        assert_eq!(assistant.text.as_deref(), Some("Antigravity answer"));
        assert_eq!(assistant.source.as_deref(), Some("transcript"));
    }

    #[test]
    fn antigravity_planner_tool_calls_are_normalized() {
        let tool = one(
            "antigravity",
            r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"RUN_COMMAND","args":{"command":"npm run test -- --run"}}]}"#,
        );

        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.title.as_deref(), Some("Run command"));
        assert_eq!(tool.command.as_deref(), Some("npm run test -- --run"));
        assert_eq!(tool.turn_id.as_deref(), Some("3"));
    }

    #[test]
    fn antigravity_file_tool_calls_preserve_path_metadata() {
        let read = one(
            "antigravity",
            r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"view_file","args":{"AbsolutePath":"\"C:/Users/tgemi/Hivemind/!Daily/2026-06-24.md\""}}]}"#,
        );
        assert_eq!(read.kind, AgentChatEventKind::ToolCall);
        assert_eq!(read.title.as_deref(), Some("View file"));
        assert_eq!(
            read.metadata["file_path"].as_str(),
            Some("C:/Users/tgemi/Hivemind/!Daily/2026-06-24.md")
        );
        assert_eq!(
            read.metadata["files_read"][0].as_str(),
            Some("C:/Users/tgemi/Hivemind/!Daily/2026-06-24.md")
        );

        let write = one(
            "antigravity",
            r#"{"step_index":6,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"write_to_file","args":{"TargetFile":"\"C:/Users/tgemi/.gemini/antigravity-cli/brain/session/scratch/find_modified.py\""}}]}"#,
        );
        assert_eq!(write.kind, AgentChatEventKind::ToolCall);
        assert_eq!(write.title.as_deref(), Some("Write file"));
        assert_eq!(
            write.metadata["file_path"].as_str(),
            Some("C:/Users/tgemi/.gemini/antigravity-cli/brain/session/scratch/find_modified.py")
        );
        assert_eq!(
            write.metadata["files_written"][0].as_str(),
            Some("C:/Users/tgemi/.gemini/antigravity-cli/brain/session/scratch/find_modified.py")
        );
    }

    #[test]
    fn antigravity_model_action_records_are_normalized_as_tool_results() {
        let result = one(
            "antigravity",
            r#"{"step_index":4,"source":"MODEL","type":"RUN_COMMAND","status":"DONE","content":"3 tests passed"}"#,
        );

        assert_eq!(result.kind, AgentChatEventKind::ToolResult);
        assert_eq!(result.title.as_deref(), Some("Run command"));
        assert_eq!(result.text.as_deref(), Some("3 tests passed"));
        assert_eq!(result.status, Some(AgentChatStatus::Succeeded));
        assert_eq!(result.turn_id.as_deref(), Some("4"));
    }

    #[test]
    fn opencode_text_tool_and_finish_events_are_normalized() {
        let text = one(
            "opencode",
            r#"{"type":"text","sessionID":"ses_test","part":{"type":"text","text":"OpenCode answer"}}"#,
        );
        assert_eq!(text.kind, AgentChatEventKind::Message);
        assert_eq!(text.role, Some(AgentChatRole::Assistant));
        assert_eq!(text.turn_id.as_deref(), Some("ses_test"));

        let tool = one(
            "opencode",
            r#"{"type":"tool_use","sessionID":"ses_test","part":{"name":"bash","input":{"command":"npm run lint"}}}"#,
        );
        assert_eq!(tool.kind, AgentChatEventKind::ToolCall);
        assert_eq!(tool.command.as_deref(), Some("npm run lint"));

        let finish = one(
            "opencode",
            r#"{"type":"step_finish","sessionID":"ses_test","part":{"reason":"stop"}}"#,
        );
        assert_eq!(finish.kind, AgentChatEventKind::Status);
        assert_eq!(finish.status, Some(AgentChatStatus::Succeeded));
    }

    #[test]
    fn opencode_tool_calls_preserve_structured_input_and_written_paths() {
        // OpenCode describes an edit only in the tool's input object. Dropping
        // it left the chat transcript unable to say which files a turn changed.
        let edit = one(
            "opencode",
            r#"{"type":"tool_use","sessionID":"ses_test","part":{"name":"edit","input":{"filePath":"src/app.ts","oldString":"const a = 1;","newString":"const a = 2;"}}}"#,
        );

        assert_eq!(edit.kind, AgentChatEventKind::ToolCall);
        assert_eq!(edit.metadata["tool_name"], "edit");
        assert_eq!(edit.metadata["tool_input"]["oldString"], "const a = 1;");
        assert_eq!(edit.metadata["file_path"], "src/app.ts");
        assert_eq!(edit.metadata["files_written"][0], "src/app.ts");

        let read = one(
            "opencode",
            r#"{"type":"tool_use","sessionID":"ses_test","part":{"name":"read","input":{"filePath":"src/app.ts"}}}"#,
        );
        assert_eq!(read.metadata["files_read"][0], "src/app.ts");
        assert!(read.metadata.get("files_written").is_none());
    }

    #[test]
    fn tool_calls_report_their_name_in_metadata_for_every_provider() {
        // Presentation resolves a tool by `metadata.tool_name`; providers that
        // reported the name only in the title silently lost that classification.
        let claude = one(
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool-1","name":"Write","input":{"file_path":"a.ts","content":"x"}}],"stop_reason":"tool_use"}}"#,
        );
        assert_eq!(claude.metadata["tool_name"], "Write");

        let gemini = one("gemini", r#"{"type":"tool_use","tool_name":"read_file"}"#);
        assert_eq!(gemini.metadata["tool_name"], "read_file");

        let antigravity = one(
            "antigravity",
            r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"RUN_COMMAND","args":{"command":"npm test"}}]}"#,
        );
        assert_eq!(antigravity.metadata["tool_name"], "RUN_COMMAND");

        let codex = one(
            "codex",
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"shell_command","input":{"command":"npm test"}}}"#,
        );
        assert_eq!(codex.metadata["tool_name"], "shell_command");
        assert_eq!(codex.metadata["tool_input"]["command"], "npm test");
    }

    #[test]
    fn claude_native_context_records_keep_origin_and_skill_causality() {
        let lines = [
            r#"{"type":"user","uuid":"request-1","message":{"role":"user","content":"Fix the archive."}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"skill-call-1","name":"Skill","input":{}}]}}"#,
            r#"{"type":"user","isMeta":true,"parent_tool_use_id":"skill-call-1","uuid":"context-1","message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill\nUse the procedure."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"skill-call-2","name":"Skill","input":{}}]}}"#,
            r#"{"type":"user","isMeta":true,"parent_tool_use_id":"skill-call-2","uuid":"context-2","message":{"role":"user","content":[{"type":"text","text":"A second injected procedure."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Archive fixed."}]}}"#,
        ];

        let events = normalize_chat_lines("agent-1", "claude", lines);
        assert_eq!(events.len(), 6);
        assert_eq!(events[0].metadata["input_origin"], "human_input");
        assert_eq!(events[0].metadata["request_root_id"], "request-1");
        for (event, context_id) in events
            .iter()
            .skip(2)
            .step_by(2)
            .zip(["context-1", "context-2"])
        {
            assert_eq!(event.role, Some(AgentChatRole::System));
            assert_eq!(event.metadata["input_origin"], "context_injection");
            assert_eq!(event.metadata["input_purpose"], "skill");
            assert_eq!(event.metadata["request_root_id"], "request-1");
            assert!(event.metadata["causal_ref"]
                .as_str()
                .is_some_and(|value| value.starts_with("provider:tool_use:")));
            assert_eq!(event.turn_id.as_deref(), Some(context_id));
        }
    }

    #[test]
    fn claude_context_without_skill_tool_is_still_provider_typed() {
        let event = one(
            "claude",
            r#"{"type":"user","isMeta":true,"parentUuid":"request-1","uuid":"context-1","message":{"role":"user","content":"Host context supplied by Claude."}}"#,
        );

        assert_eq!(event.metadata["input_origin"], "context_injection");
        assert_eq!(event.metadata["input_purpose"], "context");
        assert_eq!(event.metadata["causal_ref"], "provider:uuid:request-1");
    }

    #[test]
    fn claude_parent_uuid_query_retains_normalized_causal_ref() {
        let event = one(
            "claude",
            r#"{"type":"user","parentUuid":"assistant-1","message":{"role":"user","content":"Inspect the archive."}}"#,
        );

        assert_eq!(event.metadata["input_origin"], "human_input");
        assert_eq!(event.metadata["input_purpose"], "request");
        assert_eq!(event.metadata["causal_ref"], "provider:uuid:assistant-1");
    }

    #[test]
    fn claude_interruption_records_are_provider_internal_messages() {
        let lines = [
            r#"{"type":"user","parentUuid":"assistant-1","message":{"role":"user","content":"[Request interrupted by user]"}}"#,
            r#"{"type":"user","parentUuid":"assistant-1","message":{"role":"user","content":"[Request interrupted by user for tool use]"}}"#,
        ];

        let events = normalize_chat_lines("agent-1", "claude", lines);
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| {
            event.kind == AgentChatEventKind::Message
                && event.role == Some(AgentChatRole::System)
                && event.metadata["input_origin"] == "provider_internal"
                && event.metadata["input_purpose"] == "internal"
                && event.metadata["causal_ref"] == "provider:uuid:assistant-1"
        }));
        assert_eq!(
            events[0].text.as_deref(),
            Some("[Request interrupted by user]")
        );
        assert_eq!(
            events[1].text.as_deref(),
            Some("[Request interrupted by user for tool use]")
        );
    }

    #[test]
    fn claude_real_stream_provenance_does_not_promote_context_or_tool_results_to_prompts() {
        // The tool-result line is captured from Claude Code 2.1.263 with the
        // haiku model. Claude emits it as a native `user` record even though
        // its content is the result of the preceding Read tool call.
        let lines = [
            r#"{"type":"user","uuid":"request-1","message":{"role":"user","content":"Inspect the evidence file."}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01evidence","name":"Read","input":{"file_path":"provider-evidence.txt"}}]}}"#,
            r#"{"type":"user","isMeta":true,"parent_tool_use_id":"toolu_01evidence","uuid":"context-1","message":{"role":"user","content":[{"type":"text","text":"Native provider context."}]}}"#,
            r#"{"type":"user","uuid":"tool-result-1","parent_tool_use_id":null,"message":{"role":"user","content":[{"tool_use_id":"toolu_01evidence","type":"tool_result","content":"1\tWARDIAN_CLAUDE_REAL_EVIDENCE\n2\t"}]}}"#,
            r#"{"type":"user","parentUuid":"request-1","message":{"role":"user","content":"[Request interrupted by user]"}}"#,
        ];

        let events = normalize_chat_lines("agent-1", "claude", lines);

        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == AgentChatEventKind::Message
                    && event.role == Some(AgentChatRole::User))
                .count(),
            1
        );
        assert_eq!(events[2].role, Some(AgentChatRole::System));
        assert_eq!(events[2].metadata["input_origin"], "context_injection");
        assert_eq!(events[3].kind, AgentChatEventKind::ToolResult);
        assert_eq!(events[3].role, Some(AgentChatRole::Tool));
        assert_eq!(events[3].metadata["raw_type"], "tool_result");
        assert_eq!(events[4].role, Some(AgentChatRole::System));
        assert_eq!(events[4].metadata["input_origin"], "provider_internal");
    }

    #[test]
    fn provider_without_context_evidence_keeps_normal_user_input_and_reports_no_boundary() {
        let event = one(
            "gemini",
            r#"{"type":"user","id":"request-1","text":"Inspect the archive."}"#,
        );

        assert_eq!(event.metadata["input_origin"], "human_input");
        assert_eq!(event.metadata["input_purpose"], "request");
        assert_eq!(event.metadata["context_observation"], "unreported");
        assert_ne!(event.metadata["input_origin"], "context_injection");
    }

    fn mock_receipt_line(kind: &str, turn: &str, incarnation: &str, sequence: u64) -> Value {
        json!({
            "type": kind, "role": "assistant", "content": "Equal answer", "turn_id": turn,
            "wardian_mirror": {
                "observation_id": format!("{incarnation}:{sequence}"),
                "incarnation": incarnation, "provider_session_id": "actual-mock-session",
                "logged": true
            }
        })
    }

    #[test]
    fn mock_normalization_preserves_each_observation_and_locally_derived_digest() {
        let incarnation = "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc";
        let restarted = "f21f4e4e-8d11-4a64-9052-4f71052af686";
        let lines = [
            mock_receipt_line("message", "same-turn", incarnation, 1),
            mock_receipt_line("model", "same-turn", incarnation, 2),
            mock_receipt_line("info", "distinct-turn", incarnation, 3),
            mock_receipt_line("model", "same-turn", restarted, 1),
        ];
        let events = normalize_chat_lines("agent-1", "mock", lines.iter().map(Value::to_string));
        assert_eq!(events.len(), lines.len());
        let mut ids = HashSet::new();
        for (event, raw) in events.iter().zip(&lines) {
            let watch =
                super::super::transcript::extract_transcript_message("mock", &raw.to_string())
                    .unwrap();
            let claim = watch.provider_provenance.unwrap();
            let mirror = claim.mirror.unwrap();
            assert!(ids.insert(event.metadata["mock_observation_id"].as_str().unwrap()));
            assert_eq!(event.metadata["mock_observation_id"], mirror.observation_id);
            assert_eq!(
                event.metadata["mock_provider_incarnation"],
                mirror.incarnation
            );
            assert_eq!(
                event.metadata["mock_provider_session_id"],
                claim.provider_session_id
            );
            assert_eq!(event.metadata["mock_mirror_logged"], true);
            assert_eq!(
                event.metadata["mock_observation_digest"],
                mirror.payload_sha256
            );
            assert_eq!(event.text.as_deref(), Some("Equal answer"));
            assert_eq!(event.turn_id.as_deref(), raw["turn_id"].as_str());
            assert_eq!(event.source.as_deref(), raw["type"].as_str());
            assert!(event.metadata.get("provider_log").is_none());
        }
        let mut forged = lines[0].clone();
        forged["wardian_mirror"]["payload_sha256"] = json!("forged");
        let event = one("mock", &forged.to_string());
        assert_eq!(
            event.metadata["mock_observation_digest"],
            format!("{:x}", Sha256::digest(serde_json::to_vec(&forged).unwrap()))
        );
        let original_digest = event.metadata["mock_observation_digest"].clone();
        forged["content"] = json!("A conflicting raw body");
        let conflict = one("mock", &forged.to_string());
        assert_eq!(
            conflict.metadata["mock_observation_id"],
            event.metadata["mock_observation_id"]
        );
        assert_ne!(
            conflict.metadata["mock_observation_digest"],
            original_digest
        );
    }

    #[test]
    fn mock_normalization_keeps_unlogged_output_and_ignores_unproved_receipts() {
        let mut raw =
            mock_receipt_line("model", "turn-1", "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc", 1);
        raw["wardian_mirror"]["logged"] = json!(false);
        let unlogged = one("mock", &raw.to_string());
        assert_eq!(unlogged.metadata["mock_mirror_logged"], false);
        assert_eq!(unlogged.text.as_deref(), Some("Equal answer"));
        assert!(unlogged.metadata.get("provider_log").is_none());
        for receipt in [
            Value::Null,
            json!({}),
            json!({
                "observation_id": "wrong:1", "incarnation": "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc",
                "provider_session_id": "actual-mock-session", "logged": true
            }),
        ] {
            raw["wardian_mirror"] = receipt;
            let event = one("mock", &raw.to_string());
            assert_eq!(event.text.as_deref(), Some("Equal answer"));
            for key in [
                "mock_observation_id",
                "mock_provider_incarnation",
                "mock_provider_session_id",
                "mock_mirror_logged",
                "mock_observation_digest",
            ] {
                assert!(event.metadata.get(key).is_none(), "accepted {key}");
            }
        }
        raw.as_object_mut().unwrap().remove("wardian_mirror");
        assert!(one("mock", &raw.to_string())
            .metadata
            .get("mock_observation_id")
            .is_none());
    }

    #[test]
    fn mock_actual_header_session_survives_split_batches_and_state_restart() {
        let mut state = TranscriptNormalizationState::default();
        assert_eq!(state.mock_provider_session(), None);
        let raw = mock_receipt_line("model", "turn-1", "c60e52bf-71f2-43f1-a313-9ea96fe2f7bc", 1)
            .to_string();
        normalize_chat_lines_with_state("agent-1", "mock", [&raw], &mut state, false, true)
            .unwrap();
        assert_eq!(state.mock_provider_session(), None);
        normalize_chat_lines_with_state(
            "agent-1",
            "mock",
            [r#"{"type":"init","session_id":"owned-header-session"}"#],
            &mut state,
            false,
            true,
        )
        .unwrap();
        assert_eq!(state.mock_provider_session(), Some("owned-header-session"));
        let serialized = serde_json::to_vec(&state).unwrap();
        let mut restored: TranscriptNormalizationState =
            serde_json::from_slice(&serialized).unwrap();
        assert_eq!(restored, state);
        let events =
            normalize_chat_lines_with_state("agent-1", "mock", [&raw], &mut restored, true, true)
                .unwrap();
        assert_eq!(
            events[0].metadata["mock_provider_session_id"],
            "actual-mock-session"
        );
        assert_eq!(
            restored.mock_provider_session(),
            Some("owned-header-session")
        );
        for session in [
            Value::Null,
            json!(""),
            json!("x".repeat(129)),
            json!("invalid session"),
        ] {
            restored = state.clone();
            let invalid = json!({"type": "init", "session_id": session}).to_string();
            normalize_chat_lines_with_state(
                "agent-1",
                "mock",
                [&invalid],
                &mut restored,
                true,
                true,
            )
            .unwrap();
            assert_eq!(restored.mock_provider_session(), None);
        }
        let mut legacy = serde_json::to_value(state).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("mock_provider_session");
        assert_eq!(
            serde_json::from_value::<TranscriptNormalizationState>(legacy)
                .unwrap()
                .mock_provider_session(),
            None
        );
        restored = TranscriptNormalizationState::default();
        assert_eq!(restored.mock_provider_session(), None);
    }

    #[test]
    fn mock_tool_calls_carry_structured_input_for_offline_chat_coverage() {
        // Without this the chat transcript's file-change surface was reachable
        // only through a real provider subscription.
        let edit = one(
            "mock",
            r#"{"type":"tool_call","tool_name":"Edit","input":{"file_path":"src/app.ts","old_string":"a","new_string":"b"}}"#,
        );
        assert_eq!(edit.kind, AgentChatEventKind::ToolCall);
        assert_eq!(edit.title.as_deref(), Some("Edit"));
        assert_eq!(edit.metadata["tool_name"], "Edit");
        assert_eq!(edit.metadata["tool_input"]["old_string"], "a");
        assert_eq!(edit.metadata["files_written"][0], "src/app.ts");

        let shell = one(
            "mock",
            r#"{"type":"tool_call","tool_name":"Bash","input":{},"command":"npm run test"}"#,
        );
        assert_eq!(shell.command.as_deref(), Some("npm run test"));

        let result = one(
            "mock",
            r#"{"type":"tool_result","tool_name":"Edit","content":"applied","status":"success"}"#,
        );
        assert_eq!(result.kind, AgentChatEventKind::ToolResult);
        assert_eq!(result.text.as_deref(), Some("applied"));
        assert_eq!(result.status, Some(AgentChatStatus::Succeeded));
    }

    #[test]
    fn mock_and_fallback_are_normalized_without_accepting_malformed_known_provider_json() {
        let mock = one("mock", r#"{"type":"model","content":"Mock answer"}"#);
        assert_eq!(mock.kind, AgentChatEventKind::Message);
        assert_eq!(mock.role, Some(AgentChatRole::Assistant));
        assert_eq!(mock.text.as_deref(), Some("Mock answer"));

        assert!(normalize_chat_line("agent-1", "codex", "not json", 1).is_none());

        let fallback = one("unknown-provider", "plain terminal output");
        assert_eq!(fallback.kind, AgentChatEventKind::TerminalOutput);
        assert_eq!(fallback.text.as_deref(), Some("plain terminal output"));
        assert_eq!(fallback.source.as_deref(), Some("terminal"));
    }

    #[test]
    fn pi_session_messages_render_user_assistant_and_tool_rows() {
        let lines = [
            r#"{"type":"session","id":"pi-session"}"#,
            r#"{"type":"message","message":{"role":"user","content":"Inspect the file"}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","id":"call-1","name":"read","arguments":{"path":"src/main.rs"}}],"stopReason":"toolUse"}}"#,
            r#"{"type":"message","message":{"role":"toolResult","toolCallId":"call-1","toolName":"read","content":[{"type":"text","text":"file contents"}],"isError":false}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"Pi answer"}],"stopReason":"stop"}}"#,
        ];

        let events = normalize_chat_lines("agent-1", "pi", lines);
        assert_eq!(events[1].role, Some(AgentChatRole::User));
        assert_eq!(events[2].kind, AgentChatEventKind::ToolCall);
        assert_eq!(events[2].metadata["files_read"][0], "src/main.rs");
        assert_eq!(events[3].kind, AgentChatEventKind::ToolResult);
        assert_eq!(events[4].text.as_deref(), Some("Pi answer"));
    }
}

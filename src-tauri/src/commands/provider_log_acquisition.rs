//! Bounded forward acquisition for append-only provider JSONL logs.
//!
//! Continuity combines the opened file's native identity with a fixed overlap
//! hash at the committed cursor. This detects replacement, truncation, and
//! rewrites near the cursor. It deliberately assumes provider logs are
//! append-only; a small overlap cannot prove that an arbitrary older prefix was
//! never rewritten in place.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wardian_core::models::chat::AgentChatEvent;

use crate::providers::chat_transcript::{
    normalize_chat_line, normalize_chat_lines_with_state, TranscriptNormalizationState,
    PROVIDER_LOG_ROW_OFFSET_METADATA_KEY, PROVIDER_RAW_LINE_METADATA_KEY,
};

/// Normal forward-acquisition work per pass. A record that starts in this
/// window may use additional bounded reads solely to find its first newline.
pub(crate) const PROVIDER_LOG_BATCH_BYTES: u64 = 256 * 1024;
/// Maximum size of one newline-terminated JSONL record, including its newline.
/// This is a record-framing bound, separate from the normal batch work budget.
pub(crate) const PROVIDER_LOG_MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum source suffix scanned to upgrade a pre-row-offset pending event.
const MAX_LEGACY_PENDING_ROW_RECOVERY_BYTES: u64 = 16 * 1024 * 1024;
const PROVIDER_LOG_ANCHOR_BYTES: u64 = 4 * 1024;
const MAX_PROVIDER_LOG_POLICY_SPANS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProviderLogNativeIdentity {
    pub(crate) platform: String,
    pub(crate) primary: u64,
    pub(crate) secondary: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProviderLogContinuityAnchor {
    pub(crate) start: u64,
    pub(crate) len: u64,
    pub(crate) sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProviderLogDisabledSpan {
    pub(crate) start: u64,
    pub(crate) end: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ProviderLogCaptureState {
    pub(crate) provider_source_key: String,
    pub(crate) path: String,
    pub(crate) native_identity: ProviderLogNativeIdentity,
    pub(crate) committed_offset: u64,
    pub(crate) continuity_anchor: ProviderLogContinuityAnchor,
    pub(crate) normalizer: TranscriptNormalizationState,
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unknown_before_offset: Option<u64>,
    #[serde(default)]
    pub(crate) policy_generation: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) disabled_spans: Vec<ProviderLogDisabledSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) open_disabled_from: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct ProviderLogBatch {
    pub(crate) events: Vec<AgentChatEvent>,
    pub(crate) previous: Option<ProviderLogCaptureState>,
    pub(crate) next: ProviderLogCaptureState,
    pub(crate) consumed_bytes: u64,
    pub(crate) continue_immediately: bool,
    source_proof: Option<ProviderLogSourceProof>,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ProviderLogReplayMetrics {
    pub(crate) native_bytes_read: u64,
    pub(crate) records_decoded: u64,
}

/// An in-memory receipt produced only after native file identity, continuity
/// and bounded row decoding succeed. Metadata cannot construct this receipt.
#[derive(Debug)]
pub(crate) struct ProviderLogSourceProof {
    previous: String,
    next: String,
    rows: Vec<AgentChatEvent>,
    mock_provider_session: Option<String>,
}

fn capture_fingerprint(state: &ProviderLogCaptureState) -> io::Result<String> {
    Ok(super::chat_recent_seed::hash(
        &serde_json::to_vec(state).map_err(io::Error::other)?,
    ))
}

impl ProviderLogBatch {
    pub(crate) fn source_proof(&self) -> Option<&ProviderLogSourceProof> {
        self.source_proof.as_ref()
    }
}

impl ProviderLogSourceProof {
    /// Only rows decoded or physically revalidated in this pass can prove
    /// historical ownership. Persisted coordinates alone are insufficient.
    fn for_batch(
        previous: Option<&ProviderLogCaptureState>,
        next: &ProviderLogCaptureState,
        provider: &str,
        events: &[AgentChatEvent],
        verified: impl Fn(u64) -> bool,
    ) -> io::Result<Option<Self>> {
        let Some(previous) = previous else {
            return Ok(None);
        };
        let rows = events
            .iter()
            .filter(|event| {
                event.sequence.is_some_and(&verified)
                    && event.metadata["chat_source_ref"].is_string()
                    && (provider != "codex"
                        || super::chat::archive_identity::requires_provider_log_row_identity(event))
            })
            .cloned()
            .collect();
        Ok(Some(Self {
            previous: capture_fingerprint(previous)?,
            next: capture_fingerprint(next)?,
            rows,
            mock_provider_session: next.normalizer.mock_provider_session().map(str::to_owned),
        }))
    }

    pub(crate) fn mock_provider_session(&self) -> Option<&str> {
        self.mock_provider_session.as_deref()
    }

    pub(crate) fn matches_capture(
        &self,
        previous: Option<&ProviderLogCaptureState>,
        next: &ProviderLogCaptureState,
    ) -> io::Result<bool> {
        Ok(previous.is_some_and(|previous| {
            capture_fingerprint(previous).is_ok_and(|fingerprint| fingerprint == self.previous)
        }) && capture_fingerprint(next)? == self.next)
    }

    pub(crate) fn proves(&self, event: &AgentChatEvent) -> bool {
        let matches = self
            .rows
            .iter()
            .filter(|row| {
                row.session_id == event.session_id
                    && row.provider == event.provider
                    && row.kind == event.kind
                    && row.role == event.role
                    && row.source == event.source
                    && row.turn_id == event.turn_id
                    && row.sequence == event.sequence
                    && row.text == event.text
                    && row.title == event.title
                    && row.command == event.command
                    && row.status == event.status
                    && row.exit_code == event.exit_code
                    && [
                        "chat_source_ref",
                        "chat_source_start",
                        "chat_source_end",
                        "chat_source_epoch",
                        "provider_turn_id",
                        "provider_phase",
                        "request_root_id",
                        "call_id",
                        "chat_turn_adapter",
                        "chat_turn_membership_complete",
                        "chat_turn_membership_partial",
                        "provider_event_id",
                        "input_origin",
                        "raw_type",
                        "tool_name",
                        "tool_input",
                        "tool_input_text",
                        "mock_observation_id",
                        "mock_provider_incarnation",
                        "mock_provider_session_id",
                        "mock_mirror_logged",
                        "mock_observation_digest",
                    ]
                    .iter()
                    .all(|key| row.metadata.get(*key) == event.metadata.get(*key))
            })
            .count();
        matches == 1
    }

    pub(crate) fn proves_claude_raw_owner(&self, event: &AgentChatEvent, path: &Path) -> bool {
        event.provider == "claude"
            && self.proves(event)
            && self.rows.iter().any(|row| {
                if row.metadata["chat_source_ref"] != event.metadata["chat_source_ref"] {
                    return false;
                }
                let mut row = row.clone();
                super::chat::decorate_forward_provider_log_events(
                    std::slice::from_mut(&mut row),
                    "claude",
                    path,
                );
                [
                    "chat_compatibility_raw_id",
                    "chat_compatibility_native_uuid",
                ]
                .iter()
                .all(|key| row.metadata.get(*key) == event.metadata.get(*key))
            })
    }
}

pub(crate) fn acquire_provider_log_batch(
    session_id: &str,
    provider: &str,
    path: &Path,
    provider_source_key: &str,
    previous: Option<ProviderLogCaptureState>,
    trust_source_from_start: bool,
) -> io::Result<ProviderLogBatch> {
    acquire_provider_log_batch_for_identity(
        session_id,
        provider,
        path,
        provider_source_key,
        previous,
        trust_source_from_start,
        None,
    )
}

pub(crate) fn acquire_provider_log_batch_for_identity(
    session_id: &str,
    provider: &str,
    path: &Path,
    provider_source_key: &str,
    previous: Option<ProviderLogCaptureState>,
    trust_source_from_start: bool,
    expected_identity: Option<&ProviderLogNativeIdentity>,
) -> io::Result<ProviderLogBatch> {
    acquire_provider_log_batch_bounded(
        ProviderLogSource {
            session_id,
            provider,
            path,
            provider_source_key,
        },
        ProviderLogBatchOptions {
            previous,
            trust_source_from_start,
            expected_identity,
            target_extent: None,
            max_records: None,
            anchor_floor: 0,
            recover_legacy_rows: true,
            emit_source_proof: true,
        },
        &mut ProviderLogReplayMetrics::default(),
    )
}

#[derive(Clone, Copy)]
pub(crate) struct ProviderLogSource<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) provider: &'a str,
    pub(crate) path: &'a Path,
    pub(crate) provider_source_key: &'a str,
}

struct ProviderLogBatchOptions<'a> {
    previous: Option<ProviderLogCaptureState>,
    trust_source_from_start: bool,
    expected_identity: Option<&'a ProviderLogNativeIdentity>,
    target_extent: Option<u64>,
    max_records: Option<usize>,
    anchor_floor: u64,
    recover_legacy_rows: bool,
    emit_source_proof: bool,
}

fn acquire_provider_log_batch_bounded(
    source: ProviderLogSource<'_>,
    options: ProviderLogBatchOptions<'_>,
    metrics: &mut ProviderLogReplayMetrics,
) -> io::Result<ProviderLogBatch> {
    let ProviderLogSource {
        session_id,
        provider,
        path,
        provider_source_key,
    } = source;
    let ProviderLogBatchOptions {
        previous,
        trust_source_from_start,
        expected_identity,
        target_extent,
        max_records,
        anchor_floor,
        recover_legacy_rows,
        emit_source_proof,
    } = options;
    let _reader = crate::state::telemetry_ingest::codex_observation::read(path)
        .ok_or(io::ErrorKind::WouldBlock)?;
    let mut file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    let file_len = metadata.len();
    let readable_extent = target_extent.unwrap_or(file_len).min(file_len);
    let canonical_path = std::fs::canonicalize(path)?.to_string_lossy().to_string();
    let native_identity = native_file_identity(&file)?;
    ensure_observed_identity(expected_identity, &native_identity)?;

    let mut state = match previous.clone() {
        Some(state) => {
            if state.provider_source_key != provider_source_key
                || state.path != canonical_path
                || state.native_identity != native_identity
            {
                return Ok(incomplete_batch(
                    previous,
                    state,
                    "provider_log_source_replaced",
                ));
            }
            if file_len < state.committed_offset {
                return Ok(incomplete_batch(previous, state, "provider_log_truncated"));
            }
            if target_extent.is_some_and(|target| file_len < target) {
                return Ok(incomplete_batch(
                    previous,
                    state,
                    "provider_log_target_unavailable",
                ));
            }
            if !anchor_matches(&mut file, &state.continuity_anchor)? {
                metrics.native_bytes_read = metrics
                    .native_bytes_read
                    .saturating_add(state.continuity_anchor.len);
                return Ok(incomplete_batch(
                    previous,
                    state,
                    "provider_log_continuity_mismatch",
                ));
            }
            metrics.native_bytes_read = metrics
                .native_bytes_read
                .saturating_add(state.continuity_anchor.len);
            state
        }
        None => {
            let committed_offset = if trust_source_from_start { 0 } else { file_len };
            ProviderLogCaptureState {
                provider_source_key: provider_source_key.to_string(),
                path: canonical_path,
                native_identity,
                committed_offset,
                continuity_anchor: read_anchor(&mut file, committed_offset)?,
                normalizer: TranscriptNormalizationState::default(),
                status: if trust_source_from_start {
                    "pending".to_string()
                } else {
                    "complete".to_string()
                },
                reason: (!trust_source_from_start)
                    .then(|| "provider_log_prefix_policy_unknown".to_string()),
                unknown_before_offset: (!trust_source_from_start).then_some(file_len),
                policy_generation: 0,
                disabled_spans: Vec::new(),
                open_disabled_from: None,
            }
        }
    };

    if zero_length_policy_boundary_at_cursor(&state) {
        state.normalizer = TranscriptNormalizationState::default();
    }

    if let Some(disabled_end) = disabled_end_at_cursor(&state, readable_extent) {
        let skipped = disabled_end.saturating_sub(state.committed_offset);
        state.committed_offset = disabled_end;
        state.continuity_anchor = read_anchor_from_floor(&mut file, disabled_end, anchor_floor)?;
        metrics.native_bytes_read = metrics
            .native_bytes_read
            .saturating_add(state.continuity_anchor.len);
        state.normalizer = TranscriptNormalizationState::default();
        state.status = if state.committed_offset < file_len {
            "pending".to_string()
        } else {
            "complete".to_string()
        };
        state.reason = Some("provider_log_disabled_span_skipped".to_string());
        return Ok(ProviderLogBatch {
            events: Vec::new(),
            previous,
            next: state,
            consumed_bytes: skipped,
            continue_immediately: disabled_end < file_len,
            source_proof: None,
        });
    }

    let recovered_pending_rows = match if recover_legacy_rows {
        let floor = state
            .disabled_spans
            .iter()
            .map(|span| span.end)
            .chain(state.unknown_before_offset)
            .filter(|end| *end <= state.committed_offset)
            .max()
            .unwrap_or(0);
        recover_legacy_pending_rows(
            &mut file,
            state.committed_offset,
            state.normalizer.next_sequence(),
            state.normalizer.pending_events(),
            MAX_LEGACY_PENDING_ROW_RECOVERY_BYTES.min(state.committed_offset - floor),
        )?
    } else {
        Some(HashMap::new())
    } {
        Some(offsets) => offsets,
        None => {
            return Ok(incomplete_batch(
                previous,
                state,
                "provider_log_legacy_pending_row_offset_unavailable",
            ));
        }
    };
    for event in state.normalizer.pending_events_mut() {
        if let Some(row) = event
            .sequence
            .and_then(|sequence| recovered_pending_rows.get(&sequence))
        {
            event.metadata[PROVIDER_LOG_ROW_OFFSET_METADATA_KEY] = serde_json::json!(row.offset);
            // The bounded recovery proved the actual row and its single adapter
            // output. Legacy continuation state has no physical source frame.
            event.metadata["chat_source_ref"] =
                serde_json::json!(super::chat_recent_seed::source_reference(
                    session_id,
                    &state.native_identity,
                    row.offset,
                    &row.raw,
                    0,
                ));
            event.metadata["chat_source_start"] = serde_json::json!(row.offset);
            event.metadata["chat_source_end"] = serde_json::json!(row.end);
            event.metadata["chat_source_epoch"] = serde_json::json!(super::chat_recent_seed::hash(
                &serde_json::to_vec(&state.native_identity).unwrap_or_default()
            ));
        }
    }

    if state.committed_offset == readable_extent {
        let events = if provider == "codex" {
            state.normalizer.release_pending_codex_finals()
        } else {
            Vec::new()
        };
        state.status = if state.normalizer_has_pending_events() {
            "pending".to_string()
        } else {
            "complete".to_string()
        };
        if state.normalizer_has_pending_events() {
            state.reason = Some("provider_log_waiting_for_request_root".to_string());
        } else if state.unknown_before_offset.is_none() {
            state.reason = None;
        }
        let source_proof =
            if emit_source_proof && !events.is_empty() && !recovered_pending_rows.is_empty() {
                ProviderLogSourceProof::for_batch(
                    previous.as_ref(),
                    &state,
                    provider,
                    &events,
                    |seq| recovered_pending_rows.contains_key(&seq),
                )?
            } else {
                None
            };
        return Ok(ProviderLogBatch {
            events,
            previous,
            next: state,
            consumed_bytes: 0,
            continue_immediately: false,
            source_proof,
        });
    }

    file.seek(SeekFrom::Start(state.committed_offset))?;
    let readable_end = next_disabled_start(&state, readable_extent)
        .unwrap_or(readable_extent)
        .min(readable_extent);
    let remaining = readable_end.saturating_sub(state.committed_offset);
    let read_len = remaining.min(PROVIDER_LOG_BATCH_BYTES);
    let mut bytes = Vec::with_capacity(read_len as usize);
    Read::by_ref(&mut file)
        .take(read_len)
        .read_to_end(&mut bytes)?;
    metrics.native_bytes_read = metrics.native_bytes_read.saturating_add(bytes.len() as u64);
    let mut complete_len = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|index| index + 1);
    if complete_len.is_none() {
        loop {
            let buffered_len = bytes.len() as u64;
            if buffered_len >= PROVIDER_LOG_MAX_RECORD_BYTES {
                state.status = "incomplete".to_string();
                state.reason = Some("provider_log_record_exceeds_record_limit".to_string());
                return Ok(ProviderLogBatch {
                    events: Vec::new(),
                    previous,
                    next: state,
                    consumed_bytes: 0,
                    continue_immediately: false,
                    source_proof: None,
                });
            }
            if buffered_len >= remaining {
                state.status = "pending".to_string();
                state.reason = Some("provider_log_partial_record".to_string());
                return Ok(ProviderLogBatch {
                    events: Vec::new(),
                    previous,
                    next: state,
                    consumed_bytes: 0,
                    continue_immediately: false,
                    source_proof: None,
                });
            }

            let read_len = (remaining - buffered_len)
                .min(PROVIDER_LOG_BATCH_BYTES)
                .min(PROVIDER_LOG_MAX_RECORD_BYTES - buffered_len);
            let previous_len = bytes.len();
            Read::by_ref(&mut file)
                .take(read_len)
                .read_to_end(&mut bytes)?;
            if bytes.len() == previous_len {
                state.status = "incomplete".to_string();
                state.reason = Some("provider_log_unexpected_eof".to_string());
                return Ok(ProviderLogBatch {
                    events: Vec::new(),
                    previous,
                    next: state,
                    consumed_bytes: 0,
                    continue_immediately: false,
                    source_proof: None,
                });
            }
            if let Some(index) = bytes[previous_len..].iter().position(|byte| *byte == b'\n') {
                let record_end = previous_len + index + 1;
                bytes.truncate(record_end);
                complete_len = Some(record_end);
                break;
            }
        }
    }
    if let (Some(limit), Some(length)) = (max_records, complete_len) {
        let mut records = 0usize;
        let mut bounded_length = None;
        for (index, byte) in bytes[..length].iter().enumerate() {
            if *byte == b'\n' {
                records += 1;
                if records == limit {
                    bounded_length = Some(index + 1);
                    break;
                }
            }
        }
        if let Some(bounded_length) = bounded_length {
            complete_len = Some(bounded_length);
        }
    }
    let complete_len = complete_len.expect("complete provider record length");
    metrics.records_decoded = metrics.records_decoded.saturating_add(
        bytes[..complete_len]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count() as u64,
    );
    let complete = match std::str::from_utf8(&bytes[..complete_len]) {
        Ok(complete) => complete,
        Err(error) => {
            state.status = "incomplete".to_string();
            state.reason = Some(format!("provider_log_invalid_utf8: {error}"));
            return Ok(ProviderLogBatch {
                events: Vec::new(),
                previous,
                next: state,
                consumed_bytes: 0,
                continue_immediately: false,
                source_proof: None,
            });
        }
    };
    if let Some((line_index, error)) = complete
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .find_map(|(index, line)| {
            serde_json::from_str::<serde_json::Value>(line)
                .err()
                .map(|error| (index, error))
        })
    {
        state.status = "incomplete".to_string();
        state.reason = Some(format!(
            "provider_log_invalid_json_line_{}: {error}",
            line_index + 1
        ));
        return Ok(ProviderLogBatch {
            events: Vec::new(),
            previous,
            next: state,
            consumed_bytes: 0,
            continue_immediately: false,
            source_proof: None,
        });
    }

    let batch_start_offset = state.committed_offset;
    let row_offsets = super::chat::archive_identity::provider_log_row_offsets(
        complete.as_bytes(),
        batch_start_offset,
    );
    let mut next_normalizer = state.normalizer.clone();
    let first_sequence = next_normalizer.next_sequence();
    let mut events = match normalize_chat_lines_with_state(
        session_id,
        provider,
        complete.lines(),
        &mut next_normalizer,
        false,
        true,
    ) {
        Ok(events) => events,
        Err(error) => {
            state.status = "incomplete".to_string();
            state.reason = Some(format!("provider_log_normalization_state_limit: {error}"));
            return Ok(ProviderLogBatch {
                events: Vec::new(),
                previous,
                next: state,
                consumed_bytes: 0,
                continue_immediately: false,
                source_proof: None,
            });
        }
    };
    let mut positions = std::collections::HashMap::new();
    let mut offset = state.committed_offset;
    for (index, line) in complete.split_inclusive('\n').enumerate() {
        positions.insert(
            first_sequence + index as u64,
            (
                offset,
                line.trim_end_matches(['\r', '\n']),
                offset + line.len() as u64,
            ),
        );
        offset += line.len() as u64;
    }
    let mut ordinals = std::collections::HashMap::<u64, usize>::new();
    let mut annotate = |event: &mut AgentChatEvent| {
        let Some(sequence) = event.sequence else {
            return;
        };
        let Some((offset, raw, end)) = positions.get(&sequence) else {
            return;
        };
        if provider == "pi" {
            // The nested legacy turn ID is available only in this actual row.
            // Preserve its bounded witness without retaining the raw transcript.
            super::chat::archive_identity::capture_legacy_identity(event, path, Some(raw));
        }
        let ordinal = ordinals.entry(sequence).or_default();
        event.metadata["chat_source_ref"] =
            serde_json::json!(super::chat_recent_seed::source_reference(
                session_id,
                &state.native_identity,
                *offset,
                raw,
                *ordinal
            ));
        event.metadata["chat_source_start"] = serde_json::json!(offset);
        event.metadata["chat_source_end"] = serde_json::json!(end);
        event.metadata["chat_source_epoch"] = serde_json::json!(super::chat_recent_seed::hash(
            &serde_json::to_vec(&state.native_identity).unwrap_or_default()
        ));
        *ordinal += 1;
    };
    for event in &mut events {
        annotate(event);
    }
    next_normalizer.visit_pending_events(&mut annotate);
    next_normalizer.attach_pending_row_offsets(&row_offsets, first_sequence);
    super::chat::archive_identity::attach_provider_log_row_offsets(
        &mut events,
        &row_offsets,
        first_sequence,
    );
    if let Err(error) = next_normalizer.fit_serialized_size() {
        state.status = "incomplete".into();
        state.reason = Some(format!("provider_log_normalization_state_limit: {error}"));
        return Ok(ProviderLogBatch {
            events: Vec::new(),
            previous,
            next: state,
            consumed_bytes: 0,
            continue_immediately: false,
            source_proof: None,
        });
    }
    let consumed_bytes = complete_len as u64;
    state.committed_offset = state.committed_offset.saturating_add(consumed_bytes);
    state.continuity_anchor =
        read_anchor_from_floor(&mut file, state.committed_offset, anchor_floor)?;
    metrics.native_bytes_read = metrics
        .native_bytes_read
        .saturating_add(state.continuity_anchor.len);
    state.normalizer = next_normalizer;
    let record_spanned_batch = complete_len as u64 > PROVIDER_LOG_BATCH_BYTES;
    let unread_complete_bytes = state.committed_offset < readable_extent
        && bytes
            .get(complete_len..)
            .is_some_and(|tail| tail.contains(&b'\n'));
    let more_file_bytes = state.committed_offset < readable_extent;
    let batch_limit_reached = more_file_bytes
        && (unread_complete_bytes || remaining > PROVIDER_LOG_BATCH_BYTES || record_spanned_batch);
    state.status = if more_file_bytes || state.normalizer_has_pending_events() {
        "pending".to_string()
    } else {
        "complete".to_string()
    };
    state.reason = if batch_limit_reached {
        Some("provider_log_batch_limit".to_string())
    } else if more_file_bytes {
        Some("provider_log_partial_record".to_string())
    } else if state.normalizer_has_pending_events() {
        Some("provider_log_waiting_for_request_root".to_string())
    } else {
        None
    };

    let policy_boundary_pending = next_disabled_start(&state, readable_extent)
        .is_some_and(|start| start == state.committed_offset);
    let source_proof = if emit_source_proof && matches!(provider, "codex" | "claude" | "mock") {
        ProviderLogSourceProof::for_batch(previous.as_ref(), &state, provider, &events, |seq| {
            positions.contains_key(&seq) || recovered_pending_rows.contains_key(&seq)
        })?
    } else {
        None
    };
    Ok(ProviderLogBatch {
        events,
        previous,
        next: state,
        consumed_bytes,
        continue_immediately: batch_limit_reached || policy_boundary_pending,
        source_proof,
    })
}

#[cfg(test)]
pub(crate) use tests::observe_provider_log_policy;

fn observe_provider_log_policy_for_identity(
    path: &Path,
    provider_source_key: &str,
    previous: Option<ProviderLogCaptureState>,
    logging_enabled: bool,
    trust_source_from_start: bool,
    expected_identity: Option<&ProviderLogNativeIdentity>,
) -> io::Result<ProviderLogBatch> {
    let _reader = crate::state::telemetry_ingest::codex_observation::read(path)
        .ok_or(io::ErrorKind::WouldBlock)?;
    let mut file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    let canonical_path = std::fs::canonicalize(path)?.to_string_lossy().to_string();
    let native_identity = native_file_identity(&file)?;
    ensure_observed_identity(expected_identity, &native_identity)?;
    let mut state = match previous.clone() {
        Some(state) => {
            let reason = if state.provider_source_key != provider_source_key
                || state.path != canonical_path
                || state.native_identity != native_identity
            {
                Some("provider_log_source_replaced")
            } else if file_len < state.committed_offset {
                Some("provider_log_truncated")
            } else if !anchor_matches(&mut file, &state.continuity_anchor)? {
                Some("provider_log_continuity_mismatch")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(incomplete_batch(previous, state, reason));
            }
            state
        }
        None => {
            // A source first observed while logging is disabled has no earlier
            // enabled interval to recover. Baseline it at EOF so its existing
            // prefix cannot be imported before the disabled span begins.
            // Existing enabled cursors still retain their backlog when a
            // later transition opens a disabled span.
            let prefix_policy_unknown = !trust_source_from_start || !logging_enabled;
            let committed_offset = if prefix_policy_unknown { file_len } else { 0 };
            ProviderLogCaptureState {
                provider_source_key: provider_source_key.to_string(),
                path: canonical_path,
                native_identity,
                committed_offset,
                continuity_anchor: read_anchor(&mut file, committed_offset)?,
                normalizer: TranscriptNormalizationState::default(),
                status: if committed_offset < file_len {
                    "pending".to_string()
                } else {
                    "complete".to_string()
                },
                reason: prefix_policy_unknown
                    .then(|| "provider_log_prefix_policy_unknown".to_string()),
                unknown_before_offset: prefix_policy_unknown.then_some(file_len),
                policy_generation: 0,
                disabled_spans: Vec::new(),
                open_disabled_from: None,
            }
        }
    };
    let changed = if logging_enabled {
        if let Some(start) = state.open_disabled_from.take() {
            if state.disabled_spans.len() >= MAX_PROVIDER_LOG_POLICY_SPANS {
                state.open_disabled_from = Some(start);
                return Ok(incomplete_batch(
                    previous,
                    state,
                    "provider_log_policy_span_limit",
                ));
            }
            state.disabled_spans.push(ProviderLogDisabledSpan {
                start,
                end: file_len,
            });
            true
        } else {
            false
        }
    } else if state.open_disabled_from.is_none() {
        state.open_disabled_from = Some(file_len);
        true
    } else {
        false
    };
    if changed {
        state.policy_generation = state.policy_generation.saturating_add(1);
    }
    state.status = if state.committed_offset < file_len {
        "pending".to_string()
    } else {
        "complete".to_string()
    };
    state.reason = if logging_enabled {
        (!state.disabled_spans.is_empty())
            .then(|| "provider_log_policy_boundary_recorded".to_string())
    } else {
        Some("provider_log_logging_disabled".to_string())
    };
    Ok(ProviderLogBatch {
        events: Vec::new(),
        previous,
        next: state,
        consumed_bytes: 0,
        continue_immediately: false,
        source_proof: None,
    })
}

/// An optional provider log may not exist before its first observation, such
/// as for a mock runtime that only exposes terminal events. Once a source has
/// produced capture state, its disappearance remains an error so replacement
/// and deletion cannot be mistaken for an empty source.
pub(crate) fn observe_provider_log_policy_with_initial_absence(
    path: &Path,
    provider_source_key: &str,
    previous: Option<ProviderLogCaptureState>,
    logging_enabled: bool,
    trust_source_from_start: bool,
) -> io::Result<Option<ProviderLogBatch>> {
    observe_provider_log_policy_with_identity(
        path,
        provider_source_key,
        previous,
        logging_enabled,
        trust_source_from_start,
        None,
    )
}

pub(crate) fn observe_provider_log_policy_with_identity(
    path: &Path,
    provider_source_key: &str,
    previous: Option<ProviderLogCaptureState>,
    logging_enabled: bool,
    trust_source_from_start: bool,
    expected_identity: Option<&ProviderLogNativeIdentity>,
) -> io::Result<Option<ProviderLogBatch>> {
    match observe_provider_log_policy_for_identity(
        path,
        provider_source_key,
        previous.clone(),
        logging_enabled,
        trust_source_from_start,
        expected_identity,
    ) {
        Ok(batch) => Ok(Some(batch)),
        Err(error) if previous.is_none() && error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn ensure_observed_identity(
    expected: Option<&ProviderLogNativeIdentity>,
    actual: &ProviderLogNativeIdentity,
) -> io::Result<()> {
    if expected.is_some_and(|expected| expected != actual) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "provider_log_source_replaced",
        ));
    }
    Ok(())
}

/// Observe the opened source rather than treating a path or parser watermark
/// as its identity. The capture pass checks this native identity on each open.
pub(crate) fn observe_provider_log_source(
    path: &Path,
) -> io::Result<crate::state::background_capture::SourceObservation> {
    let _reader = crate::state::telemetry_ingest::codex_observation::read(path)
        .ok_or(io::ErrorKind::WouldBlock)?;
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    let wal = if path.extension().is_some_and(|ext| ext == "db") {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push("-wal");
        match std::fs::metadata(sidecar) {
            Ok(meta) => Some((meta.len(), meta.modified().ok())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    Ok(crate::state::background_capture::SourceObservation {
        path: std::fs::canonicalize(path)?,
        native_identity: native_file_identity(&file)?,
        length: metadata.len(),
        modified: metadata.modified().ok(),
        wal,
    })
}

impl ProviderLogCaptureState {
    pub(crate) fn normalizer_has_pending_events(&self) -> bool {
        self.normalizer.has_pending_events()
    }
}

fn disabled_end_at_cursor(state: &ProviderLogCaptureState, file_len: u64) -> Option<u64> {
    state
        .disabled_spans
        .iter()
        .find(|span| span.start <= state.committed_offset && state.committed_offset < span.end)
        .map(|span| span.end)
        .or_else(|| {
            state
                .open_disabled_from
                .filter(|start| *start <= state.committed_offset)
                .map(|_| file_len)
        })
}

fn zero_length_policy_boundary_at_cursor(state: &ProviderLogCaptureState) -> bool {
    state
        .disabled_spans
        .iter()
        .any(|span| span.start == state.committed_offset && span.end == state.committed_offset)
}

fn next_disabled_start(state: &ProviderLogCaptureState, file_len: u64) -> Option<u64> {
    state
        .disabled_spans
        .iter()
        .filter(|span| span.end > state.committed_offset)
        .map(|span| span.start)
        .chain(state.open_disabled_from)
        .filter(|start| *start >= state.committed_offset && *start <= file_len)
        .min()
}

struct RecoveredPendingProviderLogRow {
    offset: u64,
    end: u64,
    raw: String,
}

fn recover_legacy_pending_rows(
    file: &mut std::fs::File,
    committed_offset: u64,
    next_sequence: u64,
    pending_events: &[AgentChatEvent],
    max_scan_bytes: u64,
) -> io::Result<Option<HashMap<u64, RecoveredPendingProviderLogRow>>> {
    let mut pending_rows = HashMap::<u64, (AgentChatEvent, Option<String>)>::new();
    for event in pending_events {
        if !super::chat::archive_identity::requires_provider_log_row_identity(event)
            || event.metadata[PROVIDER_LOG_ROW_OFFSET_METADATA_KEY]
                .as_u64()
                .is_some()
        {
            continue;
        }
        let Some(sequence) = event.sequence else {
            return Ok(None);
        };
        if sequence == 0
            || sequence >= next_sequence
            || pending_rows
                .insert(
                    sequence,
                    (
                        event.clone(),
                        event
                            .metadata
                            .get(PROVIDER_RAW_LINE_METADATA_KEY)
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                    ),
                )
                .is_some()
        {
            return Ok(None);
        }
    }
    if pending_rows.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    if committed_offset == 0 || next_sequence == u64::MAX || max_scan_bytes == 0 {
        return Ok(None);
    }

    let scan_len = committed_offset.min(max_scan_bytes);
    let scan_start = committed_offset - scan_len;
    let scan_len_usize = usize::try_from(scan_len).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "legacy provider-log recovery span exceeds address space",
        )
    })?;
    let mut bytes = Vec::with_capacity(scan_len_usize);
    let scan_start_is_boundary = if scan_start == 0 {
        true
    } else {
        file.seek(SeekFrom::Start(scan_start - 1))?;
        let mut preceding_byte = [0];
        file.read_exact(&mut preceding_byte)?;
        preceding_byte[0] == b'\n'
    };
    file.seek(SeekFrom::Start(scan_start))?;
    Read::by_ref(file).take(scan_len).read_to_end(&mut bytes)?;
    if bytes.len() != scan_len_usize {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "provider log ended during legacy pending-row recovery",
        ));
    }

    let earliest_sequence = pending_rows
        .keys()
        .copied()
        .min()
        .expect("pending rows are non-empty");
    let mut sequence = next_sequence - 1;
    let mut cursor = bytes.len();
    let mut recovered = HashMap::with_capacity(pending_rows.len());
    let mut replay = HashMap::new();
    loop {
        if cursor == 0 || bytes[cursor - 1] != b'\n' {
            return Ok(None);
        }
        let row_end = cursor - 1;
        let mut row_start = row_end;
        while row_start > 0 && bytes[row_start - 1] != b'\n' {
            row_start -= 1;
        }
        let mut row = &bytes[row_start..row_end];
        if row.last() == Some(&b'\r') {
            row = &row[..row.len() - 1];
        }
        if let Some((expected_event, expected_raw_line)) = pending_rows.get(&sequence) {
            if row_start == 0 && !scan_start_is_boundary {
                return Ok(None);
            }
            let Ok(raw_line) = std::str::from_utf8(row) else {
                return Ok(None);
            };
            if expected_raw_line
                .as_deref()
                .is_some_and(|expected| row != expected.as_bytes())
            {
                return Ok(None);
            }
            let Some(candidate) =
                normalize_chat_line(&expected_event.session_id, "codex", raw_line, sequence)
            else {
                return Ok(None);
            };
            if !codex_pending_event_matches_row(expected_event, &candidate) {
                if candidate.source.as_deref() != Some("event_msg")
                    || candidate.metadata.get("provider_turn_id").is_some()
                    || !expected_event.metadata["provider_turn_id"].is_string()
                {
                    return Ok(None);
                }
                replay.insert(sequence, expected_event);
            }
            recovered.insert(
                sequence,
                RecoveredPendingProviderLogRow {
                    offset: scan_start.saturating_add(row_start as u64),
                    end: scan_start.saturating_add(cursor as u64),
                    raw: raw_line.to_string(),
                },
            );
        }
        if sequence == earliest_sequence {
            break;
        }
        sequence -= 1;
        cursor = row_start;
    }

    // An identity-less assistant mirror inherits its turn from earlier records.
    // Replay only a complete, bounded normalization epoch, never seed a turn
    // from the saved event itself. Keep the single-row path for long histories.
    if let Some(expected) = replay.values().next().copied() {
        let Ok(source) = std::str::from_utf8(&bytes) else {
            return Ok(None);
        };
        if !scan_start_is_boundary || source.lines().count() as u64 != next_sequence - 1 {
            return Ok(None);
        }
        let mut state = TranscriptNormalizationState::default();
        let mut lines = source.lines();
        while state.next_sequence() < next_sequence && !replay.is_empty() {
            let Ok(events) = normalize_chat_lines_with_state(
                &expected.session_id,
                "codex",
                lines.by_ref().take(128),
                &mut state,
                false,
                true,
            ) else {
                return Ok(None);
            };
            for candidate in events.iter().chain(state.pending_events()) {
                if candidate
                    .sequence
                    .and_then(|seq| replay.remove(&seq))
                    .is_some_and(|saved| !codex_pending_event_matches_row(saved, candidate))
                {
                    return Ok(None);
                }
            }
        }
    }
    Ok((replay.is_empty() && recovered.len() == pending_rows.len()).then_some(recovered))
}

/// Reconstruct a legacy Codex row binding from the normalized event that was
/// persisted in continuation state. Codex deliberately drops raw JSON lines
/// from that state, so the source row must independently reproduce its stable
/// narrative and provider identity fields at the saved sequence.
fn codex_pending_event_matches_row(expected: &AgentChatEvent, candidate: &AgentChatEvent) -> bool {
    candidate.provider == expected.provider
        && candidate.session_id == expected.session_id
        && candidate.sequence == expected.sequence
        && candidate.source == expected.source
        && candidate.kind == expected.kind
        && candidate.role == expected.role
        && candidate.text == expected.text
        && candidate.turn_id == expected.turn_id
        && (expected.metadata["provider_phase"] != "final_answer"
            || candidate.metadata["provider_phase"] == "final_answer")
        && ["input_origin", "provider_turn_id", "provider_event_id"]
            .iter()
            .all(|key| candidate.metadata.get(*key) == expected.metadata.get(*key))
}

fn incomplete_batch(
    previous: Option<ProviderLogCaptureState>,
    mut state: ProviderLogCaptureState,
    reason: &str,
) -> ProviderLogBatch {
    state.status = "incomplete".to_string();
    state.reason = Some(reason.to_string());
    ProviderLogBatch {
        events: Vec::new(),
        previous,
        next: state,
        consumed_bytes: 0,
        continue_immediately: false,
        source_proof: None,
    }
}

pub(crate) fn read_anchor(
    file: &mut std::fs::File,
    offset: u64,
) -> io::Result<ProviderLogContinuityAnchor> {
    read_anchor_from_floor(file, offset, 0)
}

fn read_anchor_from_floor(
    file: &mut std::fs::File,
    offset: u64,
    floor: u64,
) -> io::Result<ProviderLogContinuityAnchor> {
    let start = offset
        .saturating_sub(PROVIDER_LOG_ANCHOR_BYTES)
        .max(floor.min(offset));
    let len = offset.saturating_sub(start);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(len as usize);
    Read::by_ref(file).take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "provider log ended while reading continuity anchor",
        ));
    }
    Ok(ProviderLogContinuityAnchor {
        start,
        len,
        sha256: hex_sha256(&bytes),
    })
}

fn anchor_matches(
    file: &mut std::fs::File,
    expected: &ProviderLogContinuityAnchor,
) -> io::Result<bool> {
    file.seek(SeekFrom::Start(expected.start))?;
    let mut bytes = Vec::with_capacity(expected.len as usize);
    Read::by_ref(file)
        .take(expected.len)
        .read_to_end(&mut bytes)?;
    Ok(bytes.len() as u64 == expected.len && hex_sha256(&bytes) == expected.sha256)
}

/// Normal Chat checks the owner's small continuity proof without loading the
/// private cursor/normalizer state or trusting client-provided byte ranges.
pub(crate) fn published_anchor_matches(
    file: &mut std::fs::File,
    expected: &ProviderLogContinuityAnchor,
) -> io::Result<bool> {
    if expected.len > PROVIDER_LOG_ANCHOR_BYTES
        || expected.sha256.len() != 64
        || expected
            .start
            .checked_add(expected.len)
            .is_none_or(|end| end > file.metadata().map(|metadata| metadata.len()).unwrap_or(0))
    {
        return Ok(false);
    }
    anchor_matches(file, expected)
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn native_file_identity(file: &std::fs::File) -> io::Result<ProviderLogNativeIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        return Ok(ProviderLogNativeIdentity {
            platform: "unix".to_string(),
            primary: metadata.dev(),
            secondary: metadata.ino(),
        });
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::mem::MaybeUninit;
        use std::os::windows::io::AsRawHandle as _;

        #[repr(C)]
        #[allow(non_snake_case)]
        struct FileTime {
            dwLowDateTime: u32,
            dwHighDateTime: u32,
        }
        #[repr(C)]
        #[allow(non_snake_case)]
        struct ByHandleFileInformation {
            dwFileAttributes: u32,
            ftCreationTime: FileTime,
            ftLastAccessTime: FileTime,
            ftLastWriteTime: FileTime,
            dwVolumeSerialNumber: u32,
            nFileSizeHigh: u32,
            nFileSizeLow: u32,
            nNumberOfLinks: u32,
            nFileIndexHigh: u32,
            nFileIndexLow: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandle(
                file: *mut c_void,
                information: *mut ByHandleFileInformation,
            ) -> i32;
        }

        let mut information = MaybeUninit::<ByHandleFileInformation>::uninit();
        // SAFETY: `file` is an open OS handle and Windows initializes the full
        // output structure when the call reports success.
        let succeeded =
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call above initialized `information`.
        let information = unsafe { information.assume_init() };
        return Ok(ProviderLogNativeIdentity {
            platform: "windows".to_string(),
            primary: u64::from(information.dwVolumeSerialNumber),
            secondary: (u64::from(information.nFileIndexHigh) << 32)
                | u64::from(information.nFileIndexLow),
        });
    }
    #[allow(unreachable_code)]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "provider log native identity is unavailable on this platform",
    ))
}

#[cfg(test)]
include!("provider_log_acquisition_legacy_fixture.inc.rs");

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn observe_provider_log_policy(
        path: &Path,
        provider_source_key: &str,
        previous: Option<ProviderLogCaptureState>,
        logging_enabled: bool,
        trust_source_from_start: bool,
    ) -> io::Result<ProviderLogBatch> {
        observe_provider_log_policy_for_identity(
            path,
            provider_source_key,
            previous,
            logging_enabled,
            trust_source_from_start,
            None,
        )
    }
    use wardian_core::models::chat::{AgentChatEventKind, AgentChatRole};

    #[test]
    fn owned_fresh_prefix_is_acquired_before_first_poll_but_resume_and_disabled_prefixes_are_not() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("owned-provider.jsonl");
        let owned_prefix = concat!(
            r#"{"type":"turn_context","payload":{"turn_id":"owned-turn"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Owned request"}}"#,
            "\n"
        );
        std::fs::write(&path, owned_prefix).expect("write owned fresh prefix");

        let fresh = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:fresh",
            None,
            true,
        )
        .expect("acquire owned prefix from the first poll");
        assert_eq!(
            fresh
                .events
                .iter()
                .filter(|event| event.role == Some(AgentChatRole::User))
                .count(),
            1
        );
        assert_eq!(fresh.next.unknown_before_offset, None);

        let resumed = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:resume",
            None,
            false,
        )
        .expect("baseline a resume-only source");
        assert!(resumed.events.is_empty());
        assert_eq!(
            resumed.next.unknown_before_offset,
            Some(std::fs::metadata(&path).unwrap().len())
        );

        let disabled_path = temp.path().join("disabled-provider.jsonl");
        std::fs::write(
            &disabled_path,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Before disabled"}}"#
                .to_string()
                + "\n",
        )
        .expect("write disabled prefix");
        let disabled = observe_provider_log_policy(
            &disabled_path,
            "codex:session:disabled",
            None,
            false,
            true,
        )
        .expect("open disabled policy");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&disabled_path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(
                    file,
                    r#"{{"type":"event_msg","payload":{{"type":"user_message","message":"Hidden while disabled"}}}}"#
                )
            })
            .expect("write disabled bytes");
        let enabled = observe_provider_log_policy(
            &disabled_path,
            "codex:session:disabled",
            Some(disabled.next),
            true,
            true,
        )
        .expect("close disabled policy");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&disabled_path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(
                    file,
                    r#"{{"type":"event_msg","payload":{{"type":"user_message","message":"Visible after disabled"}}}}"#
                )
            })
            .expect("write enabled bytes");

        let skipped = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &disabled_path,
            "codex:session:disabled",
            Some(enabled.next),
            true,
        )
        .expect("skip disabled span despite fresh trust");
        assert!(skipped.events.is_empty());
        assert!(skipped.continue_immediately);
        let visible = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &disabled_path,
            "codex:session:disabled",
            Some(skipped.next),
            true,
        )
        .expect("acquire only post-policy bytes");
        assert_eq!(
            visible
                .events
                .iter()
                .filter_map(|event| event.text.as_deref())
                .collect::<Vec<_>>(),
            vec!["Visible after disabled"]
        );
    }

    #[test]
    fn pending_codex_context_keeps_its_source_offset_across_batches() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let context = r#"{"type":"response_item","payload":{"type":"message","id":"context-1","role":"user","content":[{"type":"input_text","text":"Host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#;
        std::fs::write(&path, format!("{context}\n")).expect("write pending context");

        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("acquire pending context");
        assert!(first.events.is_empty());
        assert!(first.next.normalizer.has_pending_events());

        let request = r#"{"type":"event_msg","payload":{"type":"user_message","message":"Inspect the archive."}}"#;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{request}")
            })
            .expect("append request that roots the pending context");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(first.next),
            true,
        )
        .expect("acquire request and release context");
        let context_event = second
            .events
            .iter()
            .find(|event| event.metadata["input_origin"] == "context_injection")
            .expect("released context event");
        assert_eq!(context_event.sequence, Some(1));
        assert_eq!(
            context_event.metadata["provider_log_row_offset"].as_u64(),
            Some(0)
        );
        let request_event = second
            .events
            .iter()
            .find(|event| event.metadata["input_origin"] == "human_input")
            .expect("request event");
        assert_eq!(request_event.sequence, Some(2));
        assert_eq!(
            request_event.metadata["provider_log_row_offset"].as_u64(),
            Some(context.len() as u64 + 1)
        );
    }

    #[test]
    fn codex_pending_final_survives_restart_with_and_without_legacy_coordinates() {
        use wardian_core::models::chat::AgentChatRole;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("provider.jsonl");
        let lines = [
            r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","id":"context","content":[{"type":"input_text","text":"Host context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"inspect","call_id":"call-1","arguments":"{}"}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Working","phase":"commentary"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Result"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Result","phase":"final_answer"}}"#,
        ];
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let acquire = |previous| {
            acquire_provider_log_batch(
                "agent-1",
                "codex",
                &path,
                "codex:session:one",
                previous,
                true,
            )
            .unwrap()
        };
        let fresh = acquire(None);
        // Recreate the pre-fix continuation, including its original context role.
        let mut saved = serde_json::to_value(&fresh.next).unwrap();
        assert_eq!(fresh.events.len(), 5);
        saved["normalizer"]["pending_events"] = serde_json::json!(fresh.events);
        saved["normalizer"]["pending_context_indices"] = serde_json::json!([0]);
        saved["normalizer"]["pending_events"][0]["role"] = serde_json::json!("user");
        saved["status"] = serde_json::json!("pending");
        saved["reason"] = serde_json::json!("provider_log_waiting_for_request_root");
        let positioned = saved.clone();
        let pending = saved["normalizer"]["pending_events"]
            .as_array_mut()
            .unwrap();
        assert_eq!(pending.len(), 5);
        assert_eq!(pending[2]["metadata"]["provider_turn_id"], "turn-a");
        for (event, line) in pending.iter_mut().zip(&lines[1..]) {
            let metadata = event["metadata"].as_object_mut().unwrap();
            metadata.retain(|key, _| {
                !key.starts_with("chat_source_") && key != "provider_log_row_offset"
            });
            metadata.insert(
                PROVIDER_RAW_LINE_METADATA_KEY.into(),
                serde_json::json!(line),
            );
        }
        for (key, value) in [
            ("provider_turn_id", "turn-b"),
            (PROVIDER_RAW_LINE_METADATA_KEY, "different bytes"),
        ] {
            let mut conflict = saved.clone();
            conflict["normalizer"]["pending_events"][2]["metadata"][key] = serde_json::json!(value);
            let refused = acquire(Some(serde_json::from_value(conflict).unwrap()));
            assert_eq!(
                refused.next.reason.as_deref(),
                Some("provider_log_legacy_pending_row_offset_unavailable")
            );
            assert!(refused.events.is_empty());
        }
        for (state, recovered) in [(saved, true), (positioned, false)] {
            let restored = acquire(Some(serde_json::from_value(state).unwrap()));
            assert_eq!(
                restored.next.status, "complete",
                "{:?}",
                restored.next.reason
            );
            assert_eq!(restored.consumed_bytes, 0);
            assert_eq!(restored.events.len(), 5);
            assert_eq!(restored.events[0].role, Some(AgentChatRole::System));
            assert_eq!(restored.events[3].text.as_deref(), Some("Result"));
            assert_eq!(restored.events, fresh.events);
            assert_eq!(
                restored
                    .source_proof()
                    .is_some_and(|proof| proof.proves(&restored.events[3])),
                recovered
            );
            assert!(restored.events.iter().all(|event| {
                event.metadata.get("request_root_id").is_none()
                    && event.metadata.get(PROVIDER_RAW_LINE_METADATA_KEY).is_none()
                    && event.metadata["chat_source_ref"].is_string()
            }));
            assert!(acquire(Some(restored.next)).events.is_empty());
        }
    }

    #[test]
    fn legacy_pending_row_recovery_fails_when_sequence_is_outside_scan_limit() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let context = r#"{"type":"response_item","payload":{"type":"message","id":"context-1","role":"user","content":[{"type":"input_text","text":"Host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#;
        let content = format!("{context}\n{{\"type\":\"ignored\"}}\n{{\"type\":\"ignored\"}}\n");
        std::fs::write(&path, &content).expect("write source rows");

        let mut event =
            crate::providers::chat_transcript::normalize_chat_line("agent-1", "codex", context, 1)
                .expect("normalize pending Codex context");
        event.metadata[PROVIDER_RAW_LINE_METADATA_KEY] = serde_json::json!(context);
        let mut file = std::fs::File::open(&path).expect("open source rows");

        let recovered =
            recover_legacy_pending_rows(&mut file, content.len() as u64, 4, &[event], 8)
                .expect("bounded recovery scan");

        assert!(recovered.is_none());
    }

    #[test]
    fn legacy_pending_row_recovery_rejects_a_mid_record_scan_boundary() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let context = r#"{"type":"response_item","payload":{"type":"message","id":"context-1","role":"user","content":[{"type":"input_text","text":"Host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#;
        let source_row = format!("    {context}\n");
        std::fs::write(&path, &source_row).expect("write source row with JSON whitespace prefix");

        let mut event =
            crate::providers::chat_transcript::normalize_chat_line("agent-1", "codex", context, 1)
                .expect("normalize pending Codex context");
        // Simulate a stored row string that matches the scan suffix but does
        // not establish that the suffix begins at the physical row boundary.
        event.metadata[PROVIDER_RAW_LINE_METADATA_KEY] = serde_json::json!(context);
        let mut file = std::fs::File::open(&path).expect("open source row");

        let recovered = recover_legacy_pending_rows(
            &mut file,
            source_row.len() as u64,
            2,
            &[event],
            source_row.len() as u64 - 4,
        )
        .expect("bounded recovery scan");

        assert!(recovered.is_none());
    }

    #[test]
    fn legacy_pending_row_recovery_rejects_duplicate_sequence_mapping() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let context = r#"{"type":"response_item","payload":{"type":"message","id":"context-1","role":"user","content":[{"type":"input_text","text":"Host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-1"}}}"#;
        let content = format!("{context}\n");
        std::fs::write(&path, &content).expect("write source row");
        let event =
            crate::providers::chat_transcript::normalize_chat_line("agent-1", "codex", context, 1)
                .expect("normalize pending Codex context");
        assert!(event.metadata.get(PROVIDER_RAW_LINE_METADATA_KEY).is_none());
        let mut file = std::fs::File::open(&path).expect("open source row");

        let recovered = recover_legacy_pending_rows(
            &mut file,
            content.len() as u64,
            2,
            &[event.clone(), event],
            content.len() as u64,
        )
        .expect("bounded recovery scan");

        assert!(recovered.is_none());
    }

    #[test]
    fn forward_batches_keep_tool_relationships_across_a_two_mib_burst() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let tool_call = r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"shell_command","call_id":"call-leading","input":{"command":"npm test"}}}"#;
        let filler = format!(r#"{{"type":"ignored","padding":"{}"}}"#, "x".repeat(1024));
        let tool_result = r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call-leading","output":"tests passed"}}"#;
        let answer = r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Finished after the burst"}]}}"#;
        let mut content = format!("{tool_call}\n");
        while content.len() <= 2 * 1024 * 1024 + filler.len() {
            content.push_str(&filler);
            content.push('\n');
        }
        content.push_str(tool_result);
        content.push('\n');
        content.push_str(answer);
        content.push('\n');
        std::fs::write(&path, content).expect("write oversized provider log");

        let mut previous = None;
        let mut events = Vec::new();
        loop {
            let batch = acquire_provider_log_batch(
                "agent-1",
                "codex",
                &path,
                "codex:session:one",
                previous,
                true,
            )
            .expect("acquire provider batch");
            let should_continue = batch.continue_immediately;
            events.extend(batch.events);
            previous = Some(batch.next);
            if !should_continue {
                break;
            }
        }

        assert!(events.iter().any(|event| {
            event.kind == AgentChatEventKind::ToolCall
                && event.turn_id.as_deref() == Some("call-leading")
        }));
        assert!(events.iter().any(|event| {
            event.kind == AgentChatEventKind::ToolResult
                && event.turn_id.as_deref() == Some("call-leading")
        }));
        assert!(events.iter().any(|event| {
            event.role == Some(AgentChatRole::Assistant)
                && event.text.as_deref() == Some("Finished after the burst")
        }));
        let state = previous.expect("final capture state");
        assert_eq!(state.status, "complete");
        assert_eq!(
            state.committed_offset,
            std::fs::metadata(path).unwrap().len()
        );
    }

    #[test]
    fn record_over_limit_fails_closed_without_cursor_progress() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let oversized = format!(
            "{{\"type\":\"compacted\",\"payload\":{{\"summary\":\"{}\"}}}}",
            "x".repeat(PROVIDER_LOG_MAX_RECORD_BYTES as usize)
        );
        std::fs::write(&path, oversized).expect("write over-limit provider record");

        let batch =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("represent over-limit record as capture status");

        assert_eq!(batch.next.status, "incomplete");
        assert_eq!(
            batch.next.reason.as_deref(),
            Some("provider_log_record_exceeds_record_limit")
        );
        assert_eq!(batch.next.committed_offset, 0);
        assert_eq!(batch.consumed_bytes, 0);
        assert!(!batch.continue_immediately);
    }

    #[test]
    fn oversized_compacted_record_recovers_without_losing_pending_context() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let context = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": "context-before-compaction",
                "role": "user",
                "content": [{"type": "input_text", "text": "Prior host context."}],
                "internal_chat_message_metadata_passthrough": {
                    "turn_id": "turn-after-compaction",
                    "content_item_kinds": ["agents_md.instructions"]
                }
            }
        });
        let compacted_summary = format!(
            "Compacted history summary: {}",
            "x".repeat(PROVIDER_LOG_BATCH_BYTES as usize * 2 + 128 * 1024)
        );
        let compacted = serde_json::json!({
            "type": "compacted",
            "payload": {"summary": compacted_summary}
        });
        let request = serde_json::json!({
            "type": "event_msg",
            "payload": {"type": "user_message", "message": "Current user request"}
        });
        let answer_text = format!(
            "Current assistant answer with a large retained message: {}",
            "y".repeat(PROVIDER_LOG_BATCH_BYTES as usize + 64 * 1024)
        );
        let answer = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": answer_text}]
            }
        });
        let tool_command = format!(
            "printf large-tool-input-{}",
            "z".repeat(PROVIDER_LOG_BATCH_BYTES as usize + 32 * 1024)
        );
        let tool_call = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "shell_command",
                "call_id": "large-call",
                "input": {"command": tool_command}
            }
        });
        let tool_result = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call_output",
                "call_id": "large-call",
                "output": format!(
                    "large-tool-output-{}",
                    "q".repeat(PROVIDER_LOG_BATCH_BYTES as usize + 32 * 1024)
                )
            }
        });

        let mut context_line = serde_json::to_vec(&context).expect("serialize context record");
        context_line.push(b'\n');
        let mut content = Vec::new();
        content.extend(&context_line);
        for record in [compacted, request, answer, tool_call, tool_result] {
            content.extend(serde_json::to_vec(&record).expect("serialize provider record"));
            content.push(b'\n');
        }
        std::fs::write(&path, &content).expect("write oversized provider log");

        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture context before oversized record");
        assert!(first.next.normalizer_has_pending_events());
        assert_eq!(first.next.committed_offset, context_line.len() as u64);
        assert!(first.continue_immediately);

        let mut saved_incomplete = first.next.clone();
        saved_incomplete.status = "incomplete".to_string();
        saved_incomplete.reason = Some("provider_log_record_exceeds_batch_limit".to_string());
        let restored_incomplete: ProviderLogCaptureState = serde_json::from_str(
            &serde_json::to_string(&saved_incomplete).expect("serialize incomplete state"),
        )
        .expect("restore incomplete state");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored_incomplete.clone()),
            true,
        )
        .expect("capture oversized compacted record");
        assert_eq!(
            second.previous.as_ref().map(|state| state.status.as_str()),
            Some("incomplete")
        );
        assert_eq!(
            second
                .previous
                .as_ref()
                .and_then(|state| state.reason.as_deref()),
            Some("provider_log_record_exceeds_batch_limit")
        );
        assert!(second.next.committed_offset > first.next.committed_offset);
        assert_ne!(
            second.next.reason.as_deref(),
            Some("provider_log_record_exceeds_batch_limit")
        );
        assert!(second.next.normalizer_has_pending_events());

        let mut previous = Some(second.next);
        let mut events = second.events;
        for _ in 0..32 {
            let batch = acquire_provider_log_batch(
                "agent-1",
                "codex",
                &path,
                "codex:session:one",
                previous,
                true,
            )
            .expect("acquire post-compaction provider batch");
            let should_continue = batch.continue_immediately;
            events.extend(batch.events);
            previous = Some(batch.next);
            if !should_continue {
                break;
            }
        }

        let final_state = previous.expect("final capture state");
        assert_eq!(final_state.status, "complete");
        assert_eq!(
            final_state.committed_offset,
            std::fs::metadata(&path).expect("provider metadata").len()
        );
        assert!(events.iter().any(|event| {
            event.role == Some(AgentChatRole::User)
                && event.text.as_deref() == Some("Current user request")
                && event.metadata["request_root_id"].is_string()
        }));
        assert!(events.iter().any(|event| {
            event.role == Some(AgentChatRole::Assistant)
                && event
                    .text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Current assistant answer"))
        }));
        assert!(events.iter().any(|event| {
            event.kind == AgentChatEventKind::ToolCall
                && event.turn_id.as_deref() == Some("large-call")
                && event.command.as_deref().is_some_and(|command| {
                    command.starts_with("printf large-tool-input-")
                        && command.len() > PROVIDER_LOG_BATCH_BYTES as usize
                })
        }));
        assert!(events.iter().any(|event| {
            event.kind == AgentChatEventKind::ToolResult
                && event.turn_id.as_deref() == Some("large-call")
                && event
                    .text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("large-tool-output-"))
        }));
        assert!(events.iter().any(|event| {
            event.text.as_deref() == Some("Prior host context.")
                && event.metadata["request_root_id"].is_string()
        }));
    }

    #[test]
    fn disabled_span_is_not_normalized_and_cannot_carry_pending_context_forward() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let pending_context = r#"{"type":"response_item","payload":{"type":"message","id":"context-before-disable","role":"user","content":[{"type":"input_text","text":"Unresolved host context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"codex-turn-old"}}}"#;
        std::fs::write(&path, format!("{pending_context}\n")).expect("write pending context");
        let pending =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture pending context");
        assert!(pending.events.is_empty());
        assert!(pending.next.normalizer_has_pending_events());

        let disabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(pending.next),
            false,
            true,
        )
        .expect("open disabled span");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                let disabled_record = format!(
                    "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"SECRET_DISABLED{}\"}}}}",
                    "x".repeat(PROVIDER_LOG_BATCH_BYTES as usize + 1024)
                );
                writeln!(file, "{disabled_record}")
            })
            .expect("append disabled content");
        let enabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(disabled.next),
            true,
            true,
        )
        .expect("close disabled span");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Visible request\"}}}}")?;
                writeln!(file, "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"Visible answer\"}}}}")
            })
            .expect("append re-enabled content");

        let skipped = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(enabled.next),
            true,
        )
        .expect("skip disabled span");
        assert!(skipped.events.is_empty());
        assert!(skipped.continue_immediately);
        assert!(!skipped.next.normalizer_has_pending_events());
        let visible = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(skipped.next),
            true,
        )
        .expect("capture re-enabled content");

        let text = visible
            .events
            .iter()
            .filter_map(|event| event.text.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(text, vec!["Visible request", "Visible answer"]);
        assert!(visible.events.iter().all(|event| {
            event.metadata["request_root_id"] != "context-before-disable"
                && event.metadata["provider_turn_id"] != "codex-turn-old"
        }));
    }

    #[test]
    fn an_initially_absent_provider_log_is_optional_without_capture_state() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");

        let observed = observe_provider_log_policy_with_initial_absence(
            &path,
            "mock:session:one",
            None,
            true,
            true,
        )
        .expect("initially absent source is optional");

        assert!(observed.is_none());
    }

    #[test]
    fn a_missing_provider_log_after_observation_remains_an_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(&path, "{}\n").expect("write provider log");

        let observed = observe_provider_log_policy_with_initial_absence(
            &path,
            "codex:session:one",
            None,
            true,
            true,
        )
        .expect("observe existing source")
        .expect("existing source returns capture state");
        std::fs::remove_file(&path).expect("remove provider log");

        let error = observe_provider_log_policy_with_initial_absence(
            &path,
            "codex:session:one",
            Some(observed.next),
            true,
            true,
        )
        .expect_err("observed source disappearance must remain an error");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn initially_disabled_fresh_source_skips_its_existing_prefix() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"SECRET_BEFORE_FIRST_CAPTURE\"}}\n",
        )
        .expect("write pre-existing provider event");
        let existing_len = std::fs::metadata(&path).expect("provider metadata").len();

        let disabled = observe_provider_log_policy(&path, "codex:session:one", None, false, true)
            .expect("record initial disabled policy");
        let batch = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(disabled.next),
            true,
        )
        .expect("acquire while initially disabled");

        assert!(batch.events.is_empty());
        assert_eq!(batch.next.committed_offset, existing_len);
    }

    #[test]
    fn disable_then_enable_before_first_acquisition_skips_only_the_disabled_prefix() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"SECRET_BEFORE_FIRST_CAPTURE\"}}\n",
        )
        .expect("write pre-existing provider event");
        let disabled = observe_provider_log_policy(&path, "codex:session:one", None, false, true)
            .expect("record initial disabled policy");
        let enabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(disabled.next),
            true,
            true,
        )
        .expect("re-enable before acquisition");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Visible after enable\"}}}}")
            })
            .expect("append enabled provider event");

        let batch = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(enabled.next),
            true,
        )
        .expect("acquire after re-enable");

        let text = batch
            .events
            .iter()
            .filter_map(|event| event.text.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(text, vec!["Visible after enable"]);
    }

    #[test]
    fn enabled_backlog_before_a_later_disable_remains_acquirable() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Enabled backlog\"}}\n",
        )
        .expect("write enabled backlog");
        let enabled = observe_provider_log_policy(&path, "codex:session:one", None, true, true)
            .expect("observe enabled fresh source");
        let disabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(enabled.next),
            false,
            true,
        )
        .expect("disable after enabled backlog");

        let batch = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(disabled.next),
            true,
        )
        .expect("acquire enabled backlog");

        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0].text.as_deref(), Some("Enabled backlog"));
    }

    #[test]
    fn zero_byte_disabled_interval_still_resets_pending_context() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"id\":\"old-context\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Old pending context\"}],\"internal_chat_message_metadata_passthrough\":{\"turn_id\":\"old-turn\"}}}\n",
        )
        .expect("write pending context");
        let pending =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture pending context");
        let disabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(pending.next),
            false,
            true,
        )
        .expect("disable logging");
        let enabled = observe_provider_log_policy(
            &path,
            "codex:session:one",
            Some(disabled.next),
            true,
            true,
        )
        .expect("re-enable without intervening bytes");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"New request\"}}}}")
            })
            .expect("append new request");
        let batch = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(enabled.next),
            true,
        )
        .expect("capture after zero-byte disabled interval");

        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0].text.as_deref(), Some("New request"));
        assert_ne!(batch.events[0].metadata["provider_turn_id"], "old-turn");
    }

    #[test]
    fn unknown_existing_prefix_is_skipped_without_guessing_context() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"id\":\"old-context\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Unknown old context\"}],\"internal_chat_message_metadata_passthrough\":{\"turn_id\":\"old-turn\"}}}\n",
        )
        .expect("write unknown prefix");
        let initial = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:resumed",
            None,
            false,
        )
        .expect("initialize unknown source");
        assert!(initial.events.is_empty());
        assert_eq!(
            initial.next.unknown_before_offset,
            Some(initial.next.committed_offset)
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"New request\"}}}}")
            })
            .expect("append new request");
        let next = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:resumed",
            Some(initial.next),
            false,
        )
        .expect("capture after unknown prefix");

        assert_eq!(next.events.len(), 1);
        assert_eq!(next.events[0].text.as_deref(), Some("New request"));
        assert_ne!(next.events[0].metadata["provider_turn_id"], "old-turn");
    }

    #[test]
    fn partial_line_waits_for_newline_without_advancing_past_it() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let complete = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Complete request\"}}\n";
        let partial = "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"Partial";
        std::fs::write(&path, format!("{complete}{partial}"))
            .expect("write complete and partial records");
        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture complete prefix");
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.next.status, "pending");
        assert_eq!(
            first.next.reason.as_deref(),
            Some("provider_log_partial_record")
        );
        assert_eq!(first.next.committed_offset, complete.len() as u64);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, " answer\"}}}}")
            })
            .expect("finish partial record");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(first.next),
            true,
        )
        .expect("capture completed record");
        assert_eq!(second.events.len(), 1);
        assert_eq!(second.events[0].text.as_deref(), Some("Partial answer"));
        assert_eq!(second.next.status, "complete");
    }

    #[test]
    fn oversized_partial_record_waits_at_same_cursor_then_recovers_after_append() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let complete = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Complete request\"}}\n";
        let partial = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"Partial{}",
            "x".repeat(PROVIDER_LOG_BATCH_BYTES as usize + 1024)
        );
        std::fs::write(&path, format!("{complete}{partial}"))
            .expect("write complete prefix and oversized partial record");

        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture complete prefix");
        assert_eq!(first.next.status, "pending");
        assert_eq!(
            first.next.reason.as_deref(),
            Some("provider_log_batch_limit")
        );
        assert!(first.continue_immediately);
        assert_eq!(first.next.committed_offset, complete.len() as u64);

        let waiting = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(first.next),
            true,
        )
        .expect("wait for oversized partial record");
        assert!(waiting.events.is_empty());
        assert_eq!(waiting.next.status, "pending");
        assert_eq!(
            waiting.next.reason.as_deref(),
            Some("provider_log_partial_record")
        );
        assert!(!waiting.continue_immediately);
        assert_eq!(waiting.next.committed_offset, complete.len() as u64);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, " answer\"}}}}")
            })
            .expect("finish oversized partial record");
        let recovered = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(waiting.next),
            true,
        )
        .expect("capture appended record");
        assert_eq!(recovered.events.len(), 1);
        assert!(recovered.events[0]
            .text
            .as_deref()
            .is_some_and(|text| text.starts_with("Partial")));
        assert_eq!(recovered.next.status, "complete");
    }

    #[test]
    fn codex_large_pending_context_advances_and_releases_with_original_source_coordinates() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let initial = "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"turn-a\"}}\n";
        std::fs::write(&path, initial).expect("write initial turn");
        let initial_batch =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("commit initial turn");
        let original_offset = initial_batch.next.committed_offset;
        assert_eq!(original_offset, initial.len() as u64);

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
        });
        let context_line = format!("{context}\n");
        assert!((context_line.len() as u64) < PROVIDER_LOG_MAX_RECORD_BYTES);
        let mut semantic_state = TranscriptNormalizationState::default();
        let semantic_events = normalize_chat_lines_with_state(
            "agent-1",
            "codex",
            [initial.trim_end(), context_line.trim_end()],
            &mut semantic_state,
            false,
            false,
        )
        .expect("classify the same context without duplicate raw metadata");
        assert!(semantic_events.is_empty());
        assert!(semantic_state.has_pending_events());
        semantic_state.visit_pending_events(&mut |event| {
            assert_eq!(event.role, Some(AgentChatRole::User));
            assert_eq!(event.metadata["input_origin"], "context_injection");
            assert_eq!(event.metadata["provider_turn_id"], "turn-a");
            assert!(event.metadata.get("request_root_id").is_none());
            assert!(event.text.as_deref() == Some(text.as_str()));
        });
        assert!(
            serde_json::to_vec(&semantic_state)
                .expect("measure semantic state")
                .len()
                < 1024 * 1024
        );

        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open context log")
            .write_all(context_line.as_bytes())
            .expect("append context");
        let pending = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(initial_batch.next),
            true,
        )
        .expect("capture supported large context");
        assert_eq!(
            pending.next.status,
            "pending",
            "supported context stalled: consumed={} offset={} previous={} reason={:?}",
            pending.consumed_bytes,
            pending.next.committed_offset,
            original_offset,
            pending.next.reason
        );
        assert_eq!(pending.consumed_bytes, context_line.len() as u64);
        assert_eq!(
            pending.next.committed_offset,
            original_offset + context_line.len() as u64
        );
        assert!(pending.events.is_empty());
        assert!(pending.next.normalizer_has_pending_events());
        let mut original_source_ref = None;
        pending
            .next
            .normalizer
            .clone()
            .visit_pending_events(&mut |event| {
                assert!(event.text.as_deref() == Some(text.as_str()));
                assert_eq!(
                    event.metadata["chat_source_start"],
                    serde_json::json!(original_offset)
                );
                assert_eq!(
                    event.metadata["chat_source_end"],
                    serde_json::json!(original_offset + context_line.len() as u64)
                );
                assert!(event
                    .metadata
                    .get(crate::providers::chat_transcript::PROVIDER_RAW_LINE_METADATA_KEY)
                    .is_none());
                original_source_ref = event.metadata["chat_source_ref"]
                    .as_str()
                    .map(str::to_owned);
            });
        let original_source_ref = original_source_ref.expect("physical source reference");
        let persisted = serde_json::to_string(&pending.next).expect("persist pending state");
        let restored: ProviderLogCaptureState =
            serde_json::from_str(&persisted).expect("restore pending state");
        let next_turn = concat!(
            "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"turn-b\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",",
            "\"id\":\"request-b\",\"role\":\"user\",",
            "\"content\":[{\"type\":\"input_text\",\"text\":\"Turn B request\"}],",
            "\"internal_chat_message_metadata_passthrough\":",
            "{\"turn_id\":\"turn-b\",\"content_item_kinds\":[\"user.text\"]}}}\n"
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open boundary log")
            .write_all(next_turn.as_bytes())
            .expect("append boundary");
        let released = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored.clone()),
            true,
        )
        .expect("release context after restart");
        let retry = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored),
            true,
        )
        .expect("retry identical committed state");
        assert_eq!(released.events, retry.events);
        assert_eq!(released.next, retry.next);
        assert_eq!(released.events.len(), 2);
        assert!(released.events[0].text.as_deref() == Some(text.as_str()));
        assert_eq!(released.events[0].role, Some(AgentChatRole::System));
        assert_eq!(
            released.events[0].metadata["chat_source_ref"],
            original_source_ref
        );
        assert_eq!(
            released.events[0].metadata["chat_source_start"],
            serde_json::json!(original_offset)
        );
        assert!(released.events[0].metadata.get("request_root_id").is_none());
        assert_eq!(released.events[1].text.as_deref(), Some("Turn B request"));
        assert!(!released.next.normalizer_has_pending_events());
        assert_eq!(released.next.status, "complete");
    }

    #[test]
    fn codex_turn_boundary_after_restart_preserves_pending_source_coordinates() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let first_lines = [
            r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"assistant-a","role":"assistant","content":[{"type":"output_text","text":"Turn A answer"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a"}}}"#,
            r#"{"type":"response_item","payload":{"type":"message","id":"context-b","role":"user","content":[{"type":"input_text","text":"Turn B context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["agents_md.instructions"]}}}"#,
        ];
        let first_content = format!("{}\n", first_lines.join("\n"));
        std::fs::write(&path, &first_content).expect("write pending native turns");
        let mut first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture pending turns");
        assert!(first.events.is_empty());
        let mut original_coordinates = std::collections::HashMap::new();
        first.next.normalizer.visit_pending_events(&mut |event| {
            original_coordinates.insert(
                event.text.clone().expect("pending row text"),
                (
                    event.metadata["chat_source_start"].clone(),
                    event.metadata["chat_source_end"].clone(),
                    event.metadata["chat_source_ref"].clone(),
                ),
            );
        });
        assert_eq!(original_coordinates.len(), 3);
        assert_eq!(
            original_coordinates["Turn A context"].0,
            serde_json::json!(first_lines[0].len() + 1)
        );
        let persisted = serde_json::to_string(&first.next).expect("persist pending capture state");
        let restored = serde_json::from_str(&persisted).expect("restore pending capture state");
        let boundary = r#"{"type":"turn_context","payload":{"turn_id":"turn-b"}}"#;
        let request = r#"{"type":"response_item","payload":{"type":"message","id":"request-b","role":"user","content":[{"type":"input_text","text":"Turn B request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["user.text"]}}}"#;
        std::fs::write(&path, format!("{first_content}{boundary}\n{request}\n"))
            .expect("append the next native turn and request");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored),
            true,
        )
        .expect("release prior turn and bind the next turn");
        assert_eq!(second.events.len(), 4);
        for event in &second.events[..3] {
            let expected = &original_coordinates[event.text.as_deref().expect("released text")];
            assert_eq!(event.metadata["chat_source_start"], expected.0);
            assert_eq!(event.metadata["chat_source_end"], expected.1);
            assert_eq!(event.metadata["chat_source_ref"], expected.2);
            assert!(!expected.2.is_null());
        }
        assert!(second.events[0].metadata.get("request_root_id").is_none());
        assert_eq!(second.events[2].metadata["request_root_id"], "request-b");
        assert_eq!(second.events[3].metadata["request_root_id"], "request-b");
        assert!(!second.next.normalizer_has_pending_events());
    }

    #[test]
    fn codex_context_after_cross_batch_user_prompt_keeps_request_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let user = r#"{"type":"response_item","payload":{"type":"message","id":"request-1","role":"user","content":[{"type":"input_text","text":"Current request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-1","content_item_kinds":["user.text"]}}}"#;
        let filler = (0..1_000)
            .map(|index| {
                format!(
                    r#"{{"type":"response_item","payload":{{"type":"custom_tool_call_output","call_id":"filler-{index}","output":"{}"}}}}"#,
                    "filler-output-".to_string() + &"x".repeat(160)
                )
            })
            .collect::<Vec<_>>();
        let context = r#"{"type":"response_item","payload":{"type":"message","id":"context-after","role":"user","content":[{"type":"input_text","text":"Late workspace context."}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-1","content_item_kinds":["agents_md.instructions"]}}}"#;
        let content = format!("{user}\n{}\n{context}\n", filler.join("\n"));
        assert!(content.len() > PROVIDER_LOG_BATCH_BYTES as usize);
        std::fs::write(&path, content).expect("write cross-batch Codex context");

        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture user prompt and first batch");
        let request_root_id = first
            .events
            .iter()
            .find(|event| event.text.as_deref() == Some("Current request"))
            .and_then(|event| event.metadata["request_root_id"].as_str())
            .expect("known Codex request root")
            .to_string();
        assert!(first.continue_immediately);

        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(first.next),
            true,
        )
        .expect("capture context after the batch boundary");
        let context_event = second
            .events
            .iter()
            .find(|event| event.text.as_deref() == Some("Late workspace context."))
            .expect("cross-batch context is emitted immediately");
        assert_eq!(context_event.metadata["request_root_id"], request_root_id);
        assert_eq!(context_event.metadata["provider_turn_id"], "turn-1");
        assert_eq!(
            context_event.metadata["causal_ref"],
            "provider:message:context-after"
        );
        assert!(!second.next.normalizer_has_pending_events());
    }

    #[test]
    fn codex_distinct_turn_boundary_flushes_persisted_context_and_retries_stably() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let first_lines = concat!(
            r#"{"type":"turn_context","payload":{"turn_id":"turn-a"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","id":"context-a","role":"user","content":[{"type":"input_text","text":"Turn A context"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-a","content_item_kinds":["agents_md.instructions"]}}}"#,
            "\n"
        );
        std::fs::write(&path, first_lines).expect("write first Codex batch");
        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("acquire first Codex batch");
        assert!(first.events.is_empty());
        assert!(first.next.normalizer_has_pending_events());

        let persisted = serde_json::to_string(&first.next).expect("persist first capture state");
        let restored: ProviderLogCaptureState =
            serde_json::from_str(&persisted).expect("restore first capture state");
        let second_lines = concat!(
            r#"{"type":"turn_context","payload":{"turn_id":"turn-b"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","id":"request-b","role":"user","content":[{"type":"input_text","text":"Turn B request"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-b","content_item_kinds":["user.text"]}}}"#,
            "\n"
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                file.write_all(second_lines.as_bytes())
            })
            .expect("append next Codex batch");

        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored.clone()),
            true,
        )
        .expect("acquire second Codex batch");
        let retry = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored),
            true,
        )
        .expect("retry second Codex batch from the same persisted state");

        assert_eq!(second.previous.as_ref(), Some(&first.next));
        assert!(second.next.committed_offset > first.next.committed_offset);
        assert_eq!(retry.events, second.events);
        assert_eq!(retry.next, second.next);
        assert_eq!(second.events.len(), 2);
        assert_eq!(second.events[0].text.as_deref(), Some("Turn A context"));
        assert_eq!(second.events[0].role, Some(AgentChatRole::System));
        assert_eq!(second.events[0].metadata["provider_turn_id"], "turn-a");
        assert!(second.events[0].metadata.get("request_root_id").is_none());
        assert_eq!(second.events[1].text.as_deref(), Some("Turn B request"));
        assert_eq!(second.events[1].metadata["request_root_id"], "request-b");
        assert!(!second.next.normalizer_has_pending_events());
    }

    #[test]
    fn serialized_restart_state_keeps_explicit_tool_identity() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"name\":\"shell_command\",\"call_id\":\"call-before-restart\",\"input\":{\"command\":\"npm test\"}}}\n",
        )
        .expect("write tool call");
        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("capture tool call");
        let persisted = serde_json::to_string(&first.next).expect("serialize capture state");
        let restored: ProviderLogCaptureState =
            serde_json::from_str(&persisted).expect("restore capture state");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write as _;
                writeln!(file, "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"custom_tool_call_output\",\"call_id\":\"call-before-restart\",\"output\":\"passed\"}}}}")
            })
            .expect("append tool result");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(restored),
            true,
        )
        .expect("resume after restart");

        assert_eq!(second.events.len(), 1);
        assert_eq!(second.events[0].kind, AgentChatEventKind::ToolResult);
        assert_eq!(
            second.events[0].turn_id.as_deref(),
            Some("call-before-restart")
        );
    }

    #[test]
    fn pending_normalization_state_limit_fails_without_cursor_progress() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let content = (0..=256)
            .map(|index| {
                format!("{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"id\":\"context-{index}\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"context\"}}],\"internal_chat_message_metadata_passthrough\":{{\"turn_id\":\"turn-{index}\"}}}}}}")
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&path, content).expect("write excessive pending context");
        let batch =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("state limit is represented as capture status");

        assert!(batch.events.is_empty());
        assert_eq!(batch.next.status, "incomplete");
        assert!(batch
            .next
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("pending-event limit exceeded")));
        assert_eq!(batch.next.committed_offset, 0);
    }

    #[test]
    fn tool_roots_beyond_the_state_bound_keep_capture_progressing() {
        // A long Claude session makes more tool calls than the saved-state
        // bound. Capture keeps advancing instead of stopping for the session.
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        let tool_count = crate::providers::chat_transcript::MAX_TOOL_REQUEST_ROOTS + 200;
        let tool_use = |index: usize| {
            format!(
                "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"tool_use\",\"name\":\"Bash\",\"id\":\"call-{index}\",\"input\":{{\"command\":\"true\"}}}}]}}}}\n"
            )
        };
        let tool_result = |index: usize| {
            format!(
                "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"call-{index}\",\"content\":\"ok\"}}]}}}}\n"
            )
        };
        let calls = (0..tool_count).map(tool_use).collect::<String>();
        assert!(calls.len() < PROVIDER_LOG_BATCH_BYTES as usize);
        std::fs::write(&path, &calls).expect("write many tool calls");

        let first = acquire_provider_log_batch(
            "agent-1",
            "claude",
            &path,
            "claude:session:one",
            None,
            true,
        )
        .expect("acquire tool calls");
        assert_ne!(first.next.status, "incomplete", "{:?}", first.next.reason);
        assert_eq!(first.next.committed_offset, calls.len() as u64);
        assert_eq!(
            first
                .events
                .iter()
                .filter(|event| event.kind == AgentChatEventKind::ToolCall)
                .count(),
            tool_count
        );

        // Results for an evicted call and for the newest call both continue
        // capture from the saved state.
        let results = tool_result(0) + &tool_result(tool_count - 1);
        std::fs::write(&path, calls.clone() + &results).expect("append tool results");
        let second = acquire_provider_log_batch(
            "agent-1",
            "claude",
            &path,
            "claude:session:one",
            Some(first.next),
            true,
        )
        .expect("acquire tool results");
        assert_ne!(second.next.status, "incomplete", "{:?}", second.next.reason);
        assert_eq!(
            second.next.committed_offset,
            (calls.len() + results.len()) as u64
        );
        assert!(!second.events.is_empty());
    }

    #[test]
    fn same_path_replacement_fails_closed_on_native_identity() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(&path, "{\"type\":\"ignored\"}\n").expect("write original");
        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("first batch");

        let replacement = temp.path().join("replacement.jsonl");
        std::fs::write(&replacement, "{\"type\":\"ignored\"}\n").expect("write replacement");
        std::fs::remove_file(&path).expect("remove original");
        std::fs::rename(&replacement, &path).expect("replace at same path");
        let second = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(first.next),
            true,
        )
        .expect("replacement observation");

        assert_eq!(second.next.status, "incomplete");
        assert_eq!(
            second.next.reason.as_deref(),
            Some("provider_log_source_replaced")
        );
        assert_eq!(second.consumed_bytes, 0);
    }

    #[test]
    fn truncation_and_cursor_anchor_rewrite_fail_closed() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.jsonl");
        std::fs::write(&path, "{\"type\":\"ignored\",\"value\":\"original\"}\n")
            .expect("write original");
        let first =
            acquire_provider_log_batch("agent-1", "codex", &path, "codex:session:one", None, true)
                .expect("first batch");
        let committed = first.next.clone();

        std::fs::write(&path, "{}\n").expect("truncate source");
        let truncated = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(committed.clone()),
            true,
        )
        .expect("truncation observation");
        assert_eq!(
            truncated.next.reason.as_deref(),
            Some("provider_log_truncated")
        );

        std::fs::write(&path, "{\"type\":\"ignored\",\"value\":\"rewritten\"}\n")
            .expect("rewrite source");
        let rewritten = acquire_provider_log_batch(
            "agent-1",
            "codex",
            &path,
            "codex:session:one",
            Some(committed),
            true,
        )
        .expect("rewrite observation");
        assert_eq!(
            rewritten.next.reason.as_deref(),
            Some("provider_log_continuity_mismatch")
        );
    }
}

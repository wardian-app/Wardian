//! Read native provider metadata for display only. The Watch owns this small
//! cursor for exactly one launch. No messages or terminal text are retained.
use super::{query_timestamp_millis, AgentSnapshot};
use crate::commands::provider_log_acquisition::{
    native_file_identity, published_anchor_matches, read_anchor, ProviderLogContinuityAnchor,
    ProviderLogNativeIdentity,
};
use crate::state::ActiveAgent;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use wardian_core::models::agent_telemetry::{ModelSource, ObservedModel};
use wardian_core::models::AgentConfig;

mod opencode;

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelTracker {
    started_ms: Option<i64>,
    binding: Option<(u64, String, String)>,
    cursor: Option<Cursor>,
    latest: Option<(i64, ModelSource, String)>,
}

#[derive(Clone, Debug)]
struct Cursor {
    file: ProviderLogNativeIdentity,
    position: u64,
    anchor: ProviderLogContinuityAnchor,
    skip_partial: bool,
}

impl ModelTracker {
    pub(crate) fn new(started_ms: i64) -> Self {
        Self {
            started_ms: Some(started_ms),
            ..Default::default()
        }
    }

    fn observe(&mut self, generation: u64, provider: &str, id: &str, path: Option<&Path>) {
        let Some(start) = self.started_ms else { return };
        let binding = (generation, provider.to_owned(), id.to_owned());
        if self.binding.as_ref() != Some(&binding) {
            self.binding = Some(binding);
            self.cursor = None;
            self.latest = None;
        }
        match provider {
            "antigravity" => {
                self.latest = path
                    .and_then(|path| {
                        super::AntigravityProvider::last_planner_model(path, id, start)
                    })
                    .filter(|model| valid_id(model))
                    .map(|model| (start, ModelSource::LastTurn, model));
            }
            "opencode" => {
                self.latest = opencode::observed_model(id, start)
                    .filter(|model| valid_id(model))
                    .map(|model| (start, ModelSource::LastTurn, model));
            }
            "codex" | "pi" | "claude" | "gemini" => {
                match path.map(|path| self.advance(path, provider, id, start)) {
                    Some(Ok(())) => {}
                    Some(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Some(Err(_)) | None => {
                        self.cursor = None;
                        self.latest = None;
                    }
                }
            }
            _ => {}
        }
    }

    // Advance independently of mtime, even when one append exceeds the
    // ordinary status tail. A partial record is retried from its first byte.
    fn advance(
        &mut self,
        path: &Path,
        provider: &str,
        id: &str,
        start: i64,
    ) -> std::io::Result<()> {
        const BUDGET: u64 = super::log_read::LOG_PARSE_TAIL_BYTES;
        let _reader = crate::state::telemetry_ingest::codex_observation::read(path)
            .ok_or(std::io::ErrorKind::WouldBlock)?;
        let mut file = File::open(path)?;
        let identity = native_file_identity(&file)?;
        let metadata = file.metadata()?;
        let len = metadata.len();
        let previous = self.cursor.take();
        let previous = previous.filter(|cursor| {
            cursor.file == identity
                && cursor.position <= len
                && published_anchor_matches(&mut file, &cursor.anchor).unwrap_or(false)
        });
        let (offset, mut skip) = if let Some(cursor) = previous {
            (cursor.position, cursor.skip_partial)
        } else {
            self.latest = None;
            if !header_matches(&mut file, provider, id)? {
                return Ok(());
            }
            // For resumed logs do not replay years of history. Files born
            // during this launch can be consumed incrementally from byte zero.
            let fresh = metadata
                .created()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|time| time.as_millis() as i64 >= start);
            let offset = if fresh { 0 } else { len.saturating_sub(BUDGET) };
            (offset, offset > 0)
        };
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(BUDGET.min(len - offset))
            .read_to_end(&mut bytes)?;
        let mut position = offset;
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                // A single oversized row must never pin the cursor forever.
                if skip || line.len() as u64 == BUDGET {
                    skip = true;
                    position += line.len() as u64;
                }
                break;
            }
            position += line.len() as u64;
            if std::mem::take(&mut skip) {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if provider == "gemini" {
                if record.get("$rewindTo").is_some() {
                    self.latest = None;
                }
                if record["$set"]
                    .get("sessionId")
                    .is_some_and(|session| session != id)
                    || record["$set"]
                        .get("kind")
                        .is_some_and(|kind| kind != "main")
                {
                    self.latest = None;
                    return Ok(());
                }
            }
            if let Some((time, source, model)) = candidate(provider, id, &record) {
                if time >= start && self.latest.as_ref().is_none_or(|last| time >= last.0) {
                    self.latest = Some((time, source, model));
                }
            }
        }
        self.cursor = Some(Cursor {
            file: identity,
            position,
            anchor: read_anchor(&mut file, position)?,
            skip_partial: skip,
        });
        Ok(())
    }
}

fn header_matches(file: &mut File, provider: &str, id: &str) -> std::io::Result<bool> {
    if provider == "claude" {
        // Each reply has its own sessionId.
        return Ok(true);
    }
    file.rewind()?;
    let mut first = Vec::new();
    BufReader::new(file.take(512 * 1024)).read_until(b'\n', &mut first)?;
    let Ok(header) = serde_json::from_slice::<Value>(&first) else {
        return Ok(false);
    };
    Ok(match provider {
        "codex" => {
            header["type"] == "session_meta"
                && header["payload"]["id"] == id
                && header["payload"]["source"].get("subagent").is_none()
        }
        "gemini" => header["sessionId"] == id && header["kind"] == "main",
        "pi" => header["type"] == "session" && header["id"] == id,
        _ => false,
    })
}

fn valid_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/:@+".contains(&c))
}

fn candidate(provider: &str, id: &str, record: &Value) -> Option<(i64, ModelSource, String)> {
    let time = query_timestamp_millis(record["timestamp"].as_str()?)?;
    let (source, model) = match (provider, record["type"].as_str()?) {
        ("codex", "turn_context") => {
            let payload = &record["payload"];
            let turn = payload["turn_id"].as_str()?;
            if turn.is_empty()
                || payload
                    .get("root_turn_id")
                    .is_some_and(|root| !root.is_null() && root != turn)
            {
                return None;
            }
            (ModelSource::LastTurn, payload["model"].as_str()?.to_owned())
        }
        ("gemini", "gemini")
            if record["id"].as_str().is_some_and(|id| !id.is_empty())
                && record.get("sessionId").is_none_or(|session| session == id) =>
        {
            (ModelSource::LastTurn, record["model"].as_str()?.to_owned())
        }
        ("pi", "model_change") => {
            let vendor = record["provider"].as_str()?;
            let name = record["modelId"].as_str()?;
            if !valid_id(vendor) || !valid_id(name) {
                return None;
            }
            (ModelSource::Selected, format!("{vendor}/{name}"))
        }
        ("claude", "assistant")
            if record["sessionId"] == id
                && record["isSidechain"] != true
                && record["agentId"].is_null()
                && record["message"]["role"] == "assistant" =>
        {
            (
                ModelSource::LastTurn,
                record["message"]["model"].as_str()?.to_owned(),
            )
        }
        _ => return None,
    };
    valid_id(&model).then_some((time, source, model))
}

/// Called under the per-agent telemetry work guard, never holding Watch during I/O.
pub(super) fn sample(snap: &AgentSnapshot, path: Option<&Path>) {
    let (Some(generation), Some(id)) = (
        snap.runtime_generation,
        snap.capture_conversation.as_deref(),
    ) else {
        return;
    };
    if snap.is_off || id.is_empty() {
        return;
    }
    let mut tracker = snap.watch_state.lock().unwrap().model_tracker.clone();
    tracker.observe(generation, &snap.provider, id, path);
    snap.watch_state.lock().unwrap().model_tracker = tracker;
}

/// Revalidate the live binding at publication. A busy or detached Watch
/// cannot supply model evidence to either desktop telemetry or Remote.
pub(crate) fn current(
    agent: &ActiveAgent,
    config: &AgentConfig,
    status: &str,
) -> Option<ObservedModel> {
    if config.is_off
        || matches!(
            wardian_core::identity::normalize_status(status).as_str(),
            "off" | "error" | "headless"
        )
    {
        return None;
    }
    let watch = agent.watch_state.try_lock().ok()?;
    let tracker = &watch.model_tracker;
    let (generation, provider, id) = tracker.binding.as_ref()?;
    if agent.runtime_generation != Some(*generation)
        || &config.provider != provider
        || config
            .resume_session
            .as_ref()
            .or(config.fresh_provider_session_id.as_ref())
            != Some(id)
    {
        return None;
    }
    let (_, source, model) = tracker.latest.as_ref()?;
    Some(ObservedModel {
        model: model.clone(),
        source: *source,
        provider: provider.clone(),
        provider_session_id: id.clone(),
        generation: *generation,
    })
}

#[cfg(test)]
mod tests;

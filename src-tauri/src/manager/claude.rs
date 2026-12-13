use crate::providers::claude::{classify_claude_user_event, ClaudeUserEventKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use wardian_core::models::AgentConfig;

/// Claude maps each path separator, colon, dot and ASCII space to a hyphen.
pub(crate) fn claude_project_dir_name(workspace: &str) -> String {
    workspace.replace([':', '\\', '/', '.', ' '], "-")
}

/// Only the workspace's current spelling and Wardian's literal-space spelling
/// can own a transcript. No search of other projects is needed.
pub(crate) fn claude_project_dirs(home: &Path, workspace: &str) -> Vec<PathBuf> {
    let projects = home.join(".claude").join("projects");
    let mut roots = vec![projects.join(claude_project_dir_name(workspace))];
    if workspace.contains(' ') {
        roots.push(projects.join(workspace.replace([':', '\\', '/', '.'], "-")));
    }
    roots
}

/// Missing permits fresh-title discovery. Ambiguous or unreadable candidates
/// do not, even if one file is newer or has the expected title.
pub(crate) fn claude_session_log(
    roots: &[PathBuf],
    session: &str,
) -> std::io::Result<Option<PathBuf>> {
    if session.is_empty()
        || !session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(std::io::Error::other("invalid Claude session filename"));
    }
    let mut found = None;
    for root in roots {
        let candidate = root.join(format!("{session}.jsonl"));
        match candidate.symlink_metadata() {
            Ok(meta) if meta.is_file() && found.is_none() => found = Some(candidate),
            Ok(_) => return Err(std::io::Error::other("ambiguous Claude transcript")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

/// Fresh Claude launches may receive a different UUID. Only a unique new
/// transcript with this runtime's provider-owned title may supply it.
pub(crate) fn discover_claude_log_for_session_name(
    roots: &[PathBuf],
    session_name: &str,
    ignored_paths: &HashSet<PathBuf>,
) -> Option<(PathBuf, String)> {
    let mut candidates = claude_log_paths(roots)
        .into_iter()
        .filter(|path| !ignored_paths.contains(path))
        .filter_map(|path| {
            let file = std::fs::File::open(&path).ok()?;
            let reader = std::io::BufReader::new(file);
            for line in std::io::BufRead::lines(reader).take(32) {
                let parsed: serde_json::Value = serde_json::from_str(&line.ok()?).ok()?;
                let matches_name = parsed
                    .get("customTitle")
                    .or_else(|| parsed.get("agentName"))
                    .and_then(|value| value.as_str())
                    == Some(session_name);
                if matches_name {
                    let session = path.file_stem()?.to_str()?;
                    if parsed
                        .get("sessionId")
                        .is_some_and(|id| id.as_str() != Some(session))
                    {
                        return None;
                    }
                    return Some(session.to_string());
                }
            }
            None
        });
    let session = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    let path = claude_session_log(roots, &session).ok()??;
    Some((path, session))
}

/// Snapshot both spellings so a fresh launch cannot adopt an older conversation.
pub(crate) fn claude_log_paths(roots: &[PathBuf]) -> HashSet<PathBuf> {
    roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension().and_then(|value| value.to_str()) == Some("jsonl")).then_some(path)
        })
        .collect()
}

pub(crate) fn claude_is_real_user_query(line: &serde_json::Value) -> bool {
    classify_claude_user_event(line) == ClaudeUserEventKind::RealQuery
}

pub(crate) fn claude_permission_hook_matches_session(
    event: &serde_json::Value,
    session_id: &str,
) -> bool {
    if session_id.trim().is_empty() {
        return false;
    }

    if event
        .get("session_id")
        .and_then(|v| v.as_str())
        .is_some_and(|sid| sid == session_id)
    {
        return true;
    }

    event
        .get("transcript_path")
        .and_then(|v| v.as_str())
        .and_then(|path| std::path::Path::new(path).file_stem())
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem == session_id)
}

/// Returns the Wardian and provider session identities accepted in Claude hook records.
/// Fresh Claude launches use `session_id` when no provider-specific identity is set.
pub(crate) fn claude_accepted_sessions(config: &AgentConfig) -> Vec<String> {
    let mut sessions = Vec::with_capacity(3);
    for session_id in [
        Some(config.session_id.as_str()),
        config.resume_session.as_deref(),
        config.fresh_provider_session_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let session_id = if session_id == config.session_id {
            session_id
        } else {
            session_id.trim()
        };
        if !session_id.is_empty() && !sessions.iter().any(|accepted| accepted == session_id) {
            sessions.push(session_id.to_string());
        }
    }
    sessions
}

pub(crate) fn claude_status_from_log(lines: &[serde_json::Value]) -> Option<String> {
    let mut has_activity = false;

    for line in lines.iter().rev() {
        let msg_type = line.get("type").and_then(|v| v.as_str()).unwrap_or("");

        match msg_type {
            "system" => {
                let subtype = line.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                if subtype == "permission_request" {
                    return Some("Action Needed".to_string());
                }
                if subtype == "turn_duration" {
                    return Some("Idle".to_string());
                }
            }
            "result" => {
                return Some("Idle".to_string());
            }
            "assistant" => {
                let stop_reason = line
                    .get("message")
                    .and_then(|m| m.get("stop_reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");

                if !stop_reason.is_empty() {
                    if stop_reason == "tool_use" {
                        // Activity signal, but keep searching for permission_request in this turn
                        has_activity = true;
                    } else {
                        // Definitive end of turn (end_turn, stop_sequence, etc.)
                        return Some("Idle".to_string());
                    }
                } else {
                    // Streaming or incomplete assistant message
                    return Some("Processing...".to_string());
                }
            }
            "user" => {
                let kind = classify_claude_user_event(line);
                if kind == ClaudeUserEventKind::RealQuery || kind == ClaudeUserEventKind::ToolResult
                {
                    // Start of turn or handled tool result
                    return Some("Processing...".to_string());
                }
                // Other user events are just activity
                has_activity = true;
            }
            "progress" => {
                return Some("Processing...".to_string());
            }
            _ => {}
        }
    }

    if has_activity {
        Some("Processing...".to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claude_status_from_log_ignores_local_commands_after_idle() {
        let lines = vec![
            serde_json::json!({
                "type": "assistant",
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "done" }],
                    "stop_reason": "end_turn"
                }
            }),
            serde_json::json!({ "type": "system", "subtype": "turn_duration" }),
            serde_json::json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": "<local-command-caveat>Do not respond.</local-command-caveat>"
                }
            }),
            serde_json::json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": "<command-name>/model</command-name><command-message>model</command-message>"
                }
            }),
            serde_json::json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": "<local-command-stdout>Set model to Opus 4.6</local-command-stdout>"
                }
            }),
            serde_json::json!({ "type": "custom-title" }),
            serde_json::json!({ "type": "file-history-snapshot" }),
        ];

        assert_eq!(claude_status_from_log(&lines), Some("Idle".to_string()));
    }

    #[test]
    fn claude_status_from_log_treats_real_user_prompt_as_processing() {
        let lines = vec![
            serde_json::json!({
                "type": "assistant",
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "done" }],
                    "stop_reason": "end_turn"
                }
            }),
            serde_json::json!({
                "type": "user",
                "message": { "role": "user", "content": "Please continue." }
            }),
        ];

        assert_eq!(
            claude_status_from_log(&lines),
            Some("Processing...".to_string())
        );
    }

    #[test]
    fn claude_permission_hook_ignores_other_transcript_sessions() {
        let event = serde_json::json!({
            "session_id": "other-session",
            "transcript_path": "/tmp/claude-projects/wardian/other-session.jsonl",
            "tool_name": "Bash"
        });

        assert!(!claude_permission_hook_matches_session(
            &event,
            "expected-session"
        ));
    }

    #[test]
    fn claude_permission_hook_accepts_matching_transcript_session() {
        let event = serde_json::json!({
            "session_id": "expected-session",
            "transcript_path": "/tmp/claude-projects/wardian/expected-session.jsonl",
            "tool_name": "Bash"
        });

        assert!(claude_permission_hook_matches_session(
            &event,
            "expected-session"
        ));
    }

    #[test]
    fn claude_session_log_requires_one_exact_match_across_project_spellings() {
        let home = tempfile::tempdir().unwrap();
        let roots = claude_project_dirs(home.path(), "/workspace/Project Name");
        let projects = home.path().join(".claude/projects");
        let id = uuid::Uuid::new_v4().to_string();
        let name = format!("{id}.jsonl");
        let write = |project: &str| {
            let dir = projects.join(project);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(&name);
            std::fs::write(&path, "{}\n").unwrap();
            path
        };
        write("-workspace-Other");
        assert_eq!(claude_session_log(&roots, &id).unwrap(), None);
        let legacy = write("-workspace-Project Name");
        assert_eq!(
            claude_session_log(&roots, &id).unwrap(),
            Some(legacy.clone())
        );
        let current = write("-workspace-Project-Name");
        assert!(claude_session_log(&roots, &id).is_err());
        std::fs::remove_file(legacy).unwrap();
        assert_eq!(claude_session_log(&roots, &id).unwrap(), Some(current));
        assert_eq!(claude_session_log(&roots, "rotated").unwrap(), None);
        assert!(claude_session_log(&roots, "../other").is_err());
    }

    #[test]
    fn discovers_new_log_by_provider_owned_agent_name() {
        let root = tempfile::tempdir().expect("temp dir");
        let path = root.path().join("provider-session.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"custom-title\",\"customTitle\":\"Wardian test\",\"sessionId\":\"provider-session\"}\n",
        )
        .expect("log");

        assert_eq!(
            discover_claude_log_for_session_name(
                &[root.path().to_path_buf()],
                "Wardian test",
                &std::collections::HashSet::new(),
            ),
            Some((path, "provider-session".to_string()))
        );
    }

    #[test]
    fn fresh_discovery_ignores_logs_that_existed_before_launch() {
        let root = tempfile::tempdir().expect("temp dir");
        let roots = claude_project_dirs(root.path(), "/workspace/Project Name");
        for dir in &roots {
            std::fs::create_dir_all(dir).unwrap();
        }
        let stale_path = roots[1].join("paused-provider-session.jsonl");
        std::fs::write(
            &stale_path,
            "{\"type\":\"custom-title\",\"customTitle\":\"Wardian test\",\"sessionId\":\"paused-provider-session\"}\n",
        )
        .expect("stale log");
        let ignored = claude_log_paths(&roots);

        let fresh_path = roots[0].join("fresh-provider-session.jsonl");
        std::fs::write(
            &fresh_path,
            "{\"type\":\"custom-title\",\"customTitle\":\"Wardian test\",\"sessionId\":\"fresh-provider-session\"}\n",
        )
        .expect("fresh log");

        assert_eq!(
            discover_claude_log_for_session_name(&roots, "Wardian test", &ignored),
            Some((fresh_path, "fresh-provider-session".to_string()))
        );
        std::fs::write(
            roots[1].join("other.jsonl"),
            r#"{"agentName":"Wardian test"}"#,
        )
        .unwrap();
        assert!(discover_claude_log_for_session_name(&roots, "Wardian test", &ignored).is_none());
    }

    #[test]
    fn claude_status_from_log_does_not_look_past_turn_boundary() {
        let lines = vec![
            serde_json::json!({ "type": "system", "subtype": "turn_duration" }), // Turn 1
            serde_json::json!({
                "type": "user",
                "message": { "role": "user", "content": "Query 2" }
            }), // Turn 2 start
            serde_json::json!({
                "type": "assistant",
                "message": { "role": "assistant", "content": [], "stop_reason": "tool_use" }
            }), // Turn 2 tool use
        ];

        // Should be Processing..., NOT Idle (from turn 1)
        assert_eq!(
            claude_status_from_log(&lines),
            Some("Processing...".to_string())
        );
    }

    #[test]
    fn claude_status_from_log_detects_action_needed_in_current_turn() {
        let lines = vec![
            serde_json::json!({ "type": "system", "subtype": "turn_duration" }), // Turn 1
            serde_json::json!({
                "type": "user",
                "message": { "role": "user", "content": "Query 2" }
            }),
            serde_json::json!({
                "type": "assistant",
                "message": { "role": "assistant", "content": [], "stop_reason": "tool_use" }
            }),
            serde_json::json!({ "type": "system", "subtype": "permission_request" }),
        ];

        assert_eq!(
            claude_status_from_log(&lines),
            Some("Action Needed".to_string())
        );
    }
}

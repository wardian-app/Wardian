use super::*;
use serde_json::json;
use std::io::Write;

fn context(time: &str, name: &str) -> Value {
    json!({"type":"turn_context","timestamp": time,"payload":{"turn_id":"t","model":name}})
}

#[test]
fn bounded_cursor_follows_switches_across_partial_rows_bursts_and_rotation() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let mut tracker = ModelTracker::new(1000);
    let header = json!({"type":"session_meta","payload":{"id":"native"}});
    let first = context("1970-01-01T00:00:01Z", "first");
    let second = context("1970-01-01T00:00:02Z", "second");
    writeln!(file, "{header}").unwrap();
    writeln!(file, "{}", context("1970-01-01T00:00:00Z", "stale")).unwrap();
    write!(file, "{first}").unwrap();
    let sample = |tracker: &mut ModelTracker, file: &tempfile::NamedTempFile| {
        tracker.observe(1, "codex", "native", Some(file.path()));
        tracker.latest.as_ref().map(|row| row.2.clone())
    };
    assert_eq!(sample(&mut tracker, &file), None);
    writeln!(file).unwrap();
    assert_eq!(sample(&mut tracker, &file).as_deref(), Some("first"));
    writeln!(file, "{second}").unwrap();
    // The switch is outside the four MiB tail by the next tick.
    file.write_all(&vec![
        b'x';
        super::super::log_read::LOG_PARSE_TAIL_BYTES as usize
            + 20
    ])
    .unwrap();
    writeln!(file, "\n{first}").unwrap();
    assert_eq!(sample(&mut tracker, &file).as_deref(), Some("second"));
    assert_eq!(sample(&mut tracker, &file).as_deref(), Some("second"));
    assert_eq!(sample(&mut tracker, &file).as_deref(), Some("second"));
    writeln!(file, "{}", context("1970-01-01T00:00:03Z", "first")).unwrap();
    assert_eq!(sample(&mut tracker, &file).as_deref(), Some("first"));
    std::fs::write(
        file.path(),
        format!(
            "{}\n{second}\n",
            json!({"type":"session_meta","payload":{"id":"different"}})
        ),
    )
    .unwrap();
    assert_eq!(sample(&mut tracker, &file), None);
}

#[test]
fn gemini_requires_the_main_recorder_and_claude_requires_the_bound_reply() {
    for provider in ["gemini", "claude"] {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let mut tracker = ModelTracker::new(1000);
        writeln!(file, "{}", json!({"kind":"main", "sessionId":"s"})).unwrap();
        for name in ["a", "c", "a"] {
            if name == "c" {
                // An idle /model b switch can leave the recorder byte-identical.
                // The next routed response may use c instead of the selection.
                tracker.observe(1, provider, "s", Some(file.path()));
                let (_, source, model) = tracker.latest.as_ref().unwrap();
                assert_eq!((*source, model.as_str()), (ModelSource::LastTurn, "a"));
            }
            let timestamp = "1970-01-01T00:00:02Z";
            let row = if provider == "gemini" {
                json!({"id":"reply","type":"gemini","timestamp":timestamp,"model":name})
            } else {
                json!({"type":"assistant","timestamp":timestamp,"sessionId":"s","message":{"role":"assistant","model":name}})
            };
            writeln!(file, "{row}").unwrap();
            writeln!(
                file,
                "{}",
                json!({"type":"user","timestamp":timestamp,"model":"b","content":"/model b"})
            )
            .unwrap();
            tracker.observe(1, provider, "s", Some(file.path()));
            assert_eq!(tracker.latest.as_ref().unwrap().2, name);
            assert_eq!(tracker.latest.as_ref().unwrap().1, ModelSource::LastTurn);
        }
        tracker.observe(1, provider, "other", Some(file.path()));
        assert!(tracker.latest.is_none());
        let child = json!({"kind":"subagent", "sessionId":"s"});
        let message = json!({"id":"reply","type":"gemini","timestamp":"1970-01-01T00:00:02Z","model":"child"});
        std::fs::write(file.path(), format!("{child}\n{message}\n")).unwrap();
        tracker.observe(1, provider, "s", Some(file.path()));
        assert!(tracker.latest.is_none());
    }
}

#[test]
fn only_native_primary_records_are_evidence() {
    let timestamp = "2026-12-01T00:00:00Z";
    let mut claude = json!({"type":"assistant","timestamp":timestamp,"sessionId":"s","message":{"role":"assistant","model":"sonnet","content":"model: opus"}});
    assert_eq!(candidate("claude", "s", &claude).unwrap().2, "sonnet");
    assert!(candidate("claude", "other", &claude).is_none());
    claude["isSidechain"] = json!(true);
    assert!(candidate("claude", "s", &claude).is_none());
    claude["isSidechain"] = json!(false);
    claude["message"]["model"] = json!("<synthetic>");
    assert!(candidate("claude", "s", &claude).is_none());
    claude["message"]["model"] = json!("\u{1b}[31munsafe");
    assert!(candidate("claude", "s", &claude).is_none());
    let mut child = context(timestamp, "child");
    child["payload"]["root_turn_id"] = json!("parent");
    assert!(candidate("codex", "s", &child).is_none());
    let mention = json!({"type":"message","timestamp":timestamp,"message":{"role":"user","model":"ignored","content":"/model ignore"}});
    for provider in ["claude", "codex", "pi", "gemini", "antigravity", "opencode"] {
        assert!(candidate(provider, "s", &mention).is_none());
    }
}

#[tokio::test]
async fn ordinary_telemetry_and_remote_follow_pi_without_touching_preferences() {
    let _home = crate::control::test_support::TestWardianHome::new_async().await;
    let state = crate::state::AppState::new();
    let mut agent = super::super::tests::test_active_agent("switch", "pi", "Idle", Some(123));
    agent.runtime_generation = Some(8);
    let config = agent.config.clone();
    config.lock().unwrap().resume_session = Some("bound".into());
    config.lock().unwrap().model = Some("saved".into());
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, r#"{{"type":"session","id":"bound"}}"#).unwrap();
    *agent.log_path.lock().unwrap() = Some(file.path().to_owned());
    agent.watch_state.lock().unwrap().model_tracker = ModelTracker::new(1);
    state.agents.lock().await.insert("switch".to_owned(), agent);
    for model in ["a", "b", "a"] {
        writeln!(file, "{}", json!({"type":"model_change","timestamp":"2026-11-01T00:00:00Z","modelId":model,"provider":"vendor"})).unwrap();
        let (rows, _) =
            super::super::collect_agent_metrics_with_sampler(&state, |_, _, _| None).await;
        let observed = rows[0].observed_model.as_ref().unwrap();
        assert_eq!(observed.model, format!("vendor/{model}"));
        assert_eq!(observed.source, ModelSource::Selected);
        assert_eq!(observed.generation, 8);
        let remote = crate::remote::operations::remote_agent_roster(&state).await;
        assert_eq!(
            remote[0].observed_model.as_ref().unwrap().model,
            observed.model
        );
        let wire = serde_json::to_string(&remote).unwrap();
        assert!(!wire.contains("bound") && !wire.contains("saved"));
        assert_eq!(config.lock().unwrap().model.as_deref(), Some("saved"));
    }
    config.lock().unwrap().resume_session = Some("different".into());
    assert!(
        crate::remote::operations::remote_agent_roster(&state).await[0]
            .observed_model
            .is_none()
    );
    let mut agents = state.agents.lock().await;
    let agent = agents.get_mut("switch").unwrap();
    config.lock().unwrap().resume_session = Some("bound".into());
    agent.runtime_generation = Some(9);
    assert!(current(agent, &config.lock().unwrap(), "Idle").is_none());
}

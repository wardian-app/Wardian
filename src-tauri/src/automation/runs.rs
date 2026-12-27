use crate::automation::{
    resolve::AgentBinding,
    runner::{HeadlessAgentRunner, TauriHeadlessAgentRunner, TauriLiveAgentRunner},
    LiveStepExecutor,
};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Emitter;
use wardian_core::automation::Blueprint;
use wardian_core::engine::event::{Event, EventKind, InboxAgent};
use wardian_core::engine::restart_recovery::{
    self, RecoveryEvidence, RecoveryPass, RecoveryReader,
};
use wardian_core::engine::store::{
    append_event, read_blueprint_snapshot, read_checkpoint, read_events, write_checkpoint,
};
use wardian_core::engine::{Engine, RunState, RunStatus};
use wardian_core::models::{AgentConfig, AutomationAssignments, AutomationRoleAssignment};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutomationRunInvocation {
    pub schema: u8,
    pub provider: String,
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    /// Listener invoker that fired this run. Additive alongside `schedule_id`
    /// rather than a shared `invoker_id`, because renaming would invalidate
    /// every run directory already on disk for no behavioral gain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener_id: Option<String>,
    /// Receipt key of the event that produced this run. A resume needs it to
    /// learn whether the same event has since produced another run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener_event: Option<String>,
    #[serde(default)]
    pub bindings: HashMap<String, String>,
    #[serde(default)]
    pub assignments: AutomationAssignments,
    /// Authenticated agent identity allowed to receive `memory_commit`
    /// mutations for this run. It is durable so approval/resume cannot lose
    /// the original authority boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_principal: Option<String>,
}

/// A durable automation-state change that the Inbox can project immediately.
///
/// The event is emitted only after a checkpoint has been written, so the
/// Inbox can always reload an approval gate from the run log instead of
/// maintaining a second automation lifecycle.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AutomationInboxUpdate {
    pub automation_id: String,
    pub run_instance_id: String,
    pub automation_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automation_agent: Option<InboxAgent>,
    pub status: String,
    pub error: Option<String>,
    pub summary: Option<String>,
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_recovery: Option<RecoveryEvidence>,
}

pub const AUTOMATION_INBOX_UPDATED_EVENT: &str = "automation-inbox-updated";

fn first_inbox_agent_path(run_root: &Path) -> PathBuf {
    run_root.join("first-inbox-agent.json")
}

/// Publish the admitted agent's identity once, before invoking its runner.
/// A resumed run keeps the first dispatch's name and stable ID.
pub(super) fn record_first_inbox_agent(run_root: &Path, agent: &InboxAgent) -> std::io::Result<()> {
    let path = first_inbox_agent_path(run_root);
    if path.try_exists()? {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(run_root)?;
    serde_json::to_writer(file.as_file_mut(), agent)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

/// Project the first dispatch and the immutable launch fallback. Legacy runs
/// may have dispatched an unrecorded agent before resuming on the new version.
pub(crate) fn automation_inbox_source<'a>(
    events: &'a [Event],
    run_root: &Path,
) -> Option<(&'a str, InboxAgent)> {
    let Some(EventKind::RunStarted {
        inbox_source: Some(source),
        ..
    }) = events.first().map(|event| &event.kind)
    else {
        return None;
    };
    let agent = std::fs::File::open(first_inbox_agent_path(run_root))
        .ok()
        .and_then(|file| serde_json::from_reader(file).ok())
        .unwrap_or_else(|| source.agent.clone());
    Some((&source.workflow_name, agent))
}

pub fn automation_inbox_update_with_name(
    automation_name: &str,
    run_root: &Path,
) -> Option<AutomationInboxUpdate> {
    automation_inbox_update_with_recovery(automation_name, run_root, &mut RecoveryReader::default())
}

pub(crate) fn automation_inbox_update_with_recovery(
    automation_name: &str,
    run_root: &Path,
    recovery: &mut RecoveryReader,
) -> Option<AutomationInboxUpdate> {
    let state = read_checkpoint(run_root).ok().flatten()?;
    let (status, error) = match state.status {
        RunStatus::AwaitingApproval => ("awaiting_approval", None),
        RunStatus::Completed => ("completed", None),
        RunStatus::Failed => ("failed", state.failure.clone()),
        RunStatus::Running => return None,
    };

    let events = read_events(run_root).unwrap_or_default();
    let restart_recovery = recovery.verified_evidence(run_root, &state, &events);
    let summary = events.iter().rev().find_map(|event| match &event.kind {
        EventKind::NodeCompleted { output, .. } | EventKind::DecisionCompleted { output, .. } => {
            output
                .get("text")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string)
        }
        _ => None,
    });
    let updated_at = events.last().map(|event| event.ts.clone());
    let (automation_name, automation_agent) = automation_inbox_source(&events, run_root)
        .map_or((automation_name, None), |(name, agent)| (name, Some(agent)));
    let approval_prompt = match events.last().map(|event| &event.kind) {
        Some(EventKind::AwaitingApproval { node }) if status == "awaiting_approval" => {
            read_blueprint_snapshot(run_root)
                .ok()
                .flatten()
                .and_then(|blueprint| {
                    blueprint
                        .find_node(node)
                        .map(|node| automation_approval_prompt(node).to_string())
                })
        }
        _ => None,
    };

    Some(AutomationInboxUpdate {
        automation_id: state.blueprint_id,
        run_instance_id: state.run_id,
        automation_name: automation_name.to_string(),
        automation_agent,
        status: status.to_string(),
        error,
        summary,
        updated_at,
        approval_prompt,
        restart_recovery,
    })
}

/// Verify evidence for a saved Inbox card by exact run identity, independently
/// of the terminal history page. The card keeps its own read and dismiss state.
pub(crate) fn exact_restart_recovery(
    blueprint_id: &str,
    run_id: &str,
    recovery: &mut RecoveryReader,
) -> Option<(RecoveryEvidence, i64)> {
    let root = wardian_core::paths::automation_run_dir(blueprint_id, run_id)?;
    let update = automation_inbox_update_with_recovery("", &root, recovery)?;
    let timestamp = chrono::DateTime::parse_from_rfc3339(update.updated_at.as_deref()?).ok()?;
    Some((update.restart_recovery?, timestamp.timestamp_millis()))
}

pub(crate) fn automation_approval_prompt(node: &wardian_core::automation::Node) -> &str {
    node.fields
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("Approve this automation step?")
}

pub fn emit_automation_inbox_update(
    app: &tauri::AppHandle,
    blueprint: &Blueprint,
    run_root: &Path,
) {
    emit_automation_inbox_update_with_name(app, &blueprint.name, run_root);
}

pub fn emit_automation_inbox_update_with_name(
    app: &tauri::AppHandle,
    automation_name: &str,
    run_root: &Path,
) {
    crate::commands::automation::update_automation_run_summary_cache(run_root);
    if let Some(update) = automation_inbox_update_with_name(automation_name, run_root) {
        let _ = app.emit(AUTOMATION_INBOX_UPDATED_EVENT, update);
    }
}

/// Persist a terminal failure when a detached execution task cannot start.
///
/// This path intentionally does not require a blueprint: the run has already
/// recorded its startup event, and the failure must remain inspectable even if
/// the execution lock is unavailable because a managed worktree is changing.
pub fn mark_run_failed(run_root: &Path, message: impl Into<String>) -> Result<RunState, String> {
    let message = message.into();
    let mut state = read_checkpoint(run_root)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "automation checkpoint is missing".to_string())?;
    if state.status == RunStatus::Completed {
        return Err("automation run is already completed".to_string());
    }
    if state.status == RunStatus::Failed {
        return Ok(state);
    }
    if state.status == RunStatus::AwaitingApproval {
        return Ok(state);
    }

    let events = read_events(run_root).map_err(|error| error.to_string())?;
    let event_next_seq =
        Engine::validate_event_sequence(&events).map_err(|error| error.to_string())?;
    if state.next_seq > event_next_seq {
        return Err(format!(
            "automation checkpoint expects sequence {}, event log ends at {}",
            state.next_seq,
            event_next_seq.saturating_sub(1)
        ));
    }
    if !events
        .iter()
        .any(|event| matches!(&event.kind, EventKind::RunFailed { error } if error == &message))
    {
        append_event(
            run_root,
            &Event::new(
                event_next_seq,
                EventKind::RunFailed {
                    error: message.clone(),
                },
            ),
        )
        .map_err(|error| error.to_string())?;
        state.next_seq = event_next_seq + 1;
    } else {
        state.next_seq = event_next_seq;
    }
    state.status = RunStatus::Failed;
    state.failure = Some(message);
    write_checkpoint(run_root, &state).map_err(|error| error.to_string())?;
    Ok(state)
}

fn running_checkpoint(run_root: &Path) -> Option<RunState> {
    read_checkpoint(run_root)
        .ok()
        .flatten()
        .filter(|state| state.status == RunStatus::Running)
}

pub fn fail_interrupted_runs(runs_dir: &Path) -> Vec<(String, String)> {
    // Startup has no live task permits. Retry every pending host task even
    // when its run checkpoint already reached a terminal state.
    if let Err(error) = wardian_core::db::agent_messaging::with_db(
        wardian_core::db::agent_messaging::expire_interrupted_host_tasks,
    ) {
        crate::utils::logging::log_debug(&format!(
            "[automation] could not expire interrupted live tasks: {error}"
        ));
    }
    let mut interrupted = Vec::new();
    let mut recovery = RecoveryPass::new();
    let Ok(blueprints) = std::fs::read_dir(runs_dir) else {
        return interrupted;
    };

    for blueprint in blueprints.flatten().filter(|entry| entry.path().is_dir()) {
        let Ok(runs) = std::fs::read_dir(blueprint.path()) else {
            continue;
        };

        for run in runs.flatten().filter(|entry| entry.path().is_dir()) {
            let run_root = run.path();
            // Most runs are finished and need no lock.
            if running_checkpoint(&run_root).is_none() {
                continue;
            }
            // Another process, such as a CLI mock run, may still be driving this
            // one. Leave it alone unless it is certain that none is, and read it
            // again once owned, because its driver may just have settled it.
            let Ok(Some(_driver)) = wardian_core::acquire_run_driver_guard(&run_root) else {
                continue;
            };
            let Some(checkpoint) = running_checkpoint(&run_root) else {
                continue;
            };
            let message = "automation run interrupted by application restart".to_string();
            let Ok(events) = read_events(&run_root) else {
                continue;
            };
            let Some((mut state, has_snapshot)) =
                recover_interrupted_state(&checkpoint, &run_root, &events)
            else {
                // Do not rewrite a run whose event log cannot be validated or
                // whose immutable graph snapshot cannot be recovered.
                continue;
            };
            if matches!(state.status, RunStatus::Completed | RunStatus::Failed) {
                if write_checkpoint(&run_root, &state).is_ok() {
                    interrupted.push((state.blueprint_id, state.run_id));
                }
                continue;
            }
            let already_recorded = events.iter().any(|event| {
                matches!(
                    &event.kind,
                    EventKind::RunFailed { error } if error == &message
                )
            });
            let mut evidence = None;
            if !already_recorded {
                let Ok(event_next_seq) = Engine::validate_event_sequence(&events) else {
                    continue;
                };
                let mut event = Event::new(
                    event_next_seq,
                    EventKind::RunFailed {
                        error: message.clone(),
                    },
                );
                event.startup_interrupted = true;
                if has_snapshot
                    && state.next_seq == event_next_seq
                    && checkpoint.next_seq <= event_next_seq
                    && can_link_restart_failure(&run_root, &checkpoint, &state, &events)
                {
                    evidence = recovery.link(&mut event);
                }
                if append_event(&run_root, &event).is_err() {
                    continue;
                }
                state.next_seq = event.seq + 1;
            } else {
                let Ok(event_next_seq) = Engine::validate_event_sequence(&events) else {
                    continue;
                };
                state.next_seq = event_next_seq;
            }
            state.status = RunStatus::Failed;
            state.failure = Some(message);
            if write_checkpoint(&run_root, &state).is_err() {
                continue;
            }
            if let Some(evidence) = evidence {
                recovery.record(&run_root, &state, evidence);
            }
            interrupted.push((state.blueprint_id, state.run_id));
        }
    }

    if recovery.commit(runs_dir).is_err() {
        crate::utils::logging::log_debug(
            "[automation] restart recovery evidence could not be committed",
        );
    }
    interrupted
}

fn can_link_restart_failure(
    root: &Path,
    checkpoint: &RunState,
    state: &RunState,
    events: &[Event],
) -> bool {
    use wardian_core::engine::NodeStatus;

    let Some(EventKind::RunStarted {
        run_id: Some(run_id),
        blueprint_id,
        blueprint_hash: Some(hash),
        ..
    }) = events.first().map(|event| &event.kind)
    else {
        return false;
    };
    // Certify only snapshot-owned runs at a settled node boundary. A dispatch
    // or worker with uncertain state stays an individual failure. Worker
    // evidence is read-only and failure to read it never changes the outcome.
    state.status == RunStatus::Running
        && state.run_id == *run_id
        && state.blueprint_id == *blueprint_id
        && state.blueprint_hash.as_ref() == Some(hash)
        && checkpoint.blueprint_hash.as_ref() == Some(hash)
        && restart_recovery::matches_root(root, state)
        && restart_recovery::matches_root(root, checkpoint)
        && !state
            .nodes
            .values()
            .any(|status| *status == NodeStatus::Running)
        && state
            .message_deliveries
            .keys()
            .all(|node| state.node_status(node) == Some(NodeStatus::Completed))
        && wardian_core::temporary_workers::list_for_run(blueprint_id, run_id)
            .is_ok_and(|workers| workers.iter().all(|worker| worker.state.is_terminal()))
}

fn recover_interrupted_state(
    checkpoint: &wardian_core::engine::RunState,
    run_root: &Path,
    events: &[Event],
) -> Option<(RunState, bool)> {
    if let Ok(Some(snapshot)) = read_blueprint_snapshot(run_root) {
        return Engine::replay(&snapshot, run_root)
            .ok()
            .map(|state| (state, true));
    }
    if run_root.join("blueprint.json").exists() {
        return None;
    }
    if let Some(path) = wardian_core::automation::resolve_blueprint_path(&checkpoint.blueprint_id) {
        if let Ok(blueprint) = wardian_core::automation::parse_file(&path) {
            return Engine::replay(&blueprint, run_root)
                .ok()
                .map(|state| (state, false));
        }
        return None;
    }

    // Pre-snapshot runs may have no graph available. Preserve their checkpoint
    // state, but still validate the append-only sequence and advance to the
    // actual log tail before appending the restart failure.
    let event_next_seq = Engine::validate_event_sequence(events).ok()?;
    if checkpoint.next_seq > event_next_seq {
        return None;
    }
    let mut state = checkpoint.clone();
    state.next_seq = event_next_seq;
    Some((state, false))
}

pub fn live_executor_with_catalog_and_assignments(
    workspace: PathBuf,
    default_provider: String,
    bindings: HashMap<String, String>,
    assignments: AutomationAssignments,
    agent_catalog: HashMap<String, AgentBinding>,
) -> LiveStepExecutor {
    LiveStepExecutor::new_with_assignments_and_live_runner(
        Arc::new(HeadlessAgentRunner),
        None,
        workspace,
        default_provider,
        bindings,
        assignments,
        agent_catalog,
    )
}

/// Construct a host executor only with durable run provenance.
pub fn live_executor_with_catalog_assignments_and_app(
    app: tauri::AppHandle,
    (run_state, run_root): (&RunState, &Path),
    workspace: PathBuf,
    default_provider: String,
    bindings: HashMap<String, String>,
    assignments: AutomationAssignments,
    agent_catalog: HashMap<String, AgentBinding>,
) -> LiveStepExecutor {
    LiveStepExecutor::new_with_assignments_and_live_runner(
        Arc::new(TauriHeadlessAgentRunner::new(app.clone())),
        Some(Arc::new(TauriLiveAgentRunner::new(app.clone()))),
        workspace,
        default_provider,
        bindings,
        assignments,
        agent_catalog,
    )
    .with_notification_app(app)
    .with_run_state(run_state, run_root)
}

fn invocation_path(run_root: &Path) -> PathBuf {
    run_root.join("invocation.json")
}

pub fn write_run_invocation_with_schedule_id(
    run_root: &Path,
    provider: &str,
    workspace: &Path,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    schedule_id: Option<String>,
) -> Result<(), String> {
    write_run_invocation_with_authority(
        run_root,
        provider,
        workspace,
        bindings,
        assignments,
        InvokerAttribution {
            schedule_id,
            ..Default::default()
        },
        None,
    )
}

/// Which invoker started a run. Exactly one field is set in practice; the
/// struct exists so adding a third invoker family does not grow every
/// invocation-writing signature by another argument.
#[derive(Debug, Clone, Default)]
pub struct InvokerAttribution {
    pub schedule_id: Option<String>,
    pub listener_id: Option<String>,
    pub listener_event: Option<String>,
}

impl InvokerAttribution {
    pub fn listener(id: impl Into<String>, event: impl Into<String>) -> Self {
        Self {
            schedule_id: None,
            listener_id: Some(id.into()),
            listener_event: Some(event.into()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn write_run_invocation_with_authority(
    run_root: &Path,
    provider: &str,
    workspace: &Path,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    attribution: InvokerAttribution,
    memory_principal: Option<String>,
) -> Result<(), String> {
    std::fs::create_dir_all(run_root)
        .map_err(|error| format!("failed to create run directory: {error}"))?;
    let invocation = AutomationRunInvocation {
        schema: 2,
        provider: provider.to_string(),
        workspace: workspace.to_string_lossy().to_string(),
        schedule_id: attribution.schedule_id,
        listener_id: attribution.listener_id,
        listener_event: attribution.listener_event,
        bindings: bindings.clone(),
        assignments: assignments.clone(),
        memory_principal,
    };
    let body = serde_json::to_string_pretty(&invocation)
        .map_err(|error| format!("failed to serialize automation invocation: {error}"))?;
    std::fs::write(invocation_path(run_root), body)
        .map_err(|error| format!("failed to write automation invocation: {error}"))
}

/// Refusal for a run whose driver has not returned. Nothing was changed, so the
/// same action can be sent again.
pub const RUN_BUSY: &str = "this automation run is still being executed; try again";

/// Become the only driver of a run, or refuse with [`RUN_BUSY`].
///
/// This never waits: callers hold the Inbox queue lock or a delivery claim.
pub fn acquire_run_driver(run_root: &Path) -> Result<wardian_core::RunDriverGuard, String> {
    wardian_core::acquire_run_driver_guard(run_root)
        .map_err(|error| format!("could not lock this automation run: {error}"))?
        .ok_or_else(|| RUN_BUSY.to_string())
}

/// Become the driver of a parked run and save that its gate was granted. The
/// gate stays open when this is refused.
pub fn grant_parked_run(
    blueprint: &Blueprint,
    run_root: &Path,
    node: &str,
    actor: &str,
    note: Option<String>,
) -> Result<(RunState, wardian_core::RunDriverGuard), String> {
    let driver = acquire_run_driver(run_root)?;
    match Engine::record_approval_granted(blueprint, run_root, node, actor, note) {
        Ok(state) => Ok((state, driver)),
        Err(error) => {
            drop(driver);
            reconcile_cancel_after_driver_refusal(run_root);
            Err(error.to_string())
        }
    }
}

/// Reject the approval gate of a parked run.
///
/// The event log shows a gate before the checkpoint does, and rejecting reads
/// both. A driver that is still parking the run would save its own checkpoint
/// over the rejection, so this is refused until that driver has returned.
pub async fn reject_parked_run(
    blueprint: &Blueprint,
    run_root: &Path,
    node: &str,
    actor: &str,
    note: Option<String>,
) -> Result<RunState, String> {
    let driver = acquire_run_driver(run_root)?;
    let result = Engine::reject_approval(blueprint, run_root, node, actor, note).await;
    drop(driver);
    if result.is_err() {
        reconcile_cancel_after_driver_refusal(run_root);
    }
    result.map_err(|error| error.to_string())
}

/// A grant may have reached the journal but failed to publish its checkpoint.
/// Once a refused driver releases ownership, a waiting Cancel can settle that
/// exact transition without claiming execution, a worker, or a listener.
pub(crate) fn reconcile_cancel_after_driver_refusal(run_root: &Path) {
    match Engine::settle_cancel_request(run_root) {
        Ok(Some(_)) => crate::commands::automation::update_automation_run_summary_cache(run_root),
        Ok(None) => {}
        Err(error) => crate::utils::logging::log_debug(&format!(
            "[automation] pending cancellation could not settle: {error}"
        )),
    }
}

pub fn read_run_invocation(run_root: &Path) -> Result<Option<AutomationRunInvocation>, String> {
    let path = invocation_path(run_root);
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|error| format!("failed to read automation invocation: {error}"))?;
    serde_json::from_str(&content)
        .map(Some)
        .map_err(|error| format!("failed to parse automation invocation: {error}"))
}

pub async fn agent_catalog_from_state_with_assignments(
    state: &AppState,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    workspace: &Path,
    default_provider: &str,
) -> HashMap<String, AgentBinding> {
    let mut catalog = HashMap::new();
    {
        let agents = state.agents.lock().await;
        for agent in agents.values() {
            if let Ok(config) = agent.config.lock() {
                let current_status = agent
                    .current_status
                    .lock()
                    .map(|status| status.clone())
                    .unwrap_or_default();
                let normalized_status = wardian_core::identity::normalize_status(&current_status);
                let is_live = !config.is_off && agent.runtime_generation.is_some();
                let is_input_ready = is_live
                    && !matches!(
                        normalized_status.as_str(),
                        "processing" | "action_required" | "headless" | "off" | "error"
                    );
                if let Some(binding) = agent_binding_from_config(
                    &config,
                    workspace,
                    default_provider,
                    is_live,
                    is_input_ready,
                ) {
                    catalog.insert(binding.session_id.clone(), binding);
                }
            }
        }
    }

    for target in bindings.values() {
        if catalog.contains_key(target) {
            continue;
        }
        if let Some(config) = crate::manager::persisted_agent_config(target) {
            if let Some(binding) =
                agent_binding_from_config(&config, workspace, default_provider, false, false)
            {
                catalog.insert(binding.session_id.clone(), binding);
            }
        }
    }

    for assignment in assignments.values() {
        let AutomationRoleAssignment::Agent { agent_id, .. } = assignment else {
            continue;
        };
        if catalog.contains_key(agent_id) {
            continue;
        }
        if let Some(config) = crate::manager::persisted_agent_config(agent_id) {
            if let Some(binding) =
                agent_binding_from_config(&config, workspace, default_provider, false, false)
            {
                catalog.insert(binding.session_id.clone(), binding);
            }
        }
    }

    catalog
}

fn agent_binding_from_config(
    config: &AgentConfig,
    _workspace: &Path,
    _default_provider: &str,
    is_live: bool,
    is_input_ready: bool,
) -> Option<AgentBinding> {
    let session_id = config.session_id.trim();
    if session_id.is_empty() || config.provider.trim().is_empty() {
        return None;
    }

    Some(AgentBinding {
        session_id: session_id.to_string(),
        provider: config.provider.clone(),
        cwd: crate::utils::fs::resolve_cwd(&config.folder, session_id),
        resume_session: config.resume_session.clone(),
        is_live,
        is_input_ready,
        config: Some(config.clone()),
    })
}

/// Become the first driver of a run that is not saved yet.
///
/// A new run is saved as running, so a resume or cancel could pick it up at
/// once. Take this before the first save and keep it until the driver returns.
pub fn own_new_run(run_root: &Path) -> Result<wardian_core::RunDriverGuard, String> {
    let parent = run_root.parent().ok_or("not an automation run directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("failed to create run directory: {error}"))?;
    acquire_run_driver(run_root)
}

/// Drive a fresh manual run to completion or pause without an app handle, so
/// tests exercise the same prepare and drive steps a manual run uses.
pub async fn drive_new_run(
    blueprint: Blueprint,
    run_id: String,
    run_root: PathBuf,
    workspace: PathBuf,
    default_provider: String,
    input: Value,
    bindings: HashMap<String, String>,
) -> Result<(), String> {
    let assignments = wardian_core::automation::assignment::normalize_assignments(
        None,
        &bindings,
        wardian_core::models::InvocationKind::Manual,
    );
    let driver = own_new_run(&run_root)?;
    let state = prepare_new_run_with_assignments_and_memory_principal(
        &blueprint,
        &run_id,
        &run_root,
        &workspace,
        &default_provider,
        &bindings,
        &assignments,
        input,
        None,
    )?;
    let result = drive_started_run_with_catalog_and_assignments(
        None,
        blueprint,
        state,
        run_root,
        workspace,
        default_provider,
        bindings,
        assignments,
        HashMap::new(),
    )
    .await;
    drop(driver);
    result
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_new_run_with_assignments_and_memory_principal(
    blueprint: &Blueprint,
    run_id: &str,
    run_root: &Path,
    workspace: &Path,
    default_provider: &str,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    input: Value,
    memory_principal: Option<String>,
) -> Result<wardian_core::engine::RunState, String> {
    write_run_invocation_with_authority(
        run_root,
        default_provider,
        workspace,
        bindings,
        assignments,
        InvokerAttribution::default(),
        memory_principal,
    )?;
    initialize_inbox_run(
        blueprint,
        run_id,
        run_root,
        bindings,
        assignments,
        default_provider,
        input,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_new_scheduled_run_with_assignments(
    blueprint: &Blueprint,
    run_id: &str,
    run_root: &Path,
    workspace: &Path,
    default_provider: &str,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    schedule_id: &str,
    input: Value,
) -> Result<wardian_core::engine::RunState, String> {
    write_run_invocation_with_schedule_id(
        run_root,
        default_provider,
        workspace,
        bindings,
        assignments,
        Some(schedule_id.to_string()),
    )?;
    initialize_inbox_run(
        blueprint,
        run_id,
        run_root,
        bindings,
        assignments,
        default_provider,
        input,
    )
}

/// Everything a listener-invoked run needs to initialize, grouped so the
/// signature stays readable rather than growing another positional argument
/// each time an invoker family gains a field.
pub struct ListenerRunSetup<'a> {
    pub blueprint: &'a Blueprint,
    pub run_id: &'a str,
    pub run_root: &'a Path,
    pub workspace: &'a Path,
    pub default_provider: &'a str,
    pub bindings: &'a HashMap<String, String>,
    pub assignments: &'a AutomationAssignments,
    pub listener_id: &'a str,
    pub listener_event: &'a str,
}

/// Initialize a listener-invoked run, recording which listener fired it so the
/// monitor can collapse a busy listener's runs the way it collapses a
/// schedule's.
pub fn prepare_new_listener_run(
    setup: ListenerRunSetup<'_>,
    input: Value,
) -> Result<wardian_core::engine::RunState, String> {
    write_run_invocation_with_authority(
        setup.run_root,
        setup.default_provider,
        setup.workspace,
        setup.bindings,
        setup.assignments,
        InvokerAttribution::listener(setup.listener_id, setup.listener_event),
        None,
    )?;
    initialize_inbox_run(
        setup.blueprint,
        setup.run_id,
        setup.run_root,
        setup.bindings,
        setup.assignments,
        setup.default_provider,
        input,
    )
}

fn initialize_inbox_run(
    blueprint: &Blueprint,
    run_id: &str,
    run_root: &Path,
    bindings: &HashMap<String, String>,
    assignments: &AutomationAssignments,
    default_provider: &str,
    input: Value,
) -> Result<RunState, String> {
    let graph = wardian_core::engine::graph::Graph::new(blueprint);
    let chosen_node = graph.first_agent_node();
    Engine::initialize_with_inbox_agent(blueprint, run_id, input, run_root, |registry| {
        chosen_node.map(|node| {
            let raw = node
                .fields
                .get("agent")
                .and_then(Value::as_str)
                .unwrap_or("");
            let reference =
                wardian_core::engine::interpolate::resolve(raw, registry).unwrap_or_default();
            let role = super::assignment_role_name(&reference);
            let (target, provider, explicit_target) = match assignments.get(&role) {
                Some(AutomationRoleAssignment::Agent { agent_id, .. }) => {
                    (Some(agent_id.as_str()), default_provider, true)
                }
                Some(AutomationRoleAssignment::TemporaryProvider { provider, .. }) => {
                    (None, provider.as_str(), false)
                }
                None => match bindings.get(&role) {
                    Some(target)
                        if wardian_core::automation::assignment::is_known_provider(target) =>
                    {
                        (None, target.as_str(), false)
                    }
                    Some(target) => (Some(target.as_str()), default_provider, true),
                    None => (Some(reference.as_str()), default_provider, false),
                },
            };
            let config = target.and_then(crate::manager::persisted_agent_config);
            let session_id = config
                .as_ref()
                .map(|config| config.session_id.clone())
                .or_else(|| target.filter(|_| explicit_target).map(str::to_owned));
            let label = if role.trim().is_empty() {
                node.name.as_deref().unwrap_or(provider)
            } else {
                role.as_str()
            };
            InboxAgent {
                session_id,
                name: super::inbox_agent_name(config.as_ref(), label),
            }
        })
    })
    .map_err(|err| err.to_string())
}

#[allow(clippy::too_many_arguments)]
pub async fn drive_started_run_with_catalog_and_assignments(
    app: Option<tauri::AppHandle>,
    blueprint: Blueprint,
    state: wardian_core::engine::RunState,
    run_root: PathBuf,
    workspace: PathBuf,
    default_provider: String,
    bindings: HashMap<String, String>,
    assignments: AutomationAssignments,
    agent_catalog: HashMap<String, AgentBinding>,
) -> Result<(), String> {
    drive_started_run_with_catalog_assignments_and_memory_principal(
        app,
        blueprint,
        state,
        run_root,
        workspace,
        default_provider,
        bindings,
        assignments,
        agent_catalog,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn drive_started_run_with_catalog_assignments_and_memory_principal(
    app: Option<tauri::AppHandle>,
    blueprint: Blueprint,
    state: wardian_core::engine::RunState,
    run_root: PathBuf,
    workspace: PathBuf,
    default_provider: String,
    bindings: HashMap<String, String>,
    assignments: AutomationAssignments,
    agent_catalog: HashMap<String, AgentBinding>,
    memory_principal: Option<String>,
) -> Result<(), String> {
    let _headless_execution =
        match wardian_core::automation_execution_lock::acquire_headless_execution_guard() {
            Ok(guard) => guard,
            Err(error) => {
                let message = format!("automation execution could not start: {error}");
                if let Err(persist_error) = mark_run_failed(&run_root, &message) {
                    return Err(format!(
                        "{message}; failed to persist terminal failure: {persist_error}"
                    ));
                }
                return Err(message);
            }
        };
    let exec = if let Some(app) = app {
        live_executor_with_catalog_assignments_and_app(
            app,
            (&state, &run_root),
            workspace,
            default_provider,
            bindings,
            assignments,
            agent_catalog,
        )
    } else {
        live_executor_with_catalog_and_assignments(
            workspace,
            default_provider,
            bindings,
            assignments,
            agent_catalog,
        )
        .with_run_state(&state, &run_root)
    };
    let exec = match memory_principal {
        Some(agent_id) => exec.with_memory_principal(agent_id),
        None => exec,
    };
    Engine::drive_from_state(&blueprint, state, &run_root, &exec)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::MutexGuard;
    use wardian_core::engine::{
        event::EventKind,
        store::{read_checkpoint, read_events},
        RunState, RunStatus,
    };
    use wardian_core::models::{
        AgentConversationMode, AutomationRoleAssignment, BusyPolicy, InvocationKind,
    };

    const INVOKER_BLUEPRINT: &str = r#"---
schema: 2
id: invoker
name: Invoker
nodes:
  - id: trigger-1
    type: manual_trigger
    fields:
      input_schema: '{"type":"object","properties":{"symbol":{"type":"string"}}}'
  - id: analyze
    type: task
    fields:
      agent: role:analyst
      prompt: Analyze {{trigger.output.symbol}}
edges:
  - from: trigger-1
    to: analyze
---

# Invoker
"#;

    struct EnvGuard {
        _lock: MutexGuard<'static, ()>,
        previous_home: Option<std::ffi::OsString>,
        previous_session_id: Option<std::ffi::OsString>,
        previous_mock_scenario: Option<std::ffi::OsString>,
        previous_mock_delay: Option<std::ffi::OsString>,
        previous_mock_script: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        async fn set_async(home: &std::path::Path, mock_script: &std::path::Path) -> Self {
            let guard = Self {
                _lock: crate::utils::wardian_test_env_lock_async().await,
                previous_home: std::env::var_os("WARDIAN_HOME"),
                previous_session_id: std::env::var_os("WARDIAN_SESSION_ID"),
                previous_mock_scenario: std::env::var_os("WARDIAN_MOCK_SCENARIO"),
                previous_mock_delay: std::env::var_os("WARDIAN_MOCK_DELAY_MS"),
                previous_mock_script: std::env::var_os("WARDIAN_MOCK_SCRIPT"),
            };

            std::env::set_var("WARDIAN_HOME", home);
            std::env::remove_var("WARDIAN_SESSION_ID");
            std::env::set_var("WARDIAN_MOCK_SCENARIO", "basic");
            std::env::set_var("WARDIAN_MOCK_DELAY_MS", "0");
            std::env::set_var("WARDIAN_MOCK_SCRIPT", mock_script);
            wardian_core::db::init_db_at_path(&home.join("state.db"))
                .expect("initialize automation run database");

            guard
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            restore_env("WARDIAN_HOME", self.previous_home.take());
            restore_env("WARDIAN_SESSION_ID", self.previous_session_id.take());
            restore_env("WARDIAN_MOCK_SCENARIO", self.previous_mock_scenario.take());
            restore_env("WARDIAN_MOCK_DELAY_MS", self.previous_mock_delay.take());
            restore_env("WARDIAN_MOCK_SCRIPT", self.previous_mock_script.take());
        }
    }

    fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }

    fn mock_script_path() -> std::path::PathBuf {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("scripts")
            .join("mock-agent.cjs");
        assert!(script.exists(), "mock-agent.cjs not found at {:?}", script);
        script
    }

    const EXECUTOR_BLUEPRINT: &str = r#"---
schema: 2
id: executor
name: Executor
nodes:
  - id: trigger-1
    type: manual_trigger
  - id: plan
    type: task
    fields:
      agent: role:coder
      prompt: Return a tiny plan
edges:
  - from: trigger-1
    to: plan
---

# Executor
"#;

    #[test]
    fn automation_inbox_update_projects_approval_and_terminal_state_from_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let blueprint = wardian_core::automation::parse::parse_str(INVOKER_BLUEPRINT).unwrap();
        let mut state = RunState::new("run-1", "invoker");
        state.status = RunStatus::AwaitingApproval;
        write_checkpoint(&run_root, &state).unwrap();

        let approval = automation_inbox_update_with_name(&blueprint.name, &run_root).unwrap();
        assert_eq!(approval.status, "awaiting_approval");
        assert_eq!(approval.automation_name, "Invoker");
        assert_eq!(approval.summary, None);

        append_event(
            &run_root,
            &Event::new(
                state.next_seq,
                EventKind::NodeCompleted {
                    node: "analyze".to_string(),
                    output: serde_json::json!({ "text": "Automation result" }),
                },
            ),
        )
        .unwrap();
        state.status = RunStatus::Completed;
        write_checkpoint(&run_root, &state).unwrap();

        let completed = automation_inbox_update_with_name(&blueprint.name, &run_root).unwrap();
        assert_eq!(completed.status, "completed");
        assert_eq!(completed.summary.as_deref(), Some("Automation result"));
    }

    #[test]
    fn automation_inbox_update_includes_terminal_failure_reason() {
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let blueprint = wardian_core::automation::parse::parse_str(INVOKER_BLUEPRINT).unwrap();
        let mut state = RunState::new("run-1", "invoker");
        state.status = RunStatus::Failed;
        state.failure = Some("approval rejected".to_string());
        write_checkpoint(&run_root, &state).unwrap();

        let update = automation_inbox_update_with_name(&blueprint.name, &run_root).unwrap();
        assert_eq!(update.status, "failed");
        assert_eq!(update.error.as_deref(), Some("approval rejected"));
    }

    #[tokio::test]
    async fn automation_inbox_prefers_the_first_dispatched_agent_over_the_blueprint_fallback() {
        use crate::automation::runner::{FakeAgentRunner, FakeLiveAgentRunner};

        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set_async(dir.path(), &mock_script_path()).await;
        let blueprint = wardian_core::automation::parse::parse_str(
            r#"---
schema: 2
id: release
name: Release checklist
nodes:
  - id: followup
    type: task
    fields: { agent: "role:publisher", prompt: Publish the checklist }
  - id: trigger
    type: manual_trigger
  - id: choose
    type: branch
    fields: { condition: trigger.output.review }
  - id: standard
    type: task
    fields: { agent: "role:planner", prompt: Draft the checklist }
  - id: review
    type: task
    fields: { agent: "{{trigger.output.agent}}", prompt: "Review {{trigger.output.subject}}" }
  - id: approve
    type: approval
    fields: { prompt: Approve this checklist? }
edges:
  - { from: trigger, to: choose }
  - { from: choose, from_port: on_false, to: standard }
  - { from: choose, from_port: on_true, to: review }
  - { from: review, to: approve }
  - { from: approve, to: followup }
---
"#,
        )
        .unwrap();
        let configs = [
            AgentConfig {
                session_id: "planner-id".into(),
                session_name: "Release Planner".into(),
                ..Default::default()
            },
            AgentConfig {
                session_id: "reviewer-id".into(),
                session_name: "Release Reviewer".into(),
                ..Default::default()
            },
            AgentConfig {
                session_id: "publisher-id".into(),
                session_name: "Release Publisher".into(),
                ..Default::default()
            },
        ];
        let settings = dir.path().join("settings");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("state.json"),
            serde_json::to_vec(&configs).unwrap(),
        )
        .unwrap();
        let assignments = HashMap::from([
            (
                "planner".into(),
                AutomationRoleAssignment::Agent {
                    agent_id: "planner-id".into(),
                    conversation: AgentConversationMode::Current,
                    busy_policy: BusyPolicy::Fail,
                },
            ),
            (
                "reviewer".into(),
                AutomationRoleAssignment::Agent {
                    agent_id: "reviewer-id".into(),
                    conversation: AgentConversationMode::Current,
                    busy_policy: BusyPolicy::Fail,
                },
            ),
            (
                "publisher".into(),
                AutomationRoleAssignment::Agent {
                    agent_id: "publisher-id".into(),
                    conversation: AgentConversationMode::Current,
                    busy_policy: BusyPolicy::Fail,
                },
            ),
        ]);
        let bindings = HashMap::new();
        let input = serde_json::json!({"review": true, "agent": "role:reviewer", "subject": "the checklist"});
        let early_failure = dir.path().join("early-failure");
        initialize_inbox_run(
            &blueprint,
            "early",
            &early_failure,
            &bindings,
            &assignments,
            "mock",
            input.clone(),
        )
        .unwrap();
        mark_run_failed(&early_failure, "preflight failed").unwrap();
        let failed = automation_inbox_update_with_name(&blueprint.name, &early_failure).unwrap();
        let planner = Some(InboxAgent {
            session_id: Some("planner-id".into()),
            name: "Release Planner".into(),
        });
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.automation_agent, planner);

        let run_root = dir.path().join("run");
        let state = initialize_inbox_run(
            &blueprint,
            "run",
            &run_root,
            &bindings,
            &assignments,
            "mock",
            input.clone(),
        )
        .unwrap();
        let catalog: HashMap<_, _> = configs
            .iter()
            .map(|config| {
                let binding =
                    agent_binding_from_config(config, dir.path(), "mock", true, true).unwrap();
                (binding.session_id.clone(), binding)
            })
            .collect();
        let runner = Arc::new(FakeLiveAgentRunner::new());
        let exec = LiveStepExecutor::new_with_assignments_and_live_runner(
            Arc::new(FakeAgentRunner::new()),
            Some(runner.clone()),
            dir.path().into(),
            "mock".into(),
            bindings.clone(),
            assignments.clone(),
            catalog.clone(),
        )
        .with_run_state(&state, &run_root);
        let parked = Engine::drive_from_state(&blueprint, state, &run_root, &exec)
            .await
            .unwrap();
        assert_eq!(parked.status, RunStatus::AwaitingApproval);
        let approval = automation_inbox_update_with_name(&blueprint.name, &run_root).unwrap();
        let expected = Some(InboxAgent {
            session_id: Some("reviewer-id".into()),
            name: "Release Reviewer".into(),
        });
        assert_eq!(approval.automation_agent, expected);
        assert_eq!(
            approval.approval_prompt.as_deref(),
            Some("Approve this checklist?")
        );

        // While the parking driver has not returned, granting changes nothing.
        let saved = || {
            ["events.jsonl", "state.json"].map(|name| std::fs::read(run_root.join(name)).unwrap())
        };
        let before = saved();
        let driver = acquire_run_driver(&run_root).unwrap();
        let grant = || grant_parked_run(&blueprint, &run_root, "approve", "operator", None);
        assert_eq!(grant().err().as_deref(), Some(RUN_BUSY));
        assert_eq!(saved(), before);
        drop(driver);
        let (state, _driver) = grant().unwrap();
        Engine::drive_from_state(&blueprint, state, &run_root, &exec)
            .await
            .unwrap();
        let completed = automation_inbox_update_with_name("renamed-or-missing", &run_root).unwrap();
        assert_eq!(completed.status, "completed");
        assert_eq!(completed.automation_name, "Release checklist");
        assert_eq!(completed.automation_agent, expected);
        assert_eq!(runner.calls(), vec!["reviewer-id", "publisher-id"]);

        let mut busy_agents = catalog.clone();
        busy_agents.get_mut("reviewer-id").unwrap().is_input_ready = false;
        for (policy, status) in [
            (BusyPolicy::Fail, "failed"),
            (BusyPolicy::Skip, "completed"),
        ] {
            let mut assignments = assignments.clone();
            assignments.insert(
                "reviewer".into(),
                AutomationRoleAssignment::Agent {
                    agent_id: "reviewer-id".into(),
                    conversation: AgentConversationMode::Current,
                    busy_policy: policy,
                },
            );
            let run_root = dir.path().join(status);
            let state = initialize_inbox_run(
                &blueprint,
                status,
                &run_root,
                &bindings,
                &assignments,
                "mock",
                input.clone(),
            )
            .unwrap();
            let runner = Arc::new(FakeLiveAgentRunner::new());
            let exec = LiveStepExecutor::new_with_assignments_and_live_runner(
                Arc::new(FakeAgentRunner::new()),
                Some(runner.clone()),
                dir.path().into(),
                "mock".into(),
                bindings.clone(),
                assignments,
                busy_agents.clone(),
            )
            .with_run_state(&state, &run_root);
            Engine::drive_from_state(&blueprint, state, &run_root, &exec)
                .await
                .unwrap();
            let update = automation_inbox_update_with_name(&blueprint.name, &run_root).unwrap();
            assert_eq!(update.status, status);
            assert_eq!(update.automation_agent, planner);
            assert!(runner.calls().is_empty());
            assert!(!first_inbox_agent_path(&run_root).exists());
        }

        let oversized = dir.path().join("rejected");
        let mut oversized_input = input;
        oversized_input["subject"] = serde_json::json!("x".repeat(64 * 1024));
        let state = initialize_inbox_run(
            &blueprint,
            "rejected",
            &oversized,
            &bindings,
            &assignments,
            "mock",
            oversized_input,
        )
        .unwrap();
        let interactions = crate::state::AppState::new().interactions.clone();
        let runner = Arc::new(FakeLiveAgentRunner::new().with_mailbox(interactions));
        let exec = LiveStepExecutor::new_with_assignments_and_live_runner(
            Arc::new(FakeAgentRunner::new()),
            Some(runner.clone()),
            dir.path().into(),
            "mock".into(),
            bindings.clone(),
            assignments.clone(),
            catalog,
        )
        .with_run_state(&state, &oversized);
        Engine::drive_from_state(&blueprint, state, &oversized, &exec)
            .await
            .unwrap();
        let update = automation_inbox_update_with_name(&blueprint.name, &oversized).unwrap();
        assert_eq!(update.status, "failed");
        assert!(update.error.as_deref().unwrap().contains("at most 64 KiB"));
        assert_eq!(update.automation_agent, planner);
        assert!(runner.calls().is_empty());
        assert!(!first_inbox_agent_path(&oversized).exists());

        let approval_first = wardian_core::automation::parse::parse_str(
            r#"---
schema: 2
id: approval-first
name: Confirm checklist
nodes:
  - id: trigger
    type: manual_trigger
  - id: gate
    type: approval
    fields: { prompt: Continue? }
  - id: review
    type: task
    fields: { agent: "{{trigger.output.payload}}", prompt: Review the checklist }
edges:
  - { from: trigger, to: gate }
  - { from: gate, to: review }
---
"#,
        )
        .unwrap();
        let before_dispatch = dir.path().join("approval-first");
        let state = initialize_inbox_run(
            &approval_first,
            "approval-first",
            &before_dispatch,
            &bindings,
            &assignments,
            "mock",
            serde_json::json!("role:reviewer"),
        )
        .unwrap();
        Engine::drive_from_state(
            &approval_first,
            state,
            &before_dispatch,
            &wardian_core::engine::MockExecutor::new(),
        )
        .await
        .unwrap();
        let update =
            automation_inbox_update_with_name(&approval_first.name, &before_dispatch).unwrap();
        assert_eq!(update.status, "awaiting_approval");
        assert_eq!(update.automation_agent, expected);
        assert!(!first_inbox_agent_path(&before_dispatch).exists());
    }

    #[test]
    fn automation_inbox_keeps_titles_for_workflows_without_an_agent() {
        let dir = tempfile::tempdir().unwrap();
        let blueprint = wardian_core::automation::parse::parse_str(
            "---\nschema: 2\nid: no-agent\nname: File check\nnodes: []\nedges: []\n---\n",
        )
        .unwrap();
        initialize_inbox_run(
            &blueprint,
            "run",
            dir.path(),
            &HashMap::new(),
            &HashMap::new(),
            "mock",
            serde_json::json!({}),
        )
        .unwrap();
        mark_run_failed(dir.path(), "halted").unwrap();
        let update = automation_inbox_update_with_name(&blueprint.name, dir.path()).unwrap();
        assert!(update.automation_agent.is_none());
        assert_eq!(update.automation_name, "File check");
        assert!(serde_json::to_value(update)
            .unwrap()
            .get("automation_agent")
            .is_none());
    }

    #[test]
    fn mark_run_failed_persists_detached_start_failure() {
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let blueprint = wardian_core::automation::parse::parse_str(INVOKER_BLUEPRINT).unwrap();
        Engine::initialize_with_id(&blueprint, "run-1", serde_json::json!({}), &run_root).unwrap();

        let state =
            mark_run_failed(&run_root, "automation execution could not start: lock busy").unwrap();

        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(state.next_seq, 2);
        assert_eq!(
            state.failure.as_deref(),
            Some("automation execution could not start: lock busy")
        );
        assert!(matches!(
            read_events(&run_root).unwrap().last().map(|event| &event.kind),
            Some(EventKind::RunFailed { error }) if error == "automation execution could not start: lock busy"
        ));
    }

    #[test]
    fn fail_interrupted_runs_marks_running_checkpoint_failed() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        std::fs::create_dir_all(&run_root).unwrap();
        let mut state = RunState::new("run-1", "wf");
        state.status = RunStatus::Running;
        wardian_core::engine::store::write_checkpoint(&run_root, &state).unwrap();

        // A run that is still being driven is not interrupted.
        let driver = wardian_core::acquire_run_driver_guard(&run_root).unwrap();
        assert!(driver.is_some());
        assert!(fail_interrupted_runs(dir.path()).is_empty());
        assert_eq!(read_checkpoint(&run_root).unwrap(), Some(state));
        assert!(read_events(&run_root).unwrap().is_empty());
        drop(driver);

        let interrupted = fail_interrupted_runs(dir.path());

        assert_eq!(interrupted, vec![("wf".to_string(), "run-1".to_string())]);
        let state = wardian_core::engine::store::read_checkpoint(&run_root)
            .unwrap()
            .unwrap();
        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(
            state.failure.as_deref(),
            Some("automation run interrupted by application restart")
        );
        let events = read_events(&run_root).unwrap();
        assert!(matches!(
            events.last().map(|event| &event.kind),
            Some(EventKind::RunFailed { .. })
        ));
    }

    #[test]
    fn fail_interrupted_runs_does_not_duplicate_existing_restart_failure() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        std::fs::create_dir_all(&run_root).unwrap();
        let mut state = RunState::new("run-1", "wf");
        state.status = RunStatus::Running;
        wardian_core::engine::store::write_checkpoint(&run_root, &state).unwrap();
        wardian_core::engine::store::append_event(
            &run_root,
            &Event::new(
                0,
                EventKind::RunFailed {
                    error: "automation run interrupted by application restart".to_string(),
                },
            ),
        )
        .unwrap();

        let interrupted = fail_interrupted_runs(dir.path());

        assert_eq!(interrupted, vec![("wf".to_string(), "run-1".to_string())]);
        let events = read_events(&run_root).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::RunFailed { .. }))
                .count(),
            1
        );
        let state = wardian_core::engine::store::read_checkpoint(&run_root)
            .unwrap()
            .unwrap();
        assert_eq!(state.next_seq, 1);
        assert_eq!(state.status, RunStatus::Failed);
    }

    #[test]
    fn fail_interrupted_runs_folds_event_tail_before_appending_restart_failure() {
        let _home = crate::control::test_support::TestWardianHome::new();
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let blueprint = wardian_core::automation::parse::parse_str(
            r#"---
schema: 2
id: wf
name: Automation
nodes:
  - id: trigger
    type: manual_trigger
edges: []
---

# Automation
"#,
        )
        .unwrap();
        Engine::initialize_with_id(&blueprint, "run-1", serde_json::json!({}), &run_root).unwrap();
        append_event(
            &run_root,
            &Event::new(
                1,
                EventKind::NodeCompleted {
                    node: "trigger".into(),
                    output: serde_json::json!({"recovered": true}),
                },
            ),
        )
        .unwrap();

        let interrupted = fail_interrupted_runs(dir.path());

        assert_eq!(interrupted, vec![("wf".to_string(), "run-1".to_string())]);
        let state = wardian_core::engine::store::read_checkpoint(&run_root)
            .unwrap()
            .unwrap();
        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(state.next_seq, 3);
        assert_eq!(
            state.registry["nodes"]["trigger"]["output"]["recovered"],
            true
        );
        let events = read_events(&run_root).unwrap();
        assert_eq!(
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn run_invocation_round_trips_assignments_and_memory_principal() {
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let mut bindings = HashMap::new();
        bindings.insert("planner".to_string(), "agent-1".to_string());
        let mut assignments = AutomationAssignments::new();
        assignments.insert(
            "planner".to_string(),
            AutomationRoleAssignment::Agent {
                agent_id: "agent-1".to_string(),
                conversation: AgentConversationMode::Current,
                busy_policy: BusyPolicy::Skip,
            },
        );

        write_run_invocation_with_authority(
            &run_root,
            "mock",
            std::path::Path::new("/workspace"),
            &bindings,
            &assignments,
            InvokerAttribution::default(),
            Some("agent-1".to_string()),
        )
        .unwrap();

        let invocation = read_run_invocation(&run_root).unwrap().unwrap();
        assert_eq!(invocation.provider, "mock");
        assert_eq!(invocation.bindings, bindings);
        assert_eq!(invocation.assignments, assignments);
        assert_eq!(invocation.memory_principal.as_deref(), Some("agent-1"));
    }

    #[test]
    fn prepare_new_run_writes_invocation_and_started_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let run_root = dir.path().join("wf").join("run-1");
        let blueprint = wardian_core::automation::parse::parse_str(INVOKER_BLUEPRINT).unwrap();
        let bindings = HashMap::from([("analyst".to_string(), "mock".to_string())]);
        let assignments = wardian_core::automation::assignment::normalize_assignments(
            None,
            &bindings,
            InvocationKind::Manual,
        );

        let state = prepare_new_run_with_assignments_and_memory_principal(
            &blueprint,
            "run-1",
            &run_root,
            dir.path(),
            "mock",
            &bindings,
            &assignments,
            serde_json::json!({"symbol":"SPY"}),
            None,
        )
        .unwrap();

        assert_eq!(state.run_id, "run-1");
        assert!(run_root.join("invocation.json").is_file());
        assert!(run_root.join("events.jsonl").is_file());
        assert!(run_root.join("state.json").is_file());
        let events = read_events(&run_root).unwrap();
        assert!(matches!(
            events.first().map(|event| &event.kind),
            Some(EventKind::RunStarted { .. })
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mock_provider_drives_a_automation_run_to_completion() {
        let home = tempfile::tempdir().unwrap();
        let automations_dir = home.path().join("library").join("automations");
        std::fs::create_dir_all(&automations_dir).unwrap();
        let blueprint_path = automations_dir.join("executor.md");
        std::fs::write(&blueprint_path, EXECUTOR_BLUEPRINT).unwrap();

        let _env = EnvGuard::set_async(home.path(), &mock_script_path()).await;
        let blueprint = wardian_core::automation::parse_file(&blueprint_path).unwrap();
        let report = wardian_core::automation::validate(&blueprint);
        assert!(report.is_valid(), "diagnostics: {:?}", report.diagnostics);

        let run_id = wardian_core::engine::driver::new_run_id();
        let run_root = wardian_core::paths::automation_run_dir(&blueprint.id, &run_id).unwrap();
        let mut run = Box::pin(drive_new_run(
            blueprint,
            run_id,
            run_root.clone(),
            home.path().to_path_buf(),
            "mock".into(),
            serde_json::json!({}),
            HashMap::new(),
        ));
        // The first step waits for its provider process, so one poll leaves the
        // run saved and executing.
        tokio::select! {
            biased;
            result = &mut run => panic!("the run cannot finish in one poll: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        let live = read_checkpoint(&run_root).unwrap().unwrap();
        assert_eq!(live.status, RunStatus::Running);
        assert!(wardian_core::acquire_run_driver_guard(&run_root)
            .unwrap()
            .is_none());
        run.await.unwrap();
        acquire_run_driver(&run_root).unwrap();

        let state = read_checkpoint(&run_root).unwrap().unwrap();
        assert_eq!(state.status, RunStatus::Completed);
        assert!(run_root.join("events.jsonl").is_file());
        assert!(state.node_output("plan").is_some());
        assert!(read_events(&run_root)
            .unwrap()
            .iter()
            .any(|event| matches!(event.kind, EventKind::NodeCompleted { ref node, .. } if node == "plan")));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn input_interpolates_and_role_binding_selects_provider() {
        let home = tempfile::tempdir().unwrap();
        let automations_dir = home.path().join("library").join("automations");
        std::fs::create_dir_all(&automations_dir).unwrap();
        let blueprint_path = automations_dir.join("invoker.md");
        std::fs::write(&blueprint_path, INVOKER_BLUEPRINT).unwrap();

        let _env = EnvGuard::set_async(home.path(), &mock_script_path()).await;

        let blueprint = wardian_core::automation::parse_file(&blueprint_path).unwrap();
        let report = wardian_core::automation::validate(&blueprint);
        assert!(report.is_valid(), "diagnostics: {:?}", report.diagnostics);

        let run_id = wardian_core::engine::driver::new_run_id();
        let run_root = wardian_core::paths::automation_run_dir(&blueprint.id, &run_id).unwrap();
        drive_new_run(
            blueprint,
            run_id,
            run_root.clone(),
            home.path().to_path_buf(),
            "codex".into(),
            serde_json::json!({ "symbol": "SPY" }),
            HashMap::from([("analyst".to_string(), "mock".to_string())]),
        )
        .await
        .unwrap();

        let state = read_checkpoint(&run_root).unwrap().unwrap();
        assert_eq!(state.status, RunStatus::Completed);
        assert!(state.node_output("analyze").is_some());
        assert_eq!(state.registry["trigger"]["output"]["symbol"], "SPY");

        let events = read_events(&run_root).unwrap();
        let started = events.iter().find_map(|event| match &event.kind {
            EventKind::RunStarted { trigger, .. } => Some(trigger),
            _ => None,
        });
        assert_eq!(started, Some(&serde_json::json!({ "symbol": "SPY" })));
    }
}

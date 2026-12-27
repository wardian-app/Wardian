//! The launch path shared by every listener variant.
//!
//! A listener fire becomes an ordinary durable automation run. What the three
//! variants differ in is only *when* they fire and *what payload* they
//! contribute; everything after that — blueprint resolution, idempotent
//! claiming, provider and workspace resolution, overlap, and runtime
//! write-back — is this module's job, so a fix here reaches all three.

use crate::automation::runs;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use wardian_core::automation_execution_lock::{
    acquire_headless_execution_guard, HeadlessExecutionGuard,
};
use wardian_core::engine::{
    store::{append_event, read_checkpoint, read_events, write_checkpoint},
    Engine, Event, EventKind, RunState, RunStatus,
};
use wardian_core::listeners::delivery::{
    listener_preparation_directory, publish_prepared_listener_run, read_event_receipt,
    DeliveryPhase, EventClaim,
};
use wardian_core::listeners::{
    self, AutomationListener, ListenerRejection, ListenerRuntime, OverlapPolicy,
};
use wardian_core::models::InvocationKind;

/// One listener fire, ready to become a run.
#[derive(Debug, Clone)]
pub struct ListenerFire {
    /// Stable identity of the *event*, not of the fire attempt. Two deliveries
    /// of the same webhook, or two replays of one debounced burst, share this
    /// value and therefore share a run.
    pub event_identity: String,
    /// Fields this variant contributes to `trigger.output`.
    pub payload: Map<String, Value>,
}

/// What happened to a fire, so callers can record it honestly instead of
/// assuming every fire produced a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FireOutcome {
    Started(String),
    /// The same event already has a run; a retry is not a second run.
    AlreadyClaimed,
    /// Another request is still choosing an outcome for this event.
    InProgress,
    /// The durable evidence cannot establish whether submission occurred.
    SubmissionUnknown(String),
    /// `skip` overlap, with a run already active. The event was deliberately
    /// dropped by policy, not lost.
    Skipped,
    /// `coalesce` overlap; this fire replaced any earlier pending one. It is
    /// held in memory only, so it is not durable.
    Coalesced,
    /// The rate ceiling tripped and the listener auto-disabled.
    RateLimited,
    /// The fire could not become a run: an unresolvable blueprint, a claim that
    /// could not be taken, or a run that could not be prepared. Kept distinct
    /// from `Skipped` so a caller cannot report a failure as an accepted event.
    Failed(String),
}

/// Stable event receipt key and deterministic run id used by older hosts.
pub fn listener_run_id(listener_id: &str, event_identity: &str) -> String {
    let digest = Sha256::digest(format!("{listener_id}\0{event_identity}").as_bytes());
    format!("listener-{digest:x}")
}

/// Classify a receipt that could not be opened or read.
fn receipt_error(error: std::io::Error) -> FireOutcome {
    match error.kind() {
        // The receipt exists but cannot say what happened.
        std::io::ErrorKind::InvalidData => FireOutcome::SubmissionUnknown(error.to_string()),
        // This request started nothing, and a retry reads the receipt again.
        _ => FireOutcome::Failed(error.to_string()),
    }
}

fn preflight(runs_dir: &Path, event_id: &str) -> Result<EventClaim, FireOutcome> {
    let claim = EventClaim::try_open(runs_dir, event_id)
        .map_err(receipt_error)?
        .ok_or(FireOutcome::InProgress)?;
    match claim.receipt().map(|receipt| receipt.phase) {
        Some(DeliveryPhase::Accepted) => return Err(FireOutcome::AlreadyClaimed),
        Some(DeliveryPhase::Dispatching) => {
            return Err(FireOutcome::SubmissionUnknown(
                "prior listener dispatch may have started".into(),
            ));
        }
        Some(DeliveryPhase::Preparing) => {}
        None => inspect_legacy_runs(runs_dir, event_id)?,
    }
    Ok(claim)
}

/// Existing event directories predate receipts. The old launch-failure path
/// wrote exactly a Failed checkpoint and a single RunFailed event at sequence
/// zero. Recognize that proof while fencing partial or ambiguous histories.
fn inspect_legacy_runs(runs_dir: &Path, event_id: &str) -> Result<(), FireOutcome> {
    let unknown = |error: &dyn std::fmt::Display| {
        FireOutcome::SubmissionUnknown(format!("could not verify prior listener run: {error}"))
    };
    let blueprints = match std::fs::read_dir(runs_dir) {
        Ok(blueprints) => blueprints,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unknown(&error)),
    };
    for blueprint in blueprints {
        let blueprint = blueprint.map_err(|error| unknown(&error))?;
        if !blueprint
            .file_type()
            .map_err(|error| unknown(&error))?
            .is_dir()
        {
            continue;
        }
        let root = blueprint.path().join(event_id);
        if !root.try_exists().map_err(|error| unknown(&error))? {
            continue;
        }
        let state = read_checkpoint(&root).map_err(|error| unknown(&error))?;
        let events = read_events(&root).map_err(|error| unknown(&error))?;
        let next_seq = Engine::validate_event_sequence(&events).map_err(|error| unknown(&error))?;
        let Some(state) = state.filter(|state| {
            state.run_id == event_id
                && blueprint.file_name().as_os_str() == std::ffi::OsStr::new(&state.blueprint_id)
        }) else {
            return Err(unknown(&"missing or mismatched checkpoint"));
        };
        if let [Event {
            kind: EventKind::RunFailed { error },
            ..
        }] = events.as_slice()
        {
            if state.status == RunStatus::Failed
                && next_seq == 1
                && state.next_seq == 1
                && state.failure.as_ref() == Some(error)
            {
                continue;
            }
        }
        // Only the driver writes anything beyond these two events.
        if matches!(
            events.first().map(|event| &event.kind),
            Some(EventKind::RunStarted { .. })
        ) && events.iter().any(|event| {
            !matches!(
                &event.kind,
                EventKind::RunStarted { .. } | EventKind::RunFailed { .. }
            )
        }) {
            return Err(FireOutcome::AlreadyClaimed);
        }
        return Err(unknown(&"prior listener effect is uncertain"));
    }
    Ok(())
}

/// Look up previously accepted deliveries on an authenticated rate-disabled route.
/// A read through this path never claims a delivery or charges the ceiling.
pub fn replay_rate_disabled(listener: &AutomationListener, fire: &ListenerFire) -> FireOutcome {
    let Some(runs_dir) = wardian_core::paths::automation_runs_dir() else {
        return FireOutcome::SubmissionUnknown("automation runs directory unavailable".into());
    };
    let event = listener_run_id(&listener.id, &fire.event_identity);
    match read_event_receipt(&runs_dir, &event) {
        Ok(Some(receipt)) => match receipt.phase {
            DeliveryPhase::Preparing => FireOutcome::RateLimited,
            DeliveryPhase::Dispatching => {
                FireOutcome::SubmissionUnknown("prior listener dispatch may have started".into())
            }
            DeliveryPhase::Accepted => FireOutcome::AlreadyClaimed,
        },
        Ok(None) => inspect_legacy_runs(&runs_dir, &event)
            .err()
            .unwrap_or(FireOutcome::RateLimited),
        Err(error) => receipt_error(error),
    }
}

/// In-flight accounting behind the overlap policy.
///
/// Overlap is decided here rather than per variant so `skip` means the same
/// thing for a file burst and a poll change.
#[derive(Default)]
pub struct ListenerActivity {
    active: HashMap<String, usize>,
    pending: HashMap<String, ListenerFire>,
}

/// Holds one in-flight slot and releases it when dropped.
///
/// The release has to survive an aborted or panicking run task. Releasing only
/// on the success path leaks the slot forever, which permanently wedges a
/// `skip` listener and strands a `coalesce` listener's pending fire.
pub struct SlotGuard {
    app: AppHandle,
    listener_id: String,
}

impl SlotGuard {
    async fn release_now(mut self) {
        let app = self.app.clone();
        let id = std::mem::take(&mut self.listener_id);
        // A webhook sender that disconnects drops this future. The release
        // must still finish, or the listener stays occupied forever.
        let _ = tauri::async_runtime::spawn(async move { release(&app, &id).await }).await;
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let app = self.app.clone();
        let listener_id = std::mem::take(&mut self.listener_id);
        if listener_id.is_empty() {
            return;
        }
        // Drop cannot await, so the release runs as its own task. Unwinding
        // from a panic and an abort-driven drop both reach here.
        tauri::async_runtime::spawn(async move {
            release(&app, &listener_id).await;
        });
    }
}

impl ListenerActivity {
    fn is_active(&self, listener_id: &str) -> bool {
        self.active.get(listener_id).copied().unwrap_or(0) > 0
    }

    fn enter(&mut self, listener_id: &str) {
        *self.active.entry(listener_id.to_string()).or_insert(0) += 1;
    }

    /// Release one in-flight run and hand back a coalesced fire if this was
    /// the last one.
    fn leave(&mut self, listener_id: &str) -> Option<ListenerFire> {
        if let Some(count) = self.active.get_mut(listener_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.active.remove(listener_id);
                return self.pending.remove(listener_id);
            }
        }
        None
    }
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

fn resolve_provider(listener: &AutomationListener) -> String {
    listener.provider.clone().unwrap_or_else(|| {
        crate::utils::load_shell_settings()
            .map(|settings| settings.default_provider)
            .unwrap_or_else(|_| "codex".to_string())
    })
}

/// Merge the listener's configured input with the event payload.
///
/// The event wins on conflict: configured input is a default the author chose
/// in advance, and the payload is what actually happened.
fn merge_input(configured: &Value, payload: &Map<String, Value>) -> Value {
    let mut merged = match configured {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for (key, value) in payload {
        merged.insert(key.clone(), value.clone());
    }
    Value::Object(merged)
}

/// Apply an app-owned mutation to one listener's runtime and persist it.
///
/// The whole read-modify-write is serialized in core, and only `runtime` is
/// touched, so a concurrent CLI config edit survives.
pub fn write_runtime(listener_id: &str, mutate: impl FnOnce(&mut ListenerRuntime)) {
    let result = listeners::mutate_listeners(|stored| {
        if let Some(listener) = stored
            .iter_mut()
            .find(|listener| listener.id == listener_id)
        {
            mutate(&mut listener.runtime);
        }
        Ok(())
    });
    if let Err(error) = result {
        crate::utils::logging::log_debug(&format!(
            "[automation] listener runtime write failed for {listener_id}: {error}"
        ));
    }
}

/// Record why a listener refused an event, so an unfiring listener is
/// diagnosable rather than merely quiet.
pub fn record_rejection(listener_id: &str, reason: String) {
    crate::utils::logging::log_debug(&format!(
        "[automation] listener {listener_id} rejected an event: {reason}"
    ));
    write_runtime(listener_id, |runtime| {
        runtime.last_rejection = Some(ListenerRejection {
            reason,
            at_epoch_ms: now_ms(),
        });
    });
}

pub fn emit_listeners_updated(app: &AppHandle) {
    let _ = app.emit("listeners-updated", ());
}

/// Fire a listener, producing a durable run unless overlap, idempotency, or
/// the rate ceiling says otherwise.
pub async fn fire(app: AppHandle, listener: AutomationListener, fire: ListenerFire) -> FireOutcome {
    let Some(runs_dir) = wardian_core::paths::automation_runs_dir() else {
        return FireOutcome::SubmissionUnknown("automation runs directory unavailable".into());
    };
    let event_id = listener_run_id(&listener.id, &fire.event_identity);
    let claim = match preflight(&runs_dir, &event_id) {
        Ok(claim) => claim,
        Err(outcome) => {
            // File and poll listeners have no sender to report this to.
            if let FireOutcome::Failed(error) | FireOutcome::SubmissionUnknown(error) = &outcome {
                mark_error(&listener.id, error);
                emit_listeners_updated(&app);
            }
            return outcome;
        }
    };
    let supervisor = app.state::<super::ListenerSupervisor>();

    // Overlap is resolved before any durable work so a skipped fire costs
    // nothing but a lock acquisition.
    {
        let mut activity = supervisor.activity.lock().await;
        if activity.is_active(&listener.id) {
            match listener.effective_overlap() {
                OverlapPolicy::Skip => {
                    crate::utils::logging::log_debug(&format!(
                        "[automation] listener {} skipped a fire; a run is already active",
                        listener.id
                    ));
                    return FireOutcome::Skipped;
                }
                OverlapPolicy::Coalesce => {
                    activity.pending.insert(listener.id.clone(), fire);
                    return FireOutcome::Coalesced;
                }
                OverlapPolicy::Parallel => {}
            }
        }
        activity.enter(&listener.id);
    }
    let guard = SlotGuard {
        app: app.clone(),
        listener_id: listener.id.clone(),
    };

    let outcome = launch(&app, &listener, &fire, guard, claim).await;
    emit_listeners_updated(&app);
    outcome
}

/// Release one in-flight slot and start any fire that coalesced behind it.
pub async fn release(app: &AppHandle, listener_id: &str) {
    let supervisor = app.state::<super::ListenerSupervisor>();
    let pending = {
        let mut activity = supervisor.activity.lock().await;
        activity.leave(listener_id)
    };
    let Some(pending) = pending else {
        return;
    };
    let Some(listener) = listeners::load_listeners()
        .into_iter()
        .find(|listener| listener.id == listener_id)
    else {
        return;
    };
    spawn_fire(app.clone(), listener, pending);
}

/// Spawn a fire through an erased future.
///
/// `fire` releases its slot and `release` starts the fire that coalesced
/// behind it, so the two are mutually recursive. Erasing the future here
/// breaks the type cycle, and spawning keeps a chain of coalesced fires from
/// growing the stack or holding a completion handler open.
fn spawn_fire(app: AppHandle, listener: AutomationListener, pending: ListenerFire) {
    let future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
        Box::pin(async move {
            self::fire(app, listener, pending).await;
        });
    tauri::async_runtime::spawn(future);
}

/// Hand off a prepared run only after persisting the point of possible effect.
///
/// Nothing between preparation and handoff may await: a sender that disconnects
/// drops this future, and that must not strand a published run.
async fn launch(
    app: &AppHandle,
    listener: &AutomationListener,
    fire: &ListenerFire,
    guard: SlotGuard,
    mut claim: EventClaim,
) -> FireOutcome {
    let charge = listeners::mutate_listeners(|stored| {
        let listener = stored
            .iter_mut()
            .find(|stored| stored.id == listener.id)
            .ok_or_else(|| std::io::Error::other("listener was removed before dispatch"))?;
        if !listener.should_arm() {
            return Ok(false);
        }
        Ok(listeners::record_fire_within_ceiling(
            &mut listener.runtime,
            now_ms(),
        ))
    });
    match charge {
        Ok(true) => {}
        Ok(false) => {
            drop(claim);
            guard.release_now().await;
            return FireOutcome::RateLimited;
        }
        Err(error) => {
            drop(claim);
            guard.release_now().await;
            return FireOutcome::Failed(error.to_string());
        }
    }

    let PreparedAttempt {
        resolved,
        run_state,
        execution,
        mut driver,
    } = match prepare_attempt(listener, fire, &mut claim) {
        Ok(prepared) => prepared,
        Err((message, failed_root)) => {
            mark_error(&listener.id, &message);
            if let Some(root) = failed_root {
                runs::emit_automation_inbox_update_with_name(app, &listener.name, &root);
            }
            drop(claim);
            guard.release_now().await;
            return FireOutcome::Failed(message);
        }
    };

    let run_id = resolved.run_id.clone();
    let listener_id = listener.id.clone();
    let run_root = resolved.run_root.clone();
    let blueprint_for_inbox = resolved.blueprint.clone();
    let app_for_run = app.clone();
    let app_for_emit = app.clone();
    let undispatched_root = run_root.clone();
    let mut dispatched = false;
    let outcome = handoff_attempt(&mut claim, run_id, || {
        dispatched = true;
        let driver = driver.take();
        tauri::async_runtime::spawn(async move {
            let _execution = execution;
            let agent_catalog = {
                let state = app_for_run.state::<crate::state::AppState>();
                runs::agent_catalog_from_state_with_assignments(
                    &state,
                    &resolved.bindings,
                    &resolved.assignments,
                    &resolved.workspace,
                    &resolved.provider,
                )
                .await
            };
            let result = runs::drive_started_run_with_catalog_and_assignments(
                Some(app_for_run),
                resolved.blueprint,
                run_state,
                resolved.run_root,
                resolved.workspace,
                resolved.provider,
                resolved.bindings,
                resolved.assignments,
                agent_catalog,
            )
            .await;
            drop(driver);
            match result {
                Ok(()) => mark_from_checkpoint(&listener_id, &run_root),
                Err(error) => {
                    crate::utils::logging::log_debug(&format!(
                        "[automation] listener run failed: {error}"
                    ));
                    mark_error(&listener_id, &error);
                }
            }

            runs::emit_automation_inbox_update(&app_for_emit, &blueprint_for_inbox, &run_root);
            drop(guard);
            emit_listeners_updated(&app_for_emit);
        });
    });
    if !dispatched {
        // `driver` was not taken, so nothing else can write to this run yet.
        let message = match &outcome {
            FireOutcome::Failed(error) | FireOutcome::SubmissionUnknown(error) => error.as_str(),
            _ => "listener handoff was not recorded",
        };
        fail_undispatched_run(&undispatched_root, message);
        mark_error(&listener.id, message);
        runs::emit_automation_inbox_update_with_name(app, &listener.name, &undispatched_root);
    }
    outcome
}

/// Close a published run that no driver was given. Without this it would show
/// as running until the next restart.
fn fail_undispatched_run(run_root: &Path, message: &str) {
    if let Err(error) = runs::mark_run_failed(run_root, message) {
        crate::utils::logging::log_debug(&format!(
            "[automation] could not close an undispatched listener run: {error}"
        ));
    }
}

fn handoff_attempt(claim: &mut EventClaim, run_id: String, dispatch: impl FnOnce()) -> FireOutcome {
    handoff_attempt_with(claim, run_id, EventClaim::record_dispatching, dispatch)
}

fn handoff_attempt_with(
    claim: &mut EventClaim,
    run_id: String,
    record_dispatching: impl FnOnce(&mut EventClaim) -> std::io::Result<()>,
    dispatch: impl FnOnce(),
) -> FireOutcome {
    if let Err(error) = record_dispatching(claim) {
        return if claim.verifies_no_dispatch() {
            FireOutcome::Failed(error.to_string())
        } else {
            FireOutcome::SubmissionUnknown(error.to_string())
        };
    }
    dispatch();
    if let Err(error) = claim.record_accepted() {
        // The run did start, so this sender must not be told to try again. The
        // receipt stays at `dispatching`, which refuses any later attempt.
        crate::utils::logging::log_debug(&format!(
            "[automation] listener run {run_id} started without an accepted receipt: {error}"
        ));
    }
    FireOutcome::Started(run_id)
}

/// The delivery behind a run that is about to be resumed. While this is held,
/// the same delivery cannot start another attempt.
pub struct ResumeClaim {
    claim: EventClaim,
    run_id: String,
}

/// Claim the delivery that produced a run, or return `None` for a run that no
/// delivery can repeat.
pub fn claim_resume(
    blueprint_id: &str,
    run_id: &str,
    invocation: Option<&runs::AutomationRunInvocation>,
) -> Result<Option<ResumeClaim>, String> {
    let Some(event) = invocation.and_then(|invocation| invocation.listener_event.as_deref()) else {
        // Only listener runs have this prefix, so the run id still tells where
        // a run came from when its invocation is missing or incomplete.
        const PREFIX: &str = "listener-";
        let digest = run_id
            .get(..PREFIX.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
            .map(|prefix| &run_id[prefix.len()..]);
        // Before receipts, the event key was the run id. Such a run already
        // stops its delivery from starting another one.
        let legacy = digest.is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
        let from_listener = digest.is_some()
            || invocation.is_some_and(|invocation| invocation.listener_id.is_some());
        return if from_listener && !legacy {
            Err("could not verify this run's delivery: the run does not name it".to_string())
        } else {
            Ok(None)
        };
    };
    let runs_dir = wardian_core::paths::automation_runs_dir().ok_or("no wardian home")?;
    EventClaim::claim_for_run(&runs_dir, event, blueprint_id, run_id)
        .map(|claim| {
            Some(ResumeClaim {
                claim,
                run_id: run_id.to_string(),
            })
        })
        .map_err(|refusal| refusal.to_string())
}

impl ResumeClaim {
    /// Start the resumed run. One that was never started is first recorded the
    /// way a new delivery is. Any other receipt already refuses a repeat, and
    /// keeps saying what was known about the original start.
    pub fn start(
        mut self,
        execution: HeadlessExecutionGuard,
        dispatch: impl FnOnce(HeadlessExecutionGuard),
    ) -> Result<(), String> {
        let never_started = self
            .claim
            .receipt()
            .is_some_and(|receipt| receipt.phase == DeliveryPhase::Preparing);
        if !never_started {
            dispatch(execution);
            return Ok(());
        }
        match handoff_attempt(&mut self.claim, self.run_id, || dispatch(execution)) {
            FireOutcome::Started(_) => Ok(()),
            FireOutcome::Failed(error) | FireOutcome::SubmissionUnknown(error) => Err(error),
            outcome => Err(format!("the resumed run was not started: {outcome:?}")),
        }
    }
}

struct PreparedAttempt {
    resolved: ResolvedFire,
    run_state: RunState,
    /// The driver takes this lock again. Holding it from before the handoff
    /// means a worktree deletion cannot refuse a delivery already accepted.
    execution: HeadlessExecutionGuard,
    /// Held until the driver returns, so a resume cannot run beside it. The
    /// handoff takes it, and an attempt that is not handed off keeps it.
    driver: Option<wardian_core::RunDriverGuard>,
}

/// Prepare one run while the event claim is held. A failed attempt keeps its
/// run directory, and no caller can dispatch it while the receipt is Preparing.
fn prepare_attempt(
    listener: &AutomationListener,
    fire: &ListenerFire,
    claim: &mut EventClaim,
) -> Result<PreparedAttempt, (String, Option<PathBuf>)> {
    prepare_attempt_with(listener, fire, claim, publish_prepared_listener_run)
}

fn prepare_attempt_with(
    listener: &AutomationListener,
    fire: &ListenerFire,
    claim: &mut EventClaim,
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<PreparedAttempt, (String, Option<PathBuf>)> {
    let event = listener_run_id(&listener.id, &fire.event_identity);
    let run_id = format!("listener-{}", wardian_core::engine::driver::new_run_id());
    claim
        .prepare(listener.blueprint_id.clone(), run_id.clone())
        .map_err(|error| (error.to_string(), None))?;

    // Declared here so that a failed attempt stays owned until it is recorded.
    let mut driver = None;
    let result = resolve(listener, fire, &run_id).and_then(|resolved| {
        let execution = acquire_headless_execution_guard()?;
        let staged = staging_run_root(&resolved.run_root)?;
        // Own the run before anything else can see it.
        driver = Some(
            wardian_core::acquire_run_driver_guard(&resolved.run_root)
                .map_err(|error| error.to_string())?
                .ok_or("the prepared listener run is already being executed")?,
        );
        let run_state = runs::prepare_new_listener_run(
            runs::ListenerRunSetup {
                blueprint: &resolved.blueprint,
                run_id: &resolved.run_id,
                run_root: &staged,
                workspace: &resolved.workspace,
                default_provider: &resolved.provider,
                bindings: &resolved.bindings,
                assignments: &resolved.assignments,
                listener_id: &listener.id,
                listener_event: &event,
            },
            resolved.input.clone(),
        )?;
        publish(&staged, &resolved.run_root).map_err(|error| error.to_string())?;
        Ok(PreparedAttempt {
            resolved,
            run_state,
            execution,
            driver: driver.take(),
        })
    });
    result.map_err(|message| {
        let run_root = match record_launch_failure(listener, &event, &run_id, &message) {
            Ok(run_root) => Some(run_root),
            Err(error) => {
                crate::utils::logging::log_debug(&format!(
                    "[automation] listener could not write failed run artifact: {error}"
                ));
                None
            }
        };
        (message, run_root)
    })
}

#[derive(Clone, Debug)]
struct ResolvedFire {
    blueprint: wardian_core::automation::Blueprint,
    run_id: String,
    run_root: PathBuf,
    provider: String,
    workspace: PathBuf,
    input: Value,
    bindings: HashMap<String, String>,
    assignments: wardian_core::models::AutomationAssignments,
}

fn resolve(
    listener: &AutomationListener,
    fire: &ListenerFire,
    run_id: &str,
) -> Result<ResolvedFire, String> {
    let path = wardian_core::automation::resolve_blueprint_path(&listener.blueprint_id)
        .ok_or_else(|| {
            format!(
                "could not resolve blueprint path for {}",
                listener.blueprint_id
            )
        })?;
    let blueprint = wardian_core::automation::parse_file(&path)
        .map_err(|error| format!("parse failed: {error}"))?;
    let report = wardian_core::automation::validate(&blueprint);
    if !report.is_valid() {
        let diagnostics = serde_json::to_string(&report.diagnostics)
            .map_err(|error| format!("could not serialize validation diagnostics: {error}"))?;
        return Err(format!(
            "blueprint {} is invalid: {diagnostics}",
            listener.blueprint_id
        ));
    }
    let run_id = run_id.to_string();
    let run_root = wardian_core::paths::automation_run_dir(&blueprint.id, &run_id)
        .ok_or_else(|| "could not resolve run directory".to_string())?;
    let provider = resolve_provider(listener);
    let workspace = listener
        .workspace
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| run_root.clone());
    Ok(ResolvedFire {
        blueprint,
        run_id,
        run_root,
        provider,
        workspace,
        input: merge_input(&listener.input, &fire.payload),
        bindings: listener.bindings.clone(),
        assignments: wardian_core::automation::assignment::normalize_assignments(
            Some(listener.assignments.clone()),
            &listener.bindings,
            InvocationKind::Listener,
        ),
    })
}

fn staging_run_root(run_root: &Path) -> Result<PathBuf, String> {
    let directory = listener_preparation_directory(run_root).map_err(|error| error.to_string())?;
    Ok(directory.join(uuid::Uuid::new_v4().simple().to_string()))
}

/// Persist a failed run artifact for a fire that could not launch.
///
/// Without this a broken blueprint makes a listener look silently inert, which
/// is the hardest listener failure to diagnose.
fn record_launch_failure(
    listener: &AutomationListener,
    event: &str,
    run_id: &str,
    message: &str,
) -> Result<PathBuf, String> {
    let run_id = run_id.to_string();
    let run_root = wardian_core::paths::automation_run_dir(&listener.blueprint_id, &run_id)
        .ok_or_else(|| "could not resolve failed listener run directory".to_string())?;
    let provider = resolve_provider(listener);
    let workspace = listener
        .workspace
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| run_root.clone());
    let assignments = wardian_core::automation::assignment::normalize_assignments(
        Some(listener.assignments.clone()),
        &listener.bindings,
        InvocationKind::Listener,
    );

    if let Some(state) = read_checkpoint(&run_root).map_err(|error| error.to_string())? {
        if state.run_id != run_id || state.blueprint_id != listener.blueprint_id {
            return Err("failed listener checkpoint has a different identity".to_string());
        }
        runs::mark_run_failed(&run_root, message)?;
        return Ok(run_root);
    }

    let staged = staging_run_root(&run_root)?;
    runs::write_run_invocation_with_authority(
        &staged,
        &provider,
        &workspace,
        &listener.bindings,
        &assignments,
        runs::InvokerAttribution::listener(&listener.id, event),
        None,
    )?;
    let event = Event::new(
        0,
        EventKind::RunFailed {
            error: message.to_string(),
        },
    );
    append_event(&staged, &event).map_err(|error| error.to_string())?;
    let mut state = RunState::new(run_id, &listener.blueprint_id);
    state.status = RunStatus::Failed;
    state.failure = Some(message.to_string());
    state.next_seq = event.seq + 1;
    write_checkpoint(&staged, &state).map_err(|error| error.to_string())?;
    publish_prepared_listener_run(&staged, &run_root).map_err(|error| error.to_string())?;
    Ok(run_root)
}

fn mark_error(listener_id: &str, message: &str) {
    crate::utils::logging::log_debug(&format!("[automation] listener {listener_id}: {message}"));
    let message = message.to_string();
    write_runtime(listener_id, move |runtime| {
        runtime.last_run_status = Some("failed".to_string());
        runtime.last_run_error = Some(message);
    });
}

fn mark_from_checkpoint(listener_id: &str, run_root: &Path) {
    match read_checkpoint(run_root) {
        Ok(Some(state)) => {
            let (status, error) = match state.status {
                RunStatus::Completed => ("completed".to_string(), None),
                RunStatus::AwaitingApproval => ("awaiting_approval".to_string(), None),
                RunStatus::Running => ("running".to_string(), None),
                RunStatus::Failed => ("failed".to_string(), state.failure),
            };
            write_runtime(listener_id, move |runtime| {
                runtime.last_run_status = Some(status);
                runtime.last_run_error = error;
            });
        }
        Ok(None) => mark_error(listener_id, "run completed without a checkpoint"),
        Err(error) => mark_error(
            listener_id,
            &format!("could not read completed run checkpoint: {error}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wardian_core::automation_execution_lock::try_acquire_worktree_mutation_guard;

    const BLUEPRINT: &str = r#"---
schema: 2
id: listener-audit
name: Listener Audit
nodes:
  - id: trigger
    type: manual_trigger
    fields: {}
  - id: analyze
    type: task
    fields:
      agent: role:analyst
      prompt: Review {{trigger.output.paths}}
edges:
  - from: trigger
    to: analyze
---

# Listener Audit
"#;

    struct TestHome {
        _guard: tokio::sync::MutexGuard<'static, ()>,
        _home: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
        path: PathBuf,
    }

    impl TestHome {
        fn new() -> Self {
            let guard = crate::utils::wardian_test_env_lock();
            let home = tempfile::tempdir().expect("temp wardian home");
            let previous = std::env::var_os("WARDIAN_HOME");
            std::env::set_var("WARDIAN_HOME", home.path());
            let path = home.path().to_path_buf();
            Self {
                _guard: guard,
                _home: home,
                previous,
                path,
            }
        }

        fn seed_blueprint(&self, file_stem: &str, text: &str) {
            let dir = self.path.join("library").join("automations");
            std::fs::create_dir_all(&dir).expect("automations dir");
            std::fs::write(dir.join(format!("{file_stem}.md")), text).expect("blueprint");
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("WARDIAN_HOME", value),
                None => std::env::remove_var("WARDIAN_HOME"),
            }
        }
    }

    fn listener(id: &str) -> AutomationListener {
        AutomationListener {
            id: id.into(),
            blueprint_id: "listener-audit".into(),
            name: "Listener Audit".into(),
            enabled: true,
            trigger: wardian_core::listeners::ListenerTrigger::FileWatch(
                wardian_core::listeners::FileWatchTrigger {
                    path: "/watched".into(),
                    recursive: true,
                    patterns: Vec::new(),
                    ignore: Vec::new(),
                    events: Vec::new(),
                    debounce_ms: 500,
                },
            ),
            provider: Some("mock".into()),
            workspace: None,
            input: serde_json::json!({}),
            bindings: HashMap::new(),
            assignments: Default::default(),
            overlap: None,
            runtime: Default::default(),
        }
    }

    fn sample_fire() -> ListenerFire {
        let mut payload = Map::new();
        payload.insert("paths".into(), serde_json::json!(["src/main.rs"]));
        ListenerFire {
            event_identity: "burst-1".into(),
            payload,
        }
    }

    #[test]
    fn resolve_finds_a_blueprint_nested_in_a_library_subfolder() {
        let home = TestHome::new();
        // Resolution is by frontmatter id, not filename, so the deliberate
        // mismatch proves the listener path uses the same resolver the manual
        // and scheduled paths do.
        let nested = home
            .path
            .join("library")
            .join("automations")
            .join("quality")
            .join("checks");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(nested.join("unrelated-name.md"), BLUEPRINT).expect("blueprint");

        let resolved = resolve(&listener("l1"), &sample_fire(), "fixture-run").expect("resolve");
        assert_eq!(resolved.blueprint.id, "listener-audit");
        assert_eq!(resolved.provider, "mock");
        assert_eq!(resolved.input["paths"], serde_json::json!(["src/main.rs"]));
    }

    #[test]
    fn resolve_normalizes_legacy_bindings_with_the_unattended_busy_policy() {
        let home = TestHome::new();
        home.seed_blueprint("listener-audit", BLUEPRINT);
        let mut subject = listener("l1");
        subject
            .bindings
            .insert("analyst".to_string(), "agent-123".to_string());

        let resolved = resolve(&subject, &sample_fire(), "fixture-run").expect("resolve");
        assert_eq!(
            resolved.assignments.get("analyst"),
            Some(&wardian_core::models::AutomationRoleAssignment::Agent {
                agent_id: "agent-123".to_string(),
                conversation: wardian_core::models::AgentConversationMode::Current,
                // Nobody is watching a listener run, so a busy agent must be
                // skipped rather than reported to an absent operator.
                busy_policy: wardian_core::models::BusyPolicy::Skip,
            })
        );
    }

    #[test]
    fn a_missing_blueprint_is_an_error_rather_than_a_silent_no_op() {
        let _home = TestHome::new();
        let error = resolve(&listener("l1"), &sample_fire(), "fixture-run").unwrap_err();
        assert!(
            error.contains("could not resolve blueprint path"),
            "{error}"
        );
    }

    #[test]
    fn an_invalid_blueprint_is_refused_at_fire_time() {
        let home = TestHome::new();
        home.seed_blueprint(
            "listener-audit",
            r#"---
schema: 2
id: listener-audit
name: Listener Audit
nodes:
  - id: trigger
    type: manual_trigger
    fields: {}
edges:
  - from: trigger
    to: missing-node
---

# Listener Audit
"#,
        );
        let error = resolve(&listener("l1"), &sample_fire(), "fixture-run").unwrap_err();
        assert!(error.contains("is invalid"), "{error}");
    }

    #[test]
    fn a_launch_failure_leaves_a_visible_failed_run_instead_of_silence() {
        let home = TestHome::new();
        let subject = listener("l1");
        let fire = sample_fire();

        let event = listener_run_id(&subject.id, &fire.event_identity);
        let run_root = record_launch_failure(
            &subject,
            &event,
            "listener-failed-attempt",
            "blueprint went missing",
        )
        .expect("artifact");

        let state = read_checkpoint(&run_root)
            .expect("checkpoint readable")
            .expect("checkpoint written");
        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(state.failure.as_deref(), Some("blueprint went missing"));

        let invocation = runs::read_run_invocation(&run_root)
            .expect("invocation readable")
            .expect("invocation written");
        assert_eq!(invocation.listener_id.as_deref(), Some("l1"));
        assert_eq!(invocation.listener_event, Some(event));
        assert_eq!(
            invocation.schedule_id, None,
            "a listener run must not claim schedule attribution"
        );
        assert!(home.path.exists());
    }

    #[test]
    fn rejected_attempt_can_retry_after_restart_without_erasing_history() {
        let home = TestHome::new();
        let subject = listener("l1");
        let fire = sample_fire();
        let event = listener_run_id(&subject.id, &fire.event_identity);
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let mut claim = preflight(&root, &event).unwrap();
        let (message, failure) = prepare_attempt(&subject, &fire, &mut claim).err().unwrap();
        let failure = failure.expect("first attempt retained");
        assert!(message.contains("could not resolve blueprint path"));
        assert_eq!(
            read_checkpoint(&failure).unwrap().unwrap().status,
            RunStatus::Failed
        );
        drop(claim);

        home.seed_blueprint("listener-audit", BLUEPRINT);
        let mut claim = preflight(&root, &event).unwrap();
        let deletion = try_acquire_worktree_mutation_guard().unwrap().unwrap();
        let (_, blocked) = prepare_attempt(&subject, &fire, &mut claim).err().unwrap();
        assert_eq!(
            read_checkpoint(&blocked.unwrap()).unwrap().unwrap().status,
            RunStatus::Failed
        );
        assert!(claim.verifies_no_dispatch());
        drop((deletion, claim));

        let mut claim = preflight(&root, &event).unwrap();
        let PreparedAttempt {
            resolved: prepared, ..
        } = prepare_attempt(&subject, &fire, &mut claim).unwrap();
        assert_ne!(prepared.run_root, failure);
        std::thread::scope(|scope| {
            let duplicate = scope.spawn(|| preflight(&root, &event));
            assert!(matches!(
                duplicate.join().unwrap(),
                Err(FireOutcome::InProgress)
            ));
        });

        let mut handoffs = 0;
        let result = handoff_attempt(&mut claim, prepared.run_id.clone(), || handoffs += 1);
        assert_eq!(result, FireOutcome::Started(prepared.run_id));
        drop(claim);
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::AlreadyClaimed)
        ));
        assert_eq!(handoffs, 1);
        assert_eq!(
            read_checkpoint(&failure).unwrap().unwrap().status,
            RunStatus::Failed
        );
    }

    #[test]
    fn legacy_pre_dispatch_failure_is_retryable_but_ambiguous_history_is_fenced() {
        let _home = TestHome::new();
        let subject = listener("l1");
        let event = listener_run_id(&subject.id, "old-delivery");
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let failed_root =
            record_launch_failure(&subject, &event, &event, "missing blueprint").unwrap();
        assert!(preflight(&root, &event).is_ok());

        let other = listener_run_id(&subject.id, "older-ambiguous");
        let partial =
            wardian_core::paths::automation_run_dir(&subject.blueprint_id, &other).unwrap();
        std::fs::create_dir_all(&partial).unwrap();
        let evidence = partial.join("partial.json");
        std::fs::write(&evidence, "retained").unwrap();
        assert!(matches!(
            preflight(&root, &other),
            Err(FireOutcome::SubmissionUnknown(_))
        ));
        assert!(evidence.is_file());
        assert!(failed_root.join("state.json").is_file());

        // A run that began with an approval step never logged a node start.
        let approval = listener_run_id(&subject.id, "older-approval");
        let waiting =
            wardian_core::paths::automation_run_dir(&subject.blueprint_id, &approval).unwrap();
        let blueprint = wardian_core::automation::parse::parse_str(BLUEPRINT).unwrap();
        let mut state =
            Engine::initialize_with_id(&blueprint, &approval, serde_json::json!({}), &waiting)
                .unwrap();
        assert!(matches!(
            preflight(&root, &approval),
            Err(FireOutcome::SubmissionUnknown(_))
        ));
        let step = Event::new(
            state.next_seq,
            EventKind::AwaitingApproval {
                node: "review".into(),
            },
        );
        append_event(&waiting, &step).unwrap();
        state.next_seq += 1;
        state.status = RunStatus::AwaitingApproval;
        write_checkpoint(&waiting, &state).unwrap();
        assert!(matches!(
            preflight(&root, &approval),
            Err(FireOutcome::AlreadyClaimed)
        ));
    }

    #[test]
    fn only_an_unreadable_receipt_makes_an_unopened_claim_uncertain() {
        let _home = TestHome::new();
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let event = listener_run_id("l1", "delivery");
        let receipts = root.with_file_name("listener-deliveries");

        std::fs::create_dir_all(receipts.parent().unwrap()).unwrap();
        std::fs::write(&receipts, "not a directory").unwrap();
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::Failed(_))
        ));
        std::fs::remove_file(&receipts).unwrap();

        std::fs::create_dir(&receipts).unwrap();
        std::fs::write(receipts.join(format!("{event}.json")), "{").unwrap();
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::SubmissionUnknown(_))
        ));
    }

    #[test]
    fn dispatch_marker_write_failure_uses_the_exact_retained_phase() {
        let _home = TestHome::new();
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        for replacement_committed in [false, true] {
            let key = listener_run_id("l1", &format!("marker-{replacement_committed}"));
            let mut claim = preflight(&root, &key).unwrap();
            claim
                .prepare("listener-audit".into(), "marker-run".into())
                .unwrap();
            let outcome = handoff_attempt_with(
                &mut claim,
                "marker-run".into(),
                |claim| {
                    if replacement_committed {
                        claim.record_dispatching()?;
                    }
                    Err(std::io::Error::other("synthetic marker write error"))
                },
                || panic!("a failed marker write must not hand off"),
            );
            drop(claim);
            if replacement_committed {
                assert!(matches!(outcome, FireOutcome::SubmissionUnknown(_)));
                assert!(matches!(
                    preflight(&root, &key),
                    Err(FireOutcome::SubmissionUnknown(_))
                ));
            } else {
                assert!(matches!(outcome, FireOutcome::Failed(_)));
                assert!(preflight(&root, &key).is_ok());
            }
        }
    }

    #[test]
    fn unsuccessful_run_publication_leaves_a_safe_retry_and_failed_history() {
        let home = TestHome::new();
        home.seed_blueprint("listener-audit", BLUEPRINT);
        let subject = listener("l1");
        let fire = sample_fire();
        let event = listener_run_id(&subject.id, &fire.event_identity);
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let mut claim = preflight(&root, &event).unwrap();

        let (_, failed) =
            prepare_attempt_with(&subject, &fire, &mut claim, |staged, final_root| {
                assert!(matches!(
                    &read_events(staged).unwrap()[0].kind,
                    EventKind::RunStarted { .. }
                ));
                assert!(read_checkpoint(staged).unwrap().is_some());
                let input = runs::read_run_invocation(staged).unwrap().unwrap();
                assert_eq!(input.provider, "mock");
                assert_eq!(input.listener_id.as_deref(), Some("l1"));
                assert!(!final_root.exists());
                assert!(wardian_core::acquire_run_driver_guard(final_root)
                    .unwrap()
                    .is_none());
                Err(std::io::Error::other("synthetic run publication failure"))
            })
            .err()
            .unwrap();
        let failed = failed.expect("preserve failed attempt");
        assert_eq!(
            read_checkpoint(&failed).unwrap().unwrap().status,
            RunStatus::Failed
        );
        assert!(claim.verifies_no_dispatch());
        drop(claim);

        let mut retry = preflight(&root, &event).unwrap();
        let PreparedAttempt { resolved, .. } =
            prepare_attempt(&subject, &fire, &mut retry).unwrap();
        assert_ne!(resolved.run_root, failed);
        let mut handoffs = 0;
        assert_eq!(
            handoff_attempt(&mut retry, resolved.run_id.clone(), || {
                assert!(read_checkpoint(&resolved.run_root).unwrap().is_some());
                let input = runs::read_run_invocation(&resolved.run_root)
                    .unwrap()
                    .unwrap();
                assert_eq!(input.provider, "mock");
                assert_eq!(input.listener_id.as_deref(), Some("l1"));
                assert!(matches!(
                    &read_events(&resolved.run_root).unwrap()[0].kind,
                    EventKind::RunStarted { .. }
                ));
                handoffs += 1;
            }),
            FireOutcome::Started(resolved.run_id),
        );
        assert_eq!(handoffs, 1);
        assert_eq!(
            read_checkpoint(&failed).unwrap().unwrap().status,
            RunStatus::Failed
        );
    }

    #[test]
    fn a_lost_post_dispatch_receipt_is_unknown_after_restart_and_never_replayed() {
        let home = TestHome::new();
        home.seed_blueprint("listener-audit", BLUEPRINT);
        let subject = listener("l1");
        let fire = sample_fire();
        let event = listener_run_id(&subject.id, &fire.event_identity);
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let mut claim = preflight(&root, &event).unwrap();
        let PreparedAttempt {
            resolved: prepared, ..
        } = prepare_attempt(&subject, &fire, &mut claim).unwrap();
        let mut handoffs = 0;
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handoff_attempt(&mut claim, prepared.run_id, || {
                handoffs += 1;
                panic!("synthetic interruption after handoff");
            })
        }));
        assert!(stopped.is_err());
        drop(claim);

        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::SubmissionUnknown(_))
        ));
        assert_eq!(handoffs, 1);
        assert!(prepared.run_root.join("state.json").is_file());
    }

    /// Leave a published run whose driver never started, as a crash does.
    fn interrupted_attempt(subject: &AutomationListener, fire: &ListenerFire) -> ResolvedFire {
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let event = listener_run_id(&subject.id, &fire.event_identity);
        let mut claim = preflight(&root, &event).unwrap();
        prepare_attempt(subject, fire, &mut claim).unwrap().resolved
    }

    fn resume_claim(run: &ResolvedFire) -> Result<Option<ResumeClaim>, String> {
        let invocation = runs::read_run_invocation(&run.run_root).unwrap();
        claim_resume(&run.blueprint.id, &run.run_id, invocation.as_ref())
    }

    #[test]
    fn an_interrupted_run_is_either_resumed_or_sent_again() {
        let home = TestHome::new();
        home.seed_blueprint("listener-audit", BLUEPRINT);
        let subject = listener("l1");
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let fire = |identity: &str| ListenerFire {
            event_identity: identity.into(),
            ..sample_fire()
        };
        let mut starts = Vec::new();

        // Resumed first. A delivery arriving meanwhile waits for the decision.
        let resumed = interrupted_attempt(&subject, &fire("resumed"));
        let event = listener_run_id("l1", "resumed");
        let claim = resume_claim(&resumed).unwrap().unwrap();
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::InProgress)
        ));
        claim
            .start(acquire_headless_execution_guard().unwrap(), |_| {
                starts.push("resumed")
            })
            .unwrap();
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::AlreadyClaimed)
        ));

        // Sent again first. The earlier attempt stays readable but cannot run,
        // and the attempt that replaced it can still be resumed.
        let earlier = interrupted_attempt(&subject, &fire("sent-again"));
        let event = listener_run_id("l1", "sent-again");
        let mut claim = preflight(&root, &event).unwrap();
        let later = prepare_attempt(&subject, &fire("sent-again"), &mut claim).unwrap();
        assert!(resume_claim(&earlier)
            .err()
            .unwrap()
            .contains("another request"));
        handoff_attempt(&mut claim, later.resolved.run_id.clone(), || {
            starts.push("sent again")
        });
        drop(claim);
        assert!(resume_claim(&earlier)
            .err()
            .unwrap()
            .contains(&later.resolved.run_id));
        assert!(read_checkpoint(&earlier.run_root).unwrap().is_some());
        let accepted = resume_claim(&later.resolved).unwrap().unwrap();
        accepted
            .start(acquire_headless_execution_guard().unwrap(), |_| {
                starts.push("accepted run resumed");
            })
            .unwrap();

        // A claim that starts nothing, as for a run that startup closed, leaves
        // the delivery free to be sent again.
        let closed = interrupted_attempt(&subject, &fire("closed"));
        drop(resume_claim(&closed).unwrap().unwrap());
        assert!(preflight(&root, &listener_run_id("l1", "closed")).is_ok());

        assert_eq!(starts, ["resumed", "sent again", "accepted run resumed"]);
    }

    #[test]
    fn resuming_an_uncertain_run_keeps_its_receipt_uncertain() {
        let home = TestHome::new();
        home.seed_blueprint("listener-audit", BLUEPRINT);
        let subject = listener("l1");
        let root = wardian_core::paths::automation_runs_dir().unwrap();
        let event = listener_run_id("l1", &sample_fire().event_identity);
        let mut claim = preflight(&root, &event).unwrap();
        let prepared = prepare_attempt(&subject, &sample_fire(), &mut claim).unwrap();
        claim.record_dispatching().unwrap();
        drop(claim);

        // The original driver still owns the run until it stops.
        let run_root = &prepared.resolved.run_root;
        assert!(wardian_core::acquire_run_driver_guard(run_root)
            .unwrap()
            .is_none());
        let resolved = prepared.resolved.clone();
        drop(prepared);
        assert!(wardian_core::acquire_run_driver_guard(&resolved.run_root)
            .unwrap()
            .is_some());

        let mut starts = 0;
        let claim = resume_claim(&resolved).unwrap().unwrap();
        claim
            .start(acquire_headless_execution_guard().unwrap(), |_| starts += 1)
            .unwrap();
        assert_eq!(starts, 1);
        assert!(matches!(
            preflight(&root, &event),
            Err(FireOutcome::SubmissionUnknown(_))
        ));

        // A run that cannot be matched to its delivery is not guessed at,
        // while one from before receipts resumes as it always did.
        let mut invocation = runs::read_run_invocation(&resolved.run_root)
            .unwrap()
            .unwrap();
        invocation.listener_event = None;
        assert!(claim_resume("listener-audit", &resolved.run_id, Some(&invocation)).is_err());
        assert!(claim_resume("listener-audit", &event, Some(&invocation))
            .unwrap()
            .is_none());
        // Losing the invocation does not turn a listener run into an ordinary one.
        invocation.listener_id = None;
        for invocation in [Some(&invocation), None] {
            assert!(claim_resume("listener-audit", &resolved.run_id, invocation).is_err());
            for ordinary in [event.as_str(), "1798320018043-bc511bb2"] {
                assert!(claim_resume("listener-audit", ordinary, invocation)
                    .unwrap()
                    .is_none());
            }
        }
    }

    #[test]
    fn event_receipt_keys_are_stable_across_retries() {
        let first = listener_run_id("listener-a", "delivery-1");
        assert_eq!(first, listener_run_id("listener-a", "delivery-1"));
        assert_ne!(first, listener_run_id("listener-a", "delivery-2"));
        assert_ne!(first, listener_run_id("listener-b", "delivery-1"));
    }

    #[test]
    fn run_ids_are_safe_path_components() {
        let id = listener_run_id("listener-a", "../../escape");
        assert!(wardian_core::paths::is_safe_path_component(&id), "{id}");
    }

    #[test]
    fn the_event_payload_overrides_configured_input() {
        let configured = serde_json::json!({"repo": "wardian", "mode": "default"});
        let payload = serde_json::json!({"mode": "release"})
            .as_object()
            .cloned()
            .expect("object");
        let merged = merge_input(&configured, &payload);
        assert_eq!(merged["repo"], "wardian");
        assert_eq!(merged["mode"], "release");
    }

    #[test]
    fn a_non_object_configured_input_still_yields_the_payload() {
        let payload = serde_json::json!({"paths": ["a"]})
            .as_object()
            .cloned()
            .expect("object");
        let merged = merge_input(&Value::Null, &payload);
        assert_eq!(merged["paths"], serde_json::json!(["a"]));
    }

    #[test]
    fn overlap_accounting_releases_and_hands_back_a_coalesced_fire() {
        let mut activity = ListenerActivity::default();
        assert!(!activity.is_active("a"));
        activity.enter("a");
        assert!(activity.is_active("a"));

        activity.pending.insert(
            "a".to_string(),
            ListenerFire {
                event_identity: "second".into(),
                payload: Map::new(),
            },
        );
        let released = activity.leave("a").expect("pending fire is handed back");
        assert_eq!(released.event_identity, "second");
        assert!(!activity.is_active("a"));
        assert!(activity.leave("a").is_none());
    }

    #[test]
    fn a_slot_taken_for_a_run_is_recovered_when_the_run_task_never_completes() {
        // Models what `SlotGuard::drop` does: a task that is aborted or panics
        // after taking a slot must still release it. Leaking it here would
        // permanently wedge a `skip` listener and strand a `coalesce`
        // listener's pending fire for the lifetime of the app.
        let mut activity = ListenerActivity::default();
        activity.enter("a");
        activity.pending.insert(
            "a".to_string(),
            ListenerFire {
                event_identity: "queued-behind-the-lost-run".into(),
                payload: Map::new(),
            },
        );

        let recovered = activity
            .leave("a")
            .expect("the coalesced fire must be handed back, not stranded");
        assert_eq!(recovered.event_identity, "queued-behind-the-lost-run");
        assert!(
            !activity.is_active("a"),
            "the listener must be able to fire again"
        );
    }

    #[test]
    fn a_launch_failure_is_distinguishable_from_a_policy_skip() {
        // The webhook handler maps these to different status codes, so
        // collapsing them would make Wardian acknowledge a delivery that never
        // became a run.
        assert_ne!(
            FireOutcome::Failed("blueprint missing".into()),
            FireOutcome::Skipped
        );
        assert_ne!(FireOutcome::Coalesced, FireOutcome::Skipped);
    }

    #[test]
    fn a_parallel_listener_holds_one_slot_per_run() {
        let mut activity = ListenerActivity::default();
        activity.enter("a");
        activity.enter("a");
        assert!(activity.leave("a").is_none());
        assert!(
            activity.is_active("a"),
            "the second run must keep the listener active"
        );
        assert!(activity.leave("a").is_none());
        assert!(!activity.is_active("a"));
    }
}

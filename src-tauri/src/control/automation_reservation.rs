//! Controller start and exact receipt lookup on the desktop owner transport.

use crate::automation::runs;
use crate::state::resource_admission::{StartIdentity, WorkflowPhase};
use crate::state::AppState;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};
use wardian_core::agent_lifecycle_intent::load_agent_lifecycle_intent;
use wardian_core::agent_roster_proof::{self, ExpectedCurrent, ProofError};
use wardian_core::automation::registered_launch::{self, RegisteredPlan};
use wardian_core::automation::Blueprint;
use wardian_core::control::ControllerSecret;
use wardian_core::controllers::{
    AutomationGrant, ControllerCommitAuthority, ControllerScope, ControllerStore,
    AUTOMATION_RESOURCE,
};
use wardian_core::db::automation_reservations::{
    self, Caller, Invocation, LaunchRequest, LookupRequest, Operation, PreSubmitRejection, Receipt,
    Reservation, ReservationInput, WorkflowCompletion,
};
use wardian_core::engine::event::{Event, EventKind};
use wardian_core::engine::{Engine, RunState};
use wardian_core::models::{
    AgentConfig, AgentConversationMode, AutomationAssignments, AutomationRoleAssignment, BusyPolicy,
};
use wardian_core::resource_admission::{self, AdmissionState, AdmissionStore, Lane, WaitingReason};

use super::owner_roster_proof::{with_owner_roster, RosterAccess};
use super::{ok_json, ControlError};

const MAX_INPUT_BYTES: usize = 16 * 1024;

/// Capability retained only by the original detached worker, never written to
/// the run files or recoverable through a receipt lookup.
#[derive(Debug)]
pub(crate) struct ControllerDispatch {
    token: ControllerSecret,
    caller_id: String,
    grant: AutomationGrant,
    registration: ExpectedCurrent,
    provider: String,
    receipt: Receipt,
}

impl ControllerDispatch {
    pub(crate) fn caller_id(&self) -> &str {
        &self.caller_id
    }

    pub(crate) fn attempt_id(&self) -> &str {
        &self.receipt.invocation.exact.attempt_id
    }

    pub(crate) fn matches_task(&self, run: &str, node: &str, recipient: &str) -> bool {
        self.receipt.run_id == run
            && self.receipt.invocation.node_id == node
            && self.receipt.invocation.exact.recipient_id == recipient
    }

    /// Called under the registered lifecycle guard immediately before the
    /// W05/W02 effect gate. Take no asynchronous or provider waits under this
    /// grant lock. The caller retains it until child handoff.
    pub(crate) fn authorize_spawn(
        &self,
        config: &AgentConfig,
    ) -> Result<ControllerCommitAuthority, String> {
        let authority = authenticate(&self.token).map_err(|_| "Automation grant unavailable")?;
        self.check_authority(&authority)
            .map_err(|_| "Automation grant unavailable")?;
        let lifecycle = load_agent_lifecycle_intent(&self.registration.agent_id)
            .map_err(|_| "Automation target lifecycle unavailable")?;
        if !self.grant.active_lifecycle.is_some_and(|expected| {
            Some(expected.revision) == self.lifecycle_revision() && expected.matches(lifecycle)
        }) {
            return Err("Automation target lifecycle changed".into());
        }
        if !agent_roster_proof::qualified_for_dispatch(&self.registration, config)
            .map_err(|_| "Registration unavailable")?
        {
            return Err("Automation target registration changed".into());
        }
        Ok(authority)
    }

    fn check_authority(&self, active: &ControllerCommitAuthority) -> Result<(), ProofError> {
        let grant = authorize(
            active,
            ControllerScope::AutomationLaunch,
            &self.receipt.invocation,
        )?;
        if active.principal.id != self.caller_id || grant != &self.grant {
            return Err(ProofError::Denied);
        }
        Ok(())
    }

    pub(crate) fn matches_workspace(&self, workspace: &std::path::Path, provider: &str) -> bool {
        self.provider == provider
            && workspace.canonicalize().ok().as_ref() == Some(&self.grant.workspace)
    }

    pub(crate) fn lifecycle_revision(&self) -> Option<i64> {
        self.receipt.registration.lifecycle_revision
    }
}

struct Prepared {
    plan: RegisteredPlan,
    config: AgentConfig,
    grant: AutomationGrant,
}

pub(super) async fn launch(
    app: &AppHandle,
    token: ControllerSecret,
    request: LaunchRequest,
) -> Result<String, ControlError> {
    let app = app.clone();
    // The control socket is an observer. Dropping it cannot cancel the owner
    // commit or break the commit-to-detached-driver handoff.
    let receipt = tokio::spawn(async move { reserve_and_launch(app, token, request).await })
        .await
        .map_err(|_| control_error(ProofError::Incomplete))??;
    ok_json(&receipt)
}

async fn reserve_and_launch(
    app: AppHandle,
    token: ControllerSecret,
    request: LaunchRequest,
) -> Result<Receipt, ControlError> {
    let ReservedWork {
        reservation,
        prepared,
        caller_id,
        expected,
        input,
    } = reserve_work(&app, &token, request).await?;
    match (reservation, prepared) {
        (Reservation::Created(receipt), Some(prepared)) => {
            let authority = Arc::new(ControllerDispatch {
                token,
                caller_id,
                grant: prepared.grant,
                registration: expected,
                provider: prepared.config.provider.clone(),
                receipt: receipt.clone(),
            });
            tokio::spawn(async move {
                if drive(app, prepared.plan, prepared.config, input, authority)
                    .await
                    .is_err()
                {
                    crate::utils::logging::log_debug(
                        "[automation] Controller run stopped before a verified launch or completion",
                    );
                }
            });
            Ok(receipt)
        }
        (Reservation::Retained(receipt), _) => {
            tokio::task::spawn_blocking(move || with_evidence(receipt, &caller_id))
                .await
                .map_err(|_| control_error(ProofError::Incomplete))
        }
        (Reservation::Conflict, _) => Err(ControlError::coded(
            "automation_request_conflict",
            "The controller request conflicts with a reserved invocation.",
        )),
        (Reservation::InvalidInvocation, _) => {
            Err(ControlError::bad_request("Invalid automation identity"))
        }
        (Reservation::Created(_), None) => Err(control_error(ProofError::Incomplete)),
    }
}

struct ReservedWork {
    reservation: Reservation,
    prepared: Option<Prepared>,
    caller_id: String,
    expected: ExpectedCurrent,
    input: serde_json::Value,
}

async fn reserve_work<R: Runtime>(
    app: &AppHandle<R>,
    token: &ControllerSecret,
    request: LaunchRequest,
) -> Result<ReservedWork, ControlError> {
    request.invocation.exact.validate().map_err(control_error)?;
    if request.invocation.exact.recipient_id != request.registration.agent_id {
        return Err(control_error(ProofError::Denied));
    }
    let authentication = token.clone();
    let selection_token = token.clone();
    let selection = request.invocation.clone();
    let active_lifecycle = request.active_lifecycle;
    let (caller_id, selected_grant, selected_plan) = tokio::task::spawn_blocking(move || {
        let active = authenticate(&selection_token)?;
        let grant = authorize(&active, ControllerScope::AutomationLaunch, &selection)?.clone();
        if grant.active_lifecycle != Some(active_lifecycle) {
            return Err(ProofError::Denied);
        }
        let caller_id = active.principal.id.clone();
        drop(active);
        let plan = registered_launch::load(&grant);
        Ok::<_, ProofError>((caller_id, grant, plan))
    })
    .await
    .map_err(|_| control_error(ProofError::Incomplete))?
    .map_err(control_error)?;
    let input = normalize_input(request.input)?;
    let request_digest = digest(&input)?;
    let expected = request.registration;
    let invocation = request.invocation;
    let run_id = format!(
        "{}{}",
        automation_reservations::RUN_PREFIX,
        uuid::Uuid::new_v4()
    );
    let dispatch_key = workflow_key(&invocation, &run_id);
    let expected_caller = caller_id.clone();
    let requested_revision = expected.revision;
    let (reservation, prepared) = with_owner_roster(
        app,
        RosterAccess::Commit(expected.clone()),
        move || authenticate(&authentication),
        |_| Err(ProofError::Denied),
        move |tx, owner, config, active| {
            if active.principal.id != expected_caller {
                return Err(ProofError::Denied);
            }
            if !matches_registration(active, owner) {
                return Err(ProofError::Denied);
            }
            let mut prepared = None;
            let reservation = automation_reservations::reserve(
                tx,
                owner,
                caller(&expected_caller),
                ReservationInput {
                    invocation: &invocation,
                    run_id: &run_id,
                    request_digest: &request_digest,
                    active_lifecycle,
                    dispatch_key: Some(&dispatch_key),
                },
                |authorization| {
                    let scope = match authorization.operation {
                        Operation::Reserve => ControllerScope::AutomationLaunch,
                        Operation::Lookup => ControllerScope::AutomationLookup,
                    };
                    let grant = authorize(active, scope, &authorization.receipt.invocation)?;
                    if authorization.operation == Operation::Reserve {
                        if owner.revision != requested_revision {
                            return Err(ProofError::Stale);
                        }
                        if PathBuf::from(&config.folder).canonicalize().ok().as_ref()
                            != Some(&grant.workspace)
                        {
                            return Err(ProofError::Stale);
                        }
                        if *grant != selected_grant {
                            return Err(ProofError::Denied);
                        }
                        let plan = selected_plan.map_err(|_| ProofError::Stale)?;
                        prepared = Some(Prepared {
                            plan,
                            config: config.clone(),
                            grant: grant.clone(),
                        });
                    }
                    Ok(())
                },
            )?;
            Ok((reservation, prepared))
        },
    )
    .await
    .map_err(control_error)?;
    Ok(ReservedWork {
        reservation,
        prepared,
        caller_id,
        expected,
        input,
    })
}

async fn drive(
    app: AppHandle,
    plan: RegisteredPlan,
    config: AgentConfig,
    input: serde_json::Value,
    authority: Arc<ControllerDispatch>,
) -> Result<(), String> {
    let receipt = &authority.receipt;
    let run_root = wardian_core::paths::automation_run_dir(&plan.blueprint.id, &receipt.run_id)
        .ok_or("Automation run path unavailable")?;
    let state = app.state::<AppState>();
    let workspace = authority.grant.workspace.clone();
    let provider = config.provider;
    let bindings = HashMap::new();
    let assignments = HashMap::from([(
        plan.role,
        AutomationRoleAssignment::Agent {
            agent_id: receipt.invocation.exact.recipient_id.clone(),
            conversation: AgentConversationMode::FreshBackground,
            busy_policy: BusyPolicy::Fail,
        },
    )]);
    let catalog = runs::agent_catalog_from_state_with_assignments(
        &state,
        &bindings,
        &assignments,
        &workspace,
        &provider,
    )
    .await;
    let _execution = wardian_core::automation_execution_lock::acquire_headless_execution_guard()
        .map_err(|error| error.to_string())?;

    let (blueprint, run_root) = (&plan.blueprint, run_root.as_path());
    let (live_app, dispatch, roles) = (app.clone(), authority.clone(), assignments.clone());
    let execute = move |run: RunState| async move {
        let exec = runs::live_executor_with_catalog_assignments_and_app(
            live_app,
            (&run, run_root),
            workspace,
            provider,
            bindings,
            roles,
            catalog,
        )
        .with_controller_dispatch(dispatch);
        Engine::drive_from_state(blueprint, run, run_root, &exec)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    let result = drive_owned(
        &app,
        &authority,
        blueprint,
        run_root,
        &assignments,
        input,
        execute,
    )
    .await?;
    runs::emit_automation_inbox_update(&app, blueprint, run_root);
    result
}

/// Save a reserved run, record its handoff, and execute it as its only driver.
///
/// The driver lock covers everything from before the first save until the
/// execution has settled. An error means that nothing was executed.
async fn drive_owned<R: Runtime, F: Future>(
    app: &AppHandle<R>,
    authority: &Arc<ControllerDispatch>,
    blueprint: &Blueprint,
    run_root: &Path,
    assignments: &AutomationAssignments,
    input: serde_json::Value,
    execute: impl FnOnce(RunState) -> F,
) -> Result<F::Output, String> {
    let _driver = runs::own_new_run(run_root)?;
    std::fs::create_dir(run_root).map_err(|error| error.to_string())?;
    let run = runs::prepare_new_run_with_assignments_and_memory_principal(
        blueprint,
        &authority.receipt.run_id,
        run_root,
        &authority.grant.workspace,
        &authority.provider,
        &HashMap::new(),
        assignments,
        input,
        None,
    )?;

    let engine_hash = run
        .blueprint_hash
        .clone()
        .ok_or("Engine workflow binding unavailable")?;
    mark_handoff(app, authority, engine_hash, run_root).await?;
    Ok(execute(run).await)
}

async fn mark_handoff<R: Runtime>(
    app: &AppHandle<R>,
    authority: &Arc<ControllerDispatch>,
    engine_hash: String,
    run_root: &std::path::Path,
) -> Result<(), String> {
    let commit = authority.clone();
    let use_commit = commit.clone();
    let marked = with_owner_roster(
        app,
        RosterAccess::Commit(commit.registration.clone()),
        move || authenticate(&commit.token),
        |_| Err(ProofError::Denied),
        move |tx, _, config, active| {
            if !use_commit.matches_workspace(std::path::Path::new(&config.folder), &config.provider)
            {
                return Err(ProofError::Stale);
            }
            use_commit.check_authority(active)?;
            automation_reservations::record_host_started(
                tx,
                caller(&use_commit.caller_id),
                &use_commit.receipt,
                &engine_hash,
            )
        },
    )
    .await;
    match marked {
        Ok(true) => Ok(()),
        Ok(false) | Err(ProofError::Denied | ProofError::Stale) => {
            let refused = wardian_core::db::get_db_conn(|conn| {
                Ok(automation_reservations::record_host_start_refused(
                    conn,
                    caller(&authority.caller_id),
                    &authority.receipt,
                )?)
            })
            .map_err(|error| error.to_string())?;
            if !refused {
                return Err("Controller run handoff outcome remains held".into());
            }
            let reason = "Controller authority changed before automation handoff";
            runs::mark_run_failed(run_root, reason)?;
            Err(reason.into())
        }
        Err(error) => Err(error.to_string()),
    }
}

pub(super) async fn lookup<R: Runtime>(
    app: &AppHandle<R>,
    token: ControllerSecret,
    request: LookupRequest,
) -> Result<String, ControlError> {
    request.invocation.exact.validate().map_err(control_error)?;
    if request.invocation.exact.recipient_id != request.registration.agent_id {
        return Err(control_error(ProofError::Denied));
    }
    let principal = authorize_initial(
        &token,
        &request.invocation.exact.recipient_id,
        ControllerScope::AutomationLookup,
    )
    .await?;
    let caller_id = principal.id.clone();
    let receipt = with_owner_roster(
        app,
        RosterAccess::Lookup(request.registration),
        move || authenticate(&token),
        |_| Err(ProofError::Denied),
        move |tx, current, _, active| {
            if active.principal.id != principal.id || !matches_registration(active, current) {
                return Err(ProofError::Denied);
            }
            automation_reservations::lookup(
                tx,
                current,
                caller(&principal.id),
                &request.invocation.exact,
                |authorization| {
                    if authorization.receipt.invocation != request.invocation {
                        return Err(ProofError::Denied);
                    }
                    authorize(
                        active,
                        ControllerScope::AutomationLookup,
                        &authorization.receipt.invocation,
                    )
                    .map(|_| ())
                },
            )
        },
    )
    .await
    .map_err(control_error)?;
    let receipt = tokio::task::spawn_blocking(move || {
        receipt.map(|receipt| with_evidence(receipt, &caller_id))
    })
    .await
    .map_err(|_| control_error(ProofError::Incomplete))?;
    ok_json(&receipt)
}

fn with_evidence(mut receipt: Receipt, caller_id: &str) -> Receipt {
    if receipt.host_started {
        receipt.pre_submit_rejection = observe_pre_submit_rejection(&receipt, caller_id);
        receipt.workflow_completion = observe_completion(&receipt);
    }
    receipt
}

fn workflow_key(invocation: &Invocation, run_id: &str) -> String {
    StartIdentity::Workflow {
        blueprint_id: &invocation.workflow_id,
        run_id,
        node: &invocation.node_id,
        loop_iteration: None,
        phase: WorkflowPhase::Prompt,
    }
    .key()
}

fn observe_pre_submit_rejection(receipt: &Receipt, caller_id: &str) -> Option<PreSubmitRejection> {
    let fence = receipt.pre_submit_fence.as_ref()?;
    if fence.capacity_key != workflow_key(&receipt.invocation, &receipt.run_id) {
        return None;
    }
    let path = resource_admission::admission_db_path(&wardian_core::paths::wardian_home()?);
    let ledger = AdmissionStore::open_read_only(&path).ok()?;
    let entry = ledger.entry(&fence.capacity_key).ok()??;
    // Both journals carry positive terminal evidence. Neither can reopen this
    // key/attempt, so reading the admission row after the owner read is safe.
    (entry.request.owner == format!("controller:{caller_id}")
        && entry.request.lane == Lane::Background
        && entry.request.provider.eq_ignore_ascii_case(&fence.provider)
        && entry.state == AdmissionState::Rejected
        && entry.reason == Some(WaitingReason::ConversationBusy)
        && entry.attempt > 0
        && entry.dispatch_attempt_id.is_none()
        && entry.submitted_at_ms.is_none()
        && entry.temporary_effect_possible_at_ms.is_none()
        && entry.closure.is_none()
        && !entry.cancellation_requested)
        .then_some(PreSubmitRejection::ConversationBusy)
}

fn observe_completion(receipt: &Receipt) -> Option<WorkflowCompletion> {
    let run_root =
        wardian_core::paths::automation_run_dir(&receipt.invocation.workflow_id, &receipt.run_id)?;
    observe_completion_log(&run_root.join("events.jsonl"), receipt)
}

fn observe_completion_log(path: &std::path::Path, receipt: &Receipt) -> Option<WorkflowCompletion> {
    const FRAME_BYTES: u64 = 128 * 1024;
    let hash = receipt.engine_blueprint_hash.as_deref()?;
    if !path.is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }

    // Bind the head to the immutable run and engine snapshot. Read only the
    // final complete frame so potentially large provider output in between
    // cannot starve this exact lookup.
    let mut head = Vec::new();
    BufReader::new((&mut file).take(FRAME_BYTES))
        .read_until(b'\n', &mut head)
        .ok()?;
    let first: Event = serde_json::from_slice(head.strip_suffix(b"\n")?).ok()?;
    if first.seq != 0
        || !matches!(first.kind, EventKind::RunStarted {
        run_id: Some(run), blueprint_id, blueprint_hash: Some(blueprint_hash), ..
    } if run == receipt.run_id && blueprint_id == receipt.invocation.workflow_id && blueprint_hash == hash)
    {
        return None;
    }

    let length = metadata.len();
    let offset = length.saturating_sub(FRAME_BYTES);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut tail = vec![0; (length - offset) as usize];
    file.read_exact(&mut tail).ok()?;
    let tail = tail.strip_suffix(b"\n")?;
    let last = match tail.iter().rposition(|byte| *byte == b'\n') {
        Some(position) => &tail[position + 1..],
        None if offset == 0 => tail,
        None => return None,
    };
    let event: Event = serde_json::from_slice(last).ok()?;
    if event.seq <= first.seq || event.startup_interrupted || event.restart_recovery.is_some() {
        return None;
    }
    match event.kind {
        EventKind::RunCompleted => Some(WorkflowCompletion::Succeeded),
        EventKind::RunFailed { .. } => Some(WorkflowCompletion::Failed),
        EventKind::NodeFailed { node, .. } if node == receipt.invocation.node_id => {
            Some(WorkflowCompletion::Failed)
        }
        _ => None,
    }
}

fn matches_registration(active: &ControllerCommitAuthority, current: &ExpectedCurrent) -> bool {
    active.automation.as_ref().is_some_and(|grant| {
        grant.registration.agent_id == current.agent_id
            && grant.registration.authority == current.authority
            && grant.registration.incarnation == current.incarnation
    })
}

fn caller(id: &str) -> Caller<'_> {
    Caller {
        id,
        audience: AUTOMATION_RESOURCE,
    }
}

async fn authorize_initial(
    token: &ControllerSecret,
    recipient: &str,
    scope: ControllerScope,
) -> Result<wardian_core::controllers::ControllerPrincipal, ControlError> {
    let token = token.clone();
    let recipient = recipient.to_owned();
    tokio::task::spawn_blocking(move || {
        let authority = authenticate(&token)?;
        authority
            .principal
            .authorize(scope, Some(&recipient))
            .map_err(|_| ProofError::Denied)?;
        Ok(authority.principal)
    })
    .await
    .map_err(|_| control_error(ProofError::Incomplete))?
    .map_err(control_error)
}

fn authenticate(token: &ControllerSecret) -> Result<ControllerCommitAuthority, ProofError> {
    ControllerStore::current()
        .map_err(|_| ProofError::Denied)?
        .authenticate_for_owner_commit(token.expose(), AUTOMATION_RESOURCE)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => ProofError::Denied,
            _ => ProofError::Incomplete,
        })
}

fn authorize<'a>(
    active: &'a ControllerCommitAuthority,
    scope: ControllerScope,
    invocation: &Invocation,
) -> Result<&'a AutomationGrant, ProofError> {
    active
        .principal
        .authorize(scope, Some(&invocation.exact.recipient_id))
        .map_err(|_| ProofError::Denied)?;
    active
        .automation
        .as_ref()
        .filter(|grant| {
            (scope != ControllerScope::AutomationLaunch || grant.active_lifecycle.is_some())
                && grant.workflow_id == invocation.workflow_id
                && grant.workflow_version == invocation.workflow_version
                && grant.node_id == invocation.node_id
        })
        .ok_or(ProofError::Denied)
}

fn normalize_input(input: serde_json::Value) -> Result<serde_json::Value, ControlError> {
    let object = match input {
        serde_json::Value::Null => serde_json::Map::new(),
        serde_json::Value::Object(object) => object,
        _ => {
            return Err(ControlError::bad_request(
                "Automation input must be an object",
            ))
        }
    };
    let mut input = serde_json::Value::Object(object);
    input.sort_all_objects();
    Ok(input)
}

fn digest(input: &serde_json::Value) -> Result<[u8; 32], ControlError> {
    let bytes = serde_json::to_vec(input)
        .map_err(|_| ControlError::bad_request("Invalid automation input"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(ControlError::bad_request(
            "Automation input exceeds the size limit",
        ));
    }
    Ok(Sha256::digest(bytes).into())
}

fn control_error(error: ProofError) -> ControlError {
    match error {
        ProofError::Denied | ProofError::Stale => ControlError::coded(
            "permission_denied",
            "A current controller grant and exact registration are required.",
        ),
        ProofError::InvalidId => ControlError::bad_request("Invalid automation identity"),
        _ => ControlError::coded(
            "automation_receipt_unavailable",
            "The owner could not verify the automation receipt.",
        ),
    }
}

#[cfg(test)]
mod tests;

//! Canonical messaging over the single generation-bound Codex owner.
use super::*;
use crate::delivery::native_broker::{
    log_opencode_dispatch_diagnostic, NativeBrokerError, NativeDeliveryAdmission,
    NativeSessionSpec, OpenCodeDispatchDiagnosticReason, OpenCodeDispatchDiagnosticStage,
    OpenCodeFollowup,
};
use wardian_core::agent_messaging::AgentMessageContext;
use wardian_core::conversation_lease::ConversationLeaseOwner;
use wardian_core::native_transport::{NativeDeliveryErrorCode, NativeDeliveryPhase};
mod completion;
use completion::{
    bind_codex_task, observe_codex_task, publish_completion, spawn_codex_task_completion,
    submit_codex_task,
};

pub(super) fn spawn_information(app: &AppHandle, recipient: &str) {
    // Controller replies stay in the canonical mailbox; controllers have no provider.
    if recipient.starts_with("controller:") {
        return;
    }
    let app = app.clone();
    let recipient = recipient.to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        if let Err(error) =
            super::dispatch_pending_wakeable_information(Some(&app), &state, &recipient).await
        {
            manager::log_debug(&format!("[WARDIAN] informational wake: {error}"));
        }
        if let Err(error) = push_pending_information(&state, &recipient).await {
            manager::log_debug(&format!("[WARDIAN] information delivery: {error}"));
        }
    });
}

pub(super) async fn settle(
    state: &AppState,
    claim: &store::TaskClaim,
    result: Result<&str, bool>,
) -> Result<(), ControlError> {
    match result {
        Ok(delivery_state) => {
            state
                .interactions
                .finish_agent_task(claim, delivery_state)
                .await
        }
        Err(false) => {
            state
                .interactions
                .release_agent_message_before_write(claim)
                .await
        }
        Err(true) => {
            state
                .interactions
                .finish_agent_task(claim, "uncertain")
                .await
        }
    }
    .map_err(control_error)
}

fn native_phase_settlement(
    phase: wardian_core::native_transport::NativeDeliveryPhase,
) -> Result<&'static str, bool> {
    use wardian_core::native_transport::NativeDeliveryPhase;

    match phase {
        NativeDeliveryPhase::FailedBeforeSubmit => Ok("failed_before_submit"),
        NativeDeliveryPhase::ProviderAccepted => Ok("provider_accepted"),
        NativeDeliveryPhase::TurnStarted => Ok("provider_visible"),
        NativeDeliveryPhase::Completed => Ok("provider_completed"),
        NativeDeliveryPhase::Queued => Err(false),
        NativeDeliveryPhase::Dispatching => Err(true),
        NativeDeliveryPhase::SubmittedUnconfirmed
        | NativeDeliveryPhase::Failed
        | NativeDeliveryPhase::CancelRequested
        | NativeDeliveryPhase::Cancelled
        | NativeDeliveryPhase::Expired
        | NativeDeliveryPhase::StaleGeneration
        | NativeDeliveryPhase::Withdrawn
        | NativeDeliveryPhase::Superseded => Err(true),
    }
}

fn native_phase_allows_followup(
    phase: wardian_core::native_transport::NativeDeliveryPhase,
) -> bool {
    matches!(
        phase,
        wardian_core::native_transport::NativeDeliveryPhase::Queued
    )
}

async fn settle_persisted_native_phase(
    state: &AppState,
    claim: &store::TaskClaim,
    phase: wardian_core::native_transport::NativeDeliveryPhase,
) -> Result<(), ControlError> {
    settle(state, claim, native_phase_settlement(phase)).await
}

async fn settle_attached_task(
    state: &AppState,
    claim: &store::TaskClaim,
    result: Result<&str, bool>,
    native_phase_guard: bool,
) -> Result<(), ControlError> {
    if native_phase_guard {
        if let Ok(record) = state.native_delivery.get(&claim.record.id) {
            if !native_phase_allows_followup(record.phase) {
                return settle_persisted_native_phase(state, claim, record.phase).await;
            }
        }
    }
    settle(state, claim, result).await
}

/// No owner creation: unsupported sessions keep information for the next managed turn.
pub(super) async fn push_pending_information(
    state: &AppState,
    recipient: &str,
) -> Result<(), ControlError> {
    let info = delivery_target_info(state, recipient).await?;
    if info.provider != "codex" {
        return Ok(());
    }
    let generation = state
        .interactions
        .current_provider_input_generation(recipient)
        .await
        .unwrap_or(0);
    if state
        .native_delivery
        .codex_binding(recipient, generation)
        .await
        .is_err()
    {
        return Ok(());
    }
    let highwater = store::with_db(|conn| store::information_highwater(conn, recipient))
        .map_err(control_error)?;
    loop {
        let ids = store::with_db(|conn| store::pending_information(conn, recipient, highwater))
            .map_err(control_error)?;
        if ids.is_empty() {
            return Ok(());
        }
        for id in ids {
            let Some(claim) = state
                .interactions
                .claim_agent_information(recipient, &id, generation)
                .await
                .map_err(control_error)?
            else {
                continue;
            };
            let context = prepare_claim_context(state, &claim).await?;
            let result = state
                .native_delivery
                .codex_push(recipient, generation, &id, &context)
                .await;
            settle(
                state,
                &claim,
                result
                    .as_ref()
                    .map(|receipt| receipt.delivery_state.as_str())
                    .map_err(|error| error.provider_boundary_crossed),
            )
            .await?;
            if let Err(error) = result {
                return Err(native_error(error, "native_push_unavailable"));
            }
        }
    }
}

/// Continue a canonical task reply through the recipient's existing native
/// owner. This path never binds a new task turn or observes another reply.
pub(super) async fn dispatch_attached_reply(
    state: &AppState,
    info: &DeliveryTargetInfo,
    claim: &store::TaskClaim,
    context: &str,
) -> Result<String, NativeBrokerError> {
    let recipient = info.uuid.as_str();
    let generation = claim.generation;
    match info.provider.as_str() {
        "codex" => state
            .native_delivery
            .codex_followup(recipient, generation, &claim.record.id, context)
            .await
            .map(|receipt| receipt.delivery_state),
        "pi" => state
            .native_delivery
            .pi_followup(recipient, generation, &claim.record.id, context, None)
            .await
            .map(|receipt| receipt.delivery_state),
        "opencode" => {
            let frame: AgentMessageContext = serde_json::from_str(context).map_err(|_| {
                native_broker_error(
                    NativeDeliveryErrorCode::UnsupportedOperation,
                    "OpenCode reply context was not canonical JSON",
                    false,
                )
            })?;
            let parent = claim.record.parent_interaction_id.clone();
            let admitted = state
                .native_delivery
                .admit(NativeDeliveryAdmission {
                    interaction_id: claim.record.id.clone(),
                    message_id: claim.record.id.clone(),
                    target_agent_id: recipient.to_owned(),
                    sender_agent_id: claim.record.sender_session_id.clone(),
                    provider: info.provider.clone(),
                    generation,
                    operation: wardian_core::native_transport::NativeMessageOperation::StartTurn,
                    caller_idempotency_key: Some(claim.record.id.clone()),
                    parent_interaction_id: parent,
                    deadline_at: None,
                    body: frame.body.clone(),
                })
                .await?;
            if admitted.phase != NativeDeliveryPhase::Queued {
                return Ok(match admitted.phase {
                    NativeDeliveryPhase::FailedBeforeSubmit => "failed_before_submit",
                    NativeDeliveryPhase::ProviderAccepted => "provider_accepted",
                    NativeDeliveryPhase::TurnStarted => "provider_visible",
                    NativeDeliveryPhase::Completed => "provider_completed",
                    NativeDeliveryPhase::Queued => unreachable!(),
                    NativeDeliveryPhase::Dispatching
                    | NativeDeliveryPhase::SubmittedUnconfirmed
                    | NativeDeliveryPhase::Failed
                    | NativeDeliveryPhase::CancelRequested
                    | NativeDeliveryPhase::Cancelled
                    | NativeDeliveryPhase::Expired
                    | NativeDeliveryPhase::StaleGeneration
                    | NativeDeliveryPhase::Withdrawn
                    | NativeDeliveryPhase::Superseded => "uncertain",
                }
                .to_owned());
            }
            state
                .native_delivery
                .opencode_http_followup(OpenCodeFollowup {
                    target_agent_id: recipient,
                    generation,
                    message_id: &claim.record.id,
                    context,
                    config: &info.config,
                    workspace: &info.cwd,
                    authority: None,
                })
                .await
        }
        _ => Err(native_broker_error(
            NativeDeliveryErrorCode::UnsupportedProvider,
            "No attached native continuation adapter exists for this provider",
            false,
        )),
    }
}

/// Deliver a newly admitted informational message through the same exact
/// provider continuation adapters while keeping its canonical Message kind.
pub(super) async fn dispatch_attached_information(
    state: &AppState,
    info: &DeliveryTargetInfo,
    claim: &store::TaskClaim,
    context: &str,
) -> Result<String, NativeBrokerError> {
    dispatch_attached_reply(state, info, claim, context).await
}

fn native_broker_error(
    code: NativeDeliveryErrorCode,
    message: &str,
    provider_boundary_crossed: bool,
) -> NativeBrokerError {
    NativeBrokerError {
        code,
        message: message.to_owned(),
        provider_boundary_crossed,
    }
}

pub(super) async fn interrupt(state: &AppState, target: &str) -> Result<Response, ControlError> {
    let recipient = resolve_exact(state, target).await?.id;
    let info = delivery_target_info(state, &recipient).await?;
    if info.provider != "codex" {
        return Err(ControlError::coded(
            "unsupported_interrupt",
            "This provider has no verified interrupt bridge.",
        ));
    }
    let generation = state
        .interactions
        .current_provider_input_generation(&recipient)
        .await
        .unwrap_or(0);
    let receipt = state
        .native_delivery
        .codex_interrupt(&recipient, generation)
        .await
        .map_err(|error| native_error(error, "unsupported_interrupt"))?;
    Ok(Response::InterruptAgent {
        target_agent_id: receipt.wardian_agent_id,
        generation: receipt.generation,
        delivery_state: receipt.delivery_state,
        interruption_confirmed: receipt.interruption_confirmed,
        provider_session_id: receipt.provider_session_id,
        provider_turn_id: receipt.provider_turn_id,
    })
}

pub(super) async fn dispatch_attached_task_with_request(
    app: Option<&AppHandle>,
    state: &AppState,
    info: &DeliveryTargetInfo,
    request_id: Option<&str>,
) -> Result<(), ControlError> {
    // Readiness publication may schedule this worker while still holding the
    // lifecycle gate. Report prolonged contention while preserving the queued
    // opportunity, then validate the target incarnation after acquisition.
    let lifecycle = super::lock_agent_lifecycle_for_task_dispatch(state, info, request_id).await;
    let current = delivery_target_info(state, &info.uuid).await?;
    if !same_delivery_target_incarnation(info, &current) {
        log_opencode_preclaim_stage(
            state,
            &current,
            request_id,
            OpenCodeDispatchDiagnosticReason::StaleIncarnation,
        )
        .await;
        return Ok(());
    }
    if current.provider != info.provider || current.config.is_off != info.config.is_off {
        return Ok(());
    }
    if active_conversation_lease_for_delivery(&current) {
        log_opencode_preclaim_stage(
            state,
            &current,
            request_id,
            OpenCodeDispatchDiagnosticReason::ConversationLease,
        )
        .await;
        return Ok(());
    }
    if current.config.is_off {
        log_opencode_preclaim_stage(
            state,
            &current,
            request_id,
            OpenCodeDispatchDiagnosticReason::AgentOff,
        )
        .await;
        return Ok(());
    }
    // A native binding can outlive its readiness observation. In particular,
    // a failed or busy provider must not claim another durable task.
    if !matches!(current.status.as_str(), "idle" | "off" | "processing") {
        log_opencode_preclaim_stage(
            state,
            &current,
            request_id,
            OpenCodeDispatchDiagnosticReason::ProviderNotReady,
        )
        .await;
        return Ok(());
    }
    let generation = state
        .interactions
        .current_provider_input_generation(&info.uuid)
        .await
        .unwrap_or(0);
    match info.provider.as_str() {
        "codex" => {
            if !codex_input_is_ready(state, &info.uuid, generation).await {
                log_opencode_preclaim_stage(
                    state,
                    &current,
                    request_id,
                    OpenCodeDispatchDiagnosticReason::ProviderNotReady,
                )
                .await;
                return Ok(());
            }
            if state
                .native_delivery
                .codex_binding(&info.uuid, generation)
                .await
                .is_err()
            {
                return Ok(());
            }
        }
        "pi" => {
            if state
                .native_delivery
                .pi_binding(&info.uuid, generation)
                .await
                .is_err()
            {
                return Ok(());
            }
        }
        "opencode" => {
            if let Err(error) = state
                .native_delivery
                .opencode_http_admission(&info.uuid, generation, &info.config, &info.cwd)
                .await
            {
                log_opencode_dispatch_diagnostic_for_request(
                    request_id,
                    generation,
                    OpenCodeDispatchDiagnosticStage::Preclaim,
                    opencode_admission_diagnostic_reason(&error.code),
                );
                return Ok(());
            }
            log_opencode_dispatch_diagnostic_for_request(
                request_id,
                generation,
                OpenCodeDispatchDiagnosticStage::Preclaim,
                OpenCodeDispatchDiagnosticReason::NativeAdmissionReady,
            );
        }
        _ => return Ok(()),
    }
    if info.provider == "codex" {
        if let Err(error) = push_pending_information(state, &info.uuid).await {
            manager::log_debug(&format!("[WARDIAN] pre-task information delivery: {error}"));
        }
    }
    let Some(claim) = state
        .interactions
        .claim_agent_task_for_route(&info.uuid, generation, current.status == "idle")
        .await
        .map_err(control_error)?
    else {
        if info.provider == "opencode" {
            log_opencode_dispatch_diagnostic_for_request(
                request_id,
                generation,
                OpenCodeDispatchDiagnosticStage::Preclaim,
                OpenCodeDispatchDiagnosticReason::NoClaim,
            );
        }
        return Ok(());
    };
    if info.provider == "opencode" {
        log_opencode_dispatch_diagnostic(
            &claim.record.id,
            generation,
            OpenCodeDispatchDiagnosticStage::PostclaimPreNativeAdmission,
            OpenCodeDispatchDiagnosticReason::ClaimAcquired,
        );
    }
    let (context, information_claims) = prepare_claim_context_with_information(
        state,
        &claim,
        &info.uuid,
        generation,
        &info.provider,
    )
    .await?;
    let authority = state
        .interactions
        .automation_task_fence(&claim)
        .await
        .map_err(control_error)?
        .map(|fence| {
            crate::delivery::admission::ProviderWriteAuthority::Automation(fence.detached())
        });
    drop(lifecycle);
    // The actor revalidates this generation before writing. No lifecycle lock
    // is held while waiting for native protocol acknowledgement.
    let result = match info.provider.as_str() {
        "codex" => match state
            .native_delivery
            .codex_completion_client(&info.uuid, generation)
            .await
        {
            Ok(client) => {
                let attempted = client.observations().borrow().activity();
                match submit_codex_task(&state.interactions, &client, &claim, &context)
                    .await
                    .map_err(crate::delivery::native_broker::codex_shared_error)
                {
                    Ok(receipt) => {
                        let binding = bind_codex_task(state, &claim, &receipt).await?;
                        spawn_codex_task_completion(
                            app.cloned(),
                            Arc::clone(&state.interactions),
                            client,
                            binding,
                        );
                        return Ok(());
                    }
                    Err(error) => {
                        if settle_codex_deferral(state, &claim, &client, &attempted, &error).await?
                        {
                            if let Some(app) = app {
                                spawn_pending_tasks(app, &info.uuid);
                            }
                        }
                        return Err(native_error(error, "native_followup_unavailable"));
                    }
                }
            }
            Err(error) => Err(error),
        },
        "pi" => state
            .native_delivery
            .pi_followup(
                &info.uuid,
                generation,
                &claim.record.id,
                &context,
                authority.as_ref(),
            )
            .await
            .map(|receipt| receipt.delivery_state),
        "opencode" => {
            let body = match &claim.record.body_ref {
                wardian_core::control::InteractionBodyRef::Inline { body } => body.clone(),
                wardian_core::control::InteractionBodyRef::File { .. } => {
                    unreachable!("claim context preparation rejects file-backed task bodies")
                }
            };
            if info.provider == "opencode" {
                log_opencode_dispatch_diagnostic(
                    &claim.record.id,
                    generation,
                    OpenCodeDispatchDiagnosticStage::PostclaimPreNativeAdmission,
                    OpenCodeDispatchDiagnosticReason::NativeAdmit,
                );
            }
            let admitted = state
                .native_delivery
                .admit(NativeDeliveryAdmission {
                    interaction_id: claim.record.id.clone(),
                    message_id: claim.record.id.clone(),
                    target_agent_id: info.uuid.clone(),
                    sender_agent_id: claim.record.sender_session_id.clone(),
                    provider: info.provider.clone(),
                    generation,
                    operation: wardian_core::native_transport::NativeMessageOperation::StartTurn,
                    caller_idempotency_key: Some(claim.record.id.clone()),
                    parent_interaction_id: claim.record.parent_interaction_id.clone(),
                    deadline_at: None,
                    body,
                })
                .await;
            match admitted {
                Ok(record) if !native_phase_allows_followup(record.phase) => {
                    log_opencode_dispatch_diagnostic(
                        &claim.record.id,
                        generation,
                        OpenCodeDispatchDiagnosticStage::NativeAdmission,
                        OpenCodeDispatchDiagnosticReason::NativeRecordTerminal,
                    );
                    let information = settle_information_claims(
                        state,
                        information_claims,
                        native_phase_settlement(record.phase),
                    )
                    .await;
                    let delivery = settle_persisted_native_phase(state, &claim, record.phase).await;
                    delivery.and(information)?;
                    return Ok(());
                }
                Ok(_) => {
                    log_opencode_dispatch_diagnostic(
                        &claim.record.id,
                        generation,
                        OpenCodeDispatchDiagnosticStage::NativeAdmission,
                        OpenCodeDispatchDiagnosticReason::NativeRecordQueued,
                    );
                    state
                        .native_delivery
                        .opencode_http_followup(OpenCodeFollowup {
                            target_agent_id: &info.uuid,
                            generation,
                            message_id: &claim.record.id,
                            context: &context,
                            config: &info.config,
                            workspace: &info.cwd,
                            authority: authority.as_ref(),
                        })
                        .await
                }
                Err(error) => {
                    log_opencode_dispatch_diagnostic(
                        &claim.record.id,
                        generation,
                        OpenCodeDispatchDiagnosticStage::NativeAdmission,
                        OpenCodeDispatchDiagnosticReason::NativeRecordRejected,
                    );
                    Err(error)
                }
            }
        }
        _ => return Ok(()),
    };
    let delivery = settle_attached_task(
        state,
        &claim,
        result
            .as_ref()
            .map(String::as_str)
            .map_err(|error| error.provider_boundary_crossed),
        info.provider == "opencode",
    )
    .await;
    let information = settle_information_claims(
        state,
        information_claims,
        result
            .as_ref()
            .map(String::as_str)
            .map_err(|error| error.provider_boundary_crossed),
    )
    .await;
    delivery.and(information)?;
    result
        .map(|_| ())
        .map_err(|error| native_error(error, "native_followup_unavailable"))
}

async fn settle_codex_deferral(
    state: &AppState,
    claim: &store::TaskClaim,
    client: &crate::delivery::codex_shared::CodexSharedClient,
    attempted: &crate::delivery::codex_shared::CodexTurnActivity,
    error: &NativeBrokerError,
) -> Result<bool, ControlError> {
    settle(state, claim, Err(error.provider_boundary_crossed)).await?;
    // An idle callback may have found no pending task while this claim was
    // dispatching. Read after release commits so that consumed opportunity is
    // restored; an activity change after this read sees the task already pending.
    Ok(error.code == NativeDeliveryErrorCode::FailedBeforeSubmit
        && !error.provider_boundary_crossed
        && fresh_codex_activity(attempted, &client.observations().borrow().activity()))
}

fn fresh_codex_activity(
    attempted: &crate::delivery::codex_shared::CodexTurnActivity,
    current: &crate::delivery::codex_shared::CodexTurnActivity,
) -> bool {
    use crate::delivery::codex_shared::CodexTurnActivity;
    match current {
        CodexTurnActivity::Idle(_) | CodexTurnActivity::IdleWithoutTurn => true,
        CodexTurnActivity::Processing(id) => !id.is_empty() && current != attempted,
        _ => false,
    }
}

async fn log_opencode_preclaim_stage(
    state: &AppState,
    info: &DeliveryTargetInfo,
    request_id: Option<&str>,
    reason: OpenCodeDispatchDiagnosticReason,
) {
    let Some(request_id) = request_id.filter(|_| info.provider == "opencode") else {
        return;
    };
    let generation = state
        .interactions
        .current_provider_input_generation(&info.uuid)
        .await
        .unwrap_or(0);
    log_opencode_dispatch_diagnostic(
        request_id,
        generation,
        OpenCodeDispatchDiagnosticStage::Preclaim,
        reason,
    );
}

fn log_opencode_dispatch_diagnostic_for_request(
    request_id: Option<&str>,
    generation: u64,
    stage: OpenCodeDispatchDiagnosticStage,
    reason: OpenCodeDispatchDiagnosticReason,
) {
    if let Some(request_id) = request_id {
        log_opencode_dispatch_diagnostic(request_id, generation, stage, reason);
    }
}

fn opencode_admission_diagnostic_reason(
    code: &NativeDeliveryErrorCode,
) -> OpenCodeDispatchDiagnosticReason {
    match code {
        NativeDeliveryErrorCode::StaleGeneration => {
            OpenCodeDispatchDiagnosticReason::NativeAdmissionStaleGeneration
        }
        NativeDeliveryErrorCode::CapabilityUnavailable => {
            OpenCodeDispatchDiagnosticReason::NativeAdmissionCapabilityUnavailable
        }
        _ => OpenCodeDispatchDiagnosticReason::NativeAdmissionRejected,
    }
}

pub(super) async fn selected_native_owner_for_dispatch(
    state: &AppState,
    info: &DeliveryTargetInfo,
) -> bool {
    if info.config.is_off {
        return false;
    }
    let generation = state
        .interactions
        .current_provider_input_generation(&info.uuid)
        .await
        .unwrap_or(0);
    match info.provider.as_str() {
        "codex" => {
            if !codex_input_is_ready(state, &info.uuid, generation).await {
                return false;
            }
            state
                .native_delivery
                .codex_owner_selected(&info.uuid, generation)
                .await
        }
        "pi" => {
            state
                .native_delivery
                .pi_bridge_prepared(&info.uuid, generation)
                .await
        }
        "opencode" => opencode_native_owner_eligibility(
            state
                .native_delivery
                .opencode_http_eligibility(&info.uuid, generation)
                .await,
        ),
        _ => false,
    }
}

pub(super) async fn codex_input_is_ready(
    state: &AppState,
    session_id: &str,
    generation: u64,
) -> bool {
    let attachment_ready = state
        .agents
        .lock()
        .await
        .get(session_id)
        .is_some_and(crate::manager::codex_onboarding::codex_attachment_is_ready);
    if !attachment_ready {
        return false;
    }
    state
        .interactions
        .provider_input_state(session_id)
        .await
        .is_some_and(|input| {
            input.generation == generation
                && input.state == wardian_core::control::ProviderInputReadiness::Ready
        })
}

pub(super) fn opencode_native_owner_eligibility(
    eligibility: crate::delivery::native_broker::OpenCodeHttpEligibility,
) -> bool {
    !matches!(
        eligibility,
        crate::delivery::native_broker::OpenCodeHttpEligibility::Unsupported
    )
}

fn native_error(error: NativeBrokerError, prewrite_code: &'static str) -> ControlError {
    ControlError::coded(
        if error.provider_boundary_crossed {
            "submitted_unconfirmed"
        } else {
            prewrite_code
        },
        error.message,
    )
}

fn heartbeat(owner: &ConversationLeaseOwner) -> Result<(), ControlError> {
    let now = chrono::Utc::now();
    let renewed = wardian_core::conversation_lease::renew_lease_owner_persisted(
        owner,
        &now.to_rfc3339(),
        &(now + chrono::Duration::minutes(20)).to_rfc3339(),
    )
    .map_err(ControlError::request_failed)?;
    if renewed {
        Ok(())
    } else {
        Err(ControlError::coded(
            "lease_lost",
            "Background conversation acquisition is no longer current.",
        ))
    }
}

/// Explicit task acquisition only. Information cannot reach this function.
/// A second background task stays pending until this owner has exited and its
/// lease is released; it never joins an owner scheduled for first-turn shutdown.
pub(super) async fn dispatch_background(
    app: Option<&AppHandle>,
    state: &AppState,
    info: &DeliveryTargetInfo,
    task: store::TaskClaim,
    registered: crate::delivery::registered_process::RegisteredProcessStart,
    local: Arc<crate::delivery::native_broker::CodexBackgroundStart>,
    deadline: tokio::time::Instant,
) -> Result<(), ControlError> {
    let context = prepare_claim_context(state, &task).await?;
    let owner = registered
        .coupled_lease_owner()
        .expect("coupled registered start")
        .clone();
    let mut cleanup = crate::delivery::registered_process::CodexDispatchCleanup::new(
        state.native_delivery.clone(),
        info.uuid.clone(),
        task.generation,
        registered.ownership.clone(),
    );
    let spec = NativeSessionSpec {
        target_agent_id: info.uuid.clone(),
        provider: info.provider.clone(),
        generation: task.generation,
        workspace: info.cwd.clone(),
        config: info.config.clone(),
    };
    let lease_lost = std::sync::atomic::AtomicBool::new(false);
    let mut turn_owned = false;
    let result = {
        let run = async {
            state
                .native_delivery
                .prepare_codex_background(
                    spec.clone(),
                    &owner,
                    state,
                    crate::delivery::native_broker::CodexBackgroundPreparation {
                        deadline,
                        delivery_id: None,
                        local: local.clone(),
                        registered: registered.clone(),
                    },
                )
                .await?;
            if lease_lost.load(std::sync::atomic::Ordering::Acquire) {
                return Err(crate::delivery::codex_shared::CodexSharedError {
                    code: "lease_lost".into(),
                    message: "Background lease was lost during owner preparation.".into(),
                    provider_boundary_crossed: false,
                });
            }
            state
                .interactions
                .validate_agent_message_claim(&task)
                .await
                .map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                    code: error.code,
                    message: error.message,
                    provider_boundary_crossed: false,
                })?;
            // The owner is ready now. Drain a finite snapshot using only bounded
            // reference pages and one canonical body at a time. Each information
            // claim is settled independently before advancing; no payload vector.
            push_pending_information(state, &info.uuid)
                .await
                .map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                    code: "startup_information_failed".into(),
                    message: error.message,
                    // This task has not been submitted. Any information failure
                    // was already settled against its own separate claim.
                    provider_boundary_crossed: false,
                })?;
            state
                .interactions
                .validate_agent_message_claim(&task)
                .await
                .map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                    code: error.code,
                    message: error.message,
                    provider_boundary_crossed: false,
                })?;
            if lease_lost.load(std::sync::atomic::Ordering::Acquire) {
                return Err(crate::delivery::codex_shared::CodexSharedError {
                    code: "lease_lost".into(),
                    message: "Background lease was lost before task admission.".into(),
                    provider_boundary_crossed: false,
                });
            }
            if local.is_cancelled() {
                return Err(
                    crate::delivery::codex_shared::CodexSharedError::unsupported(
                        "Codex task startup was stopped",
                    ),
                );
            }
            let client = state
                .native_delivery
                .codex_completion_client(&info.uuid, task.generation)
                .await
                .map_err(background_native_error)?;
            heartbeat(&owner).map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                code: "lease_lost".into(),
                message: error.to_string(),
                provider_boundary_crossed: false,
            })?;
            let mut receipt =
                submit_codex_task(&state.interactions, &client, &task, &context).await?;
            turn_owned = true;
            let binding = bind_codex_task(state, &task, &receipt)
                .await
                .map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                    code: "task_binding_failed".into(),
                    message: error.to_string(),
                    provider_boundary_crossed: true,
                })?;
            if let Err(error) = registered.ownership.record_provider_acceptance() {
                if let Err(settlement) = state
                    .interactions
                    .mark_agent_task_turn_uncertain(&binding)
                    .await
                {
                    if settlement.code == "storage_error" {
                        let interactions = state.interactions.clone();
                        // Transfer only the exact metadata repair. Closing the
                        // provider continues independently of the journal.
                        tokio::spawn(async move {
                            let mut delay = Duration::from_millis(250);
                            loop {
                                tokio::time::sleep(delay).await;
                                match interactions.mark_agent_task_turn_uncertain(&binding).await {
                                    Err(error) if error.code == "storage_error" => {
                                        delay = delay.saturating_mul(2).min(Duration::from_secs(5));
                                    }
                                    _ => return,
                                }
                            }
                        });
                    }
                    return Err(crate::delivery::codex_shared::CodexSharedError::uncertain(
                        format!(
                            "{error}. Exact task observation could not be settled: {settlement}"
                        ),
                    ));
                }
                return Err(crate::delivery::codex_shared::CodexSharedError::uncertain(
                    error.to_string(),
                ));
            }
            let (reply, answer) = observe_codex_task(
                &state.interactions,
                &client,
                &binding,
                bounded_headless_delivery_timeout(None),
            )
            .await
            .map_err(|error| crate::delivery::codex_shared::CodexSharedError {
                code: "task_completion_unconfirmed".into(),
                message: error.to_string(),
                provider_boundary_crossed: true,
            })?;
            if let Some(reply) = &reply {
                publish_completion(app, reply);
            }
            receipt.delivery_state = "provider_completed".into();
            Ok((receipt, answer))
        };
        tokio::pin!(run);
        let mut renew = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                result = &mut run => break result,
                _ = renew.tick() => {
                    if let Err(error) = heartbeat(&owner) {
                        manager::log_debug(&format!("[WARDIAN] background lease: {error}"));
                        lease_lost.store(true, std::sync::atomic::Ordering::Release);
                        // Disposal signals even a not-yet-ready startup and
                        // joins its owned child before releasing the lease.
                        let _ = state.native_delivery.dispose_codex_generation(&info.uuid, task.generation).await;
                    }
                }
            }
        }
    };
    // Orchestration has ended before cleanup. Keep the acquisition renewed until
    // exact owner exit joins; a lease failure never abandons a startup child.
    loop {
        match state
            .native_delivery
            .dispose_codex_generation(&info.uuid, task.generation)
            .await
        {
            Ok(()) => break,
            Err(error) => {
                manager::log_debug(&format!("[WARDIAN] owner cleanup pending: {error}"));
                let _ = heartbeat(&owner);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
    cleanup.joined();
    let publication = if turn_owned {
        // Binding and terminal publication own this claim now. Cleanup cannot
        // settle it a second time or reinterpret an observation failure.
        Ok(())
    } else if result
        .as_ref()
        .is_err_and(|error| !error.provider_boundary_crossed)
    {
        match state.interactions.fail_agent_startup(&task).await {
            Ok(replied) => {
                if let Some(app) = app {
                    super::spawn_reply_continuation(
                        app,
                        &replied.record.target_session_ids[0],
                        &replied.record.id,
                    );
                }
                Ok(())
            }
            Err(error) => Err(control_error(error)),
        }
    } else {
        settle(
            state,
            &task,
            result
                .as_ref()
                .map(|(receipt, _)| receipt.delivery_state.as_str())
                .map_err(|error| error.provider_boundary_crossed),
        )
        .await
    };
    if let Ok((_, answer)) = &result {
        record_headless_message_response(state, info, &task.record.id, answer).await;
    }
    registered.ownership.finish_publication();
    drop(registered);
    record_headless_status_observation(app, state, info).await;
    publication?;
    result.map(|_| ()).map_err(|error| {
        ControlError::coded(
            if error.provider_boundary_crossed {
                "submitted_unconfirmed"
            } else {
                "native_followup_unavailable"
            },
            error.message,
        )
    })
}

fn background_native_error(
    error: NativeBrokerError,
) -> crate::delivery::codex_shared::CodexSharedError {
    crate::delivery::codex_shared::CodexSharedError {
        code: "native_followup_unavailable".into(),
        message: error.message,
        provider_boundary_crossed: error.provider_boundary_crossed,
    }
}

#[cfg(test)]
mod tests {
    use super::{opencode_admission_diagnostic_reason, OpenCodeDispatchDiagnosticReason};
    use wardian_core::native_transport::NativeDeliveryErrorCode;

    #[test]
    fn rejected_task_requires_a_fresh_usable_activity_boundary() {
        use crate::delivery::codex_shared::CodexTurnActivity as Activity;
        let attempted = Activity::Processing("old".into());
        for current in [
            Activity::IdleWithoutTurn,
            Activity::Idle("old".into()),
            Activity::Processing("new".into()),
        ] {
            assert!(super::fresh_codex_activity(&attempted, &current));
        }
        for current in [
            attempted.clone(),
            Activity::ProcessingWithoutTurn,
            Activity::Pending,
            Activity::Closed,
            Activity::Processing(String::new()),
        ] {
            assert!(!super::fresh_codex_activity(&attempted, &current));
        }
    }

    #[test]
    fn opencode_admission_codes_map_to_bounded_diagnostic_reasons() {
        assert_eq!(
            opencode_admission_diagnostic_reason(&NativeDeliveryErrorCode::StaleGeneration),
            OpenCodeDispatchDiagnosticReason::NativeAdmissionStaleGeneration
        );
        assert_eq!(
            opencode_admission_diagnostic_reason(&NativeDeliveryErrorCode::CapabilityUnavailable),
            OpenCodeDispatchDiagnosticReason::NativeAdmissionCapabilityUnavailable
        );
        assert_eq!(
            opencode_admission_diagnostic_reason(&NativeDeliveryErrorCode::TransportUnavailable),
            OpenCodeDispatchDiagnosticReason::NativeAdmissionRejected
        );
    }
}

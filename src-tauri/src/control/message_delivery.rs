//! Delivery routing with stable remote-client intent and authority fences.

use super::*;
use crate::delivery::admission::AgentAdmission;
use wardian_core::native_transport::{NativeDeliveryErrorCode, NativeDeliveryPhase};

#[derive(Default)]
pub(super) struct DeliveryContext {
    pub(super) client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    pub(super) chat_composer: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn deliver_native_message(
    state: &AppState,
    info: &DeliveryTargetInfo,
    interaction_id: &str,
    message: &str,
    input_mode: MessageInputMode,
    queue_policy: QueuePolicy,
    origin: Option<&MessageOrigin>,
    orchestration: Option<&wardian_core::control::OrchestrationDeliveryOptions>,
    parent_interaction_id: Option<&str>,
    client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
) -> Result<DeliveryDetail, crate::delivery::native_broker::NativeBrokerError> {
    let latest_binding = wardian_core::db::latest_native_session_binding(&info.uuid)
        .map_err(|error| crate::delivery::native_broker::NativeBrokerError {
            code: wardian_core::native_transport::NativeDeliveryErrorCode::TransportUnavailable,
            message: format!("failed to read native session binding: {error}"),
            provider_boundary_crossed: false,
        })?
        .filter(|binding| binding.provider == info.provider);
    let current_generation = state
        .interactions
        .current_provider_input_generation(&info.uuid)
        .await;
    let generation = match latest_binding.as_ref() {
        Some(binding)
            if current_generation.is_none() || current_generation == Some(binding.generation) =>
        {
            binding.generation
        }
        _ => {
            state
                .interactions
                .start_provider_input_generation(&info.uuid, ProviderInputReadiness::Booting, None)
                .await
                .generation
        }
    };
    if let Some(expected) = orchestration.and_then(|options| options.expected_generation) {
        if expected != generation {
            return Err(crate::delivery::native_broker::NativeBrokerError {
                code: wardian_core::native_transport::NativeDeliveryErrorCode::StaleGeneration,
                message: format!(
                    "expected generation {expected}, but target {} is generation {generation}",
                    info.uuid
                ),
                provider_boundary_crossed: false,
            });
        }
    }
    let sender_agent_id =
        origin.map(|MessageOrigin::WardianAgent { session_id, .. }| session_id.clone());
    let options = orchestration.cloned().unwrap_or_default();
    let record = state
        .native_delivery
        .admit(crate::delivery::native_broker::NativeDeliveryAdmission {
            interaction_id: interaction_id.to_string(),
            message_id: interaction_id.to_string(),
            target_agent_id: info.uuid.clone(),
            sender_agent_id,
            provider: info.provider.clone(),
            generation,
            operation: options.operation,
            caller_idempotency_key: options.idempotency_key,
            parent_interaction_id: parent_interaction_id.map(str::to_string),
            deadline_at: options.deadline_at,
            body: message.to_string(),
        })
        .await?;
    let receipt = state
        .native_delivery
        .dispatch_with_client_authority(
            crate::delivery::native_broker::NativeSessionSpec {
                target_agent_id: info.uuid.clone(),
                provider: info.provider.clone(),
                generation,
                workspace: info.cwd.clone(),
                config: info.config.clone(),
            },
            record,
            client_send_authority,
        )
        .await?;
    let (delivery_state, delivery_phase, observed_state) = match receipt.record.phase {
        NativeDeliveryPhase::ProviderAccepted => (
            "provider_accepted",
            "provider_accepted",
            "protocol_acknowledged",
        ),
        NativeDeliveryPhase::TurnStarted => ("provider_accepted", "turn_started", "turn_started"),
        NativeDeliveryPhase::Completed => (
            "provider_applied",
            "completed",
            "matching_provider_completion",
        ),
        phase => {
            return Err(crate::delivery::native_broker::NativeBrokerError {
                code: wardian_core::native_transport::NativeDeliveryErrorCode::TransportUnavailable,
                message: format!(
                    "Native delivery returned no positive provider receipt: {phase:?}"
                ),
                provider_boundary_crossed: phase != NativeDeliveryPhase::FailedBeforeSubmit,
            })
        }
    };
    let detail = DeliveryDetail {
        uuid: info.uuid.clone(),
        name: info.name.clone(),
        provider: info.provider.clone(),
        runtime_state: "native_provider_session".to_string(),
        delivery_state: delivery_state.to_string(),
        input_mode,
        queue_policy,
        message_id: Some(receipt.record.envelope.interaction_id.clone()),
        delivery_phase: Some(delivery_phase.to_string()),
        observed_state: Some(observed_state.to_string()),
        reason: Some(format!(
            "provider delivery evidence via {}",
            receipt.capabilities.transport
        )),
        profile: Some(receipt.capabilities.provider.clone()),
        error: None,
    };
    state
        .interactions
        .record_delivery_attempt_durable(
            &receipt.record.envelope.interaction_id,
            &info.uuid,
            DeliveryTransportKind::NativeProvider,
            generation,
            &detail.runtime_state,
            &detail.delivery_state,
            detail.delivery_phase.clone(),
            detail.observed_state.clone(),
            detail.reason.clone(),
            None,
        )
        .await
        .map_err(
            |message| crate::delivery::native_broker::NativeBrokerError {
                code: wardian_core::native_transport::NativeDeliveryErrorCode::TransportUnavailable,
                message,
                provider_boundary_crossed: true,
            },
        )?;
    let _ = state
        .interactions
        .update_message_status_durable(
            &receipt.record.envelope.interaction_id,
            InteractionStatus::Delivered,
        )
        .await;
    Ok(detail)
}

pub(super) fn native_delivery_failure_detail(
    info: &DeliveryTargetInfo,
    interaction_id: &str,
    input_mode: MessageInputMode,
    queue_policy: QueuePolicy,
    failure: &crate::delivery::native_broker::NativeBrokerError,
) -> DeliveryDetail {
    DeliveryDetail {
        uuid: info.uuid.clone(),
        name: info.name.clone(),
        provider: info.provider.clone(),
        runtime_state: "native_provider_session".to_string(),
        delivery_state: if failure.provider_boundary_crossed {
            "submitted_unconfirmed".to_string()
        } else {
            "failed".to_string()
        },
        input_mode,
        queue_policy,
        message_id: Some(interaction_id.to_string()),
        delivery_phase: Some(if failure.provider_boundary_crossed {
            "submitted_unconfirmed".to_string()
        } else {
            "failed_before_submit".to_string()
        }),
        observed_state: None,
        reason: Some(if failure.provider_boundary_crossed {
            "provider boundary may have been crossed; automatic retry and fallback are disabled"
                .to_string()
        } else {
            "native transport failed before provider submission".to_string()
        }),
        profile: Some(info.provider.clone()),
        error: Some(DeliveryErrorDetail {
            code: crate::remote::client_messages::authority_failure_code_in_message(
                &failure.message,
            )
            .map(|code| code.to_string())
            .unwrap_or_else(|| {
                serde_json::to_value(&failure.code)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "native_delivery_failed".to_string())
            }),
            message: failure.message.clone(),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn deliver_message_to_target_with_delivery_options(
    app: Option<&AppHandle>,
    state: &AppState,
    target: &str,
    message: &str,
    thread: Option<&str>,
    input_mode: MessageInputMode,
    queue_policy: QueuePolicy,
    approval_action: Option<&ApprovalAction>,
    origin: Option<&MessageOrigin>,
    scope_all: bool,
    headless_timeout: Duration,
    orchestration: Option<&wardian_core::control::OrchestrationDeliveryOptions>,
    parent_interaction_id: Option<&str>,
    stable_interaction_id: Option<&str>,
    context: DeliveryContext,
) -> Result<Vec<DeliveryDetail>, ControlError> {
    let DeliveryContext {
        client_send_authority,
        chat_composer,
    } = context;
    validate_send_message_options(target, thread, input_mode)?;
    let sender_session_id = origin
        .as_ref()
        .map(|MessageOrigin::WardianAgent { session_id, .. }| session_id.as_str());
    let session_ids =
        resolve_send_targets_scoped(state, target, sender_session_id, scope_all).await;
    if session_ids.is_empty() {
        return Err(ControlError::not_found(format!(
            "no agents matched target: {target}"
        )));
    }

    let target_infos = delivery_target_infos(state, &session_ids).await?;
    let mut delivered = 0usize;
    let mut retry_safe = true;
    let mut failures = Vec::new();
    let mut delivery = Vec::with_capacity(session_ids.len());
    for initial_info in target_infos {
        let target_lifecycle_guard = match state.try_lock_agent_lifecycle(&initial_info.uuid).await
        {
            Some(guard) => guard,
            None => state.lock_agent_lifecycle(&initial_info.uuid).await,
        };
        let info = match delivery_target_info(state, &initial_info.uuid).await {
            Ok(info) => info,
            Err(error) => {
                failures.push(format!("{}: {}", initial_info.uuid, error.message));
                delivery.push(rejected_delivery_detail(
                    initial_info,
                    "target_replaced",
                    input_mode,
                    queue_policy,
                ));
                continue;
            }
        };
        if !same_delivery_target_incarnation(&initial_info, &info) {
            failures.push(format!("{}: target_replaced", initial_info.uuid));
            delivery.push(rejected_delivery_detail(
                initial_info,
                "target_replaced",
                input_mode,
                queue_policy,
            ));
            continue;
        }
        let outbound_message = message_with_origin(
            state,
            message,
            input_mode,
            origin,
            info.status == "action_required",
        )
        .await;
        let sender_session_id =
            origin.map(|MessageOrigin::WardianAgent { session_id, .. }| session_id.clone());
        let input_blocked = info.status == "idle"
            && !provider_idle_status_allows_live_delivery(&info, queue_policy)
            && provider_input_has_known_not_ready_state(state, &info.uuid).await;
        let admission = delivery_target_admission(&info, input_blocked);
        let mut route = decide_delivery_route(admission, input_mode, queue_policy, approval_action);
        if admission == AgentAdmission::NotReady
            && input_blocked
            && input_mode != MessageInputMode::ApprovalAction
            && queue_policy == QueuePolicy::QueueIfBusy
        {
            route = DeliveryRoute::Reject {
                failure: "provider_input_not_ready",
            };
        }
        if route == DeliveryRoute::Live
            && should_route_native_without_live_surface(
                &info.provider,
                input_mode,
                queue_policy,
                state
                    .terminal_sessions
                    .broker_state(&info.uuid)
                    .await
                    .is_ok(),
            )
        {
            route = DeliveryRoute::Native;
        }
        let existing_native = if input_mode == MessageInputMode::Message
            && crate::delivery::native_session::NativeProviderProtocol::for_provider(&info.provider)
                .is_some()
        {
            orchestration
                .and_then(|options| options.idempotency_key.as_deref())
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(|key| {
                    wardian_core::db::native_delivery_by_idempotency(
                        sender_session_id.as_deref(),
                        &info.uuid,
                        orchestration
                            .map(|options| options.operation)
                            .unwrap_or_default(),
                        key,
                    )
                    .map_err(|error| ControlError::request_failed(error.to_string()))
                })
                .transpose()?
                .flatten()
        } else {
            None
        };
        if existing_native.as_ref().is_some_and(|record| {
            record.provider != info.provider
                || record.envelope.body != outbound_message
                || record.envelope.parent_interaction_id.as_deref() != parent_interaction_id
                || record.envelope.deadline_at.as_deref()
                    != orchestration.and_then(|options| options.deadline_at.as_deref())
                || orchestration
                    .and_then(|options| options.expected_generation)
                    .is_some_and(|generation| generation != record.envelope.generation)
        }) {
            failures.push(format!("{}: idempotency_conflict", info.uuid));
            retry_safe = false;
            delivery.push(rejected_delivery_detail(
                info,
                "idempotency_conflict",
                input_mode,
                queue_policy,
            ));
            continue;
        }
        let interaction_id = if let Some(record) = existing_native.as_ref() {
            record.envelope.interaction_id.clone()
        } else if let Some(interaction_id) = stable_interaction_id {
            state
                .interactions
                .create_message_durable_with_id(
                    interaction_id.to_string(),
                    sender_session_id,
                    vec![info.uuid.clone()],
                    InteractionBodyRef::Inline {
                        body: outbound_message.clone(),
                    },
                )
                .await
                .map_err(ControlError::request_failed)?
                .id
        } else {
            state
                .interactions
                .create_message_durable(
                    sender_session_id,
                    vec![info.uuid.clone()],
                    InteractionBodyRef::Inline {
                        body: outbound_message.clone(),
                    },
                )
                .await
                .map_err(ControlError::request_failed)?
                .id
        };
        if let Some(app) = app {
            let _ = app.emit("pair-activity-changed", ());
        }
        if existing_native.is_some() || stable_interaction_id.is_some() {
            let prior =
                wardian_core::db::prior_headless_process_attempt(&interaction_id, &info.uuid)
                    .map_err(|error| ControlError::request_failed(error.to_string()))?;
            if let Some(attempt) = prior {
                let state = match attempt.delivery_state.as_str() {
                    "provider_applied" | "failed" | "cancelled" => attempt.delivery_state.clone(),
                    _ => "submitted_unconfirmed".into(),
                };
                if state == "provider_applied" {
                    delivered += 1;
                } else {
                    retry_safe = false;
                    failures.push(format!(
                        "{}: earlier headless submission retained",
                        info.uuid
                    ));
                }
                delivery.push(DeliveryDetail {
                    uuid: info.uuid,
                    name: info.name,
                    provider: info.provider.clone(),
                    runtime_state: attempt.runtime_state,
                    delivery_state: state,
                    input_mode,
                    queue_policy,
                    message_id: Some(interaction_id),
                    delivery_phase: attempt.delivery_phase,
                    observed_state: attempt.observed_state,
                    reason: Some("Earlier headless process receipt retained".into()),
                    profile: Some(
                        crate::utils::delivery_profile::delivery_profile(&info.provider).provider,
                    ),
                    error: attempt.error,
                });
                continue;
            }
        }
        if existing_native.is_some() && route == DeliveryRoute::Live {
            // The canonical key already names a native attempt. Switching to
            // the surface would create a second provider submission under it.
            failures.push(format!("{}: prior_native_delivery", info.uuid));
            retry_safe = false;
            let mut detail =
                rejected_delivery_detail(info, "prior_native_delivery", input_mode, queue_policy);
            detail.message_id = Some(interaction_id);
            delivery.push(detail);
            continue;
        }
        match route {
            DeliveryRoute::Reject { failure } => {
                failures.push(format!("{}: {failure}", info.uuid));
                let mut detail = rejected_delivery_detail(info, failure, input_mode, queue_policy);
                detail.message_id = Some(interaction_id.clone());
                persist_interaction_delivery_attempt(
                    state,
                    &interaction_id,
                    &detail.uuid,
                    DeliveryTransportKind::LocalControl,
                    &detail,
                )
                .await;
                record_delivery_attempt(state, &detail).await;
                delivery.push(detail);
            }
            DeliveryRoute::Live => {
                let target_uuid = info.uuid.clone();
                let request = crate::delivery::LiveSurfacePromptRequest {
                    session_id: target_uuid.clone(),
                    prompt: outbound_message,
                    interaction_id: Some(interaction_id.clone()),
                    input_mode,
                    queue_policy,
                    approval_action: approval_action.cloned(),
                    chat_composer: chat_composer && info.status != "action_required",
                    origin: origin.cloned(),
                    write_fence: None,
                    runtime_state: "live_pty_available",
                    mark_prompt_started: true,
                    require_provider_turn_receipt: true,
                    payload_sent_detail: None,
                    delivery_message_id: None,
                };
                let result = if let Some(authority) = client_send_authority.clone() {
                    crate::delivery::live_surface::submit_live_surface_prompt_with_authority(
                        app, state, request, authority,
                    )
                    .await
                } else {
                    crate::delivery::submit_live_surface_prompt(app, state, request).await
                };
                match result {
                    Ok(result) => {
                        delivered += 1;
                        delivery.push(result.detail);
                    }
                    Err(error) => {
                        retry_safe &= error.retry_safe;
                        let error_message = error.to_string();
                        failures.push(format!("{}: {error_message}", info.uuid));
                        if let Some(detail) = error.detail {
                            delivery.push(detail);
                        } else {
                            let mut detail = failed_delivery_detail(
                                info,
                                "live_pty_available",
                                "send_failed",
                                error_message,
                                input_mode,
                                queue_policy,
                            );
                            detail.message_id = Some(interaction_id.clone());
                            persist_interaction_delivery_attempt(
                                state,
                                &interaction_id,
                                &target_uuid,
                                DeliveryTransportKind::LiveSurface,
                                &detail,
                            )
                            .await;
                            record_delivery_attempt(state, &detail).await;
                            delivery.push(detail);
                        }
                    }
                }
            }
            DeliveryRoute::Native | DeliveryRoute::Headless => {
                if route == DeliveryRoute::Native
                    || (input_mode == MessageInputMode::Message
                        && info.provider != "codex"
                        && crate::delivery::native_session::NativeProviderProtocol::for_provider(
                            &info.provider,
                        )
                        .is_some())
                {
                    let failure = match deliver_native_message(
                        state,
                        &info,
                        &interaction_id,
                        &outbound_message,
                        input_mode,
                        queue_policy,
                        origin,
                        orchestration,
                        parent_interaction_id,
                        client_send_authority.clone(),
                    )
                    .await
                    {
                        Ok(detail) => {
                            delivered += 1;
                            record_delivery_attempt(state, &detail).await;
                            delivery.push(detail);
                            continue;
                        }
                        Err(failure) => failure,
                    };
                    let failure = if !failure.provider_boundary_crossed
                        && route == DeliveryRoute::Headless
                        && client_send_authority.is_none()
                    {
                        // A dormant target can use the same provider's process
                        // transport after a proven pre-submit native refusal.
                        match state
                            .native_delivery
                            .retire_for_headless_fallback(&interaction_id, &failure.message)
                            .await
                        {
                            Ok(record)
                                if record.phase == NativeDeliveryPhase::FailedBeforeSubmit =>
                            {
                                None
                            }
                            Ok(record) => Some(crate::delivery::native_broker::NativeBrokerError {
                                code: NativeDeliveryErrorCode::TransportUnavailable,
                                message: format!(
                                    "Native delivery retained phase {:?}",
                                    record.phase
                                ),
                                provider_boundary_crossed: true,
                            }),
                            Err(error) if error.code == NativeDeliveryErrorCode::NotFound => None,
                            Err(error) => Some(crate::delivery::native_broker::NativeBrokerError {
                                code: error.code,
                                message: format!(
                                    "Native delivery could not be retired: {}",
                                    error.message
                                ),
                                provider_boundary_crossed: true,
                            }),
                        }
                    } else if client_send_authority.is_some() && !failure.provider_boundary_crossed
                    {
                        let code =
                            crate::remote::client_messages::authority_failure_code_in_message(
                                &failure.message,
                            );
                        Some(crate::delivery::native_broker::NativeBrokerError {
                            code: if code == Some("deadline_expired") {
                                NativeDeliveryErrorCode::DeadlineExpired
                            } else {
                                NativeDeliveryErrorCode::TransportUnavailable
                            },
                            message: code
                                .unwrap_or("Native transport failed before provider submission")
                                .into(),
                            provider_boundary_crossed: false,
                        })
                    } else {
                        Some(failure)
                    };
                    if let Some(failure) = failure {
                        retry_safe &= !failure.provider_boundary_crossed;
                        failures.push(format!("{}: {}", info.uuid, failure.message));
                        let detail = native_delivery_failure_detail(
                            &info,
                            &interaction_id,
                            input_mode,
                            queue_policy,
                            &failure,
                        );
                        persist_interaction_delivery_attempt(
                            state,
                            &interaction_id,
                            &info.uuid,
                            DeliveryTransportKind::NativeProvider,
                            &detail,
                        )
                        .await;
                        record_delivery_attempt(state, &detail).await;
                        delivery.push(detail);
                        continue;
                    }
                }
                match deliver_headless_message(
                    state,
                    HeadlessMessageDeliveryRequest {
                        app,
                        info: &info,
                        interaction_id: &interaction_id,
                        prompt: &outbound_message,
                        input_mode,
                        queue_policy,
                        origin,
                        timeout: headless_timeout,
                        lifecycle_guard: Some(target_lifecycle_guard),
                        orchestration,
                        parent_interaction_id,
                        client_send_authority: client_send_authority.clone(),
                    },
                )
                .await
                {
                    HeadlessMessageDelivery::Completed(detail) => {
                        if detail.delivery_state == "provider_applied" {
                            delivered += 1;
                        } else {
                            retry_safe &=
                                detail.delivery_phase.as_deref() == Some("failed_before_submit");
                            failures.push(format!(
                                "{}: {}",
                                detail.uuid,
                                detail
                                    .error
                                    .as_ref()
                                    .map(|error| error.message.as_str())
                                    .unwrap_or("headless delivery failed")
                            ));
                        }
                        delivery.push(*detail);
                    }
                    HeadlessMessageDelivery::Rejected(current_info, reason) => {
                        failures.push(format!("{}: {reason}", current_info.uuid));
                        let mut detail = rejected_delivery_detail(
                            *current_info,
                            reason,
                            input_mode,
                            queue_policy,
                        );
                        detail.message_id = Some(interaction_id.clone());
                        persist_interaction_delivery_attempt(
                            state,
                            &interaction_id,
                            &detail.uuid,
                            DeliveryTransportKind::LocalControl,
                            &detail,
                        )
                        .await;
                        record_delivery_attempt(state, &detail).await;
                        delivery.push(detail);
                    }
                }
            }
        }
    }
    if delivered == 0 {
        return Err(ControlError::request_failed(format!(
            "message was not delivered to any matched agents: {}",
            failures.join("; ")
        ))
        .with_details(delivery_error_details(&delivery, retry_safe)));
    }
    if !failures.is_empty() {
        return Err(ControlError::request_failed(format!(
            "message delivery failed for {} of {} matched agents: {}",
            failures.len(),
            session_ids.len(),
            failures.join("; ")
        ))
        .with_details(delivery_error_details(&delivery, false)));
    }
    Ok(delivery)
}

/// Preserve the typed live-surface submission evidence across the control envelope.
fn delivery_error_details(delivery: &[DeliveryDetail], retry_safe: bool) -> serde_json::Value {
    let mut details = delivery_details_json(delivery);
    details["retry_safe"] = serde_json::json!(retry_safe);
    details
}

//! Admission, dispatch and receipt projection for native message delivery.
use super::*;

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
    dispatch_admitted_native_message(
        state,
        info,
        input_mode,
        queue_policy,
        record,
        client_send_authority,
    )
    .await
}

pub(super) async fn dispatch_admitted_native_message(
    state: &AppState,
    info: &DeliveryTargetInfo,
    input_mode: MessageInputMode,
    queue_policy: QueuePolicy,
    record: wardian_core::native_transport::NativeDeliveryRecord,
    client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
) -> Result<DeliveryDetail, crate::delivery::native_broker::NativeBrokerError> {
    let generation = record.envelope.generation;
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
    let accepted_only = info.provider == "codex"
        && receipt.record.phase
            == wardian_core::native_transport::NativeDeliveryPhase::ProviderAccepted;
    let detail = DeliveryDetail {
        uuid: info.uuid.clone(),
        name: info.name.clone(),
        provider: info.provider.clone(),
        runtime_state: "native_provider_session".to_string(),
        delivery_state: "provider_accepted".to_string(),
        input_mode,
        queue_policy,
        message_id: Some(receipt.record.envelope.interaction_id.clone()),
        delivery_phase: Some(
            if accepted_only {
                "provider_accepted"
            } else {
                "turn_started"
            }
            .to_string(),
        ),
        observed_state: Some(
            if accepted_only {
                "protocol_acknowledged"
            } else {
                "turn_started"
            }
            .to_string(),
        ),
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

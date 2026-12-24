//! Leased background message execution and native Codex dispatch.
use super::*;

/// Records the lease-derived status that the roster, telemetry, and CLI
/// snapshots expose during a headless run. The underlying persisted status is
/// left intact: a completed run returns an offline agent to `off` rather than
/// inventing a live `idle` session.
pub(super) async fn record_headless_status_observation(
    app: Option<&AppHandle>,
    state: &AppState,
    info: &DeliveryTargetInfo,
) {
    let observed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let agents = state.agents.lock().await;
    let Some(agent) = agents.get(&info.uuid) else {
        return;
    };
    if !delivery_target_matches_current_agent(agent, info)
        || !matches!(
            (
                &info.lifecycle_revision,
                wardian_core::agent_lifecycle_intent::registered_start_revision(&info.uuid)
            ),
            (Ok(captured), Ok(current)) if *captured == current
        )
    {
        return;
    };
    let status = snapshot_agent(agent).status;
    if let Ok(mut last_status_at) = agent.last_status_at.lock() {
        *last_status_at = Some(observed_at.clone());
    }
    if let Ok(mut watch_state) = agent.watch_state.lock() {
        watch_state.push_event(
            "status",
            serde_json::json!({
                "status": status,
                "observed_at": observed_at,
                "source": "headless_process",
            }),
        );
    };
    // Publish while the roster read is still held so a Pause status cannot
    // overtake this observation after the exact revision check.
    if let Some(app) = app {
        let display_status = display_status_for_agent_event(&status);
        let _ = app.emit(
            "agent-status-updated",
            serde_json::json!({
                "session_id": info.uuid,
                "current_status": display_status,
            }),
        );
    }
    drop(agents);
}

fn display_status_for_agent_event(status: &str) -> &'static str {
    match status {
        "headless" => "Headless",
        "idle" => "Idle",
        "processing" => "Processing...",
        "action_required" => "Action Needed",
        _ => "Off",
    }
}

/// Keep an Off agent's conversation across headless runs. Called while the
/// run's lease is still held; a failed publication leaves the next run fresh.
pub(super) async fn publish_headless_run_identity(
    state: &AppState,
    info: &DeliveryTargetInfo,
    provider_session_id: Option<&str>,
) {
    let Some(native_id) = provider_session_id else {
        return;
    };
    if let Err(error) =
        crate::manager::headless_identity::publish_headless_identity(state, &info.config, native_id)
            .await
    {
        crate::utils::logging::log_debug(&format!(
            "[Wardian] headless {} conversation for {} was not kept: {error}",
            info.provider, info.uuid
        ));
    }
}

pub(super) async fn deliver_headless_message(
    state: &AppState,
    request: HeadlessMessageDeliveryRequest<'_>,
) -> HeadlessMessageDelivery {
    let HeadlessMessageDeliveryRequest {
        app,
        info,
        interaction_id,
        prompt,
        input_mode,
        queue_policy,
        origin,
        timeout,
        lifecycle_guard,
        orchestration,
        parent_interaction_id,
        client_send_authority,
    } = request;
    // Direct offline delivery runs a provider against the target agent's
    // workspace. Hold the same home-wide shared guard as automation drives
    // before taking a conversation lease, so a managed-worktree deletion
    // cannot remove that workspace before or during provider execution.
    let _headless_execution =
        match wardian_core::automation_execution_lock::acquire_headless_execution_guard() {
            Ok(guard) => guard,
            Err(error) => {
                let detail = headless_message_failure_detail(
                    info,
                    interaction_id,
                    input_mode,
                    queue_policy,
                    "headless_execution_blocked",
                    error,
                );
                persist_interaction_delivery_attempt(
                    state,
                    interaction_id,
                    &info.uuid,
                    DeliveryTransportKind::HeadlessProcess,
                    &detail,
                )
                .await;
                record_delivery_attempt(state, &detail).await;
                return HeadlessMessageDelivery::Completed(Box::new(detail));
            }
        };
    // Every headless path claims the persisted lease before the in-process
    // lifecycle gate. Automations and lifecycle mutations use the same order, so
    // a local waiter never holds the gate while another Wardian process holds
    // the lease it needs to finish.
    let lease = match acquire_headless_message_lease(info, interaction_id) {
        Ok(lease) => lease,
        Err(HeadlessMessageLeaseError::Busy) => {
            return HeadlessMessageDelivery::Rejected(
                Box::new(
                    delivery_target_info(state, &info.uuid)
                        .await
                        .unwrap_or_else(|_| info.clone()),
                ),
                "conversation_leased",
            )
        }
        Err(HeadlessMessageLeaseError::Failed(error)) => {
            let detail = headless_message_failure_detail(
                info,
                interaction_id,
                input_mode,
                queue_policy,
                "lease_unavailable",
                error,
            );
            persist_interaction_delivery_attempt(
                state,
                interaction_id,
                &info.uuid,
                DeliveryTransportKind::HeadlessProcess,
                &detail,
            )
            .await;
            record_delivery_attempt(state, &detail).await;
            return HeadlessMessageDelivery::Completed(Box::new(detail));
        }
    };
    let mut lease_guard =
        wardian_core::conversation_lease::PersistedConversationLeaseGuard::new(&lease);
    let lifecycle_guard = match lifecycle_guard {
        Some(guard) => guard,
        None => match state.try_lock_agent_lifecycle(&info.uuid).await {
            Some(guard) => guard,
            None => {
                return HeadlessMessageDelivery::Rejected(
                    Box::new(
                        delivery_target_info(state, &info.uuid)
                            .await
                            .unwrap_or_else(|_| info.clone()),
                    ),
                    "lifecycle_busy",
                );
            }
        },
    };
    let current_info = match delivery_target_info(state, &info.uuid).await {
        Ok(current_info) => current_info,
        Err(error) => {
            let detail = headless_message_failure_detail(
                info,
                interaction_id,
                input_mode,
                queue_policy,
                "target_replaced",
                error.message,
            );
            persist_interaction_delivery_attempt(
                state,
                interaction_id,
                &info.uuid,
                DeliveryTransportKind::HeadlessProcess,
                &detail,
            )
            .await;
            record_delivery_attempt(state, &detail).await;
            return HeadlessMessageDelivery::Completed(Box::new(detail));
        }
    };
    if !same_background_delivery_target(info, &current_info) {
        return HeadlessMessageDelivery::Rejected(Box::new(current_info), "target_replaced");
    }
    if !status_uses_headless_delivery(&current_info.status) {
        return HeadlessMessageDelivery::Rejected(Box::new(current_info), "target_not_dormant");
    }
    record_headless_status_observation(app, state, &current_info).await;
    let codex_generation = if current_info.provider == "codex" {
        Some(
            state
                .interactions
                .start_provider_input_generation(
                    &current_info.uuid,
                    ProviderInputReadiness::Booting,
                    None,
                )
                .await
                .generation,
        )
    } else {
        None
    };
    if let Some(generation) = codex_generation {
        let local = match state.native_delivery.register_queued_codex_delivery(
            &current_info.uuid,
            generation,
            lease_guard.owner(),
        ) {
            Ok(local) => local,
            Err(error) => {
                return HeadlessMessageDelivery::Completed(Box::new(
                    native_delivery_failure_detail(
                        &current_info,
                        interaction_id,
                        input_mode,
                        queue_policy,
                        &error,
                    ),
                ))
            }
        };
        drop(lifecycle_guard);
        return codex_background::admit(
            state,
            HeadlessMessageDeliveryRequest {
                app,
                info: &current_info,
                interaction_id,
                prompt,
                input_mode,
                queue_policy,
                origin,
                timeout,
                lifecycle_guard: None,
                orchestration,
                parent_interaction_id,
                client_send_authority,
            },
            lease_guard,
            local,
            _headless_execution,
        )
        .await;
    }
    drop(lifecycle_guard);

    // Dropping the request schedules process termination. Keep ownership until
    // the runner has returned from its process cleanup or the lease expires.
    lease_guard.retain_on_drop();
    let result = crate::delivery::headless_process::run_headless_process_prompt_with_authority(
        state,
        crate::delivery::HeadlessProcessPromptRequest {
            node: "message_delivery".to_string(),
            provider: current_info.provider.clone(),
            cwd: current_info.cwd.clone(),
            prompt: prompt.to_string(),
            session_id: current_info.uuid.clone(),
            memory_agent_id: Some(current_info.uuid.clone()),
            resume_session: current_info.resume_session.clone(),
            config_override: Some(current_info.config.clone()),
            interaction_id: Some(interaction_id.to_string()),
            timeout,
            lease_owner: Some(lease_guard.owner().clone()),
            cancellation_marker: None,
        },
        client_send_authority.clone(),
        None,
        Some(current_info.registered_start_target()),
    )
    .await;

    match result {
        Ok(result) => {
            publish_headless_run_identity(
                state,
                &current_info,
                result.provider_session_id.as_deref(),
            )
            .await;
            record_headless_message_response(
                state,
                &current_info,
                interaction_id,
                &result.response,
            )
            .await;
            record_headless_message_exchange(
                state,
                &current_info,
                interaction_id,
                prompt,
                &result.response,
                origin,
            )
            .await;
            let mut detail = DeliveryDetail {
                uuid: current_info.uuid.clone(),
                name: current_info.name.clone(),
                provider: current_info.provider.clone(),
                runtime_state: "headless_process".to_string(),
                delivery_state: "provider_applied".to_string(),
                input_mode,
                queue_policy,
                message_id: Some(interaction_id.to_string()),
                delivery_phase: Some("process_completed".to_string()),
                observed_state: Some("stdout_parsed".to_string()),
                reason: Some("target was not live; ran provider headlessly".to_string()),
                profile: Some(
                    crate::utils::delivery_profile::delivery_profile(&current_info.provider)
                        .provider,
                ),
                error: None,
            };
            record_delivery_attempt(state, &detail).await;
            drop(result);
            let release_error = lease_guard.release().err();
            if let Some(error) = release_error {
                detail.reason = Some(format!(
                    "target was not live; ran provider headlessly (lease cleanup is pending until it can be released or expires: {error})"
                ));
            } else {
                record_headless_status_observation(app, state, &current_info).await;
            }
            HeadlessMessageDelivery::Completed(Box::new(detail))
        }
        Err(error) => {
            let diagnostic =
                crate::delivery::headless_process::sanitize_headless_error(error.message(), prompt);
            let error_code = if client_send_authority.is_some()
                && crate::remote::client_messages::is_authority_failure_code(error.message())
            {
                error.message()
            } else {
                "headless_process_failed"
            };
            let mut detail = headless_message_failure_detail(
                &current_info,
                interaction_id,
                input_mode,
                queue_policy,
                error_code,
                diagnostic,
            );
            let (state_name, phase) = match error.kind() {
                crate::manager::HeadlessRunErrorKind::DefiniteFailure
                    if error.failed_before_submit() =>
                {
                    ("failed", "failed_before_submit")
                }
                crate::manager::HeadlessRunErrorKind::DefiniteFailure => {
                    ("failed", "process_failed")
                }
                crate::manager::HeadlessRunErrorKind::Uncertain => {
                    ("submitted_unconfirmed", "process_outcome_uncertain")
                }
                crate::manager::HeadlessRunErrorKind::Cancelled => {
                    ("cancelled", "process_cancelled")
                }
            };
            detail.delivery_state = state_name.to_string();
            detail.delivery_phase = Some(phase.to_string());
            // The process runner already persisted this attempt. This watch
            // record is intentionally not another durable delivery attempt.
            record_delivery_attempt(state, &detail).await;
            let release_error = lease_guard.release().err();
            if let Some(release_error) = release_error {
                if let Some(error) = detail.error.as_mut() {
                    error.message.push_str(&format!(
                        "; additionally failed to release the conversation lease: {release_error}"
                    ));
                }
            } else {
                record_headless_status_observation(app, state, &current_info).await;
            }
            HeadlessMessageDelivery::Completed(Box::new(detail))
        }
    }
}

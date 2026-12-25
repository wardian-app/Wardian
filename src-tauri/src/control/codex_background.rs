//! Native execution for ordinary messages to retained Off Codex agents.
//!
//! The registered admission transfers capacity, workspace and conversation
//! ownership to the exact shared owner before provider startup.
use super::*;
use crate::delivery::native_broker::{
    CodexBackgroundPreparation, CodexBackgroundStart, NativeBrokerError, NativeSessionSpec,
};
use crate::delivery::registered_process::{CodexDispatchCleanup, RegisteredProcessStart};
use tokio::time::Instant;
use wardian_core::conversation_lease::ConversationLeaseOwner;
#[cfg(test)]
use wardian_core::conversation_lease::PersistedConversationLeaseGuard;
use wardian_core::native_transport::{
    NativeDeliveryErrorCode, NativeDeliveryPhase, NativeDeliveryRecord,
};

fn failure(message: impl Into<String>, crossed: bool) -> NativeBrokerError {
    NativeBrokerError {
        code: if crossed {
            NativeDeliveryErrorCode::SubmittedUnconfirmed
        } else {
            NativeDeliveryErrorCode::CapabilityUnavailable
        },
        message: message.into(),
        provider_boundary_crossed: crossed,
    }
}

fn renew(owner: &ConversationLeaseOwner) -> Result<(), NativeBrokerError> {
    let now = chrono::Utc::now();
    let renewed = wardian_core::conversation_lease::renew_lease_owner_persisted(
        owner,
        &now.to_rfc3339(),
        &(now + chrono::Duration::minutes(20)).to_rfc3339(),
    )
    .map_err(|error| failure(error, true))?;
    if renewed {
        Ok(())
    } else {
        Err(failure("Background conversation lease was lost", true))
    }
}

/// Join the local queued worker for the current Pause and its exact acquisition.
pub(crate) async fn join_queued_codex_for_pause(
    state: &AppState,
    agent_id: &str,
    pause_revision: i64,
) -> Result<Option<crate::delivery::native_broker::CodexStopAdmission>, String> {
    // Registration happens under this short gate on both background routes.
    // Drop it before waiting for cleanup or taking the publication gate.
    let lifecycle = state.lock_agent_lifecycle(agent_id).await;
    use wardian_core::agent_lifecycle_intent::{load_agent_lifecycle_intent, AgentLifecycleIntent};
    if !load_agent_lifecycle_intent(agent_id)
        .map_err(|error| error.to_string())?
        .is_some_and(|intent| {
            intent.intent == AgentLifecycleIntent::Paused && intent.revision == pause_revision
        })
    {
        return Err("Pause changed before joining the queued Codex start".into());
    }
    let info = delivery_target_info(state, agent_id)
        .await
        .map_err(|error| error.message)?;
    if info.provider != "codex" || !info.config.is_off {
        return Ok(None);
    }
    let leases = wardian_core::conversation_lease::load_leases_checked()?;
    let conflict = wardian_core::conversation_lease::find_active_conflict(
        &leases,
        agent_id,
        info.resume_session.as_deref().unwrap_or_default(),
        &chrono::Utc::now().to_rfc3339(),
    );
    let Some(lease) = conflict.filter(|lease| {
        lease.owner_kind == "message_delivery"
            && lease.agent_id == agent_id
            && lease.provider == "codex"
    }) else {
        return Ok(None);
    };
    let broker = &state.native_delivery;
    let Some(generation) = state
        .interactions
        .current_provider_input_generation(agent_id)
        .await
    else {
        return Ok(None);
    };
    let acquisition = lease.owner();
    let Some(start) = broker.exact_codex_background_start(agent_id, &acquisition) else {
        return Ok(None);
    };
    if start.generation != generation {
        return Ok(None);
    }
    let fence = broker.fence_codex_start_for_pause(agent_id)?;
    drop(lifecycle);
    broker
        .signal_codex_background_stop(agent_id, &start)
        .await?;
    broker
        .dispose_codex_generation(agent_id, generation)
        .await
        .map_err(|error| error.to_string())?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if !wardian_core::conversation_lease::load_leases_checked()?
                .iter()
                .any(|lease| lease.owner() == acquisition)
            {
                return Ok::<(), String>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| {
        "Codex delivery cleanup is pending; pause could not acquire its lifecycle lease".to_owned()
    })??;
    Ok(Some(fence))
}

pub(super) async fn admit(
    state: &AppState,
    request: HeadlessMessageDeliveryRequest<'_>,
    registered: RegisteredProcessStart,
    local: Arc<CodexBackgroundStart>,
    (deadline, effective_deadline_at): (Instant, String),
) -> HeadlessMessageDelivery {
    let info = request.info;
    let generation = local.generation;
    let options = request.orchestration.cloned().unwrap_or_default();
    let admission = async {
        if request.input_mode != MessageInputMode::Message {
            return Err(failure(
                "Off Codex native delivery requires message input",
                false,
            ));
        }
        if options
            .expected_generation
            .is_some_and(|expected| expected != generation)
        {
            return Err(NativeBrokerError {
                code: NativeDeliveryErrorCode::StaleGeneration,
                message: "Expected provider generation is stale".into(),
                provider_boundary_crossed: false,
            });
        }
        let _publication = local.publication.lock().await;
        if Instant::now() >= deadline {
            return Err(expired());
        }
        if local.is_cancelled() {
            return Err(failure("Codex background startup was stopped", false));
        }
        let (record, first) = state
            .native_delivery
            .admit_codex_start(crate::delivery::native_broker::NativeDeliveryAdmission {
                interaction_id: request.interaction_id.to_owned(),
                message_id: request.interaction_id.to_owned(),
                target_agent_id: info.uuid.clone(),
                sender_agent_id: request
                    .origin
                    .map(|MessageOrigin::WardianAgent { session_id, .. }| session_id.clone()),
                provider: "codex".into(),
                generation,
                operation: options.operation,
                caller_idempotency_key: options.idempotency_key,
                parent_interaction_id: request.parent_interaction_id.map(str::to_owned),
                deadline_at: Some(effective_deadline_at),
                body: request.prompt.to_owned(),
            })
            .await?;
        if !first {
            return Err(failure(
                "This Codex delivery has already been admitted. Inspect the original delivery.",
                false,
            ));
        }
        Ok((record, deadline))
    }
    .await;
    let (record, deadline) = match admission {
        Ok(admission) => admission,
        Err(error) => {
            return HeadlessMessageDelivery::Completed(Box::new(native_delivery_failure_detail(
                info,
                request.interaction_id,
                request.input_mode,
                request.queue_policy,
                &error,
            )))
        }
    };
    let queued = HeadlessMessageDelivery::Queued(Box::new(DeliveryDetail {
        uuid: info.uuid.clone(),
        name: info.name.clone(),
        provider: info.provider.clone(),
        runtime_state: "native_provider_session".into(),
        delivery_state: "queued".into(),
        input_mode: request.input_mode,
        queue_policy: request.queue_policy,
        message_id: Some(record.envelope.interaction_id.clone()),
        delivery_phase: Some("queued".into()),
        observed_state: Some("native_owner_starting".into()),
        reason: Some("Queued for Codex initialization".into()),
        profile: Some("codex".into()),
        error: None,
    }));
    let job = BackgroundDelivery {
        info: info.clone(),
        record,
        deadline,
        timeout: request.timeout,
        input_mode: request.input_mode,
        queue_policy: request.queue_policy,
        client_send_authority: request.client_send_authority,
        ownership: BackgroundOwnership::Capacity(Box::new(registered)),
        local,
    };
    let Some(app) = request.app.cloned() else {
        // Embedded callers without a desktop runtime are explicit observers.
        return job.run(None, state).await;
    };
    let wait_for_receipt = job.client_send_authority.is_some();
    let observer =
        tauri::async_runtime::spawn(
            async move { job.run(Some(&app), &app.state::<AppState>()).await },
        );
    if wait_for_receipt {
        // Dropping this join handle only detaches the observer. It cannot
        // withdraw the operation or release the lease ahead of owner exit.
        return observer.await.unwrap_or_else(|_| {
            HeadlessMessageDelivery::Completed(Box::new(native_delivery_failure_detail(
                info,
                request.interaction_id,
                request.input_mode,
                request.queue_policy,
                &failure(
                    "Lost the Codex delivery observer; inspect the original delivery",
                    true,
                ),
            )))
        });
    }
    queued
}

pub(super) fn startup_deadline(
    deadline_at: Option<&str>,
    timeout: Duration,
) -> Result<(Instant, String), NativeBrokerError> {
    let started = Instant::now();
    let wall_now = chrono::Utc::now();
    let mut deadline = wall_now + chrono::Duration::from_std(timeout).map_err(|_| expired())?;
    if let Some(deadline_at) = deadline_at {
        let requested = chrono::DateTime::parse_from_rfc3339(deadline_at).map_err(|_| expired())?;
        deadline = deadline.min(requested.with_timezone(&chrono::Utc));
    }
    let remaining = deadline
        .signed_duration_since(wall_now)
        .to_std()
        .map_err(|_| expired())?;
    if remaining.is_zero() {
        return Err(expired());
    }
    Ok((started + remaining, deadline.to_rfc3339()))
}

fn expired() -> NativeBrokerError {
    NativeBrokerError {
        code: NativeDeliveryErrorCode::DeadlineExpired,
        message: "Codex delivery expired before provider submission".into(),
        provider_boundary_crossed: false,
    }
}

fn stopped() -> NativeBrokerError {
    NativeBrokerError {
        code: NativeDeliveryErrorCode::CancelledBeforeSubmit,
        message: "Codex startup was stopped before provider submission".into(),
        provider_boundary_crossed: false,
    }
}

struct BackgroundDelivery {
    info: DeliveryTargetInfo,
    record: NativeDeliveryRecord,
    deadline: Instant,
    timeout: Duration,
    input_mode: MessageInputMode,
    queue_policy: QueuePolicy,
    client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    ownership: BackgroundOwnership,
    local: Arc<CodexBackgroundStart>,
}

enum BackgroundOwnership {
    Capacity(Box<RegisteredProcessStart>),
    #[cfg(test)]
    Fixture {
        lease: PersistedConversationLeaseGuard,
        _execution: wardian_core::automation_execution_lock::HeadlessExecutionGuard,
    },
}

impl BackgroundDelivery {
    async fn run(self, app: Option<&AppHandle>, state: &AppState) -> HeadlessMessageDelivery {
        let info = &self.info;
        let id = &self.record.envelope.interaction_id;
        let generation = self.record.envelope.generation;
        let (owner, registered) = match &self.ownership {
            BackgroundOwnership::Capacity(start) => (
                start
                    .coupled_lease_owner()
                    .expect("coupled registered start")
                    .clone(),
                Ok(start.as_ref().clone()),
            ),
            #[cfg(test)]
            BackgroundOwnership::Fixture { lease, .. } => (
                lease.owner().clone(),
                RegisteredProcessStart::prepare(
                    state,
                    info.registered_start_target(),
                    &info.config,
                    lease.owner(),
                    uuid::Uuid::new_v4().to_string(),
                    id,
                )
                .await,
            ),
        };
        let registered =
            registered.map(|start| start.with_client_authority(self.client_send_authority.clone()));
        let mut cleanup = registered.as_ref().ok().map(|start| {
            CodexDispatchCleanup::new(
                state.native_delivery.clone(),
                info.uuid.clone(),
                generation,
                start.ownership.clone(),
            )
        });
        let lost = std::sync::atomic::AtomicBool::new(false);
        let check_pending = || {
            if Instant::now() >= self.deadline {
                return Err(expired());
            }
            if self.local.is_cancelled() {
                return Err(stopped());
            }
            if state.native_delivery.get(id)?.phase != NativeDeliveryPhase::Queued {
                return Err(failure("Codex startup delivery is no longer queued", false));
            }
            Ok(())
        };
        let run = async {
            check_pending()?;
            let spec = NativeSessionSpec {
                target_agent_id: info.uuid.clone(),
                provider: "codex".into(),
                generation,
                workspace: info.cwd.clone(),
                config: info.config.clone(),
            };
            state
                .native_delivery
                .prepare_codex_background(
                    spec,
                    &owner,
                    state,
                    CodexBackgroundPreparation {
                        deadline: self.deadline,
                        delivery_id: Some(id),
                        local: self.local.clone(),
                        registered: registered
                            .as_ref()
                            .map_err(|error| {
                                crate::delivery::native_broker::codex_shared_error(
                                    crate::delivery::codex_shared::CodexSharedError::registered_start_error(error),
                                )
                            })?
                            .clone(),
                    },
                )
                .await
                .map_err(crate::delivery::native_broker::codex_shared_error)?;
            if lost.load(std::sync::atomic::Ordering::Acquire) {
                return Err(failure(
                    "Lease lost during native startup; no message submitted",
                    false,
                ));
            }
            check_pending()?;
            agent_messaging::push_native_information(state, &info.uuid)
                .await
                .map_err(|error| failure(error.message, false))?;
            if lost.load(std::sync::atomic::Ordering::Acquire) {
                return Err(failure(
                    "Lease lost before native admission; no message submitted",
                    false,
                ));
            }
            check_pending()?;
            let mut detail = dispatch_admitted_native_message(
                state,
                info,
                self.input_mode,
                self.queue_policy,
                self.record.clone(),
                self.client_send_authority.clone(),
            )
            .await?;
            let deadline = Instant::now() + self.timeout;
            loop {
                let record = state.native_delivery.get(id)?;
                if record.phase == NativeDeliveryPhase::Completed {
                    detail.delivery_state = "provider_applied".into();
                    detail.delivery_phase = Some("completed".into());
                    detail.observed_state = Some("matching_provider_completion".into());
                    detail.reason = Some("Shared Codex background turn completed".into());
                    return Ok((detail, record.detail.unwrap_or_default()));
                }
                if record.phase.is_terminal() {
                    return Err(failure(
                        format!("Native background delivery ended with {:?}", record.phase),
                        true,
                    ));
                }
                if lost.load(std::sync::atomic::Ordering::Acquire)
                    || tokio::time::Instant::now() >= deadline
                {
                    return Err(failure("Native background completion was not confirmed before lease loss or timeout; message was not replayed", true));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let result = {
            tokio::pin!(run);
            let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
            loop {
                tokio::select! {
                    result = &mut run => break result,
                    _ = heartbeat.tick() => {
                        if renew(&owner).is_err() {
                            lost.store(true, std::sync::atomic::Ordering::Release);
                            // Signal startup cancellation and join the owned child
                            // before releasing the conversation lease.
                            let _ = state.native_delivery.dispose_codex_generation(&info.uuid, generation).await;
                        }
                    }
                }
            }
        };
        // No lease release or competing process until owner exit is confirmed.
        loop {
            match state
                .native_delivery
                .dispose_codex_generation(&info.uuid, generation)
                .await
            {
                Ok(()) => break,
                Err(error) => {
                    manager::log_debug(&format!(
                        "[WARDIAN] native background cleanup pending: {error}"
                    ));
                    let _ = renew(&owner);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        if let Some(cleanup) = &mut cleanup {
            cleanup.joined();
        }
        let detail = match result {
            Ok((detail, answer)) => {
                record_headless_message_response(state, info, id, &answer).await;
                detail
            }
            Err(error) => {
                if !error.provider_boundary_crossed {
                    let phase = match error.code {
                        NativeDeliveryErrorCode::CancelledBeforeSubmit => {
                            NativeDeliveryPhase::Cancelled
                        }
                        NativeDeliveryErrorCode::DeadlineExpired => NativeDeliveryPhase::Expired,
                        _ => NativeDeliveryPhase::FailedBeforeSubmit,
                    };
                    if let Err(error) = state
                        .native_delivery
                        .settle_codex_start(id, phase, error.message.clone())
                        .await
                    {
                        manager::log_debug(&format!(
                            "[WARDIAN] cannot record Codex startup exit: {error}"
                        ));
                    }
                    let _ = state
                        .interactions
                        .update_message_status_durable(id, InteractionStatus::Failed)
                        .await;
                }
                native_delivery_failure_detail(info, id, self.input_mode, self.queue_policy, &error)
            }
        };
        persist_interaction_delivery_attempt(
            state,
            id,
            &info.uuid,
            DeliveryTransportKind::NativeProvider,
            &detail,
        )
        .await;
        record_delivery_attempt(state, &detail).await;
        if let Ok(start) = &registered {
            start.ownership.finish_publication();
        }
        drop(registered);
        let detail = match self.ownership {
            BackgroundOwnership::Capacity(start) => {
                drop(start);
                detail
            }
            #[cfg(test)]
            BackgroundOwnership::Fixture { mut lease, .. } => {
                let mut detail = detail;
                if let Err(error) = lease.release() {
                    detail.reason = Some(format!(
                        "Native owner exited; conversation lease cleanup pending: {error}"
                    ));
                }
                detail
            }
        };
        record_headless_status_observation(app, state, info).await;
        HeadlessMessageDelivery::Completed(Box::new(detail))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::acquire_headless_message_lease;
    use super::*;

    #[tokio::test]
    async fn paused_queued_codex_settles_as_pre_submit_cancellation() {
        use wardian_core::agent_lifecycle_intent::{
            record_agent_pause_with_vacant_roster, PauseTarget,
        };

        let fixture = super::super::test_support::TestWardianHome::in_memory_async().await;
        let state = AppState::new();
        state.native_delivery.refuse_codex_owner_start_for_test();
        let id = "11111111-1111-4111-8111-111111111123";
        let delivery_id = "queued-before-pause";
        let mut agent = super::super::tests::test_agent(id, "ColdCodex", "Test");
        agent.process_id = None;
        {
            let mut config = agent.config.lock().unwrap();
            config.provider = "codex".into();
            config.is_off = true;
            config.folder = fixture.path().to_string_lossy().into_owned();
        }
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert(id.into(), agent);

        let lifecycle = state.lock_agent_lifecycle(id).await;
        let info = delivery_target_info(&state, id).await.unwrap();
        let execution =
            wardian_core::automation_execution_lock::acquire_headless_execution_guard().unwrap();
        let lease = acquire_headless_message_lease(&info, delivery_id).unwrap();
        let mut lease = PersistedConversationLeaseGuard::new(&lease);
        let generation = state
            .interactions
            .start_provider_input_generation(id, ProviderInputReadiness::Booting, None)
            .await
            .generation;
        let local = state
            .native_delivery
            .register_queued_codex_delivery(id, generation, lease.owner())
            .unwrap();
        let (record, first) = state
            .native_delivery
            .admit_codex_start(crate::delivery::native_broker::NativeDeliveryAdmission {
                interaction_id: delivery_id.into(),
                message_id: delivery_id.into(),
                target_agent_id: id.into(),
                sender_agent_id: None,
                provider: "codex".into(),
                generation,
                operation: wardian_core::native_transport::NativeMessageOperation::StartTurn,
                caller_idempotency_key: None,
                parent_interaction_id: None,
                deadline_at: None,
                body: "Do not submit".into(),
            })
            .await
            .unwrap();
        assert!(first);
        assert_eq!(record.phase, NativeDeliveryPhase::Queued);
        lease.retain_on_drop();
        record_agent_pause_with_vacant_roster(
            id,
            info.lifecycle_revision.clone().unwrap(),
            PauseTarget {
                host_incarnation: crate::commands::agent::host_incarnation(),
                runtime_generation: None,
            },
        )
        .unwrap();
        drop(lifecycle);
        // The durable commit can reach the worker before the stop signal does.
        assert!(!local.is_cancelled());
        let timeout = Duration::from_secs(5);
        let result = BackgroundDelivery {
            info,
            record,
            deadline: Instant::now() + timeout,
            timeout,
            input_mode: MessageInputMode::Message,
            queue_policy: QueuePolicy::QueueIfBusy,
            client_send_authority: None,
            ownership: BackgroundOwnership::Fixture {
                lease,
                _execution: execution,
            },
            local,
        }
        .run(None, &state)
        .await;
        let HeadlessMessageDelivery::Completed(detail) = result else {
            panic!("the queued worker must settle after Pause");
        };
        assert_eq!(detail.error.unwrap().code, "cancelled_before_submit");
        assert_eq!(
            state.native_delivery.get(delivery_id).unwrap().phase,
            NativeDeliveryPhase::Cancelled
        );
        assert!(wardian_core::conversation_lease::load_leases_checked()
            .unwrap()
            .iter()
            .all(|lease| lease.owner_id != delivery_id));
    }

    #[tokio::test]
    async fn pause_joins_either_exact_background_acquisition_even_before_a_native_row() {
        use wardian_core::agent_lifecycle_intent::{
            advance_agent_lifecycle_intent, record_agent_pause_with_vacant_roster,
            AgentLifecycleIntent, PauseTarget,
        };

        let fixture = super::super::test_support::TestWardianHome::in_memory_async().await;
        let state = Arc::new(AppState::new());
        let id = "11111111-1111-4111-8111-111111111122";
        let agent = super::super::tests::test_agent(id, "ColdCodex", "Test");
        {
            let mut config = agent.config.lock().unwrap();
            config.provider = "codex".into();
            config.is_off = true;
            config.folder = fixture.path().to_string_lossy().into_owned();
        }
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert(id.into(), agent);
        let mut previous_pause = None;
        for owner_id in ["direct-before-admission", "agent_messaging_fixture"] {
            let info = delivery_target_info(&state, id).await.unwrap();
            let generation = state
                .interactions
                .start_provider_input_generation(id, ProviderInputReadiness::Booting, None)
                .await
                .generation;
            let lease = match acquire_headless_message_lease(&info, owner_id) {
                Ok(lease) => lease,
                Err(error) => panic!("failed to claim fixture lease: {error:?}"),
            };
            let mut lease = PersistedConversationLeaseGuard::new(&lease);
            let start = state
                .native_delivery
                .register_queued_codex_delivery(id, generation, lease.owner())
                .unwrap();
            assert!(state.native_delivery.get(owner_id).is_err());
            let lifecycle = state.lock_agent_lifecycle(id).await;
            let paused = record_agent_pause_with_vacant_roster(
                id,
                info.lifecycle_revision.unwrap(),
                PauseTarget {
                    host_incarnation: crate::commands::agent::host_incarnation(),
                    runtime_generation: None,
                },
            )
            .unwrap();
            drop(lifecycle);
            if let Some(stale_revision) = previous_pause {
                assert!(join_queued_codex_for_pause(&state, id, stale_revision)
                    .await
                    .is_err());
                assert!(!start.is_cancelled());
            }
            let (seen, signalled) = tokio::sync::oneshot::channel();
            let (release, closure) = tokio::sync::oneshot::channel();
            let worker = tokio::spawn(async move {
                while !start.is_cancelled() {
                    tokio::task::yield_now().await;
                }
                seen.send(()).unwrap();
                closure.await.unwrap();
                lease.release().unwrap();
            });
            let stop_state = state.clone();
            let pause = tokio::spawn(async move {
                join_queued_codex_for_pause(&stop_state, id, paused.revision).await
            });
            let reached = tokio::time::timeout(Duration::from_secs(2), signalled).await;
            let finished_before_exit = pause.is_finished();
            let retained = wardian_core::conversation_lease::load_leases_checked()
                .unwrap()
                .iter()
                .any(|lease| lease.owner_id == owner_id);
            let _ = release.send(());
            if reached.is_err() {
                worker.abort();
                pause.abort();
            }
            assert!(matches!(reached, Ok(Ok(()))));
            worker.await.unwrap();
            assert!(pause.await.unwrap().unwrap().is_some());
            assert!(retained && !finished_before_exit);
            advance_agent_lifecycle_intent(id, Some(paused.revision), AgentLifecycleIntent::Active)
                .unwrap();
            previous_pause = Some(paused.revision);
        }
    }

    #[tokio::test]
    async fn ordinary_off_send_prepares_native_owner_and_never_falls_back_on_startup_failure() {
        let fixture = super::super::test_support::TestWardianHome::new_async().await;
        let state = AppState::new();
        let id = "11111111-1111-4111-8111-111111111121";
        // Exercise the real owner's first startup guard, before it can read a
        // provider home or launch a process. This value is a synthetic fixture.
        const KEY: &str = "WARDIAN_CODEX_STARTUP_TEST_TOKEN";
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Some(value) = self.0.take() {
                    std::env::set_var(KEY, value);
                } else {
                    std::env::remove_var(KEY);
                }
            }
        }
        let _restore = Restore(std::env::var_os(KEY));
        std::env::set_var(KEY, id);
        let agent = super::super::tests::test_agent(id, "NativeBackground", "Test");
        {
            let mut config = agent.config.lock().unwrap();
            config.provider = "codex".into();
            config.is_off = true;
            config.folder = fixture.path().to_string_lossy().into_owned();
        }
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert(id.into(), agent);
        let error = deliver_prompt_to_agent(
            None,
            &state,
            id,
            "Do not launch a model",
            MessageInputMode::Message,
        )
        .await
        .expect_err("the actual native startup guard must reject the fixture");
        let detail = &error.details().unwrap()["delivery"][0];
        assert_eq!(detail["runtime_state"], "native_provider_session");
        assert_eq!(detail["delivery_phase"], "failed_before_submit");
        assert_eq!(detail["error"]["code"], "capability_unavailable");
        assert!(detail["error"]["message"]
            .as_str()
            .unwrap()
            .contains("session identifier matches a credential environment value"));
        assert!(wardian_core::conversation_lease::load_leases().is_empty());
        let generation = state
            .interactions
            .current_provider_input_generation(id)
            .await
            .unwrap();
        assert!(state
            .native_delivery
            .codex_binding(id, generation)
            .await
            .is_err());
        let interaction_id = detail["message_id"].as_str().unwrap();
        assert_eq!(
            state.native_delivery.get(interaction_id).unwrap().phase,
            NativeDeliveryPhase::FailedBeforeSubmit
        );
        let dispatch = wardian_core::db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT mode, effect, closure, released FROM registered_dispatch_attempts
                 WHERE interaction_id = ?1 AND agent_id = ?2",
                [interaction_id, id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, bool>(3)?,
                    ))
                },
            )?)
        })
        .unwrap();
        assert_eq!(
            dispatch,
            (
                "coupled".into(),
                "fenced".into(),
                Some("no_child".into()),
                true
            )
        );
        let admission = super::super::headless_delivery::direct_start_request(
            &delivery_target_info(&state, id).await.unwrap(),
            interaction_id,
            None,
            b"Do not launch a model",
        )
        .unwrap();
        let entry = state
            .resource_admission_host()
            .await
            .unwrap()
            .entry(&admission.key)
            .unwrap()
            .unwrap();
        assert_eq!(
            entry.closure,
            Some(wardian_core::resource_admission::CapacityClosure::NoProcess)
        );
    }
}

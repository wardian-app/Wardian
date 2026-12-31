//! In-memory projections are published only after v2's canonical DB transaction commits.
use super::*;
use crate::delivery::admission::AutomationTaskFence;
use wardian_core::agent_messaging::AgentMessagingError;
use wardian_core::db::agent_messaging as store;

impl InteractionState {
    /// Revalidate a previously claimed task after asynchronous owner startup.
    pub async fn validate_agent_message_claim(
        &self,
        claim: &store::TaskClaim,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let recipient = claim.record.target_session_ids.first().ok_or_else(|| {
            AgentMessagingError::new("invalid_message", "Message has no recipient.")
        })?;
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != claim.generation
            || !store::with_db(|conn| store::owns_claim(conn, claim))?
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Message no longer owns the current delivery boundary.",
            ));
        }
        Ok(())
    }

    /// Claim one notification against the current runtime and deletion boundary.
    pub async fn claim_agent_information(
        &self,
        recipient: &str,
        id: &str,
        generation: u64,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != generation
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Runtime generation changed before information delivery.",
            ));
        }
        store::with_db(|conn| store::claim_information(conn, recipient, id, generation))
    }

    /// Claim an automatically wakeable new informational message. The store
    /// rechecks the admission marker atomically, so historical rows cannot be
    /// promoted by a racing startup or status wake.
    pub async fn claim_agent_wakeable_information(
        &self,
        recipient: &str,
        id: &str,
        generation: u64,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != generation
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Runtime generation changed before informational wake delivery.",
            ));
        }
        store::with_db(|conn| store::claim_wakeable_information(conn, recipient, id, generation))
    }

    /// Permanently fence a wakeable informational message whose durable
    /// recipient conversation no longer matches the live provider session.
    pub async fn stale_agent_wakeable_information(
        &self,
        id: &str,
    ) -> Result<bool, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::stale_wakeable_information(conn, id))
    }

    /// Claim one durable task reply for continuation into its original requester
    /// conversation. This is independent of the FYI push claim path.
    pub async fn claim_agent_reply_continuation(
        &self,
        recipient: &str,
        id: &str,
        generation: u64,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != generation
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Runtime generation changed before reply continuation.",
            ));
        }
        store::with_db(|conn| store::claim_reply_continuation(conn, recipient, id, generation))
    }

    /// Persist queued or blocked reply disposition on the existing delivery row.
    pub async fn set_agent_reply_continuation_state(
        &self,
        id: &str,
        disposition: &str,
    ) -> Result<bool, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::set_reply_continuation_state(conn, id, disposition))
    }

    /// Release only on an explicit prewrite transport outcome, never uncertainty.
    pub async fn release_agent_message_before_write(
        &self,
        claim: &store::TaskClaim,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::release_before_write(conn, claim))?;
        // A prewrite return can race timeout or shutdown. Only this exact
        // claim is known to be pending again. Never touch uncertain work.
        if claim.record.sender_session_id.is_none() {
            let active = self
                .host_task_fences
                .lock()
                .await
                .get(&claim.record.id)
                .is_some_and(AutomationTaskFence::permitted);
            if !active {
                self.withdraw_pending_host_task(&claim.record.id).await?;
            }
        }
        if let Some(recipient) = claim.record.target_session_ids.first() {
            self.notify_agent_mailbox(recipient, false).await;
        }
        Ok(())
    }

    /// Claim while the caller owns the runtime lifecycle boundary. Generation
    /// selection and durable claim publication share the interaction mutation gate.
    pub async fn claim_agent_task(
        &self,
        recipient: &str,
        expected_generation: u64,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        self.claim_agent_task_for_route(recipient, expected_generation, true)
            .await
    }

    pub(crate) async fn claim_agent_task_for_route(
        &self,
        recipient: &str,
        expected_generation: u64,
        live: bool,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        self.require_current_task_generation(recipient, expected_generation)
            .await?;
        let fences = self.host_task_fences.lock().await;
        store::with_db(|conn| {
            store::claim_next_task_matching(conn, recipient, expected_generation, |id, _| {
                live && fences.get(id).is_some_and(AutomationTaskFence::claimable)
            })
        })
    }

    /// Commit exactly the task the offline route reserved resources to start.
    pub(crate) async fn claim_exact_background_task(
        &self,
        recipient: &str,
        expected_generation: u64,
        expected_id: &str,
    ) -> Result<Option<store::TaskClaim>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        self.require_current_task_generation(recipient, expected_generation)
            .await?;
        store::with_db(|conn| {
            store::claim_exact_background_task(conn, recipient, expected_generation, expected_id)
        })
    }

    async fn require_current_task_generation(
        &self,
        recipient: &str,
        expected_generation: u64,
    ) -> Result<(), AgentMessagingError> {
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != expected_generation
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Runtime generation changed before delivery.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn automation_task_fence(
        &self,
        claim: &store::TaskClaim,
    ) -> Result<Option<AutomationTaskFence>, AgentMessagingError> {
        if store::with_db(|conn| store::host_automation_provenance(conn, &claim.record.id))?
            .is_none()
        {
            return Ok(None);
        }
        let fence = self
            .host_task_fences
            .lock()
            .await
            .get(&claim.record.id)
            .cloned()
            .unwrap_or_else(|| {
                AutomationTaskFence::new(claim.generation, tokio::time::Instant::now(), None)
            });
        Ok(Some(fence.for_claim(claim)))
    }

    pub(crate) async fn next_dispatchable_task_id(
        &self,
        recipient: &str,
        live: bool,
    ) -> Result<Option<String>, AgentMessagingError> {
        let generation = self
            .current_provider_input_generation(recipient)
            .await
            .unwrap_or(0);
        let fences = self.host_task_fences.lock().await;
        store::with_db(|conn| {
            store::next_claimable_task_id(conn, recipient, generation, |id, _| {
                live && fences.get(id).is_some_and(AutomationTaskFence::claimable)
            })
        })
    }

    /// Late receipts from a replaced generation cannot publish provider visibility.
    /// Their original claim remains unavailable for automatic replay.
    pub async fn finish_agent_task(
        &self,
        claim: &store::TaskClaim,
        outcome: &str,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let recipient =
            claim.record.target_session_ids.first().ok_or_else(|| {
                AgentMessagingError::new("invalid_message", "Task has no recipient.")
            })?;
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != claim.generation
        {
            store::with_db(|conn| store::finish_claim(conn, claim, "uncertain"))?;
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Runtime generation changed before receipt.",
            ));
        }
        store::with_db(|conn| store::finish_claim(conn, claim, outcome))?;
        // The mod observer may have persisted a stronger receipt while this
        // caller waited for the mutation gate, then stopped at TurnStarted or
        // a terminal phase. Consume that receipt after clearing dispatching.
        // The gate still excludes lifecycle/generation changes here.
        store::reconcile_claude_mod_receipt(&claim.record.id)?;
        if matches!(
            outcome,
            "provider_accepted" | "provider_visible" | "provider_completed"
        ) {
            self.notify_agent_mailbox(recipient, true).await;
        }
        Ok(())
    }

    /// Admit a followup and its requester's durable conversation binding in the
    /// same canonical transaction, under the caller's lifecycle fence.
    pub async fn admit_agent_message_with_requester_origin(
        &self,
        admission: store::Admission<'_>,
        requester_origin: Option<&store::RequesterOrigin>,
    ) -> Result<store::Admitted, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let deleted = self.deleted_sessions.lock().await;
        if deleted.contains(admission.sender) || deleted.contains(admission.recipient) {
            return Err(AgentMessagingError::new(
                "not_found",
                "Sender or recipient was deleted.",
            ));
        }
        drop(deleted);
        let recipient = admission.recipient;
        let admitted = store::with_db(|conn| {
            store::admit_with_requester_origin(conn, admission, requester_origin)
        })?;
        self.records
            .lock()
            .await
            .insert(admitted.record.id.clone(), admitted.record.clone());
        if !admitted.duplicate {
            self.notify_agent_mailbox(recipient, false).await;
        }
        Ok(admitted)
    }

    /// Atomically admit a managed informational message and its server-owned
    /// wake marker/recipient binding on the existing canonical delivery row.
    pub async fn admit_agent_message_with_wake_on_admission(
        &self,
        admission: store::Admission<'_>,
        recipient_origin: Option<&store::RecipientOrigin>,
    ) -> Result<store::Admitted, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let deleted = self.deleted_sessions.lock().await;
        if deleted.contains(admission.sender) || deleted.contains(admission.recipient) {
            return Err(AgentMessagingError::new(
                "not_found",
                "Sender or recipient was deleted.",
            ));
        }
        drop(deleted);
        let recipient = admission.recipient;
        let admitted = store::with_db(|conn| {
            store::admit_with_wake_on_admission(conn, admission, recipient_origin)
        })?;
        self.records
            .lock()
            .await
            .insert(admitted.record.id.clone(), admitted.record.clone());
        if !admitted.duplicate {
            self.notify_agent_mailbox(recipient, false).await;
        }
        Ok(admitted)
    }

    pub(crate) fn host_tasks_stopped(&self) -> bool {
        self.host_tasks_stopped
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Revoke live permits on desktop exit without releasing durable claims.
    /// Startup expires only pending work. An uncertain handoff stays occupied.
    pub(crate) async fn shutdown_host_tasks(&self) {
        let _mutation = self.mutation_lock.lock().await;
        self.host_tasks_stopped
            .store(true, std::sync::atomic::Ordering::Release);
        let ids = {
            let fences = self.host_task_fences.lock().await;
            for fence in fences.values() {
                fence.close();
            }
            fences.keys().cloned().collect::<Vec<_>>()
        };
        for id in ids {
            if let Err(error) = self.withdraw_pending_host_task(&id).await {
                crate::utils::logging::log_debug(&format!(
                    "Host task shutdown withdrawal failed: {error}"
                ));
            }
        }
    }

    /// Only the in-process automation runner can select host provenance; control
    /// requests still pass managed-agent authentication and ordinary admission.
    /// The receipt hook runs once admission succeeds, before notifying the mailbox.
    /// Acquire the status guard only at the synchronous insert boundary.
    /// None means readiness changed, with no task or receipt created.
    pub(crate) async fn try_admit_host_automation_task_for_run<G>(
        &self,
        (run_id, node, mode): (&str, &str, store::HostTaskMode),
        recipient: &str,
        message: &str,
        fence: AutomationTaskFence,
        guard: impl FnOnce(bool) -> Result<Option<G>, &'static str> + Send,
        on_admitted: impl FnOnce() + Send,
    ) -> Result<Option<store::Admitted>, AgentMessagingError> {
        let (_mutation, _cell, current) = self
            .lock_mutation_and_provider_generation(recipient, false)
            .await;
        if self.deleted_sessions.lock().await.contains(recipient) {
            return Err(AgentMessagingError::new(
                "not_found",
                "Recipient was deleted.",
            ));
        }
        let generation = current.as_deref().copied().flatten();
        let input_blocked = self
            .provider_input_state(recipient)
            .await
            .is_some_and(|input| {
                Some(input.generation) == generation && input.state != ProviderInputReadiness::Ready
            });
        if self.host_tasks_stopped() {
            return Err(AgentMessagingError::new(
                "shutting_down",
                "Live automation is shutting down.",
            ));
        }
        if mode == store::HostTaskMode::Queue {
            self.retire_closed_host_visits(recipient).await?;
        }
        let admission = store::with_db(|conn| {
            let Some(_status) = guard(input_blocked)
                .map_err(|error| AgentMessagingError::new("stale_claim", error))?
            else {
                return Ok(None);
            };
            if fence.generation != generation.unwrap_or(0) || !fence.permitted() {
                return Err(AgentMessagingError::new(
                    "stale_claim",
                    "Automation task permit expired before admission.",
                ));
            }
            store::admit_host_task(
                conn,
                (run_id, node),
                recipient,
                message,
                fence.generation,
                fence
                    .window(mode)
                    .map_err(|error| AgentMessagingError::new("stale_claim", error))?,
            )
            .map(Some)
        });
        drop(current);
        let admitted = match admission {
            Ok(Some(task)) => task,
            Ok(None) => return Ok(None),
            Err(error) if error.code == store::HOST_TASK_BUSY => {
                return if self.retire_closed_host_visits(recipient).await? {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            Err(error) => return Err(error),
        };
        self.host_task_fences
            .lock()
            .await
            .insert(admitted.record.id.clone(), fence);
        on_admitted();
        self.records
            .lock()
            .await
            .insert(admitted.record.id.clone(), admitted.record.clone());
        if !admitted.duplicate {
            self.notify_agent_mailbox(recipient, false).await;
        }
        Ok(Some(admitted))
    }

    /// Timeout may precede a worker's proven pre-write release. A dropped run
    /// may also have revoked its permit in Drop. The caller holds the mutation
    /// gate, so a live initializer cannot be between DB admission and permit
    /// registration. Returns whether any queued task was withdrawn.
    pub(super) async fn retire_closed_host_visits(
        &self,
        recipient: &str,
    ) -> Result<bool, AgentMessagingError> {
        let pending = store::with_db(|conn| store::pending_host_visits(conn, recipient))?;
        let mut retired = false;
        for id in pending {
            if self
                .host_task_fences
                .lock()
                .await
                .get(&id)
                .is_some_and(AutomationTaskFence::permitted)
            {
                continue;
            }
            retired |= self.withdraw_pending_host_task(&id).await?;
        }
        Ok(retired)
    }

    pub(crate) async fn check_automation_recipient(
        &self,
        recipient: &str,
    ) -> Result<(), AgentMessagingError> {
        if self.deleted_sessions.lock().await.contains(recipient) {
            return Err(AgentMessagingError::new(
                "not_found",
                "Recipient was deleted.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn expire_pending_host_task(
        &self,
        task_id: &str,
    ) -> Result<bool, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        self.withdraw_pending_host_task(task_id).await
    }

    // Caller holds mutation_lock. Never release a dispatching or uncertain owner.
    async fn withdraw_pending_host_task(&self, task_id: &str) -> Result<bool, AgentMessagingError> {
        self.close_automation_task_fence(task_id).await;
        let record = store::with_db(|conn| store::expire_pending_host_task(conn, task_id))?;
        let Some(record) = record else {
            return Ok(false);
        };
        let recipient = record.target_session_ids.first().cloned();
        self.records.lock().await.insert(task_id.to_owned(), record);
        if let Some(id) = recipient {
            self.notify_agent_mailbox(&id, false).await;
        }
        Ok(true)
    }

    pub(crate) async fn close_automation_task_fence(&self, task_id: &str) {
        if let Some(fence) = self.host_task_fences.lock().await.remove(task_id) {
            fence.close();
        }
    }

    /// Host-only informational delivery. Serialized with deletion and all other
    /// interaction mutations; canonical admission completes before cache updates.
    pub(crate) async fn admit_host_automation_message(
        &self,
        run_id: &str,
        node: &str,
        recipient: &str,
        message: &str,
    ) -> Result<store::Admitted, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient) {
            return Err(AgentMessagingError::new(
                "not_found",
                "Recipient was deleted.",
            ));
        }
        let generation = self
            .current_provider_input_generation(recipient)
            .await
            .unwrap_or(0);
        let admitted = store::with_db(|conn| {
            store::admit_host_automation_message(conn, run_id, node, recipient, message, generation)
        })?;
        self.records
            .lock()
            .await
            .insert(admitted.record.id.clone(), admitted.record.clone());
        if !admitted.duplicate {
            self.notify_agent_mailbox(recipient, false).await;
        }
        Ok(admitted)
    }

    /// Authorized v2 completion is atomic in storage and then updates both caches.
    pub async fn reply_agent_message(
        &self,
        sender: &str,
        request_id: &str,
        status: ReplyStatus,
        message: &str,
    ) -> Result<store::Replied, AgentMessagingError> {
        self.publish_agent_reply(sender, request_id, status, message, None)
            .await
    }

    /// Complete the exact persisted scheduler claim after a definite failure
    /// before provider submission, even if lease expiry allowed runtime replacement.
    /// The transaction still requires its token, stored generation, and dispatching
    /// ownership. Never recreate deleted state or convert uncertainty into a reply.
    pub async fn fail_agent_startup(
        &self,
        claim: &store::TaskClaim,
    ) -> Result<store::Replied, AgentMessagingError> {
        let recipient =
            claim.record.target_session_ids.first().ok_or_else(|| {
                AgentMessagingError::new("invalid_message", "Task has no recipient.")
            })?;
        self.publish_agent_reply(
            recipient,
            &claim.record.id,
            ReplyStatus::Failed,
            "",
            Some(claim),
        )
        .await
    }

    async fn publish_agent_reply(
        &self,
        sender: &str,
        request_id: &str,
        status: ReplyStatus,
        message: &str,
        claim: Option<&store::TaskClaim>,
    ) -> Result<store::Replied, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(sender) {
            return Err(AgentMessagingError::new(
                "unauthorized",
                "Reply sender was deleted.",
            ));
        }
        let replied = if let Some(claim) = claim {
            // Internal pre-submission settlement owns the captured DB claim,
            // not the replacement runtime. The transaction fences token reuse.
            store::with_db(|conn| store::reply_startup_failure(conn, claim))?
        } else {
            store::with_db(|conn| store::reply(conn, sender, request_id, status, message))?
        };
        self.cache_agent_reply(&replied).await;
        Ok(replied)
    }

    /// Update projections and wake recipients only after the reply commits.
    /// The caller holds mutation_lock, including automatic and recovered replies.
    pub(super) async fn cache_agent_reply(&self, replied: &store::Replied) {
        let mut records = self.records.lock().await;
        records.insert(replied.task.id.clone(), replied.task.clone());
        records.insert(replied.record.id.clone(), replied.record.clone());
        drop(records);
        self.replies
            .lock()
            .await
            .insert(replied.reply.request_id.clone(), replied.reply.clone());
        if !replied.duplicate {
            if replied.task.sender_session_id.is_none() {
                for recipient in &replied.task.target_session_ids {
                    self.notify_agent_mailbox(recipient, false).await;
                }
            }
            for recipient in &replied.record.target_session_ids {
                self.notify_agent_mailbox(recipient, false).await;
            }
        }
    }
}

impl InteractionState {
    /// Read a controller-owned durable mailbox after the control layer has
    /// authenticated and authorized its principal.
    pub(crate) async fn receive_controller_messages(
        &self,
        recipient: &str,
        cursor: Option<&str>,
        ack_cursor: Option<&str>,
        limit: u32,
    ) -> Result<wardian_core::agent_messaging::AgentMessagePage, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient) {
            return Err(AgentMessagingError::new(
                "unauthorized",
                "Receiver was deleted.",
            ));
        }
        store::with_db(|conn| store::receive(conn, recipient, cursor, ack_cursor, limit))
    }

    /// Check controller mailbox activity without advancing its durable cursor.
    pub(crate) async fn has_unacknowledged_controller_messages(
        &self,
        recipient: &str,
    ) -> Result<bool, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if self.deleted_sessions.lock().await.contains(recipient) {
            return Err(AgentMessagingError::new(
                "unauthorized",
                "Receiver was deleted.",
            ));
        }
        store::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM agent_message_availability a
                    LEFT JOIN agent_message_delivery d ON d.interaction_id=a.interaction_id
                    WHERE a.recipient=?1
                    AND a.sequence > COALESCE(
                        (SELECT sequence FROM agent_message_ack WHERE recipient=?1),0
                    )
                    AND (d.owner IS NULL OR d.owner IN ('stored','pending','receiver_available'))
                )",
                [recipient],
                |row| row.get(0),
            )?)
        })
    }
}

/// Test-only compatibility helpers for durable mailbox regression fixtures.
#[cfg(test)]
mod test_support {
    use super::*;

    impl InteractionState {
        pub(crate) async fn hold_mailbox_admission(&self) -> tokio::sync::OwnedMutexGuard<()> {
            self.mutation_lock.clone().lock_owned().await
        }

        pub(crate) async fn admit_host_automation_task_for_run(
            &self,
            run_id: &str,
            node: &str,
            recipient: &str,
            message: &str,
            fence: AutomationTaskFence,
            on_admitted: impl FnOnce() + Send,
        ) -> Result<store::Admitted, AgentMessagingError> {
            self.try_admit_host_automation_task_for_run(
                (run_id, node, store::HostTaskMode::Queue),
                recipient,
                message,
                fence,
                |_| Ok(Some(())),
                on_admitted,
            )
            .await
            .map(|task| task.expect("unconditional test admission"))
        }

        pub(crate) async fn admit_host_automation_task(
            &self,
            run_id: &str,
            node: &str,
            recipient: &str,
            message: &str,
            on_admitted: impl FnOnce() + Send,
        ) -> Result<store::Admitted, AgentMessagingError> {
            self.admit_host_automation_task_for_run(
                run_id,
                node,
                recipient,
                message,
                AutomationTaskFence::new(
                    self.current_provider_input_generation(recipient)
                        .await
                        .unwrap_or(0),
                    tokio::time::Instant::now() + std::time::Duration::from_secs(60),
                    None,
                ),
                on_admitted,
            )
            .await
        }

        /// Serialize receiver claims with deletion for legacy regression fixtures.
        pub(crate) async fn receive_agent_messages(
            &self,
            recipient: &str,
            cursor: Option<&str>,
            ack_cursor: Option<&str>,
            limit: u32,
        ) -> Result<wardian_core::agent_messaging::AgentMessagePage, AgentMessagingError> {
            let _mutation = self.mutation_lock.lock().await;
            if self.deleted_sessions.lock().await.contains(recipient) {
                return Err(AgentMessagingError::new(
                    "unauthorized",
                    "Receiver was deleted.",
                ));
            }
            store::with_db(|conn| store::receive(conn, recipient, cursor, ack_cursor, limit))
        }

        /// Read mailbox activity without claiming messages in legacy fixtures.
        pub(crate) async fn has_unacknowledged_agent_messages(
            &self,
            recipient: &str,
        ) -> Result<bool, AgentMessagingError> {
            let _mutation = self.mutation_lock.lock().await;
            if self.deleted_sessions.lock().await.contains(recipient) {
                return Err(AgentMessagingError::new(
                    "unauthorized",
                    "Receiver was deleted.",
                ));
            }
            store::with_db(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM agent_message_availability a
                        LEFT JOIN agent_message_delivery d ON d.interaction_id=a.interaction_id
                        WHERE a.recipient=?1
                        AND a.sequence > COALESCE(
                            (SELECT sequence FROM agent_message_ack WHERE recipient=?1),0
                        )
                        AND (d.owner IS NULL OR d.owner IN ('stored','pending','receiver_available'))
                    )",
                    [recipient],
                    |row| row.get(0),
                )?)
            })
        }

        /// Preserve test admission fixtures without exposing the originless API.
        pub(crate) async fn admit_agent_message(
            &self,
            admission: store::Admission<'_>,
        ) -> Result<store::Admitted, AgentMessagingError> {
            self.admit_agent_message_with_requester_origin(admission, None)
                .await
        }
    }
}

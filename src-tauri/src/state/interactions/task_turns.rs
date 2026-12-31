//! Provider-turn results are host observations, fenced before durable publication.

use super::*;
use wardian_core::agent_messaging::AgentMessagingError;
use wardian_core::db::agent_messaging as store;

impl InteractionState {
    /// Retire old conversation context after the lifecycle owner has joined its
    /// native transports. Admission after this boundary belongs to new work.
    pub async fn fence_agent_conversation_deliveries(
        &self,
        recipient: &str,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::fence_conversation_deliveries(conn, recipient))
    }

    /// Bind only an acknowledged native Codex task in the current incarnation.
    pub async fn bind_agent_task_turn(
        &self,
        claim: &store::TaskClaim,
        session: &str,
        turn: &str,
        admission_mode: &str,
    ) -> Result<store::TaskTurnBinding, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let recipient =
            claim.record.target_session_ids.first().ok_or_else(|| {
                AgentMessagingError::new("invalid_task", "Task has no recipient.")
            })?;
        self.validate_task_turn_generation(recipient, claim.generation)
            .await?;
        let binding = store::with_db(|conn| {
            store::bind_task_turn(conn, claim, "codex", session, turn, admission_mode)
        })?;
        self.notify_agent_mailbox(recipient, true).await;
        Ok(binding)
    }

    /// Preserve the exact claim's owned root before its input is submitted.
    /// Turn acknowledgement and automatic receipt validation remain separate.
    pub(crate) async fn prepare_agent_codex_task_root(
        &self,
        claim: &store::TaskClaim,
        recipient: &str,
        root: &str,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        self.validate_task_turn_generation(recipient, claim.generation)
            .await?;
        store::with_db(|conn| store::prepare_codex_task_root(conn, claim, root))
    }

    async fn validate_task_turn_generation(
        &self,
        recipient: &str,
        generation: u64,
    ) -> Result<(), AgentMessagingError> {
        if self.deleted_sessions.lock().await.contains(recipient)
            || self
                .current_provider_input_generation(recipient)
                .await
                .unwrap_or(0)
                != generation
        {
            return Err(AgentMessagingError::new(
                "stale_claim",
                "Task result belongs to a replaced or deleted runtime.",
            ));
        }
        Ok(())
    }

    /// Persist verified terminal evidence before attempting the atomic reply.
    /// A failed reply write leaves a recoverable outcome, never runnable work.
    pub async fn complete_agent_task_turn(
        &self,
        binding: &store::TaskTurnBinding,
        status: ReplyStatus,
        body: &str,
        receipt: Option<&store::TaskDeliveryReceipt>,
    ) -> Result<Option<store::Replied>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        if let Err(error) = self
            .validate_task_turn_generation(&binding.recipient, binding.generation)
            .await
        {
            let _ = store::with_db(|conn| store::mark_task_turn_uncertain(conn, binding));
            return Err(error);
        }
        // Requester deletion removes all message content. The observed
        // terminal turn can release its recipient but cannot publish a reply.
        let recorded = store::with_db(|conn| {
            if let Some(receipt) = receipt {
                store::record_task_delivery_receipt(conn, binding, receipt)?;
            }
            store::record_task_turn_outcome(conn, binding, status, body)
        });
        if let Err(error) = recorded {
            if error.code == "stale_binding"
                && store::with_db(|conn| store::close_detached_task_turn(conn, binding))?
            {
                self.notify_agent_mailbox(&binding.recipient, false).await;
            }
            return Err(error);
        }
        // The previous reply, if any, remains the task result. Queue waiters
        // need the terminal transition even when no reply will be published.
        self.notify_agent_mailbox(&binding.recipient, false).await;
        let replied = store::with_db(|conn| store::publish_task_turn_outcome(conn, binding))?;
        if let Some(replied) = &replied {
            self.cache_agent_reply(replied).await;
        } else {
            for information in store::with_db(|conn| store::task_turn_information(conn, binding))? {
                self.records
                    .lock()
                    .await
                    .insert(information.id.clone(), information.clone());
                for recipient in &information.target_session_ids {
                    self.notify_agent_mailbox(recipient, false).await;
                }
            }
        }
        Ok(replied)
    }

    /// Read the already committed informational notice and output for delivery
    /// through the normal conversation-bound information route.
    pub async fn agent_task_turn_information(
        &self,
        binding: &store::TaskTurnBinding,
    ) -> Result<Vec<InteractionRecord>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::task_turn_information(conn, binding))
    }

    /// Observation loss cannot produce a terminal reply or authorize replay.
    pub async fn mark_agent_task_turn_uncertain(
        &self,
        binding: &store::TaskTurnBinding,
    ) -> Result<(), AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        store::with_db(|conn| store::mark_task_turn_uncertain(conn, binding))
    }

    /// Recover already captured outcomes without consulting a new provider turn.
    pub async fn recover_agent_task_results(
        &self,
    ) -> Result<Vec<store::Replied>, AgentMessagingError> {
        let _mutation = self.mutation_lock.lock().await;
        let replies = store::with_db(store::recover_task_turn_outcomes)?;
        for replied in &replies {
            self.cache_agent_reply(replied).await;
        }
        Ok(replies)
    }
}

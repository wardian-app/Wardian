import type { QueueItem } from "../../types";

export function providerChoiceAcknowledgementUnresolved(item: QueueItem) {
  return Boolean(item.provider_choice_pending || (item.provider_choice_sent && !item.read));
}

export function providerChoiceRecorded(item: QueueItem) {
  return Boolean(item.provider_choice_pending || item.provider_choice_sent);
}

/** Only the current workflow or notification projection can identify a pending approval. */
export function queueItemHasPendingApproval(item: QueueItem) {
  return Boolean(item.automation_approval
    || (item.type === "approval_request" && item.notification_status === "awaiting_reply"));
}

export function queueItemNeedsAttention(item: QueueItem) {
  return queueItemHasPendingApproval(item) || providerChoiceAcknowledgementUnresolved(item);
}

/** Keep decisions and uncertain deliveries ahead of notification history. */
export function prioritizeQueueDecisions(items: QueueItem[]) {
  const attention: QueueItem[] = [];
  const history: QueueItem[] = [];
  for (const item of items) {
    (queueItemNeedsAttention(item) ? attention : history).push(item);
  }
  return attention.concat(history);
}

export function isClearableLegacyCompletion(item: QueueItem) {
  return !item.inbox_notification_id
    && !item.automation_approval
    && !providerChoiceAcknowledgementUnresolved(item)
    && (isProviderTurnNotice(item) || item.type === "automation_completed");
}

/** Backend-owned turn notices retain their identity through read/dismiss/replay. */
export function isProviderTurnNotice(item: QueueItem): boolean {
  return item.type === "agent_completed" || item.type === "agent_turn_ended";
}

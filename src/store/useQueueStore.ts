import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { QueueEventType, QueueFilterCategory, QueueItem, QueuePreferences } from "../types";
import { extractQueueContent, extractTerminalQueueContent } from "../utils/statusUtils";
import { AutomationTelemetryEvent } from "../types/automation";
import { DEFAULT_QUEUE_PREFERENCES, normalizeQueuePreferences, normalizeQueueSoundVolume } from "../features/queue/queueFilters";
import { dispatchQueueNotification } from "../features/queue/queueNotifications";
import { isClearableLegacyCompletion, isProviderTurnNotice, queueItemNeedsAttention } from "../features/queue/queueTriage";
import { parseProviderQuestionEvents } from "../features/queue/providerQuestions";

export const QUEUE_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000; // 7 days - future settings hook-in point
const SUMMARY_MAX_CHARS = 500;
const DEDUP_WINDOW_MS = 1_000;
let persistQueue: Promise<void> = Promise.resolve();
let queueMutationRevision = 0;
let inboxNotificationPageRevision = 0;
let loadItemsInFlight: Promise<void> | null = null;

type AutomationRunIdentity = {
  automation_id: string;
  automation_run_id: string;
};

interface QueueState {
  items: QueueItem[];
  inboxNotificationsTruncated: boolean;
  inboxNotificationsNextOffset: number | null;
  loadingMoreInboxNotifications: boolean;
  preferences: QueuePreferences;
  _agentBuffers: Record<string, string>;
  _automationLastOutput: Record<string, string>;
  _readNotificationIds: string[];
  _dismissedAutomationRuns: string[];

  loadItems: () => Promise<void>;
  loadMoreInboxNotifications: () => Promise<void>;
  loadPreferences: () => Promise<void>;
  resolveApprovalRequest: (item: QueueItem, choice: string) => Promise<void>;
  appendAgentEvent: (sessionId: string, data: Record<string, unknown>, agentName?: string) => void;
  appendAgentTerminalOutput: (sessionId: string, data: string, provider?: string) => void;
  hasAgentBufferedContent: (sessionId: string) => boolean;
  applyPersistedAgentCompletion: (
    item: QueueItem,
  ) => void;
  addActionNeeded: (
    sessionId: string,
    agentName: string,
    summary?: string | null,
    evidenceId?: string,
    evidenceSource?: QueueItem["evidence_source"],
    providerQuestion?: QueueItem["provider_question"],
  ) => void;
  trackAutomationNodeOutput: (event: AutomationTelemetryEvent) => void;
  addAutomationCompletion: (
    payload: {
      automation_id: string;
      run_instance_id?: string;
      status: "completed" | "failed";
      error?: string;
      summary?: string;
      automation_agent?: QueueItem["automation_agent"];
    },
    automationName?: string,
  ) => void;
  dismissItem: (id: string) => void;
  recordProviderChoiceSent: (id: string, choice: string) => void;
  markRead: (id: string) => void;
  markAllRead: () => void;
  clearRead: () => void;
  setEventVisible: (category: QueueFilterCategory, visible: boolean) => void;
  /** Show every category and every item, read or unread. */
  showAllEvents: () => void;
  setUnreadOnly: (unreadOnly: boolean) => void;
  setDesktopNotification: (eventType: QueueEventType, enabled: boolean) => void;
  setSoundNotification: (eventType: QueueEventType, enabled: boolean) => void;
  setSoundVolume: (volume: number) => void;
}

function automationRunKeyFromIdentity(identity: AutomationRunIdentity): string {
  return JSON.stringify([identity.automation_id, identity.automation_run_id]);
}

function automationRunIdentityFromKey(key: string): AutomationRunIdentity | undefined {
  try {
    const value: unknown = JSON.parse(key);
    if (!Array.isArray(value) || value.length !== 2 || value.some((part) => typeof part !== "string")) return undefined;
    return { automation_id: value[0], automation_run_id: value[1] };
  } catch {
    return undefined;
  }
}

function automationRunKey(item: QueueItem): string | undefined {
  if (item.type !== "automation_completed" || !item.automation_id || !item.automation_run_id) return undefined;
  return automationRunKeyFromIdentity({ automation_id: item.automation_id, automation_run_id: item.automation_run_id });
}

function automationDismissalMarker(key: string): QueueItem | undefined {
  const identity = automationRunIdentityFromKey(key);
  if (!identity) return undefined;
  return {
    id: `automation-dismissed:${identity.automation_id}:${identity.automation_run_id}`,
    type: "automation_completed",
    timestamp: Date.now(),
    read: true,
    dismissed: true,
    automation_id: identity.automation_id,
    automation_run_id: identity.automation_run_id,
  };
}

function persistItems(
  items: QueueItem[],
  readNotificationIds: string[] = [],
  dismissedAutomationRuns: string[] = [],
) {
  const legacyItems = items.filter(
    (item) => !item.inbox_notification_id && !item.automation_approval && !item.dismissed,
  ).map(({ restart_recovery: _evidence, ...item }) => item);
  const readNotificationAcknowledgements = new Set([
    ...readNotificationIds,
    ...items
      .filter((item) => item.type === "agent_update" && item.inbox_notification_id && item.read)
      .map((item) => item.inbox_notification_id!),
  ]);
  const acknowledgementItems = [...readNotificationAcknowledgements].map((notificationId) => ({
      id: `notification-read:${notificationId}`,
      type: "agent_update" as const,
      timestamp: Date.now(),
      read: true,
    inbox_notification_id: notificationId,
  }));
  const automationDismissalItems = dismissedAutomationRuns
    .map(automationDismissalMarker)
    .filter((item): item is QueueItem => item !== undefined);
  persistQueue = persistQueue
    .catch(() => undefined)
    .then(() => invoke("save_queue_items", {
      items: [...legacyItems, ...acknowledgementItems, ...automationDismissalItems],
    }).then(() => undefined, () => undefined));
}

function persistDismissedAgentCompletions(ids: string[]): Promise<boolean> {
  if (ids.length === 0) return Promise.resolve(true);
  const operation = persistQueue
    .catch(() => undefined)
    .then(() => invoke("dismiss_agent_completions", { ids }).then(() => true, () => false));
  persistQueue = operation.then(() => undefined);
  return operation;
}

function persistPreferences(preferences: QueuePreferences) {
  void invoke("save_queue_preferences", { preferences }).then(() => undefined, () => undefined);
}

interface InboxNotificationDto {
  id: string;
  kind: "update" | "approval";
  sender_session_id: string;
  status: "completed" | "awaiting_reply" | "expired";
  title: string;
  body: string;
  proposed_action?: string;
  risk?: string;
  choices: string[];
  expires_at?: string;
  created_at: string;
  decision?: { choice: string };
}

interface InboxNotificationListResult {
  notifications: InboxNotificationDto[];
  truncated: boolean;
  next_offset?: number | null;
}

async function loadInboxNotificationItems(
  readNotificationIds: Set<string>,
  offset?: number,
): Promise<{ items: QueueItem[]; truncated: boolean; nextOffset: number | null }> {
  try {
    const result = await invoke<InboxNotificationListResult>(
      "list_inbox_notifications",
      offset && offset > 0 ? { offset } : undefined,
    );
    const notifications = result.notifications;
    return {
      items: notifications.map((notification) => ({
        id: `notification:${notification.id}`,
        type: notification.kind === "approval" ? "approval_request" : "agent_update",
        timestamp: Date.parse(notification.created_at) || Date.now(),
        read: notification.kind === "update"
          ? readNotificationIds.has(notification.id)
          : notification.status !== "awaiting_reply",
        agent_session_id: notification.sender_session_id,
        notification_title: notification.title,
        inbox_notification_id: notification.id,
        notification_status: notification.status,
        summary: notification.body,
        proposed_action: notification.proposed_action,
        risk: notification.risk,
        approval_choices: notification.choices,
        approval_decision: notification.decision?.choice,
        expires_at: notification.expires_at,
      })),
      truncated: result.truncated,
      nextOffset: result.next_offset ?? null,
    };
  } catch {
    return { items: [], truncated: false, nextOffset: null };
  }
}

interface AutomationInboxApprovalDto {
  blueprint_id: string;
  blueprint_path: string;
  run_id: string;
  node: string;
  title: string;
  prompt: string;
  created_at?: string;
  automation_name?: string;
  automation_agent?: QueueItem["automation_agent"];
}

interface AutomationInboxTerminalDto {
  automation_id: string;
  run_instance_id: string;
  automation_name: string;
  status: "completed" | "failed";
  error?: string;
  summary?: string;
  updated_at?: string;
  automation_agent?: QueueItem["automation_agent"];
  restart_recovery?: QueueItem["restart_recovery"];
}

async function loadAutomationApprovalItems(): Promise<QueueItem[]> {
  try {
    const approvals = await invoke<AutomationInboxApprovalDto[]>("list_automation_inbox_approvals");
    return approvals.map((approval) => ({
      id: `automation-approval:${approval.blueprint_id}:${approval.run_id}:${approval.node}`,
      type: "approval_request",
      timestamp: approval.created_at ? Date.parse(approval.created_at) || Date.now() : Date.now(),
      read: false,
      automation_id: approval.blueprint_id,
      automation_run_id: approval.run_id,
      automation_name: approval.automation_name ?? approval.title,
      automation_agent: approval.automation_agent,
      notification_title: approval.title,
      summary: approval.prompt,
      proposed_action: "Continue this automation beyond its approval gate",
      risk: "The automation will execute the next authored steps after approval.",
      approval_choices: ["Approve", "Reject"],
      automation_approval: {
        blueprint_id: approval.blueprint_id,
        blueprint_path: approval.blueprint_path,
        run_id: approval.run_id,
        node: approval.node,
      },
    }));
  } catch {
    return [];
  }
}

async function loadAutomationTerminalItems(): Promise<QueueItem[]> {
  try {
    const terminalRuns = await invoke<AutomationInboxTerminalDto[]>("list_automation_inbox_terminal_runs");
    return terminalRuns.map((run) => ({
      id: `automation-completion:${run.automation_id}:${run.run_instance_id}`,
      type: "automation_completed",
      timestamp: run.updated_at ? Date.parse(run.updated_at) || Date.now() : Date.now(),
      read: false,
      automation_id: run.automation_id,
      automation_run_id: run.run_instance_id,
      automation_name: run.automation_name,
      automation_agent: run.automation_agent,
      restart_recovery: run.restart_recovery,
      status: run.status,
      error: run.error,
      summary: run.summary ? boundSummary(run.summary) : undefined,
    }));
  } catch {
    return [];
  }
}

function notifyForItem(item: QueueItem, preferences: QueuePreferences) {
  void dispatchQueueNotification(item, preferences);
}

function boundSummary(text: string): string {
  if (text.length <= SUMMARY_MAX_CHARS) return text;
  const marker = "\n...\n";
  const available = SUMMARY_MAX_CHARS - marker.length;
  const headLength = Math.ceil(available * 0.72);
  const tailLength = available - headLength;
  return `${text.slice(0, headLength)}${marker}${text.slice(-tailLength)}`;
}

function isProviderScopedEvidence(evidenceSource: QueueItem["evidence_source"] | undefined) {
  return evidenceSource === "provider_runtime";
}

function matchesActionNeededEvidence(
  item: QueueItem,
  sessionId: string,
  evidenceId: string,
  evidenceSource: QueueItem["evidence_source"] | undefined,
) {
  if (item.type !== "action_needed") return false;
  if (item.evidence_id !== evidenceId || item.evidence_source !== evidenceSource) return false;
  if (isProviderScopedEvidence(evidenceSource)) return item.agent_session_id === sessionId;
  return true;
}

export const useQueueStore = create<QueueState>((set, get) => ({
  items: [],
  inboxNotificationsTruncated: false,
  inboxNotificationsNextOffset: null,
  loadingMoreInboxNotifications: false,
  preferences: DEFAULT_QUEUE_PREFERENCES,
  _agentBuffers: {},
  _automationLastOutput: {},
  _readNotificationIds: [],
  _dismissedAutomationRuns: [],

  loadItems() {
    if (loadItemsInFlight) return loadItemsInFlight;

    const request = (async () => {
      try {
        const loadRevision = queueMutationRevision;
        await persistQueue;
        if (loadRevision !== queueMutationRevision) return;
        const raw = await invoke<QueueItem[]>("load_queue_items");
        const cutoff = Date.now() - QUEUE_MAX_AGE_MS;
        const persistedItems = (Array.isArray(raw) ? raw : []).filter((i) =>
          i.timestamp > cutoff && !(isProviderTurnNotice(i) && i.dismissed),
        );
        const readNotificationIds = new Set(
          persistedItems
            .filter((item) => item.type === "agent_update" && item.read && item.inbox_notification_id)
            .map((item) => item.inbox_notification_id!),
        );
        const dismissedAutomationRuns = persistedItems
          .filter((item) => item.dismissed)
          .map(automationRunKey)
          .filter((key): key is string => key !== undefined);
        const legacyItems = persistedItems.filter(
          (item) => !item.inbox_notification_id && !item.automation_approval && !item.dismissed,
        );
        const [notificationResult, automationApprovals, automationTerminals] = await Promise.all([
          loadInboxNotificationItems(readNotificationIds),
          loadAutomationApprovalItems(),
          loadAutomationTerminalItems(),
        ]);
        const persistedAutomationRuns = new Set(
          persistedItems
            .filter((item) => !item.inbox_notification_id && !item.automation_approval)
            .map(automationRunKey)
            .filter((key): key is string => key !== undefined),
        );
        const reconciledTerminals = automationTerminals.filter((item) => {
          const key = automationRunKey(item);
          return !key || !persistedAutomationRuns.has(key);
        });
        const items = [...notificationResult.items, ...automationApprovals, ...reconciledTerminals, ...legacyItems]
          .sort((left, right) => right.timestamp - left.timestamp);
        if (loadRevision !== queueMutationRevision) return;
        inboxNotificationPageRevision += 1;
        set({
          items,
          inboxNotificationsTruncated: notificationResult.truncated,
          inboxNotificationsNextOffset: notificationResult.nextOffset,
          _readNotificationIds: [...readNotificationIds],
          _dismissedAutomationRuns: [...new Set(dismissedAutomationRuns)],
        });
        if (reconciledTerminals.length > 0) {
          persistItems(items, [...readNotificationIds], dismissedAutomationRuns);
        }
      } catch {
        // First run or unavailable: leave items empty.
      }
    })();
    loadItemsInFlight = request;
    void request.then(
      () => {
        if (loadItemsInFlight === request) loadItemsInFlight = null;
      },
      () => {
        if (loadItemsInFlight === request) loadItemsInFlight = null;
      },
    );
    return request;
  },

  async loadMoreInboxNotifications() {
    const offset = get().inboxNotificationsNextOffset;
    if (offset === null || get().loadingMoreInboxNotifications) return;
    const pageRevision = inboxNotificationPageRevision;
    const mutationRevision = queueMutationRevision;
    set({ loadingMoreInboxNotifications: true });
    try {
      const readNotificationIds = new Set(get()._readNotificationIds);
      const page = await loadInboxNotificationItems(readNotificationIds, offset);
      // The first page can also include older pending approvals. A late page
      // must not reopen a decision that changed during loading.
      if (pageRevision !== inboxNotificationPageRevision || mutationRevision !== queueMutationRevision) return;
      set((state) => {
        const existing = new Map(
          state.items
            .filter((item) => item.inbox_notification_id)
            .map((item) => [item.inbox_notification_id!, item]),
        );
        for (const item of page.items) existing.set(item.inbox_notification_id!, item);
        const nonNotifications = state.items.filter((item) => !item.inbox_notification_id);
        return {
          items: [...nonNotifications, ...existing.values()].sort((left, right) => right.timestamp - left.timestamp),
          inboxNotificationsTruncated: page.truncated,
          inboxNotificationsNextOffset: page.nextOffset,
        };
      });
    } finally {
      set({ loadingMoreInboxNotifications: false });
    }
  },

  async loadPreferences() {
    try {
      const raw = await invoke<QueuePreferences>("load_queue_preferences");
      set({ preferences: normalizeQueuePreferences(raw) });
    } catch {
      set({ preferences: DEFAULT_QUEUE_PREFERENCES });
    }
  },

  async resolveApprovalRequest(item, choice) {
    const notificationId = item.automation_approval ? undefined : item.inbox_notification_id;
    if (item.automation_approval) {
      await invoke("automation_approve", {
        blueprintId: item.automation_approval.blueprint_id,
        runId: item.automation_approval.run_id,
        blueprintPath: item.automation_approval.blueprint_path,
        node: item.automation_approval.node,
        granted: choice === "Approve",
        actor: "user",
        note: null,
      });
    } else if (notificationId) {
      await invoke("resolve_inbox_notification", { notificationId, choice });
    } else {
      return get().loadItems();
    }

    queueMutationRevision += 1;
    if (notificationId) {
      set((state) => ({
        items: state.items.map((candidate) => candidate.inbox_notification_id === notificationId
          ? { ...candidate, notification_status: "completed", approval_decision: choice, read: true }
          : candidate),
      }));
    }
    // A first-page request already in flight may have read the open decision.
    // Allow it to settle, then load again after the successful mutation.
    await loadItemsInFlight;
    await get().loadItems();
  },

  appendAgentEvent(sessionId, data, agentName) {
    const providerQuestions = parseProviderQuestionEvents(sessionId, data);
    if (providerQuestions.length > 0) {
      const resolvedAgentName = agentName
        ?? get().items.find((item) => item.agent_session_id === sessionId)?.agent_name
        ?? sessionId;
      for (const providerQuestion of providerQuestions) {
        get().addActionNeeded(
          sessionId,
          resolvedAgentName,
          providerQuestion.summary,
          providerQuestion.evidence_id,
          "provider_runtime",
          providerQuestion.question,
        );
      }
      return;
    }

    const { text, isToolCall } = extractQueueContent(data);
    if (isToolCall) {
      set((s) => ({ _agentBuffers: { ...s._agentBuffers, [sessionId]: "" } }));
    } else if (text) {
      set((s) => ({
        _agentBuffers: {
          ...s._agentBuffers,
          [sessionId]: boundSummary((s._agentBuffers[sessionId] ?? "") + text),
        },
      }));
    }
  },

  appendAgentTerminalOutput(sessionId, data, provider) {
    if (provider && provider !== "opencode") return;

    const text = extractTerminalQueueContent(data);
    if (!text) return;
    const boundedText = boundSummary(text);
    set((s) => ({
      _agentBuffers: {
        ...s._agentBuffers,
        [sessionId]: boundedText,
      },
    }));
  },

  hasAgentBufferedContent(sessionId) {
    return (get()._agentBuffers[sessionId] ?? "").trim().length > 0;
  },

  applyPersistedAgentCompletion(item) {
    const sessionId = item.agent_session_id;
    if (!isProviderTurnNotice(item) || item.dismissed || !sessionId) return;
    if (get().items.some((current) => current.id === item.id)) {
      if (item.type === "agent_completed") {
        set((state) => ({ _agentBuffers: { ...state._agentBuffers, [sessionId]: "" } }));
      }
      return;
    }
    queueMutationRevision += 1;
    set((state) => ({
      items: [item, ...state.items],
      _agentBuffers: item.type === "agent_completed"
        ? { ...state._agentBuffers, [sessionId]: "" } : state._agentBuffers,
    }));
    notifyForItem(item, get().preferences);
  },

  addActionNeeded(sessionId, agentName, summary, evidenceId, evidenceSource, providerQuestion) {
    const { items, _agentBuffers } = get();
    const recent = items.find((i) => {
      if (evidenceId) return matchesActionNeededEvidence(i, sessionId, evidenceId, evidenceSource);
      return i.type === "action_needed" && i.agent_session_id === sessionId && Date.now() - i.timestamp < DEDUP_WINDOW_MS;
    });
    if (recent) return;

    const explicitSummary = summary?.trim();
    const bufferedSummary = (_agentBuffers[sessionId] ?? "").trim();
    const isGenericSummary = !explicitSummary || /^action needed$/i.test(explicitSummary);
    const itemSummary = isGenericSummary ? (bufferedSummary || explicitSummary || "Action required") : explicitSummary;
    const item: QueueItem = {
      id: crypto.randomUUID(),
      type: "action_needed",
      timestamp: Date.now(),
      read: false,
      agent_session_id: sessionId,
      agent_name: agentName,
      summary: boundSummary(itemSummary),
      evidence_id: evidenceId,
      evidence_source: evidenceSource,
      provider_question: providerQuestion,
    };

    queueMutationRevision += 1;
    set((s) => {
      const next = [item, ...s.items];
      persistItems(next, s._readNotificationIds, s._dismissedAutomationRuns);
      notifyForItem(item, s.preferences);
      return { items: next, _agentBuffers: { ...s._agentBuffers, [sessionId]: "" } };
    });
  },

  trackAutomationNodeOutput(event) {
    if (event.status !== "completed") return;
    const output = event.output as Record<string, unknown> | undefined;
    const text = typeof output?.text === "string" ? output.text : undefined;
    if (text) {
      set((s) => ({ _automationLastOutput: { ...s._automationLastOutput, [event.automation_id]: text } }));
    }
  },

  addAutomationCompletion(payload, automationName) {
    const { automation_id, run_instance_id, status, error } = payload;
    const existing = get().items.find(
      (item) => item.type === "automation_completed"
        && item.automation_id === automation_id
        && item.automation_run_id === run_instance_id,
    );
    if (existing) return;
    const automationKey = run_instance_id
      ? automationRunKeyFromIdentity({ automation_id, automation_run_id: run_instance_id })
      : undefined;
    if (automationKey && get()._dismissedAutomationRuns.includes(automationKey)) return;
    const trackedOutput = get()._automationLastOutput[automation_id];
    const summary = payload.summary?.trim() || trackedOutput?.trim();
    const item: QueueItem = {
      id: crypto.randomUUID(),
      type: "automation_completed",
      timestamp: Date.now(),
      read: false,
      automation_id,
      automation_run_id: run_instance_id,
      automation_name: automationName ?? automation_id,
      automation_agent: payload.automation_agent,
      status,
      error,
      summary: summary ? boundSummary(summary) : undefined,
    };

    queueMutationRevision += 1;
    set((s) => {
      const next = [
        item,
        ...s.items.filter((existingItem) => !(
          existingItem.automation_approval
          && existingItem.automation_approval.blueprint_id === automation_id
          && existingItem.automation_approval.run_id === run_instance_id
        )),
      ];
      persistItems(next, s._readNotificationIds, s._dismissedAutomationRuns);
      notifyForItem(item, s.preferences);
      return {
        items: next,
        _automationLastOutput: { ...s._automationLastOutput, [automation_id]: "" },
      };
    });
  },

  dismissItem(id) {
    set((s) => {
      const item = s.items.find((candidate) => candidate.id === id);
      if (item && queueItemNeedsAttention(item)) return {};
      if (item && isProviderTurnNotice(item)) {
        void persistDismissedAgentCompletions([id]).then((persisted) => {
          if (persisted) return;
          queueMutationRevision += 1;
          set((state) => state.items.some((current) => current.id === id)
            ? {}
            : { items: [item, ...state.items].sort((left, right) => right.timestamp - left.timestamp) });
        });
      }
      queueMutationRevision += 1;
      const automationKey = item ? automationRunKey(item) : undefined;
      const dismissedAutomationRuns = automationKey
        ? [...new Set([...s._dismissedAutomationRuns, automationKey])]
        : s._dismissedAutomationRuns;
      const next = s.items.filter((i) => i.id !== id);
      persistItems(next, s._readNotificationIds, dismissedAutomationRuns);
      return { items: next, _dismissedAutomationRuns: dismissedAutomationRuns };
    });
  },

  recordProviderChoiceSent(id, choice) {
    queueMutationRevision += 1;
    set((s) => {
      const next = s.items.map((item) => (
        item.id === id ? { ...item, provider_choice_sent: choice } : item
      ));
      persistItems(next, s._readNotificationIds, s._dismissedAutomationRuns);
      return { items: next };
    });
  },

  markRead(id) {
    queueMutationRevision += 1;
    set((s) => {
      const next = s.items.map((i) => (i.id === id ? { ...i, read: true } : i));
      const notificationId = s.items.find((item) => item.id === id)?.inbox_notification_id;
      const readNotificationIds = notificationId
        ? [...new Set([...s._readNotificationIds, notificationId])]
        : s._readNotificationIds;
      persistItems(next, readNotificationIds, s._dismissedAutomationRuns);
      return { items: next, _readNotificationIds: readNotificationIds };
    });
  },

  markAllRead() {
    queueMutationRevision += 1;
    set((s) => {
      const next = s.items.map((i) => (queueItemNeedsAttention(i) ? i : { ...i, read: true }));
      const readNotificationIds = [...new Set([
        ...s._readNotificationIds,
        ...next
          .filter((item) => item.type === "agent_update" && item.inbox_notification_id && item.read)
          .map((item) => item.inbox_notification_id!),
      ])];
      persistItems(next, readNotificationIds, s._dismissedAutomationRuns);
      return { items: next, _readNotificationIds: readNotificationIds };
    });
  },

  clearRead() {
    queueMutationRevision += 1;
    set((s) => {
      const dismissedAutomationRuns = new Set(s._dismissedAutomationRuns);
      const removedAgentCompletions: QueueItem[] = [];
      const next = s.items.filter((item) => {
        if (!(item.read && isClearableLegacyCompletion(item))) return true;
        if (isProviderTurnNotice(item)) removedAgentCompletions.push(item);
        const automationKey = automationRunKey(item);
        if (automationKey) dismissedAutomationRuns.add(automationKey);
        return false;
      });
      void persistDismissedAgentCompletions(removedAgentCompletions.map((item) => item.id))
        .then((persisted) => {
          if (persisted) return;
          queueMutationRevision += 1;
          set((state) => ({
            items: [...state.items, ...removedAgentCompletions]
              .filter((item, index, all) => all.findIndex((candidate) => candidate.id === item.id) === index)
              .sort((left, right) => right.timestamp - left.timestamp),
          }));
        });
      const dismissed = [...dismissedAutomationRuns];
      persistItems(next, s._readNotificationIds, dismissed);
      return { items: next, _dismissedAutomationRuns: dismissed };
    });
  },

  setEventVisible(category, visible) {
    set((s) => {
      const preferences = {
        ...s.preferences,
        visible_event_types: { ...s.preferences.visible_event_types, [category]: visible },
      };
      persistPreferences(preferences);
      return { preferences };
    });
  },

  showAllEvents() {
    set((s) => {
      const preferences = {
        ...s.preferences,
        visible_event_types: DEFAULT_QUEUE_PREFERENCES.visible_event_types,
        unread_only: false,
      };
      persistPreferences(preferences);
      return { preferences };
    });
  },

  setUnreadOnly(unreadOnly) {
    set((s) => {
      const preferences = { ...s.preferences, unread_only: unreadOnly };
      persistPreferences(preferences);
      return { preferences };
    });
  },

  setDesktopNotification(eventType, enabled) {
    set((s) => {
      const preferences = {
        ...s.preferences,
        desktop_notifications: { ...s.preferences.desktop_notifications, [eventType]: enabled },
      };
      persistPreferences(preferences);
      return { preferences };
    });
  },

  setSoundNotification(eventType, enabled) {
    set((s) => {
      const preferences = {
        ...s.preferences,
        sound_notifications: { ...s.preferences.sound_notifications, [eventType]: enabled },
      };
      persistPreferences(preferences);
      return { preferences };
    });
  },

  setSoundVolume(volume) {
    set((s) => {
      const preferences = {
        ...s.preferences,
        sound_volume: normalizeQueueSoundVolume(volume),
      };
      persistPreferences(preferences);
      return { preferences };
    });
  },
}));

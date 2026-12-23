import type { QueueEventType, QueueFilterCategory, QueueItem, QueuePreferences } from "../../types";
import { queueItemNeedsAttention } from "./queueTriage";

export const QUEUE_EVENT_LABELS: Record<QueueEventType, string> = {
  action_needed: "Action required",
  agent_completed: "Agent completions",
  automation_completed: "Automation completions",
  automation_failed: "Automation failures",
};

export const QUEUE_EVENT_TYPES: QueueEventType[] = [
  "action_needed",
  "agent_completed",
  "automation_completed",
  "automation_failed",
];

/** Inbox filter categories in display order, grouped by who the item is from or for. */
export const QUEUE_FILTER_GROUPS: readonly { label: string; categories: readonly QueueFilterCategory[] }[] = [
  { label: "Needs you", categories: ["action_needed", "approval_request"] },
  { label: "Agents", categories: ["agent_completed", "agent_update"] },
  { label: "Automations", categories: ["automation_completed", "automation_failed"] },
];

export const QUEUE_FILTER_CATEGORIES: readonly QueueFilterCategory[] = QUEUE_FILTER_GROUPS.flatMap((group) => group.categories);

export const QUEUE_FILTER_LABELS: Record<QueueFilterCategory, string> = {
  ...QUEUE_EVENT_LABELS,
  approval_request: "Approvals",
  agent_update: "Agent updates",
};

const ALL_CATEGORIES_VISIBLE = Object.fromEntries(
  QUEUE_FILTER_CATEGORIES.map((category) => [category, true]),
) as Record<QueueFilterCategory, boolean>;

export const DEFAULT_QUEUE_SOUND_VOLUME = 0.5;

export const DEFAULT_QUEUE_PREFERENCES: QueuePreferences = {
  visible_event_types: ALL_CATEGORIES_VISIBLE,
  unread_only: false,
  desktop_notifications: {
    action_needed: true,
    agent_completed: false,
    automation_completed: false,
    automation_failed: false,
  },
  sound_notifications: {
    action_needed: true,
    agent_completed: false,
    automation_completed: false,
    automation_failed: false,
  },
  sound_volume: DEFAULT_QUEUE_SOUND_VOLUME,
};

function normalizeEventRecord(value: unknown, fallback: Record<QueueEventType, boolean>) {
  const source = value && typeof value === "object" ? value as Partial<Record<QueueEventType, unknown>> : {};
  return QUEUE_EVENT_TYPES.reduce<Record<QueueEventType, boolean>>((record, type) => {
    record[type] = typeof source[type] === "boolean" ? source[type] : fallback[type];
    return record;
  }, { ...fallback });
}

/** Filter visibility for every category; a choice for a retired category is ignored. */
function normalizeVisibleCategories(value: unknown): Record<QueueFilterCategory, boolean> {
  const source = value && typeof value === "object" ? value as Partial<Record<QueueFilterCategory, unknown>> : {};
  const visible = { ...ALL_CATEGORIES_VISIBLE };
  for (const category of QUEUE_FILTER_CATEGORIES) {
    const saved = source[category];
    if (typeof saved === "boolean") visible[category] = saved;
  }
  return visible;
}

export function normalizeQueueSoundVolume(value: unknown) {
  if (typeof value !== "number" || !Number.isFinite(value)) return DEFAULT_QUEUE_SOUND_VOLUME;
  return Math.min(1, Math.max(0, value));
}

export function normalizeQueuePreferences(value: unknown): QueuePreferences {
  const source = value && typeof value === "object" ? value as Partial<QueuePreferences> : {};
  return {
    visible_event_types: normalizeVisibleCategories(source.visible_event_types),
    unread_only: source.unread_only === true,
    desktop_notifications: normalizeEventRecord(
      source.desktop_notifications,
      DEFAULT_QUEUE_PREFERENCES.desktop_notifications,
    ),
    sound_notifications: normalizeEventRecord(
      source.sound_notifications,
      DEFAULT_QUEUE_PREFERENCES.sound_notifications,
    ),
    sound_volume: normalizeQueueSoundVolume(source.sound_volume),
  };
}

/** The alert class an item raises; its filter category may be narrower. */
export function queueEventTypeForItem(item: QueueItem): QueueEventType {
  if (item.type === "agent_update" || item.type === "agent_turn_ended") return "agent_completed";
  if (item.type === "approval_request") return "action_needed";
  if (item.type === "automation_completed" && item.status === "failed") return "automation_failed";
  return item.type;
}

export function queueFilterCategoryForItem(item: QueueItem): QueueFilterCategory {
  // A Claude turn-ended notice is how an interactive Claude turn finishes; it
  // filters with completions while its card keeps "Outcome unverified".
  if (item.type === "approval_request" || item.type === "agent_update") return item.type;
  return queueEventTypeForItem(item);
}

/** Whether an item passes the category and unread filters. */
export function queueItemIsVisible(item: QueueItem, preferences: QueuePreferences): boolean {
  if (preferences.unread_only && item.read && !queueItemNeedsAttention(item)) return false;
  return preferences.visible_event_types[queueFilterCategoryForItem(item)];
}

/**
 * Whether an item matches every word of a search, case-insensitively, across
 * its title, agent or automation name, summary and error.
 */
export function queueItemMatchesSearch(item: QueueItem, query: string, agentName?: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const haystack = [item.notification_title, item.agent_name, agentName, item.automation_agent?.name, item.automation_name, item.summary, item.error]
    .filter(Boolean).join("\n").toLowerCase();
  return words.every((word) => haystack.includes(word));
}

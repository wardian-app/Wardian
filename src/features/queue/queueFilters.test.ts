import { describe, expect, it } from "vitest";
import {
  DEFAULT_QUEUE_PREFERENCES,
  QUEUE_FILTER_CATEGORIES,
  normalizeQueuePreferences,
  queueEventTypeForItem,
  queueFilterCategoryForItem,
  queueItemIsVisible,
  queueItemMatchesSearch,
} from "./queueFilters";
import type { QueueItem, QueuePreferences } from "../../types";

const preferences: QueuePreferences = {
  visible_event_types: { ...DEFAULT_QUEUE_PREFERENCES.visible_event_types, automation_completed: false },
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
  sound_volume: 0.5,
};

describe("queueFilters", () => {
  it("native turn-ended notices alert like completions but filter on their own", () => {
    const item: QueueItem = { id: "ended", type: "agent_turn_ended", timestamp: 1, read: false };
    expect(queueEventTypeForItem(item)).toBe("agent_completed");
    expect(queueFilterCategoryForItem(item)).toBe("agent_turn_ended");
    expect(queueItemIsVisible(item, { ...preferences, visible_event_types: {
      ...preferences.visible_event_types, agent_completed: false,
    } })).toBe(true);
    expect(queueItemIsVisible(item, { ...preferences, visible_event_types: {
      ...preferences.visible_event_types, agent_turn_ended: false,
    } })).toBe(false);
  });

  it("gives every Inbox item type a filter category of its own", () => {
    const types: QueueItem["type"][] = ["action_needed", "agent_completed", "agent_turn_ended", "automation_completed", "agent_update", "approval_request"];
    const categories = new Set([
      ...types.map((type) => queueFilterCategoryForItem({ id: type, type, timestamp: 1, read: false })),
      queueFilterCategoryForItem({ id: "failed", type: "automation_completed", status: "failed", timestamp: 1, read: false }),
    ]);
    expect([...categories].sort()).toEqual([...QUEUE_FILTER_CATEGORIES].sort());
  });

  it("can hide updates and approvals, which earlier filters could not", () => {
    const hidden = { ...preferences, visible_event_types: {
      ...preferences.visible_event_types, agent_update: false, approval_request: false,
    } };
    expect(queueItemIsVisible({ id: "u", type: "agent_update", timestamp: 1, read: false }, hidden)).toBe(false);
    expect(queueItemIsVisible({ id: "a", type: "approval_request", timestamp: 1, read: false }, hidden)).toBe(false);
  });

  it("shows only unread items when asked", () => {
    const unread = { ...preferences, unread_only: true };
    expect(queueItemIsVisible({ id: "r", type: "action_needed", timestamp: 1, read: true }, unread)).toBe(false);
    expect(queueItemIsVisible({ id: "n", type: "action_needed", timestamp: 1, read: false }, unread)).toBe(true);
  });

  it("migrates saved filters: turn-ended notices inherit agent completions; updates and approvals stay visible", () => {
    const migrated = normalizeQueuePreferences({ visible_event_types: { agent_completed: false } });
    expect(migrated.visible_event_types).toMatchObject({
      agent_completed: false, agent_turn_ended: false, agent_update: true, approval_request: true,
    });
    expect(migrated.unread_only).toBe(false);
    expect(normalizeQueuePreferences({ visible_event_types: { agent_completed: false, agent_turn_ended: true } })
      .visible_event_types.agent_turn_ended).toBe(true);
  });

  it("matches every search word across title, names, summary and error", () => {
    const item: QueueItem = { id: "s", type: "automation_completed", status: "failed", timestamp: 1, read: false,
      automation_name: "Nightly Release", summary: "Packaging step", error: "Signing key expired" };
    expect(queueItemMatchesSearch(item, "")).toBe(true);
    expect(queueItemMatchesSearch(item, "release SIGNING")).toBe(true);
    expect(queueItemMatchesSearch(item, "release deploy")).toBe(false);
    const update: QueueItem = { id: "u", type: "agent_update", timestamp: 1, read: false, agent_session_id: "a1", summary: "Migration halfway" };
    expect(queueItemMatchesSearch(update, "reviewer")).toBe(false);
    expect(queueItemMatchesSearch(update, "reviewer", "Reviewer")).toBe(true);
  });
  it("maps failed automations to the automation_failed filter key", () => {
    expect(queueEventTypeForItem({
      id: "wf-failed",
      type: "automation_completed",
      timestamp: Date.now(),
      read: false,
      status: "failed",
    })).toBe("automation_failed");
  });

  it("keeps completed automations separate from failed automations", () => {
    expect(queueEventTypeForItem({
      id: "wf-completed",
      type: "automation_completed",
      timestamp: Date.now(),
      read: false,
      status: "completed",
    })).toBe("automation_completed");
  });

  it("filters queue items by persisted visible event preferences", () => {
    expect(queueItemIsVisible({
      id: "action",
      type: "action_needed",
      timestamp: Date.now(),
      read: false,
    }, preferences)).toBe(true);

    expect(queueItemIsVisible({
      id: "automation",
      type: "automation_completed",
      timestamp: Date.now(),
      read: false,
      status: "completed",
    }, preferences)).toBe(false);
  });

  it("defaults sound volume to 50 percent and clamps persisted values", () => {
    expect(normalizeQueuePreferences({}).sound_volume).toBe(0.5);
    expect(normalizeQueuePreferences({ sound_volume: 0.8 }).sound_volume).toBe(0.8);
    expect(normalizeQueuePreferences({ sound_volume: -1 }).sound_volume).toBe(0);
    expect(normalizeQueuePreferences({ sound_volume: 2 }).sound_volume).toBe(1);
  });
});

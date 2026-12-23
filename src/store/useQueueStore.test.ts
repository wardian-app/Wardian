import { notificationPage } from "../test/pageFixtures";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore } from "./useQueueStore";
import { normalizeQueuePreferences } from "../features/queue/queueFilters";
import type { QueueItem } from "../types";

const mockInvoke = vi.mocked(invoke);

function resetStore() {
  useQueueStore.setState({
    items: [],
    inboxNotificationsTruncated: false,
    inboxNotificationsNextOffset: null,
    loadingMoreInboxNotifications: false,
    _agentBuffers: {},
    _automationLastOutput: {},
    _readNotificationIds: [],
    _dismissedAutomationRuns: [],
    preferences: normalizeQueuePreferences({}),
  });
}

function completionItem(sessionId: string, agentName: string, summary: string, evidenceId: string): QueueItem {
  return {
    id: `agent-completed:${sessionId}:${evidenceId}`,
    type: "agent_completed",
    timestamp: 123,
    read: false,
    agent_session_id: sessionId,
    agent_name: agentName,
    summary,
    response_text: summary,
    evidence_id: evidenceId,
    evidence_source: "provider_runtime",
  };
}

describe("native turn-ended persisted notices", () => {
  beforeEach(() => { resetStore(); mockInvoke.mockResolvedValue([]); });

  it("deduplicates without consuming the next prompt's live buffer", () => {
    const item: QueueItem = {
      ...completionItem("agent-1", "Example", "Outcome unverified\nExact answer", "turn-A"),
      id: "agent-turn-ended:agent-1:launch:provider:turn-A",
      type: "agent_turn_ended", turn_outcome: "unknown",
    };
    useQueueStore.setState({ _agentBuffers: { "agent-1": "New turn is already running" } });
    useQueueStore.getState().applyPersistedAgentCompletion(item);
    useQueueStore.getState().applyPersistedAgentCompletion(item);
    expect(useQueueStore.getState().items).toEqual([item]);
    expect(useQueueStore.getState()._agentBuffers["agent-1"]).toBe("New turn is already running");
  });

  it("ignores a dismissed replay", () => {
    useQueueStore.getState().applyPersistedAgentCompletion({
      ...completionItem("agent-1", "Example", "Old answer", "turn-A"),
      type: "agent_turn_ended", dismissed: true,
    });
    expect(useQueueStore.getState().items).toEqual([]);
  });
});

describe("useQueueStore - preferences", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("defaults queue filters to all event types and alerts only to action needed", () => {
    const { preferences } = useQueueStore.getState();

    expect(preferences.visible_event_types).toEqual({
      action_needed: true,
      approval_request: true,
      agent_completed: true,
      agent_update: true,
      automation_completed: true,
      automation_failed: true,
    });
    expect(preferences.unread_only).toBe(false);
    expect(preferences.desktop_notifications).toEqual({
      action_needed: true,
      agent_completed: false,
      automation_completed: false,
      automation_failed: false,
    });
    expect(preferences.sound_notifications).toEqual({
      action_needed: true,
      agent_completed: false,
      automation_completed: false,
      automation_failed: false,
    });
    expect(preferences.sound_volume).toBe(0.5);
  });

  it("loads persisted queue preferences and merges missing event keys with defaults", async () => {
    mockInvoke.mockImplementation((cmd) => {
      if (cmd === "load_queue_preferences") {
        return Promise.resolve({
          visible_event_types: { agent_completed: false },
          desktop_notifications: { automation_failed: true },
          sound_notifications: { action_needed: false },
          sound_volume: 0.75,
        });
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadPreferences();

    expect(useQueueStore.getState().preferences.visible_event_types).toEqual({
      action_needed: true,
      approval_request: true,
      agent_completed: false,
      agent_update: true,
      automation_completed: true,
      automation_failed: true,
    });
    expect(useQueueStore.getState().preferences.desktop_notifications.automation_failed).toBe(true);
    expect(useQueueStore.getState().preferences.sound_notifications.action_needed).toBe(false);
    expect(useQueueStore.getState().preferences.sound_volume).toBe(0.75);
  });

  it("persists filter and alert preference changes", () => {
    useQueueStore.getState().setEventVisible("automation_completed", false);
    useQueueStore.getState().setDesktopNotification("automation_failed", true);
    useQueueStore.getState().setSoundNotification("action_needed", false);
    useQueueStore.getState().setSoundVolume(0.75);

    const { preferences } = useQueueStore.getState();
    expect(preferences.visible_event_types.automation_completed).toBe(false);
    expect(preferences.desktop_notifications.automation_failed).toBe(true);
    expect(preferences.sound_notifications.action_needed).toBe(false);
    expect(preferences.sound_volume).toBe(0.75);
    expect(mockInvoke).toHaveBeenCalledWith("save_queue_preferences", { preferences });
  });

  it("persists the unread-only filter and resets every filter on show all", () => {
    useQueueStore.getState().setEventVisible("approval_request", false);
    useQueueStore.getState().setUnreadOnly(true);
    expect(useQueueStore.getState().preferences).toMatchObject({ unread_only: true, visible_event_types: { approval_request: false } });
    useQueueStore.getState().showAllEvents();
    const { preferences } = useQueueStore.getState();
    expect(preferences.unread_only).toBe(false);
    expect(Object.values(preferences.visible_event_types).every(Boolean)).toBe(true);
    expect(mockInvoke).toHaveBeenLastCalledWith("save_queue_preferences", { preferences });
  });

  it("clamps persisted sound volume preference changes", () => {
    useQueueStore.getState().setSoundVolume(2);

    expect(useQueueStore.getState().preferences.sound_volume).toBe(1);
  });
});

describe("useQueueStore - agent completion", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("accumulates text events in the buffer", () => {
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "assistant",
      message: { content: [{ type: "text", text: "Hello" }] },
    });
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "assistant",
      message: { content: [{ type: "text", text: " World" }] },
    });
    expect(useQueueStore.getState()._agentBuffers["agent-1"]).toBe("Hello World");
  });

  it("resets buffer on tool call event", () => {
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "assistant",
      message: { content: [{ type: "text", text: "Some text" }] },
    });
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "assistant",
      message: { content: [{ type: "tool_use", name: "Bash" }] },
    });
    expect(useQueueStore.getState()._agentBuffers["agent-1"]).toBe("");
  });

  it("reports whether an agent has buffered completion content", () => {
    expect(useQueueStore.getState().hasAgentBufferedContent("agent-1")).toBe(false);
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "result",
      result: "Final answer here",
    });
    expect(useQueueStore.getState().hasAgentBufferedContent("agent-1")).toBe(true);
  });
});

describe("useQueueStore - action needed", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("addActionNeeded creates an unread action-needed item for an agent", async () => {
    useQueueStore.getState().addActionNeeded("agent-1", "My Coder", "Approve file write?");

    const { items } = useQueueStore.getState();
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      type: "action_needed",
      read: false,
      agent_session_id: "agent-1",
      agent_name: "My Coder",
      summary: "Approve file write?",
    });
    // Persistence is serialized behind earlier writes, so it lands asynchronously.
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", expect.objectContaining({
        items: expect.arrayContaining([expect.objectContaining({ summary: "Approve file write?" })]),
      }));
    });
  });

  it("uses buffered approval text for generic action-needed cards and clears the buffer", () => {
    useQueueStore.setState({
      _agentBuffers: {
        "agent-1": "Do you want to proceed?\n1. Yes\n2. No",
      },
    });

    useQueueStore.getState().addActionNeeded("agent-1", "My Coder", "Action needed");

    const { items, _agentBuffers } = useQueueStore.getState();
    expect(items[0].summary).toBe("Do you want to proceed?\n1. Yes\n2. No");
    expect(_agentBuffers["agent-1"]).toBe("");
  });

  it("deduplicates repeated action-needed items for the same agent in the short status window", () => {
    useQueueStore.getState().addActionNeeded("agent-1", "My Coder", "Approve file write?");
    useQueueStore.setState((s) => ({
      items: s.items.map((i) => ({ ...i, timestamp: Date.now() - 500 })),
    }));

    useQueueStore.getState().addActionNeeded("agent-1", "My Coder", "Approve file write?");

    expect(useQueueStore.getState().items).toHaveLength(1);
  });

  it("deduplicates provider action-needed cards by stable evidence id", () => {
    useQueueStore.getState().addActionNeeded("agent-1", "CoderOne", "Approve?", "provider-event-1", "provider_runtime");
    useQueueStore.getState().addActionNeeded("agent-1", "CoderOne", "Approve?", "provider-event-1", "provider_runtime");

    expect(useQueueStore.getState().items).toHaveLength(1);
    expect(useQueueStore.getState().items[0]).toMatchObject({
      type: "action_needed",
      evidence_id: "provider-event-1",
      evidence_source: "provider_runtime",
    });
  });

  it("allows provider and interaction evidence with the same local id to remain distinct", () => {
    useQueueStore
      .getState()
      .addActionNeeded("agent-1", "CoderOne", "Provider approval", "approval-1", "provider_runtime");
    useQueueStore
      .getState()
      .addActionNeeded("agent-1", "CoderOne", "Automation review", "approval-1", "interaction_store");

    expect(useQueueStore.getState().items).toHaveLength(2);
  });

  it("keeps provider evidence with the same local id distinct across agent sessions", () => {
    useQueueStore.getState().addActionNeeded("agent-1", "CoderOne", "Approve?", "approval-1", "provider_runtime");
    useQueueStore.getState().addActionNeeded("agent-2", "CoderTwo", "Approve?", "approval-1", "provider_runtime");

    expect(useQueueStore.getState().items).toHaveLength(2);
  });

  it("projects a structured Codex question through the agent event path", () => {
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "response_item",
      payload: {
        type: "function_call",
        name: "request_user_input_async",
        call_id: "codex-question-1",
        arguments: JSON.stringify({
          questions: [{ title: "Which environment?", options: ["Staging", "Production"] }],
        }),
      },
    });

    expect(useQueueStore.getState().items[0]).toMatchObject({
      type: "action_needed",
      evidence_id: "provider-question:agent-1:codex:codex-question-1",
      evidence_source: "provider_runtime",
      summary: "Which environment?",
      provider_question: {
        provider: "codex",
        call_id: "codex-question-1",
        questions: [{
          prompt: "Which environment?",
          options: [{ label: "Staging" }, { label: "Production" }],
        }],
      },
    });
  });

  it("deduplicates the same structured call while retaining a distinct call with the same text", () => {
    const event = (callId: string) => ({
      type: "response_item",
      payload: {
        type: "function_call",
        name: "request_user_input_async",
        call_id: callId,
        arguments: JSON.stringify({ questions: [{ title: "Continue?", options: ["Yes", "No"] }] }),
      },
    });

    useQueueStore.getState().appendAgentEvent("agent-1", event("call-1"));
    useQueueStore.getState().appendAgentEvent("agent-1", event("call-1"));
    useQueueStore.getState().appendAgentEvent("agent-1", event("call-2"));

    expect(useQueueStore.getState().items).toHaveLength(2);
    expect(useQueueStore.getState().items.map((item) => item.evidence_id)).toEqual([
      "provider-question:agent-1:codex:call-2",
      "provider-question:agent-1:codex:call-1",
    ]);
  });

  it("projects every valid Claude question call and deduplicates a replayed record", () => {
    const event = {
      type: "assistant",
      message: {
        content: [
          {
            type: "tool_use",
            name: "AskUserQuestion",
            id: "claude-call-1",
            input: { questions: [{ question: "Which target?", options: [{ label: "Staging" }] }] },
          },
          {
            type: "tool_use",
            name: "AskUserQuestion",
            id: "malformed-neighbor",
            input: { questions: [{ header: "No prompt", options: [] }] },
          },
          {
            type: "tool_use",
            name: "AskUserQuestion",
            id: "claude-call-2",
            input: { questions: [{ question: "Which target?", options: [{ label: "Staging" }] }] },
          },
        ],
      },
    };

    useQueueStore.getState().appendAgentEvent("agent-1", event);
    useQueueStore.getState().appendAgentEvent("agent-1", event);

    expect(useQueueStore.getState().items).toHaveLength(2);
    expect(new Set(useQueueStore.getState().items.map((item) => item.provider_question?.call_id))).toEqual(
      new Set(["claude-call-1", "claude-call-2"]),
    );
  });

  it("ignores an accepted async receipt and preserves a read question across reload", async () => {
    const persisted: QueueItem = {
      id: "persisted-question",
      type: "action_needed",
      timestamp: Date.now(),
      read: true,
      agent_session_id: "agent-1",
      agent_name: "Coder",
      summary: "Choose a target",
      evidence_id: "provider-question:agent-1:codex:call-persisted",
      evidence_source: "provider_runtime",
      provider_question: {
        provider: "codex",
        call_id: "call-persisted",
        questions: [{ prompt: "Choose a target", options: [{ label: "Staging" }] }],
      },
    };
    mockInvoke.mockImplementation((command) => command === "load_queue_items"
      ? Promise.resolve([persisted])
      : Promise.resolve([]));

    await useQueueStore.getState().loadItems();
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "response_item",
      payload: {
        type: "function_call_output",
        call_id: "call-persisted",
        output: JSON.stringify({ accepted: true }),
      },
    });
    useQueueStore.getState().appendAgentEvent("agent-1", {
      type: "response_item",
      payload: {
        type: "function_call",
        name: "request_user_input_async",
        call_id: "call-persisted",
        arguments: JSON.stringify({ questions: [{ title: "Choose a target", options: ["Staging"] }] }),
      },
    });

    expect(useQueueStore.getState().items).toHaveLength(1);
    expect(useQueueStore.getState().items[0]).toEqual(persisted);
  });
});

describe("useQueueStore - automation completion", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("addAutomationCompletion creates a completed item", () => {
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-1", run_instance_id: "run-1", status: "completed" },
      "My Automation",
    );
    const { items } = useQueueStore.getState();
    expect(items).toHaveLength(1);
    expect(items[0].type).toBe("automation_completed");
    expect(items[0].automation_name).toBe("My Automation");
    expect(items[0].status).toBe("completed");
    expect(items[0].read).toBe(false);
  });

  it("addAutomationCompletion falls back to automation_id when name is undefined", () => {
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-unknown", run_instance_id: "run-1", status: "completed" },
    );
    expect(useQueueStore.getState().items[0].automation_name).toBe("wf-unknown");
  });

  it("addAutomationCompletion includes error for failed automations", () => {
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-2", run_instance_id: "run-2", status: "failed", error: "Timeout" },
      "Failing Automation",
    );
    const { items } = useQueueStore.getState();
    expect(items[0].status).toBe("failed");
    expect(items[0].error).toBe("Timeout");
  });

  it("projects a durable automation summary once per run and removes its approval card", () => {
    useQueueStore.setState({
      items: [{
        id: "automation-approval:wf-1:run-1:approve",
        type: "approval_request",
        timestamp: Date.now(),
        read: false,
        automation_approval: {
          blueprint_id: "wf-1",
          blueprint_path: "/automations/wf-1.md",
          run_id: "run-1",
          node: "approve",
        },
      }],
    });

    const completion = {
      automation_id: "wf-1",
      run_instance_id: "run-1",
      status: "completed" as const,
      summary: "Durable automation result",
    };
    useQueueStore.getState().addAutomationCompletion(completion, "My Automation");
    useQueueStore.getState().addAutomationCompletion(completion, "My Automation");

    const { items } = useQueueStore.getState();
    expect(items).toHaveLength(1);
    expect(items[0].summary).toBe("Durable automation result");
    expect(items[0].automation_approval).toBeUndefined();
  });

  it("trackAutomationNodeOutput stores last completed-node output", () => {
    useQueueStore.getState().trackAutomationNodeOutput({
      automation_id: "wf-1",
      node_id: "node-a",
      status: "completed",
      output: { text: "Node result" },
    });
    expect(useQueueStore.getState()._automationLastOutput["wf-1"]).toBe("Node result");
  });

  it("addAutomationCompletion attaches tracked node output as summary", () => {
    useQueueStore.getState().trackAutomationNodeOutput({
      automation_id: "wf-1",
      node_id: "node-a",
      status: "completed",
      output: { text: "Automation output" },
    });
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-1", run_instance_id: "run-1", status: "completed" },
      "My Automation",
    );
    expect(useQueueStore.getState().items[0].summary).toBe("Automation output");
  });

  it("addAutomationCompletion omits summary when no node output was tracked", () => {
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-empty", run_instance_id: "run-1", status: "completed" },
      "Logic-only Automation",
    );
    expect(useQueueStore.getState().items[0].summary).toBeUndefined();
  });
});

describe("useQueueStore - persisted agent completion", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("projects the canonical backend-persisted completion once without rewriting it", () => {
    useQueueStore.setState({ _agentBuffers: { "agent-1": "intermediate output" } });
    const queueWritesBefore = mockInvoke.mock.calls.filter(([command]) => command === "save_queue_items").length;
    const item: QueueItem = {
      id: "agent-completed:agent-1:prompt-7",
      type: "agent_completed",
      timestamp: 123,
      read: false,
      agent_session_id: "agent-1",
      agent_name: "Claude",
      summary: "The response is complete.",
      response_text: "The exact provider response.",
      evidence_id: "prompt-7",
      evidence_source: "provider_runtime",
    };

    useQueueStore.getState().applyPersistedAgentCompletion(item);
    useQueueStore.getState().applyPersistedAgentCompletion(item);

    const { items, _agentBuffers } = useQueueStore.getState();
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      id: "agent-completed:agent-1:prompt-7",
      type: "agent_completed",
      agent_session_id: "agent-1",
      agent_name: "Claude",
      summary: "The response is complete.",
      timestamp: 123,
      response_text: "The exact provider response.",
      evidence_id: "prompt-7",
      evidence_source: "provider_runtime",
    });
    expect(_agentBuffers["agent-1"]).toBe("");
    expect(mockInvoke.mock.calls.filter(([command]) => command === "save_queue_items")).toHaveLength(queueWritesBefore);

    useQueueStore.setState({
      items: [{
        id: "legacy-agent-completion",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "agent-1",
        agent_name: "Claude",
        summary: "The response is complete.",
        evidence_id: "legacy-message-id",
        evidence_source: "provider_runtime",
      }],
    });
    useQueueStore.getState().applyPersistedAgentCompletion(item);
    expect(useQueueStore.getState().items).toHaveLength(2);
    expect(useQueueStore.getState().items.find((current) => current.id === "legacy-agent-completion")?.evidence_id)
      .toBe("legacy-message-id");
  });
});

describe("useQueueStore - persistence", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
  });

  it("loadItems populates state from persisted data", async () => {
    const persisted = [
      {
        id: "p-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "Persisted Agent",
        summary: "From disk",
      },
    ];
    mockInvoke.mockResolvedValueOnce(persisted);
    await useQueueStore.getState().loadItems();
    expect(useQueueStore.getState().items).toHaveLength(1);
    expect(useQueueStore.getState().items[0].agent_name).toBe("Persisted Agent");
  });

  it("loadItems filters out items older than 7 days", async () => {
    const old = Date.now() - 8 * 24 * 60 * 60 * 1000;
    const persisted = [
      { id: "old", type: "agent_completed", timestamp: old, read: false, agent_name: "Stale", summary: "" },
      { id: "new", type: "agent_completed", timestamp: Date.now(), read: false, agent_name: "Fresh", summary: "" },
    ];
    mockInvoke.mockResolvedValueOnce(persisted);
    await useQueueStore.getState().loadItems();
    expect(useQueueStore.getState().items).toHaveLength(1);
    expect(useQueueStore.getState().items[0].id).toBe("new");
  });

  it("coalesces overlapping queue loads into one backend request", async () => {
    let resolveQueue!: (items: QueueItem[]) => void;
    const pendingQueue = new Promise<QueueItem[]>((resolve) => {
      resolveQueue = resolve;
    });
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return pendingQueue;
      return Promise.resolve([]);
    });
    const loadCallsBefore = mockInvoke.mock.calls.filter(([command]) => command === "load_queue_items").length;

    const first = useQueueStore.getState().loadItems();
    const second = useQueueStore.getState().loadItems();

    await Promise.resolve();
    expect(mockInvoke.mock.calls.filter(([command]) => command === "load_queue_items")).toHaveLength(loadCallsBefore + 1);
    resolveQueue([]);
    await Promise.all([first, second]);
  });

  it("reconciles completed and failed automation runs that predate the Inbox listener", async () => {
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return Promise.resolve([]);
      if (command === "list_automation_inbox_terminal_runs") {
        return Promise.resolve([{
          automation_id: "scheduled-release",
          run_instance_id: "run-completed-before-startup",
          automation_name: "Scheduled Release",
          status: "completed",
          summary: "Release completed before Inbox opened.",
          updated_at: new Date().toISOString(),
        }, {
          automation_id: "scheduled-release",
          run_instance_id: "run-failed-before-startup",
          automation_name: "Scheduled Release",
          status: "failed",
          error: "blueprint could not be resolved",
          updated_at: new Date().toISOString(),
        }]);
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items).toEqual(expect.arrayContaining([
      expect.objectContaining({
        type: "automation_completed",
        automation_id: "scheduled-release",
        automation_run_id: "run-completed-before-startup",
        status: "completed",
        summary: "Release completed before Inbox opened.",
      }),
      expect.objectContaining({
        type: "automation_completed",
        automation_id: "scheduled-release",
        automation_run_id: "run-failed-before-startup",
        status: "failed",
        error: "blueprint could not be resolved",
      }),
    ]));
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", expect.objectContaining({
        items: expect.arrayContaining([
          expect.objectContaining({ automation_run_id: "run-completed-before-startup" }),
          expect.objectContaining({ automation_run_id: "run-failed-before-startup" }),
        ]),
      }));
    });
  });

  it("keeps verified saved members outside the recent terminal page and persists only triage state", async () => {
    const savedAt = Date.now() - 60_000;
    const saved = ["older-a", "older-b"].map((runId, index) => ({
      id: runId,
      type: "automation_completed",
      automation_id: "sample-report",
      automation_run_id: runId,
      timestamp: savedAt,
      status: "failed",
      read: index === 0,
      restart_recovery: { version: 1, decision_id: "sample-pass", event_id: runId, event_seq: 4 },
    }));
    const recent = Array.from({ length: 200 }, (_, index) => ({
      automation_id: "sample-report",
      run_instance_id: `newer-${index}`,
      automation_name: "Sample report",
      updated_at: new Date().toISOString(),
      status: "completed",
    }));
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return Promise.resolve(saved);
      if (command === "list_automation_inbox_terminal_runs") return Promise.resolve(recent);
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items.slice(200)).toEqual(saved);
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", {
        items: expect.arrayContaining(saved.map(({ restart_recovery: _evidence, ...item }) => item)),
      });
    });
  });

  it("keeps a persisted automation completion instead of duplicating its durable run", async () => {
    const persisted = {
      id: "existing-automation-item",
      type: "automation_completed",
      timestamp: Date.now(),
      read: true,
      automation_id: "release",
      automation_run_id: "run-1",
      automation_name: "Release",
      status: "completed",
    };
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return Promise.resolve([persisted]);
      if (command === "list_automation_inbox_terminal_runs") {
        return Promise.resolve([{ ...persisted, run_instance_id: "run-1", updated_at: new Date().toISOString() }]);
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items).toEqual([persisted]);
  });

  it("keeps a cleared automation completion hidden when durable runs are reloaded", async () => {
    const terminalRun = {
      automation_id: "release",
      run_instance_id: "run-cleared",
      automation_name: "Release",
      status: "completed" as const,
      summary: "Release finished.",
      updated_at: new Date().toISOString(),
    };
    let persisted: QueueItem[] = [];
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_queue_items") return Promise.resolve(persisted);
      if (command === "list_automation_inbox_terminal_runs") return Promise.resolve([terminalRun]);
      if (command === "save_queue_items") {
        persisted = ((args as { items?: QueueItem[] } | undefined)?.items ?? []);
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();
    const itemId = useQueueStore.getState().items[0].id;
    useQueueStore.getState().markRead(itemId);
    await vi.waitFor(() => expect(persisted).toEqual([
      expect.objectContaining({ automation_run_id: "run-cleared", read: true }),
    ]));

    useQueueStore.getState().clearRead();
    await vi.waitFor(() => expect(persisted).toEqual([
      expect.objectContaining({
        automation_id: "release",
        automation_run_id: "run-cleared",
        dismissed: true,
      }),
    ]));
    expect(useQueueStore.getState().items).toHaveLength(0);

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items).toEqual([]);
  });

  it("does not let a stale automation reload overwrite a local read mutation", async () => {
    const automationItem: QueueItem = {
      id: "automation-completion:release:run-stale",
      type: "automation_completed",
      timestamp: Date.now(),
      read: false,
      automation_id: "release",
      automation_run_id: "run-stale",
      automation_name: "Release",
      status: "completed",
    };
    let resolveLoad!: (items: QueueItem[]) => void;
    const pendingLoad = new Promise<QueueItem[]>((resolve) => {
      resolveLoad = resolve;
    });
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return pendingLoad;
      return Promise.resolve([]);
    });
    useQueueStore.setState({ items: [automationItem] });

    const reload = useQueueStore.getState().loadItems();
    useQueueStore.getState().markRead(automationItem.id);
    resolveLoad([automationItem]);
    await reload;

    expect(useQueueStore.getState().items[0]).toEqual(expect.objectContaining({ read: true }));
  });

  it("does not accept a queue snapshot when an agent completion arrives during hydration", async () => {
    const olderItem: QueueItem = {
      id: "older-persisted-item",
      type: "agent_completed",
      timestamp: Date.now() - 1_000,
      read: false,
      agent_session_id: "older-agent",
      agent_name: "Older Agent",
      summary: "Previously persisted item",
    };
    let resolveNotifications!: (value: ReturnType<typeof notificationPage>) => void;
    const pendingNotifications = new Promise<ReturnType<typeof notificationPage>>((resolve) => {
      resolveNotifications = resolve;
    });
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") return Promise.resolve([olderItem]);
      if (command === "list_inbox_notifications") return pendingNotifications.then((page) => page);
      return Promise.resolve([]);
    });

    const loading = useQueueStore.getState().loadItems();
    await vi.waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("list_inbox_notifications", undefined));
    useQueueStore.getState().applyPersistedAgentCompletion(completionItem(
      "claude-session",
      "Claude",
      "The current turn completed.",
      "claude-message-1",
    ));
    resolveNotifications(notificationPage([]));
    await loading;

    const completion = useQueueStore.getState().items.find((item) => item.type === "agent_completed");
    expect(completion).toEqual(expect.objectContaining({ agent_session_id: "claude-session" }));
    expect(useQueueStore.getState().items).not.toContainEqual(olderItem);
    useQueueStore.getState().dismissItem(completion!.id);
    await vi.waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", expect.objectContaining({
      items: expect.not.arrayContaining([expect.objectContaining({ id: olderItem.id })]),
    })));
  });

  it("keeps durable update notifications unread until their local acknowledgement is persisted", async () => {
    const timestamp = Date.now();
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") {
        return Promise.resolve([{
          id: "notification-read:notice-1",
          type: "agent_update",
          timestamp,
          read: true,
          inbox_notification_id: "notice-1",
        }]);
      }
      if (command === "list_inbox_notifications") {
        return Promise.resolve(notificationPage([{
          id: "notice-1",
          kind: "update",
          sender_session_id: "agent-1",
          status: "completed",
          title: "Important update",
          body: "A result needs your attention.",
          choices: [],
          created_at: new Date(timestamp).toISOString(),
        }, {
          id: "notice-2",
          kind: "update",
          sender_session_id: "agent-1",
          status: "completed",
          title: "Unread update",
          body: "This has not been read yet.",
          choices: [],
          created_at: new Date(timestamp).toISOString(),
        }]));
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items).toEqual(expect.arrayContaining([
      expect.objectContaining({ inbox_notification_id: "notice-1", read: true }),
      expect.objectContaining({ inbox_notification_id: "notice-2", read: false }),
    ]));
  });

  it.each(["a newer first page", "a successful approval"])(
    "discards an older notification page superseded by %s",
    async (change) => {
      const approval = {
        id: "older-approval",
        kind: "approval",
        sender_session_id: "example-agent",
        status: "awaiting_reply",
        title: "Review sample report",
        body: "Publish the sample report?",
        choices: ["Approve", "Reject"],
        created_at: "2026-01-01T00:00:00Z",
      };
      const staleFirstPage = notificationPage([approval], 200);
      let releaseHistory!: () => void;
      const history = new Promise<typeof staleFirstPage>((resolve) => {
        releaseHistory = () => resolve(notificationPage([approval]));
      });
      let releaseFirstPage!: () => void;
      const firstPage = new Promise<typeof staleFirstPage>((resolve) => {
        releaseFirstPage = () => resolve(staleFirstPage);
      });
      let resolved = false;
      let holdFirstPage = false;
      let firstPageStarted = false;
      mockInvoke.mockImplementation(async (command, args) => {
        if (command === "resolve_inbox_notification") {
          resolved = true;
          holdFirstPage = false;
        }
        if (command === "list_inbox_notifications") {
          if (args && "offset" in args) return history;
          if (holdFirstPage) {
            firstPageStarted = true;
            return firstPage;
          }
          return resolved ? notificationPage([], 200) : staleFirstPage;
        }
        return [];
      });
      const store = useQueueStore.getState();
      await store.loadItems();
      const pending = useQueueStore.getState().items[0];
      expect(pending).toEqual(expect.objectContaining({ notification_status: "awaiting_reply" }));
      const continuation = store.loadMoreInboxNotifications();
      if (change === "a successful approval") {
        holdFirstPage = true;
        const refresh = store.loadItems();
        await vi.waitFor(() => expect(firstPageStarted).toBe(true));
        const decision = store.resolveApprovalRequest(pending, "Approve");
        await vi.waitFor(() => {
          expect(useQueueStore.getState().items[0]).toEqual(expect.objectContaining({
            notification_status: "completed", approval_decision: "Approve", read: true,
          }));
        });
        releaseFirstPage();
        await Promise.all([refresh, decision]);
      } else {
        resolved = true;
        await store.loadItems();
      }
      expect(useQueueStore.getState().items).toHaveLength(0);
      releaseHistory();
      await continuation;
      expect(useQueueStore.getState()).toMatchObject({
        items: [],
        inboxNotificationsNextOffset: 200,
        loadingMoreInboxNotifications: false,
      });
    },
  );

  it("does not reload persisted automation approval projections as legacy cards", async () => {
    mockInvoke.mockImplementation((command) => {
      if (command === "load_queue_items") {
        return Promise.resolve([{
          id: "automation-approval:wf:run:gate",
          type: "approval_request",
          timestamp: Date.now(),
          read: false,
          automation_approval: { blueprint_id: "wf", blueprint_path: "automation.json", run_id: "run", node: "gate" },
        }]);
      }
      if (command === "list_automation_inbox_approvals") {
        return Promise.resolve([{
          blueprint_id: "wf",
          blueprint_path: "automation.json",
          run_id: "run",
          node: "gate",
          title: "Release gate",
          prompt: "Approve the deployment?",
        }]);
      }
      return Promise.resolve([]);
    });

    await useQueueStore.getState().loadItems();

    expect(useQueueStore.getState().items).toHaveLength(1);
    expect(useQueueStore.getState().items[0].automation_approval).toBeDefined();
  });
});

describe("useQueueStore - item management", () => {
  beforeEach(() => {
    resetStore();
    mockInvoke.mockResolvedValue([]);
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-1", run_instance_id: "run-1", status: "completed" },
      "Test",
    );
  });

  it("markRead sets read=true for one item", () => {
    const id = useQueueStore.getState().items[0].id;
    useQueueStore.getState().markRead(id);
    expect(useQueueStore.getState().items[0].read).toBe(true);
  });

  it("markAllRead marks all items read", () => {
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-2", run_instance_id: "run-2", status: "completed" },
      "Test2",
    );
    useQueueStore.getState().markAllRead();
    expect(useQueueStore.getState().items.every((i) => i.read)).toBe(true);
  });

  it("does not locally acknowledge automation approval projections", () => {
    useQueueStore.setState({
      items: [{
        id: "automation-approval:wf:run:gate",
        type: "approval_request",
        timestamp: Date.now(),
        read: false,
        automation_approval: {
          blueprint_id: "wf",
          blueprint_path: "automation.json",
          run_id: "run",
          node: "gate",
        },
      }],
    });

    useQueueStore.getState().markAllRead();

    expect(useQueueStore.getState().items[0].read).toBe(false);
  });

  it("preserves unresolved provider choices through bulk read, clear, and dismiss", () => {
    useQueueStore.setState({
      items: [{
        id: "action-needed:1",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        provider_choice_pending: "1",
      }],
    });

    useQueueStore.getState().markAllRead();
    expect(useQueueStore.getState().items[0].read).toBe(false);

    useQueueStore.setState({ items: [{ ...useQueueStore.getState().items[0], read: true }] });
    useQueueStore.getState().clearRead();
    expect(useQueueStore.getState().items).toHaveLength(1);

    useQueueStore.getState().dismissItem("action-needed:1");
    expect(useQueueStore.getState().items).toHaveLength(1);
  });

  it("does not clear a read pending provider choice", () => {
    useQueueStore.setState({
      items: [{
        id: "automation-completed:pending-choice",
        type: "automation_completed",
        timestamp: Date.now(),
        read: true,
        provider_choice_pending: "1",
      }],
    });

    useQueueStore.getState().clearRead();

    expect(useQueueStore.getState().items).toHaveLength(1);
  });

  it("serializes queue persistence so markAllRead cannot be overwritten by an older save", async () => {
    resetStore();
    const saves: Array<{
      items: Array<{ read: boolean }>;
      resolve: () => void;
      promise: Promise<void>;
    }> = [];
    let persisted: Array<{ read: boolean }> = [];

    mockInvoke.mockImplementation((cmd, args) => {
      if (cmd !== "save_queue_items") return Promise.resolve([]);
      const payload = args as { items?: unknown } | undefined;
      const items = JSON.parse(JSON.stringify(payload?.items ?? [])) as Array<{ read: boolean }>;
      let resolve!: () => void;
      const promise = new Promise<void>((res) => {
        resolve = () => {
          persisted = items;
          res();
        };
      });
      saves.push({ items, resolve, promise });
      return promise;
    });

    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-1", run_instance_id: "run-1", status: "completed" },
      "Test",
    );
    await vi.waitFor(() => expect(saves).toHaveLength(1));

    useQueueStore.getState().markAllRead();
    expect(useQueueStore.getState().items.every((i) => i.read)).toBe(true);
    expect(saves).toHaveLength(1);

    saves[0].resolve();
    await saves[0].promise;
    await vi.waitFor(() => expect(saves).toHaveLength(2));
    saves[1].resolve();
    await saves[1].promise;

    expect(persisted.every((i) => i.read)).toBe(true);
  });

  it("dismissItem removes the item and persists", () => {
    const id = useQueueStore.getState().items[0].id;
    useQueueStore.getState().dismissItem(id);
    expect(useQueueStore.getState().items).toHaveLength(0);
    expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", expect.anything());
  });

  it("clearRead removes only read items and persists", () => {
    useQueueStore.getState().markAllRead();
    useQueueStore.getState().addAutomationCompletion(
      { automation_id: "wf-unread", run_instance_id: "run-unread", status: "completed" },
      "Unread",
    );

    useQueueStore.getState().clearRead();

    const { items } = useQueueStore.getState();
    expect(items).toHaveLength(1);
    expect(items[0].automation_name).toBe("Unread");
    expect(items[0].read).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("save_queue_items", expect.anything());
  });

  it("keeps durable update history visible after clearing read completions", async () => {
    useQueueStore.setState({
      items: [{
        id: "notification:notice-1",
        type: "agent_update",
        timestamp: Date.now(),
        read: false,
        inbox_notification_id: "notice-1",
      }],
    });

    useQueueStore.getState().markRead("notification:notice-1");
    useQueueStore.getState().clearRead();

    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenLastCalledWith("save_queue_items", {
        items: [expect.objectContaining({ inbox_notification_id: "notice-1", read: true })],
      });
    });
    expect(useQueueStore.getState().items).toEqual([expect.objectContaining({
      inbox_notification_id: "notice-1",
      read: true,
    })]);
    expect(useQueueStore.getState()._readNotificationIds).toEqual(["notice-1"]);
  });
});

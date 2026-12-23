import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { InboxView } from "./InboxView";
import { useQueueStore } from "../store/useQueueStore";
import { normalizeQueuePreferences } from "../features/queue/queueFilters";
import { publishAgentNames, useAgentNameStore } from "../features/agents/useAgentNameStore";
import type { QueueItem } from "../types";

vi.mocked(invoke).mockResolvedValue([]);

function resetStore() {
  publishAgentNames([]);
  useQueueStore.setState({
    items: [],
    inboxNotificationsTruncated: false,
    inboxNotificationsNextOffset: null,
    loadingMoreInboxNotifications: false,
    _agentBuffers: {},
    _automationLastOutput: {},
    _readNotificationIds: [],
    preferences: normalizeQueuePreferences({}),
  });
}

describe("InboxView", () => {
  beforeEach(resetStore);

  it("displays and searches the current workflow agent and falls back to the saved name after deletion", () => {
    publishAgentNames([{ session_id: "planner", session_name: "Release Planner" }]);
    useQueueStore.setState({ items: [{
      id: "workflow", type: "automation_completed", timestamp: 1, read: false,
      status: "completed", automation_name: "Deployment checklist",
      automation_agent: { session_id: "planner", name: "Original Planner" },
    }] });
    render(<InboxView />);
    const search = screen.getByRole("searchbox", { name: "Search Inbox" });
    fireEvent.change(search, { target: { value: "deployment release" } });
    expect(screen.getByText("Release Planner")).toBeInTheDocument();
    expect(screen.getByText("Deployment checklist")).toBeInTheDocument();

    fireEvent.change(search, { target: { value: "" } });
    act(() => publishAgentNames([{ session_id: "planner", session_name: "Build Planner" }]));
    expect(screen.getByText("Build Planner")).toBeInTheDocument();
    expect(screen.queryByText("Release Planner")).not.toBeInTheDocument();

    act(() => publishAgentNames([]));
    fireEvent.change(search, { target: { value: "deployment original" } });
    expect(screen.getByText("Original Planner")).toBeInTheDocument();
    expect(screen.getByText("Deployment checklist")).toBeInTheDocument();
  });

  it("shows empty state when no items", () => {
    render(<InboxView />);
    expect(screen.getByText("No completions yet.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /first-run guide/i })).toHaveAttribute(
      "href",
      "https://docs.wardian.org/guide/getting-started",
    );
    expect(screen.getByRole("link", { name: /inbox guide/i })).toHaveAttribute(
      "href",
      "https://docs.wardian.org/guide/inbox",
    );
  });

  it("shows when the notification projection is partial", () => {
    useQueueStore.setState({ inboxNotificationsTruncated: true });

    render(<InboxView />);

    expect(screen.getByRole("status")).toHaveTextContent("Inbox history loads 200 notifications per page.");
  });

  it("offers one more bounded notification page", async () => {
    const loadMoreInboxNotifications = vi.fn(async () => undefined);
    useQueueStore.setState({
      inboxNotificationsTruncated: true,
      inboxNotificationsNextOffset: 200,
      loadMoreInboxNotifications,
    });

    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /load next 200/i }));
    await waitFor(() => expect(loadMoreInboxNotifications).toHaveBeenCalledOnce());
  });

  it("renders an agent completion item", () => {
    useQueueStore.setState({
      items: [{
        id: "item-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Done writing tests.",
      }],
    });
    render(<InboxView />);
    expect(document.body.textContent).toContain("My CoderAgent task completed");
    expect(screen.getByText("Agent task completed")).toBeInTheDocument();
    expect(screen.getByText("My Coder")).toBeInTheDocument();
    expect(screen.getByText("Done writing tests.")).toBeInTheDocument();
    expect(screen.queryByText("Completed")).not.toBeInTheDocument();
  });

  it("renders an action-needed item with inferred action choices", async () => {
    const onOpenAgent = vi.fn();
    const onSendAgentPrompt = vi.fn(async () => undefined);
    useQueueStore.setState({
      items: [{
        id: "item-action",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Do you want to proceed?\n1. Yes\n2. No",
      }],
    });

    const { unmount } = render(<InboxView onOpenAgent={onOpenAgent} onSendAgentPrompt={onSendAgentPrompt} />);

    expect(screen.getByText("Action required")).toBeInTheDocument();
    expect(screen.getByTestId("queue-item-summary-item-action")).toHaveTextContent("Do you want to proceed? 1. Yes 2. No");
    fireEvent.click(screen.getByRole("button", { name: /open agent terminal/i }));
    expect(onOpenAgent).toHaveBeenCalledWith("sess-1");

    expect(screen.queryByLabelText("Quick response")).not.toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send action response 1: Yes" }));
    });
    expect(onSendAgentPrompt).toHaveBeenCalledWith("sess-1", "1", "item-action");
    expect(screen.getByRole("button", { name: "Send action response 1: Yes" })).toBeDisabled();
    expect(useQueueStore.getState().items[0]).toMatchObject({
      provider_choice_sent: "1",
      read: true,
    });

    unmount();
    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);
    const choiceAfterRemount = screen.getByRole("button", { name: "Send action response 1: Yes" });
    expect(choiceAfterRemount).toBeDisabled();
    fireEvent.click(choiceAfterRemount);
    expect(onSendAgentPrompt).toHaveBeenCalledTimes(1);
  });

  it("does not acknowledge a desktop Inbox choice when delivery fails", async () => {
    const onSendAgentPrompt = vi.fn().mockRejectedValue(new Error("provider unavailable"));
    useQueueStore.setState({
      items: [{
        id: "item-action-failed",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Proceed?\n1. Yes",
      }],
    });

    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);
    fireEvent.click(screen.getByRole("button", { name: "Send action response 1: Yes" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("provider unavailable");
    expect(useQueueStore.getState().items[0]).toMatchObject({ read: false });
    expect(useQueueStore.getState().items[0].provider_choice_sent).toBeUndefined();
  });

  it("does not render action buttons when the provider did not expose explicit choices", () => {
    const onSendAgentPrompt = vi.fn(async () => undefined);
    useQueueStore.setState({
      items: [{
        id: "item-action-generic",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Approve file write?",
      }],
    });

    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);

    expect(screen.getByText("Approve file write?")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /send action response/i })).not.toBeInTheDocument();
  });

  it("renders structured provider questions with read-only options and Open agent", () => {
    const onOpenAgent = vi.fn();
    useQueueStore.setState({
      items: [{
        id: "structured-question",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Which environment?",
        evidence_id: "provider-question:sess-1:codex:call-1",
        evidence_source: "provider_runtime",
        provider_question: {
          provider: "codex",
          call_id: "call-1",
          questions: [{
            header: "Target",
            prompt: "Which environment?",
            options: [
              { label: "Staging", description: "Use the test environment." },
              { label: "Production", description: "Use the live environment." },
            ],
          }],
        },
      }],
    });

    render(<InboxView onOpenAgent={onOpenAgent} onSendAgentPrompt={vi.fn()} />);

    expect(screen.getByText("Which environment?")).toBeVisible();
    expect(screen.getByText("Staging")).toBeVisible();
    expect(screen.getByTestId("provider-question-details")).toHaveTextContent("Use the test environment.");
    expect(screen.getByRole("button", { name: "Open agent terminal" })).toBeVisible();
    expect(screen.queryByRole("button", { name: /send action response/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Staging" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Open agent terminal" }));
    expect(onOpenAgent).toHaveBeenCalledWith("sess-1");
  });

  it("does not replay a provider choice while delivery recovery is unresolved", () => {
    const onSendAgentPrompt = vi.fn(async () => undefined);
    useQueueStore.setState({
      items: [{
        id: "item-action-pending",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Proceed?\n1. Yes",
        provider_choice_pending: "1",
      }],
    });

    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);

    const choice = screen.getByRole("button", { name: "Send action response 1: Yes" });
    expect(choice).toBeDisabled();
    expect(screen.getByRole("alert")).toHaveTextContent("Response delivery is uncertain");
    expect(screen.queryByRole("button", { name: /clear item/i })).not.toBeInTheDocument();
    fireEvent.click(choice);
    expect(onSendAgentPrompt).not.toHaveBeenCalled();
  });

  it("does not mark an uncertain provider choice read when opening the agent", () => {
    const onOpenAgent = vi.fn();
    useQueueStore.setState({
      items: [{
        id: "item-action-open-pending",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Proceed?\n1. Yes",
        provider_choice_pending: "1",
      }],
    });

    render(<InboxView onOpenAgent={onOpenAgent} />);

    fireEvent.click(screen.getByRole("button", { name: "Open agent terminal" }));

    expect(onOpenAgent).toHaveBeenCalledWith("sess-1");
    expect(useQueueStore.getState().items[0].read).toBe(false);
  });

  it("recovers a sent provider choice acknowledgement without replaying it", () => {
    const onSendAgentPrompt = vi.fn();
    useQueueStore.setState({
      items: [{
        id: "item-action-sent-unread",
        type: "action_needed",
        timestamp: Date.now(),
        read: false,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Proceed?\n1. Yes",
        provider_choice_sent: "1",
      }],
    });

    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);

    expect(screen.getByText("Response sent. Inbox status may need updating.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send action response 1: Yes" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Retry Inbox status" }));

    expect(useQueueStore.getState().items[0].read).toBe(true);
    expect(onSendAgentPrompt).not.toHaveBeenCalled();
  });

  it("does not replay a provider choice already acknowledged by the shared Inbox", () => {
    const onSendAgentPrompt = vi.fn(async () => undefined);
    useQueueStore.setState({
      items: [{
        id: "item-action-sent",
        type: "action_needed",
        timestamp: Date.now(),
        read: true,
        agent_session_id: "sess-1",
        agent_name: "My Coder",
        summary: "Proceed?\n1. Yes",
        provider_choice_sent: "1",
      }],
    });

    render(<InboxView onSendAgentPrompt={onSendAgentPrompt} />);

    const choice = screen.getByRole("button", { name: "Send action response 1: Yes" });
    expect(choice).toBeDisabled();
    fireEvent.click(choice);
    expect(onSendAgentPrompt).not.toHaveBeenCalled();
  });

  it("filters visible queue items by event type", () => {
    useQueueStore.setState((state) => ({
      preferences: {
        ...state.preferences,
        visible_event_types: {
          ...state.preferences.visible_event_types,
          agent_completed: false,
        },
      },
      items: [
        {
          id: "hidden-agent",
          type: "agent_completed",
          timestamp: Date.now(),
          read: false,
          agent_name: "Hidden Agent",
          summary: "Done.",
        },
        {
          id: "visible-action",
          type: "action_needed",
          timestamp: Date.now(),
          read: false,
          agent_name: "Visible Agent",
          summary: "Needs approval.",
        },
      ],
    }));

    render(<InboxView />);

    expect(screen.queryByText("Hidden Agent")).not.toBeInTheDocument();
    expect(screen.getByText("Visible Agent")).toBeInTheDocument();
  });

  it("filters from a compact header dropdown without showing alert rules", () => {
    useQueueStore.setState({
      items: [
        {
          id: "hidden-agent",
          type: "agent_completed",
          timestamp: Date.now(),
          read: false,
          agent_name: "Hidden Agent",
          summary: "Done.",
        },
        {
          id: "visible-action",
          type: "action_needed",
          timestamp: Date.now(),
          read: false,
          agent_name: "Visible Agent",
          summary: "Needs approval.",
        },
      ],
    });

    render(<InboxView />);

    expect(screen.getByRole("button", { name: /filter inbox events/i })).toHaveTextContent("Filter: All events");
    expect(screen.queryByLabelText("Desktop alert for automation failures")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Sound alert for action required")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /filter inbox events/i }));
    fireEvent.click(screen.getByLabelText("Show agent completions"));

    const { preferences } = useQueueStore.getState();
    expect(preferences.visible_event_types.agent_completed).toBe(false);
    expect(screen.queryByText("Hidden Agent")).not.toBeInTheDocument();
    expect(screen.getByText("Visible Agent")).toBeInTheDocument();
  });

  describe("filtering every event kind", () => {
    const items = () => [
      { id: "approval", type: "approval_request" as const, timestamp: 5, read: false, notification_title: "Deploy approval", agent_session_id: "agent-a", summary: "Ship it?", approval_choices: ["Yes"], inbox_notification_id: "n1", notification_status: "awaiting_reply" as const },
      { id: "update", type: "agent_update" as const, timestamp: 4, read: true, notification_title: "Migration update", agent_session_id: "agent-b", summary: "Halfway there.", inbox_notification_id: "n2", notification_status: "completed" as const },
      { id: "ended", type: "agent_turn_ended" as const, timestamp: 3, read: true, agent_name: "Turn Agent", summary: "Stopped." },
      { id: "failed", type: "automation_completed" as const, status: "failed" as const, timestamp: 2, read: false, automation_name: "Nightly Release", error: "Signing key expired" },
    ];

    it("lists every category with its count and hides approvals on request", () => {
      useQueueStore.setState({ items: items() });
      render(<InboxView />);
      fireEvent.click(screen.getByRole("button", { name: /filter inbox events/i }));
      for (const label of ["Show action required", "Show approvals", "Show agent completions",
        "Show agent updates", "Show automation completions", "Show automation failures"]) {
        expect(screen.getByLabelText(label)).toBeChecked();
      }
      fireEvent.click(screen.getByLabelText("Show approvals"));
      expect(screen.queryByText("Deploy approval")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /filter inbox events/i })).toHaveTextContent("Filter: 5 of 6");
      // The pending approval is unread, so its absence is announced with a way back.
      expect(screen.getByRole("status")).toHaveTextContent("1 unread item is hidden by filters.");
      fireEvent.click(screen.getByRole("button", { name: "Show all" }));
      expect(screen.getByText("Deploy approval")).toBeInTheDocument();
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
    });

    it("filters Claude turn-ended notices with agent completions", () => {
      useQueueStore.setState({ items: items() });
      render(<InboxView />);
      expect(screen.getByText("Turn Agent")).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: /filter inbox events/i }));
      expect(screen.queryByLabelText("Show claude turns ended")).not.toBeInTheDocument();
      fireEvent.click(screen.getByLabelText("Show agent completions"));
      expect(screen.queryByText("Turn Agent")).not.toBeInTheDocument();
    });

    it("shows only unread items", () => {
      useQueueStore.setState({ items: items() });
      render(<InboxView />);
      fireEvent.click(screen.getByRole("button", { name: /filter inbox events/i }));
      fireEvent.click(screen.getByLabelText("Unread only"));
      expect(screen.getByRole("button", { name: /filter inbox events/i })).toHaveTextContent("Filter: Unread");
      expect(screen.getByText("Deploy approval")).toBeInTheDocument();
      expect(screen.getByText("Nightly Release")).toBeInTheDocument();
      expect(screen.queryByText("Migration update")).not.toBeInTheDocument();
      expect(screen.queryByText("Turn Agent")).not.toBeInTheDocument();
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
    });

    it("searches titles, text and the sending agent's name", () => {
      useAgentNameStore.setState({ names: { "agent-b": "Migrator" } });
      useQueueStore.setState({ items: items() });
      render(<InboxView />);
      const search = screen.getByRole("searchbox", { name: "Search Inbox" });
      fireEvent.change(search, { target: { value: "signing" } });
      expect(screen.getByText("Nightly Release")).toBeInTheDocument();
      expect(screen.queryByText("Deploy approval")).not.toBeInTheDocument();
      fireEvent.change(search, { target: { value: "migrator" } });
      expect(screen.getByText("Migration update")).toBeInTheDocument();
      expect(screen.queryByText("Nightly Release")).not.toBeInTheDocument();
      fireEvent.change(search, { target: { value: "nothing matches" } });
      expect(screen.getByText("No matching Inbox items.")).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Show all events" }));
      expect(search).toHaveValue("");
      expect(screen.getByText("Turn Agent")).toBeInTheDocument();
    });
  });

  it("places the unread indicator near the card top-left", () => {
    useQueueStore.setState({
      items: [{
        id: "item-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: "Done.",
      }],
    });

    render(<InboxView />);

    expect(screen.getByTestId("queue-unread-dot")).toHaveClass("left-2", "top-2");
  });

  it("renders a failed automation item with error text", () => {
    useQueueStore.setState({
      items: [{
        id: "item-2",
        type: "automation_completed",
        timestamp: Date.now(),
        read: false,
        automation_name: "CI Pipeline",
        status: "failed",
        error: "Timeout after 30s",
      }],
    });
    render(<InboxView />);
    expect(document.body.textContent).toContain("CI PipelineAutomation failed");
    expect(screen.getByText("CI Pipeline")).toBeInTheDocument();
    expect(screen.getByText("Automation failed")).toBeInTheDocument();
    expect(screen.queryByText("Failed")).not.toBeInTheDocument();
    expect(screen.getByText("Timeout after 30s")).toBeInTheDocument();
  });

  it("renders a completed automation item with summary when present", () => {
    useQueueStore.setState({
      items: [{
        id: "item-3",
        type: "automation_completed",
        timestamp: Date.now(),
        read: false,
        automation_name: "Data Pipeline",
        status: "completed",
        summary: "Processed 42 records.",
      }],
    });
    render(<InboxView />);
    expect(document.body.textContent).toContain("Data PipelineAutomation completed");
    expect(screen.getByText("Automation completed")).toBeInTheDocument();
    expect(screen.getByText("Processed 42 records.")).toBeInTheDocument();
  });

  it("collapses and expands long queue summaries", () => {
    useQueueStore.setState({
      items: [{
        id: "item-long",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: [
          "First line",
          "Second line",
          "Third line",
          "Fourth line",
          "Fifth line",
          "Sixth line",
        ].join("\n"),
      }],
    });
    render(<InboxView />);

    const summary = screen.getByTestId("queue-item-summary-item-long");
    expect(summary).toHaveClass("line-clamp-4");

    const toggle = screen.getByRole("button", { name: /show full summary/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);

    expect(summary).not.toHaveClass("line-clamp-4");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: /collapse summary/i })).toBeInTheDocument();
  });

  it("expands a completion card from its bounded summary to the full answer", () => {
    const answer = `${"a".repeat(500)}\n\nThe conclusion after the summary bound.`;
    useQueueStore.setState({
      items: [{
        id: "agent-completed:agent-1:turn-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: answer.slice(0, 500),
        response_text: answer,
      }],
    });
    render(<InboxView />);

    const summary = screen.getByTestId("queue-item-summary-agent-completed:agent-1:turn-1");
    expect(summary).not.toHaveTextContent("The conclusion after the summary bound.");

    fireEvent.click(screen.getByRole("button", { name: /show full summary/i }));

    expect(summary).toHaveTextContent("The conclusion after the summary bound.");
  });

  it("does not offer expansion when the summary is already the full answer", () => {
    useQueueStore.setState({
      items: [{
        id: "agent-completed:agent-1:turn-2",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: "Short.",
        response_text: "Short.",
      }],
    });
    render(<InboxView />);

    expect(screen.queryByRole("button", { name: /show full summary/i })).not.toBeInTheDocument();
  });

  it("clear item button removes item", () => {
    useQueueStore.setState({
      items: [{
        id: "item-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: "Done.",
      }],
    });
    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /clear item/i }));
    expect(screen.queryByText("My Coder")).not.toBeInTheDocument();
    expect(screen.getByText("No completions yet.")).toBeInTheDocument();
  });

  it("does not offer local acknowledgement controls for automation approval projections", () => {
    useQueueStore.setState({
      items: [{
        id: "automation-approval:wf:run:gate",
        type: "approval_request",
        timestamp: Date.now(),
        read: false,
        notification_title: "Release gate",
        summary: "Approve the deployment?",
        approval_choices: ["Approve", "Reject"],
        automation_approval: {
          blueprint_id: "wf",
          blueprint_path: "automation.json",
          run_id: "run",
          node: "gate",
        },
      }],
    });

    render(<InboxView />);

    expect(screen.queryByRole("button", { name: /clear item/i })).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("Release gate"));
    expect(useQueueStore.getState().items[0].read).toBe(false);
  });

  it("surfaces pending decisions above a large history and resolves only the chosen request", async () => {
    const history: QueueItem[] = Array.from({ length: 2_000 }, (_, index) => ({
      id: `update-${index}`, type: "agent_update", timestamp: 500 - index,
      read: false, notification_title: `Fleet update ${index}`,
    }));
    const approval = (id: string, status: QueueItem["notification_status"]): QueueItem => ({
      id, type: "approval_request", timestamp: 10, read: true,
      inbox_notification_id: id, notification_title: id, notification_status: status,
      approval_choices: ["Approve", "Reject"],
    });
    useQueueStore.setState({
      items: [...history, approval("Pending decision A", "awaiting_reply"), approval("Pending decision B", "awaiting_reply"),
        approval("Expired decision", "expired")],
      preferences: normalizeQueuePreferences({ unread_only: true }),
    });
    const resolveApprovalRequest = vi.spyOn(useQueueStore.getState(), "resolveApprovalRequest").mockResolvedValue(undefined);
    try {
      render(<InboxView />);
      const choices = screen.getAllByLabelText("Approval choices");
      expect(choices).toHaveLength(2);
      expect(screen.queryByText("Expired decision")).not.toBeInTheDocument();
      expect(screen.queryByText("Fleet update 18")).not.toBeInTheDocument();
      fireEvent.click(within(choices[0]).getByRole("button", { name: "Approve" }));
      await waitFor(() => expect(resolveApprovalRequest).toHaveBeenCalledTimes(1));
      expect(resolveApprovalRequest).toHaveBeenCalledWith(expect.objectContaining({ id: "Pending decision A" }), "Approve");
      expect(within(choices[1]).getByRole("button", { name: "Approve" })).toBeEnabled();
    } finally {
      resolveApprovalRequest.mockRestore();
    }
  });

  it("resolves automation approval projections from the Inbox", async () => {
    useQueueStore.setState({
      items: [{
        id: "automation-approval:wf:run:gate",
        type: "approval_request",
        timestamp: Date.now(),
        read: false,
        notification_title: "Release gate",
        summary: "Approve the deployment?",
        approval_choices: ["Approve", "Reject"],
        automation_approval: {
          blueprint_id: "wf",
          blueprint_path: "automation.json",
          run_id: "run",
          node: "gate",
        },
      }],
    });

    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /^approve$/i }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("automation_approve", {
        blueprintId: "wf",
        runId: "run",
        blueprintPath: "automation.json",
        node: "gate",
        granted: true,
        actor: "user",
        note: null,
      });
    });
  });

  it("keeps an automation approval actionable and reports a resolution failure", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("run is no longer awaiting approval"));
    useQueueStore.setState({
      items: [{
        id: "automation-approval:wf:run:gate",
        type: "approval_request",
        timestamp: Date.now(),
        read: false,
        notification_title: "Release gate",
        summary: "Approve the deployment?",
        approval_choices: ["Approve", "Reject"],
        automation_approval: {
          blueprint_id: "wf",
          blueprint_path: "automation.json",
          run_id: "run",
          node: "gate",
        },
      }],
    });

    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /^reject$/i }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Could not resolve this approval: run is no longer awaiting approval",
    );
    expect(screen.getByRole("button", { name: /^approve$/i })).toBeEnabled();
  });

  it("mark all read button appears and calls markAllRead", () => {
    useQueueStore.setState({
      items: [{
        id: "item-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: false,
        agent_name: "My Coder",
        summary: "Done.",
      }],
    });
    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /mark all read/i }));
    expect(useQueueStore.getState().items[0].read).toBe(true);
  });

  it("uses matching highlighted header button treatment for mark and clear actions", () => {
    useQueueStore.setState({
      items: [{
        id: "item-1",
        type: "agent_completed",
        timestamp: Date.now(),
        read: true,
        agent_name: "My Coder",
        summary: "Done.",
      }],
    });

    render(<InboxView />);

    expect(screen.getByRole("button", { name: /mark all read/i })).toHaveClass(
      "rounded-md",
      "px-2",
      "py-1",
      "hover:bg-wardian-card-bg-muted",
    );
    expect(screen.getByRole("button", { name: /clear read/i })).toHaveClass(
      "rounded-md",
      "px-2",
      "py-1",
      "hover:bg-wardian-card-bg-muted",
    );
  });

  it("clear read button removes read items and keeps unread items", () => {
    useQueueStore.setState({
      items: [
        {
          id: "read-item",
          type: "agent_completed",
          timestamp: Date.now(),
          read: true,
          agent_name: "Read Agent",
          summary: "Old result.",
        },
        {
          id: "unread-item",
          type: "automation_completed",
          timestamp: Date.now(),
          read: false,
          automation_name: "Unread Automation",
          status: "completed",
          summary: "Fresh result.",
        },
      ],
    });

    render(<InboxView />);
    fireEvent.click(screen.getByRole("button", { name: /clear read/i }));

    expect(screen.queryByText("Read Agent")).not.toBeInTheDocument();
    expect(screen.getByText("Unread Automation")).toBeInTheDocument();
  });

  it("keeps read action-needed prompts when clearing read completions", () => {
    useQueueStore.setState({
      items: [{
        id: "read-action",
        type: "action_needed",
        timestamp: Date.now(),
        read: true,
        agent_name: "Read Action",
        summary: "Choose an action.",
      }],
    });

    render(<InboxView />);

    expect(screen.getByRole("button", { name: /clear read/i })).toBeDisabled();
    expect(screen.getByText("Read Action")).toBeInTheDocument();
  });

  it("keeps queue cards from shrinking when the list overflows", () => {
    useQueueStore.setState({
      items: Array.from({ length: 24 }, (_, index) => ({
        id: `item-${index}`,
        type: "agent_completed",
        timestamp: Date.now() - index,
        read: false,
        agent_name: `Agent ${index}`,
        summary: `Completed task ${index}.`,
      })),
    });

    render(<InboxView />);

    const firstCard = screen.getByText("Agent 0").closest(".group");
    expect(firstCard).toHaveClass("shrink-0");
    expect(firstCard?.parentElement).toHaveClass("flex-1", "min-h-0", "overflow-y-auto");
  });

  it("loads older Inbox items in 20-item batches as the list is scrolled", () => {
    useQueueStore.setState({
      items: Array.from({ length: 60 }, (_, index) => ({
        id: `item-${index}`,
        type: "agent_completed",
        timestamp: Date.now() - index,
        read: false,
        agent_name: `Agent ${index}`,
        summary: `Completed task ${index}.`,
      })),
    });

    render(<InboxView />);

    expect(screen.getByText("Agent 19")).toBeInTheDocument();
    expect(screen.queryByText("Agent 20")).not.toBeInTheDocument();

    const scrollRegion = screen.getByTestId("inbox-scroll-region");
    Object.defineProperties(scrollRegion, {
      clientHeight: { configurable: true, value: 100 },
      scrollHeight: { configurable: true, value: 1000 },
      scrollTop: { configurable: true, value: 0, writable: true },
    });
    fireEvent.scroll(scrollRegion);
    expect(screen.queryByText("Agent 20")).not.toBeInTheDocument();

    scrollRegion.scrollTop = 900;
    fireEvent.scroll(scrollRegion);
    expect(screen.getByText("Agent 39")).toBeInTheDocument();
    expect(screen.queryByText("Agent 40")).not.toBeInTheDocument();

    fireEvent.scroll(scrollRegion);
    expect(screen.getByText("Agent 59")).toBeInTheDocument();
  });

  it("allows loading older items when the initial list does not overflow", () => {
    useQueueStore.setState({
      items: Array.from({ length: 21 }, (_, index) => ({
        id: `item-${index}`,
        type: "agent_completed",
        timestamp: Date.now() - index,
        read: false,
        agent_name: `Agent ${index}`,
        summary: `Completed task ${index}.`,
      })),
    });

    render(<InboxView />);

    expect(screen.getByText("Agent 19")).toBeInTheDocument();
    expect(screen.queryByText("Agent 20")).not.toBeInTheDocument();
    const scrollRegion = screen.getByTestId("inbox-scroll-region");
    Object.defineProperties(scrollRegion, {
      clientHeight: { configurable: true, value: 1000 },
      scrollHeight: { configurable: true, value: 1000 },
      scrollTop: { configurable: true, value: 0 },
    });
    fireEvent.click(screen.getByRole("button", { name: "Load older Inbox items" }));
    expect(screen.getByText("Agent 20")).toBeInTheDocument();
  });
});

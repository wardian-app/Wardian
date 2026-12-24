import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Terminal } from "@xterm/xterm";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChatEvent } from "../../types";
import {
  clearStoredRemoteIdentity,
  createRemoteDeviceKeyPair,
  defaultRemoteDeviceLabel,
  loadStoredRemoteIdentity,
  saveStoredRemoteIdentity,
  signRemoteAuthChallenge,
} from "./remoteIdentity";
import { type RemoteAgentChatPage, remoteClient } from "./remoteClient";
import { RemoteBottomNav } from "./RemoteBottomNav";
import { RemoteMobileApp } from "./RemoteMobileApp";
import { RemoteWatchlistView } from "./RemoteWatchlistView";
import { useRemoteStore } from "./useRemoteStore";
import { useSettingsStore } from "../../store/useSettingsStore";

/** Opens every collapsed turn-work summary so its step rows render. */
async function expandTurnWork() {
  await waitFor(() => expect(document.querySelector('[data-testid="chat-turn-work-summary"]')).not.toBeNull());
  for (const button of Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid="chat-turn-work-summary"] > button[aria-expanded="false"]'))) {
    fireEvent.click(button);
  }
}


vi.mock("./remoteIdentity", () => ({
  createRemoteDeviceKeyPair: vi.fn(),
  defaultRemoteDeviceLabel: vi.fn(),
  loadStoredRemoteIdentity: vi.fn(),
  saveStoredRemoteIdentity: vi.fn(),
  signRemoteAuthChallenge: vi.fn(),
  clearStoredRemoteIdentity: vi.fn(),
}));

const fetchMock = vi.fn();
globalThis.fetch = fetchMock;
const chatPageFields: Omit<RemoteAgentChatPage, "events"> = {
  session_id: "agent-1", conversation_id: "fixture-conversation", generation: "fixture-generation",
  source_epoch: null, revision: "fixture-revision", unchanged: false, reset: false,
  progress: "ready", aliases: [], removed_ids: [], detail: null,
  bytes_read: 0, records_decoded: 0, next_before: null,
};
let scrollIntoViewMock: ReturnType<typeof vi.fn>;
let clipboardWriteTextMock: ReturnType<typeof vi.fn>;

class MockWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 3;
  static instances: MockWebSocket[] = [];

  sent: string[] = [];
  listeners: Record<string, Array<(event: any) => void>> = {};
  readyState = MockWebSocket.CONNECTING;

  constructor(readonly url: string) {
    MockWebSocket.instances.push(this);
  }

  addEventListener(type: string, listener: (event: any) => void) {
    this.listeners[type] = [...(this.listeners[type] ?? []), listener];
  }

  send(payload: string) {
    this.sent.push(payload);
  }

  close() {
    this.readyState = MockWebSocket.CLOSED;
  }

  emit(type: string, event: any = {}) {
    if (type === "open") this.readyState = MockWebSocket.OPEN;
    if (type === "close") this.readyState = MockWebSocket.CLOSED;
    for (const listener of this.listeners[type] ?? []) listener(event);
  }
}

function bytesToBase64(bytes: number[]) {
  return btoa(String.fromCharCode(...bytes));
}

function remoteTerminalRegisteredMessage(options: { owner?: boolean; generation?: number; state?: string } = {}) {
  const generation = options.generation ?? 1;
  const presentationId = "remote:presentation-1";
  return {
    type: "registered",
    protocol_version: 2,
    presentation: {
      presentation_id: presentationId,
      client_kind: "remote",
      desired_geometry: { cols: 80, rows: 24 },
      visibility: "visible",
      render_state: "mounted",
      interaction_capability: "interactive",
      interaction_sequence: 1,
      requires_resync: false,
    },
    broker_state: {
      session_id: "agent-1",
      runtime_generation: generation,
      lease_epoch: 1,
      stream_sequence: 1,
      interaction_sequence: 1,
      geometry: { cols: 80, rows: 24 },
      owner_presentation_id: options.owner ? presentationId : "desktop:presentation-1",
      pending_activation: null,
      runtime_state: "live",
    },
    initial_snapshot: {
      snapshot_id: `snapshot-${generation}`,
      session_id: "agent-1",
      runtime_generation: generation,
      sequence_barrier: 1,
      geometry: { cols: 80, rows: 24 },
      terminal_state_base64: btoa(options.state ?? "ready"),
      visible_grid: options.state ?? "ready",
      scrollback: [],
    },
  };
}

function remoteTerminalSnapshotMessage(
  state: string,
  sequenceBarrier = 2,
  scrollback: string[] = [],
) {
  return {
    type: "snapshot",
    snapshot: {
      snapshot_id: `snapshot-${sequenceBarrier}`,
      session_id: "agent-1",
      runtime_generation: 1,
      sequence_barrier: sequenceBarrier,
      geometry: { cols: 80, rows: 24 },
      terminal_state_base64: btoa(state),
      visible_grid: state,
      scrollback,
    },
  };
}

function remoteTerminalEventsMessage(chunks: Uint8Array[], startSequence = 2) {
  const events = chunks.map((chunk, index) => ({
    type: "output",
    sequence: startSequence + index,
    runtime_generation: 1,
    bytes_base64: bytesToBase64([...chunk]),
  }));
  const nextSequence = startSequence + chunks.length - 1;
  return {
    type: "events",
    batch: {
      status: "events",
      runtime_generation: 1,
      events,
      next_sequence: nextSequence,
      available_from_sequence: startSequence,
      latest_sequence: nextSequence,
      recovery_snapshot: null,
    },
  };
}

function mockRemoteAgentDetailFetch(
  provider: string,
  options: {
    chatEvents?: AgentChatEvent[];
    status?: string;
  } = {},
) {
  const { chatEvents = [], status = "Idle" } = options;
  fetchMock.mockImplementation((url: string, init?: RequestInit) => {
    const requestUrl = new URL(url, "http://wardian.test");
    if (url === "/remote/api/session") {
      return Promise.resolve(
        new Response(
          JSON.stringify({
            csrf_nonce: "csrf-1",
            expires_at: "2026-05-21T08:05:00.000Z",
            absolute_expires_at: "2026-05-21T20:00:00.000Z",
          }),
          { status: 200 },
        ),
      );
    }
    if (url === "/remote/api/agents") {
      return Promise.resolve(
        new Response(
          JSON.stringify({
            agents: [
              {
                session_id: "agent-1",
                session_name: "Coder",
                agent_class: "Coder",
                provider,
                workspace: "<absolute-workspace-path>",
                status,
                latest_text: null,
              },
            ],
          }),
          { status: 200 },
        ),
      );
    }
    if (url === "/remote/api/automations") {
      return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
    }
    if (requestUrl.pathname === "/remote/api/agents/agent-1/chat") {
      const pageSize = 40;
      const before = requestUrl.searchParams.get("before");
      const requestedBefore = before === null ? null : Number(before);
      const end = typeof requestedBefore === "number" && Number.isInteger(requestedBefore)
        ? Math.min(Math.max(requestedBefore, 0), chatEvents.length)
        : chatEvents.length;
      const start = Math.max(0, end - pageSize);
      return Promise.resolve(
        new Response(
          JSON.stringify({
            ...chatPageFields,
            events: chatEvents.slice(start, end),
            next_before: start > 0 ? String(start) : null,
          }),
          { status: 200 },
        ),
      );
    }
    if (url === "/remote/api/agents/action" && init?.method === "POST") {
      return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
    }
    if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
      return Promise.resolve(
        new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
          status: 200,
        }),
      );
    }
    return Promise.resolve(new Response("{}", { status: 404 }));
  });
}

const initialRemoteStoreState = useRemoteStore.getState();

describe("RemoteMobileApp", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    clipboardWriteTextMock = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: clipboardWriteTextMock },
    });
    vi.mocked(Terminal).mockImplementation(function MockTerminal(options) {
      const textarea = document.createElement("textarea");
      let terminalElement: HTMLElement | undefined;
      const terminal = {
        get element() {
          return terminalElement;
        },
        open: vi.fn((element: HTMLElement) => {
          terminalElement = element;
        }),
        write: vi.fn((_data: string | Uint8Array, callback?: () => void) => callback?.()),
        resize: vi.fn(),
        clear: vi.fn(),
        onData: vi.fn(),
        onBinary: vi.fn(),
        onTitleChange: vi.fn(),
        onResize: vi.fn(),
        onScroll: vi.fn(),
        reset: vi.fn(),
        dispose: vi.fn(),
        focus: vi.fn(),
        attachCustomKeyEventHandler: vi.fn(),
        parser: { registerCsiHandler: vi.fn(() => ({ dispose: vi.fn() })) },
        selectAll: vi.fn(),
        loadAddon: vi.fn(),
        registerLinkProvider: vi.fn(() => ({ dispose: vi.fn() })),
        scrollLines: vi.fn(),
        scrollToBottom: vi.fn(),
        scrollToTop: vi.fn(),
        textarea,
        buffer: { active: { type: "normal" } },
        modes: { mouseTrackingMode: "none" },
        options: { ...(options ?? {}) },
        cols: 80,
        rows: 24,
      } as unknown as Terminal;
      return terminal;
    });
    scrollIntoViewMock = vi.fn();
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      value: scrollIntoViewMock,
    });
    MockWebSocket.instances = [];
    vi.stubGlobal("WebSocket", MockWebSocket);
    document.documentElement.removeAttribute("style");
    document.documentElement.removeAttribute("data-theme");
    window.localStorage.clear();
    window.history.pushState({}, "", "/remote");
    useSettingsStore.setState({
      theme: "system",
      terminalFontSize: 14,
      terminalFontFamily: "",
    });
    vi.mocked(createRemoteDeviceKeyPair).mockResolvedValue({
      privateKey: { type: "private" } as CryptoKey,
      publicKeySpkiDerBase64: "phone-spki",
    });
    vi.mocked(defaultRemoteDeviceLabel).mockReturnValue("Pixel phone");
    vi.mocked(loadStoredRemoteIdentity).mockResolvedValue(null);
    vi.mocked(saveStoredRemoteIdentity).mockResolvedValue(undefined);
    vi.mocked(clearStoredRemoteIdentity).mockResolvedValue(undefined);
    vi.mocked(signRemoteAuthChallenge).mockResolvedValue("signature-der");
    useRemoteStore.setState({
      agents: [],
      automations: [],
      remoteQueueItems: [],
      watchlists: [],
      teams: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      mobileCollapsedTeamIds: [],
      status: "loading",
      activeAgentId: null,
      activeAgentViewMode: "terminal",
      remoteAgentDefaultViewMode: "terminal",
      remoteTerminalFontSize: 11,
      activeAgentViewModesById: {},
      terminalSnapshot: null,
      terminalLoading: false,
      terminalError: "",
      chatEvents: [],
      chatLoading: false,
      chatError: "",
      sending: false,
      load: initialRemoteStoreState.load,
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    remoteClient.setCsrfNonce(null);
  });

  it("labels the global mobile watchlist All Agents", () => {
    render(<RemoteWatchlistView />);

    expect(screen.getByText("All Agents")).toBeVisible();
  });

  it("collapses team members locally from the mobile watchlist chevron", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          observed_model: { model: "model-b", source: "last_turn" },
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
        {
          session_id: "agent-2",
          session_name: "Beta",
          agent_class: "Reviewer",
          provider: "claude",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [{ id: "team-1", name: "Core Team", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      mobileCollapsedTeamIds: [],
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      status: "ready",
    });

    render(<RemoteWatchlistView />);

    expect(screen.getByText("Alpha")).toBeVisible();
    expect(screen.getByText("model-b", { exact: true })).toBeVisible();
    expect(screen.getByRole("button", { name: "Open Alpha details" })).toHaveAccessibleDescription(
      "model-b. Reported on the last turn.",
    );
    expect(screen.getByRole("button", { name: "Open Beta details" })).not.toHaveAccessibleDescription();
    await userEvent.click(screen.getByRole("button", { name: "Collapse Core Team" }));
    expect(screen.queryByText("Alpha")).not.toBeInTheDocument();
    expect(screen.queryByText("Beta")).not.toBeInTheDocument();
    expect(screen.getByText("Core Team")).toBeVisible();
  });

  it("keeps mobile team collapse scoped to the active watchlist", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
        {
          session_id: "agent-2",
          session_name: "Beta",
          agent_class: "Reviewer",
          provider: "claude",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [{ id: "team-1", name: "Core Team", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [
        { id: "today", name: "Today", entries: [{ type: "team", teamId: "team-1" }] },
        { id: "later", name: "Later", entries: [{ type: "team", teamId: "team-1" }] },
      ],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      mobileCollapsedTeamIds: [],
      mobileCollapsedTeamIdsByList: {},
      activeWatchlistId: "today",
      activeRemoteTab: "watchlist",
      status: "ready",
    });

    render(<RemoteWatchlistView />);

    await userEvent.click(screen.getByRole("button", { name: "Collapse Core Team" }));
    expect(screen.queryByText("Alpha")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Later" }));

    expect(screen.getByRole("button", { name: "Collapse Core Team" })).toBeVisible();
    expect(screen.getByText("Alpha")).toBeVisible();
    expect(screen.getByText("Beta")).toBeVisible();
  });

  it("opens agent detail when a mobile watchlist row is tapped", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      mobileCollapsedTeamIds: [],
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      status: "ready",
    });

    render(<RemoteWatchlistView />);

    await userEvent.click(screen.getByRole("button", { name: "Open Alpha details" }));
    expect(useRemoteStore.getState().activeAgentId).toBe("agent-1");
  });

  it("leaves transcript touch selection entirely to the browser", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      mobileCollapsedTeamIds: [],
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: "agent-1",
      activeAgentViewMode: "chat",
      chatEvents: [
        {
          id: "assistant-message",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "assistant",
          text: "Select this transcript text.",
          title: null,
          status: null,
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
      ],
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);
    await vi.dynamicImportSettled();

    const detail = await screen.findByTestId("remote-agent-detail");
    const transcriptText = within(screen.getByLabelText("assistant message")).getByText("Select this transcript text.");
    fireEvent.touchStart(transcriptText, { touches: [{ clientX: 12, clientY: 240 }] });
    expect(fireEvent.touchMove(transcriptText, { touches: [{ clientX: 104, clientY: 246 }] })).toBe(true);
    fireEvent.touchEnd(transcriptText, { changedTouches: [{ clientX: 104, clientY: 246 }], touches: [] });

    expect(useRemoteStore.getState().activeAgentId).toBe("agent-1");
    expect(detail).toBeVisible();
  });

  it("returns from agent detail to the watchlist when browser history goes back", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      mobileCollapsedTeamIds: [],
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open Alpha details" }));
    expect(await screen.findByTestId("remote-agent-detail")).toBeVisible();

    act(() => {
      window.dispatchEvent(new PopStateEvent("popstate", { state: {} }));
    });

    expect(useRemoteStore.getState().activeAgentId).toBeNull();
    expect(screen.getByTestId("remote-watchlist-view")).toBeVisible();
  });

  it("opens remote settings from the watchlist header and closes it from browser history", async () => {
    useRemoteStore.setState({
      agents: [],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open remote settings" }));
    await act(async () => { await import("./RemoteSettingsView"); });
    expect(await screen.findByRole("heading", { name: "Settings" })).toBeVisible();
    expect(screen.queryByTestId("remote-watchlist-view")).not.toBeInTheDocument();

    act(() => {
      window.dispatchEvent(new PopStateEvent("popstate", { state: {} }));
    });

    expect(screen.queryByRole("heading", { name: "Settings" })).not.toBeInTheDocument();
    expect(screen.getByTestId("remote-watchlist-view")).toBeVisible();
  });

  it("applies the selected remote theme without calling desktop settings commands", async () => {
    useRemoteStore.setState({
      agents: [],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open remote settings" }));
    await act(async () => { await import("./RemoteSettingsView"); });
    await userEvent.selectOptions(await screen.findByLabelText("Theme"), "dark");

    expect(useSettingsStore.getState().theme).toBe("dark");
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
  });

  it("uses the remote default agent detail view selected in settings", async () => {
    mockRemoteAgentDetailFetch("codex");
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open remote settings" }));
    await userEvent.selectOptions(screen.getByLabelText("Agent detail default"), "chat");
    await userEvent.click(screen.getByRole("button", { name: "Back to remote watchlist" }));

    await userEvent.click(screen.getByRole("button", { name: "Open Alpha details" }));

    expect(useRemoteStore.getState().activeAgentViewMode).toBe("chat");
    expect(screen.getByRole("button", { name: "Chat" })).toHaveAttribute("aria-pressed", "true");
  });

  it("loads the chat transcript when chat is the remote default agent detail view", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "default-chat-message",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "assistant",
          text: "Loaded default chat.",
          title: null,
          status: null,
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
      ],
    });
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open remote settings" }));
    await userEvent.selectOptions(screen.getByLabelText("Agent detail default"), "chat");
    await userEvent.click(screen.getByRole("button", { name: "Back to remote watchlist" }));
    await userEvent.click(screen.getByRole("button", { name: "Open Alpha details" }));

    expect(await screen.findByText("Loaded default chat.")).toBeVisible();
    expect(fetchMock).toHaveBeenCalledWith(
      "/remote/api/agents/agent-1/chat?limit=8&recent_preview=true&preview_backing_ids=%5B%5D",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("keeps the remote terminal default size independent from desktop settings", async () => {
    useSettingsStore.setState({ terminalFontSize: 16 });
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: "agent-1",
      activeAgentViewMode: "terminal",
      status: "ready",
      load: vi.fn(async () => {}),
    });
    vi.mocked(Terminal).mockClear();

    render(<RemoteMobileApp />);

    await waitFor(() => expect(Terminal).toHaveBeenCalled());
    expect(vi.mocked(Terminal).mock.calls[0]?.[0]).toEqual(
      expect.objectContaining({
        fontSize: 11,
      }),
    );
  });

  it("applies the selected remote terminal text size to remote terminal sessions", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      activeAgentId: null,
      status: "ready",
      load: vi.fn(async () => {}),
    });
    vi.mocked(Terminal).mockClear();

    render(<RemoteMobileApp />);

    await userEvent.click(screen.getByRole("button", { name: "Open remote settings" }));
    await userEvent.selectOptions(screen.getByLabelText("Terminal text size"), "16");
    await userEvent.click(screen.getByRole("button", { name: "Back to remote watchlist" }));
    await userEvent.click(screen.getByRole("button", { name: "Open Alpha details" }));

    await waitFor(() => expect(Terminal).toHaveBeenCalled());
    expect(vi.mocked(Terminal).mock.calls[0]?.[0]).toEqual(
      expect.objectContaining({
        fontSize: 16,
      }),
    );
  });

  it("updates the active remote tab from the compact mobile bottom nav", async () => {
    useRemoteStore.setState({
      activeRemoteTab: "watchlist",
      status: "ready",
    });

    render(<RemoteBottomNav />);

    expect(screen.getByRole("button", { name: "Agents" })).toHaveAttribute("aria-current", "page");
    expect(screen.queryByRole("button", { name: "Graph" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Garden" }));
    expect(useRemoteStore.getState().activeRemoteTab).toBe("garden");
  });

  it("opens the Garden from the Remote watchlist shell", async () => {
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      automations: [],
      teams: [],
      watchlists: [],
      watchlistPrefs: { columns: [], sort: null, preserve_team_grouping_when_sorted: false, collapsed_team_ids: [] },
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      mobileCollapsedTeamIds: [],
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);

    expect(screen.getByRole("navigation", { name: "Remote sections" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Agents" })).toHaveAttribute("aria-current", "page");
    expect(screen.getByTestId("remote-watchlist-view")).toBeVisible();
    expect(screen.getByRole("button", { name: "Open Alpha details" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Broadcast" })).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Prompt")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Garden" }));
    await act(async () => { await import("./RemoteGardenView"); });
    expect(await screen.findByRole("region", { name: "Garden map" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Garden" })).toBeVisible();
  });

  it("does not expose a broadcast prompt from the mobile watchlist", async () => {
    mockRemoteAgentDetailFetch("codex");

    render(<RemoteMobileApp />);

    expect(await screen.findByRole("button", { name: /Open Coder details/i })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Open broadcast prompt" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Broadcast" })).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Broadcast prompt")).not.toBeInTheDocument();
  });

  it("pairs from a QR URL, waits for desktop approval, then authenticates the phone", async () => {
    window.history.pushState(
      {},
      "",
      "/remote?pairing_offer_id=offer-1&nonce=nonce-1&server_fingerprint=desktop-fp",
    );
    let pairingStatusCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/pairing/submit" && init?.method === "POST") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              status: "pending",
              pairing_request_id: "pairing-request-1",
              device_id: "dev-1",
              public_key_fingerprint: "phone-fp",
              paired_at: null,
              expires_at: "2099-05-21T08:01:00.000Z",
            }),
            { status: 202 },
          ),
        );
      }
      if (url === "/remote/api/pairing/pairing-request-1") {
        pairingStatusCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              status: pairingStatusCalls === 1 ? "pending" : "approved",
              pairing_request_id: "pairing-request-1",
              device_id: "dev-1",
              public_key_fingerprint: "phone-fp",
              paired_at: pairingStatusCalls === 1 ? null : "2026-05-21T08:00:30.000Z",
              expires_at: "2099-05-21T08:01:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/auth/challenge" && init?.method === "POST") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              challenge_id: "challenge-1",
              device_id: "dev-1",
              origin: "https://wardian.tailnet.ts.net",
              server_identity_fingerprint: "desktop-fp",
              nonce: "auth-nonce",
              expires_at: "2026-05-21T08:02:00.000Z",
              audience: "wardian_remote_pwa",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/auth/session" && init?.method === "POST") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:15:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:15:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("Waiting for desktop approval.")).toBeVisible();
    expect(await screen.findByText("Coder")).toBeVisible();
    expect(saveStoredRemoteIdentity).toHaveBeenCalledWith(
      expect.objectContaining({
        device_id: "dev-1",
        public_key_fingerprint: "phone-fp",
        server_identity_fingerprint: "desktop-fp",
        origin: window.location.origin,
        private_key: { type: "private" },
      }),
    );
    expect(signRemoteAuthChallenge).toHaveBeenCalledWith(
      { type: "private" },
      expect.objectContaining({ challenge_id: "challenge-1" }),
    );
    const pairingSubmitCall = fetchMock.mock.calls.find(([url]) => url === "/remote/api/pairing/submit");
    expect(JSON.parse(pairingSubmitCall?.[1]?.body as string)).toEqual({
      pairing_offer_id: "offer-1",
      nonce: "nonce-1",
      device_label: "Pixel phone",
      public_key_spki_der_base64: "phone-spki",
    });
    const sessionCall = fetchMock.mock.calls.find(([url]) => url === "/remote/api/auth/session");
    expect(JSON.parse(sessionCall?.[1]?.body as string)).toEqual({
      challenge_id: "challenge-1",
      device_id: "dev-1",
      signature_der_base64: "signature-der",
    });
  });

  it("bootstraps the session nonce, shows the watchlist, and opens the status stream", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await screen.findByText("Coder");
    expect(screen.getByTestId("remote-mobile-app")).toHaveClass("h-dvh", "overflow-hidden");
    expect(screen.getByTestId("remote-watchlist-view")).toBeVisible();
    expect(screen.getByTestId("remote-scroll-region")).toHaveClass("min-h-0", "overflow-y-auto");
    expect(screen.getByTestId("remote-agent-list")).not.toHaveClass("grid-cols-1");
    expect(screen.getByTestId("remote-watchlist-agent-row")).toHaveTextContent("Coder");
    expect(screen.queryByRole("article", { name: /Coder/i })).not.toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledWith("/remote/api/session", expect.objectContaining({ method: "GET" }));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/remote/api/ws-ticket",
        expect.objectContaining({ method: "POST" }),
      );
    });
    expect(MockWebSocket.instances[0]?.url).toContain("/remote/api/status-stream");
    MockWebSocket.instances[0]?.emit("open");
    expect(JSON.parse(MockWebSocket.instances[0]?.sent[0] ?? "{}")).toEqual({ ticket: "ws-ticket-1", chat_changes: true });

    expect(screen.queryByLabelText("Prompt")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Broadcast" })).not.toBeInTheDocument();
    expect(fetchMock.mock.calls.some(([url]) => url === "/remote/api/agents/action")).toBe(false);
  });

  it("keeps the remote shell usable when automation listing is unavailable", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response("{}", { status: 404 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("Coder")).toBeVisible();
    expect(screen.queryByText("Desktop unreachable.")).not.toBeInTheDocument();
    expect(screen.getByTestId("remote-watchlist-view")).toBeVisible();
    expect(screen.getByRole("navigation", { name: "Remote sections" })).toBeVisible();
  });

  it("keeps the loaded roster visible when the live status stream is unavailable", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(new Response("{}", { status: 503 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("Coder")).toBeVisible();
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/remote/api/ws-ticket",
        expect.objectContaining({ method: "POST" }),
      );
    });
    expect(screen.queryByText("Desktop unreachable.")).not.toBeInTheDocument();
  });

  it("refreshes stale agent status when the mobile PWA regains focus", async () => {
    let agentListCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        agentListCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: agentListCalls === 1 ? "Processing..." : "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("Processing")).toBeVisible();

    window.dispatchEvent(new Event("focus"));

    await waitFor(() => expect(screen.getByText("Idle")).toBeVisible());
    expect(agentListCalls).toBeGreaterThanOrEqual(2);
  });

  it("opens a selected agent detail view with terminal attach selected by default, keeps chat one tap away, and sends prompts", async () => {
    let chatCalls = 0;
    let terminalCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        chatCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              ...chatPageFields,
              events: [
                {
                  id: "agent-1:1",
                  session_id: "agent-1",
                  provider: "codex",
                  kind: "message",
                  role: "assistant",
                  text: "I can see the selected conversation.",
                  title: null,
                  status: null,
                  turn_id: "turn-1",
                  source: "provider_log",
                  command: null,
                  exit_code: null,
                  path: null,
                  language: null,
                  created_at: "2026-05-21T08:00:00.000Z",
                  sequence: 1,
                  metadata: {},
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        terminalCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              snapshot: {
                cursor: `agent-1:${terminalCalls}`,
                text: "terminal says ready",
                truncated: false,
                omitted_bytes: 0,
              },
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    document.documentElement.style.setProperty("--color-wardian-card", "rgb(250, 251, 252)");
    document.documentElement.style.setProperty("--color-wardian-text", "rgb(17, 24, 39)");
    document.documentElement.style.setProperty("--color-wardian-accent", "rgb(146, 106, 9)");
    document.documentElement.style.setProperty("--color-wardian-border", "rgb(229, 231, 235)");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));

    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    expect(MockWebSocket.instances[1]?.url).toContain("/remote/api/agents/agent-1/terminal-stream");
    act(() => {
      MockWebSocket.instances[1]?.emit("open");
    });
    expect(JSON.parse(MockWebSocket.instances[1]?.sent[0] ?? "{}")).toEqual({
      protocol_version: 2,
      ticket: "ws-ticket-1",
      cols: 80,
      rows: 24,
    });
    act(() => {
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage()),
      });
    });
    await waitFor(() => {
      expect(MockWebSocket.instances[1]?.sent.map((payload) => JSON.parse(payload))).toContainEqual({
        type: "begin_activation",
        runtime_generation: 1,
        observed_lease_epoch: 1,
      });
    });
    expect(screen.queryByText("Mirror")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take terminal control" })).not.toBeInTheDocument();
    const terminalTicketCall = fetchMock.mock.calls
      .filter(([url]) => url === "/remote/api/ws-ticket")
      .map(([, init]) => JSON.parse(init?.body as string))
      .find((body) => body.stream === "terminal_attach");
    expect(terminalTicketCall).toEqual({ stream: "terminal_attach" });
    expect(terminalCalls).toBe(0);
    const terminalHost = screen.getByTestId("remote-terminal-attach");
    expect(terminalHost).toBeVisible();
    expect(terminalHost).toHaveClass("remote-terminal-input-guard", "remote-terminal-hide-composition", "overflow-hidden");
    expect(screen.getByTestId("remote-agent-detail")).toHaveClass("h-dvh", "overflow-hidden");
    expect(screen.getByRole("region", { name: "Coder terminal" })).toHaveClass("flex", "min-h-0", "flex-col", "overflow-hidden");
    expect(screen.getByTestId("remote-terminal-scroll-surface")).toHaveClass("min-h-0", "flex-1", "overflow-hidden");
    expect(screen.getByTestId("remote-terminal-scroll-surface")).not.toHaveClass("h-full");
    expect(terminalHost).not.toHaveClass("min-h-[280px]");
    const terminalCallsForOptions = vi.mocked(Terminal).mock.calls;
    const terminalOptions = terminalCallsForOptions[terminalCallsForOptions.length - 1]?.[0] as Record<string, unknown> | undefined;
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as {
      attachCustomKeyEventHandler?: ReturnType<typeof vi.fn>;
    };
    expect(terminalInstance.attachCustomKeyEventHandler).toHaveBeenCalledTimes(1);
    expect(terminalOptions?.theme).toEqual(
      expect.objectContaining({
        background: "rgb(250, 251, 252)",
        cursor: "rgb(146, 106, 9)",
        foreground: "rgb(17, 24, 39)",
        selectionBackground: "rgb(229, 231, 235)",
      }),
    );
    expect(terminalOptions?.cursorStyle).toBe("bar");
    expect(screen.getByRole("button", { name: "Terminal" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Chat" })).toHaveAttribute("aria-pressed", "false");
    expect(chatCalls).toBe(0);
    expect(scrollIntoViewMock).toHaveBeenCalled();
    // Keep drafts and uncertain attachment submissions alive across mode switches.
    expect(screen.getByLabelText("Prompt Coder")).not.toBeVisible();
    expect(screen.queryByRole("button", { name: "Send prompt" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Chat" }));
    expect(await screen.findByText("I can see the selected conversation.")).toBeVisible();
    expect(chatCalls).toBe(1);
    expect(screen.getByLabelText("Prompt Coder")).toBeVisible();
    await userEvent.type(screen.getByLabelText("Prompt Coder"), "what changed?");
    await userEvent.click(screen.getByRole("button", { name: "Send prompt" }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/remote/api/agents/action",
        expect.objectContaining({
          credentials: "same-origin",
          method: "POST",
          headers: expect.objectContaining({ "x-wardian-csrf": "csrf-1" }),
        }),
      );
    });
    const actionCall = fetchMock.mock.calls.find(([url]) => url === "/remote/api/agents/action");
    expect(JSON.parse(actionCall?.[1]?.body as string)).toEqual({
      action: "send_prompt",
      target: "agent-1",
      prompt: "what changed?",
      chat_composer: true,
    });
  });

  it("keeps the mobile chat composer editable while the selected agent is processing", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Processing...",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        return Promise.resolve(new Response(JSON.stringify({ ...chatPageFields, events: [] }), { status: 200 }));
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    const input = await screen.findByLabelText("Prompt Coder");
    expect(input).not.toBeDisabled();

    await userEvent.type(input, "continue while running");
    await userEvent.click(screen.getByRole("button", { name: "Queue prompt" }));
    expect(await screen.findByText(/Queued until idle/)).toBeVisible();
    expect(input).toHaveFocus();
    expect(fetchMock.mock.calls.some(([url]) => url === "/remote/api/agents/action")).toBe(false);
    await userEvent.type(input, "next message");
    act(() => useRemoteStore.setState(({ agents }) => ({ agents: agents.map((a) => ({ ...a, status: "Idle" })) })));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/remote/api/agents/action",
        expect.objectContaining({
          credentials: "same-origin",
          method: "POST",
        }),
      );
    });
    const actionCall = fetchMock.mock.calls.find(([url]) => url === "/remote/api/agents/action");
    expect(JSON.parse(actionCall?.[1]?.body as string)).toEqual({
      action: "send_prompt",
      target: "agent-1",
      prompt: "continue while running",
      chat_composer: true,
    });
  });

  it("sends typed slash commands through command input mode without a composer toggle", async () => {
    mockRemoteAgentDetailFetch("codex");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    expect(screen.queryByRole("button", { name: "Command mode" })).not.toBeInTheDocument();
    await userEvent.type(await screen.findByLabelText("Prompt Coder"), "/status");
    await userEvent.click(screen.getByRole("button", { name: "Send prompt" }));

    await waitFor(() => {
      const actionCall = fetchMock.mock.calls.find(([url, init]) => url === "/remote/api/agents/action" && init?.method === "POST");
      expect(actionCall).toBeTruthy();
      expect(JSON.parse(actionCall?.[1]?.body as string)).toEqual({
        action: "send_prompt",
        target: "agent-1",
        prompt: "/status",
        input_mode: "command",
        chat_composer: true,
      });
    });
  });

  it("registers an HTTP-only remote terminal link provider", async () => {
    mockRemoteAgentDetailFetch("codex");
    const openWindow = vi.spyOn(window, "open").mockReturnValue({} as Window);

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));

    const terminal = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find(Boolean) as unknown as {
        buffer: { active: { getLine: (line: number) => unknown } };
        options: { linkHandler?: { allowNonHttpProtocols?: boolean } };
        registerLinkProvider: ReturnType<typeof vi.fn>;
      };
    const line = "See https://wardian.org/docs and file:///C:/host/report.md";
    terminal.buffer.active.getLine = () => ({ translateToString: () => line });
    const provider = terminal.registerLinkProvider.mock.calls[0]?.[0] as {
      provideLinks: (line: number, callback: (links: Array<{ text: string; activate: () => void }> | undefined) => void) => void;
    };

    const links = await new Promise<Array<{ text: string; activate: () => void }> | undefined>((resolve) => {
      provider.provideLinks(1, resolve);
    });
    links?.[0]?.activate();

    expect(terminal.registerLinkProvider).toHaveBeenCalledTimes(1);
    expect(terminal.options.linkHandler?.allowNonHttpProtocols).toBe(false);
    expect(links?.map((link) => link.text)).toEqual(["https://wardian.org/docs"]);
    expect(openWindow).toHaveBeenCalledWith("https://wardian.org/docs", "_blank", "noopener,noreferrer");
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("renders remote chat messages with the shared desktop bubble, markdown, and copy behavior", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "user-message",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "user",
          text: "Make the messages wider.",
          title: null,
          status: null,
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T07:59:00.000Z",
          sequence: 1,
          metadata: {},
        },
        {
          id: "assistant-markdown",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "assistant",
          text: "Use **bold** and `npm test`.",
          title: null,
          status: null,
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 2,
          metadata: {},
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    const userMessage = await screen.findByLabelText("user message");
    const agentMessage = await screen.findByLabelText("assistant message");
    // Remote shares the desktop renderer: user messages are right-aligned
    // accent bubbles on every surface, assistant messages plain full-width
    // text. Role stays carried by the label and the bubble rather than a
    // printed caption.
    expect(userMessage).toHaveClass("items-end");
    expect(within(userMessage).getByTestId("chat-user-bubble")).toHaveClass("chat-message-user");
    expect(agentMessage).toHaveClass("w-full");
    expect(within(userMessage).queryByText("You")).toBeNull();
    expect(within(agentMessage).queryByText("Agent")).toBeNull();
    expect(within(agentMessage).getByText("bold").tagName).toBe("STRONG");
    expect(within(agentMessage).getByText("npm test").tagName).toBe("CODE");

    fireEvent.contextMenu(within(agentMessage).getByText("bold"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Copy message" }));
    await waitFor(() => expect(clipboardWriteTextMock).toHaveBeenCalledWith("Use **bold** and `npm test`."));
  });

  it("opens labelled HTTP links from remote chat in a browser tab", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "assistant-link",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "assistant",
          text: "Review [PR #1324](https://github.com/wardian-app/Wardian/pull/1324), [host file](file:///C:/host/report.md), and ![host image](file:///C:/host/image.png).",
          title: null,
          status: null,
          turn_id: "turn-link",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
      ],
    });
    vi.mocked(openUrl).mockRejectedValueOnce(new Error("Tauri runtime unavailable"));
    const openWindow = vi.spyOn(window, "open").mockReturnValue({} as Window);

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    const link = await screen.findByRole("link", { name: "PR #1324" });
    expect(link).toHaveAttribute("href", "https://github.com/wardian-app/Wardian/pull/1324");
    expect(screen.queryByRole("link", { name: "host file" })).not.toBeInTheDocument();
    expect(screen.getByText("host image")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "file:///C:/host/image.png" })).not.toBeInTheDocument();
    expect(fireEvent.contextMenu(link)).toBe(true);
    expect(screen.queryByRole("menu", { name: "Message actions" })).not.toBeInTheDocument();
    fireEvent.click(link);

    expect(openWindow).toHaveBeenCalledWith(
      "https://github.com/wardian-app/Wardian/pull/1324",
      "_blank",
      "noopener,noreferrer",
    );
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("submits remote approval choices through the PWA prompt action", async () => {
    mockRemoteAgentDetailFetch("codex", {
      status: "Action Required",
      chatEvents: [
        {
          id: "approval-required",
          session_id: "agent-1",
          provider: "codex",
          kind: "approval",
          role: null,
          text: "Do you want to proceed?\n\n1. Yes, and always allow\n2. No",
          title: "Approval required",
          status: "action_required",
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    expect(await screen.findByTestId("chat-activity-row-approval")).toHaveTextContent(
      "Action required. Choose a response or type below.",
    );
    await userEvent.click(await screen.findByRole("button", { name: "Send approval response 1: Yes, and always allow" }));

    await waitFor(() => {
      const actionCall = fetchMock.mock.calls.find(([url, init]) => url === "/remote/api/agents/action" && init?.method === "POST");
      expect(actionCall).toBeTruthy();
      expect(JSON.parse(actionCall?.[1]?.body as string)).toEqual({
        action: "send_prompt",
        target: "agent-1",
        prompt: "1",
        chat_composer: true,
      });
    });
  });

  it("hides remote action-required status cue rows while keeping approval choices actionable", async () => {
    mockRemoteAgentDetailFetch("codex", {
      status: "Action Required",
      chatEvents: [
        {
          id: "status-action-required",
          session_id: "agent-1",
          provider: "codex",
          kind: "status",
          role: null,
          text: "Status: action required",
          title: null,
          status: "action_required",
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
        {
          id: "approval-required",
          session_id: "agent-1",
          provider: "codex",
          kind: "approval",
          role: null,
          text: "Proceed?\n\n1. Yes\n2. No",
          title: "Approval required",
          status: "action_required",
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:01.000Z",
          sequence: 2,
          metadata: {},
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    expect(screen.queryByText("Status: action required")).not.toBeInTheDocument();
    expect(await screen.findByTestId("chat-activity-row-approval")).toHaveTextContent(
      "Action required. Choose a response or type below.",
    );
    expect(screen.getByRole("button", { name: "Send approval response 1: Yes" })).toBeVisible();
  });

  it("disables the remote chat composer when the selected agent cannot accept chat input", async () => {
    mockRemoteAgentDetailFetch("codex", { status: "Headless" });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    const input = await screen.findByLabelText("Prompt Coder");
    expect(input).toBeDisabled();
    expect(input).toHaveAttribute("placeholder", "Agent is headless");
    expect(screen.getByRole("button", { name: "Send prompt" })).toBeDisabled();
  });

  it("waits for the projected user row when remote delivery has no display receipt", async () => {
    let chatCalls = 0;
    let resolveRefresh: ((response: Response) => void) | null = null;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        chatCalls += 1;
        if (chatCalls === 1) {
          return Promise.resolve(new Response(JSON.stringify({ ...chatPageFields, events: [] }), { status: 200 }));
        }
        return new Promise<Response>((resolve) => {
          resolveRefresh = resolve;
        });
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await userEvent.type(await screen.findByLabelText("Prompt Coder"), "show status");
    await userEvent.click(screen.getByRole("button", { name: "Send prompt" }));

    expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();

    act(() => {
      resolveRefresh?.(
        new Response(
          JSON.stringify({
            ...chatPageFields,
            events: [
              {
                id: "confirmed-user",
                session_id: "agent-1",
                provider: "codex",
                kind: "message",
                role: "user",
                text: "show status",
                title: null,
                status: "succeeded",
                turn_id: "turn-1",
                source: "provider_log",
                command: null,
                exit_code: null,
                path: null,
                language: null,
                created_at: "2026-05-21T08:00:00.000Z",
                sequence: 1,
                metadata: {},
              },
            ],
          }),
          { status: 200 },
        ),
      );
    });

    await waitFor(() => expect(screen.getAllByLabelText("user message")).toHaveLength(1));
    expect(screen.getByLabelText("user message")).toHaveTextContent("show status");
  });

  it("clears the active remote chat immediately after a clear action succeeds", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    let chatCalls = 0;
    let settleAfterClear: ((response: Response) => void) | undefined;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        chatCalls += 1;
        if (chatCalls === 1) {
          return Promise.resolve(
            new Response(
              JSON.stringify({
                ...chatPageFields,
                events: [
                  {
                    id: "message-before-clear",
                    session_id: "agent-1",
                    provider: "codex",
                    kind: "message",
                    role: "assistant",
                    text: "Clear me from the PWA chat.",
                    title: null,
                    status: null,
                    turn_id: "turn-1",
                    source: "provider_log",
                    command: null,
                    exit_code: null,
                    path: null,
                    language: null,
                    created_at: "2026-05-21T08:00:00.000Z",
                    sequence: 1,
                    metadata: {},
                  },
                ],
              }),
              { status: 200 },
            ),
          );
        }
        return new Promise<Response>((resolve) => { settleAfterClear = resolve; });
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    expect(await screen.findByText("Clear me from the PWA chat.")).toBeVisible();
    act(() => useRemoteStore.setState(({ agents }) => ({
      chatPage: null, agents: agents.map((item) => ({ ...item, status: "Processing" })),
    })));
    await userEvent.type(screen.getByRole("textbox", { name: "Prompt Coder" }), "retired follow-up");
    await userEvent.click(screen.getByRole("button", { name: "Queue prompt" }));
    expect(screen.getByText(/Queued until idle/)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "New Session" }));
    act(() => useRemoteStore.setState(({ agents }) => ({ agents: agents.map((item) => ({ ...item, status: "Idle" })) })));
    expect(screen.queryByText(/Queued until idle/)).toBeNull();
    expect(fetchMock.mock.calls.filter(([url]) => url === "/remote/api/agents/action")).toHaveLength(1);
    await waitFor(() => {
      const actionCall = fetchMock.mock.calls.find(([url, init]) => url === "/remote/api/agents/action" && init?.method === "POST");
      expect(actionCall).toBeTruthy();
      expect(JSON.parse(actionCall?.[1]?.body as string)).toEqual({
        action: "clear",
        target: "agent-1",
      });
    });

    expect(screen.queryByText("Clear me from the PWA chat.")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("History is updating.");
    expect(screen.queryByText("No chat transcript yet.")).not.toBeInTheDocument();
    await act(async () => {
      settleAfterClear?.(new Response(JSON.stringify({
        ...chatPageFields, conversation_id: "after-clear-conversation", generation: "after-clear-generation",
        reset: true, events: [],
      }), { status: 200 }));
    });
    expect(await screen.findByText("No chat transcript yet.")).toBeVisible();
  });

  it("keeps a turn's collapsed work and its answer in place when an older mobile page loads", async () => {
    const chatEvents: AgentChatEvent[] = Array.from({ length: 45 }, (_, i) => ({
      id: `row-${i + 1}`, session_id: "agent-1", provider: "codex", kind: i >= 4 && i <= 6 ? "tool_result" : "message",
      role: i >= 4 && i <= 6 ? "tool" : "assistant", text: i >= 4 && i <= 6 ? `Full output ${i + 1}
Visible second line` : `Message ${i + 1}`,
      title: null, status: "succeeded", turn_id: `turn-${i}`, source: "provider_log", command: null,
      exit_code: 0, path: null, language: null, created_at: null, sequence: i + 1, metadata: {},
    }));
    mockRemoteAgentDetailFetch("codex", { chatEvents });
    render(<RemoteMobileApp />);
    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await screen.findByText("Message 45");
    const workRow = document.querySelector<HTMLElement>('[data-chat-row-key="turn-work:row-44"]')!;
    const answer = document.querySelector<HTMLElement>('[data-chat-row-key="row-45"]')!;
    expect(within(workRow).getByRole("button", { name: "Earlier work", expanded: false })).toBeVisible();
    expect(screen.queryByText(/Full output 6/)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Load older transcript" }));
    const header = await within(workRow).findByRole("button", { name: "Worked", expanded: false });
    expect(header).toBeVisible();
    expect(document.querySelector('[data-chat-row-key="turn-work:row-44"]')).toBe(workRow);
    expect(document.querySelector('[data-chat-row-key="row-45"]')).toBe(answer);
    await userEvent.click(header);
    expect(Array.from(workRow.querySelectorAll("[data-step-key]"), (step) => step.getAttribute("data-step-key")))
      .toEqual(["row-5", "row-6", "row-7"]);
  });

  it("loads older remote chat pages from the latest transcript window", async () => {
    const chatEvents: AgentChatEvent[] = Array.from({ length: 85 }, (_, index) => ({
      id: `message-${index + 1}`,
      session_id: "agent-1",
      provider: "codex",
      kind: "message",
      role: "assistant",
      text: `Message ${index + 1}`,
      title: null,
      status: null,
      turn_id: "turn-1",
      source: "provider_log",
      command: null,
      exit_code: null,
      path: null,
      language: null,
      created_at: `2026-05-21T08:${String(index).padStart(2, "0")}:00.000Z`,
      sequence: index + 1,
      metadata: {},
    }));
    mockRemoteAgentDetailFetch("codex", { chatEvents });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    expect(await screen.findByText("Message 85")).toBeVisible();
    expect(screen.queryByText("Message 1")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Load older transcript" }));
    expect(screen.queryByText("Message 1")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Load older transcript" }));
    expect(await screen.findByText("Message 1")).toBeVisible();
  });

  it("keeps long remote terminal fallback rows compact until expanded", async () => {
    const terminalOutput = Array.from({ length: 45 }, (_, index) => `terminal line ${index + 1}`).join("\n");
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "terminal-fallback",
          session_id: "agent-1",
          provider: "codex",
          kind: "terminal_output",
          role: null,
          text: terminalOutput,
          title: "Terminal output",
          status: null,
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: "terminal",
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await expandTurnWork();

    const row = screen.getByRole("button", { name: "Output for Terminal output", expanded: false });
    expect(screen.queryByText(/terminal line 45/)).toBeNull();

    fireEvent.contextMenu(row);
    await userEvent.click(screen.getByRole("menuitem", { name: "Copy terminal output" }));
    await waitFor(() => expect(clipboardWriteTextMock).toHaveBeenCalledWith(terminalOutput));

    await userEvent.click(row);
    expect(screen.getByText(/terminal line 1\b/)).toBeVisible();
    expect(screen.getByText(/terminal line 45/)).toBeVisible();
  });

  it("hides remote provider launch screens from the chat transcript", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "codex-launch",
          session_id: "agent-1",
          provider: "codex",
          kind: "terminal_output",
          role: null,
          text: "OpenAI Codex\nmodel\nworkspace\nready",
          title: "Codex started",
          status: null,
          turn_id: null,
          source: "watch_output",
          command: null,
          exit_code: null,
          path: null,
          language: "terminal",
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: { terminal_presentation: "launch" },
        },
        {
          id: "assistant-message",
          session_id: "agent-1",
          provider: "codex",
          kind: "message",
          role: "assistant",
          text: "Working on the requested change.",
          title: null,
          status: null,
          turn_id: null,
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: null,
          created_at: "2026-05-21T08:00:01.000Z",
          sequence: 2,
          metadata: {},
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));

    expect(await screen.findByText("Working on the requested change.")).toBeVisible();
    expect(screen.queryByTestId("terminal-fallback-row")).not.toBeInTheDocument();
    expect(screen.queryByText("Codex started")).not.toBeInTheDocument();
    expect(screen.queryByText(/Startup screen/)).not.toBeInTheDocument();
  });

  it("renders remote chat work logs with concrete tool call details", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Processing...",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              ...chatPageFields,
              events: [
                {
                  id: "shell-call-1",
                  session_id: "agent-1",
                  provider: "codex",
                  kind: "tool_call",
                  role: null,
                  text: null,
                  title: "exec_command_begin",
                  status: "running",
                  turn_id: null,
                  source: "provider_log",
                  command: "Get-ChildItem src/features/grid",
                  exit_code: null,
                  path: null,
                  language: "shell",
                  created_at: "2026-05-21T08:00:00.000Z",
                  sequence: 1,
                  metadata: { raw_type: "exec_command_begin" },
                },
                {
                  id: "shell-call-2",
                  session_id: "agent-1",
                  provider: "codex",
                  kind: "tool_call",
                  role: null,
                  text: null,
                  title: "exec_command_begin",
                  status: "running",
                  turn_id: null,
                  source: "provider_log",
                  command: "cargo test -p Wardian commands::terminal::tests",
                  exit_code: null,
                  path: null,
                  language: "shell",
                  created_at: "2026-05-21T08:00:01.000Z",
                  sequence: 2,
                  metadata: { raw_type: "exec_command_begin" },
                },
                {
                  id: "shell-result-1",
                  session_id: "agent-1",
                  provider: "codex",
                  kind: "tool_result",
                  role: "tool",
                  text: "commands::terminal::tests passed",
                  title: "Tool result",
                  status: "succeeded",
                  turn_id: null,
                  source: "provider_log",
                  command: null,
                  exit_code: 0,
                  path: null,
                  language: null,
                  created_at: "2026-05-21T08:00:02.000Z",
                  sequence: 3,
                  metadata: {},
                },
                {
                  id: "shell-call-3",
                  session_id: "agent-1",
                  provider: "codex",
                  kind: "tool_call",
                  role: null,
                  text: null,
                  title: "exec_command_begin",
                  status: "running",
                  turn_id: null,
                  source: "provider_log",
                  command: "npm run test -- src/features/grid/AgentChatView.test.tsx",
                  exit_code: null,
                  path: null,
                  language: "shell",
                  created_at: "2026-05-21T08:00:03.000Z",
                  sequence: 4,
                  metadata: { raw_type: "exec_command_begin" },
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await expandTurnWork();

    const article = screen.getByTestId("chat-turn-work-summary");

    expect(within(article).queryByTestId("chat-work-group")).toBeNull();

    expect(article).toHaveTextContent("Get-ChildItem src/features/grid");
    expect(article).toHaveTextContent("cargo test -p Wardian commands::terminal::tests");
    expect(article).toHaveTextContent("npm run test -- src/features/grid/AgentChatView.test.tsx");
    expect(article).not.toHaveTextContent("running");

    fireEvent.contextMenu(within(article).getByText("Running Get-ChildItem src/features/grid"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Copy work log" }));
    await waitFor(() => {
      expect(clipboardWriteTextMock).toHaveBeenCalledWith(expect.stringContaining("Get-ChildItem src/features/grid"));
      expect(clipboardWriteTextMock).toHaveBeenCalledWith(expect.stringContaining("commands::terminal::tests passed"));
      expect(clipboardWriteTextMock).toHaveBeenCalledWith(expect.stringContaining("npm run test -- src/features/grid/AgentChatView.test.tsx"));
    });
  });

  it("hides command-less exec lifecycle rows and shows the command for exec starting on mobile", async () => {
    const lifecycleEvent = (overrides: Partial<AgentChatEvent>): AgentChatEvent => ({
      id: "exec-starting",
      session_id: "agent-1",
      provider: "codex",
      kind: "tool_call",
      role: null,
      text: null,
      title: "exec starting",
      status: "running",
      turn_id: null,
      source: "provider_log",
      command: "npm test -- chat",
      exit_code: null,
      path: null,
      language: "shell",
      created_at: "2026-05-21T08:00:00.000Z",
      sequence: 1,
      metadata: { raw_type: "exec_starting" },
      ...overrides,
    });
    mockRemoteAgentDetailFetch("codex", {
      status: "Processing...",
      chatEvents: [
        lifecycleEvent({}),
        lifecycleEvent({
          id: "exec-running-without-command",
          title: "exec running",
          command: null,
          sequence: 2,
          metadata: { raw_type: "exec_running" },
        }),
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await expandTurnWork();

    const work = screen.getByTestId("chat-turn-work-summary");
    const step = work.querySelector<HTMLElement>('[data-step-key]')!;
    expect(within(step).getByText("Running npm test -- chat")).toBeVisible();
    expect(screen.queryByText("exec starting")).not.toBeInTheDocument();
    expect(screen.queryByText("exec running")).not.toBeInTheDocument();
    expect(work.querySelectorAll("[data-chat-inner-row-key]")).toHaveLength(1);
  });

  it("renders remote diff and todo tool activity with desktop-style structure", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "diff-output",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_result",
          role: "tool",
          text: "diff --git a/src/App.tsx b/src/App.tsx\n+added\n-removed",
          title: "Tool result",
          status: "succeeded",
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: 0,
          path: null,
          language: "diff",
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: {},
        },
        {
          id: "todo-tool",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_call",
          role: null,
          text: "- [x] Inspect transcript\n- [ ] Add mobile parity",
          title: "todowrite",
          status: "succeeded",
          turn_id: "turn-1",
          source: "provider_log",
          command: null,
          exit_code: null,
          path: null,
          language: "markdown",
          created_at: "2026-05-21T08:00:01.000Z",
          sequence: 2,
          metadata: { tool_name: "todowrite" },
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await expandTurnWork();

    fireEvent.click(screen.getByRole("button", { name: "Output for Output" }));
    fireEvent.click(screen.getByRole("button", { name: "Output for todowrite" }));
    expect(await screen.findByTestId("tool-diff-panel")).toHaveTextContent("1 file");
    expect(screen.getByTestId("tool-diff-panel")).toHaveTextContent("+1");
    expect(screen.getByTestId("tool-diff-panel")).toHaveTextContent("-1");
    expect(screen.getByTestId("tool-todo-list")).toHaveTextContent("Inspect transcript");
    expect(screen.getByTestId("tool-todo-list")).toHaveTextContent("Add mobile parity");
  });

  it("surfaces changed files inside remote grouped work logs", async () => {
    mockRemoteAgentDetailFetch("codex", {
      chatEvents: [
        {
          id: "shell-call-1",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_call",
          role: null,
          text: null,
          title: "shell_command",
          status: "running",
          turn_id: null,
          source: "provider_log",
          command: "git status --short",
          exit_code: null,
          path: null,
          language: "shell",
          created_at: "2026-05-21T08:00:00.000Z",
          sequence: 1,
          metadata: { tool_name: "shell_command" },
        },
        {
          id: "diff-result",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_result",
          role: "tool",
          text: "diff --git a/src/remote.ts b/src/remote.ts\n+added",
          title: "Tool result",
          status: "succeeded",
          turn_id: null,
          source: "provider_log",
          command: null,
          exit_code: 0,
          path: null,
          language: "diff",
          created_at: "2026-05-21T08:00:01.000Z",
          sequence: 2,
          metadata: { changed_files: ["src/remote.ts"] },
        },
        {
          id: "shell-call-2",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_call",
          role: null,
          text: null,
          title: "shell_command",
          status: "running",
          turn_id: null,
          source: "provider_log",
          command: "npm test",
          exit_code: null,
          path: null,
          language: "shell",
          created_at: "2026-05-21T08:00:02.000Z",
          sequence: 3,
          metadata: { tool_name: "shell_command" },
        },
        {
          id: "shell-call-3",
          session_id: "agent-1",
          provider: "codex",
          kind: "tool_call",
          role: null,
          text: null,
          title: "shell_command",
          status: "running",
          turn_id: null,
          source: "provider_log",
          command: "npm run build",
          exit_code: null,
          path: null,
          language: "shell",
          created_at: "2026-05-21T08:00:03.000Z",
          sequence: 4,
          metadata: { tool_name: "shell_command" },
        },
      ],
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    await expandTurnWork();

    const group = screen.getByTestId("chat-turn-work-summary");
    expect(within(screen.getByTestId("turn-change-card")).getByTitle("src/remote.ts")).toBeVisible();

    expect(within(group).getByRole("button", { name: "Worked for 3s", expanded: true })).toBeVisible();
    fireEvent.contextMenu(within(group).getByText("Ran git status --short"));
    const workLogMenu = screen.getByRole("menu", { name: "Work log actions" });
    await userEvent.click(within(workLogMenu).getByRole("menuitem", { name: "Copy changed file paths" }));
    await waitFor(() => expect(clipboardWriteTextMock).toHaveBeenCalledWith("src/remote.ts"));
  });

  it("refreshes remote chat on repeated active status frames", async () => {
    let chatCalls = 0;
    let completeRefreshBody: (() => void) | undefined;
    const chatReads = vi.spyOn(remoteClient, "loadAgentChatPage");
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Processing...",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        chatCalls += 1;
        const body = JSON.stringify({
          ...chatPageFields,
          events: [
            {
              id: `agent-1:${chatCalls}`,
              session_id: "agent-1",
              provider: "codex",
              kind: "message",
              role: "assistant",
              text: chatCalls === 1 ? "Initial active message." : "New active message.",
              title: null,
              status: null,
              turn_id: "turn-1",
              source: "provider_log",
              command: null,
              exit_code: null,
              path: null,
              language: null,
              created_at: "2026-05-21T08:00:00.000Z",
              sequence: chatCalls,
              metadata: {},
            },
          ],
        });
        const responseBody = chatCalls === 2
          ? new ReadableStream<Uint8Array>({
            start(controller) {
              completeRefreshBody = () => {
                completeRefreshBody = undefined;
                controller.enqueue(new TextEncoder().encode(body));
                controller.close();
              };
            },
          })
          : body;
        return Promise.resolve(new Response(responseBody, { status: 200 }));
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    const view = render(<RemoteMobileApp />);
    try {
      await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
      await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
      expect(await screen.findByText("Initial active message.")).toBeVisible();
      expect(chatCalls).toBe(1);
      const statusSocket = await waitFor(() => {
        const socket = MockWebSocket.instances.find((candidate) => candidate.url.includes("/remote/api/status-stream"));
        expect(socket).toBeDefined();
        return socket!;
      });

      // Navigation may load views asynchronously; only the status-refresh phase needs a clock.
      vi.useFakeTimers({ shouldClearNativeTimers: true });
      act(() => {
        statusSocket.emit("open");
        statusSocket.emit("message", {
          data: JSON.stringify({
            type: "agent_status",
            agents: [
              {
                session_id: "agent-1",
                session_name: "Coder",
                agent_class: "Coder",
                provider: "codex",
                workspace: "<absolute-workspace-path>",
                status: "Processing...",
                latest_text: null,
              },
            ],
          }),
        });
      });

      // The remaining hint throttle is at most 750ms, regardless of navigation duration.
      expect(chatCalls).toBe(1);
      expect(screen.queryByText("New active message.")).toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(750); });
      expect(chatCalls).toBe(2);
      expect(chatReads).toHaveBeenCalledTimes(2);
      expect(chatReads.mock.calls[1]?.slice(0, 3)).toEqual(["agent-1", undefined, "fixture-revision"]);
      // The hint bounds admission, not HTTP body completion. Keep the current
      // scoped window visible until this exact physical read settles.
      expect(screen.getByText("Initial active message.")).toBeVisible();
      expect(screen.queryByText("New active message.")).toBeNull();
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["agent-1:1"]);
      const refreshRead = chatReads.mock.results[1];
      if (refreshRead?.type !== "return") throw new Error("Expected the admitted refresh read promise");
      expect(completeRefreshBody).toBeDefined();
      await act(async () => {
        completeRefreshBody?.();
        await refreshRead.value;
      });
      expect(screen.getByText("New active message.")).toBeVisible();
      expect(chatCalls).toBe(2);
      expect(chatReads).toHaveBeenCalledTimes(2);
      expect(useRemoteStore.getState().chatPage).toMatchObject({
        session_id: "agent-1", conversation_id: "fixture-conversation", generation: "fixture-generation",
      });
    } finally {
      await act(async () => {
        completeRefreshBody?.();
        view.unmount();
      });
      vi.useRealTimers();
    }
  });

  it("maps touch drag gestures in the terminal pane to xterm scrollback", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    const terminalHost = await screen.findByTestId("remote-terminal-attach");
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as { scrollLines?: ReturnType<typeof vi.fn> };
    terminalInstance.scrollLines = vi.fn();

    fireEvent.touchStart(terminalHost, { touches: [{ clientY: 220 }] });
    fireEvent.touchMove(terminalHost, { touches: [{ clientY: 184 }] });

    expect(terminalInstance.scrollLines).toHaveBeenCalledWith(2);
  });

  it("leaves wheel events to an alternate-screen mouse session", async () => {
    mockRemoteAgentDetailFetch("opencode");
    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    const terminalSurface = await screen.findByTestId("remote-terminal-scroll-surface");
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminal = terminalResults[terminalResults.length - 1]?.value as Terminal & {
      scrollLines: ReturnType<typeof vi.fn>;
    };
    (terminal.buffer.active as { type: "normal" | "alternate" }).type = "alternate";
    (terminal.modes as { mouseTrackingMode: "none" | "any" }).mouseTrackingMode = "any";
    terminal.scrollLines.mockClear();

    fireEvent.wheel(terminalSurface, { deltaY: -120, deltaMode: WheelEvent.DOM_DELTA_PIXEL });

    expect(terminal.scrollLines).not.toHaveBeenCalled();
  });

  it("translates alternate-screen touch travel into a wheel event", async () => {
    mockRemoteAgentDetailFetch("opencode");
    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    const terminalHost = await screen.findByTestId("remote-terminal-attach");
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminal = terminalResults[terminalResults.length - 1]?.value as Terminal & {
      scrollLines: ReturnType<typeof vi.fn>;
    };
    (terminal.buffer.active as { type: "normal" | "alternate" }).type = "alternate";
    (terminal.modes as { mouseTrackingMode: "none" | "any" }).mouseTrackingMode = "any";
    terminal.scrollLines.mockClear();
    const wheelListener = vi.fn();
    terminalHost.addEventListener("wheel", wheelListener);
    fireEvent.touchStart(terminalHost, { touches: [{ clientX: 92, clientY: 220 }] });
    fireEvent.touchMove(terminalHost, { touches: [{ clientX: 96, clientY: 184 }] });

    expect(wheelListener).toHaveBeenCalledTimes(1);
    expect(wheelListener.mock.calls[0]?.[0]).toMatchObject({
      clientX: 96,
      clientY: 184,
      deltaY: 36,
    });
    expect(terminal.scrollLines).not.toHaveBeenCalled();
  });

  it("maps captured terminal child touch drags to xterm scrollback", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    const terminalHost = await screen.findByTestId("remote-terminal-attach");
    const terminalChild = document.createElement("div");
    terminalChild.addEventListener("touchstart", (event) => event.stopPropagation());
    terminalChild.addEventListener("touchmove", (event) => event.stopPropagation());
    terminalHost.appendChild(terminalChild);
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as { scrollLines?: ReturnType<typeof vi.fn> };
    terminalInstance.scrollLines = vi.fn();

    fireEvent.touchStart(terminalChild, { touches: [{ clientY: 220 }] });
    fireEvent.touchMove(terminalChild, { touches: [{ clientY: 184 }] });

    expect(terminalInstance.scrollLines).toHaveBeenCalledWith(2);
  });

  it("maps terminal pane drags outside the xterm host to xterm scrollback", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    const terminalSurface = await screen.findByTestId("remote-terminal-scroll-surface");
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as { scrollLines?: ReturnType<typeof vi.fn> };
    terminalInstance.scrollLines = vi.fn();

    fireEvent.touchStart(terminalSurface, { touches: [{ clientY: 220 }] });
    fireEvent.touchMove(terminalSurface, { touches: [{ clientY: 184 }] });

    expect(terminalInstance.scrollLines).toHaveBeenCalledWith(2);
  });

  it("sends terminal resize messages after mobile layout changes", async () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    let resizeCallback: ResizeObserverCallback | undefined;
    globalThis.ResizeObserver = class ResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;

    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    try {
      render(<RemoteMobileApp />);

      await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
      await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
      act(() => {
        MockWebSocket.instances[1]?.emit("open");
        MockWebSocket.instances[1]?.emit("message", {
          data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
        });
      });
      await waitFor(() => {
        expect(MockWebSocket.instances[1]?.sent.map((payload) => JSON.parse(payload))).toContainEqual({
          type: "resize",
          runtime_generation: 1,
          lease_epoch: 1,
          geometry_sequence: 1,
          cols: 80,
          rows: 24,
        });
      });
      const terminalResults = vi.mocked(Terminal).mock.results;
      const terminalInstance = terminalResults[terminalResults.length - 1]?.value as { cols: number; rows: number };
      terminalInstance.cols = 112;
      terminalInstance.rows = 31;

      act(() => {
        resizeCallback?.([], {} as ResizeObserver);
      });

      expect(MockWebSocket.instances[1]?.sent.map((payload) => JSON.parse(payload))).toContainEqual({
        type: "resize",
        runtime_generation: 1,
        lease_epoch: 1,
        geometry_sequence: 2,
        cols: 112,
        rows: 31,
      });
    } finally {
      globalThis.ResizeObserver = originalResizeObserver;
    }
  });

  it("uses rendered row geometry for normal-buffer remote terminal resize messages", async () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    let resizeCallback: ResizeObserverCallback | undefined;
    globalThis.ResizeObserver = class ResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;

    mockRemoteAgentDetailFetch("opencode");

    try {
      render(<RemoteMobileApp />);

      await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
      await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
      act(() => {
        MockWebSocket.instances[1]?.emit("open");
        MockWebSocket.instances[1]?.emit("message", {
          data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
        });
      });

      const terminalHost = await screen.findByTestId("remote-terminal-attach");
      const terminalSurface = screen.getByTestId("remote-terminal-scroll-surface");
      Object.defineProperty(terminalSurface, "clientWidth", {
        configurable: true,
        value: 800,
      });
      Object.defineProperty(terminalSurface, "clientHeight", {
        configurable: true,
        value: 320,
      });
      Object.defineProperty(terminalHost, "clientWidth", {
        configurable: true,
        value: 800,
      });
      Object.defineProperty(terminalHost, "clientHeight", {
        configurable: true,
        value: 320,
      });

      const terminalResults = vi.mocked(Terminal).mock.results;
      const terminalInstance = terminalResults[terminalResults.length - 1]?.value as {
        _core?: unknown;
        cols: number;
        rows: number;
      };
      terminalInstance._core = {
        _renderService: {
          dimensions: {
            css: {
              cell: { width: 8, height: 20 },
            },
          },
        },
      };
      terminalInstance.cols = 100;
      terminalInstance.rows = 16;

      const rowOne = document.createElement("div");
      const rowTwo = document.createElement("div");
      rowOne.getBoundingClientRect = vi.fn(
        () =>
          ({
            width: 800,
            height: 16,
            top: 0,
            left: 0,
            right: 800,
            bottom: 16,
            x: 0,
            y: 0,
            toJSON: () => ({}),
          }) as DOMRect,
      );
      rowTwo.getBoundingClientRect = vi.fn(
        () =>
          ({
            width: 800,
            height: 16,
            top: 16,
            left: 0,
            right: 800,
            bottom: 32,
            x: 0,
            y: 16,
            toJSON: () => ({}),
          }) as DOMRect,
      );
      const rows = document.createElement("div");
      rows.className = "xterm-rows";
      rows.append(rowOne, rowTwo);
      terminalHost.append(rows);

      act(() => {
        resizeCallback?.([], {} as ResizeObserver);
      });

      expect(MockWebSocket.instances[1]?.sent.map((payload) => JSON.parse(payload))).toContainEqual(
        expect.objectContaining({ type: "resize", cols: 100, rows: 20 }),
      );
    } finally {
      globalThis.ResizeObserver = originalResizeObserver;
    }
  });

  it("does not apply rendered row geometry to alternate-buffer remote terminals", async () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    let resizeCallback: ResizeObserverCallback | undefined;
    globalThis.ResizeObserver = class ResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;

    mockRemoteAgentDetailFetch("opencode");

    try {
      render(<RemoteMobileApp />);

      await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
      await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
      act(() => {
        MockWebSocket.instances[1]?.emit("open");
        MockWebSocket.instances[1]?.emit("message", {
          data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
        });
      });

      const terminalHost = await screen.findByTestId("remote-terminal-attach");
      const terminalSurface = screen.getByTestId("remote-terminal-scroll-surface");
      Object.defineProperty(terminalSurface, "clientWidth", {
        configurable: true,
        value: 800,
      });
      Object.defineProperty(terminalSurface, "clientHeight", {
        configurable: true,
        value: 320,
      });
      Object.defineProperty(terminalHost, "clientWidth", {
        configurable: true,
        value: 800,
      });
      Object.defineProperty(terminalHost, "clientHeight", {
        configurable: true,
        value: 320,
      });

      const terminalResults = vi.mocked(Terminal).mock.results;
      const terminalInstance = terminalResults[terminalResults.length - 1]?.value as {
        _core?: unknown;
        cols: number;
        rows: number;
      };
      terminalInstance._core = {
        _renderService: {
          dimensions: {
            css: {
              cell: { width: 8, height: 20 },
            },
          },
        },
      };
      terminalInstance.cols = 100;
      terminalInstance.rows = 16;
      ((terminalInstance as unknown as Terminal).buffer.active as { type: "normal" | "alternate" }).type =
        "alternate";

      const rowOne = document.createElement("div");
      const rowTwo = document.createElement("div");
      rowOne.getBoundingClientRect = vi.fn(
        () =>
          ({
            width: 800,
            height: 16,
            top: 0,
            left: 0,
            right: 800,
            bottom: 16,
            x: 0,
            y: 0,
            toJSON: () => ({}),
          }) as DOMRect,
      );
      rowTwo.getBoundingClientRect = vi.fn(
        () =>
          ({
            width: 800,
            height: 16,
            top: 16,
            left: 0,
            right: 800,
            bottom: 32,
            x: 0,
            y: 16,
            toJSON: () => ({}),
          }) as DOMRect,
      );
      const rows = document.createElement("div");
      rows.className = "xterm-rows";
      rows.append(rowOne, rowTwo);
      terminalHost.append(rows);

      act(() => {
        resizeCallback?.([], {} as ResizeObserver);
      });

      const resizeMessages = MockWebSocket.instances[1]?.sent.map((payload) => JSON.parse(payload));
      expect(resizeMessages).toContainEqual(
        expect.objectContaining({ type: "resize", cols: 100, rows: 16 }),
      );
      expect(resizeMessages).not.toContainEqual(
        expect.objectContaining({ type: "resize", cols: 100, rows: 20 }),
      );
    } finally {
      globalThis.ResizeObserver = originalResizeObserver;
    }
  });

  it("does not clear xterm scrollback when a later terminal snapshot arrives", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.reset?.mock && value?.write?.mock) as {
      reset: ReturnType<typeof vi.fn>;
      write: ReturnType<typeof vi.fn>;
    };

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: "history line 1\r\nhistory line 2\r\n" })),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalSnapshotMessage("current viewport", 2, [
          "history line 1",
          "history line 2",
        ])),
      });
    });

    await waitFor(() => expect(terminalInstance.reset).toHaveBeenCalledTimes(2));
    expect(terminalInstance.write).toHaveBeenCalledTimes(2);
    expect(terminalInstance.write.mock.calls[1]?.[0]).toContain(
      "history line 1\r\nhistory line 2\r\ncurrent viewport",
    );
  });

  it("renders Codex repaint frames natively without journaling in the remote terminal", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as {
      write: ReturnType<typeof vi.fn>;
    };
    const firstFrame = "\u001b[?2026h\u001b[?2026l\u001b[?25l\u001b[H  60\u001b[K\r\n  61\u001b[K\r\n  62\u001b[K";
    const secondFrame = "\u001b[?2026h\u001b[?2026l\u001b[?25l\u001b[H  61\u001b[K\r\n  62\u001b[K\r\n  63\u001b[K";

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: firstFrame + secondFrame })),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalled());
    const written = terminalInstance.write.mock.calls[0]?.[0];
        expect(written).not.toContain("\u001b[999;1H");
        expect(written).toContain("  63");
  });

  it("renders Codex's dark composer background as a light fill in the remote mobile terminal", async () => {
    document.documentElement.style.setProperty("--color-wardian-card", "#fcfaf5");

    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as {
      write: ReturnType<typeof vi.fn>;
    };
    const codexComposerFrame = "\u001b[48;2;41;41;41m\n\u001b[K";

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: codexComposerFrame })),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalEventsMessage([new TextEncoder().encode(codexComposerFrame)])),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalledTimes(2));
    const writes = terminalInstance.write.mock.calls.map(([data]) => String(data));
    expect(writes).toEqual([
      "\u001b[48;2;242;240;235m\n\u001b[K",
      "\u001b[48;2;242;240;235m\n\u001b[K",
    ]);
    expect(writes.join("")).not.toContain("\u001b[48;2;41;41;41m");
  });

  it("does not reconstruct scrollback from live terminal update frames", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as {
      write: ReturnType<typeof vi.fn>;
    };
    const firstFrame = "\u001b[?2026h\u001b[H  60\u001b[K\r\n  61\u001b[K\r\n  62\u001b[K\u001b[?2026l";
    const secondFrame = "\u001b[?2026h\u001b[H  61\u001b[K\r\n  62\u001b[K\r\n  63\u001b[K\u001b[?2026l";

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: firstFrame })),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalEventsMessage([new TextEncoder().encode(secondFrame)])),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalledTimes(2));
    expect(terminalInstance.write.mock.calls[1]?.[0]).toBe(secondFrame);
    expect(terminalInstance.write.mock.calls[1]?.[0]).not.toContain("\u001b[999;1H");
  });

  it("installs the canonical cursor handler for remote provider terminal writes", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as {
      write: ReturnType<typeof vi.fn>;
      parser: { registerCsiHandler: ReturnType<typeof vi.fn> };
      options: Record<string, unknown>;
    };

    expect(terminalInstance.options).toEqual(expect.objectContaining({
      cursorBlink: true,
      cursorStyle: "bar",
      cursorInactiveStyle: "bar",
    }));
    expect(terminalInstance.parser.registerCsiHandler).toHaveBeenCalledWith(
      { intermediates: " ", final: "q" },
      expect.any(Function),
    );

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: "\u001b[0 qprompt\u001b[1 q" })),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalled());
    const written = String(terminalInstance.write.mock.calls[0]?.[0] ?? "");
    expect(written).toContain("prompt");
    expect(written).toContain("\u001b[0 q");
    expect(written).toContain("\u001b[1 q");
  });

  it("strips Codex terminal color-report replies before forwarding remote terminal input", async () => {
    mockRemoteAgentDetailFetch("codex");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalSocket = MockWebSocket.instances[1];
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.onData?.mock) as {
      onData: ReturnType<typeof vi.fn>;
    };
    const onData = terminalInstance.onData.mock.calls[0]?.[0] as ((data: string) => void) | undefined;
    const colorReply = "\u001b]11;rgb:fc/fa/f5\u001b\\";

    act(() => {
      terminalSocket?.emit("open");
      terminalSocket?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
    });
    const sentBeforeColorReply = terminalSocket?.sent.length ?? 0;
    act(() => {
      onData?.(colorReply);
      onData?.(`${colorReply}ls -la\r`);
    });

    const sentAfterColorReply = terminalSocket?.sent.slice(sentBeforeColorReply).map((payload) => JSON.parse(payload));
    expect(sentAfterColorReply).toEqual([{ type: "input", runtime_generation: 1, lease_epoch: 1, data: "ls -la\r" }]);
  });

  it("forwards only the new suffix from cumulative mobile composition input frames", async () => {
    mockRemoteAgentDetailFetch("opencode");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalSocket = MockWebSocket.instances[1];
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.onData?.mock && value?.textarea) as {
      onData: ReturnType<typeof vi.fn>;
      textarea: HTMLTextAreaElement;
    };
    const onData = terminalInstance.onData.mock.calls[0]?.[0] as ((data: string) => void) | undefined;

    act(() => {
      terminalSocket?.emit("open");
      terminalSocket?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
    });
    const sentBeforeTyping = terminalSocket?.sent.length ?? 0;
    act(() => {
      terminalInstance.textarea.dispatchEvent(new CompositionEvent("compositionstart"));
      terminalInstance.textarea.dispatchEvent(new CompositionEvent("compositionend"));
      onData?.("h");
      onData?.("he");
      onData?.("hel");
    });

    const sentAfterTyping = terminalSocket?.sent.slice(sentBeforeTyping).map((payload) => JSON.parse(payload));
    expect(sentAfterTyping).toEqual([
      { type: "input", runtime_generation: 1, lease_epoch: 1, data: "h" },
      { type: "input", runtime_generation: 1, lease_epoch: 1, data: "e" },
      { type: "input", runtime_generation: 1, lease_epoch: 1, data: "l" },
    ]);
  });

  it("preserves OpenCode synchronized-output frames in remote terminal live updates", async () => {
    mockRemoteAgentDetailFetch("opencode");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as {
      write: ReturnType<typeof vi.fn>;
    };

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalEventsMessage([
          new TextEncoder().encode("\u001b[?2026hhello\u001b[?1016$ptest\u001b[?2026l"),
        ])),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenLastCalledWith(
      "\u001b[?2026hhellotest\u001b[?2026l",
      expect.any(Function),
    ));
  });

  it("preserves OpenCode alternate-screen and mouse modes from the remote snapshot", async () => {
    mockRemoteAgentDetailFetch("opencode");
    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as Terminal & {
      write: ReturnType<typeof vi.fn>;
    };
    const startupFrame =
      "\u001b[?1049h\u001b[?1000h\u001b[?1002h\u001b[?1003h\u001b[?1006h" +
      "\u001b[?2026hready\u001b[?2026l";

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: startupFrame })),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalledWith(startupFrame, expect.any(Function)));
  });

  it("answers OpenCode terminal capability probes on the remote terminal stream", async () => {
    mockRemoteAgentDetailFetch("opencode");

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalSocket = MockWebSocket.instances[1];

    act(() => {
      terminalSocket?.emit("open");
      terminalSocket?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: "\u001b[6n\u001b[14t" })),
      });
    });
    const inputFrames = terminalSocket?.sent.map((payload) => JSON.parse(payload)).filter((frame) => frame.type === "input");
    expect(inputFrames).toEqual([
      { type: "input", runtime_generation: 1, lease_epoch: 1, data: "\u001b[1;1R" },
      { type: "input", runtime_generation: 1, lease_epoch: 1, data: "\u001b[4;1;1t" },
    ]);
  });

  it("does not send terminal input or detach while the attach socket is not open", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    const { unmount } = render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalSocket = MockWebSocket.instances[1];
    expect(terminalSocket?.readyState).toBe(MockWebSocket.CONNECTING);
    const sendSpy = vi.spyOn(terminalSocket!, "send").mockImplementation(() => {
      throw new Error("socket is not open");
    });
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.onData?.mock && value?.onBinary?.mock) as {
      onData: ReturnType<typeof vi.fn>;
      onBinary: ReturnType<typeof vi.fn>;
      options: { disableStdin?: boolean };
    };
    const onData = terminalInstance.onData.mock.calls[0]?.[0] as ((data: string) => void) | undefined;
    const onBinary = terminalInstance.onBinary.mock.calls[0]?.[0] as ((data: string) => void) | undefined;

    expect(terminalInstance.options.disableStdin).toBe(true);
    expect(() => onData?.("a")).not.toThrow();
    expect(() => onBinary?.("b")).not.toThrow();
    expect(() => unmount()).not.toThrow();
    expect(sendSpy).not.toHaveBeenCalled();
  });

  it("enables remote terminal stdin only while the attach stream is accepted", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.options) as { options: { disableStdin?: boolean } };
    expect(terminalInstance.options.disableStdin).toBe(true);

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
    });
    await waitFor(() => expect(terminalInstance.options.disableStdin).toBe(false));

    act(() => {
      MockWebSocket.instances[1]?.emit("close");
    });
    expect(terminalInstance.options.disableStdin).toBe(true);
  });

  it("disables remote terminal stdin when another attachment becomes owner", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.options) as { options: { disableStdin?: boolean } };

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
    });
    await waitFor(() => expect(terminalInstance.options.disableStdin).toBe(false));

    act(() => {
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify({
          type: "events",
          batch: {
            status: "events",
            runtime_generation: 1,
            events: [{
              type: "ownership",
              sequence: 2,
              runtime_generation: 1,
              owner_presentation_id: "desktop:presentation-2",
              lease_epoch: 2,
              activation_id: null,
            }],
            next_sequence: 2,
            available_from_sequence: 2,
            latest_sequence: 2,
            recovery_snapshot: null,
          },
        }),
      });
    });
    await waitFor(() => expect(terminalInstance.options.disableStdin).toBe(true));
  });

  it("streams live terminal UTF-8 across split update frames", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const terminalInstance = [...vi.mocked(Terminal).mock.results]
      .reverse()
      .map((result) => result.value)
      .find((value) => value?.write?.mock) as { write: ReturnType<typeof vi.fn> };

    act(() => {
      MockWebSocket.instances[1]?.emit("open");
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true })),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalEventsMessage([Uint8Array.from([0xe2])], 2)),
      });
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalEventsMessage([Uint8Array.from([0x82, 0xac])], 3)),
      });
    });

    await waitFor(() => expect(terminalInstance.write).toHaveBeenCalledTimes(2));
    expect(terminalInstance.write).toHaveBeenLastCalledWith("\u20ac", expect.any(Function));
  });

  it("shows the desktop Inbox items in the mobile Inbox", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/queue") {
        return Promise.resolve(new Response(JSON.stringify({
          items: [{
            id: "desktop-inbox-1",
            type: "approval_request",
            timestamp: 1779417600000,
            read: false,
            automation_name: "Release automation",
            summary: "Approve the release deployment.",
            automation_approval: true,
            approval_choices: ["Approve", "Reject"],
          }],
        }), { status: 200 }));
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "opencode",
                  workspace: "<absolute-workspace-path>",
                  status: "Processing...",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: "Inbox" }));

    expect(await screen.findByText("Approval requested")).toBeVisible();
    expect(screen.getByText("Release automation")).toBeVisible();
    expect(screen.getByText("Approve the release deployment.")).toBeVisible();
  });

  it("does not poll terminal snapshots when the status stream updates the attached terminal", async () => {
    let terminalCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        terminalCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              snapshot: {
                cursor: `agent-1:${terminalCalls}`,
                text: terminalCalls === 1 ? "First terminal chunk." : "Second terminal chunk.",
                truncated: false,
                omitted_bytes: 0,
              },
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    expect(terminalCalls).toBe(0);

    act(() => {
      MockWebSocket.instances[0]?.emit("message", {
        data: JSON.stringify({
          type: "agent_status",
          agents: [
            {
              session_id: "agent-1",
              session_name: "Coder",
              agent_class: "Coder",
              provider: "codex",
              workspace: "<absolute-workspace-path>",
              status: "Processing...",
              latest_text: null,
            },
          ],
        }),
      });
    });

    await waitFor(() => expect(screen.getByText("Processing")).toBeVisible());
    expect(terminalCalls).toBe(0);
  });

  it("ignores bursty status updates for terminal snapshot polling while attached", async () => {
    let terminalCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        terminalCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              snapshot: {
                cursor: `agent-1:${terminalCalls}`,
                text: "Stable terminal.",
                truncated: false,
                omitted_bytes: 0,
              },
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const scrollCallsAfterOpen = scrollIntoViewMock.mock.calls.length;

    act(() => {
      for (const status of ["Processing...", "Processing...", "Idle"]) {
        MockWebSocket.instances[0]?.emit("message", {
          data: JSON.stringify({
            type: "agent_status",
            agents: [
              {
                session_id: "agent-1",
                session_name: "Coder",
                agent_class: "Coder",
                provider: "codex",
                workspace: "<absolute-workspace-path>",
                status,
                latest_text: null,
              },
            ],
          }),
        });
      }
    });

    await waitFor(() => expect(screen.getByText("Idle")).toBeVisible());
    expect(terminalCalls).toBe(0);
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(scrollCallsAfterOpen);
  });

  it("does not refresh terminal snapshots for unchanged active-agent status frames", async () => {
    let terminalCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        terminalCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              snapshot: {
                cursor: `agent-1:${terminalCalls}`,
                text: terminalCalls === 1 ? "Stable terminal." : "Updated terminal.",
                truncated: false,
                omitted_bytes: 0,
              },
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));

    act(() => {
      MockWebSocket.instances[0]?.emit("message", {
        data: JSON.stringify({
          type: "agent_status",
          agents: [
            {
              session_id: "agent-1",
              session_name: "Coder",
              agent_class: "Coder",
              provider: "codex",
              workspace: "<absolute-workspace-path>",
              status: "Idle",
              latest_text: "Ready",
            },
          ],
        }),
      });
    });

    await waitFor(() => expect(screen.getByText("Idle")).toBeVisible());
    expect(terminalCalls).toBe(0);
  });

  it("keeps terminal rendering on the terminal stream instead of snapshot refresh ordering", async () => {
    let terminalCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        terminalCalls += 1;
        return Promise.resolve(new Response("{}", { status: 500 }));
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    act(() => {
      MockWebSocket.instances[1]?.emit("open");
    });
    act(() => {
      MockWebSocket.instances[1]?.emit("message", {
        data: JSON.stringify(remoteTerminalRegisteredMessage({ owner: true, state: "new terminal" })),
      });
    });

    await act(async () => {
      void useRemoteStore.getState().refreshActiveAgentTerminal();
    });

    expect(terminalCalls).toBe(0);
    expect(MockWebSocket.instances[1]?.sent[0]).toContain("ws-ticket-1");
  });

  it("keeps terminal attach failures local to the active agent detail view", async () => {
    let wsTicketCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents/agent-1/terminal") {
        return Promise.resolve(new Response(JSON.stringify({ ok: false, code: "agent_terminal_failed" }), { status: 400 }));
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        wsTicketCalls += 1;
        if (wsTicketCalls === 2) {
          return Promise.resolve(new Response(JSON.stringify({ ok: false, code: "terminal_attach_failed" }), { status: 400 }));
        }
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));

    expect(await screen.findByTestId("remote-agent-detail")).toBeVisible();
    expect(await screen.findByText("Remote request failed: 400")).toBeVisible();
    expect(wsTicketCalls).toBe(2);
    expect(screen.queryByText("Desktop unreachable.")).not.toBeInTheDocument();
  });

  it("shows a Codex Chat HTTP 400 without replacing the connected desktop with a disconnect warning", async () => {
    fetchMock.mockImplementation((url: string) => {
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        return Promise.resolve(new Response(JSON.stringify({ ok: false, code: "agent_chat_failed" }), { status: 400 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });
    useRemoteStore.setState({
      agents: [{
        session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
        workspace: "<absolute-workspace-path>", status: "Idle", latest_text: null,
      }],
      activeAgentId: "agent-1",
      activeAgentViewMode: "chat",
      status: "ready",
      load: vi.fn(async () => {}),
    });

    render(<RemoteMobileApp />);
    await vi.dynamicImportSettled();
    await act(async () => useRemoteStore.getState().refreshActiveAgentChat());

    expect(screen.getByTestId("remote-agent-detail")).toBeVisible();
    expect(screen.getByText("Remote request failed: 400")).toBeVisible();
    expect(screen.queryByText("Desktop unreachable.")).not.toBeInTheDocument();
  });

  it("shows lifecycle actions in agent detail while keeping watchlist rows action-free", async () => {
    const roster = [
      { session_id: "agent-1", session_name: "Running Coder", status: "Processing..." },
      { session_id: "agent-2", session_name: "Offline Coder", status: "Off" },
      { session_id: "agent-3", session_name: "Paused Coder", status: "Paused" },
    ];
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: roster.map((agent) => ({
                ...agent, agent_class: "Coder", provider: "codex",
                workspace: "<absolute-workspace-path>", latest_text: null,
              })),
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (roster.some((agent) => new URL(url, "http://wardian.test").pathname === `/remote/api/agents/${agent.session_id}/chat`)) {
        return Promise.resolve(new Response(JSON.stringify({ ...chatPageFields, events: [] }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    const runningRow = await screen.findByRole("button", { name: /Open Running Coder details/i });
    expect(screen.queryByRole("button", { name: "Pause" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New Session" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete Agent" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Start Session" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Clone" })).not.toBeInTheDocument();
    await userEvent.click(runningRow);
    await vi.dynamicImportSettled();
    expect(await screen.findByTestId("remote-agent-detail")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Clone" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pause" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Start Session" })).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: /Back to remote agents/i }));

    const offlineRow = screen.getByRole("button", { name: /Open Offline Coder details/i });
    expect(screen.queryByRole("button", { name: "Start Session" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pause" })).not.toBeInTheDocument();
    await userEvent.click(offlineRow);
    expect(await screen.findByTestId("remote-agent-detail")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Clone" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start Session" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Pause" })).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: /Back to remote agents/i }));
    await userEvent.click(screen.getByRole("button", { name: /Open Paused Coder details/i }));
    expect(await screen.findByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "New Session" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Start Session" })).not.toBeInTheDocument();
  });

  it("does not expose selected-agent clone in the mobile roster", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await userEvent.click(await screen.findByRole("button", { name: /Open Coder details/i }));
    expect(await screen.findByTestId("remote-agent-detail")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Clone" })).not.toBeInTheDocument();
  });

  it("runs detail lifecycle actions without reloading the roster", async () => {
    let agentListCalls = 0;
    let chatCalls = 0;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        agentListCalls += 1;
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Processing...",
                  latest_text: null,
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      if (new URL(url, "http://wardian.test").pathname === "/remote/api/agents/agent-1/chat") {
        chatCalls += 1;
        return Promise.resolve(new Response(JSON.stringify({ ...chatPageFields, events: [] }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    const row = await screen.findByRole("button", { name: /Open Coder details/i });
    expect(screen.queryByRole("button", { name: "Pause" })).not.toBeInTheDocument();
    await userEvent.click(row);
    await userEvent.click(await screen.findByRole("button", { name: "Pause" }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/remote/api/agents/action",
        expect.objectContaining({ method: "POST" }),
      );
    });
    expect(JSON.parse(fetchMock.mock.calls.find(([url]) => url === "/remote/api/agents/action")?.[1]?.body as string)).toEqual({
      action: "pause",
      target: "agent-1",
    });
    expect(screen.getByTestId("remote-agent-detail")).toBeVisible();
    expect(agentListCalls).toBe(1);
    expect(chatCalls).toBe(0);
  });

  it("reconnects the status stream after a transient close", async () => {
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: `ws-ticket-${MockWebSocket.instances.length + 1}`, expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await screen.findByText("Coder");
    expect(MockWebSocket.instances).toHaveLength(1);

    act(() => {
      MockWebSocket.instances[0]?.emit("close");
    });

    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
  });

  it("shows a re-authentication action when the remote session expires", async () => {
    fetchMock.mockImplementation((url: string) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(new Response("{}", { status: 401 }));
      }
      return Promise.resolve(new Response("{}", { status: 500 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("This remote session expired. Re-authenticate to continue.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Re-authenticate" })).toBeVisible();
  });

  it("explains that a stale pairing link needs a fresh QR code", async () => {
    window.history.pushState(
      {},
      "",
      "/remote?pairing_offer_id=expired-offer&nonce=nonce-1&server_fingerprint=desktop-fp",
    );
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/pairing/submit" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ code: "pairing_offer_not_found" }), { status: 404 }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 503 }));
    });

    render(<RemoteMobileApp />);

    expect(
      await screen.findByText(
        "This pairing link expired or is no longer valid. Scan a fresh QR code to pair this device.",
      ),
    ).toBeVisible();
    expect(screen.queryByText("Desktop unreachable.")).not.toBeInTheDocument();
    expect(window.location.search).toBe("");
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
  });

  it("distinguishes a revoked device from an expired session", async () => {
    vi.mocked(loadStoredRemoteIdentity).mockResolvedValue({
      device_id: "dev-revoked",
      public_key_fingerprint: "phone-fp",
      server_identity_fingerprint: "desktop-fp",
      origin: "http://localhost:1420",
      private_key: { type: "private" } as CryptoKey,
      paired_at: "2026-05-21T08:00:30.000Z",
    });
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(new Response("{}", { status: 401 }));
      }
      if (url === "/remote/api/auth/challenge" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ code: "device_not_found" }), { status: 404 }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 503 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("This device was revoked. Scan a fresh QR code to pair it again.")).toBeVisible();
    expect(screen.queryByText("This remote session expired. Re-authenticate to continue.")).not.toBeInTheDocument();
    expect(clearStoredRemoteIdentity).toHaveBeenCalled();
  });

  it("clears the stored identity when refresh discovers a revoked device", async () => {
    vi.mocked(loadStoredRemoteIdentity).mockResolvedValue({
      device_id: "dev-refresh-revoked",
      public_key_fingerprint: "phone-fp",
      server_identity_fingerprint: "desktop-fp",
      origin: "http://localhost:1420",
      private_key: { type: "private" } as CryptoKey,
      paired_at: "2026-05-21T08:00:30.000Z",
    });
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(new Response("{}", { status: 401 }));
      }
      if (url === "/remote/api/auth/challenge" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ code: "device_not_found" }), { status: 404 }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 503 }));
    });

    await useRemoteStore.getState().refresh();

    expect(useRemoteStore.getState().status).toBe("device_revoked");
    expect(clearStoredRemoteIdentity).toHaveBeenCalledTimes(1);
  });

  it("keeps genuine transport failures as desktop unreachable", async () => {
    fetchMock.mockImplementation(() => Promise.resolve(new Response("{}", { status: 503 })));

    render(<RemoteMobileApp />);

    expect(
      await screen.findByText("Desktop unreachable. Check the desktop and network connection, then retry."),
    ).toBeVisible();
    expect(screen.getByRole("button", { name: "Retry" })).toBeVisible();
  });

  it("clears the stored phone identity and asks for a fresh QR code when the desktop fingerprint changes", async () => {
    vi.mocked(loadStoredRemoteIdentity).mockResolvedValue({
      device_id: "dev-1",
      public_key_fingerprint: "phone-fp",
      server_identity_fingerprint: "desktop-fp",
      origin: "https://wardian.tailnet.ts.net",
      private_key: { type: "private" } as CryptoKey,
      paired_at: "2026-05-21T08:00:30.000Z",
    });
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(new Response("{}", { status: 401 }));
      }
      if (url === "/remote/api/auth/challenge" && init?.method === "POST") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              challenge_id: "challenge-1",
              device_id: "dev-1",
              origin: "https://wardian.tailnet.ts.net",
              server_identity_fingerprint: "changed-desktop-fp",
              nonce: "auth-nonce",
              expires_at: "2026-05-21T08:02:00.000Z",
              audience: "wardian_remote_pwa",
            }),
            { status: 200 },
          ),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    expect(await screen.findByText("Gateway identity changed. Scan a fresh QR code to re-pair.")).toBeVisible();
    expect(screen.queryByText("This device has been revoked.")).not.toBeInTheDocument();
    expect(clearStoredRemoteIdentity).toHaveBeenCalled();
    expect(signRemoteAuthChallenge).not.toHaveBeenCalled();
    expect(fetchMock.mock.calls.some(([url]) => url === "/remote/api/auth/session")).toBe(false);
  });

  it("requires confirmation before killing an agent", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(false);
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url === "/remote/api/session") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              csrf_nonce: "csrf-1",
              expires_at: "2026-05-21T08:05:00.000Z",
              absolute_expires_at: "2026-05-21T20:00:00.000Z",
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/agents") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              agents: [
                {
                  session_id: "agent-1",
                  session_name: "Coder",
                  agent_class: "Coder",
                  provider: "codex",
                  workspace: "<absolute-workspace-path>",
                  status: "Idle",
                  latest_text: "Ready",
                },
              ],
            }),
            { status: 200 },
          ),
        );
      }
      if (url === "/remote/api/automations") {
        return Promise.resolve(new Response(JSON.stringify({ automations: [] }), { status: 200 }));
      }
      if (url === "/remote/api/ws-ticket" && init?.method === "POST") {
        return Promise.resolve(
          new Response(JSON.stringify({ ticket: "ws-ticket-1", expires_at: "2026-05-21T08:01:00.000Z" }), {
            status: 200,
          }),
        );
      }
      if (url === "/remote/api/agents/action" && init?.method === "POST") {
        return Promise.resolve(new Response(JSON.stringify({ ok: true }), { status: 200 }));
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });

    render(<RemoteMobileApp />);

    await screen.findByText("Coder");
    await userEvent.click(screen.getByRole("button", { name: /Open Coder details/i }));
    await userEvent.click(screen.getByRole("button", { name: "Delete Agent" }));

    expect(window.confirm).toHaveBeenCalledWith("Delete Coder? This permanently removes its Wardian habitat and session history; project files remain.");
    expect(fetchMock.mock.calls.some(([url]) => url === "/remote/api/agents/action")).toBe(false);
  });
});

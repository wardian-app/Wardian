import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChatEvent, AgentChatPage, ChatPresentationV1, RemoteAgentSummary } from "../../types";
import { RemoteAgentDetailView } from "./RemoteAgentDetailView";
import { remoteClient } from "./remoteClient";
import { useRemoteStore } from "./useRemoteStore";
import { committedChatFixture } from "../../test/committedChatFixture";
import { previewIdentityFixture } from "../../../e2e/fixtures/chatPreviewIdentity";
import { applyChatPage } from "../chat/chatReadState";

/** Opens every collapsed turn-work summary so its step rows render. */
async function expandTurnWork() {
  await waitFor(() => expect(document.querySelector('[data-testid="chat-turn-work-summary"]')).not.toBeNull());
  for (const button of Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid="chat-turn-work-summary"] > button[aria-expanded="false"]'))) {
    fireEvent.click(button);
  }
}


const agent: RemoteAgentSummary = {
  session_id: "agent-1",
  session_name: "Coder",
  agent_class: "Coder",
  provider: "codex",
  workspace: "<absolute-workspace-path>",
  status: "Idle",
  latest_text: null,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

// Deferred transport fixtures must settle when the store retires their real read scope.
function withChatReadAbort(read: Promise<AgentChatPage>, signal?: AbortSignal): Promise<AgentChatPage> {
  return new Promise((resolve, reject) => {
    const abort = () => reject(new DOMException("Chat read aborted", "AbortError"));
    if (signal?.aborted) { abort(); return; }
    signal?.addEventListener("abort", abort, { once: true });
    read.then((page) => { signal?.removeEventListener("abort", abort); resolve(page); },
      (error: unknown) => { signal?.removeEventListener("abort", abort); reject(error); });
  });
}

function chatMessage(id: string, text: string, sequence: number, sessionId = "agent-1"): AgentChatEvent {
  return {
    id, session_id: sessionId, provider: "codex", kind: "message", role: "assistant", text,
    title: null, status: null, turn_id: null, source: null, command: null, exit_code: null,
    path: null, language: null, created_at: null, sequence, metadata: {},
  };
}

function olderReadPage(overrides: Partial<AgentChatPage> = {}): AgentChatPage {
  return {
    session_id: "agent-1", conversation_id: "saved-conversation", generation: "saved-generation",
    source_epoch: null, revision: "saved-revision", events: [], next_before: "saved-before",
    unchanged: false, reset: false, progress: "indexing", aliases: [], removed_ids: [], detail: null,
    bytes_read: 16097, records_decoded: 7,
    ...overrides,
  };
}

class DetailSocket {
  readyState = WebSocket.OPEN;
  sent: string[] = [];
  close = vi.fn();

  send(payload: string) {
    this.sent.push(payload);
  }
}

function registered(options: { owner?: boolean; requiresResync?: boolean; state?: string } = {}) {
  return {
    type: "registered" as const,
    protocol_version: 2 as const,
    presentation: {
      presentation_id: "remote:presentation-1",
      client_kind: "remote" as const,
      desired_geometry: { cols: 80, rows: 24 },
      visibility: "visible" as const,
      render_state: "mounted" as const,
      interaction_capability: "interactive" as const,
      interaction_sequence: 1,
      requires_resync: options.requiresResync ?? false,
    },
    broker_state: {
      session_id: "agent-1",
      runtime_generation: 1,
      lease_epoch: 3,
      stream_sequence: 4,
      interaction_sequence: 1,
      geometry: { cols: 80, rows: 24 },
      owner_presentation_id: options.owner ? "remote:presentation-1" : "desktop:presentation-1",
      pending_activation: null,
      runtime_state: "live" as const,
    },
    initial_snapshot: {
      snapshot_id: "snapshot-1",
      session_id: "agent-1",
      runtime_generation: 1,
      sequence_barrier: 4,
      geometry: { cols: 80, rows: 24 },
      terminal_state_base64: btoa(options.state ?? "ready"),
      alternate_screen: false,
      visible_grid: options.state ?? "ready",
      scrollback: [] as string[],
    },
  };
}

describe("RemoteAgentDetailView terminal protocol v2", () => {
  beforeEach(() => {
    useRemoteStore.getState().closeAgent({ syncHistory: false });
    useRemoteStore.getState().disconnectStatusStream();
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      value: vi.fn(),
    });
    vi.mocked(Terminal).mockImplementation(function MockTerminal(options) {
      return {
        open: vi.fn(),
        write: vi.fn((_data: string | Uint8Array, callback?: () => void) => callback?.()),
        resize: vi.fn(),
        onData: vi.fn(),
        onBinary: vi.fn(),
        reset: vi.fn(),
        dispose: vi.fn(),
        attachCustomKeyEventHandler: vi.fn(),
        loadAddon: vi.fn(),
        registerLinkProvider: vi.fn(() => ({ dispose: vi.fn() })),
        parser: { registerCsiHandler: vi.fn(() => ({ dispose: vi.fn() })) },
        textarea: document.createElement("textarea"),
        options: { ...(options ?? {}) },
        cols: 80,
        rows: 24,
      } as unknown as Terminal;
    });
    useRemoteStore.setState({
      activeAgentViewMode: "terminal",
      terminalLoading: false,
      terminalError: "",
      chatEvents: [],
      activeAgentId: "agent-1",
      chatLoading: false,
      chatLoadingOlder: false,
      chatBrowsingOlder: false,
      chatHasOlder: false,
      chatNextBefore: null,
      chatPage: null,
      chatError: "",
      sending: false,
      remoteTerminalFontSize: 11,
    });
  });

  afterEach(async () => {
    await act(async () => {
      useRemoteStore.getState().closeAgent({ syncHistory: false });
      useRemoteStore.getState().disconnectStatusStream();
    });
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it.each(["ready", "indexing"] as const)("shows a Chat-local failure and retry without a misleading %s transcript", async (progress) => {
    const retry = vi.fn().mockResolvedValue(undefined);
    const originalRefresh = useRemoteStore.getState().refreshActiveAgentChat;
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatPage: olderReadPage({ progress, next_before: null }),
      chatError: "Chat history did not finish loading.", refreshActiveAgentChat: retry });
    try {
      render(<RemoteAgentDetailView agent={agent} />);
      expect(screen.getByRole("alert")).toHaveTextContent("Chat history did not finish loading.");
      expect(screen.queryByText("No chat transcript yet.")).not.toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Retry Chat" }));
      expect(retry).toHaveBeenCalledTimes(1);
    } finally {
      act(() => useRemoteStore.setState({ refreshActiveAgentChat: originalRefresh }));
    }
  });

  it("shows an empty transcript after a successful ready response", () => {
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatPage: olderReadPage({ progress: "ready", next_before: null }) });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByText("No chat transcript yet.")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry Chat" })).not.toBeInTheDocument();
  });

  it("renders committed remote turns with hidden state refs and loads step output through the store", async () => {
    const { page, events, presentation, detail } = committedChatFixture();
    const stateEvent: AgentChatEvent = { ...events[0], id: "hidden-state", kind: "status", role: "system", text: null };
    const remoteEvents = [...events, stateEvent].map((event) => ({ ...event, session_id: agent.session_id }));
    const remotePage = { ...page, session_id: agent.session_id, events: remoteEvents,
      presentation: { version: 1, payload: { ...presentation,
        state_event_refs: [{ event_id: stateEvent.id, turn_key: presentation.turns[0].turn_key }] } } };
    const load = vi.spyOn(remoteClient, "loadAgentChatPage").mockResolvedValue({ ...remotePage, events: [],
      presentation: { version: 1, payload: { ...presentation, detail } } });
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: remoteEvents, chatPage: remotePage });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    expect(screen.getByText(/All 42 tests passed/)).toBeVisible();
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    const output = screen.getByRole("button", { name: "Output for Read sample.json", expanded: false });
    expect(load).not.toHaveBeenCalled();
    expect(screen.queryByText(detail.result_summary!)).toBeNull();
    fireEvent.click(output);
    expect(output).toHaveAttribute("aria-expanded", "true");
    expect(await screen.findByText(detail.result_summary!)).toBeVisible();
    expect(load).toHaveBeenCalledTimes(1);
    expect(load.mock.calls[0].slice(0, 4)).toEqual([agent.session_id, undefined, undefined, "step:read"]);
  });

  it("hands off the same admission to one shared turn with its legacy work expansion intact", async () => {
    const { legacy, provisional, canonical, closed } = previewIdentityFixture(agent.session_id);
    let events = applyChatPage([], legacy, "recent");
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: events, chatPage: legacy, chatPresentationPage: legacy });
    render(<RemoteAgentDetailView agent={agent} />);
    await expandTurnWork();
    expect(screen.queryByTestId("chat-work-group")).toBeNull();
    let section: HTMLElement | null = null;
    for (const page of [provisional, canonical, closed]) {
      events = applyChatPage(events, page, "recent");
      act(() => useRemoteStore.setState({ chatEvents: events, chatPage: page, chatPresentationPage: page }));
      const current = screen.getByTestId("chat-committed-turn");
      if (section) expect(current).toBe(section);
      section = current;
      expect(screen.queryByTestId("chat-turn-work-summary")).toBeNull();
      if (page !== closed) expect(screen.queryByText(/All 42 tests passed/)).toBeNull();
    }
    expect(screen.getByRole("button", { name: "Worked for 12s" })).toHaveAttribute("aria-expanded", "true");
    expect(section!.querySelector("[data-chat-anchor-key]")).toHaveAttribute("data-chat-anchor-key", legacy.events[0].id);
    expect(screen.getByText("All 42 tests passed.")).toBeVisible();
  });

  it("marks the bound provisional page actually rendered instead of the latest read page", () => {
    const { provisional, canonical } = previewIdentityFixture(agent.session_id);
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: provisional.events,
      chatPage: canonical, chatPresentationPage: provisional });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    expect(screen.getByRole("region", { name: "Coder chat" })).toHaveAttribute("data-chat-page-scope", JSON.stringify({
      session: agent.session_id, conversation: provisional.conversation_id, generation: provisional.generation,
      epoch: provisional.source_epoch, revision: "provisional-prefix", admission: "preview-admission",
    }));
  });

  it("updates the rendered generation revision and admission together and clears an unready retired scope", () => {
    const { provisional } = previewIdentityFixture(agent.session_id);
    const payload = provisional.presentation!.payload as ChatPresentationV1;
    const next: AgentChatPage = { ...provisional, generation: "next-generation", revision: "next-revision",
      recent_admission: "next-admission", presentation: { version: 1, payload: { ...payload,
        preview_bridge: { admission_id: "next-admission", canonical_head: "d".repeat(64) },
        items: payload.items.map((item) => ({ ...item, admission_id: "next-admission" })),
      } } };
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: provisional.events,
      chatPage: provisional, chatPresentationPage: provisional });
    render(<RemoteAgentDetailView agent={agent} />);
    const pane = screen.getByRole("region", { name: "Coder chat" });
    expect(JSON.parse(pane.getAttribute("data-chat-page-scope")!)).toEqual({
      session: agent.session_id, conversation: provisional.conversation_id, generation: provisional.generation,
      epoch: provisional.source_epoch, revision: provisional.revision, admission: provisional.recent_admission,
    });
    act(() => useRemoteStore.setState({ chatEvents: next.events, chatPage: next, chatPresentationPage: next }));
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    expect(JSON.parse(pane.getAttribute("data-chat-page-scope")!)).toEqual({
      session: agent.session_id, conversation: next.conversation_id, generation: "next-generation",
      epoch: next.source_epoch, revision: "next-revision", admission: "next-admission",
    });
    act(() => useRemoteStore.setState({ chatPage: null, chatEvents: [] }));
    expect(pane).not.toHaveAttribute("data-chat-page-scope");
    const retired = olderReadPage({ generation: "retired-generation", revision: "retired-revision",
      source_epoch: next.source_epoch, recent_admission: null, next_before: null });
    act(() => useRemoteStore.setState({ chatPage: retired, chatPresentationPage: retired }));
    expect(JSON.parse(pane.getAttribute("data-chat-page-scope")!)).toEqual({
      session: agent.session_id, conversation: retired.conversation_id, generation: "retired-generation",
      epoch: retired.source_epoch, revision: "retired-revision", admission: null,
    });
  });

  it("omits the consumer scope for a different agent or a stale presentation without a ready page", () => {
    const { provisional } = previewIdentityFixture(agent.session_id);
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: provisional.events,
      chatPage: provisional, chatPresentationPage: provisional });
    const { rerender } = render(<RemoteAgentDetailView agent={{ ...agent, session_id: "agent-2", session_name: "Next" }} />);
    expect(screen.getByRole("region", { name: "Next chat" })).not.toHaveAttribute("data-chat-page-scope");
    act(() => useRemoteStore.setState({ chatPage: null, chatEvents: [] }));
    rerender(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByRole("region", { name: "Coder chat" })).not.toHaveAttribute("data-chat-page-scope");
  });

  it("merges same-revision page metadata and drops prior metadata on a new revision or preview", () => {
    const { page, events, presentation } = committedChatFixture();
    const remoteEvents = events.map((event) => ({ ...event, session_id: agent.session_id }));
    const remotePage = { ...page, session_id: agent.session_id, events: remoteEvents };
    const head = { ...remotePage, events: remoteEvents.slice(0, 2),
      presentation: { version: 1, payload: { ...presentation, items: presentation.items.slice(0, 2) } } };
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: remoteEvents.slice(0, 2), chatPage: head });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    act(() => useRemoteStore.setState({ chatEvents: remoteEvents, chatPresentationPage: { ...remotePage,
      events: remoteEvents.slice(2), presentation: { version: 1, payload: { ...presentation, items: presentation.items.slice(2) } } } }));
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(screen.getByText("Read sample.json")).toBeVisible();
    act(() => useRemoteStore.setState({ chatPresentationPage: { ...remotePage, revision: "new-revision",
      events: remoteEvents.slice(2), presentation: { version: 1, payload: { ...presentation, items: presentation.items.slice(2) } } } }));
    expect(screen.queryByText("Read sample.json")).not.toBeInTheDocument();
    act(() => useRemoteStore.setState({ chatPresentationPage: { ...remotePage, recent_admission: "preview" } }));
    expect(screen.queryByTestId("chat-committed-turn")).not.toBeInTheDocument();
  });

  it("shows indexing progress while an empty read is unfinished", () => {
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatPage: olderReadPage({ progress: "indexing", next_before: null }) });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByRole("status")).toHaveTextContent("History is updating.");
    expect(screen.queryByText("No chat transcript yet.")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("retains loaded rows and retry when Chat fails", () => {
    const recent = chatMessage("retained", "Retained reply", 1);
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: [recent],
      chatPage: olderReadPage({ progress: "ready", next_before: null, events: [recent] }),
      chatError: "Chat history did not finish loading." });
    render(<RemoteAgentDetailView agent={agent} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Chat history did not finish loading.");
    expect(screen.getByText("Retained reply")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry Chat" })).toBeEnabled();
    expect(screen.queryByText("No chat transcript yet.")).not.toBeInTheDocument();
  });

  it.each(["empty indexing page", "failed read"])("preserves the prepended viewport through %s continuation", async (outcome) => {
    if (outcome === "empty indexing page") vi.useFakeTimers();
    const firstOlder = deferred<AgentChatPage>();
    const secondOlder = deferred<AgentChatPage>();
    const recent = chatMessage("recent-row", "recent row", 2);
    let olderReads = 0;
    let activeReads = 0;
    let maxActiveReads = 0;
    const load = vi.spyOn(remoteClient, "loadAgentChatPage")
      .mockImplementation(async (_id, before, revision, _detail, signal) => {
        activeReads += 1;
        maxActiveReads = Math.max(maxActiveReads, activeReads);
        try {
          if (before === undefined) {
            expect(revision).toBe("saved-revision");
            return olderReadPage({ unchanged: true, progress: "ready" });
          }
          expect(before).toBe("saved-before");
          const read = ++olderReads === 1 ? firstOlder : secondOlder;
          return await withChatReadAbort(read.promise, signal);
        } finally { activeReads -= 1; }
      });
    useRemoteStore.setState({ status: "ready", activeAgentViewMode: "chat", chatEvents: [recent],
      chatPage: olderReadPage({ events: [recent] }), chatHasOlder: true, chatNextBefore: "saved-before" });
    render(<RemoteAgentDetailView agent={agent} />);
    const scroll = screen.getByRole("region", { name: "Coder chat" });
    const row = scroll.querySelector<HTMLElement>("[data-chat-row-key]")!;
    vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
      top: screen.queryByText("older row") ? 350 : 50,
      bottom: screen.queryByText("older row") ? 370 : 70,
    } as DOMRect));
    scroll.scrollTop = 100;
    fireEvent.scroll(scroll);
    fireEvent.scroll(scroll);
    expect(load).toHaveBeenCalledTimes(1);
    await act(async () => {
      if (outcome === "failed read") firstOlder.reject(new Error("Older read failed"));
      else firstOlder.resolve(olderReadPage());
    });
    expect(scroll.scrollTop).toBe(100);
    if (outcome === "failed read") expect(screen.getByRole("alert")).toHaveTextContent("Chat could not be loaded.");
    if (outcome === "empty indexing page") {
      expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
      await act(async () => { await vi.advanceTimersByTimeAsync(750); });
      expect(load).toHaveBeenCalledTimes(2);
      expect(load.mock.calls[1]?.slice(0, 3)).toEqual(["agent-1", undefined, "saved-revision"]);
      expect(olderReads).toBe(1);
      expect(useRemoteStore.getState()).toMatchObject({ chatLoadingOlder: true, chatNextBefore: "saved-before" });
      expect(scroll.scrollTop).toBe(100);
      await act(async () => { await vi.advanceTimersByTimeAsync(750); });
    } else await act(async () => { fireEvent.scroll(scroll); });
    expect(load).toHaveBeenCalledTimes(outcome === "empty indexing page" ? 3 : 2);
    expect(olderReads).toBe(2);
    expect(load.mock.calls[load.mock.calls.length - 1]?.slice(0, 2)).toEqual(["agent-1", "saved-before"]);
    await act(async () => secondOlder.resolve(olderReadPage({
      events: [chatMessage("older-row", "older row", 1)], next_before: null, progress: "ready",
    })));
    expect(screen.getByText("older row")).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(400);
    expect(maxActiveReads).toBe(1);
    vi.useRealTimers();
  });

  it("allows another older scroll after an inactive-agent attempt skips without a loading transition", async () => {
    const recent = chatMessage("recent-row", "recent row", 2);
    const load = vi.spyOn(remoteClient, "loadAgentChatPage").mockResolvedValue(olderReadPage({
      events: [chatMessage("older-row", "older row", 1)], next_before: null,
    }));
    useRemoteStore.setState({ activeAgentViewMode: "chat", activeAgentId: null, chatEvents: [recent],
      chatPage: olderReadPage({ events: [recent] }), chatHasOlder: true, chatNextBefore: "saved-before" });
    render(<RemoteAgentDetailView agent={agent} />);
    const scroll = screen.getByRole("region", { name: "Coder chat" });
    scroll.scrollTop = 100;
    await act(async () => { fireEvent.scroll(scroll); });
    expect(load).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Load older transcript" })).toBeEnabled();
    act(() => useRemoteStore.setState({ activeAgentId: "agent-1" }));
    await act(async () => { fireEvent.scroll(scroll); });
    expect(load).toHaveBeenCalledOnce();
    expect(screen.getByText("older row")).toBeInTheDocument();
  });

  it("ignores an old agent's older completion while the new agent is preserving its viewport", async () => {
    const firstOlder = deferred<AgentChatPage>();
    const secondOlder = deferred<AgentChatPage>();
    const load = vi.spyOn(remoteClient, "loadAgentChatPage")
      .mockImplementation((id, before, _revision, _detail, signal) => {
        expect(before).toBe("saved-before");
        return withChatReadAbort(id === "agent-1" ? firstOlder.promise : secondOlder.promise, signal);
      });
    const recent = chatMessage("recent-row", "recent row", 2);
    useRemoteStore.setState({ activeAgentViewMode: "chat", chatEvents: [recent],
      chatPage: olderReadPage({ events: [recent] }), chatHasOlder: true, chatNextBefore: "saved-before" });
    const { rerender } = render(<RemoteAgentDetailView agent={agent} />);
    fireEvent.scroll(screen.getByRole("region", { name: "Coder chat" }));
    const nextRecent = chatMessage("next-recent", "next recent", 2, "agent-2");
    act(() => useRemoteStore.setState({ activeAgentId: "agent-2", chatLoadingOlder: false, chatEvents: [nextRecent],
      chatPage: olderReadPage({ session_id: "agent-2", events: [nextRecent] }) }));
    rerender(<RemoteAgentDetailView agent={{ ...agent, session_id: "agent-2", session_name: "Next" }} />);
    const scroll = screen.getByRole("region", { name: "Next chat" });
    const row = scroll.querySelector<HTMLElement>("[data-chat-row-key]")!;
    vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
      top: screen.queryByText("next older") ? 350 : 50,
      bottom: screen.queryByText("next older") ? 370 : 70,
    } as DOMRect));
    scroll.scrollTop = 100;
    expect(load).toHaveBeenCalledOnce();
    await act(async () => firstOlder.resolve(olderReadPage({
      events: [chatMessage("retired-older", "Retired older row", 1)],
    })));
    expect(screen.queryByText("Retired older row")).not.toBeInTheDocument();
    expect(scroll.scrollTop).toBe(100);
    fireEvent.scroll(scroll);
    expect(load).toHaveBeenCalledTimes(2);
    await act(async () => secondOlder.resolve(olderReadPage({
      session_id: "agent-2", next_before: null, events: [chatMessage("next-older", "next older", 1, "agent-2")],
    })));
    expect(screen.getByText("next older")).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(400);
  });

  it("uses the desktop Antigravity terminal palette and contrast floor on mobile", async () => {
    document.documentElement.style.setProperty("--color-wardian-card", "#1a1a1a");
    document.documentElement.style.setProperty("--color-wardian-text", "#ebebeb");
    const antigravityAgent = { ...agent, provider: "antigravity" as const };
    vi.spyOn(remoteClient, "openTerminalStream").mockResolvedValue(new DetailSocket() as unknown as WebSocket);

    render(<RemoteAgentDetailView agent={antigravityAgent} />);

    await waitFor(() => expect(vi.mocked(Terminal)).toHaveBeenCalled());
    const terminalCalls = vi.mocked(Terminal).mock.calls;
    const terminalOptions = terminalCalls[terminalCalls.length - 1]?.[0] as {
      minimumContrastRatio?: number;
      theme?: { background?: string; foreground?: string };
    };
    expect(terminalOptions.minimumContrastRatio).toBe(7);
    expect(terminalOptions.theme).toMatchObject({
      background: "#1a1a1a",
      foreground: "#c9d1d9",
    });
    expect(terminalOptions).toMatchObject({
      cursorBlink: true,
      cursorStyle: "bar",
      cursorInactiveStyle: "bar",
    });
    const terminal = vi.mocked(Terminal).mock.results[vi.mocked(Terminal).mock.results.length - 1]?.value as Terminal & {
      parser: { registerCsiHandler: ReturnType<typeof vi.fn> };
    };
    expect(terminal.parser.registerCsiHandler).toHaveBeenCalledWith(
      { intermediates: " ", final: "q" },
      expect.any(Function),
    );
  });

  it("implicitly requests terminal ownership when the terminal view opens", async () => {
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, nextHandlers) => {
      handlers = nextHandlers;
      nextHandlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await waitFor(() => expect(handlers).toBeDefined());
    await act(async () => {
      await handlers?.onMessage(registered());
    });

    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminalInstance = terminalResults[terminalResults.length - 1]?.value as Terminal & {
      options: { disableStdin?: boolean };
    };
    const fitResults = vi.mocked(FitAddon).mock.results;
    const fit = (fitResults[fitResults.length - 1]?.value as { fit: ReturnType<typeof vi.fn> }).fit;
    const fitCallsBeforeActivation = fit.mock.calls.length;
    expect(screen.getByText("Waiting for terminal control…").parentElement).toHaveClass("absolute");
    expect(terminalInstance.write).toHaveBeenCalledWith("ready", expect.any(Function));
    expect(terminalInstance.options.disableStdin).toBe(true);
    expect(screen.queryByText("Mirror")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take terminal control" })).not.toBeInTheDocument();
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "begin_activation",
      runtime_generation: 1,
      observed_lease_epoch: 3,
    });

    await act(async () => {
      await handlers?.onMessage({
        type: "activation_begin",
        result: {
          decision: {
            status: "accepted", reason: null, runtime_generation: 1, lease_epoch: 4,
            owner_presentation_id: "desktop:presentation-1",
          },
          activation_id: "activation-1",
          snapshot: registered().initial_snapshot,
          sequence_barrier: 4,
        },
      });
      await handlers?.onMessage({
        type: "activation_ack",
        result: {
          decision: {
            status: "accepted", reason: null, runtime_generation: 1, lease_epoch: 4,
            owner_presentation_id: "remote:presentation-1",
          },
          broker_state: { ...registered({ owner: true }).broker_state, lease_epoch: 4 },
          snapshot: null,
        },
      });
    });
    expect(screen.queryByText("Waiting for terminal control…")).not.toBeInTheDocument();
    expect(fit.mock.calls.length).toBeGreaterThan(fitCallsBeforeActivation);
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "resize", runtime_generation: 1, lease_epoch: 4, geometry_sequence: 1, cols: 80, rows: 24,
    });

    await act(async () => handlers?.onMessage({ type: "events", batch: {
      status: "events", runtime_generation: 1,
      events: [{
        type: "ownership", sequence: 5, runtime_generation: 1,
        owner_presentation_id: "desktop:presentation-1", lease_epoch: 5, activation_id: null,
      }],
      next_sequence: 5, available_from_sequence: 5, latest_sequence: 5, recovery_snapshot: null,
    } }));
    expect(terminalInstance.options.disableStdin).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Take control" }));
    const laterWait = screen.getByText("Waiting for terminal control…");
    expect(laterWait).toBeVisible();
    expect(laterWait.parentElement).not.toHaveClass("absolute");
    expect(socket.sent.map((payload) => JSON.parse(payload)).filter((message) => message.type === "begin_activation"))
      .toEqual([
        { type: "begin_activation", runtime_generation: 1, observed_lease_epoch: 3 },
        { type: "begin_activation", runtime_generation: 1, observed_lease_epoch: 5 },
      ]);

    const reacquisition = {
      status: "accepted" as const, reason: null, runtime_generation: 1, lease_epoch: 6,
      owner_presentation_id: "desktop:presentation-1",
    };
    await act(async () => {
      await handlers?.onMessage({
        type: "activation_begin",
        result: {
          decision: reacquisition, activation_id: "activation-2",
          snapshot: { ...registered().initial_snapshot, sequence_barrier: 6 }, sequence_barrier: 6,
        },
      });
      await handlers?.onMessage({
        type: "activation_ack",
        result: {
          decision: { ...reacquisition, owner_presentation_id: "remote:presentation-1" },
          broker_state: { ...registered({ owner: true }).broker_state, lease_epoch: 6 },
          snapshot: null,
        },
      });
    });
    expect(terminalInstance.options.disableStdin).toBe(false);
    expect(screen.queryByText("Waiting for terminal control…")).not.toBeInTheDocument();
  });

  it.each(["vacant at registration", "vacant after detach", "vacant after snapshot"])(
    "recovers control of the mounted Terminal when %s", testTerminalReconnect,
  );

  async function testTerminalReconnect(vacancy: string) {
    vi.useFakeTimers();
    const sockets = [new DetailSocket(), new DetailSocket()];
    const handlers: Parameters<typeof remoteClient.openTerminalStream>[3][] = [];
    const open = vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_id, _cols, _rows, options) => {
      const socket = sockets[handlers.length] as unknown as WebSocket;
      handlers.push(options);
      options.onSocket?.(socket);
      return socket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await act(async () => handlers[0].onMessage(registered({ owner: true })));
    const before = vi.mocked(Terminal).mock.results.slice(-1)[0].value as Terminal;
    vi.mocked(before.onData).mock.calls[0][0]("before loss");
    expect(sockets[0].sent.map((payload) => JSON.parse(payload))).toContainEqual(
      expect.objectContaining({ type: "input", data: "before loss" }),
    );

    await act(async () => {
      handlers[0].onError?.("terminal_stream_error");
      handlers[0].onClose?.();
    });
    expect(before.options.disableStdin).toBe(true);
    await act(async () => vi.advanceTimersByTimeAsync(1_000));
    expect(open).toHaveBeenCalledTimes(2);
    const after = vi.mocked(Terminal).mock.results.slice(-1)[0].value as Terminal;
    expect(after.options.disableStdin).toBe(true);

    const reg = registered();
    const presentation = { ...reg.presentation, presentation_id: "remote:reconnected" };
    const snapshot = reg.initial_snapshot;
    const broker = { ...reg.broker_state, lease_epoch: 5, owner_presentation_id: null };
    const waiting = vacancy !== "vacant at registration";
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const activationAttempts = () => sockets[1].sent.map((payload) => JSON.parse(payload))
      .filter((message) => message.type.startsWith("begin_activation"));
    await act(async () => {
      handlers[0].onClose?.();
      handlers[0].onSessionExpired?.();
      handlers[1].onMessage({
        ...reg, presentation, initial_snapshot: snapshot,
        broker_state: waiting ? { ...broker, lease_epoch: 4, owner_presentation_id: reg.presentation.presentation_id } : broker,
      });
    });
    if (waiting) {
      expect(activationAttempts()).toEqual([]);
      visibility.mockReturnValue("hidden");
      await act(async () => handlers[1].onMessage(vacancy === "vacant after snapshot" ? {
        type: "snapshot", snapshot: { ...snapshot, sequence_barrier: 5 },
        broker_state: { ...broker, stream_sequence: 5 },
      } : {
        type: "events", batch: {
          status: "events", runtime_generation: 1,
          events: [{
            type: "ownership", sequence: 5, runtime_generation: 1,
            owner_presentation_id: null, lease_epoch: 5, activation_id: null,
          }],
          next_sequence: 5, available_from_sequence: 5, latest_sequence: 5, recovery_snapshot: null,
        },
      }));
      expect(activationAttempts()).toEqual([]);
      visibility.mockReturnValue("visible");
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
        document.dispatchEvent(new Event("visibilitychange"));
      });
    }
    expect(after.options.disableStdin).toBe(true);
    expect(activationAttempts()).toEqual([
      { type: "begin_activation_if_vacant", runtime_generation: 1, observed_lease_epoch: 5 },
    ]);

    const decision = {
      status: "accepted" as const, reason: null, runtime_generation: 1, lease_epoch: 6, owner_presentation_id: null,
    };
    await act(async () => {
      handlers[1].onMessage({ type: "activation_begin",
        result: { decision, activation_id: "reconnect-activation", snapshot: { ...snapshot, sequence_barrier: 6 }, sequence_barrier: 6 },
      });
    });
    const owner = { ...decision, owner_presentation_id: presentation.presentation_id };
    await act(async () => {
      handlers[1].onMessage({ type: "activation_ack",
        result: { decision: owner, broker_state: { ...broker, lease_epoch: 6, owner_presentation_id: presentation.presentation_id }, snapshot: null },
      });
    });
    expect(after.options.disableStdin).toBe(false);
    expect(sockets[1].sent.map((payload) => JSON.parse(payload)).filter((message) => message.type === "input")).toEqual([]);
    vi.mocked(after.onData).mock.calls[0][0]("after recovery");
    expect(sockets[1].sent.map((payload) => JSON.parse(payload))).toContainEqual(
      expect.objectContaining({ type: "input", runtime_generation: 1, lease_epoch: 6, data: "after recovery" }),
    );
    await act(async () => vi.advanceTimersByTimeAsync(5_000));
    expect(open).toHaveBeenCalledTimes(2);
  }
  it("backs off and keeps another owner until an explicit control request on the mounted Terminal", async () => {
    vi.useFakeTimers();
    const first = new DetailSocket();
    const next = new DetailSocket();
    const handlers: Parameters<typeof remoteClient.openTerminalStream>[3][] = [];
    const open = vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_id, _cols, _rows, options) => {
      const attempt = handlers.push(options);
      if (attempt === 2) throw new TypeError("Network unavailable");
      const socket = (attempt === 1 ? first : next) as unknown as WebSocket;
      options.onSocket?.(socket);
      return socket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    const host = screen.getByTestId("remote-terminal-attach");
    await act(async () => handlers[0].onMessage(registered({ owner: true })));
    act(() => handlers[0].onClose?.());
    await act(async () => vi.advanceTimersByTimeAsync(250));
    expect(open).toHaveBeenCalledTimes(2);
    await act(async () => vi.advanceTimersByTimeAsync(499));
    expect(open).toHaveBeenCalledTimes(2);
    await act(async () => vi.advanceTimersByTimeAsync(1));
    expect(open).toHaveBeenCalledTimes(3);

    const registration = registered();
    const presentation = { ...registration.presentation, presentation_id: "remote:replacement" };
    await act(async () => handlers[2].onMessage({ ...registration, presentation }));
    const mirror = vi.mocked(Terminal).mock.results.slice(-1)[0].value as Terminal;
    expect(mirror.options.disableStdin).toBe(true);
    expect(screen.getByText("Read-only terminal")).toBeVisible();
    expect(screen.getByRole("button", { name: "Take control" })).toBeVisible();
    await act(async () => handlers[2].onMessage({ type: "events", batch: {
      status: "events",
      runtime_generation: 1,
      events: [{ type: "ownership", sequence: 5, runtime_generation: 1,
        owner_presentation_id: null, lease_epoch: 4, activation_id: "other-activation" }],
      next_sequence: 5, available_from_sequence: 5, latest_sequence: 5, recovery_snapshot: null,
    } }));
    expect(mirror.options.disableStdin).toBe(true);
    expect(screen.queryByRole("button", { name: "Take control" })).not.toBeInTheDocument();
    expect(next.sent.map((payload) => JSON.parse(payload))
      .filter((message) => message.type.startsWith("begin_activation"))).toEqual([]);

    await act(async () => handlers[2].onMessage({ type: "events", batch: {
      status: "events", runtime_generation: 1,
      events: [{ type: "ownership", sequence: 6, runtime_generation: 1,
        owner_presentation_id: "another-view", lease_epoch: 4, activation_id: "other-activation" }],
      next_sequence: 6, available_from_sequence: 5, latest_sequence: 6, recovery_snapshot: null,
    } }));
    fireEvent.click(screen.getByRole("button", { name: "Take control" }));
    const waitingNotice = screen.getByText("Waiting for terminal control…");
    expect(waitingNotice).toBeVisible();
    expect(waitingNotice.parentElement).not.toHaveClass("absolute");
    expect(next.sent.map((payload) => JSON.parse(payload))
      .filter((message) => message.type.startsWith("begin_activation"))).toEqual([
      { type: "begin_activation", runtime_generation: 1, observed_lease_epoch: 4 },
    ]);
    const decision = {
      status: "accepted" as const, reason: null, runtime_generation: 1, lease_epoch: 5, owner_presentation_id: null,
    };
    await act(async () => handlers[2].onMessage({ type: "activation_begin",
      result: { decision, activation_id: "manual-recovery",
        snapshot: { ...registration.initial_snapshot, sequence_barrier: 7 }, sequence_barrier: 7 },
    }));
    expect(mirror.options.disableStdin).toBe(true);
    vi.mocked(mirror.onData).mock.calls[0][0]("early input");
    expect(next.sent.map((payload) => JSON.parse(payload)).filter((message) => message.type === "input")).toEqual([]);
    await act(async () => handlers[2].onMessage({ type: "activation_ack",
      result: {
        decision: { ...decision, owner_presentation_id: presentation.presentation_id },
        broker_state: { ...registration.broker_state, stream_sequence: 8, lease_epoch: 5,
          owner_presentation_id: presentation.presentation_id },
        snapshot: null,
      },
    }));
    expect(mirror.options.disableStdin).toBe(false);
    expect(screen.getByTestId("remote-terminal-attach")).toBe(host);
    vi.mocked(mirror.onData).mock.calls[0][0]("fresh input");
    expect(next.sent.map((payload) => JSON.parse(payload)).filter((message) => message.type === "input")).toEqual([
      { type: "input", runtime_generation: 1, lease_epoch: 5, data: "fresh input" },
    ]);

    act(() => handlers[2].onSessionExpired?.());
    act(() => handlers[2].onClose?.());
    expect(screen.getByText("Remote session expired.")).toBeInTheDocument();
    await act(async () => vi.advanceTimersByTimeAsync(5_000));
    expect(open).toHaveBeenCalledTimes(3);
  });

  it("bounds a parked terminal ticket and waits for an unregistered socket to close before retrying", async () => {
    vi.useFakeTimers();
    const first = new DetailSocket();
    const expired = new DetailSocket();
    const unregistered = new DetailSocket();
    const recovered = new DetailSocket();
    const parked = deferred<WebSocket>();
    const handlers: Parameters<typeof remoteClient.openTerminalStream>[3][] = [];
    const open = vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_id, _cols, _rows, options) => {
      const attempt = handlers.push(options);
      if (attempt === 2) return parked.promise;
      const socket = (attempt === 1 ? first : attempt === 3 ? unregistered : recovered) as unknown as WebSocket;
      options.onSocket?.(socket);
      return socket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await act(async () => handlers[0].onMessage(registered({ owner: true })));
    act(() => handlers[0].onClose?.());
    await act(async () => vi.advanceTimersByTimeAsync(250));
    expect(open).toHaveBeenCalledTimes(2);
    expect(handlers[1].signal?.aborted).toBe(false);

    await act(async () => vi.advanceTimersByTimeAsync(15_000));
    expect(handlers[1].signal?.aborted).toBe(true);
    expect(open).toHaveBeenCalledTimes(2);
    await act(async () => {
      const lateSocket = expired as unknown as WebSocket;
      handlers[1].onSocket?.(lateSocket);
      parked.resolve(lateSocket);
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(expired.close).toHaveBeenCalledOnce();
    expect(open).toHaveBeenCalledTimes(3);

    await act(async () => vi.advanceTimersByTimeAsync(15_000));
    expect(handlers[2].signal?.aborted).toBe(true);
    expect(unregistered.close).toHaveBeenCalledOnce();
    await act(async () => vi.advanceTimersByTimeAsync(5_000));
    expect(open).toHaveBeenCalledTimes(3);
    act(() => handlers[2].onClose?.());
    await act(async () => vi.advanceTimersByTimeAsync(1_000));
    expect(open).toHaveBeenCalledTimes(4);
  });
  it("cancels a pending terminal reconnect when the user switches to Chat", async () => {
    vi.useFakeTimers();
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    const open = vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_id, _cols, _rows, options) => {
      handlers = options;
      options.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await act(async () => handlers?.onMessage(registered({ owner: true })));
    act(() => handlers?.onClose?.());
    act(() => useRemoteStore.setState({ activeAgentViewMode: "chat" }));
    await act(async () => vi.advanceTimersByTimeAsync(5_000));
    expect(open).toHaveBeenCalledOnce();
  });
  it("detaches and closes a socket that races unmount cleanup", async () => {
    const socket = new DetailSocket();
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, handlers) => {
      handlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    const view = render(<RemoteAgentDetailView agent={agent} />);
    await waitFor(() => expect(remoteClient.openTerminalStream).toHaveBeenCalled());
    view.unmount();

    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({ type: "detach" });
    expect(socket.close).toHaveBeenCalled();
  });

  it("keeps resyncing owner stdin disabled and flushes buffered capability replies after ack", async () => {
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, nextHandlers) => {
      handlers = nextHandlers;
      nextHandlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });
    render(<RemoteAgentDetailView agent={{ ...agent, provider: "opencode" }} />);
    await waitFor(() => expect(handlers).toBeDefined());

    await act(async () => {
      await handlers?.onMessage(registered({ owner: true, requiresResync: true, state: "\u001b[6n" }));
    });
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminal = terminalResults[terminalResults.length - 1]?.value as Terminal & {
      options: { disableStdin?: boolean };
    };
    expect(terminal.options.disableStdin).toBe(true);
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "begin_owner_resync", runtime_generation: 1, lease_epoch: 3,
    });
    expect(socket.sent.map((payload) => JSON.parse(payload)).filter((message) => message.type === "input")).toEqual([]);

    await act(async () => {
      await handlers?.onMessage({
        type: "owner_resync_begin",
        result: {
          decision: {
            status: "accepted", reason: null, runtime_generation: 1, lease_epoch: 3,
            owner_presentation_id: "remote:presentation-1",
          },
          resync_id: "resync-1",
          snapshot: registered({ owner: true }).initial_snapshot,
          sequence_barrier: 4,
        },
      });
      await handlers?.onMessage({
        type: "owner_resync_ack",
        result: {
          decision: {
            status: "accepted", reason: null, runtime_generation: 1, lease_epoch: 3,
            owner_presentation_id: "remote:presentation-1",
          },
          broker_state: registered({ owner: true }).broker_state,
        },
      });
    });

    expect(terminal.options.disableStdin).toBe(false);
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "input", runtime_generation: 1, lease_epoch: 3, data: "\u001b[1;1R",
    });
  });

  it.each([
    { alternate: false, expected: "older line\r\nnewer line\r\nvisible row" },
    { alternate: true, expected: "\x1b[?1049holder line\r\nnewer line\r\nvisible row" },
  ])("renders bounded text fallback with alternate screen $alternate", async ({ alternate, expected }) => {
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, nextHandlers) => {
      handlers = nextHandlers;
      nextHandlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await waitFor(() => expect(handlers).toBeDefined());
    const message = registered();
    message.initial_snapshot.terminal_state_base64 = "";
    message.initial_snapshot.alternate_screen = alternate;
    message.initial_snapshot.scrollback = ["older line", "newer line"];
    message.initial_snapshot.visible_grid = "visible row";

    await act(async () => {
      await handlers?.onMessage(message);
    });

    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminal = terminalResults[terminalResults.length - 1]?.value as Terminal;
    expect(terminal.write).toHaveBeenCalledWith(
      expected,
      expect.any(Function),
    );
  });

  it("resets pending Codex SGR before a remote authoritative snapshot", async () => {
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, nextHandlers) => {
      handlers = nextHandlers;
      nextHandlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    await waitFor(() => expect(handlers).toBeDefined());
    await act(async () => {
      await handlers?.onMessage(registered());
    });

    const terminal = vi.mocked(Terminal).mock.results[vi.mocked(Terminal).mock.results.length - 1]?.value as Terminal & {
      write: ReturnType<typeof vi.fn>;
    };
    terminal.write.mockClear();
    const partialSgr = "\u001b[48;2;41";
    await act(async () => {
      await handlers?.onMessage({
        type: "events",
        batch: {
          status: "events",
          runtime_generation: 1,
          events: [{
            type: "output",
            sequence: 5,
            runtime_generation: 1,
            bytes_base64: btoa(partialSgr),
          }],
          next_sequence: 5,
          available_from_sequence: 5,
          latest_sequence: 5,
          recovery_snapshot: null,
        },
      });
    });
    expect(terminal.write).toHaveBeenCalledWith("", expect.any(Function));
    terminal.write.mockClear();

    const restoredText = "fresh remote generation snapshot";
    await act(async () => {
      await handlers?.onMessage({
        type: "snapshot",
        snapshot: {
          ...registered().initial_snapshot,
          snapshot_id: "snapshot-2",
          runtime_generation: 2,
          sequence_barrier: 6,
          terminal_state_base64: btoa(restoredText),
          visible_grid: restoredText,
        },
      });
    });

    expect(terminal.write).toHaveBeenLastCalledWith(restoredText, expect.any(Function));
  });

  it("keeps mirror xterm geometry canonical while portrait and landscape viewports only report proposals", async () => {
    vi.mocked(Terminal).mockImplementation(function MockTerminal(options) {
      return {
        open: vi.fn(),
        write: vi.fn((_data: string | Uint8Array, callback?: () => void) => callback?.()),
        resize: vi.fn(function resize(this: { cols: number; rows: number }, cols: number, rows: number) {
          this.cols = cols;
          this.rows = rows;
        }),
        onData: vi.fn(),
        onBinary: vi.fn(),
        reset: vi.fn(),
        dispose: vi.fn(),
        attachCustomKeyEventHandler: vi.fn(),
        loadAddon: vi.fn(),
        registerLinkProvider: vi.fn(() => ({ dispose: vi.fn() })),
        parser: { registerCsiHandler: vi.fn(() => ({ dispose: vi.fn() })) },
        textarea: document.createElement("textarea"),
        options: { ...(options ?? {}) },
        cols: 80,
        rows: 24,
        _core: { _renderService: { dimensions: { css: { cell: { width: 10, height: 20 } } } } },
      } as unknown as Terminal;
    });
    let resizeCallback: ResizeObserverCallback | undefined;
    vi.stubGlobal("ResizeObserver", class ResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallback = callback;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    const socket = new DetailSocket();
    let handlers: Parameters<typeof remoteClient.openTerminalStream>[3] | undefined;
    vi.spyOn(remoteClient, "openTerminalStream").mockImplementation(async (_session, _cols, _rows, nextHandlers) => {
      handlers = nextHandlers;
      nextHandlers.onSocket?.(socket as unknown as WebSocket);
      return socket as unknown as WebSocket;
    });

    render(<RemoteAgentDetailView agent={agent} />);
    const surface = await screen.findByTestId("remote-terminal-scroll-surface");
    const host = screen.getByTestId("remote-terminal-attach");
    vi.spyOn(surface, "getBoundingClientRect").mockReturnValue({
      width: 320, height: 640, top: 0, left: 0, right: 320, bottom: 640, x: 0, y: 0, toJSON: () => ({}),
    });
    await waitFor(() => expect(handlers).toBeDefined());
    await act(async () => {
      await handlers?.onMessage(registered());
    });
    const terminalResults = vi.mocked(Terminal).mock.results;
    const terminal = terminalResults[terminalResults.length - 1]?.value as Terminal;
    const fitResults = vi.mocked(FitAddon).mock.results;
    const fit = (fitResults[fitResults.length - 1]?.value as { fit: ReturnType<typeof vi.fn> }).fit;
    const fitCallsAfterOpen = fit.mock.calls.length;

    expect(terminal.cols).toBe(80);
    expect(terminal.rows).toBe(24);
    expect(host.style.transform).toBe("translate(0px, 140px) scale(0.75)");
    expect(surface.style.overflowX).toBe("auto");
    expect(surface.style.overflowY).toBe("hidden");
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "report_viewport", runtime_generation: 1, cols: 32, rows: 32,
    });

    vi.mocked(surface.getBoundingClientRect).mockReturnValue({
      width: 640, height: 320, top: 0, left: 0, right: 640, bottom: 320, x: 0, y: 0, toJSON: () => ({}),
    });
    act(() => resizeCallback?.([], {} as ResizeObserver));

    expect(terminal.cols).toBe(80);
    expect(terminal.rows).toBe(24);
    expect(host.style.transform).toBe("translate(20px, 0px) scale(0.75)");
    expect(surface.style.overflowX).toBe("hidden");
    expect(surface.style.overflowY).toBe("auto");
    expect(fit).toHaveBeenCalledTimes(fitCallsAfterOpen);
    expect(socket.sent.map((payload) => JSON.parse(payload))).toContainEqual({
      type: "report_viewport", runtime_generation: 1, cols: 64, rows: 16,
    });
  });
});

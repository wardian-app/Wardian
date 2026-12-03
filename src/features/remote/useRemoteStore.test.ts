import { beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_WATCHLIST_PREFS } from "../../layout/watchlist/types";
import type { AgentChatEvent, QueueItem } from "../../types";
import { type RemoteAgentChatPage, RemoteChatTimeoutError, RemoteRequestError, RemoteTransportError, remoteClient } from "./remoteClient";
import { useRemoteStore } from "./useRemoteStore";
import { actualEmptyOwnedCapture, actualProducerBatch, actualProducerPage } from "../../test/chatRevalidationTestFixture";
import { applyChatPage } from "../chat/chatReadState";
import { committedChatFixture } from "../../test/committedChatFixture";
import { canonicalOlderIdentityFixture, coldSourcePreviewIdentityFixture, previewGenerationRolloverFixture, previewIdentityFixture } from "../../../e2e/fixtures/chatPreviewIdentity";
import { chatEventDisplayKey } from "../chat/chatEventIdentity";
import { chatPresentationV1 } from "../chat/committedChatPresentation";

type StatusStreamHandlers = Parameters<typeof remoteClient.openStatusStream>[0];

const chatPageFields: Omit<RemoteAgentChatPage, "events" | "next_before"> = {
  session_id: "agent-1", conversation_id: "conversation", generation: "generation", source_epoch: null,
  revision: "revision", unchanged: false, reset: false, progress: "ready", aliases: [], removed_ids: [],
  detail: null, bytes_read: 0, records_decoded: 0,
};

vi.mock("./remoteClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./remoteClient")>();
  return {
    ...actual,
      remoteClient: {
        ...actual.remoteClient,
        loadSession: vi.fn(),
        listAgents: vi.fn(),
        listAutomations: vi.fn(),
        loadWatchlists: vi.fn(),
        loadQueueItems: vi.fn(),
        loadAgentChatPage: vi.fn(),
        sendPrompt: vi.fn(),
        openStatusStream: vi.fn(),
      },
  };
});

const session = {
  csrf_nonce: "csrf-1",
  expires_at: "2026-05-21T08:05:00.000Z",
  absolute_expires_at: "2026-05-21T20:00:00.000Z",
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function chatMessage(id: string, text: string, sequence: number): AgentChatEvent {
  return {
    id,
    session_id: "agent-1",
    provider: "codex",
    kind: "message",
    role: "assistant",
    text,
    title: null,
    status: null,
    turn_id: "turn-1",
    source: "provider_log",
    command: null,
    exit_code: null,
    path: null,
    language: null,
    created_at: "2026-05-21T08:00:00.000Z",
    sequence,
    metadata: {},
  };
}

function stoppedArchivePage(overrides: Partial<RemoteAgentChatPage> = {}): RemoteAgentChatPage {
  return {
    ...chatPageFields, archive_read_ready: true, progress: "capture_source_replaced",
    revision: "owned-archive-head", events: [], next_before: null, ...overrides,
  };
}

function emptyCaptureStop(): RemoteAgentChatPage {
  return {
    ...chatPageFields, conversation_id: null, generation: null, source_epoch: null,
    revision: "none.capture-source-replaced", progress: "capture_source_replaced",
    events: [], next_before: null,
  };
}

describe("useRemoteStore watchlists", () => {
  it("sends aware empty backing, then literal cold native IDs and the unchanged opaque revision before the bridge handoff", async () => {
    const { cold, bridge } = coldSourcePreviewIdentityFixture("agent-1");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat", chatEvents: [],
      chatPage: null, chatPresentationPage: null, chatNextBefore: null, chatHasOlder: false });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(cold).mockResolvedValueOnce(bridge);
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][7]).toEqual([]);
    const ids = useRemoteStore.getState().chatEvents.map((event) => event.id);
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1][2]).toBe(cold.revision);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1][7]).toEqual(ids);
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatEvents.map(chatEventDisplayKey)).toEqual(ids);
    expect(useRemoteStore.getState().chatPage?.recent_admission).toBe("preview-admission");
  });

  it("prepends canonical bridged Older history with legacy groups without resetting the current window", async () => {
    const { initial, older } = canonicalOlderIdentityFixture("agent-1");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat", chatEvents: initial.events,
      chatPage: initial, chatPresentationPage: initial, chatNextBefore: initial.next_before, chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_session, cursor, revision) => cursor
      ? revision === initial.revision ? older : { ...older, revision: "ordinary-older", presentation: undefined }
      : initial);
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    const request = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.find((call) => call[1] === initial.next_before)!;
    expect(request[2]).toBe(initial.revision);
    expect(request[5]).toBeUndefined();
    expect(request[7]).toBeUndefined();
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatBrowsingOlder).toBe(true);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([...older.events, ...initial.events].map((event) => event.id));
    expect(useRemoteStore.getState().chatPresentationPage?.presentation).toEqual(older.presentation);
  });

  it("retires a missing live approval after same-session runtime replacement while Remote is pinned to Older", async () => {
    const generation = "a".repeat(64);
    const revision = `archive1:${generation}:${"b".repeat(64)}`;
    const approval: AgentChatEvent = {
      ...chatMessage("permission", "Bash", 30), provider: "claude", kind: "approval", role: null,
      status: "action_required", source: "claude_permission_hook",
      metadata: { chat_live_projection: true, approval_source: "claude_permission_hook" },
    };
    const history = { ...chatMessage("history", "Archived answer", 20), metadata: { chat_archive_positioned: true } };
    const olderHistory = { ...chatMessage("older-history", "Earlier archived answer", 10),
      metadata: { chat_archive_positioned: true } };
    const presentation = { version: 1 as const, payload: committedChatFixture().presentation };
    const archiveFields = { generation, archive_read_ready: true, progress: "ready" as const };
    const initial = stoppedArchivePage({ ...archiveFields, revision, events: [history], live_projections: [approval],
      next_before: "R0", presentation });
    const older = stoppedArchivePage({ ...archiveFields, revision, older_page: true, events: [olderHistory],
      next_before: "R1", presentation });
    const resolved = stoppedArchivePage({ ...archiveFields, revision, events: [], live_projections: [], unchanged: true,
      next_before: "R1", presentation: undefined });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: applyChatPage([], initial, "recent"), chatPage: initial, chatPresentationPage: initial,
      chatBrowsingOlder: false, chatNextBefore: initial.next_before, chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(older).mockResolvedValueOnce(resolved);

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await useRemoteStore.getState().refreshActiveAgentChat();

    const state = useRemoteStore.getState();
    expect(state.chatBrowsingOlder).toBe(true);
    expect(state.chatEvents.map((event) => event.id)).toEqual([olderHistory.id, history.id]);
    expect(state.chatEvents.some((event) => event.id === approval.id)).toBe(false);
    expect(state.chatPage?.events.some((event) => event.id === approval.id)).toBe(false);
    expect(state.chatPage?.live_projections).toEqual([]);
    expect(state.chatPage?.presentation).toBe(presentation);
    expect(state.chatNextBefore).toBe("R1");
    expect(state.chatBrowsingOlder).toBe(true);
  });

  it("retires a resolved live approval on an unchanged empty archive", async () => {
    const emptyArchive = (overrides: Partial<RemoteAgentChatPage> = {}) => stoppedArchivePage({
      conversation_id: null, generation: null, source_epoch: null, archive_read_ready: false,
      revision: "archive1:archive_empty", progress: "archive_empty", events: [], next_before: null,
      ...overrides,
    });
    const approval: AgentChatEvent = {
      ...chatMessage("empty-archive-permission", "Bash", 1), provider: "claude", kind: "approval", role: null,
      status: "action_required", source: "claude_permission_hook",
      metadata: { chat_live_projection: true, approval_source: "claude_permission_hook" },
    };
    const initial = emptyArchive({ live_projections: [approval] });
    const resolved = emptyArchive({ live_removed_ids: [approval.id] });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: applyChatPage([], initial, "recent"), chatPage: initial, chatPresentationPage: initial,
      chatBrowsingOlder: false });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(resolved);

    await useRemoteStore.getState().refreshActiveAgentChat();

    const state = useRemoteStore.getState();
    expect(state.chatEvents.some((event) => event.id === approval.id)).toBe(false);
    expect(state.chatPage?.removed_ids).toEqual([]);
    expect(state.chatPage?.live_removed_ids).toEqual([approval.id]);
  });

  it("clears withdrawn live Claude choices from a loaded approval while Remote is pinned to Older", async () => {
    const generation = "a".repeat(64);
    const revision = `archive1:${generation}:${"c".repeat(64)}`;
    const history = chatMessage("choice-history", "Archived answer", 20);
    history.metadata.chat_archive_positioned = true;
    const olderHistory = { ...chatMessage("choice-older-history", "Earlier archived answer", 10),
      metadata: { chat_archive_positioned: true } };
    const approval: AgentChatEvent = {
      ...chatMessage("permission-choice", "Bash", 30), provider: "claude", kind: "approval", role: null,
      status: "action_required", source: "claude_permission_hook",
      metadata: {
        chat_live_projection: true,
        approval_source: "claude_permission_hook",
        claude_approval_choices: [{ value: "1", label: "Yes" }, { value: "2", label: "No" }],
      },
    };
    const presentation = { version: 1 as const, payload: committedChatFixture().presentation };
    const archiveFields = { generation, archive_read_ready: true, progress: "ready" as const };
    const initial = stoppedArchivePage({ ...archiveFields, revision, events: [history], live_projections: [approval],
      next_before: "R-choice", presentation });
    const older = stoppedArchivePage({ ...archiveFields, revision, older_page: true, events: [olderHistory],
      live_projections: [approval], next_before: "R-choice-older", presentation });
    const refreshedApproval: AgentChatEvent = {
      ...approval,
      metadata: { chat_live_projection: true, approval_source: "claude_permission_hook" },
    };
    const refreshed = stoppedArchivePage({ ...archiveFields, revision, unchanged: true, events: [],
      live_projections: [refreshedApproval], next_before: "R-choice-older", presentation: undefined });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: applyChatPage([], initial, "recent"), chatPage: initial, chatPresentationPage: initial, chatBrowsingOlder: false,
      chatNextBefore: initial.next_before, chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(older).mockResolvedValueOnce(refreshed);

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await useRemoteStore.getState().refreshActiveAgentChat();

    const state = useRemoteStore.getState();
    const currentApproval = state.chatEvents.find((event) => event.id === approval.id);
    expect(state.chatBrowsingOlder).toBe(true);
    expect(currentApproval?.metadata.chat_live_projection).toBe(true);
    expect(currentApproval?.metadata.claude_approval_choices).toBeUndefined();
    expect(state.chatPage?.events.every((event) => event.metadata.chat_live_projection !== true)).toBe(true);
  });

  it.each(["recent", "older"] as const)("loads bridged step detail with the current %s page revision and no hints", async (window) => {
    const { initial, older } = canonicalOlderIdentityFixture("agent-1");
    const current = window === "recent" ? initial : older;
    const detail = { ...committedChatFixture().detail, revision: current.revision };
    const payload = { ...(current.presentation!.payload as ReturnType<typeof committedChatFixture>["presentation"]),
      turns: [], items: [], state_event_refs: [], legacy_turns: [], detail };
    const response = { ...current, events: [], next_before: null, presentation: { version: 1, payload } };
    const ordinary = { ...response, revision: "ordinary-detail", presentation: { version: 1,
      payload: { ...payload, preview_bridge: undefined, detail: { ...detail, revision: "ordinary-detail" } } } };
    useRemoteStore.setState({ activeAgentId: current.session_id, chatPage: current, chatPresentationPage: current,
      chatEvents: [...older.events, ...initial.events] });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_session, _cursor, revision) =>
      revision === current.revision ? response : ordinary);
    await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read")).resolves.toEqual(detail);
    expect(remoteClient.loadAgentChatPage).toHaveBeenLastCalledWith(current.session_id, undefined, current.revision, "step:read");
    const calls = vi.mocked(remoteClient.loadAgentChatPage).mock.calls;
    const request = calls[calls.length - 1];
    expect(request[5]).toBeUndefined();
    expect(request[7]).toBeUndefined();
    expect(useRemoteStore.getState().chatPage).toBe(current);
  });

  it("admits the bridge atomically through the remote transport and rejects preview detail authority", async () => {
    const { legacy, provisional, canonical, closed } = previewIdentityFixture("agent-1");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: legacy.events, chatPage: legacy, chatPresentationPage: legacy, chatNextBefore: null, chatHasOlder: false });
    for (const page of [provisional, canonical, closed]) {
      vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(page);
      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(useRemoteStore.getState().chatError).toBe("");
      expect(useRemoteStore.getState().chatPage?.revision).toBe(page.revision);
      expect(useRemoteStore.getState().chatEvents.slice(0, legacy.events.length).map(chatEventDisplayKey)).toEqual(legacy.events.map((event) => event.id));
      if (page === provisional) {
        const calls = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.length;
        await expect(useRemoteStore.getState().loadActiveAgentChatDetail("invalid")).rejects.toThrow(/no detail authority/);
        await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("invalid")).rejects.toThrow(/no detail authority/);
        await useRemoteStore.getState().loadOlderActiveAgentChat();
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(calls);
      }
    }
    expect(useRemoteStore.getState().chatEvents).toHaveLength(closed.events.length);
  });

  it("holds the bound remote window through both indexing replies, then atomically replaces or retracts it", async () => {
    vi.useFakeTimers();
    const { legacy, provisional, pending, replacement, loss } = previewGenerationRolloverFixture("agent-1");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: legacy.events, chatPage: legacy, chatPresentationPage: legacy, chatNextBefore: null, chatHasOlder: false });
    const loadPage = vi.mocked(remoteClient.loadAgentChatPage);
    loadPage.mockResolvedValueOnce(provisional);
    await useRemoteStore.getState().refreshActiveAgentChat();
    const admitted = useRemoteStore.getState();
    const displayKeys = admitted.chatEvents.map(chatEventDisplayKey);
    expect(admitted.chatPage).toEqual(provisional);
    expect(admitted.chatPresentationPage).toBe(provisional);
    expect(displayKeys).toEqual(legacy.events.map((event) => event.id));

    const publications: Array<ReturnType<typeof useRemoteStore.getState>> = [];
    let previous = admitted;
    const unsubscribe = useRemoteStore.subscribe((state) => {
      if (state.chatPage !== previous.chatPage || state.chatPresentationPage !== previous.chatPresentationPage
        || state.chatEvents !== previous.chatEvents) publications.push(state);
      previous = state;
    });
    try {
      for (const page of pending) {
        loadPage.mockResolvedValueOnce(page);
        await useRemoteStore.getState().refreshActiveAgentChat();
        const held = useRemoteStore.getState();
        expect(held.chatPage).toBe(admitted.chatPage);
        expect(held.chatPresentationPage).toBe(admitted.chatPresentationPage);
        expect(held.chatEvents).toBe(admitted.chatEvents);
        expect(held.chatError).toBe("");
        const calls = loadPage.mock.calls;
        expect(calls[calls.length - 1]?.slice(0, 3)).toEqual(["agent-1", undefined, provisional.revision]);
        expect(publications).toHaveLength(0);
      }

      loadPage.mockResolvedValueOnce(replacement);
      await useRemoteStore.getState().refreshActiveAgentChat();
      const replaced = useRemoteStore.getState();
      expect(replaced.chatPage).toEqual(replacement);
      expect(replaced.chatPresentationPage).toBe(replacement);
      expect(replaced.chatEvents.map((event) => event.id)).toEqual(replacement.events.map((event) => event.id));
      expect(replaced.chatEvents.map(chatEventDisplayKey)).toEqual(displayKeys);
      expect(replaced.chatError).toBe("");
      expect(publications).toHaveLength(1);
      expect(publications[0].chatPage).toBe(replaced.chatPage);
      expect(publications[0].chatPresentationPage).toBe(replaced.chatPresentationPage);
      expect(publications[0].chatEvents).toBe(replaced.chatEvents);

      loadPage.mockResolvedValueOnce(loss);
      await useRemoteStore.getState().refreshActiveAgentChat();
      const retracted = useRemoteStore.getState();
      expect(retracted.chatPage).toEqual(loss);
      expect(retracted.chatPresentationPage).toBe(loss);
      expect(retracted.chatPresentationPage?.presentation).toBeUndefined();
      expect(retracted.chatPage?.recent_admission).toBeNull();
      expect(retracted.chatEvents.map((event) => event.id)).toEqual(loss.events.map((event) => event.id));
      expect(retracted.chatEvents.map(chatEventDisplayKey)).not.toEqual(displayKeys);
      expect(retracted.chatError).toBe("");
      expect(publications).toHaveLength(2);
      expect(publications[1].chatPage).toBe(retracted.chatPage);
      expect(publications[1].chatPresentationPage).toBe(retracted.chatPresentationPage);
      expect(publications[1].chatEvents).toBe(retracted.chatEvents);
      expect(loadPage).toHaveBeenCalledTimes(5);
    } finally {
      unsubscribe();
    }
  });

  it("keeps the desktop connected when a successful older page cannot establish source scope", async () => {
    const recent = chatMessage("recent", "Recent reply stays visible", 33);
    const initial = { ...chatPageFields, events: [recent], next_before: "older-cursor" };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: initial, chatNextBefore: "older-cursor", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce({
      ...chatPageFields, conversation_id: null, progress: "provisional", reset: false,
      events: Array.from({ length: 32 }, (_, i) => chatMessage(`older-${i}`, `Older ${i}`, i)),
      next_before: "next-cursor",
    });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState()).toMatchObject({ status: "ready", chatEvents: [recent],
      chatPage: initial, chatNextBefore: "older-cursor", chatHasOlder: true, chatLoadingOlder: false,
      chatError: "Chat history could not be updated. Retry." });
  });

  it("refreshes an admitted nonempty remote preview within the original opening burst", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const latestBody = "Independently planned latest remote assistant response.";
    const earlier = [chatMessage("earlier-one", "Earlier public message one", 1),
      chatMessage("earlier-two", "Earlier public message two", 2)];
    const preview: RemoteAgentChatPage = { ...chatPageFields, conversation_id: null, generation: null,
      source_epoch: null, recent_admission: "opening-preview", revision: "opening-revision", progress: "provisional",
      events: earlier, next_before: null };
    const enriched: RemoteAgentChatPage = { ...preview, recent_admission: "enriched-preview", revision: "enriched-revision",
      events: [...earlier, chatMessage("latest-remote", latestBody, 3)] };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{ session_id: "agent-1", session_name: "Coder", agent_class: "Coder",
      provider: "codex", workspace: "<absolute-workspace-path>", status: "Off", latest_text: null }]);
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(preview).mockResolvedValue(enriched);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["earlier-one", "earlier-two"]);
      expect(useRemoteStore.getState().chatPage?.recent_admission).toBe("opening-preview");
      expect(useRemoteStore.getState().chatError).toBe("");
      await useRemoteStore.getState().loadOlderActiveAgentChat();
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(99);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1].slice(0, 3))
        .toEqual(["agent-1", undefined, "opening-revision"]);
      const events = useRemoteStore.getState().chatEvents;
      expect(events[events.length - 1]?.text).toBe(latestBody);
      expect(useRemoteStore.getState().chatPage?.recent_admission).toBe("enriched-preview");
      expect(useRemoteStore.getState().chatError).toBe("");
    } finally { visibility.mockRestore(); }
  });

  it.each([false, true])("expires nonempty remote preview retries at the original boundary, changing admission: %s", async (changingAdmission) => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{ session_id: "agent-1", session_name: "Coder", agent_class: "Coder",
      provider: "codex", workspace: "<absolute-workspace-path>", status: "Off", latest_text: null }]);
    const preview: RemoteAgentChatPage = { ...chatPageFields, conversation_id: null, generation: null,
      source_epoch: null, recent_admission: "preview", progress: "provisional",
      events: [chatMessage("one", "Earlier one", 1), chatMessage("two", "Earlier two", 2)], next_before: null };
    let refreshed = 0;
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(preview).mockImplementation(async () => {
      refreshed++;
      return changingAdmission ? { ...preview, revision: `revision-${refreshed}`, recent_admission: `preview-${refreshed}` }
        : { ...preview, unchanged: true, events: [] };
    });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    try {
      await useRemoteStore.getState().load(); await useRemoteStore.getState().openAgent("agent-1");
      await vi.advanceTimersByTimeAsync(1_000);
      const count = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.length;
      expect(count).toBeGreaterThan(1);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["one", "two"]);
      await vi.advanceTimersByTimeAsync(2_999);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(count);
      await vi.advanceTimersByTimeAsync(1);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(count + 1);
    } finally { visibility.mockRestore(); }
  });

  it.each(["invalid", "foreign"])("does not use a rejected %s remote preview as current burst authority", async (kind) => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{ session_id: "agent-1", session_name: "Coder", agent_class: "Coder",
      provider: "codex", workspace: "<absolute-workspace-path>", status: "Off", latest_text: null }]);
    const canonical: RemoteAgentChatPage = { ...chatPageFields, events: [chatMessage("canonical", "Current body", 1)], next_before: null };
    const rejected: RemoteAgentChatPage = kind === "invalid" ? { ...canonical, recent_admission: "invalid" }
      : { ...canonical, session_id: "foreign", conversation_id: null, generation: null, source_epoch: null,
        recent_admission: "foreign", progress: "provisional", events: [{ ...chatMessage("foreign", "Foreign body", 1), session_id: "foreign" }] };
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(canonical).mockResolvedValue(rejected);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    try {
      await useRemoteStore.getState().load(); await useRemoteStore.getState().openAgent("agent-1");
      const admittedEvents = useRemoteStore.getState().chatEvents;
      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(useRemoteStore.getState().chatPage).toEqual(canonical);
      expect(useRemoteStore.getState().chatEvents).toBe(admittedEvents);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    } finally { visibility.mockRestore(); }
  });

  it("keeps a hidden remote preview on its original budget when visibility resumes", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{ session_id: "agent-1", session_name: "Coder", agent_class: "Coder",
      provider: "codex", workspace: "<absolute-workspace-path>", status: "Off", latest_text: null }]);
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...chatPageFields, conversation_id: null,
      generation: null, source_epoch: null, recent_admission: "preview", progress: "provisional",
      events: [chatMessage("preview", "Earlier body", 1)], next_before: null });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    try {
      await useRemoteStore.getState().load(); await useRemoteStore.getState().openAgent("agent-1");
      visibility.mockReturnValue("hidden"); document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(1_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      visibility.mockReturnValue("visible"); document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(100);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    } finally { visibility.mockRestore(); }
  });

  it("refreshes canonical DB rows across an Older window without fictitious source ACKs", async () => {
    const dbRow = (index: number, text: string): AgentChatEvent => ({
      ...chatMessage(`agent-1:${index.toString(16).padStart(16, "0")}:opencode_db:part-${index}`, text, index),
      provider: "opencode", source: "opencode_db", turn_id: `message-${index}`,
      metadata: { provider_log: true, chat_display_key: `agent-1:${index.toString(16).padStart(16, "0")}:opencode_db:part-${index}`,
        chat_recent_native_key: String(index).repeat(64), chat_recent_native_version: "a".repeat(64) },
    });
    const olderRow = dbRow(1, "older DB body"); const recentRow = dbRow(2, "original DB body");
    const refreshed = { ...recentRow, text: "source-refreshed DB body",
      metadata: { ...recentRow.metadata, chat_recent_native_version: "b".repeat(64) } };
    const initial = { ...chatPageFields, revision: "db-r1", events: [recentRow], next_before: "db-before" };
    const older = { ...initial, revision: "db-older-r1", events: [olderRow], next_before: null, older_page: true };
    const changed = { ...initial, revision: "db-r2", events: [refreshed] };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatPage: initial, chatEvents: [recentRow], chatHasOlder: true, chatNextBefore: "db-before" });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_session, before, revision, _detail, _signal, revalidateIds) => {
      expect(revalidateIds).toBeUndefined();
      if (before) { expect(before).toBe("db-before"); return older; }
      expect(revision).toBe(initial.revision); return changed;
    });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().chatEvents).toEqual([olderRow, recentRow]);
    expect(useRemoteStore.getState().chatBrowsingOlder).toBe(true);
    expect(useRemoteStore.getState().chatPage?.revision).toBe(initial.revision);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents).toEqual([olderRow, refreshed]);
    expect(useRemoteStore.getState().chatPage?.revision).toBe("db-r2");
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().chatBrowsingOlder).toBe(true);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it("replaces a preview with the actual canonical reset cohort", async () => {
    const canonical = { ...actualProducerPage("loaded-long-pair-H0-recent-full"), reset: true };
    const previous = { ...chatPageFields, session_id: canonical.session_id, conversation_id: null, generation: null,
      recent_admission: "owner", progress: "provisional", events: [{ ...chatMessage("preview", "Preview", 1), session_id: canonical.session_id }], next_before: null };
    useRemoteStore.setState({ status: "ready", activeAgentId: canonical.session_id, activeAgentViewMode: "chat",
      chatPage: previous, chatEvents: previous.events, chatHasOlder: false, chatNextBefore: null });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(canonical);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(canonical.events.map((event) => event.id));
    expect(useRemoteStore.getState().chatPage).toEqual(canonical);
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
  });

  it.each(["next-owner", null] as const)("clears retired preview rows on empty %s", async (recent_admission) => {
    const previous = { ...chatPageFields, conversation_id: null, generation: null,
      recent_admission: "first-owner", progress: "provisional", events: [chatMessage("preview", "Preview", 1)], next_before: null };
    const next = { ...previous, recent_admission, events: [], reset: true, progress: "no_recent", revision: "retired" };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatPage: previous, chatEvents: previous.events, chatHasOlder: false, chatNextBefore: null });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(next);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents).toEqual([]);
    expect(useRemoteStore.getState().chatPage).toEqual(next);
    expect(useRemoteStore.getState().chatError).toBe("");
  });

  it("holds the provisional renderer when an ordinary read can only prove the same bridge lifetime", async () => {
    const { provisional, canonical } = previewIdentityFixture("agent-1");
    const bridge = chatPresentationV1(provisional)!.preview_bridge!;
    const waiting: RemoteAgentChatPage = {
      ...provisional,
      recent_admission: null,
      revision: "same-source-indexing",
      progress: "indexing",
      events: [],
      aliases: [],
      removed_ids: [],
      reset: false,
      unchanged: false,
      presentation: { version: 1, payload: {
        turns: [], items: [], state_event_refs: [], legacy_turns: [], detail: null, preview_bridge: bridge,
      } },
    };
    const loadPage = vi.mocked(remoteClient.loadAgentChatPage);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: provisional.events, chatPage: provisional, chatPresentationPage: provisional });

    loadPage.mockResolvedValueOnce(waiting);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const held = useRemoteStore.getState();
    expect(held.chatPage).toBe(provisional);
    expect(held.chatPresentationPage).toBe(provisional);
    expect(held.chatEvents).toBe(provisional.events);
    expect(held.chatError).toBe("");

    loadPage.mockResolvedValueOnce(canonical);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(loadPage.mock.calls[1]?.[2]).toBe(provisional.revision);
    expect(useRemoteStore.getState().chatPresentationPage).toBe(canonical);
  });

  it("retries a read-backpressure response without an alert or a change to the visible Chat", async () => {
    vi.useFakeTimers();
    const { provisional, canonical } = previewIdentityFixture("agent-1");
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Idle", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    const loadPage = vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(provisional)
      .mockRejectedValueOnce(new RemoteRequestError("temporary", 503, "agent_chat_read_retryable"))
      .mockResolvedValue(canonical);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    await useRemoteStore.getState().load();
    await useRemoteStore.getState().openAgent("agent-1");
    const opened = useRemoteStore.getState();
    const alerts: string[] = [];
    const unsubscribe = useRemoteStore.subscribe((state) => { if (state.chatError) alerts.push(state.chatError); });
    try {
      await vi.advanceTimersByTimeAsync(100);
      const waiting = useRemoteStore.getState();
      expect(loadPage).toHaveBeenCalledTimes(2);
      expect(waiting.chatEvents).toBe(opened.chatEvents);
      expect(waiting.chatPage).toBe(opened.chatPage);
      expect(waiting.chatPresentationPage).toBe(opened.chatPresentationPage);
      expect(waiting.chatError).toBe("");
      expect(waiting.status).toBe("ready");

      await vi.advanceTimersByTimeAsync(100);
      expect(loadPage).toHaveBeenCalledTimes(3);
      expect(useRemoteStore.getState().chatPresentationPage).toBe(canonical);
      expect(alerts).toEqual([]);
    } finally {
      unsubscribe();
    }
  });

  it("automatically recovers a selected Off agent after a retryable snapshot failure", async () => {
    vi.useFakeTimers();
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockRejectedValueOnce(new RemoteRequestError("temporary", 503, "agent_chat_read_retryable"))
      .mockResolvedValue({ ...chatPageFields, events: [chatMessage("latest", "Readable latest", 1)], next_before: null });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    await useRemoteStore.getState().load();
    await useRemoteStore.getState().openAgent("agent-1");
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    await vi.advanceTimersByTimeAsync(100);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(useRemoteStore.getState().chatEvents[0]?.text).toBe("Readable latest");
    expect(useRemoteStore.getState().agents[0]?.status).toBe("Off");
  });

  it("backs off stable unchanged Chat without dropping control progress or replacing rows", async () => {
    vi.useFakeTimers();
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, progress: "indexing", events: [chatMessage("latest", "Latest", 1)], next_before: "retained-cursor" })
      .mockResolvedValue({ ...chatPageFields, unchanged: true, events: [], next_before: null,
        bytes_read: 1234, records_decoded: 7 });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    await useRemoteStore.getState().load();
    await useRemoteStore.getState().openAgent("agent-1");
    const rows = useRemoteStore.getState().chatEvents;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(6);
    expect(useRemoteStore.getState().chatPage?.progress).toBe("ready");
    expect(useRemoteStore.getState().chatEvents).toBe(rows);
    expect(useRemoteStore.getState().chatPage).toMatchObject({ bytes_read: 1234, records_decoded: 7, next_before: "retained-cursor" });
    expect(useRemoteStore.getState().chatHasOlder).toBe(true);
    expect(useRemoteStore.getState().chatNextBefore).toBe("retained-cursor");
  });

  it("discards hidden roster hints and resumes only one visible Chat read", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const handlers: StatusStreamHandlers[] = [];
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (handler) => {
      handlers.push(handler); return { close: vi.fn() } as unknown as WebSocket;
    });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...chatPageFields,
      events: [chatMessage("latest", "Latest", 1)], next_before: null });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      handlers[0]!.onAgents([{ ...agent, latest_text: "A real hint" }]);
      await vi.advanceTimersByTimeAsync(30_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    } finally { visibility.mockRestore(); }
  });

  it("reuses the opaque revision when refreshing a scoped empty Chat window", async () => {
    const empty = { ...chatPageFields, events: [], next_before: null };
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(empty)
      .mockResolvedValueOnce({ ...empty, unchanged: true });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [], chatPage: null, chatNextBefore: null, chatHasOlder: false, chatBrowsingOlder: false });

    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().chatPage?.revision).toBe(empty.revision);
    await useRemoteStore.getState().refreshActiveAgentChat();

    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.[2]).toBe(empty.revision);
    expect(useRemoteStore.getState().chatEvents).toEqual([]);
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().status).toBe("ready");
  });

  it.each([false, true])("resumes one older demand after an unchanged Off-agent reconnect (response during pause: %s)", async (delayed) => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    const agents = [{ session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null }];
    vi.mocked(remoteClient.listAgents).mockResolvedValue(agents);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: vi.fn() } as unknown as WebSocket;
    });
    const recent = chatMessage("recent", "Recent", 2);
    const intermediate = { ...chatPageFields, events: [], next_before: "cursor", progress: "indexing" as const };
    const response = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [recent], next_before: "cursor" })
      .mockReturnValueOnce(delayed ? response.promise : Promise.resolve(intermediate))
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "cursor", unchanged: true })
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("older", "Older", 1)], next_before: null });
    await useRemoteStore.getState().load();
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    await useRemoteStore.getState().openAgent("agent-1");
    handlers[0].onAgents(agents);
    let settled = false;
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat().then(() => { settled = true; });
    await Promise.resolve();
    handlers[0].onClose?.();
    useRemoteStore.setState({ status: "unreachable" });
    if (delayed) response.resolve(intermediate);
    await Promise.resolve();
    await Promise.resolve();
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
    expect(settled).toBe(false);
    await vi.advanceTimersByTimeAsync(250);
    expect(handlers).toHaveLength(2);
    handlers[1].onAgents(agents);
    await vi.advanceTimersByTimeAsync(499);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[2].slice(0, 3)).toEqual(["agent-1", undefined, "revision"]);
    expect(settled).toBe(false);
    await vi.advanceTimersByTimeAsync(750);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[3].slice(0, 2)).toEqual(["agent-1", "cursor"]);
    await pending;
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
  });

  it("coalesces remote refreshes and preserves manual retry after an older continuation error", async () => {
    vi.useFakeTimers();
    const recent = chatMessage("recent", "Recent", 2);
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "cursor", progress: "indexing" })
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "cursor", unchanged: true })
      .mockRejectedValueOnce(new Error("older failed"))
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("older", "Older", 1)], next_before: null });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" },
      chatNextBefore: "cursor", chatHasOlder: true });
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat();
    await Promise.resolve();
    const refresh = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const coalesced = useRemoteStore.getState().loadOlderActiveAgentChat();
    await vi.advanceTimersByTimeAsync(749);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1].slice(0, 3)).toEqual(["agent-1", undefined, "revision"]);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
    await vi.advanceTimersByTimeAsync(750);
    await Promise.all([pending, coalesced, refresh]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().chatError).not.toBe("");
    expect(useRemoteStore.getState().chatNextBefore).toBe("cursor");
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[3].slice(0, 2)).toEqual(["agent-1", "cursor"]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
  });

  it.each(["close", "terminal", "latest"] as const)("settles an older demand on %s and ignores its late response", async (action) => {
    vi.useFakeTimers();
    const old = deferred<RemoteAgentChatPage>();
    const recent = chatMessage("recent", "Recent", 2);
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(old.promise)
      .mockResolvedValue({ ...chatPageFields, events: [chatMessage("fresh", "Fresh", 3)], next_before: null });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" },
      chatNextBefore: "cursor", chatHasOlder: true });
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat();
    const signal = vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][4];
    if (action === "close") useRemoteStore.getState().closeAgent({ syncHistory: false });
    else if (action === "terminal") await useRemoteStore.getState().setActiveAgentViewMode("terminal");
    else useRemoteStore.getState().jumpToLatestActiveAgentChat();
    await pending;
    expect(signal?.aborted).toBe(true);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    old.resolve({ ...chatPageFields, events: [chatMessage("retired", "Retired", 1)], next_before: null });
    await vi.advanceTimersByTimeAsync(0);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().chatEvents.some((event) => event.id === "retired")).toBe(false);
    if (action === "latest") {
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["fresh"]);
    } else expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
  });

  it.each(["conversation_id", "generation"] as const)("clears the older window and reads the new scope after a %s change", async (field) => {
    const recent = chatMessage("recent", "Recent", 2);
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, [field]: "foreign",
        events: [chatMessage("foreign", "Foreign older row", 1)], next_before: "foreign-cursor" })
      .mockResolvedValueOnce({ ...chatPageFields, [field]: "foreign", reset: true,
        events: [chatMessage("fresh", "Fresh scope row", 3)], next_before: "fresh-cursor" });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" },
      chatNextBefore: "cursor", chatHasOlder: true });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await vi.waitFor(() => expect(useRemoteStore.getState().chatPage?.[field]).toBe("foreign"));
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.slice(0, 2)).toEqual(["agent-1", "cursor"]);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.slice(0, 2)).toEqual(["agent-1", undefined]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["fresh"]);
    expect(useRemoteStore.getState()).toMatchObject({
      chatBrowsingOlder: false, chatHasOlder: true, chatNextBefore: "fresh-cursor", chatLoadingOlder: false,
    });
  });

  it("retains the older window when an absent source epoch becomes known", async () => {
    const recent = chatMessage("recent", "Recent", 2);
    const incompleteTransition = { ...chatPageFields, source_epoch: "known-epoch", reset: true,
      events: [chatMessage("foreign", "Unproven new-scope row", 1)], next_before: "foreign-cursor" };
    const previous = { ...chatPageFields, events: [recent], next_before: "cursor" };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: previous, chatNextBefore: "cursor", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(incompleteTransition);

    await useRemoteStore.getState().loadOlderActiveAgentChat();

    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(useRemoteStore.getState()).toMatchObject({
      chatEvents: [recent], chatPage: previous, chatNextBefore: "cursor", chatHasOlder: true,
      chatError: "Chat history could not be updated. Retry.",
    });
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
  });

  it("pauses a pending older demand while hidden and resumes the same cursor", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const recent = chatMessage("recent", "Recent", 2);
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "cursor", progress: "indexing" })
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "cursor", unchanged: true })
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("older", "Older", 1)], next_before: null });
    await useRemoteStore.getState().load();
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" },
      chatNextBefore: "cursor", chatHasOlder: true });
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat();
    await Promise.resolve();
    visibility.mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(2_250);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
    visibility.mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(750);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1].slice(0, 3)).toEqual(["agent-1", undefined, "revision"]);
    await pending;
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[2].slice(0, 2)).toEqual(["agent-1", "cursor"]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
    visibility.mockRestore();
  });

  it("keeps one remote older demand pending across an empty indexing response", async () => {
    vi.useFakeTimers();
    const recent = chatMessage("recent", "Recent message", 20);
    const older = chatMessage("older", "Older message", 10);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "original-cursor" },
      chatNextBefore: "original-cursor", chatHasOlder: true, chatLoadingOlder: false });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "original-cursor", progress: "indexing" })
      .mockResolvedValueOnce({ ...chatPageFields, events: [], next_before: "original-cursor", unchanged: true })
      .mockResolvedValueOnce({ ...chatPageFields, events: [older], next_before: null });
    let settled = false;
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat().then(() => { settled = true; });
    await Promise.resolve();
    await Promise.resolve();
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
    expect(settled).toBe(false);
    expect(useRemoteStore.getState().chatEvents).toEqual([recent]);
    expect(useRemoteStore.getState().chatNextBefore).toBe("original-cursor");
    const coalesced = useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(750);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.slice(0, 3)).toEqual(["agent-1", undefined, "revision"]);
    expect(settled).toBe(false);
    expect(useRemoteStore.getState().chatNextBefore).toBe("original-cursor");
    await vi.advanceTimersByTimeAsync(750);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[2]?.slice(0, 2)).toEqual(["agent-1", "original-cursor"]);
    await Promise.all([pending, coalesced]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().status).toBe("ready");
  });

  it.each([80, 81])("enriches loaded remote headers between pending older reads without overlap (%i headers)", async (size) => {
    vi.useFakeTimers();
    const headers = Array.from({ length: size }, (_, index) => chatMessage(`header-${index}`, `Header ${index}`, index + 2));
    const target = { ...headers[size - 1], text: "Readable prefix", metadata: { chat_body_binding: "body", chat_body_pending: true } };
    headers[size - 1] = target;
    const ready = { ...target, text: "Readable prefix and completed body", metadata: {
      chat_body_binding: "body", chat_body_pending: false, chat_detail_ref: "verified-detail",
    } };
    const firstRecent = deferred<RemoteAgentChatPage>();
    let olderReads = 0; let recentReads = 0; let active = 0; let maxActive = 0;
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_id, before, revision) => {
      active += 1; maxActive = Math.max(maxActive, active);
      try {
        if (before !== undefined) {
          expect(before).toBe("original-cursor");
          olderReads += 1;
          return olderReads <= 2 ? { ...chatPageFields, events: [], next_before: before, progress: "indexing" }
            : { ...chatPageFields, events: [chatMessage("older", "Older body", 1)], next_before: null };
        }
        recentReads += 1;
        expect(revision).toBe(recentReads === 1 ? "r1" : "r2");
        return recentReads === 1 ? await firstRecent.promise : { ...chatPageFields, events: [ready], revision: "r3", next_before: "foreign-recent-cursor" };
      } finally { active -= 1; }
    });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: headers, chatPage: { ...chatPageFields, events: headers, revision: "r1", next_before: "original-cursor" },
      chatNextBefore: "original-cursor", chatHasOlder: true });
    let settled = false;
    const pending = useRemoteStore.getState().loadOlderActiveAgentChat().then(() => { settled = true; });
    await vi.advanceTimersByTimeAsync(749);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(settled).toBe(false);
    const bursts = Array.from({ length: 12 }, () => useRemoteStore.getState().refreshActiveAgentChat({ background: true }));
    const duplicate = useRemoteStore.getState().loadOlderActiveAgentChat();
    await vi.advanceTimersByTimeAsync(750);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    firstRecent.resolve({ ...chatPageFields, events: [ready, chatMessage("unseen", "Unseen new row", size + 2)],
      revision: "r2", next_before: "foreign-recent-cursor" });
    await Promise.all(bursts);
    expect(settled).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(headers.map((event) => event.id));
    expect(useRemoteStore.getState().chatEvents[size - 1]).toMatchObject(ready);
    expect(useRemoteStore.getState()).toMatchObject({ chatNextBefore: "original-cursor", chatLoadingOlder: true, chatHasOlder: true });
    await vi.advanceTimersByTimeAsync(0);
    expect(olderReads).toBe(2);
    await vi.advanceTimersByTimeAsync(750);
    expect(recentReads).toBe(2);
    expect(settled).toBe(false);
    await vi.advanceTimersByTimeAsync(750);
    await Promise.all([pending, duplicate]);
    expect(olderReads).toBe(3);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", ...headers.map((event) => event.id)]);
    expect(useRemoteStore.getState().chatEvents[size]).toMatchObject(ready);
    expect(useRemoteStore.getState()).toMatchObject({ chatNextBefore: null, chatLoadingOlder: false, chatHasOlder: false });
    expect(maxActive).toBe(1);
  });

  it("retains opened details when an aliased reset lacks qualified native scope", async () => {
    const headers = Array.from({ length: 80 }, (_, index) => chatMessage(`header-${index}`, `Header ${index}`, index + 2));
    const target = { ...headers[79], text: "Readable target prefix", metadata: {
      chat_body_binding: "target-body", chat_body_pending: false, chat_detail_ref: "target-detail",
    } };
    headers[79] = target;
    const older = { ...chatMessage("older", "Opened older body", 1), metadata: {
      chat_body_binding: "older-body", chat_body_pending: false, chat_detail_ref: "opened-older-detail",
    } };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: headers, chatPage: { ...chatPageFields, events: headers, revision: "r1", next_before: "first-cursor" },
      chatNextBefore: "first-cursor", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [older], next_before: "retained-cursor" })
      .mockResolvedValueOnce({ ...chatPageFields, reset: true, revision: "r2", next_before: "unseen-cursor",
        aliases: [{ observation_id: target.id, canonical_id: "canonical-target" }],
        events: [{ ...target, id: "canonical-target", text: "Short replacement", metadata: {
          chat_body_binding: "target-body", chat_body_pending: true,
        } }, chatMessage("unseen", "Unseen recent row", 83)] });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    const loaded = useRemoteStore.getState().chatEvents;
    expect(loaded).toHaveLength(81);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const state = useRemoteStore.getState();
    expect(state.chatEvents).toEqual(loaded);
    expect(state.chatEvents[0]).toEqual(loaded[0]);
    expect(state.chatEvents[80]).toMatchObject({ text: target.text, metadata: {
      chat_body_binding: "target-body", chat_body_pending: false, chat_detail_ref: "target-detail",
    } });
    expect(state).toMatchObject({
      chatBrowsingOlder: true, chatNextBefore: "retained-cursor", chatHasOlder: true,
      chatError: "Chat history could not be updated. Retry.",
    });
    expect(state.chatPage).toMatchObject({ revision: "r1" });
  });

  it.each(["conversation_id", "generation"] as const)("retires the remote older window on a real %s reset", async (identity) => {
    const recent = chatMessage("recent", "Recent", 2);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" }, chatNextBefore: "cursor", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("older", "Older", 1)], next_before: "retained-cursor" })
      .mockResolvedValueOnce({ ...chatPageFields, [identity]: "new-identity", reset: true, events: [chatMessage("new", "New window", 3)], next_before: "new-cursor" });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["new"]);
    expect(useRemoteStore.getState()).toMatchObject({ chatBrowsingOlder: false, chatNextBefore: "new-cursor" });
  });

  it("retires the remote window when a qualified source epoch changes", async () => {
    const sourceEvent = (epoch: string, observation: string, text: string, sequence: number) => {
      const sourceRef = "source:agent-1:" + epoch + ":00000000000000000001:" + observation + ":0";
      return {
        ...chatMessage(sourceRef, text, sequence),
        metadata: {
          chat_source_ref: sourceRef,
          chat_source_epoch: epoch,
          chat_source_admission: "admission-" + epoch,
        },
      };
    };
    const current = sourceEvent("epoch-a", "observation-a", "Old scope", 1);
    const fresh = sourceEvent("epoch-b", "observation-b", "New scope", 2);
    const previous = { ...chatPageFields, source_epoch: "epoch-a", events: [current], next_before: "old-cursor" };
    const changed = { ...chatPageFields, source_epoch: "epoch-b", reset: true, events: [fresh], next_before: "new-cursor" };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [current], chatPage: previous, chatNextBefore: "old-cursor", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(changed);

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });

    expect(useRemoteStore.getState()).toMatchObject({
      chatEvents: [fresh], chatPage: changed, chatNextBefore: "new-cursor",
      chatHasOlder: true, chatBrowsingOlder: false, chatError: "",
    });
  });

  beforeEach(() => {
    vi.mocked(remoteClient.loadSession).mockResolvedValue(session);
    vi.mocked(remoteClient.listAgents).mockResolvedValue([]);
    vi.mocked(remoteClient.listAutomations).mockResolvedValue([]);
    vi.mocked(remoteClient.loadWatchlists).mockResolvedValue({ watchlists: [], teams: [], prefs: null });
    vi.mocked(remoteClient.loadQueueItems).mockResolvedValue([]);
    vi.mocked(remoteClient.loadAgentChatPage).mockReset();
    vi.mocked(remoteClient.sendPrompt).mockReset();
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ events: [], ...chatPageFields, next_before: null });
    vi.mocked(remoteClient.openStatusStream).mockResolvedValue({ close: vi.fn() } as unknown as WebSocket);
    localStorage.clear();
    useRemoteStore.getState().disconnectStatusStream();
    useRemoteStore.getState().closeAgent({ syncHistory: false });
    useRemoteStore.setState({
      agents: [],
      automations: [],
      watchlists: [],
      teams: [],
      watchlistPrefs: DEFAULT_WATCHLIST_PREFS,
      activeWatchlistId: "all",
      activeRemoteTab: "watchlist",
      mobileCollapsedTeamIds: [],
      activeAgentId: null,
      activeAgentViewModesById: {},
      chatEvents: [],
      chatLoading: false,
      chatLoadingOlder: false,
      chatBrowsingOlder: false,
      chatHasOlder: false,
      chatNextBefore: null,
      chatPage: null,
      chatError: "",
      status: "loading",
    });
  });

  afterEach(() => {
    useRemoteStore.getState().disconnectStatusStream();
    vi.useRealTimers();
  });

  it("loads versioned step detail through the existing detail request and rejects mismatched revisions", async () => {
    const { page, presentation, detail } = committedChatFixture();
    useRemoteStore.setState({ activeAgentId: page.session_id, chatPage: page, chatEvents: page.events });
    const response = { ...page, events: [], presentation: { version: 1, payload: { ...presentation, detail } } };
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue(response);
    await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read")).resolves.toEqual(detail);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledWith(page.session_id, undefined, undefined, "step:read");
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...response, revision: "different-revision" });
    await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read")).rejects.toThrow("Conversation changed during detail read");
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...response,
      presentation: { version: 1, payload: { ...presentation, detail: { ...detail, revision: "stale-detail" } } } });
    await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read")).rejects.toThrow("Conversation changed during detail read");
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...response, presentation: { version: 2, payload: { detail } } });
    await expect(useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read")).rejects.toThrow("Conversation changed during detail read");
    warning.mockRestore();
  });

  it.each(["revision", "conversation_id", "generation", "source_epoch", "archive_read_ready"] as const)(
    "rejects remote step detail after the selected %s changes", async (field) => {
      const { page, presentation, detail } = committedChatFixture();
      useRemoteStore.setState({ activeAgentId: page.session_id, chatPage: page, chatEvents: page.events });
      const read = deferred<RemoteAgentChatPage>();
      vi.mocked(remoteClient.loadAgentChatPage).mockReturnValue(read.promise);
      const pending = useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read");
      useRemoteStore.setState({ chatPage: { ...page, [field]: field === "archive_read_ready" ? true : "changed" } });
      read.resolve({ ...page, presentation: { version: 1, payload: { ...presentation, detail } } });
      await expect(pending).rejects.toThrow("Conversation changed during detail read");
    },
  );

  it("serializes legacy and step details with recent and older physical reads", async () => {
    vi.useFakeTimers();
    const fixture = committedChatFixture();
    const page = { ...fixture.page, source_epoch: null, next_before: "before" };
    const legacy = deferred<RemoteAgentChatPage>();
    const step = deferred<RemoteAgentChatPage>();
    const recent = deferred<RemoteAgentChatPage>();
    const older = deferred<RemoteAgentChatPage>();
    useRemoteStore.setState({ status: "loading", activeAgentId: page.session_id, activeAgentViewMode: "chat",
      chatPage: page, chatEvents: page.events, chatNextBefore: "before", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(legacy.promise).mockReturnValueOnce(step.promise)
      .mockReturnValueOnce(recent.promise).mockReturnValueOnce(older.promise);
    const legacyRead = useRemoteStore.getState().loadActiveAgentChatDetail("legacy-ref");
    const stepRead = useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read");
    const recentRead = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const olderRead = useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    const body = { event_id: "answer", text: "Full answer", next: null, complete: true };
    legacy.resolve({ ...page, detail: body });
    await expect(legacyRead).resolves.toEqual(body);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1][3]).toBe("step:read");
    step.resolve({ ...page, presentation: { version: 1, payload: { ...fixture.presentation, detail: fixture.detail } } });
    await expect(stepRead).resolves.toEqual(fixture.detail);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
    recent.resolve({ ...page, events: [], unchanged: true });
    await recentRead;
    await vi.waitFor(() => expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(4));
    older.resolve({ ...page, events: [], next_before: null });
    await olderRead;
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[3][1]).toBe("before");
  });

  it("retires a queued step detail without dispatch after its conversation closes", async () => {
    const { page } = committedChatFixture();
    useRemoteStore.setState({ activeAgentId: page.session_id, chatPage: page, chatEvents: page.events });
    const read = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValue(read.promise);
    const legacy = useRemoteStore.getState().loadActiveAgentChatDetail("legacy-ref");
    const queued = useRemoteStore.getState().loadActiveAgentChatStepDetail("step:read");
    useRemoteStore.getState().closeAgent({ syncHistory: false });
    read.resolve({ ...page, detail: { event_id: "answer", text: "Retired answer", next: null, complete: true } });
    await expect(legacy).rejects.toThrow("Conversation changed during detail read");
    await expect(queued).rejects.toThrow("Conversation changed during detail read");
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
  });

  it("updates pinned and older presentation envelopes without moving the recent reader revision", async () => {
    vi.useFakeTimers();
    const fixture = committedChatFixture();
    const page = { ...fixture.page, source_epoch: null, next_before: "before" };
    const olderEvent = { ...page.events[0], id: "older", sequence: -1 };
    const older = { ...page, revision: "older-revision", events: [olderEvent], next_before: "older-before",
      presentation: { version: 1, payload: { ...fixture.presentation, items: [] } } };
    useRemoteStore.setState({ status: "loading", activeAgentId: page.session_id, activeAgentViewMode: "chat",
      chatPage: page, chatEvents: page.events, chatNextBefore: "before", chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(older);
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().chatPage).toMatchObject({ revision: page.revision, presentation: older.presentation, events: older.events });
    expect(useRemoteStore.getState().chatPresentationPage).toBe(older);
    const loadedIds = useRemoteStore.getState().chatEvents.map((event) => event.id);
    const incoming = { ...page, revision: "fresh-revision", presentation: undefined,
      events: [page.events[0], { ...page.events[0], id: "unseen" }], next_before: "fresh-head" };
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(incoming);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(loadedIds);
    expect(useRemoteStore.getState().chatPage?.presentation).toBeUndefined();
    expect(useRemoteStore.getState().chatPage?.events).toBe(incoming.events);
    expect(useRemoteStore.getState().chatPresentationPage).toBe(incoming);
    expect(useRemoteStore.getState().chatNextBefore).toBe("older-before");
  });

  it("bootstraps stopped owned archive rows, Older and lazy bodies without native renewal", async () => {
    vi.useFakeTimers();
    const memberA = "source:agent-1:retired-epoch:00000000000000000001:assistant-a:0";
    const memberB = "source:agent-1:retired-epoch:00000000000000000002:assistant-b:0";
    const grouped = { ...chatMessage("archive-assistant-group", "Owned assistant prefix", 3), metadata: {
      chat_display_member_ids: [memberA, memberB], chat_body_binding: "owned-group-body",
      chat_detail_ref: "owned-detail-reference", chat_body_pending: true,
    } };
    const aliases = [memberA, memberB].map((observation_id) => ({ observation_id, canonical_id: grouped.id }));
    const initial = stoppedArchivePage({ events: [grouped], aliases, next_before: "archive-before-80" });
    const older = stoppedArchivePage({ revision: "owned-archive-older", older_page: true,
      events: [chatMessage("archive-older", "Owned older row", 1)], next_before: "archive-before-160" });
    const enriched = { ...grouped, text: "Owned assistant prefix with more archive context" };
    const appended = stoppedArchivePage({ revision: "owned-archive-appended", reset: true,
      events: [enriched, chatMessage("archive-unseen-latest", "Newly appended owned row", 4)],
      aliases, next_before: "new-head-frontier" });
    const unchanged = stoppedArchivePage({ revision: appended.revision, unchanged: true,
      bytes_read: 12, records_decoded: 0, next_before: "new-head-frontier" });
    const detail = { event_id: grouped.id, text: "Complete owned assistant body", next: null, complete: true };
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(emptyCaptureStop())
      .mockResolvedValueOnce(initial)
      .mockResolvedValueOnce(older)
      .mockResolvedValueOnce(stoppedArchivePage({ detail }))
      .mockResolvedValueOnce(appended)
      .mockResolvedValueOnce(unchanged);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState()).toMatchObject({ chatEvents: [], chatHasOlder: false,
      chatPage: { conversation_id: null, generation: null, source_epoch: null, progress: "capture_source_replaced" } });
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState()).toMatchObject({ chatError: "", chatHasOlder: true,
      chatNextBefore: initial.next_before, chatPage: { archive_read_ready: true } });
    expect(useRemoteStore.getState().chatEvents.map((row) => row.id)).toEqual([grouped.id]);
    expect(useRemoteStore.getState().chatEvents[0].metadata.chat_display_member_ids).toEqual([memberA, memberB]);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1][2]).toBeUndefined();

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[2][1]).toBe(initial.next_before);
    expect(useRemoteStore.getState().chatEvents.map((row) => row.id)).toEqual(["archive-older", grouped.id]);
    expect(useRemoteStore.getState()).toMatchObject({ chatBrowsingOlder: true, chatHasOlder: true,
      chatNextBefore: older.next_before, chatPage: { archive_read_ready: true } });
    await expect(useRemoteStore.getState().loadActiveAgentChatDetail("owned-detail-reference")).resolves.toEqual(detail);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[3][3]).toBe("owned-detail-reference");

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState()).toMatchObject({ chatBrowsingOlder: true, chatHasOlder: true,
      chatNextBefore: older.next_before, chatError: "", chatPage: { archive_read_ready: true, revision: appended.revision } });
    expect(useRemoteStore.getState().chatEvents.map((row) => row.id)).toEqual(["archive-older", grouped.id]);
    expect(useRemoteStore.getState().chatEvents[1].text).toBe(enriched.text);
    expect(useRemoteStore.getState().chatEvents[1].metadata.chat_detail_ref).toBe("owned-detail-reference");
    const loaded = useRemoteStore.getState().chatEvents;
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState()).toMatchObject({ chatEvents: loaded, chatBrowsingOlder: true,
      chatHasOlder: true, chatNextBefore: older.next_before, chatError: "",
      chatPage: { archive_read_ready: true, revision: appended.revision } });
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(6);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.every((call) => call[5] === undefined)).toBe(true);
  });

  it("refreshes positioned detail in Older and keeps typed presentation on unchanged", async () => {
    vi.useFakeTimers();
    const generation = "a".repeat(64);
    const revision = (digit: string) => `archive1:${generation}:${digit.repeat(64)}`;
    const positioned = (shape: Partial<RemoteAgentChatPage>) => stoppedArchivePage({ generation, progress: "ready", ...shape });
    const presentation = { version: 1, payload: { turns: [], items: [], state_event_refs: [], legacy_turns: [], detail: null } };
    const older = { ...chatMessage("owned-older", "old preview", 1), metadata: {
      chat_archive_positioned: true, chat_body_binding: "first", chat_detail_ref: "first-ref",
    } };
    const updated = { ...older, text: "new verified preview", metadata: {
      ...older.metadata, chat_body_binding: "second", chat_detail_ref: "second-ref",
    } };
    const recent = { ...chatMessage("owned-recent", "recent", 2), metadata: { chat_archive_positioned: true } };
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(positioned({ revision: revision("b"), events: [recent], next_before: "older" }))
      .mockResolvedValueOnce(positioned({ revision: revision("b"), older_page: true, events: [older], next_before: "frontier" }))
      .mockResolvedValueOnce(positioned({ revision: revision("c"), events: [updated, recent], presentation, next_before: "recent-frontier" }))
      .mockResolvedValueOnce(positioned({ revision: revision("c"), unchanged: true }));
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect.soft(useRemoteStore.getState().chatEvents[0]?.metadata.chat_detail_ref).toBe("second-ref");
    expect.soft(useRemoteStore.getState().chatEvents[0]?.text).toBe("new verified preview");
    expect(useRemoteStore.getState().chatNextBefore).toBe("frontier");
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatPresentationPage?.presentation).toEqual(presentation);
    expect(useRemoteStore.getState().chatNextBefore).toBe("frontier");
    expect(useRemoteStore.getState().chatBrowsingOlder).toBe(true);
  });

  it("preserves archive qualification on a recent unchanged response without copying stale rows", async () => {
    vi.useFakeTimers();
    const initial = stoppedArchivePage({ events: [chatMessage("archive-owned", "Owned row", 1)], next_before: "archive-before" });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatPage: initial, chatEvents: initial.events, chatHasOlder: true, chatNextBefore: initial.next_before });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(stoppedArchivePage({ unchanged: true,
      revision: initial.revision, next_before: initial.next_before, bytes_read: 17 }));
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState()).toMatchObject({ chatEvents: initial.events, chatNextBefore: initial.next_before,
      chatPage: { archive_read_ready: true, bytes_read: 17 } });
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][5]).toBeUndefined();
  });

  it.each((["recent", "older"] as const).flatMap((read) =>
    (["generation", "native", "preview", "omitted marker", "false marker"] as const).map((boundary) => ({ read, boundary })),
  ))("retires the archive cohort and frontier on $read $boundary", async ({ read, boundary }) => {
    vi.useFakeTimers();
    const initial = stoppedArchivePage({ events: [chatMessage("old-owned", "Old owned row", 1)], next_before: "old-frontier" });
    let next = stoppedArchivePage({ reset: true, revision: "boundary-revision", next_before: "new-frontier",
      events: [chatMessage("fresh-owned", "Fresh owned row", 2)] });
    if (boundary === "generation") next = { ...next, generation: "new-generation" };
    if (boundary === "native") next = { ...next, archive_read_ready: undefined, progress: "ready", source_epoch: "native-epoch",
      events: [{ ...chatMessage("source:agent-1:native-epoch:record:0", "New native row", 2), metadata: {
        chat_source_epoch: "native-epoch", chat_source_admission: "native-admission",
      } }] };
    if (boundary === "preview") next = { ...next, archive_read_ready: undefined, progress: "provisional",
      conversation_id: null, generation: null, recent_admission: "new-preview", next_before: null,
      events: [chatMessage("preview", "Current preview", 2)] };
    if (boundary === "omitted marker" || boundary === "false marker") {
      next = { ...next, archive_read_ready: boundary === "false marker" ? false : undefined,
        reset: false, unchanged: true, events: [], next_before: null };
    }
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: initial.events, chatPage: initial, chatBrowsingOlder: true,
      chatHasOlder: true, chatNextBefore: initial.next_before });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(next).mockResolvedValueOnce(emptyCaptureStop());
    if (read === "recent") await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    else await useRemoteStore.getState().loadOlderActiveAgentChat();
    await vi.waitFor(() => expect(useRemoteStore.getState().chatLoading).toBe(false));
    expect(useRemoteStore.getState().chatEvents.some((row) => row.id === "old-owned")).toBe(false);
    expect(useRemoteStore.getState().chatNextBefore).not.toBe("old-frontier");
    expect(useRemoteStore.getState().chatBrowsingOlder).toBe(false);
    expect(useRemoteStore.getState().chatPage?.archive_read_ready === true).toBe(boundary === "generation");
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(
      boundary === "omitted marker" || boundary === "false marker" ? 2 : 1,
    );
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.every((call) => call[5] === undefined)).toBe(true);
  });

  it.each(["native", "preview"] as const)("replaces the %s cohort with a tagged owned archive", async (mode) => {
    vi.useFakeTimers();
    const oldRow = { ...chatMessage("source:agent-1:old-native:record:0", "Retired native row", 1), metadata: {
      chat_source_epoch: "old-native", chat_source_admission: "old-native-admission",
    } };
    const previous: RemoteAgentChatPage = mode === "native"
      ? { ...chatPageFields, source_epoch: "old-native", events: [oldRow], next_before: "native-frontier" }
      : { ...chatPageFields, conversation_id: null, generation: null, recent_admission: "old-preview",
        progress: "provisional", events: [chatMessage("preview", "Retired preview", 1)], next_before: null };
    const owned = stoppedArchivePage({ reset: true, events: [chatMessage("archive-owned", "Owned archive row", 2)],
      next_before: "archive-frontier" });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatPage: previous, chatEvents: previous.events, chatBrowsingOlder: mode === "native",
      chatHasOlder: previous.next_before !== null, chatNextBefore: previous.next_before });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(owned);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(useRemoteStore.getState().chatEvents.map((row) => row.id)).toEqual(["archive-owned"]);
    expect(useRemoteStore.getState()).toMatchObject({ chatPage: owned, chatBrowsingOlder: false,
      chatHasOlder: true, chatNextBefore: "archive-frontier", chatError: "" });
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][5]).toBeUndefined();
  });

  it("rejects malformed tagged responses without inheriting archive qualification", async () => {
    vi.useFakeTimers();
    const initial = stoppedArchivePage({ events: [chatMessage("owned", "Owned row", 1)], next_before: "old-frontier" });
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: initial.events, chatPage: initial, chatBrowsingOlder: true,
      chatHasOlder: true, chatNextBefore: initial.next_before });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(stoppedArchivePage({ unchanged: true, source_epoch: "conflicting-native-epoch" }))
      .mockResolvedValueOnce(emptyCaptureStop());
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    await vi.waitFor(() => expect(useRemoteStore.getState().chatLoading).toBe(false));
    expect(useRemoteStore.getState()).toMatchObject({ chatEvents: [], chatBrowsingOlder: false,
      chatHasOlder: false, chatNextBefore: null });
    expect(useRemoteStore.getState().chatPage?.archive_read_ready).not.toBe(true);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.every((call) => call[5] === undefined)).toBe(true);
  });

  it.each((["recent", "older"] as const).flatMap((read) =>
    (["native", "unproven"] as const).map((mode) => ({ read, mode })),
  ))("keeps an unknown $mode window on a malformed $read archive claim", async ({ read, mode }) => {
    vi.useFakeTimers();
    const row = chatMessage("loaded-row", "Existing unqualified row", 1);
    const previous: RemoteAgentChatPage = { ...chatPageFields,
      source_epoch: mode === "native" ? "native-epoch" : null,
      events: [row], next_before: "retained-frontier" };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatPage: previous, chatEvents: previous.events, chatBrowsingOlder: true,
      chatHasOlder: true, chatNextBefore: previous.next_before });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(stoppedArchivePage({ generation: null,
      reset: true, events: [chatMessage("unproven-reply", "Unqualified archive claim", 2)] }));
    if (read === "recent") await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    else await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState()).toMatchObject({ chatPage: previous, chatEvents: previous.events,
      chatHasOlder: true, chatNextBefore: "retained-frontier", chatBrowsingOlder: true,
      chatError: "Chat history could not be updated. Retry." });
    expect(useRemoteStore.getState().chatPage?.archive_read_ready).not.toBe(true);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][5]).toBeUndefined();
  });

  it("rejects a lazy archive body after the window loses archive qualification", async () => {
    vi.useFakeTimers();
    const initial = stoppedArchivePage({ events: [chatMessage("owned", "Owned row", 1)] });
    const body = deferred<RemoteAgentChatPage>();
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: initial.events, chatPage: initial });
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(body.promise);
    const pending = useRemoteStore.getState().loadActiveAgentChatDetail("owned-body");
    // An external qualification change must retire the body even while the
    // detail read owns the slot and ordinary refreshes cannot dispatch.
    useRemoteStore.setState({ chatPage: { ...initial, archive_read_ready: undefined, reset: true, events: [] } });
    body.resolve(stoppedArchivePage({ detail: { event_id: "owned", text: "Retired body", next: null, complete: true } }));
    await expect(pending).rejects.toThrow("Conversation changed during detail read");
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.every((call) => call[5] === undefined)).toBe(true);
  });

  it("loads and normalizes remote watchlists and team state", async () => {
    localStorage.setItem("wardian.remote.activeWatchlistId", "main");
    vi.mocked(remoteClient.loadWatchlists).mockResolvedValue({
      watchlists: [{ id: "main", name: "Main", entries: [{ type: "team", teamId: "team-1" }] }],
      teams: [{ id: "team-1", name: "Core Team", agentIds: ["agent-2", "agent-1"] }],
      prefs: {
        columns: [],
        sort: null,
        preserve_team_grouping_when_sorted: false,
        collapsed_team_ids: ["team-1"],
      },
    });

    await useRemoteStore.getState().load();

    expect(useRemoteStore.getState().watchlists[0]?.id).toBe("main");
    expect(useRemoteStore.getState().teams[0]?.agentIds).toEqual(["agent-2", "agent-1"]);
    expect(useRemoteStore.getState().activeWatchlistId).toBe("main");
    expect(useRemoteStore.getState().mobileCollapsedTeamIds).toEqual([]);
  });

  it("shows the watchlist before optional Inbox data finishes loading", async () => {
    const queue = deferred<QueueItem[]>();
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Idle",
      latest_text: null,
    }]);
    vi.mocked(remoteClient.loadQueueItems).mockReturnValue(queue.promise);

    await useRemoteStore.getState().load();

    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().agents).toHaveLength(1);

    queue.resolve([]);
  });

  it("keeps the newest queue response when overlapping loads resolve out of order", async () => {
    const first = deferred<QueueItem[]>();
    const second = deferred<QueueItem[]>();
    vi.mocked(remoteClient.loadQueueItems)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);

    const initialLoad = useRemoteStore.getState().load();
    const refreshLoad = useRemoteStore.getState().load();
    const newest = [{
      id: "newest",
      type: "approval_request" as const,
      timestamp: 2,
      read: false,
      notification_title: "Newest approval",
      summary: "New state",
    }];
    const oldest = [{ ...newest[0], id: "oldest", timestamp: 1, notification_title: "Old approval" }];

    second.resolve(newest);
    await refreshLoad;
    expect(useRemoteStore.getState().remoteQueueItems).toEqual(newest);

    first.resolve(oldest);
    await initialLoad;
    expect(useRemoteStore.getState().remoteQueueItems).toEqual(newest);
  });

  it("reconnects the status stream so roster and Inbox updates resume after a socket error", async () => {
    const handlers: StatusStreamHandlers[] = [];
    const nextQueueItems: QueueItem[] = [{
      id: "new-inbox-item",
      type: "agent_update",
      timestamp: 2,
      read: false,
      summary: "New desktop Inbox update",
    }];
    vi.mocked(remoteClient.listAgents).mockResolvedValue([{
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Restoring",
      latest_text: null,
    }]);
    vi.mocked(remoteClient.loadQueueItems)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(nextQueueItems);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: vi.fn() } as unknown as WebSocket;
    });

    await useRemoteStore.getState().load();
    expect(handlers).toHaveLength(1);

    handlers[0]?.onError?.();
    await vi.waitFor(() => expect(handlers).toHaveLength(2), { timeout: 1_000, interval: 20 });

    handlers[1]?.onAgents?.([{
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Idle",
      latest_text: "Ready",
    }]);
    await vi.waitFor(() => expect(useRemoteStore.getState().remoteQueueItems).toEqual(nextQueueItems));

    expect(useRemoteStore.getState().agents[0]?.status).toBe("Idle");
  });

  it("refreshes the selected visible Off-agent Chat after an empty recent page without roster hints", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const handlers: StatusStreamHandlers[] = [];
    const offAgent = {
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Off",
      latest_text: null,
    };
    const emptyCapture = actualEmptyOwnedCapture("empty");
    const freshOwnedCapture = actualEmptyOwnedCapture("first-owned-after-empty-fresh-none");
    const emptyPage = emptyCapture.dto;
    const freshOwnedPage = freshOwnedCapture.dto;
    const ownedEvent = freshOwnedPage.events[0]!;
    const conversationId = freshOwnedPage.conversation_id;
    if (conversationId === null) throw new Error("The captured owned page must have a conversation.");
    const generatedSequence = (ownedEvent.sequence ?? 0) + 1;
    const generatedB: AgentChatEvent = {
      ...chatMessage(
        "generated:" + conversationId + ":" + generatedSequence,
        "Commentary B", generatedSequence,
      ),
      session_id: freshOwnedPage.session_id,
      role: "user",
      turn_id: null,
      source: null,
      metadata: { generated: true },
    };
    const followupPage: RemoteAgentChatPage = {
      ...freshOwnedPage,
      revision: freshOwnedPage.revision + "-generated-follow-up",
      events: [...freshOwnedPage.events, generatedB],
    };
    expect(followupPage).toMatchObject({
      session_id: freshOwnedPage.session_id,
      conversation_id: conversationId,
      generation: freshOwnedPage.generation,
      source_epoch: freshOwnedPage.source_epoch,
    });
    vi.mocked(remoteClient.listAgents).mockResolvedValue([offAgent]);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: vi.fn() } as unknown as WebSocket;
    });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(emptyPage)
      .mockResolvedValueOnce(freshOwnedPage)
      // The follow-up adds a canonical-generated row without claiming native provenance.
      .mockResolvedValueOnce(followupPage);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });

    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");

      expect(useRemoteStore.getState().chatPage).toMatchObject({
        conversation_id: emptyPage.conversation_id,
        generation: emptyPage.generation,
        source_epoch: emptyPage.source_epoch,
        revision: emptyPage.revision,
        progress: emptyPage.progress,
        events: [],
        next_before: emptyPage.next_before,
        unchanged: emptyPage.unchanged,
        reset: emptyPage.reset,
        bytes_read: emptyPage.bytes_read,
        records_decoded: emptyPage.records_decoded,
      });
      expect(useRemoteStore.getState().chatEvents).toEqual([]);
      expect(emptyCapture.request).toEqual({
        cursor: null,
        revision: null,
        detail_ref: null,
        revalidate_ids: null,
      });
      expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.[2]).toBeUndefined();
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      expect(handlers).toHaveLength(1);

      // No later status-stream frame or user action supplies the refresh demand.
      await vi.advanceTimersByTimeAsync(999);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(freshOwnedCapture.request.revision).toBeNull();
      expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.[1]).toBeUndefined();
      expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.[2]).toBeUndefined();
      expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.[5]).toBeUndefined();
      expect(useRemoteStore.getState().agents[0]).toMatchObject({ status: "Off", latest_text: null });
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([ownedEvent.id]);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual([ownedEvent.text]);

      await vi.advanceTimersByTimeAsync(3_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
      expect(useRemoteStore.getState().agents[0]).toMatchObject({ status: "Off", latest_text: null });
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([ownedEvent.id, generatedB.id]);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual([ownedEvent.text, "Commentary B"]);
      expect(useRemoteStore.getState().chatEvents[1]).toMatchObject({
        id: generatedB.id,
        session_id: freshOwnedPage.session_id,
        role: "user",
        turn_id: null,
        source: null,
        metadata: { generated: true },
      });
    } finally {
      visibility.mockRestore();
    }
  });

  it("retries selected visible Off-agent Chat after an HTTP 500 without roster hints", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const handlers: StatusStreamHandlers[] = [];
    const socketClose = vi.fn();
    const offAgent = {
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Off",
      latest_text: null,
    };
    const emptyCapture = actualEmptyOwnedCapture("empty");
    const freshOwnedCapture = actualEmptyOwnedCapture("first-owned-after-empty-fresh-none");
    const emptyPage = emptyCapture.dto;
    const freshOwnedPage = freshOwnedCapture.dto;
    const ownedEvent = freshOwnedPage.events[0]!;
    vi.mocked(remoteClient.listAgents).mockResolvedValue([offAgent]);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: socketClose } as unknown as WebSocket;
    });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(emptyPage)
      .mockRejectedValueOnce(new RemoteRequestError("Service unavailable", 500))
      .mockResolvedValueOnce(freshOwnedPage);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });

    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");

      expect(useRemoteStore.getState()).toMatchObject({
        status: "ready",
        activeAgentId: "agent-1",
        activeAgentViewMode: "chat",
        chatPage: {
          conversation_id: emptyPage.conversation_id,
          generation: emptyPage.generation,
          source_epoch: emptyPage.source_epoch,
          revision: emptyPage.revision,
          progress: emptyPage.progress,
          events: emptyPage.events,
          next_before: emptyPage.next_before,
          reset: emptyPage.reset,
        },
      });
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      expect(handlers).toHaveLength(1);

      // The timer is the only recovery trigger: no roster frame, visibility change, or user action follows.
      await vi.advanceTimersByTimeAsync(100);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(useRemoteStore.getState().chatEvents).toEqual([]);
      expect(useRemoteStore.getState().chatError).not.toBe("");
      expect(socketClose).not.toHaveBeenCalled();
      expect(handlers).toHaveLength(1);

      await vi.advanceTimersByTimeAsync(899);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([ownedEvent.id]);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual([ownedEvent.text]);
      expect(useRemoteStore.getState().chatError).toBe("");
      expect(useRemoteStore.getState().status).toBe("ready");
      expect(socketClose).not.toHaveBeenCalled();
    } finally {
      visibility.mockRestore();
    }
  });

  it("stops selected Chat retries after a permanent HTTP 400 until manual refresh", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const handlers: StatusStreamHandlers[] = [];
    const socketClose = vi.fn();
    const offAgent = {
      session_id: "agent-1",
      session_name: "Coder",
      agent_class: "Coder",
      provider: "codex",
      workspace: "<absolute-workspace-path>",
      status: "Off",
      latest_text: null,
    };
    const emptyCapture = actualEmptyOwnedCapture("empty");
    const freshOwnedCapture = actualEmptyOwnedCapture("first-owned-after-empty-fresh-none");
    const emptyPage = emptyCapture.dto;
    const freshOwnedPage = freshOwnedCapture.dto;
    const ownedEvent = freshOwnedPage.events[0]!;
    vi.mocked(remoteClient.listAgents).mockResolvedValue([offAgent]);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: socketClose } as unknown as WebSocket;
    });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(emptyPage)
      .mockRejectedValueOnce(new RemoteRequestError("Invalid request", 400))
      .mockResolvedValueOnce(freshOwnedPage);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });

    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");
      expect(useRemoteStore.getState().chatPage).toMatchObject({
        conversation_id: emptyPage.conversation_id,
        generation: emptyPage.generation,
        source_epoch: emptyPage.source_epoch,
        revision: emptyPage.revision,
        progress: emptyPage.progress,
        events: emptyPage.events,
        next_before: emptyPage.next_before,
      });
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      expect(handlers).toHaveLength(1);

      await vi.advanceTimersByTimeAsync(3_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(useRemoteStore.getState()).toMatchObject({ status: "ready", chatEvents: [] });
      expect(useRemoteStore.getState().chatError).not.toBe("");

      handlers[0]?.onAgents([offAgent]);
      await vi.advanceTimersByTimeAsync(6_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
      expect(socketClose).not.toHaveBeenCalled();

      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([ownedEvent.id]);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual([ownedEvent.text]);
      expect(useRemoteStore.getState().chatError).toBe("");
      expect(useRemoteStore.getState().status).toBe("ready");
      expect(socketClose).not.toHaveBeenCalled();
    } finally {
      visibility.mockRestore();
    }
  });

  it.each(["close", "terminal", "switch", "disconnect"] as const)(
    "stops selected Chat polling after %s",
    async (boundary) => {
      vi.useFakeTimers();
      const handlers: StatusStreamHandlers[] = [];
      const agents = ["agent-1", "agent-2"].map((session_id) => ({
        session_id,
        session_name: session_id,
        agent_class: "Coder",
        provider: "codex",
        workspace: "<absolute-workspace-path>",
        status: "Off",
        latest_text: null,
      }));
      vi.mocked(remoteClient.listAgents).mockResolvedValue(agents);
      vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
        handlers.push(nextHandlers);
        return { close: vi.fn() } as unknown as WebSocket;
      });
      const switchedPage = deferred<RemoteAgentChatPage>();
      vi.mocked(remoteClient.loadAgentChatPage).mockImplementation((session_id) => session_id === "agent-2"
        ? switchedPage.promise
        : Promise.resolve({ ...chatPageFields, session_id, events: [], next_before: null }));
      useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat", "agent-2": "chat" } });

      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);

      if (boundary === "close") useRemoteStore.getState().closeAgent({ syncHistory: false });
      else if (boundary === "terminal") await useRemoteStore.getState().setActiveAgentViewMode("terminal");
      else if (boundary === "switch") {
        const switching = useRemoteStore.getState().openAgent("agent-2");
        await Promise.resolve();
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
        await vi.advanceTimersByTimeAsync(3_000);
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
        switchedPage.resolve({ ...chatPageFields, session_id: "agent-2", events: [], next_before: null });
        await switching;
        await vi.advanceTimersByTimeAsync(3_000 - 1);
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
        await vi.advanceTimersByTimeAsync(1);
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(3);
        expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[2]?.[0]).toBe("agent-2");
      } else useRemoteStore.getState().disconnectStatusStream();

      if (boundary !== "switch") {
        await vi.advanceTimersByTimeAsync(3_000);
        expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      }
      if (boundary === "switch") expect(useRemoteStore.getState().activeAgentId).toBe("agent-2");
      expect(handlers).toHaveLength(1);
    },
  );

  it("pauses selected Chat polling while hidden and resumes it when visible", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    vi.mocked(remoteClient.openStatusStream).mockResolvedValue({ close: vi.fn() } as unknown as WebSocket);
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...chatPageFields, events: [], next_before: null });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });

    try {
      await useRemoteStore.getState().load();
      await useRemoteStore.getState().openAgent("agent-1");
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(6_000);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);

      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(0);
      expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    } finally {
      visibility.mockRestore();
    }
  });

  it("lets a roster hint preempt the selected Chat poll deadline", async () => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    const agent = { session_id: "agent-1", session_name: "Coder", agent_class: "Coder", provider: "codex",
      workspace: "<absolute-workspace-path>", status: "Off", latest_text: null };
    vi.mocked(remoteClient.listAgents).mockResolvedValue([agent]);
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: vi.fn() } as unknown as WebSocket;
    });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({ ...chatPageFields, events: [], next_before: null });
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });

    await useRemoteStore.getState().load();
    await useRemoteStore.getState().openAgent("agent-1");
    handlers[0]?.onAgents([{ ...agent, latest_text: "new activity" }]);
    await vi.advanceTimersByTimeAsync(0);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it("retries an initial status-stream failure", async () => {
    const handlers: StatusStreamHandlers[] = [];
    vi.mocked(remoteClient.openStatusStream).mockClear();
    vi.mocked(remoteClient.openStatusStream)
      .mockRejectedValueOnce(new Error("status stream unavailable"))
      .mockImplementationOnce(async (nextHandlers) => {
        handlers.push(nextHandlers);
        return { close: vi.fn() } as unknown as WebSocket;
      });

    await useRemoteStore.getState().load();

    await vi.waitFor(() => expect(handlers).toHaveLength(1), { timeout: 1_000, interval: 20 });
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(2);
  });

  it("backs off repeated runtime status-stream failures until a roster is accepted", async () => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    const sockets: Array<{ close: ReturnType<typeof vi.fn> }> = [];
    vi.mocked(remoteClient.openStatusStream).mockClear();
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      const socket = { close: vi.fn() };
      sockets.push(socket);
      return socket as unknown as WebSocket;
    });

    await useRemoteStore.getState().load();
    await Promise.resolve();
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(1);

    for (const [attemptIndex, delay] of [250, 500, 1_000, 2_000, 4_000, 5_000].entries()) {
      handlers[attemptIndex]?.onError?.();
      await vi.advanceTimersByTimeAsync(delay - 1);
      expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(attemptIndex + 1);
      await vi.advanceTimersByTimeAsync(1);
      expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(attemptIndex + 2);
    }

    const latestHandlers = handlers[handlers.length - 1];
    latestHandlers?.onAgents?.([]);
    latestHandlers?.onError?.();
    await vi.advanceTimersByTimeAsync(249);
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(7);
    await vi.advanceTimersByTimeAsync(1);
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(8);
    expect(sockets).toHaveLength(8);
  });

  it.each(["resolve", "reject"] as const)(
    "does not resurrect a status stream when teardown races with %s of ticket acquisition",
    async (outcome) => {
      vi.useFakeTimers();
      const pending = deferred<WebSocket>();
      vi.mocked(remoteClient.openStatusStream).mockClear();
      vi.mocked(remoteClient.openStatusStream).mockReturnValueOnce(pending.promise);

      await useRemoteStore.getState().load();
      expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(1);

      const socket = { close: vi.fn() };
      useRemoteStore.getState().disconnectStatusStream();
      if (outcome === "resolve") {
        pending.resolve(socket as unknown as WebSocket);
      } else {
        pending.reject(new Error("status stream unavailable"));
      }
      await Promise.resolve();
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(5_000);

      expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(1);
      if (outcome === "resolve") expect(socket.close).toHaveBeenCalledTimes(1);
    },
  );

  it("ignores a late close from a retired socket after replacement", async () => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    const sockets: Array<{ close: ReturnType<typeof vi.fn> }> = [];
    vi.mocked(remoteClient.openStatusStream).mockClear();
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      const socket = { close: vi.fn() };
      sockets.push(socket);
      return socket as unknown as WebSocket;
    });

    await useRemoteStore.getState().load();
    handlers[0]?.onError?.();
    await vi.advanceTimersByTimeAsync(250);
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(2);

    handlers[0]?.onError?.();
    handlers[0]?.onClose?.();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(2);
    expect(sockets[1]?.close).not.toHaveBeenCalled();

    useRemoteStore.getState().disconnectStatusStream();
    expect(sockets[1]?.close).toHaveBeenCalledTimes(1);
  });

  it("does not reconnect after an initial status-stream session expiry", async () => {
    vi.mocked(remoteClient.openStatusStream).mockClear();
    vi.mocked(remoteClient.openStatusStream).mockRejectedValueOnce(new RemoteRequestError("expired", 401));

    await useRemoteStore.getState().load();
    await vi.waitFor(() => expect(useRemoteStore.getState().status).toBe("session_expired"));

    vi.useFakeTimers();
    await vi.advanceTimersByTimeAsync(5_000);

    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(1);
  });

  it("stops reconnecting when the status stream reports session expiry", async () => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    const socket = { close: vi.fn() };
    vi.mocked(remoteClient.openStatusStream).mockClear();
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return socket as unknown as WebSocket;
    });

    await useRemoteStore.getState().load();
    handlers[0]?.onSessionExpired();
    await vi.advanceTimersByTimeAsync(5_000);

    expect(useRemoteStore.getState().status).toBe("session_expired");
    expect(remoteClient.openStatusStream).toHaveBeenCalledTimes(1);
    expect(socket.close).toHaveBeenCalledTimes(1);
  });

  it("scopes collapsed team state to the active remote watchlist", () => {
    useRemoteStore.setState({
      activeWatchlistId: "today",
      watchlists: [
        { id: "today", name: "Today", entries: [{ type: "team", teamId: "team-1" }] },
        { id: "later", name: "Later", entries: [{ type: "team", teamId: "team-1" }] },
      ],
      teams: [{ id: "team-1", name: "Core Team", agentIds: ["agent-1", "agent-2"] }],
      mobileCollapsedTeamIds: [],
    });

    useRemoteStore.getState().toggleMobileTeamCollapsed("team-1");
    expect(useRemoteStore.getState().mobileCollapsedTeamIds).toEqual(["team-1"]);

    useRemoteStore.getState().setActiveWatchlistId("later");
    expect(useRemoteStore.getState().mobileCollapsedTeamIds).toEqual([]);

    useRemoteStore.getState().toggleMobileTeamCollapsed("team-1");
    expect(useRemoteStore.getState().mobileCollapsedTeamIds).toEqual(["team-1"]);

    useRemoteStore.getState().setActiveWatchlistId("today");
    expect(useRemoteStore.getState().mobileCollapsedTeamIds).toEqual(["team-1"]);
  });

  it("preserves each mobile agent detail view mode when switching agents", async () => {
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
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Idle",
          latest_text: null,
        },
      ],
      activeAgentId: null,
      activeAgentViewMode: "terminal",
    });

    await useRemoteStore.getState().openAgent("agent-1");
    await useRemoteStore.getState().setActiveAgentViewMode("chat");
    useRemoteStore.getState().closeAgent();

    await useRemoteStore.getState().openAgent("agent-2");
    expect(useRemoteStore.getState().activeAgentViewMode).toBe("terminal");
    await useRemoteStore.getState().setActiveAgentViewMode("terminal");
    useRemoteStore.getState().closeAgent();

    await useRemoteStore.getState().openAgent("agent-1");

    expect(useRemoteStore.getState().activeAgentViewMode).toBe("chat");
  });

  it("fetches chat when reopening an agent whose remembered mobile view mode is chat", async () => {
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValue({
      events: [{
        id: "chat-1",
        session_id: "agent-1",
        provider: "codex",
        kind: "message",
        role: "assistant",
        text: "Restored transcript",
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
      }],
      ...chatPageFields,
      next_before: null,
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
      activeAgentId: null,
      activeAgentViewMode: "terminal",
      activeAgentViewModesById: { "agent-1": "chat" },
      chatEvents: [],
    });

    await useRemoteStore.getState().openAgent("agent-1");

    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledWith("agent-1", undefined, undefined, undefined, expect.any(AbortSignal), undefined, true, []);
    expect(useRemoteStore.getState().activeAgentViewMode).toBe("chat");
    expect(useRemoteStore.getState().chatEvents).toHaveLength(1);
  });

  it.each(["success", "application error", "deadline"] as const)("coalesces foreground-only refresh demand after recent %s settlement", async (outcome) => {
    vi.useFakeTimers();
    const first = deferred<RemoteAgentChatPage>();
    const followUp = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(first.promise).mockReturnValueOnce(followUp.promise);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    const initial = useRemoteStore.getState().refreshActiveAgentChat();
    const repeated = [useRemoteStore.getState().refreshActiveAgentChat(), useRemoteStore.getState().refreshActiveAgentChat()];
    await vi.advanceTimersByTimeAsync(1_500);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(useRemoteStore.getState().chatLoading).toBe(true);
    if (outcome === "success") first.resolve({ ...chatPageFields, events: [chatMessage("first", "First", 1)], next_before: null });
    else first.reject(outcome === "deadline" ? new RemoteChatTimeoutError() : new RemoteRequestError("failed", 400, "agent_chat_failed"));
    await Promise.all([initial, ...repeated]);
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError === "").toBe(outcome === "success");
    await vi.advanceTimersByTimeAsync(750);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1].slice(0, 4)).toEqual([
      "agent-1", undefined, outcome === "success" ? "revision" : undefined, undefined,
    ]);
    await vi.advanceTimersByTimeAsync(1_500);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    followUp.resolve({ ...chatPageFields, events: [chatMessage("fresh", "Fresh", 2)], next_before: null });
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(outcome === "success" ? ["first", "fresh"] : ["fresh"]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it("honors a foreground refresh queued during a permanent Chat error", async () => {
    vi.useFakeTimers();
    const first = deferred<RemoteAgentChatPage>();
    const followUp = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(first.promise).mockReturnValueOnce(followUp.promise);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });

    const initial = useRemoteStore.getState().refreshActiveAgentChat();
    const queuedManual = useRemoteStore.getState().refreshActiveAgentChat();
    await vi.advanceTimersByTimeAsync(1_500);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);

    first.reject(new RemoteRequestError("Invalid request", 400));
    await Promise.all([initial, queuedManual]);
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError).not.toBe("");

    await vi.advanceTimersByTimeAsync(750);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    followUp.resolve({ ...chatPageFields, events: [chatMessage("fresh", "Fresh", 2)], next_before: null });
    await vi.advanceTimersByTimeAsync(0);
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["fresh"]);
  });

  it.each(["recent success", "recent failure", "older success", "older failure"] as const)("clears both Chat loading flags on terminal switch during %s", async (outcome) => {
    vi.useFakeTimers();
    const retired = deferred<RemoteAgentChatPage>();
    const recent = chatMessage("retained", "Retained", 2);
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(retired.promise);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: { ...chatPageFields, events: [recent], next_before: "cursor" },
      chatNextBefore: "cursor", chatHasOlder: true });
    const pending = outcome.startsWith("older") ? useRemoteStore.getState().loadOlderActiveAgentChat() : useRemoteStore.getState().refreshActiveAgentChat();
    const repeated = useRemoteStore.getState().refreshActiveAgentChat();
    const signal = vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][4];
    expect(useRemoteStore.getState()[outcome.startsWith("older") ? "chatLoadingOlder" : "chatLoading"]).toBe(true);
    await useRemoteStore.getState().setActiveAgentViewMode("terminal");
    expect(signal?.aborted).toBe(true);
    expect(useRemoteStore.getState()).toMatchObject({ chatLoading: false, chatLoadingOlder: false, activeAgentViewMode: "terminal" });
    if (outcome.endsWith("failure")) retired.reject(new RemoteRequestError("expired", 401));
    else retired.resolve({ ...chatPageFields, events: [chatMessage("stale", "Stale", 1)], next_before: "cursor", progress: "indexing" });
    await Promise.all([pending, repeated]);
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState()).toMatchObject({ chatLoading: false, chatLoadingOlder: false, chatError: "", status: "ready" });
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["retained"]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
  });

  it.each(["agent switch success", "agent switch failure", "same agent reopen success", "same agent reopen failure"] as const)("discards queued foreground demand and late reads across %s", async (outcome) => {
    vi.useFakeTimers();
    const retired = deferred<RemoteAgentChatPage>();
    const current = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(retired.promise).mockReturnValueOnce(current.promise);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      activeAgentViewModesById: { "agent-1": "chat", "agent-2": "chat" } });
    const oldRead = useRemoteStore.getState().refreshActiveAgentChat();
    const repeated = useRemoteStore.getState().refreshActiveAgentChat();
    const signal = vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0][4];
    const nextAgentId = outcome.startsWith("agent switch") ? "agent-2" : "agent-1";
    if (nextAgentId === "agent-1") useRemoteStore.getState().closeAgent({ syncHistory: false });
    const newRead = useRemoteStore.getState().openAgent(nextAgentId);
    expect(signal?.aborted).toBe(true);
    if (outcome.endsWith("failure")) retired.reject(new RemoteRequestError("expired", 401));
    else retired.resolve({ ...chatPageFields, events: [chatMessage("stale", "Stale", 1)], next_before: null });
    await Promise.all([oldRead, repeated]);
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState()).toMatchObject({ activeAgentId: nextAgentId, chatLoading: true,
      chatLoadingOlder: false, chatError: "", status: "ready", chatEvents: [] });
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    current.resolve({ ...chatPageFields, session_id: nextAgentId, events: [{ ...chatMessage("fresh", "Fresh", 2), session_id: nextAgentId }], next_before: null });
    await newRead;
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["fresh"]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it.each(["success", "failure"] as const)("keeps foreground demand in the latest window after an old recent %s", async (outcome) => {
    vi.useFakeTimers();
    const retiredWindow = deferred<RemoteAgentChatPage>();
    const latest = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(retiredWindow.promise).mockReturnValueOnce(latest.promise);
    const oldRow = chatMessage("older", "Older", 1);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [oldRow], chatPage: { ...chatPageFields, events: [oldRow], next_before: "cursor" }, chatBrowsingOlder: true });
    const initial = useRemoteStore.getState().refreshActiveAgentChat();
    useRemoteStore.getState().jumpToLatestActiveAgentChat();
    const repeated = useRemoteStore.getState().refreshActiveAgentChat();
    await vi.advanceTimersByTimeAsync(1_500);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    if (outcome === "failure") retiredWindow.reject(new RemoteRequestError("expired", 401));
    else retiredWindow.resolve({ ...chatPageFields, events: [chatMessage("stale", "Stale", 2)], next_before: "cursor" });
    await Promise.all([initial, repeated]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1].slice(0, 4)).toEqual(["agent-1", undefined, undefined, undefined]);
    expect(useRemoteStore.getState()).toMatchObject({ chatLoading: true, chatBrowsingOlder: false, chatEvents: [], chatError: "", status: "ready" });
    latest.resolve({ ...chatPageFields, events: [chatMessage("latest", "Latest", 3)], next_before: null });
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["latest"]);
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it.each([
    [new RemoteRequestError("expired", 401), "session_expired"],
    [new RemoteRequestError("revoked", 403, "device_revoked"), "device_revoked"],
    [new RemoteTransportError(new TypeError("Failed to fetch")), "unreachable"],
  ] as const)("does not dispatch queued foreground demand after %s", async (error, status) => {
    vi.useFakeTimers();
    const first = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(first.promise);
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    const initial = useRemoteStore.getState().refreshActiveAgentChat();
    const repeated = useRemoteStore.getState().refreshActiveAgentChat();
    first.reject(error);
    await Promise.all([initial, repeated]);
    await vi.advanceTimersByTimeAsync(1_500);
    expect(useRemoteStore.getState()).toMatchObject({ status, chatLoading: false, chatLoadingOlder: false });
    expect(useRemoteStore.getState().chatError).not.toBe("");
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
  });

  it("settles the first read before one coalesced foreground/background refresh", async () => {
    vi.useFakeTimers();
    const firstLoad = deferred<RemoteAgentChatPage>();
    const secondLoad = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockReturnValueOnce(firstLoad.promise)
      .mockReturnValueOnce(secondLoad.promise);
    useRemoteStore.setState({
      agents: [
        {
          session_id: "agent-1",
          session_name: "Alpha",
          agent_class: "Coder",
          provider: "codex",
          workspace: "<absolute-workspace-path>",
          status: "Processing",
          latest_text: null,
        },
      ],
      activeAgentId: "agent-1",
      activeAgentViewMode: "chat",
      status: "ready",
      chatEvents: [],
      chatLoading: false,
      chatError: "",
    });

    const firstRefresh = useRemoteStore.getState().refreshActiveAgentChat();
    const secondRefresh = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const thirdRefresh = useRemoteStore.getState().refreshActiveAgentChat();
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    firstLoad.resolve({
      ...chatPageFields, events: [chatMessage("first-message", "First usable transcript", 1)],
      next_before: null,
    });
    await Promise.all([firstRefresh, secondRefresh, thirdRefresh]);
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["First usable transcript"]);
    await vi.advanceTimersByTimeAsync(750);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    secondLoad.resolve({ ...chatPageFields, events: [chatMessage("newer-message", "Newer transcript", 2)], next_before: null });
    await vi.advanceTimersByTimeAsync(0);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["First usable transcript", "Newer transcript"]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it("keeps a connected desktop visible when Codex chat returns an application error", async () => {
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(
      new RemoteRequestError("Remote request failed: 400", 400, "agent_chat_failed"),
    );
    useRemoteStore.setState({
      status: "ready",
      activeAgentId: "agent-1",
      activeAgentViewMode: "chat",
      chatEvents: [chatMessage("existing", "Earlier reply", 1)],
    });

    await useRemoteStore.getState().refreshActiveAgentChat();

    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError).toBe("Remote request failed: 400");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply"]);
  });

  it("treats chat transport and gateway loss and session expiry as connection failures", async () => {
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteTransportError(new TypeError("Failed to fetch")));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("unreachable");

    useRemoteStore.setState({ status: "ready" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError("Bad gateway", 502));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("unreachable");

    useRemoteStore.setState({ status: "ready" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError("Request timeout", 408));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("ready");

    useRemoteStore.setState({ status: "ready" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError("expired", 401));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("session_expired");
  });

  it("keeps older-chat HTTP failures local and ignores errors from a previous agent", async () => {
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(
      new RemoteRequestError("Remote request failed: 400", 400, "agent_chat_failed"),
    );
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatNextBefore: "20", chatEvents: [chatMessage("existing", "Earlier reply", 1)],
    });
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError).toBe("Remote request failed: 400");

    const pending = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(pending.promise);
    const refresh = useRemoteStore.getState().refreshActiveAgentChat();
    useRemoteStore.setState({ activeAgentId: "agent-2", chatError: "" });
    pending.reject(new RemoteRequestError("stale", 400, "agent_chat_failed"));
    await refresh;
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError).toBe("");
  });

  it("retains loaded Chat rows through a local deadline and a successful retry", async () => {
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [chatMessage("existing", "Earlier reply", 1)] });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteChatTimeoutError());
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply"]);
    expect(useRemoteStore.getState().chatError).toContain("60 seconds");
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce({ ...chatPageFields,
      events: [chatMessage("recovered", "Recovered reply", 2)], next_before: null });
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("ready");
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply", "Recovered reply"]);
  });

  it("keeps arbitrary gateway error detail out of the Chat surface", async () => {
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError(
      "private source trace", 400, "agent_chat_projection_unavailable", "private source trace",
    ));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().chatError).toBe("Chat history could not be prepared. Retry to load Chat again.");
    expect(useRemoteStore.getState().status).toBe("ready");
  });

  it.each([{ size: 80, payload: 0, reads: 8 }, { size: 60, payload: 3800, reads: 10 }])(
    "keeps requested remote older pages at the row/byte cap and returns to recent (%j)", async ({ size, payload, reads }) => {
      const rows = (start: number) => Array.from({ length: size }, (_, index) =>
        chatMessage(String(start + index), "x".repeat(payload), start + index));
      vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_id, before, revision) => {
        if (revision) return { ...chatPageFields, events: [chatMessage("1001", "Unseen recent row", 1001)], next_before: null };
        const start = (before ? Number(before) : 1000) - size + 1;
        return { ...chatPageFields, events: rows(start), next_before: String(start - 1) };
      });
      useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat" });
      await useRemoteStore.getState().refreshActiveAgentChat();
      for (let index = 0; index < reads; index += 1) await useRemoteStore.getState().loadOlderActiveAgentChat();
      const oldest = 1001 - size * (reads + 1);
      expect(useRemoteStore.getState().chatEvents.slice(0, size).map((event) => event.id)).toEqual(rows(oldest).map((event) => event.id));
      expect(useRemoteStore.getState().chatNextBefore).toBe(String(oldest - 1));
      if (payload) expect(useRemoteStore.getState().chatEvents.length).toBeLessThan(640);
      else expect(useRemoteStore.getState().chatEvents).toHaveLength(640);
      await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
      expect(useRemoteStore.getState().chatEvents[0].id).toBe(String(oldest));
      expect(useRemoteStore.getState().chatEvents.some((event) => event.id === "1001")).toBe(false);
      useRemoteStore.getState().jumpToLatestActiveAgentChat();
      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(remoteClient.loadAgentChatPage).toHaveBeenLastCalledWith("agent-1", undefined, undefined, undefined, expect.any(AbortSignal), undefined, true, []);
      expect(useRemoteStore.getState().chatBrowsingOlder).toBe(false);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(rows(1001 - size).map((event) => event.id));
    },
  );

  it("keeps the remote older cursor when the returned page cannot enter the byte window", async () => {
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("current", "Current", 5)], next_before: "keep-place" })
      .mockResolvedValueOnce({ ...chatPageFields, events: [chatMessage("too-large", "x".repeat(2 * 1024 * 1024), 1)], next_before: "skipped-place" });
    useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    await useRemoteStore.getState().refreshActiveAgentChat();
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["current"]);
    expect(useRemoteStore.getState().chatNextBefore).toBe("keep-place");
    expect(useRemoteStore.getState().chatError).toContain("exceeds the visible window");
  });

  it("loads older remote chat pages only when requested", async () => {
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce({
        events: [chatMessage("newer-message", "Newest transcript", 85)],
        ...chatPageFields,
        next_before: "45",
      })
      .mockResolvedValueOnce({
        events: [chatMessage("older-message", "Older transcript", 45)],
        ...chatPageFields,
        next_before: null,
      })
      .mockResolvedValueOnce({
        events: [chatMessage("newer-message", "Newest transcript", 85)],
        ...chatPageFields,
        next_before: "45",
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
      activeAgentId: "agent-1",
      activeAgentViewMode: "chat",
    });

    await useRemoteStore.getState().refreshActiveAgentChat();

    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Newest transcript"]);
    expect(useRemoteStore.getState().chatHasOlder).toBe(true);
    expect(remoteClient.loadAgentChatPage).toHaveBeenLastCalledWith("agent-1", undefined, undefined, undefined, expect.any(AbortSignal), undefined, true, []);

    await useRemoteStore.getState().loadOlderActiveAgentChat();

    expect(remoteClient.loadAgentChatPage).toHaveBeenLastCalledWith("agent-1", "45", undefined, undefined, expect.any(AbortSignal));
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Older transcript", "Newest transcript"]);
    expect(useRemoteStore.getState().chatHasOlder).toBe(false);

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });

    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Older transcript", "Newest transcript"]);
    // A recent refresh cannot reopen an exhausted older-page cursor.
    expect(useRemoteStore.getState().chatHasOlder).toBe(false);
  });

  it("keeps an unbridged submission out of Remote Chat until the producer publishes it", async () => {
    const delivery = deferred<Awaited<ReturnType<typeof remoteClient.sendPrompt>>>();
    const capture = deferred<RemoteAgentChatPage>();
    const initial = { ...chatPageFields, events: [], next_before: null };
    vi.mocked(remoteClient.sendPrompt).mockReturnValue(delivery.promise);
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValue(capture.promise);
    useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat", chatPage: initial, chatEvents: [] });
    const sending = useRemoteStore.getState().sendPromptToActiveAgent("Inspect the sample");
    expect(remoteClient.sendPrompt).toHaveBeenCalledWith("agent-1", "Inspect the sample", "message", undefined, { chat_composer: true });
    expect(useRemoteStore.getState().sending).toBe(true);
    expect(useRemoteStore.getState().chatEvents).toEqual([]);

    delivery.resolve({
      ok: true, chat_event_id: `generated:${initial.conversation_id}:1`,
      chat_agent_id: "agent-1", chat_conversation_id: initial.conversation_id, chat_source_epoch: initial.source_epoch,
    });
    await Promise.resolve();
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    expect(useRemoteStore.getState().chatEvents).toEqual([]);

    const prompt = { ...chatMessage("captured-prompt", "Inspect the sample", 2), role: "user" as const };
    capture.resolve({ ...initial, events: [prompt], revision: "captured" });
    await sending;
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual([prompt.id]);
    expect(useRemoteStore.getState().sending).toBe(false);
  });

  it.each(["conversation_id", "source_epoch"] as const)("rejects a late submission acknowledgement after %s changes", async (field) => {
    const delivery = deferred<Awaited<ReturnType<typeof remoteClient.sendPrompt>>>();
    vi.mocked(remoteClient.sendPrompt).mockReturnValue(delivery.promise);
    const initialPage = { ...chatPageFields, events: [], next_before: null, source_epoch: "source-a" };
    const currentEvents = [chatMessage("current-message", "Current conversation", 3)];
    useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat", chatPage: initialPage });
    const sending = useRemoteStore.getState().sendPromptToActiveAgent("Previous conversation input");
    useRemoteStore.setState({ chatPage: { ...initialPage, [field]: "changed" }, chatEvents: currentEvents });
    delivery.resolve({ ok: true });
    await sending;
    expect(useRemoteStore.getState().chatEvents).toEqual(currentEvents);
    expect(remoteClient.loadAgentChatPage).not.toHaveBeenCalled();
    expect(useRemoteStore.getState().sending).toBe(false);
  });

  it("falls back to all agents when the remote watchlist endpoint is unavailable", async () => {
    vi.mocked(remoteClient.loadWatchlists).mockRejectedValue(new RemoteRequestError("not found", 404));

    await useRemoteStore.getState().load();

    expect(useRemoteStore.getState().watchlists).toEqual([]);
    expect(useRemoteStore.getState().teams).toEqual([]);
    expect(useRemoteStore.getState().activeWatchlistId).toBe("all");
  });
  it("settles an older page before a queued newest-page failure", async () => {
    vi.useFakeTimers();
    const older = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockReturnValueOnce(older.promise)
      .mockRejectedValueOnce(new RemoteRequestError("Remote request failed: 400", 400));
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatNextBefore: "20", chatHasOlder: true, chatEvents: [chatMessage("latest", "Latest reply", 21)],
      chatPage: { ...chatPageFields, events: [], next_before: "20" },
    });
    const olderRead = useRemoteStore.getState().loadOlderActiveAgentChat();
    const latestRead = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    older.resolve({ ...chatPageFields, events: [chatMessage("older", "Earlier reply", 1)], next_before: null });
    await Promise.all([olderRead, latestRead]);
    await vi.advanceTimersByTimeAsync(750);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply", "Latest reply"]);
    expect(useRemoteStore.getState().chatError).toBe("Remote request failed: 400");
    expect(useRemoteStore.getState().status).toBe("ready");
  });

  it("coalesces repeated status frames while the initial Chat read is pending", async () => {
    vi.useFakeTimers();
    const handlers: StatusStreamHandlers[] = [];
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close: vi.fn() } as unknown as WebSocket;
    });
    await useRemoteStore.getState().load();
    await Promise.resolve();
    const initial = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(initial.promise);
    useRemoteStore.setState({ activeAgentViewModesById: { "agent-1": "chat" } });
    const open = useRemoteStore.getState().openAgent("agent-1");
    for (let i = 0; i < 3; i += 1) {
      handlers[0]?.onAgents([{
        session_id: "agent-1", session_name: "Alpha", agent_class: "Coder", provider: "codex",
        workspace: "<absolute-workspace-path>", status: "Processing", latest_text: null,
      }]);
      await vi.advanceTimersByTimeAsync(750);
    }
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    initial.resolve({ ...chatPageFields, events: [chatMessage("first", "First reply", 1)], next_before: null });
    await open;
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["First reply"]);
    await vi.advanceTimersByTimeAsync(750);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
  });

  it("ignores roster callbacks from a stream invalidated by a Chat auth failure", async () => {
    const handlers: StatusStreamHandlers[] = [];
    const close = vi.fn();
    vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
      handlers.push(nextHandlers);
      return { close } as unknown as WebSocket;
    });
    await useRemoteStore.getState().load();
    await Promise.resolve();
    useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError("expired", 401));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(close).toHaveBeenCalled();
    handlers[0]?.onAgents([]);
    expect(useRemoteStore.getState().status).toBe("session_expired");
  });

  it("expires Chat authentication when a received 401 body stalls through timeout", async () => {
    vi.useFakeTimers();
    try {
      const handlers: StatusStreamHandlers[] = [];
      const close = vi.fn();
      vi.mocked(remoteClient.openStatusStream).mockImplementation(async (nextHandlers) => {
        handlers.push(nextHandlers);
        return { close } as unknown as WebSocket;
      });
      await useRemoteStore.getState().load();
      await Promise.resolve();
      useRemoteStore.setState({ activeAgentId: "agent-1", activeAgentViewMode: "chat" });
      const actual = await vi.importActual<typeof import("./remoteClient")>("./remoteClient");
      vi.mocked(remoteClient.loadAgentChatPage).mockImplementationOnce(actual.remoteClient.loadAgentChatPage);
      let signal: AbortSignal | null | undefined;
      const response = new Response(null, { status: 401 });
      vi.spyOn(response, "json").mockImplementation(() => new Promise((_resolve, reject) => {
        signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
      }));
      vi.stubGlobal("fetch", vi.fn((_path: string, init?: RequestInit) => {
        signal = init?.signal;
        return Promise.resolve(response);
      }));
      const read = useRemoteStore.getState().refreshActiveAgentChat();
      await vi.advanceTimersByTimeAsync(60_000);
      await read;
      expect(useRemoteStore.getState().status).toBe("session_expired");
      expect(close).toHaveBeenCalled();
      handlers[0]?.onAgents([]);
      expect(useRemoteStore.getState().status).toBe("session_expired");
    } finally {
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  it("retains connected Chat and retries after a received successful body is interrupted", async () => {
    const actual = await vi.importActual<typeof import("./remoteClient")>("./remoteClient");
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementationOnce(actual.remoteClient.loadAgentChatPage);
    const response = new Response(null, { status: 200 });
    vi.spyOn(response, "json").mockRejectedValue(new TypeError("Private transport detail"));
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(response));
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [chatMessage("earlier", "Earlier reply", 1)],
    });
    try {
      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(useRemoteStore.getState().status).toBe("ready");
      expect(useRemoteStore.getState().chatLoading).toBe(false);
      expect(useRemoteStore.getState().chatError).toBe("Chat could not be loaded. Retry when the desktop is available.");
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply"]);

      vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce({
        ...chatPageFields, events: [chatMessage("recovered", "Recovered reply", 2)], next_before: null,
      });
      await useRemoteStore.getState().refreshActiveAgentChat();
      expect(useRemoteStore.getState().chatError).toBe("");
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply", "Recovered reply"]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("keeps Chat deadlines local, retains rows and allows a manual retry", async () => {
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [chatMessage("earlier", "Earlier reply", 1)],
    });
    for (const error of [new RemoteChatTimeoutError(), new RemoteRequestError("Request timeout", 408)]) {
      vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(error);
      await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
      expect(useRemoteStore.getState().status).toBe("ready");
      expect(useRemoteStore.getState().chatError).not.toBe("");
      expect(useRemoteStore.getState().chatLoading).toBe(false);
      expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply"]);
    }
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce({
      ...chatPageFields, events: [chatMessage("new", "Recovered reply", 2)], next_before: null,
    });
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().chatError).toBe("");
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply", "Recovered reply"]);
  });

  it("shows only safe failure stages and preserves revocation", async () => {
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat" });
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError(
      "Private diagnostic path", 400, "agent_chat_provenance_failed", "Private diagnostic path",
    ));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().chatError).toBe("Chat history ownership could not be verified. Retry to load Chat again.");
    expect(useRemoteStore.getState().chatError).not.toContain("Private diagnostic path");
    vi.mocked(remoteClient.loadAgentChatPage).mockRejectedValueOnce(new RemoteRequestError("revoked", 403, "device_revoked"));
    await useRemoteStore.getState().refreshActiveAgentChat();
    expect(useRemoteStore.getState().status).toBe("device_revoked");
  });

  it("cancels a closed view and ignores its success after the same agent reopens", async () => {
    vi.useFakeTimers();
    const first = deferred<RemoteAgentChatPage>();
    const reopened = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(first.promise).mockReturnValueOnce(reopened.promise);
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      activeAgentViewModesById: { "agent-1": "chat" },
    });
    const oldRead = useRemoteStore.getState().refreshActiveAgentChat();
    const oldSignal = vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.[4];
    void useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    useRemoteStore.getState().closeAgent({ syncHistory: false });
    expect(oldSignal?.aborted).toBe(true);
    const newRead = useRemoteStore.getState().openAgent("agent-1");
    first.resolve({ ...chatPageFields, events: [chatMessage("stale", "Stale reply", 1)], next_before: null });
    await oldRead;
    expect(useRemoteStore.getState().chatEvents).toEqual([]);
    expect(useRemoteStore.getState().chatLoading).toBe(true);
    reopened.resolve({ ...chatPageFields, events: [chatMessage("fresh", "Fresh reply", 2)], next_before: null });
    await newRead;
    await vi.advanceTimersByTimeAsync(1_000);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(useRemoteStore.getState().chatLoading).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Fresh reply"]);
  });

  it("waits for a latest-page read before loading older history", async () => {
    const latest = deferred<RemoteAgentChatPage>();
    const older = deferred<RemoteAgentChatPage>();
    vi.mocked(remoteClient.loadAgentChatPage).mockReturnValueOnce(latest.promise).mockReturnValueOnce(older.promise);
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat", chatNextBefore: "20", chatHasOlder: true,
    });
    const first = useRemoteStore.getState().refreshActiveAgentChat();
    const next = useRemoteStore.getState().loadOlderActiveAgentChat();
    const repeatedNext = useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(1);
    latest.resolve({ ...chatPageFields, events: [chatMessage("latest", "Latest reply", 21)], next_before: "20" });
    await first;
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(true);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    older.resolve({ ...chatPageFields, events: [chatMessage("older", "Earlier reply", 1)], next_before: null });
    await Promise.all([next, repeatedNext]);
    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(useRemoteStore.getState().chatLoadingOlder).toBe(false);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.text)).toEqual(["Earlier reply", "Latest reply"]);
  });

  it("uses ordinary canonical-only pages for remote older reads and recent refreshes", async () => {
    const recent = chatMessage("recent", "Initial recent", 2);
    const older = chatMessage("older", "Loaded older", 1);
    const refreshed = chatMessage("recent", "Refreshed recent", 2);
    const initial: RemoteAgentChatPage = {
      ...chatPageFields, revision: "canonical-r1", events: [recent], next_before: "canonical-before-1",
    };
    const olderPage: RemoteAgentChatPage = {
      ...chatPageFields, revision: "canonical-r2", events: [older], next_before: "canonical-before-2",
    };
    const recentPage: RemoteAgentChatPage = {
      ...chatPageFields, revision: "canonical-r3", events: [refreshed], next_before: "recent-frontier",
    };
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [recent], chatPage: initial, chatBrowsingOlder: false,
      chatNextBefore: initial.next_before, chatHasOlder: true,
    });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (_sessionId, before, revision) => {
      if (before === initial.next_before) return olderPage;
      if (revision === initial.revision) return recentPage;
      throw new Error("Unexpected canonical Chat page request");
    });

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.slice(0, 3))
      .toEqual(["agent-1", "canonical-before-1", undefined]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
    expect(useRemoteStore.getState().chatNextBefore).toBe("canonical-before-2");

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[1]?.slice(0, 3))
      .toEqual(["agent-1", undefined, "canonical-r1"]);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(["older", "recent"]);
    expect(useRemoteStore.getState().chatEvents.find((event) => event.id === "recent")?.text).toBe("Refreshed recent");
    expect(useRemoteStore.getState()).toMatchObject({
      chatBrowsingOlder: true, chatHasOlder: true, chatNextBefore: "canonical-before-2",
      chatPage: expect.objectContaining({ revision: "canonical-r3", next_before: "canonical-before-2" }),
      chatError: "",
    });
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.every((call) => call[5] === undefined)).toBe(true);
  });
  it("publishes the first complete canonical page after an empty remote bootstrap", async () => {
    const pending: RemoteAgentChatPage = {
      ...chatPageFields, conversation_id: null, generation: null, revision: "pending",
      events: [], next_before: null, progress: "projection_pending",
    };
    const first = chatMessage("first-canonical", "First complete reply", 1);
    const complete: RemoteAgentChatPage = {
      ...chatPageFields, revision: "canonical-ready", events: [first], next_before: "older-frontier",
    };
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [], chatPage: pending, chatBrowsingOlder: false,
      chatNextBefore: null, chatHasOlder: false,
    });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(complete);

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });

    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.slice(0, 3))
      .toEqual(["agent-1", undefined, undefined]);
    expect(useRemoteStore.getState()).toMatchObject({
      chatEvents: [first], chatPage: complete, chatBrowsingOlder: false,
      chatNextBefore: "older-frontier", chatHasOlder: true, chatError: "",
    });
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls[0]?.[5]).toBeUndefined();
  });  it("retains loaded native rows when a same-revision page omits native scope", async () => {
    const sourceRef = "source:agent-1:epoch:00000000000000000001:observation-a:0";
    const current = { ...chatMessage(sourceRef, "Loaded native row", 1), metadata: {
      chat_source_ref: sourceRef, chat_source_admission: "admission-1",
    } };
    const previous: RemoteAgentChatPage = {
      ...chatPageFields, source_epoch: "epoch", revision: "same-revision",
      events: [current], next_before: "saved-native-frontier",
    };
    const incomplete: RemoteAgentChatPage = {
      ...previous, source_epoch: null, events: [chatMessage("untrusted", "Untrusted replacement", 2)],
    };
    useRemoteStore.setState({
      status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [current], chatPage: previous, chatBrowsingOlder: true,
      chatNextBefore: previous.next_before, chatHasOlder: true,
    });
    vi.mocked(remoteClient.loadAgentChatPage).mockResolvedValueOnce(incomplete);

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });

    expect(useRemoteStore.getState()).toMatchObject({
      chatEvents: [current], chatPage: previous, chatBrowsingOlder: true,
      chatNextBefore: "saved-native-frontier", chatHasOlder: true,
      chatError: "Chat history could not be updated. Retry.",
    });
  });
  it("renews actual older-page cohorts through the remote store without moving the saved frontier", async () => {
    const h0Recent = actualProducerPage("loaded-long-pair-H0-recent-full");
    const h0Older = actualProducerPage("loaded-long-pair-H0-older-full");
    const h1Older = actualProducerPage("loaded-pair-H1-first-older-full");
    const h1Recent = actualProducerPage("loaded-pair-H1-recent-full");
    const initialEvents = applyChatPage([], h0Recent, "recent");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: initialEvents, chatPage: h0Recent, chatBrowsingOlder: false,
      chatNextBefore: h0Recent.next_before, chatHasOlder: h0Recent.next_before !== null });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (
      _sessionId, before, revision, _detail, _signal, revalidateIds,
    ) => {
      if (revalidateIds) {
        const prefix = revision === h0Older.revision
          ? "loaded-window-H0-older-batch-"
          : revision === h1Older.revision
            ? "loaded-window-H1-older-batch-"
            : revision === h1Recent.revision
              ? "loaded-window-H1-recent-batch-" : null;
        if (!prefix) throw new Error("Unexpected captured Chat renewal revision");
        return actualProducerBatch(prefix, revalidateIds);
      }
      if (before === h0Recent.next_before) return h0Older;
      if (before === h0Older.next_before) return h1Older;
      if (revision === h1Older.revision) return h1Recent;
      return h0Recent;
    });

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().chatPage?.revision).toBe(h0Older.revision);
    expect(useRemoteStore.getState().chatNextBefore).toBe(h0Older.next_before);
    const h0Batches = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h0Older.revision && call[5]);
    expect(h0Batches).toHaveLength(20);
    expect(h0Batches.reduce((count, call) => count + (call[5]?.length ?? 0), 0)).toBe(160);

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    expect(useRemoteStore.getState().chatPage?.revision).toBe(h1Older.revision);
    const olderFrontier = h1Older.next_before;
    expect(useRemoteStore.getState().chatNextBefore).toBe(olderFrontier);
    const h1OlderBatches = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h1Older.revision && call[5]);
    expect(h1OlderBatches).toHaveLength(30);
    expect(h1OlderBatches.reduce((count, call) => count + (call[5]?.length ?? 0), 0)).toBe(240);
    expect(h0Batches.length + h1OlderBatches.length).toBe(50);

    const loadedIds = useRemoteStore.getState().chatEvents.map((event) => event.id);
    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    const recentBatches = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h1Recent.revision && call[5]);
    expect(recentBatches).toHaveLength(30);
    expect(recentBatches.reduce((count, call) => count + (call[5]?.length ?? 0), 0)).toBe(240);
    expect(useRemoteStore.getState().chatNextBefore).toBe(olderFrontier);
    expect(useRemoteStore.getState().chatEvents.map((event) => event.id)).toEqual(loadedIds);
    const publicA = useRemoteStore.getState().chatEvents.find((event) =>
      Array.isArray(event.metadata.chat_display_member_ids) && event.metadata.chat_display_member_ids.length === 2);
    expect(publicA).toBeDefined();
    expect(useRemoteStore.getState().chatEvents).toContainEqual(expect.objectContaining({
      id: publicA?.id,
      metadata: expect.objectContaining({ chat_display_key: publicA?.id }),
    }));
  });

  it("holds the remote read slot through a captured older window and coalesces refresh demand", async () => {
    vi.useFakeTimers();
    const h0Recent = actualProducerPage("loaded-long-pair-H0-recent-full");
    const h0Older = actualProducerPage("loaded-long-pair-H0-older-full");
    const h1Older = actualProducerPage("loaded-pair-H1-first-older-full");
    const h1Recent = actualProducerPage("loaded-pair-H1-recent-full");
    const firstBatch = deferred<RemoteAgentChatPage>();
    let heldFirstBatch = false;
    const initialEvents = applyChatPage([], h0Recent, "recent");
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: initialEvents, chatPage: h0Recent, chatBrowsingOlder: false,
      chatNextBefore: h0Recent.next_before, chatHasOlder: h0Recent.next_before !== null });
    vi.mocked(remoteClient.loadAgentChatPage).mockImplementation(async (
      _sessionId, before, revision, _detail, _signal, revalidateIds,
    ) => {
      if (revalidateIds) {
        if (revision === h0Older.revision) {
          return actualProducerBatch("loaded-window-H0-older-batch-", revalidateIds);
        }
        if (revision === h1Older.revision) {
          return actualProducerBatch("loaded-window-H1-older-batch-", revalidateIds);
        }
        if (revision === h1Recent.revision) {
          if (!heldFirstBatch) { heldFirstBatch = true; return firstBatch.promise; }
          return actualProducerBatch("loaded-window-H1-recent-batch-", revalidateIds);
        }
        throw new Error("Unexpected captured Chat renewal revision");
      }
      if (before === h0Recent.next_before) return h0Older;
      if (before === h0Older.next_before) return h1Older;
      if (revision === h1Older.revision) return h1Recent;
      return h0Recent;
    });

    await useRemoteStore.getState().loadOlderActiveAgentChat();
    await useRemoteStore.getState().loadOlderActiveAgentChat();
    const priorEvents = useRemoteStore.getState().chatEvents;
    const olderFrontier = useRemoteStore.getState().chatNextBefore;
    const renewal = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    for (let turn = 0; turn < 10 && !vi.mocked(remoteClient.loadAgentChatPage).mock.calls.some((call) =>
      call[2] === h1Recent.revision && call[5]); turn += 1) {
      await Promise.resolve();
    }
    const callsWhileRenewalWaits = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.length;
    const firstRequest = vi.mocked(remoteClient.loadAgentChatPage).mock.calls.find((call) =>
      call[2] === h1Recent.revision && call[5]);
    expect(firstRequest?.[5]).toBeDefined();

    const queued = useRemoteStore.getState().refreshActiveAgentChat({ background: true });
    expect(vi.mocked(remoteClient.loadAgentChatPage)).toHaveBeenCalledTimes(callsWhileRenewalWaits);
    expect(useRemoteStore.getState()).toMatchObject({ chatEvents: priorEvents, chatNextBefore: olderFrontier,
      chatPage: expect.objectContaining({ revision: h1Older.revision }) });

    firstBatch.resolve(actualProducerBatch("loaded-window-H1-recent-batch-", firstRequest![5]!));
    await renewal;
    await queued;
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h0Older.revision && call[5])).toHaveLength(20);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h1Older.revision && call[5])).toHaveLength(30);
    expect(vi.mocked(remoteClient.loadAgentChatPage).mock.calls.filter((call) =>
      call[2] === h1Recent.revision && call[5])).toHaveLength(30);
    expect(useRemoteStore.getState().chatNextBefore).toBe(olderFrontier);
  });
  it("keeps the remote window and frontier when source renewal lacks its full acknowledgment", async () => {
    vi.useFakeTimers();
    const sourceRef = "source:agent-1:epoch:00000000000000000001:observation-a:0";
    const current = { ...chatMessage(sourceRef, "Loaded row", 1), metadata: {
      chat_source_ref: sourceRef, chat_source_admission: "admission-1",
    } };
    const previous = { ...chatPageFields, source_epoch: "epoch", revision: "old-revision",
      events: [current], next_before: "saved-older-frontier" };
    const changed = { ...previous, revision: "new-revision", reset: true };
    useRemoteStore.setState({ status: "ready", activeAgentId: "agent-1", activeAgentViewMode: "chat",
      chatEvents: [current], chatPage: previous, chatBrowsingOlder: true, chatNextBefore: previous.next_before,
      chatHasOlder: true });
    vi.mocked(remoteClient.loadAgentChatPage)
      .mockResolvedValueOnce(changed)
      .mockResolvedValueOnce({ ...changed, reset: false, revalidated_ids: null });

    await useRemoteStore.getState().refreshActiveAgentChat({ background: true });

    expect(remoteClient.loadAgentChatPage).toHaveBeenCalledTimes(2);
    expect(useRemoteStore.getState()).toMatchObject({
      chatEvents: [current], chatPage: previous, chatNextBefore: "saved-older-frontier",
      chatHasOlder: true, chatBrowsingOlder: true,
      chatError: "Chat history could not be updated. Retry.",
    });
  });

});

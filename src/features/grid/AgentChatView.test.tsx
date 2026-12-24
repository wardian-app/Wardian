import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Image } from "@tauri-apps/api/image";
import { open } from "@tauri-apps/plugin-dialog";
import { readImage, writeImage, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChatEvent, AgentChatPage, AgentConfig, AgentModelSelectionUpdateResult } from "../../types";
import { WARDIAN_FILE_PATH_MIME } from "../../utils/fileDrop";
import { AppShell } from "../../layout/AppShell";
import type { WorkbenchNavigationService } from "../workbench/navigationService";
import { AgentChatView } from "./AgentChatView";
import { chatPageInvokeFixture } from "../../test/chatPageTestFixture";
import { actualProducerBatch, actualProducerPage } from "../../test/chatRevalidationTestFixture";
import { coldSourcePreviewIdentityFixture, previewGenerationRolloverFixture, previewIdentityFixture } from "../../../e2e/fixtures/chatPreviewIdentity";

/** Opens collapsed turn-work summaries already rendered; safe under fake timers. */
function openTurnWork() {
  for (const button of Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid="chat-turn-work-summary"] > button[aria-expanded="false"]'))) {
    fireEvent.click(button);
  }
}

/** Opens every collapsed turn-work summary so its step rows render. */
async function expandTurnWork() {
  await waitFor(() => expect(document.querySelector('[data-testid="chat-turn-work-summary"]')).not.toBeNull());
  for (const button of Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid="chat-turn-work-summary"] > button[aria-expanded="false"]'))) {
    fireEvent.click(button);
  }
}


const markdownWork = vi.hoisted(() => vi.fn());
vi.mock("react-markdown", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-markdown")>();
  return { ...actual, default: (props: Parameters<typeof actual.default>[0]) => {
    markdownWork(props.children);
    return <actual.default {...props} />;
  } };
});

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  readImage: vi.fn(),
  writeImage: vi.fn(),
  writeText: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/api/image", () => ({
  Image: { fromPath: vi.fn() },
}));

const invokeMock = chatPageInvokeFixture(vi.mocked(invoke));
const listenMock = vi.mocked(listen);
const imageFromPathMock = vi.mocked(Image.fromPath);
const openMock = vi.mocked(open);
const readImageMock = vi.mocked(readImage);
const writeImageMock = vi.mocked(writeImage);
const writeTextMock = vi.mocked(writeText);

function renderWithNavigation(content: ReactNode, navigation: WorkbenchNavigationService) {
  return render(
    <AppShell
      titlebar={null}
      leftRail={null}
      leftPane={null}
      mainContent={content}
      roster={null}
      navigation={navigation}
    />,
  );
}

function chatNavigation() {
  return {
    open: vi.fn(() => "files-surface"),
    open_transient: vi.fn(() => "files-surface"),
    pin_transient: vi.fn(),
    open_to_side: vi.fn(() => "files-side-surface"),
  } as unknown as WorkbenchNavigationService;
}

const ownedDeferreds = new Set<{ promise: Promise<unknown>; reject: (reason?: unknown) => void }>();

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  const owned = { promise, reject };
  ownedDeferreds.add(owned);
  // Observe unused fixture replies too. Rejecting one during cleanup is an
  // actual mock backend settlement, not cancellation of production IPC.
  void promise.then(() => ownedDeferreds.delete(owned), () => ownedDeferreds.delete(owned));
  return { promise, reject, resolve };
}

async function settleOwnedDeferreds() {
  await act(async () => {
    const pending = [...ownedDeferreds];
    for (const reply of pending) reply.reject(new Error("Unused controlled reply at test cleanup"));
    await Promise.allSettled(pending.map((reply) => reply.promise));
    // Join real adapter returns and their pool finally callbacks. Never reset
    // production ownership or label a still-running backend read cancelled.
    await Promise.allSettled(invokeMock.mock.results.flatMap((result) =>
      result.type === "return" && result.value instanceof Promise ? [result.value] : []));
  });
  expect(ownedDeferreds.size).toBe(0);
}

const event = (overrides: Partial<AgentChatEvent>): AgentChatEvent => ({
  id: "event-1",
  session_id: "agent-1",
  provider: "codex",
  kind: "message",
  role: "assistant",
  text: null,
  title: null,
  status: null,
  turn_id: null,
  source: null,
  command: null,
  exit_code: null,
  path: null,
  language: null,
  created_at: null,
  sequence: null,
  metadata: {},
  ...overrides,
});

function olderReadPage(overrides: Partial<AgentChatPage> = {}): AgentChatPage {
  return {
    session_id: "agent-1", conversation_id: "conversation", generation: "generation",
    source_epoch: "fixture-source-epoch", revision: "saved-revision", events: [], next_before: "saved-before",
    unchanged: false, reset: false, progress: "indexing", aliases: [], removed_ids: [], detail: null,
    bytes_read: 16097, records_decoded: 7,
    ...overrides,
  };
}

describe("AgentChatView", () => {
  it("leaves the fast read slot to visible cards and catches up on reveal", async () => {
    vi.useFakeTimers();
    const reads: string[] = [];
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve([]);
      const session = (args as { sessionId: string }).sessionId;
      reads.push(session);
      return Promise.resolve(olderReadPage({ session_id: session, progress: "ready", next_before: null,
        events: [event({ id: session, session_id: session, text: session })] }));
    });
    const cards = (visible: boolean) => <>
      <AgentChatView sessionId="resident" presentationVisible={visible} readOnly deferModelDiscovery />
      <AgentChatView sessionId="active" readOnly deferModelDiscovery />
    </>;
    const view = render(cards(true));
    await act(async () => {});
    reads.length = 0;
    const announce = () => {
      for (const [name, handle] of listenMock.mock.calls) {
        if (name !== "chat-archive-changed") continue;
        for (const id of ["resident", "active"]) handle({ event: name, id: 1, payload: id });
      }
    };
    announce();
    view.rerender(cards(false));
    await act(async () => { await vi.advanceTimersByTimeAsync(150); });
    announce();
    await act(async () => { await vi.advanceTimersByTimeAsync(150); });
    expect(reads).toEqual(["active", "active"]);
    view.rerender(cards(true));
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(reads).toEqual(["active", "active", "resident"]);
  });

  it("renders scoped archive appends ahead of the next poll, including during an older snapshot", async () => {
    vi.useFakeTimers();
    const first = olderReadPage({ progress: "ready", next_before: null,
      events: [event({ id: "first", text: "Initial report" })] });
    const stale = deferred<AgentChatPage>();
    let reads = 0;
    const latest = { ...first, revision: "next", events: [...first.events, event({ id: "new", text: "Fresh reply" })] };
    invokeMock.mockImplementation((command) => {
      if (command !== "load_agent_chat_page") return Promise.resolve([]);
      reads++;
      return reads === 2 ? stale.promise : Promise.resolve(reads === 1 ? first : latest);
    });
    render(<AgentChatView sessionId="agent-1" readOnly deferModelDiscovery />);
    await act(async () => {});
    const appended = (id: string) => listenMock.mock.calls.find(([name]) => name === "chat-archive-changed")
      ?.[1]({ event: "chat-archive-changed", id: 1, payload: id });
    const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    appended("other");
    await advance(500);
    expect(reads).toBe(1);
    appended("agent-1");
    await advance(150);
    expect(reads).toBe(2);
    for (let i = 0; i < 8; i++) appended("agent-1");
    await advance(150);
    expect(reads).toBe(2);
    stale.resolve({ ...first, unchanged: true, events: [] });
    await advance(10);
    expect(screen.getByText("Fresh reply")).toBeVisible();
    expect(reads).toBe(3);
  });

  it.each(["watch", "cold-native"])("switches a %s legacy preview once, preserving shared expansion through canonical closure", async (source) => {
    vi.useFakeTimers();
    const fixture = previewIdentityFixture("agent-1");
    const native = coldSourcePreviewIdentityFixture("agent-1");
    const { closed } = fixture;
    const { legacy, provisional, canonical } = source === "watch" ? fixture
      : { legacy: native.cold, provisional: native.bridge, canonical: native.canonical };
    let current = legacy;
    invokeMock.mockImplementation((command) => Promise.resolve(command === "load_agent_chat_page" ? current : []));
    const view = render(<AgentChatView sessionId="agent-1" provider="codex" refreshIntervalMs={100} readOnly deferModelDiscovery />);
    const anchorKey = legacy.events[0].id;
    const geometry = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect");
    try {
      await act(async () => {});
      openTurnWork();
      expect(screen.queryByTestId("chat-committed-turn")).toBeNull();
      expect(screen.queryByTestId("chat-work-group")).toBeNull();

      const scroll = screen.getByTestId("agent-chat-scroll-region");
      Object.defineProperty(scroll, "scrollHeight", { configurable: true,
        get: () => scroll.querySelector('[data-testid="chat-committed-turn"]') ? 1_200 : 1_000 });
      Object.defineProperty(scroll, "clientHeight", { configurable: true, value: 200 });
      geometry.mockImplementation(function (this: HTMLElement) {
        if (this === scroll) return new DOMRect(0, 0, 300, 200);
        if (this.dataset.chatRowKey === anchorKey || this.dataset.chatAnchorKey === anchorKey) {
          const documentTop = this.closest('[data-testid="chat-committed-turn"]') ? 940 : 870;
          return new DOMRect(0, documentTop - scroll.scrollTop, 300, 40);
        }
        return new DOMRect();
      });
      scroll.scrollTop = 800;
      fireEvent.scroll(scroll);

      current = provisional;
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      const section = screen.getByTestId("chat-committed-turn");
      expect(screen.queryByTestId("chat-work-group")).toBeNull();
      expect(screen.getByRole("button", { name: /^Working for 12s Run focused tests$/ })).toHaveAttribute("aria-expanded", "true");
      const anchor = section.querySelector("[data-chat-anchor-key]");
      expect(anchor).toHaveAttribute("data-chat-anchor-key", anchorKey);
      expect(anchor?.getBoundingClientRect().top).toBe(70);
      expect(screen.queryByText(/All 42 tests passed/)).toBeNull();
      for (const next of [canonical, closed]) {
        current = next;
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
        expect(screen.getByTestId("chat-committed-turn")).toBe(section);
        expect(screen.queryByTestId("chat-turn-work-summary")).toBeNull();
      }
      expect(screen.getByRole("button", { name: "Worked for 12s" })).toHaveAttribute("aria-expanded", "true");
      expect(screen.getByText("All 42 tests passed.")).toBeVisible();
    } finally {
      geometry.mockRestore();
      view.unmount();
    }
  });

  it("holds the bound transcript and anchor through two indexing reads and a successor admission", async () => {
    vi.useFakeTimers();
    const { legacy, provisional, pending, replacement, loss } = previewGenerationRolloverFixture("agent-1");
    let current = legacy;
    invokeMock.mockImplementation((command) => Promise.resolve(command === "load_agent_chat_page" ? current : []));
    const view = render(<AgentChatView sessionId="agent-1" provider="codex" refreshIntervalMs={100} readOnly deferModelDiscovery />);
    const geometry = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect");
    const poll = async (page: AgentChatPage) => {
      current = page;
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    };
    try {
      await act(async () => {});
      openTurnWork();
      expect(screen.queryByTestId("chat-committed-turn")).toBeNull();
      expect(screen.getByTestId("chat-turn-work-summary")).toHaveAttribute("data-expanded", "true");

      await poll(provisional);
      const section = screen.getByTestId("chat-committed-turn");
      const anchorKey = legacy.events[0].id;
      const scroll = screen.getByTestId("agent-chat-scroll-region");
      Object.defineProperty(scroll, "scrollHeight", { configurable: true, value: 1_200 });
      Object.defineProperty(scroll, "clientHeight", { configurable: true, value: 200 });
      geometry.mockImplementation(function (this: HTMLElement) {
        if (this === scroll) return new DOMRect(0, 0, 300, 200);
        if (this.dataset.chatAnchorKey === anchorKey) {
          const documentTop = scroll.dataset.chatPageScope?.includes("successor-bridge") ? 410 : 370;
          return new DOMRect(0, documentTop - scroll.scrollTop, 300, 40);
        }
        return new DOMRect();
      });
      scroll.scrollTop = 300;
      fireEvent.scroll(scroll);

      for (const page of [...pending, replacement]) {
        await poll(page);
        expect(screen.getAllByTestId("chat-committed-turn")).toEqual([section]);
        expect(screen.queryByTestId("chat-turn-work-summary")).toBeNull();
        const anchor = section.querySelector("[data-chat-anchor-key]");
        expect(anchor).toHaveAttribute("data-chat-anchor-key", anchorKey);
        expect(anchor?.getBoundingClientRect().top).toBe(70);
        expect(scroll.scrollTop).toBe(page === replacement ? 340 : 300);
      }
      expect(scroll.getAttribute("data-chat-page-scope")).toContain("successor-bridge");
      await poll(loss);
      expect(screen.queryByTestId("chat-committed-turn")).toBeNull();
    } finally {
      geometry.mockRestore();
      view.unmount();
    }
  });

  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    listenMock.mockResolvedValue(() => {});
    imageFromPathMock.mockReset();
    openMock.mockReset();
    readImageMock.mockReset();
    writeImageMock.mockReset();
    writeTextMock.mockReset();
  });

  afterEach(async () => {
    try {
      await settleOwnedDeferreds();
    } finally {
      cleanup();
      vi.useRealTimers();
    }
  });

  it("exposes the actually admitted page and rendered member identity without replacing a null source epoch", async () => {
    const page = olderReadPage({ source_epoch: null, progress: "ready", next_before: null,
      events: [event({ id: "original-member", text: "Scope-bound readable body",
        metadata: { chat_display_member_ids: ["original-member", "second-member"] } })] });
    invokeMock.mockImplementation((command) => Promise.resolve(command === "load_agent_chat_page" ? page : []));
    render(<AgentChatView sessionId="agent-1" readOnly deferModelDiscovery refreshIntervalMs={60_000} />);
    const body = await screen.findByText("Scope-bound readable body");
    expect(JSON.parse(screen.getByTestId("agent-chat-scroll-region").getAttribute("data-chat-page-scope")!))
      .toEqual({ session: "agent-1", conversation: "conversation", generation: "generation", epoch: null,
        revision: "saved-revision", admission: null });
    expect(JSON.parse(body.closest("[data-chat-row-identity]")!.getAttribute("data-chat-row-identity")!))
      .toEqual({ id: "original-member", members: ["original-member", "second-member"] });
  });

  it("blocks every mutating Chat action on read-only surfaces while history remains readable", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([event({
        id: "approval-required", kind: "approval", title: "Approval required",
        text: "Requesting permission", status: "action_required", sequence: 1,
      })]);
      if (command === "list_provider_model_catalog") return Promise.resolve({
        provider: "codex", models: [{ id: "model-b", display_name: "Model B", effort_options: ["low", "high"], default_effort: "low", is_default: false }],
        refresh_error: null,
      });
      return Promise.reject(new Error(`Unexpected read-only mutation: ${command}`));
    });
    const agent = { session_name: "Alpha", agent_class: "Coder", provider: "codex" };
    const view = render(<AgentChatView sessionId="agent-1" agent={agent} status="Processing" readOnly />);

    expect(await screen.findByText("Approval required")).toBeInTheDocument();
    const approval = screen.getByRole("button", { name: "Send approval response y: Yes" });
    expect(approval).toBeDisabled();
    fireEvent.click(approval);
    const message = screen.getByRole("textbox", { name: "Message agent" });
    expect(message).toBeDisabled();
    fireEvent.change(message, { target: { value: "Do not send" } });
    fireEvent.keyDown(message, { key: "Enter" });
    expect(screen.getByRole("button", { name: "Attach files" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Choose model" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Choose model" }));
    const action = screen.getByRole("button", { name: "Interrupt agent" });
    expect(action).toBeDisabled();
    fireEvent.click(action);
    fireEvent.submit(message.closest("form")!);
    view.rerender(<AgentChatView sessionId="agent-1" agent={agent} status="Processing" readOnly />);
    fireEvent.change(message, { target: { value: "" } });
    const interrupt = screen.getByRole("button", { name: "Interrupt agent" });
    expect(interrupt).toBeDisabled();
    fireEvent.click(interrupt);
    expect(invokeMock.mock.calls.every(([command]) => command === "load_agent_chat_page")).toBe(true);
  });

  it("preserves a draft through pause and explicit resume", async () => {
    invokeMock.mockResolvedValue([]);
    const view = render(<AgentChatView sessionId="agent-1" status="Idle" />);
    const message = screen.getByRole("textbox", { name: "Message agent" });
    fireEvent.change(message, { target: { value: "Unsubmitted draft" } });

    for (const status of ["Stop unconfirmed", "Paused"]) {
      view.rerender(<AgentChatView sessionId="agent-1" status={status} />);
      expect(message).toBeDisabled();
      expect(message).toHaveValue("Unsubmitted draft");
      fireEvent.submit(message.closest("form")!);
    }

    view.rerender(<AgentChatView sessionId="agent-1" status="Idle" />);
    expect(message).toBeEnabled();
    expect(message).toHaveValue("Unsubmitted draft");
    expect(invokeMock.mock.calls.every(([command]) => command === "load_agent_chat_page")).toBe(true);
  });

  it("lets an Off Codex agent edit a draft and requires a claim as soon as a runtime is known", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const attach = deferred<void>();
    invokeMock.mockImplementation((command) =>
      command === "update_chat_draft_presence" ? attach.promise : Promise.resolve([]));
    const agent: AgentConfig = {
      session_id: "agent-1", session_name: "Alpha", agent_class: "Coder",
      folder: "/workspace/alpha", provider: "codex", is_off: false,
    };
    const view = render(<AgentChatView sessionId="agent-1" agent={agent} status="Idle" deferModelDiscovery />);
    try {
      const input = screen.getByRole("textbox", { name: "Message agent" });
      expect(input).toBeDisabled();
      view.rerender(<AgentChatView
        sessionId="agent-1"
        agent={agent}
        status="Idle"
        deferModelDiscovery
        telemetry={{ session_id: "agent-1", runtime_generation: null, current_status: "Off" }}
      />);
      expect(input).toBeEnabled();
      fireEvent.change(input, { target: { value: "Unsubmitted draft" } });
      expect(invokeMock.mock.calls.every(([command]) => command === "load_agent_chat_page")).toBe(true);

      view.rerender(<AgentChatView
        sessionId="agent-1"
        agent={{ ...agent, is_off: true }}
        status="Off"
        deferModelDiscovery
        telemetry={{ session_id: "agent-1", runtime_generation: 7, current_status: "Off" }}
        />);
      expect(input).toBeDisabled();
      expect(input).toHaveValue("Unsubmitted draft");
      await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("update_chat_draft_presence",
        expect.objectContaining({ sessionId: "agent-1", runtimeGeneration: 7, attached: true })));
      await act(async () => { attach.resolve(); });
      expect(input).toBeEnabled();
      expect(input).toHaveValue("Unsubmitted draft");
    } finally {
      view.unmount();
      vi.unstubAllGlobals();
    }
  });

  it("defers history model discovery until keyboard activation and keeps normal model saves", async () => {
    const savedConfig: AgentConfig = {
      session_id: "agent-1", session_name: "Alpha", agent_class: "Coder",
      provider: "codex", folder: "/workspace", is_off: true, model: "model-b",
    };
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") return Promise.resolve({
        provider: "codex", refresh_error: null,
        models: [{ id: "model-b", display_name: "Model B", effort_options: [], is_default: false }],
      });
      if (command === "update_agent_model_selection") return Promise.resolve({
        config: savedConfig, live_application: "deferred", live_error: null,
      });
      return Promise.reject(new Error(`Unexpected history command: ${command}`));
    });
    const onAgentConfigUpdated = vi.fn();
    render(<AgentChatView sessionId="agent-1" agent={{ ...savedConfig, model: "saved-model" }}
      deferModelDiscovery onAgentConfigUpdated={onAgentConfigUpdated} />);
    const picker = screen.getByRole("button", { name: "Choose model" });
    expect(picker).toHaveTextContent("saved-model");
    fireEvent.focus(picker);
    expect(invokeMock).not.toHaveBeenCalledWith("list_provider_model_catalog", expect.anything());
    const user = userEvent.setup();
    picker.focus();
    await user.keyboard("{Enter}");
    await screen.findByRole("option", { name: "Model B" });
    expect(invokeMock).toHaveBeenCalledWith("list_provider_model_catalog", { provider: "codex", forceRefresh: false });
    await user.selectOptions(screen.getByLabelText("Model"), "model-b");
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("update_agent_model_selection", {
      sessionId: "agent-1", model: "model-b", reasoningEffort: null,
    }));
    expect(onAgentConfigUpdated).toHaveBeenCalledWith(savedConfig);
  });

  it("keeps deferred provider catalogs isolated when the session is rebound", async () => {
    const oldCatalog = deferred<unknown>();
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return (args as { provider: string }).provider === "codex" ? oldCatalog.promise : Promise.resolve({
          provider: "claude", models: [{ id: "claude-model", display_name: "New Claude model", effort_options: [], is_default: true }],
          refresh_error: null,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    const view = render(<AgentChatView key="agent-1" sessionId="agent-1"
      agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} deferModelDiscovery />);
    fireEvent.click(screen.getByRole("button", { name: "Choose model" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("list_provider_model_catalog", { provider: "codex", forceRefresh: false }));
    view.rerender(<AgentChatView key="agent-2" sessionId="agent-2"
      agent={{ session_name: "Beta", agent_class: "Coder", provider: "claude", model: "claude-model" }} deferModelDiscovery />);
    expect(screen.getByRole("button", { name: "Choose model" })).toHaveTextContent("claude-model");
    await act(async () => oldCatalog.resolve({
      provider: "codex", models: [{ id: "old-model", display_name: "Old Codex model", effort_options: [], is_default: true }], refresh_error: null,
    }));
    fireEvent.click(screen.getByRole("button", { name: "Choose model" }));
    expect(await screen.findByRole("option", { name: "New Claude model" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "Old Codex model" })).not.toBeInTheDocument();
  });

  it("loads and renders chat messages and activity blocks", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "message-1",
        kind: "message",
        role: "user",
        text: "Summarize the failing test.\n\n```ts\nexpect(result).toBe(true);\n```",
        sequence: 1,
      }),
      event({
        id: "activity-1",
        kind: "tool_call",
        title: "Read test output",
        command: "npm run test",
        text: "tests failed in AgentChatView",
        status: "running",
        sequence: 2,
      }),
    ]);

    const { container } = render(
      <AgentChatView
        sessionId="agent-1"
        agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }}
        status="Processing"
      />,
    );
    await expandTurnWork();

    expect(await screen.findByText("Summarize the failing test.")).toBeInTheDocument();
    expect(screen.getByText("expect(result).toBe(true);")).toBeInTheDocument();
    expect(screen.getByLabelText("user message")).toBeInTheDocument();
    expect(screen.queryByText("You")).not.toBeInTheDocument();
    expect(screen.queryByText("Agent")).not.toBeInTheDocument();
    expect(screen.queryByText("Assistant")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Output for Running npm run test", expanded: false }));
    expect(container.querySelector('code[data-language="shell"]')?.textContent).toContain("tests failed in AgentChatView");
    expect(invokeMock).toHaveBeenCalledWith("load_agent_chat_page", { sessionId: "agent-1", cursor: undefined, revision: undefined, detailRef: undefined, recentPreview: true, previewBackingIds: [] });
    expect(screen.queryByText("codex")).not.toBeInTheDocument();
    expect(screen.queryByText("Processing")).not.toBeInTheDocument();
    expect(screen.queryByText("Read-only")).not.toBeInTheDocument();
  });

  it("clears rendered transcript rows when the backend clears the agent terminal", async () => {
    let clearHandler: ((event: { payload?: { session_id?: string } }) => void) | null = null;
    listenMock.mockImplementation(async (eventName, handler) => {
      if (eventName === "agent-terminal-cleared") {
        clearHandler = handler as typeof clearHandler;
      }
      return () => {};
    });
    invokeMock.mockResolvedValueOnce([
      event({
        id: "message-before-clear",
        kind: "message",
        role: "assistant",
        text: "This answer belongs to the old session",
        sequence: 1,
      }),
    ]).mockResolvedValue([]);

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    expect(await screen.findByText("This answer belongs to the old session")).toBeInTheDocument();
    expect(clearHandler).toBeTruthy();

    act(() => {
      clearHandler?.({ payload: { session_id: "agent-1" } });
    });

    expect(screen.queryByText("This answer belongs to the old session")).not.toBeInTheDocument();
    expect(screen.getByText("Loading transcript...")).toBeInTheDocument();
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();
    expect(screen.queryByText("This answer belongs to the old session")).not.toBeInTheDocument();
  });

  it("forwards actual older-page renewal batches through the existing desktop IPC command", async () => {
    vi.useFakeTimers();
    const h0Recent = actualProducerPage("loaded-long-pair-H0-recent-full");
    const h0Older = actualProducerPage("loaded-long-pair-H0-older-full");
    const h1Older = actualProducerPage("loaded-pair-H1-first-older-full");
    const h1Recent = actualProducerPage("loaded-pair-H1-recent-full");
    const expectedFirstH0Ids = actualProducerPage("loaded-window-H0-older-batch-0").revalidated_ids ?? [];
    expect(expectedFirstH0Ids).toHaveLength(8);
    const firstH0Requests: Array<{ sessionId: unknown; cursor: unknown; revision: unknown; ids: unknown[] }> = [];
    const isRequestRecord = (value: unknown): value is Record<string, unknown> =>
      typeof value === "object" && value !== null && !Array.isArray(value) && !(value instanceof ArrayBuffer);
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = isRequestRecord(args) ? args : undefined;
      if (Array.isArray(request?.revalidateIds)) {
        const requestIds = request.revalidateIds;
        if (request.revision === h0Older.revision && firstH0Requests.length === 0) {
          firstH0Requests.push({ sessionId: request.sessionId, cursor: request.cursor,
            revision: request.revision, ids: requestIds });
        }
        const prefix = request.revision === h0Older.revision
          ? "loaded-window-H0-older-batch-"
          : request.revision === h1Older.revision
            ? "loaded-window-H1-older-batch-"
            : request.revision === h1Recent.revision
              ? "loaded-window-H1-recent-batch-" : null;
        if (!prefix) throw new Error("Unexpected captured Chat renewal revision");
        return Promise.resolve(actualProducerBatch(prefix, requestIds as string[]));
      }
      if (request?.cursor === h0Recent.next_before) return Promise.resolve(h0Older);
      if (request?.cursor === h0Older.next_before) return Promise.resolve(h1Older);
      if (request?.revision === h1Older.revision) return Promise.resolve(h1Recent);
      return Promise.resolve(h0Recent);
    });
    const view = render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60_000} readOnly deferModelDiscovery />);

    try {
      await act(async () => {});
      const stableOlderButton = screen.queryByRole("button", { name: "Load older transcript" });
      expect(stableOlderButton).toBeInTheDocument();
      if (!stableOlderButton) throw new Error("Load older transcript button was not rendered");
      expect(stableOlderButton).toBeEnabled();
      await act(async () => { fireEvent.click(stableOlderButton); });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(firstH0Requests).toHaveLength(1);
      expect(firstH0Requests[0]).toMatchObject({ sessionId: "agent-1", cursor: undefined, revision: h0Older.revision });
      expect(new Set(firstH0Requests[0]?.ids)).toEqual(new Set(expectedFirstH0Ids));
      expect(invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && args.revision === h0Older.revision
          && Array.isArray(args.revalidateIds))).toHaveLength(20);
      expect(stableOlderButton).toBeEnabled();
      expect(invokeMock).toHaveBeenCalledWith("load_agent_chat_page", expect.objectContaining({
        sessionId: "agent-1", cursor: h0Recent.next_before,
      }));
      await act(async () => { fireEvent.click(stableOlderButton); });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && args.revision === h1Older.revision
          && Array.isArray(args.revalidateIds))).toHaveLength(30);
      expect(stableOlderButton).toBeEnabled();
      const cursorCalls = invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && typeof args.cursor === "string");
      expect(cursorCalls).toHaveLength(2);
      expect(cursorCalls[1]?.[1]).toMatchObject({ sessionId: "agent-1", cursor: h0Older.next_before });

      const h0Batches = invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && args.revision === h0Older.revision
          && Array.isArray(args.revalidateIds));
      const h1OlderBatches = invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && args.revision === h1Older.revision
          && Array.isArray(args.revalidateIds));
      expect(h0Batches).toHaveLength(20);
      expect(h0Batches.reduce((count, [, args]) =>
        count + (isRequestRecord(args) && Array.isArray(args.revalidateIds) ? args.revalidateIds.length : 0), 0)).toBe(160);
      expect(h1OlderBatches).toHaveLength(30);
      expect(h1OlderBatches.reduce((count, [, args]) =>
        count + (isRequestRecord(args) && Array.isArray(args.revalidateIds) ? args.revalidateIds.length : 0), 0)).toBe(240);
      expect(h0Batches.length + h1OlderBatches.length).toBe(50);
      await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(invokeMock.mock.calls.filter(([name, args]) =>
        name === "load_agent_chat_page" && isRequestRecord(args) && args.revision === h1Recent.revision
          && Array.isArray(args.revalidateIds))).toHaveLength(30);
      expect(stableOlderButton).toBeEnabled();
    } finally {
      view.unmount();
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });
  it("does not restore stale transcript rows when a pre-clear load resolves after clear", async () => {
    let clearHandler: ((event: { payload?: { session_id?: string } }) => void) | null = null;
    const load = deferred<AgentChatEvent[]>();
    listenMock.mockImplementation(async (eventName, handler) => {
      if (eventName === "agent-terminal-cleared") {
        clearHandler = handler as typeof clearHandler;
      }
      return () => {};
    });
    invokeMock.mockReturnValueOnce(load.promise).mockResolvedValue([]);

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    expect(clearHandler).toBeTruthy();
    act(() => {
      clearHandler?.({ payload: { session_id: "agent-1" } });
    });

    // Clear retires the response authority while the original physical read settles.
    expect(invokeMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      load.resolve([
        event({
          id: "message-before-clear",
          kind: "message",
          role: "assistant",
          text: "This stale answer should stay hidden",
          sequence: 1,
        }),
      ]);
    });

    expect(screen.queryByText("This stale answer should stay hidden")).not.toBeInTheDocument();
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();
  });

  it("releases a cleared submission and prevents its late completion from unlocking a newer send", async () => {
    let clearHandler: ((event: { payload?: { session_id?: string } }) => void) | null = null;
    listenMock.mockImplementation(async (eventName, handler) => {
      if (eventName === "agent-terminal-cleared") clearHandler = handler as typeof clearHandler;
      return () => {};
    });
    const first = deferred<void>();
    const second = deferred<void>();
    let deliveries = 0;
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") { deliveries += 1; return deliveries === 1 ? first.promise : second.promise; }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });
    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    await screen.findByText("No chat transcript yet");
    const input = screen.getByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Old input" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(deliveries).toBe(1));
    expect(input).toBeEnabled();
    expect(screen.getByRole("button", { name: "Sending message" })).toBeDisabled();
    act(() => { clearHandler?.({ payload: { session_id: "agent-1" } }); });
    await waitFor(() => expect(screen.getByRole("button", { name: "Send message" })).toBeEnabled());
    fireEvent.change(input, { target: { value: "New input" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(deliveries).toBe(2));
    await act(async () => { first.resolve(undefined); });
    expect(input).toBeEnabled();
    expect(screen.getByRole("button", { name: "Sending message" })).toBeDisabled();
    expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
    await act(async () => { second.resolve(undefined); });
    await waitFor(() => expect(input).not.toBeDisabled());
    expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
    expect(input).toHaveValue("");
  });

  it("hides routine status lifecycle rows covered by the card header", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "status-processing",
        kind: "status",
        role: null,
        text: "processing",
        title: "Status",
        status: "processing",
        metadata: { log_source: "active_agent_log_path", provider_log: true, raw_type: "task_complete" },
        sequence: 1,
      }),
      event({
        id: "status-idle",
        kind: "status",
        role: null,
        text: "idle",
        title: "Status",
        status: "idle",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();
    expect(screen.queryByText(/Status:/)).not.toBeInTheDocument();
    expect(screen.queryByText(/active_agent_log_path/)).not.toBeInTheDocument();
    expect(screen.queryByText(/task_complete/)).not.toBeInTheDocument();
  });

  it("keeps exceptional status rows visible", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "status-failed",
        kind: "status",
        role: null,
        text: "failed",
        title: "Status",
        status: "failed",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("failed")).toBeInTheDocument();
  });

  it("hides action-required status cue rows while keeping approval activity actionable", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "status-action-required",
        kind: "status",
        role: null,
        text: "action required",
        title: "Status",
        status: "action_required",
        sequence: 1,
      }),
      event({
        id: "approval-required",
        kind: "approval",
        role: null,
        title: "Approval required",
        text: "Do you want to proceed?",
        status: "action_required",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Approval required")).toBeInTheDocument();
    expect(screen.getByText("Action required. Choose a response or type below.")).toBeInTheDocument();
    expect(screen.queryByText("Status:")).not.toBeInTheDocument();
    expect(screen.queryByText("action required")).not.toBeInTheDocument();
  });

  it("shows a subtle working indicator while processing before visible work starts", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "user-before-thinking",
        kind: "message",
        role: "user",
        text: "Draft a concise reply.",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" status="Processing" />);

    expect(await screen.findByText("Draft a concise reply.")).toBeInTheDocument();
    expect(screen.getByText("Working...")).toBeInTheDocument();
  });

  it("renders the working ellipsis as inline animated period glyphs", async () => {
    invokeMock.mockResolvedValue([]);

    render(<AgentChatView sessionId="agent-1" status="Processing" />);

    const workingRow = await screen.findByLabelText("agent working");
    expect(within(workingRow).getByText("Working...")).toHaveClass("sr-only");

    const animatedDots = within(workingRow).getByTestId("thinking-dots");
    expect(animatedDots).toHaveTextContent("...");
    expect(animatedDots).toHaveClass("wardian-thinking-dots");
    expect(animatedDots).not.toHaveClass("wardian-thinking-dots-frame");

    const dotGlyphs = animatedDots.querySelectorAll(".wardian-thinking-dot");
    expect(dotGlyphs).toHaveLength(3);
    dotGlyphs.forEach((dot) => expect(dot).toHaveTextContent("."));
  });

  it("shows the current command in the working header while the tool runs", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "user-before-tool",
        kind: "message",
        role: "user",
        text: "Run the tests.",
        sequence: 1,
      }),
      event({
        id: "running-tool",
        kind: "tool_call",
        title: "Run command",
        command: "npm run test",
        status: "running",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" status="Processing" />);
    await expandTurnWork();

    expect(screen.getByRole("button", { name: "Working Running npm run test", expanded: true })).toBeVisible();
    expect(screen.queryByLabelText("agent working")).toBeNull();
  });

  it("hides empty running tool placeholders", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "tool-running",
        kind: "tool_call",
        role: null,
        title: "function_call",
        status: "running",
        sequence: 1,
      }),
      event({
        id: "message-after-tool",
        kind: "message",
        role: "assistant",
        text: "Tool finished.",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Tool finished.")).toBeInTheDocument();
    expect(screen.queryByText("function_call")).not.toBeInTheDocument();
    expect(screen.queryByText("running")).not.toBeInTheDocument();
  });

  it("shows running function calls when a tool name is available", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "tool-running",
        kind: "tool_call",
        role: null,
        title: "function_call",
        status: "running",
        metadata: { raw_type: "function_call", tool_name: "shell_command" },
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    expect(await screen.findByText("shell_command")).toBeInTheDocument();
    expect(screen.queryByText("running")).toBeNull();
  });

  it("renders approval events as warning activity", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "approval-required",
        kind: "approval",
        role: null,
        title: "Approval required",
        text: "Requesting permission for:\nGet-ChildItem -Path include",
        command: "Get-ChildItem -Path include",
        status: "action_required",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Approval required")).toBeInTheDocument();
    expect(screen.getAllByText("Get-ChildItem -Path include").length).toBeGreaterThan(0);
    expect(screen.getByText("Action required. Choose a response or type below.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send approval response y: Yes" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send approval response n: No" })).toBeInTheDocument();
  });

  it("makes a settled approval inert so its choices cannot answer a later prompt", async () => {
    // Approval choices submit their value as an ordinary prompt. An old
    // approval left actionable would send a bare "y" into whatever the agent
    // is doing now, so only the pending one stays live.
    invokeMock.mockResolvedValue([
      event({
        id: "approval-answered",
        kind: "approval",
        title: "Approval required",
        text: "Requesting permission for:\nrm -rf build",
        status: "succeeded",
        sequence: 1,
      }),
      event({ id: "assistant-1", kind: "message", role: "assistant", text: "Cleaned the build.", sequence: 2 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByTestId("chat-approval-notice")).toHaveTextContent(
      "This request is no longer awaiting a response.",
    );
    const staleChoice = screen.getByRole("button", { name: "Past approval choice y: Yes" });
    expect(staleChoice).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Send approval response y: Yes" })).toBeNull();
  });

  it("keeps only the newest approval live when several are in the transcript", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "approval-old",
        kind: "approval",
        title: "First request",
        text: "Requesting permission for:\nread config",
        status: "succeeded",
        sequence: 1,
      }),
      event({
        id: "approval-current",
        kind: "approval",
        title: "Second request",
        text: "Requesting permission for:\nwrite config",
        status: "action_required",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    await screen.findByText("Second request");
    const notices = screen.getAllByTestId("chat-approval-notice");
    expect(notices[0]).toHaveTextContent("This request is no longer awaiting a response.");
    expect(notices[1]).toHaveTextContent("Action required. Choose a response or type below.");
    expect(screen.getByRole("button", { name: "Send approval response y: Yes" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Past approval choice y: Yes" })).toBeDisabled();
  });

  it("submits numbered approval choices through the provider submit command", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") {
        return Promise.resolve([
          event({
            id: "approval-required",
            kind: "approval",
            role: null,
            title: "Bash",
            text: [
              "Requesting permission for: cargo test -p Wardian",
              "",
              "Do you want to proceed?",
              "> 1. Yes",
              "  2. Yes, and always allow in this conversation for commands that start with",
              "     'cargo test'",
              "  3. No",
            ].join("\n"),
            command: "cargo test -p Wardian",
            status: "action_required",
            sequence: 1,
          }),
        ]);
      }
      if (command === "submit_prompt_to_agent") {
        expect(args).toEqual({ chatComposer: true, sessionId: "agent-1", prompt: "2" });
        return Promise.resolve(undefined);
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Action Required" />);

    const allowButton = await screen.findByRole("button", {
      name: /Send approval response 2: Yes, and always allow/,
    });
    fireEvent.click(allowButton);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "2",
    }));
    await waitFor(() => expect(allowButton).not.toBeDisabled());
    expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
  });

  it("groups adjacent work events and surfaces changed files", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "tool-call",
        kind: "tool_call",
        role: null,
        title: "Edit file",
        command: "apply_patch",
        text: "Updating chat rows",
        path: "src/features/grid/AgentChatView.tsx",
        sequence: 1,
      }),
      event({
        id: "tool-result",
        kind: "tool_result",
        role: null,
        title: "Patch applied",
        text: "Success",
        metadata: { changed_files: ["src/features/grid/activityBlocks.ts"] },
        status: "succeeded",
        sequence: 2,
      }),
      event({
        id: "assistant-message",
        kind: "message",
        role: "assistant",
        text: "Done.",
        sequence: 3,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    expect(await screen.findByText("Edited src/features/grid/AgentChatView.tsx")).toBeInTheDocument();
    expect(screen.queryByText("Work log")).not.toBeInTheDocument();
    expect(screen.getByText("Patch applied")).toBeVisible();
    expect(screen.getByTitle("src/features/grid/activityBlocks.ts")).toBeVisible();
    expect(screen.getByText("Done.")).toBeInTheDocument();
  });

  it("shows every step in a larger batch after one expansion", async () => {
    invokeMock.mockResolvedValue([
      event({ id: "tool-1", kind: "tool_call", title: "Read file", text: "reading", sequence: 1 }),
      event({ id: "tool-2", kind: "tool_result", title: "Read output", text: "content", sequence: 2 }),
      event({ id: "tool-3", kind: "tool_call", title: "Search files", text: "rg AgentChatView", sequence: 3 }),
      event({ id: "tool-4", kind: "tool_result", title: "Search output", text: "Search failed", status: "failed", sequence: 4 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const list = screen.getByTestId("chat-turn-work-summary");
    expect(within(list).getByRole("button", { name: "Worked 1 failed step", expanded: true })).toBeVisible();
    expect(within(list).queryByTestId("chat-work-group")).toBeNull();
    expect(Array.from(list.querySelectorAll("[data-step-key]"), (step) => step.getAttribute("data-step-key")))
      .toEqual(["tool-1", "tool-2", "tool-3", "tool-4"]);
    expect(within(list).getByText("Read file")).toBeVisible();
    expect(within(list).getByText("Search output")).toBeVisible();
  });

  it("shows a single exec command as a compact row by default", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "exec-call-1",
        kind: "tool_call",
        title: "exec_command_begin",
        command: "npm test -- chat",
        status: "running",
        metadata: { raw_type: "exec_command_begin" },
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const summary = await screen.findByText("Ran npm test -- chat");
    expect(summary).toBeVisible();
    expect(summary).not.toHaveTextContent("exec command begin");
    expect(summary).not.toHaveTextContent("No activity content");
  });

  it("surfaces concrete shell commands inside grouped work logs", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "shell-call-1",
        kind: "tool_call",
        title: "shell_command",
        command: "Get-ChildItem src/features/grid",
        status: "running",
        metadata: { raw_type: "function_call", tool_name: "shell_command" },
        sequence: 1,
      }),
      event({
        id: "shell-call-2",
        kind: "tool_call",
        title: "shell_command",
        command: "cargo test -p Wardian commands::terminal::tests",
        status: "running",
        metadata: { raw_type: "function_call", tool_name: "shell_command" },
        sequence: 2,
      }),
      event({
        id: "shell-result-1",
        kind: "tool_result",
        title: "Tool result",
        text: "commands::terminal::tests passed",
        status: "succeeded",
        exit_code: 0,
        sequence: 3,
      }),
      event({
        id: "shell-call-3",
        kind: "tool_call",
        title: "shell_command",
        command: "npm run test -- src/features/grid/AgentChatView.test.tsx",
        status: "running",
        metadata: { raw_type: "function_call", tool_name: "shell_command" },
        sequence: 4,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const article = screen.getByTestId("chat-turn-work-summary");

    expect(within(article).getByText("Ran Get-ChildItem src/features/grid")).toBeInTheDocument();
    expect(within(article).getByText("Ran cargo test -p Wardian commands::terminal::tests")).toBeInTheDocument();
    expect(within(article).getByText("Ran npm run test -- src/features/grid/AgentChatView.test.tsx")).toBeInTheDocument();
    expect(within(article).queryAllByText("running")).toHaveLength(0);
  });

  it("hides empty successful tool result rows in grouped work logs", async () => {
    invokeMock.mockResolvedValue([
      event({ id: "call-1", kind: "tool_call", title: "shell_command", command: "git status --short --branch", sequence: 1 }),
      event({ id: "result-1", kind: "tool_result", title: "Tool result", status: "succeeded", exit_code: 0, sequence: 2 }),
      event({ id: "call-2", kind: "tool_call", title: "shell_command", command: "git log -1 --oneline --decorate", sequence: 3 }),
      event({ id: "result-2", kind: "tool_result", title: "Tool result", status: "succeeded", exit_code: 0, sequence: 4 }),
      event({ id: "call-3", kind: "tool_call", title: "shell_command", command: "npm run docs:build", sequence: 5 }),
      event({ id: "result-3", kind: "tool_result", title: "Tool result", status: "succeeded", exit_code: 0, text: "build complete", sequence: 6 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const article = screen.getByTestId("chat-turn-work-summary");


    expect(within(article).getByText("Ran git status --short --branch")).toBeInTheDocument();
    expect(within(article).getByText("Ran git log -1 --oneline --decorate")).toBeInTheDocument();
    expect(within(article).getByText("Ran npm run docs:build")).toBeInTheDocument();
    expect(within(article).queryAllByText("Tool result")).toHaveLength(0);
    expect(within(article).queryAllByText("Exit code: 0")).toHaveLength(0);
  });

  it("copies merged result metadata from individual command rows", async () => {
    writeTextMock.mockResolvedValue(undefined);
    invokeMock.mockResolvedValue([
      event({
        id: "call-1",
        kind: "tool_call",
        title: "shell_command",
        command: "git status --short --branch",
        text: "## docs/chat-markdown-renderer-spec...origin/main [ahead 9]",
        sequence: 1,
      }),
      event({
        id: "result-1",
        kind: "tool_result",
        title: "Tool result",
        status: "succeeded",
        exit_code: 0,
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const activityArticle = screen.getByRole("button", { name: "Output for Ran git status --short --branch" });
    fireEvent.contextMenu(activityArticle);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy activity output" }));

    await waitFor(() =>
      expect(writeTextMock).toHaveBeenLastCalledWith(
        [
          "shell_command - succeeded - exit 0 - 3 lines",
          "$ git status --short --branch",
          "",
          "## docs/chat-markdown-renderer-spec...origin/main [ahead 9]",
          "Diagnostics",
          "Tool result - succeeded - exit 0",
        ].join("\n"),
      ),
    );
  });

  it("renders diff stats and todo tools as specialized activity", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "patch-tool",
        kind: "tool_result",
        title: "apply_patch",
        text: "diff --git a/src/App.tsx b/src/App.tsx\n+added\n-removed",
        language: "diff",
        sequence: 1,
      }),
      event({
        id: "todo-tool",
        kind: "tool_result",
        title: "todowrite",
        text: "- [x] Inspect transcript\n- [ ] Add lazy rows",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    fireEvent.click(screen.getByRole("button", { name: "Output for apply_patch" }));
    fireEvent.click(screen.getByRole("button", { name: "Output for todowrite" }));
    const diffPanel = await screen.findByTestId("tool-diff-panel");
    expect(diffPanel).toHaveTextContent("1 file");
    // Scoped to the panel: the turn change card reports the same counts for the
    // same patch, so an unscoped query now matches both.
    expect(within(diffPanel).getByText("+1")).toBeInTheDocument();
    expect(within(diffPanel).getByText("-1")).toBeInTheDocument();
    expect(screen.getByTestId("tool-todo-list")).toHaveTextContent("Inspect transcript");
    expect(screen.getByTestId("tool-todo-list")).toHaveTextContent("Add lazy rows");
  });

  it("renders a Claude edit from its structured tool input rather than a path chip", async () => {
    // The provider emits no patch text for Edit; the change lives entirely in
    // metadata.tool_input, which the transcript used to discard.
    invokeMock.mockResolvedValue([
      event({
        id: "edit-tool",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 1,
        metadata: {
          tool_name: "Edit",
          file_path: "src/features/grid/workLogPresentation.ts",
          tool_input: {
            file_path: "src/features/grid/workLogPresentation.ts",
            old_string: "const WORK_GROUP_MIN_ENTRIES = 4;",
            new_string: "const WORK_GROUP_MIN_ENTRIES = 2;",
          },
        },
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    fireEvent.click(screen.getByRole("button", { name: "Output for Edited src/features/grid/workLogPresentation.ts" }));
    const panel = await screen.findByTestId("tool-structured-edit");
    expect(panel).toHaveTextContent("Before/after");
    expect(panel).toHaveTextContent("+1");
    expect(panel).toHaveTextContent("-1");
    expect(panel).toHaveTextContent("const WORK_GROUP_MIN_ENTRIES = 4;");
    expect(panel).toHaveTextContent("const WORK_GROUP_MIN_ENTRIES = 2;");
    // The panel already names the file, so the redundant chip row is gone.
    expect(screen.queryByText("Changed files")).toBeNull();
  });

  it("summarizes what a turn changed after the turn's last row", async () => {
    invokeMock.mockResolvedValue([
      event({ id: "user-1", kind: "message", role: "user", text: "Tighten the limits.", sequence: 1 }),
      event({
        id: "edit-1",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 2,
        metadata: {
          tool_name: "Edit",
          tool_input: { file_path: "src/a.ts", old_string: "one\ntwo", new_string: "ONE\nTWO" },
        },
      }),
      event({
        id: "edit-2",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 3,
        metadata: {
          tool_name: "Edit",
          tool_input: { file_path: "docs/b.md", old_string: "old", new_string: "new" },
        },
      }),
      event({ id: "assistant-1", kind: "message", role: "assistant", text: "Done.", sequence: 4 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    const card = await screen.findByTestId("turn-change-card");
    expect(card).toHaveTextContent("2 changed files");
    expect(within(card).getByRole("group", { name: "3 additions, 3 deletions" })).toBeInTheDocument();
    // Small change sets open on their own rather than hiding behind a header.
    expect(card).toHaveAttribute("data-expanded", "true");
    expect(within(card).getByTestId("turn-change-files")).toHaveTextContent("a.ts");
    expect(within(card).getByTestId("turn-change-files")).toHaveTextContent("b.md");
    expect(card).not.toHaveTextContent("Reported by the agent, not a working-tree diff.");

    const summary = within(card).getByRole("button", { name: /2 changed files/ });
    const actions = within(card).getByRole("button", { name: "Change summary actions" });
    expect(summary).not.toHaveAttribute("aria-haspopup");
    fireEvent.click(summary);
    expect(summary).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(actions);
    expect(actions).toHaveAttribute("aria-expanded", "true");
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByRole("menuitem", { name: "Copy changed file paths" })).toHaveFocus();
  });

  it("says how many files the headline counts cover when the turn mixes evidence", async () => {
    // A path-only record contributes a placeholder zero, so summing every file
    // presented the exact edit's counts as though they covered the write too.
    invokeMock.mockResolvedValue([
      event({ id: "user-1", kind: "message", role: "user", text: "Rewrite the config.", sequence: 1 }),
      event({
        id: "edit-1",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 2,
        metadata: {
          tool_name: "Edit",
          tool_input: { file_path: "src/a.ts", old_string: "one", new_string: "ONE" },
        },
      }),
      event({
        id: "write-1",
        kind: "tool_call",
        title: "Write",
        status: "running",
        sequence: 3,
        metadata: {
          tool_name: "Write",
          tool_input: { file_path: "src/b.ts", content: "fresh contents" },
        },
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    const card = await screen.findByTestId("turn-change-card");
    expect(card).toHaveTextContent("2 changed files");
    expect(
      within(card).getByRole("group", { name: "1 additions, 1 deletions, across 1 of 2 files" }),
    ).toBeInTheDocument();
    expect(card).not.toHaveTextContent("in 1 of 2");
  });

  it("keeps each change card after its own assistant response", async () => {
    invokeMock.mockResolvedValue([
      event({ id: "user-1", kind: "message", role: "user", text: "Update the first file.", sequence: 1 }),
      event({
        id: "edit-1",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 2,
        metadata: { tool_name: "Edit", tool_input: { file_path: "src/first.ts", old_string: "one", new_string: "ONE" } },
      }),
      event({ id: "assistant-1", kind: "message", role: "assistant", text: "First file done.", sequence: 3 }),
      event({ id: "user-2", kind: "message", role: "user", text: "Update the second file.", sequence: 4 }),
      event({
        id: "edit-2",
        kind: "tool_call",
        title: "Edit",
        status: "running",
        sequence: 5,
        metadata: { tool_name: "Edit", tool_input: { file_path: "src/second.ts", old_string: "two", new_string: "TWO" } },
      }),
      event({ id: "assistant-2", kind: "message", role: "assistant", text: "Second file done.", sequence: 6 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    const firstAssistant = await screen.findByText("First file done.");
    const secondUser = screen.getByText("Update the second file.");
    const secondAssistant = screen.getByText("Second file done.");
    const cards = screen.getAllByTestId("turn-change-card");
    expect(cards).toHaveLength(2);
    expect(firstAssistant.compareDocumentPosition(cards[0]) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(cards[0].compareDocumentPosition(secondUser) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(secondAssistant.compareDocumentPosition(cards[1]) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("collapses a wide turn change set to a scope preview", async () => {
    const edits = ["src/a.ts", "src/b.ts", "src/c.ts", "docs/d.md", "tests/e.test.ts", "scripts/f.mjs"].map(
      (path, index) =>
        event({
          id: `edit-${index}`,
          kind: "tool_call",
          title: "Edit",
          status: "running",
          sequence: index + 2,
          metadata: {
            tool_name: "Edit",
            tool_input: { file_path: path, old_string: "old", new_string: "new" },
          },
        }),
    );
    invokeMock.mockResolvedValue([
      event({ id: "user-1", kind: "message", role: "user", text: "Sweep the repo.", sequence: 1 }),
      ...edits,
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    const card = await screen.findByTestId("turn-change-card");
    expect(card).toHaveTextContent("6 changed files");
    expect(card).toHaveAttribute("data-expanded", "false");
    // Files sort by path first, then the preview takes one per top-level scope,
    // so it reads docs/scripts/src rather than three files from src.
    const preview = within(card).getByTestId("turn-change-preview");
    expect(preview).toHaveTextContent("d.md");
    expect(preview).toHaveTextContent("f.mjs");
    expect(preview).toHaveTextContent("a.ts");
    expect(preview).not.toHaveTextContent("b.ts");
    expect(preview).toHaveTextContent("+3 more");

    await userEvent.click(within(card).getByRole("button", { name: /6 changed files/ }));
    expect(within(card).getByTestId("turn-change-files")).toHaveTextContent("c.ts");
  });

  it("does not summarize a turn that only talked", async () => {
    invokeMock.mockResolvedValue([
      event({ id: "user-1", kind: "message", role: "user", text: "What does this do?", sequence: 1 }),
      event({ id: "assistant-1", kind: "message", role: "assistant", text: "It sorts events.", sequence: 2 }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    await screen.findByText("It sorts events.");
    expect(screen.queryByTestId("turn-change-card")).toBeNull();
  });

  it("renders a Write call as new contents without claiming the file is new", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "write-tool",
        kind: "tool_call",
        title: "Write",
        status: "running",
        sequence: 1,
        metadata: {
          tool_name: "Write",
          tool_input: { file_path: "docs/specs/new-spec.md", content: "# Spec\n\nBody" },
        },
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    fireEvent.click(screen.getByRole("button", { name: "Output for Edited docs/specs/new-spec.md" }));
    const panel = await screen.findByTestId("tool-structured-edit");
    expect(panel).toHaveTextContent("New contents");
    expect(panel).toHaveTextContent("+3");
    // The write states what the file now holds, never what it replaced, so a
    // "-0" here would assert the file had been empty.
    expect(panel).not.toHaveTextContent("-0");
    expect(panel).toHaveTextContent("replaced contents");
  });

  it("computes diff stats from full content while rendering a collapsed preview", async () => {
    const longDiff = [
      "diff --git a/src/one.ts b/src/one.ts",
      "+one added",
      "-one removed",
      ...Array.from({ length: 42 }, (_, index) => ` context ${index}`),
      "diff --git a/src/two.ts b/src/two.ts",
      "+two added",
      "-two removed",
    ].join("\n");

    invokeMock.mockResolvedValue([
      event({
        id: "large-diff",
        kind: "tool_result",
        title: "apply_patch",
        text: longDiff,
        language: "diff",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    fireEvent.click(screen.getByRole("button", { name: "Output for apply_patch" }));
    const panel = await screen.findByTestId("tool-diff-panel");
    expect(panel).toHaveTextContent("2 files");
    expect(within(panel).getByText("+2")).toBeInTheDocument();
    expect(within(panel).getByText("-2")).toBeInTheDocument();
    expect(within(panel).queryByText("two added")).not.toBeInTheDocument();

    // The turn card splits the same patch per file rather than totalling it.
    const changeCard = screen.getByTestId("turn-change-card");
    expect(changeCard).toHaveTextContent("2 changed files");
    expect(within(changeCard).getByText("one.ts")).toBeInTheDocument();
    expect(within(changeCard).getByText("two.ts")).toBeInTheDocument();
  });

  it("lazy-loads older transcript rows on demand", async () => {
    invokeMock.mockResolvedValue(
      Array.from({ length: 85 }, (_, index) =>
        event({
          id: `message-${index + 1}`,
          kind: "message",
          role: "assistant",
          text: `message ${index + 1}`,
          sequence: index + 1,
        }),
      ),
    );

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("message 85")).toBeInTheDocument();
    expect(screen.queryByText("message 1")).not.toBeInTheDocument();
    const scroll = screen.getByTestId("agent-chat-scroll-region");
    expect(scroll.style.overflowAnchor).toBe("none");

    fireEvent.click(screen.getByRole("button", { name: "Load older transcript" }));

    expect(await screen.findByText("message 1")).toBeInTheDocument();
    // The bottom of a loaded Older window is still a reading position.
    fireEvent.scroll(scroll);
    expect(scroll.style.overflowAnchor).toBe("");
  });

  it("keeps a turn's collapsed work and its answer in place when older steps of that turn load", async () => {
    const pending = deferred<AgentChatPage>();
    const work = (id: string, sequence: number) => event({ id, sequence, kind: "tool_result", role: "tool",
      title: "Tool result", status: "succeeded", text: `Full output ${id}
Visible second line`, exit_code: 0 });
    const current = [work("visible-one", 2), work("visible-two", 3), event({ id: "answer", sequence: 4, text: "Following answer" })];
    invokeMock.mockImplementation((command, args) => command !== "load_agent_chat_page" ? Promise.resolve(undefined)
      : (args as Record<string, unknown> | undefined)?.cursor ? pending.promise : Promise.resolve(olderReadPage({ events: current, progress: "ready" })));
    render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60000} />);
    await screen.findByText("Following answer");
    const scroll = screen.getByTestId("agent-chat-scroll-region");
    const workRow = scroll.querySelector<HTMLElement>('[data-chat-row-key="turn-work:visible-two"]')!;
    const answer = scroll.querySelector<HTMLElement>('[data-chat-row-key="answer"]')!;
    expect(within(workRow).getByRole("button", { name: "Earlier work", expanded: false })).toBeVisible();
    expect(screen.queryByText(/Full output visible-one/)).toBeNull();
    fireEvent.click(within(workRow).getByRole("button", { name: /Earlier work/ }));
    const firstStep = within(workRow).getAllByRole("button", { name: "Output for Output", expanded: false });
    expect(firstStep).toHaveLength(2);
    fireEvent.click(firstStep[0]);
    expect(await within(workRow).findByText(/Full output visible-one/)).toBeVisible();
    scroll.getBoundingClientRect = () => new DOMRect(0, 0, 300, 600);
    scroll.querySelectorAll<HTMLElement>("[data-chat-row-key], [data-chat-inner-row-key]").forEach((element, index) => {
      element.getBoundingClientRect = () => new DOMRect(0, 20 + index * 40, 300, 40);
    });
    // The older page reveals this turn's prompt, which would otherwise rekey the row.
    fireEvent.scroll(scroll);
    await act(async () => pending.resolve(olderReadPage({ events: [event({ id: "prompt", sequence: 0, role: "user", text: "Run the checks" }), work("older", 1)],
      progress: "ready", next_before: null })));
    expect(screen.getByText("Run the checks")).toBeInTheDocument();
    expect(scroll.querySelector('[data-chat-row-key="turn-work:visible-two"]')).toBe(workRow);
    expect(scroll.querySelector('[data-chat-row-key="answer"]')).toBe(answer);
    expect(within(workRow).getByRole("button", { name: "Worked" })).toHaveAttribute("aria-expanded", "true");
    expect(within(workRow).getAllByRole("button", { name: "Output for Output" })).toHaveLength(3);
    expect(firstStep[0]).toHaveAttribute("aria-expanded", "true");
    expect(within(workRow).getByText(/Full output visible-one/)).toBeVisible();
  });

  it.each([true, false])("preserves the answer through backfill and follows new tail only at bottom (%s)", async (atBottom) => {
    vi.useFakeTimers();
    const answer = event({ id: "answer", text: "Recent answer" });
    const history = event({ id: "history", text: "Earlier captured message" });
    const tail = event({ id: "tail", text: "New tail message" });
    const pages = [[answer], [history, answer], [history, answer, tail]];
    let read = 0;
    invokeMock.mockImplementation((command) => Promise.resolve(command === "load_agent_chat_page"
      ? olderReadPage({ events: pages[read] ?? pages[pages.length - 1], revision: String(++read), next_before: null })
      : undefined));
    await act(async () => { render(<AgentChatView sessionId="agent-1" refreshIntervalMs={3_000} />); });
    const scroll = screen.getByTestId("agent-chat-scroll-region");
    const row = screen.getByText("Recent answer").closest<HTMLElement>("[data-chat-row-key]")!;
    scroll.getBoundingClientRect = () => new DOMRect(0, 0, 300, 200);
    Object.defineProperty(scroll, "clientHeight", { configurable: true, value: 200 });
    Object.defineProperty(scroll, "scrollHeight", { configurable: true,
      get: () => 300 + scroll.querySelectorAll("[data-chat-row-key]").length * 100 });
    // Match browser clamping and derive row geometry from actual DOM order.
    let top = 0;
    Object.defineProperty(scroll, "scrollTop", { configurable: true, get: () => top,
      set: (value: number) => { top = Math.max(0, Math.min(value, scroll.scrollHeight - scroll.clientHeight)); } });
    const rows = () => Array.from(scroll.querySelectorAll<HTMLElement>("[data-chat-row-key]"));
    row.getBoundingClientRect = () => new DOMRect(0, 300 + rows().indexOf(row) * 100 - top, 300, 100);
    scroll.scrollTop = atBottom ? 200 : 180;
    fireEvent.scroll(scroll);
    const answerOffset = row.getBoundingClientRect().top;

    await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
    expect(rows().map((node) => node.dataset.chatRowKey)).toEqual(["history", "answer"]);
    expect(rows()[1]).toBe(row);
    expect(row.getBoundingClientRect().top).toBe(answerOffset);

    await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
    expect(screen.getByText("New tail message")).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(atBottom ? 400 : 280);
  });

  it.each([
    { gap: 0, reflow: 0, scrollAway: 0 },
    { gap: 20, reflow: 0, scrollAway: 0 },
    { gap: 0, reflow: 20, scrollAway: 0 },
    { gap: 20, reflow: -20, scrollAway: 0 },
    { gap: 0, reflow: 20, scrollAway: 100 },
  ])("preserves scroll through viewport contraction ($gap px above the tail, $reflow px of reflow, $scrollAway px scrolled up)",
    async ({ gap, reflow, scrollAway }) => {
      const originalObserver = globalThis.ResizeObserver;
      const observers = new Map<Element, () => void>();
      globalThis.ResizeObserver = class {
        constructor(private readonly callback: ResizeObserverCallback) {}
        observe(target: Element) {
          observers.set(target, () => this.callback([], this));
        }
        unobserve(target: Element) { observers.delete(target); }
        disconnect() {}
      };
      try {
        invokeMock.mockImplementation(async (command) => command === "load_agent_chat_page"
          ? olderReadPage({ progress: "ready", next_before: null, events: [event({ text: "Recent answer" })] })
          : undefined);
        render(<AgentChatView sessionId="agent-1" />);
        await screen.findByText("Recent answer");
        const scroll = screen.getByTestId("agent-chat-scroll-region");
        let width = 800;
        let height = 827;
        let extent = 15_138;
        let top = extent - height;
        Object.defineProperties(scroll, {
          clientWidth: { get: () => width },
          clientHeight: { get: () => height },
          scrollHeight: { get: () => extent },
          scrollTop: {
            get: () => top,
            set: (value: number) => { top = Math.min(value, scroll.scrollHeight - height); },
          },
        });
        act(() => observers.get(scroll)?.());
        top -= gap;
        fireEvent.scroll(scroll);
        height = 791;
        if (reflow) width -= 40;
        extent += reflow;
        top -= scrollAway;
        fireEvent.scroll(scroll);
        act(() => observers.get(scroll)?.());
        const expected = gap || scrollAway ? 15_138 - 827 - gap - scrollAway : extent - height;
        expect(scroll.scrollTop).toBe(expected);
      } finally {
        globalThis.ResizeObserver = originalObserver;
      }
    },
  );

  it("follows a loaded message when the same commit removes the working row", async () => {
    const detail = deferred<AgentChatPage>();
    const recent = olderReadPage({ progress: "ready", next_before: null, events: [
      event({ id: "clipped", text: "Clipped message", metadata: { chat_detail_ref: "body:clipped" } }),
      event({ id: "answer", text: "Recent answer" }),
    ] });
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== "load_agent_chat_page") return undefined;
      return (args as Record<string, unknown> | undefined)?.detailRef ? detail.promise : recent;
    });
    let setIdle!: () => void;
    function TestChat() {
      const [status, setStatus] = useState("Processing");
      setIdle = () => setStatus("Idle");
      return <AgentChatView sessionId="agent-1" status={status} refreshIntervalMs={60_000} />;
    }
    render(<TestChat />);
    const clipped = await screen.findByText("Clipped message");
    expect(screen.getByRole("article", { name: "agent working" })).toBeInTheDocument();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("load_agent_chat_page", expect.objectContaining({ detailRef: "body:clipped" })));
    const row = clipped.closest<HTMLElement>("[data-chat-row-key]")!;
    const scroll = screen.getByTestId("agent-chat-scroll-region");
    scroll.getBoundingClientRect = () => new DOMRect(0, 0, 300, 200);
    Object.defineProperty(scroll, "clientHeight", { value: 200 });
    Object.defineProperty(scroll, "scrollHeight", { get: () => screen.queryByText("Complete message") ? 1_080 : 500 });
    let top = 300;
    Object.defineProperty(scroll, "scrollTop", {
      get: () => top,
      set: (value: number) => { top = Math.min(value, scroll.scrollHeight - scroll.clientHeight); },
    });
    row.getBoundingClientRect = () => new DOMRect(0, 270 - top, 300, 100);

    await act(async () => {
      detail.resolve({ ...recent, events: [], detail: { event_id: "clipped", text: "Complete message", complete: true, next: null } });
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      setIdle();
    });

    expect(screen.queryByRole("article", { name: "agent working" })).not.toBeInTheDocument();
    expect(screen.getByText("Complete message")).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(880);
  });

  it("allows another older scroll after a failed read and preserves the prepended viewport", async () => {
    const firstOlder = deferred<AgentChatPage>();
    const secondOlder = deferred<AgentChatPage>();
    const recent = event({ id: "recent-row", text: "recent row", sequence: 2 });
    const older = event({ id: "older-row", text: "older row", sequence: 1 });
    const loadOlder = vi.fn().mockReturnValueOnce(firstOlder.promise).mockReturnValueOnce(secondOlder.promise);
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = args as Record<string, unknown> | undefined;
      return request?.cursor ? loadOlder(request.cursor) : Promise.resolve(olderReadPage({ events: [recent] }));
    });

    render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60000} />);
    await screen.findByText("recent row");
    const scroll = screen.getByTestId("agent-chat-scroll-region");
    const row = scroll.querySelector<HTMLElement>("[data-chat-row-key]")!;
    vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
      top: (screen.queryByText("older row") ? 530 : 230) - scroll.scrollTop,
      bottom: (screen.queryByText("older row") ? 550 : 250) - scroll.scrollTop,
    } as DOMRect));
    scroll.scrollTop = 100;
    fireEvent.scroll(scroll);
    fireEvent.scroll(scroll);
    expect(loadOlder).toHaveBeenCalledTimes(1);
    await act(async () => firstOlder.reject(new Error("Older read failed")));
    expect(scroll.scrollTop).toBe(100);
    expect(screen.getByRole("button", { name: "Load older transcript" })).toBeEnabled();

    fireEvent.scroll(scroll);
    expect(loadOlder).toHaveBeenCalledTimes(2);
    expect(loadOlder).toHaveBeenNthCalledWith(2, "saved-before");
    // The reader continues to move while the retry is pending.
    scroll.scrollTop = 185;
    fireEvent.scroll(scroll);
    await act(async () => secondOlder.resolve(olderReadPage({ events: [older], next_before: null, progress: "ready" })));
    expect(screen.getByText("older row")).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(485);
  });

  it("retains older demand through an empty indexing page and preserves the prepended viewport", async () => {
    const firstOlder = deferred<AgentChatPage>();
    const secondOlder = deferred<AgentChatPage>();
    const recent = event({ id: "recent-row", text: "recent row", sequence: 2 });
    const older = event({ id: "older-row", text: "older row", sequence: 1 });
    const loadOlder = vi.fn().mockReturnValueOnce(firstOlder.promise).mockReturnValueOnce(secondOlder.promise);
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = args as Record<string, unknown> | undefined;
      return request?.cursor ? loadOlder(request.cursor) : Promise.resolve(olderReadPage({ events: [recent] }));
    });
    vi.useFakeTimers();
    try {
      await act(async () => { render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60000} />); });
      expect(screen.getByText("recent row")).toBeInTheDocument();
      const scroll = screen.getByTestId("agent-chat-scroll-region");
      const row = scroll.querySelector<HTMLElement>("[data-chat-row-key]")!;
      vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
        top: screen.queryByText("older row") ? 350 : 50,
        bottom: screen.queryByText("older row") ? 370 : 70,
      } as DOMRect));
      scroll.scrollTop = 100;
      await act(async () => { fireEvent.scroll(scroll); fireEvent.scroll(scroll); });
      expect(loadOlder).toHaveBeenCalledOnce();
      expect(loadOlder).toHaveBeenNthCalledWith(1, "saved-before");
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();
      await act(async () => firstOlder.resolve(olderReadPage()));
      expect(scroll.scrollTop).toBe(100);
      expect(screen.queryByText("older row")).not.toBeInTheDocument();
      expect(loadOlder).toHaveBeenCalledOnce();
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();

      await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
      expect(loadOlder).toHaveBeenCalledOnce();
      expect(invokeMock).toHaveBeenLastCalledWith("load_agent_chat_page", expect.objectContaining({
        sessionId: "agent-1", cursor: undefined, revision: "saved-revision",
      }));
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();
      expect(scroll.scrollTop).toBe(100);
      await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
      expect(loadOlder).toHaveBeenCalledTimes(2);
      expect(loadOlder).toHaveBeenNthCalledWith(2, "saved-before");
      expect(scroll.scrollTop).toBe(100);
      await act(async () => secondOlder.resolve(olderReadPage({ events: [older], next_before: null, progress: "ready" })));
      expect(screen.getByText("older row")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Loading older transcript..." })).not.toBeInTheDocument();
      expect(scroll.scrollTop).toBe(400);
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("queues older demand behind a recent read and dispatches it without another scroll", async () => {
    const recent = deferred<AgentChatPage>();
    const loadOlder = vi.fn().mockResolvedValue(olderReadPage({
      events: [event({ id: "older-row", text: "older row", sequence: 1 })], next_before: null,
    }));
    const initial = olderReadPage({ events: [event({ id: "recent-row", text: "recent row", sequence: 2 })] });
    invokeMock.mockResolvedValueOnce(initial).mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = args as Record<string, unknown> | undefined;
      return request?.cursor ? loadOlder(request.cursor) : recent.promise;
    });
    vi.useFakeTimers();
    try {
      await act(async () => { render(<AgentChatView sessionId="agent-1" refreshIntervalMs={100} />); });
      expect(screen.getByText("recent row")).toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      const scroll = screen.getByTestId("agent-chat-scroll-region");
      scroll.scrollTop = 100;
      await act(async () => { fireEvent.scroll(scroll); });
      expect(loadOlder).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();
      await act(async () => recent.resolve(olderReadPage({ unchanged: true })));
      expect(loadOlder).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(loadOlder).toHaveBeenCalledOnce();
      expect(loadOlder).toHaveBeenCalledWith("saved-before");
      expect(screen.getByText("older row")).toBeInTheDocument();
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("ignores an old session's older completion while the new session is preserving its viewport", async () => {
    const firstOlder = deferred<AgentChatPage>();
    const secondOlder = deferred<AgentChatPage>();
    const loadOlder = vi.fn((sessionId: string) => sessionId === "agent-1" ? firstOlder.promise : secondOlder.promise);
    try {
      invokeMock.mockImplementation((command, args) => {
        if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
        const request = args as Record<string, unknown> | undefined;
        const sessionId = request?.sessionId as string;
        return request?.cursor ? loadOlder(sessionId) : Promise.resolve(olderReadPage({
          session_id: sessionId, events: [event({ id: `${sessionId}-recent`, session_id: sessionId, text: `${sessionId} recent`, sequence: 2 })],
        }));
      });
      const { rerender } = render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60000} />);
      await screen.findByText("agent-1 recent");
      fireEvent.scroll(screen.getByTestId("agent-chat-scroll-region"));
      rerender(<AgentChatView sessionId="agent-2" refreshIntervalMs={60000} />);
      expect(screen.getByText("Loading transcript...")).toBeInTheDocument();
      expect(loadOlder).toHaveBeenCalledOnce();
      expect(invokeMock.mock.calls.filter(([command]) => command === "load_agent_chat_page").map(([, request]) => request)).toEqual([
        { sessionId: "agent-1", cursor: undefined, revision: undefined, detailRef: undefined, recentPreview: true, previewBackingIds: [] },
        { sessionId: "agent-1", cursor: "saved-before", revision: undefined, detailRef: undefined, recentPreview: false },
        { sessionId: "agent-2", cursor: undefined, revision: undefined, detailRef: undefined, recentPreview: true, previewBackingIds: [] },
      ]);
      await act(async () => firstOlder.resolve(olderReadPage({
        events: [event({ id: "retired-older", text: "Retired older row", sequence: 1 })],
      })));
      await screen.findByText("agent-2 recent");
      expect(screen.queryByText("Retired older row")).not.toBeInTheDocument();
      const scroll = screen.getByTestId("agent-chat-scroll-region");
      const row = scroll.querySelector<HTMLElement>("[data-chat-row-key]")!;
      vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
        top: screen.queryByText("agent-2 older") ? 350 : 50,
        bottom: screen.queryByText("agent-2 older") ? 370 : 70,
      } as DOMRect));
      scroll.scrollTop = 100;
      fireEvent.scroll(scroll);
      expect(scroll.scrollTop).toBe(100);
      fireEvent.scroll(scroll);
      expect(loadOlder).toHaveBeenCalledTimes(2);
      await act(async () => secondOlder.resolve(olderReadPage({
        session_id: "agent-2", next_before: null,
        events: [event({ id: "agent-2-older", session_id: "agent-2", text: "agent-2 older", sequence: 1 })],
      })));
      expect(screen.getByText("agent-2 older")).toBeInTheDocument();
      expect(scroll.scrollTop).toBe(400);
    } finally {
      await settleOwnedDeferreds();
    }
  });

  it("anchors long transcript loads to the latest visible rows", async () => {
    const scrollHeightSpy = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(1200);
    invokeMock.mockResolvedValue(
      Array.from({ length: 85 }, (_, index) =>
        event({
          id: `message-${index + 1}`,
          kind: "message",
          role: "assistant",
          text: `message ${index + 1}`,
          sequence: index + 1,
        }),
      ),
    );

    try {
      render(<AgentChatView sessionId="agent-1" />);

      const scrollRegion = await screen.findByTestId("agent-chat-scroll-region");

      await waitFor(() => expect(scrollRegion.scrollTop).toBe(1200));
      expect(screen.getByText("message 85")).toBeInTheDocument();
      expect(screen.queryByText("message 1")).not.toBeInTheDocument();
    } finally {
      scrollHeightSpy.mockRestore();
    }
  });

  it("preserves the viewport when older transcript rows are revealed", async () => {
    const scrollHeightSpy = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(1000);
    invokeMock.mockResolvedValue(
      Array.from({ length: 85 }, (_, index) =>
        event({
          id: `message-${index + 1}`,
          kind: "message",
          role: "assistant",
          text: `message ${index + 1}`,
          sequence: index + 1,
        }),
      ),
    );

    try {
      render(<AgentChatView sessionId="agent-1" />);

      const scrollRegion = await screen.findByTestId("agent-chat-scroll-region");
      await waitFor(() => expect(scrollRegion.scrollTop).toBe(1000));
      scrollHeightSpy.mockRestore();

      let loadOlderScrollHeightReads = 0;
      Object.defineProperty(scrollRegion, "scrollHeight", {
        configurable: true,
        get: () => {
          loadOlderScrollHeightReads += 1;
          return loadOlderScrollHeightReads === 1 ? 1000 : 1300;
        },
      });

      act(() => {
        scrollRegion.scrollTop = 240;
        fireEvent.scroll(scrollRegion);
      });
      loadOlderScrollHeightReads = 0;

      fireEvent.click(screen.getByRole("button", { name: "Load older transcript" }));

      await waitFor(() => expect(scrollRegion.scrollTop).toBe(540));
      expect(screen.getByText("message 1")).toBeInTheDocument();
    } finally {
      scrollHeightSpy.mockRestore();
    }
  });

  it("keeps approvals outside adjacent work groups", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "tool-call",
        kind: "tool_call",
        role: null,
        title: "Prepare command",
        command: "Get-ChildItem",
        text: "Need permission",
        sequence: 1,
      }),
      event({
        id: "approval-required",
        kind: "approval",
        role: null,
        title: "Approval required",
        text: "Do you want to proceed?",
        command: "Get-ChildItem",
        status: "action_required",
        sequence: 2,
      }),
      event({
        id: "tool-result",
        kind: "tool_result",
        role: null,
        title: "Command result",
        text: "Approved output",
        sequence: 3,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    expect(await screen.findByText("Approval required")).toBeInTheDocument();
    expect(screen.queryByText("Work log")).not.toBeInTheDocument();
    expect(screen.getByText("Ran Get-ChildItem")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Output for Output", expanded: false }));
    expect(screen.getByText("Approved output")).toBeVisible();
  });

  it("keeps action-required tool calls outside adjacent work groups", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "tool-call-before",
        kind: "tool_call",
        role: null,
        title: "Prepare command",
        command: "Get-ChildItem",
        text: "Scanning include directory",
        sequence: 1,
      }),
      event({
        id: "tool-call-approval",
        kind: "tool_call",
        role: null,
        title: "Approval required",
        command: "Get-ChildItem -Path include",
        text: "Do you want to proceed?",
        status: "action_required",
        sequence: 2,
      }),
      event({
        id: "tool-result-after",
        kind: "tool_result",
        role: null,
        title: "Command result",
        text: "Approved output",
        sequence: 3,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    // The live permission request is visible before any work is expanded.
    expect(await screen.findByText("Approval required")).toBeVisible();
    expect(screen.getByText("Do you want to proceed?")).toBeVisible();
    expect(screen.queryByText("Ran Get-ChildItem")).not.toBeInTheDocument();
    await expandTurnWork();

    expect(await screen.findByText("Approval required")).toBeInTheDocument();
    expect(screen.queryByText("Work log needs attention")).not.toBeInTheDocument();
    expect(screen.queryByText("3 events")).not.toBeInTheDocument();
    expect(screen.getByText("Ran Get-ChildItem")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Output for Output", expanded: false }));
    expect(screen.getByText("Approved output")).toBeVisible();
  });

  it("collapses long activity blocks by default and expands them on demand", async () => {
    const longOutput = Array.from({ length: 45 }, (_, index) => `line ${index + 1}`).join("\n");
    invokeMock.mockResolvedValue([
      event({
        id: "activity-long",
        kind: "tool_result",
        title: "Long terminal output",
        text: longOutput,
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const block = await screen.findByRole("button", { name: "Output for Long terminal output", expanded: false });
    expect(screen.queryByText(/line 45/)).toBeNull();
    fireEvent.click(block);
    expect(block).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/line 45/)).toBeVisible();
  });

  it("keeps raw terminal fallback compact until expanded", async () => {
    const rawOutput = ["", "", "idle", "", "line 2", ...Array.from({ length: 42 }, (_, index) => `line ${index + 3}`)].join("\n");
    invokeMock.mockResolvedValue([
      event({
        id: "terminal-fallback",
        kind: "terminal_output",
        title: "Terminal output",
        text: rawOutput,
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const output = screen.getByRole("button", { name: "Output for Terminal output", expanded: false });
    expect(screen.queryByText(/line 44/)).toBeNull();
    fireEvent.click(output);
    expect(screen.getByText(/line 44/)).toBeVisible();
  });

  it("hides provider launch screens from the transcript", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "codex-launch",
        kind: "terminal_output",
        title: "Codex started",
        text: "OpenAI Codex\nmodel\nworkspace\nready",
        sequence: 1,
        metadata: { terminal_presentation: "launch" },
      }),
      event({
        id: "assistant-message",
        kind: "message",
        role: "assistant",
        text: "Ready to work on the task.",
        sequence: 2,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Ready to work on the task.")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-fallback-row")).not.toBeInTheDocument();
    expect(screen.queryByText("Codex started")).not.toBeInTheDocument();
    expect(screen.queryByText(/Startup screen/)).not.toBeInTheDocument();
  });

  it("keeps actual transcript Markdown work and code-copy state stable through the full draft probe", async () => {
    const source = "Unchanged transcript\n\n```ts\nconst stable = true;\n```";
    invokeMock.mockResolvedValue([event({ id: "stable-markdown", kind: "message", role: "assistant", text: source, sequence: 1 })]);
    writeTextMock.mockResolvedValue(undefined);
    render(<AgentChatView sessionId="agent-1" />);
    const article = await screen.findByLabelText("assistant message");
    await userEvent.click(within(article).getByRole("button", { name: "Copy code block" }));
    const copied = await within(article).findByRole("button", { name: "Copy code block copied" });
    const code = article.querySelector("pre");
    const before = markdownWork.mock.calls.filter(([text]) => text === source).length;
    expect(before).toBeGreaterThan(0);
    const composer = screen.getByRole("textbox", { name: "Message agent" });
    await userEvent.type(composer, "native-input-probe");
    expect(composer).toHaveValue("native-input-probe");
    expect(markdownWork.mock.calls.filter(([text]) => text === source)).toHaveLength(before);
    expect(article.querySelector("pre")).toBe(code);
    expect(within(article).getByRole("button", { name: "Copy code block copied" })).toBe(copied);
  });

  it("renders markdown structure in message bubbles", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "markdown-message",
        kind: "message",
        role: "assistant",
        text: [
          "### Focus Area: `01-generalist`",
          "",
          "| # | Subject | From | Received |",
          "|---|---------|------|----------|",
          "| 1 | RE: Synthetic compliance question for TEST-123 | Alex Reviewer | 2026-06-06 |",
          "| 8 | | Morgan Coordinator | 2026-06-05 |",
          "",
          "1. Inspect renderer",
          "   - [x] Existing markdown behavior",
          "   - [ ] GFM table coverage",
          "",
          "> quoted detail",
          "",
          "Safe [AGENTS.md](file:///tmp/AGENTS.md) and ~~old~~ text.",
          "",
          "```ts",
          "const ready = true;",
          "```",
        ].join("\n"),
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Focus Area:")).toBeInTheDocument();
    expect(screen.getByLabelText("assistant message")).toBeInTheDocument();
    expect(screen.getByText("01-generalist")).toBeInTheDocument();
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(screen.getByRole("cell", { name: "RE: Synthetic compliance question for TEST-123" })).toBeInTheDocument();
    expect(screen.getByText("Existing markdown behavior")).toBeInTheDocument();
    expect(screen.getByText("quoted detail")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "AGENTS.md" })).toHaveAttribute("href", "file:///tmp/AGENTS.md");
    expect(screen.getByText("old").tagName).toBe("DEL");
    expect(screen.getByText("const ready = true;")).toBeInTheDocument();
  });

  it("renders unsafe markdown links as plain text", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "unsafe-link-message",
        kind: "message",
        role: "assistant",
        text: "Safe [docs](https://example.test/docs) and unsafe [run](javascript:alert).",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByRole("link", { name: "docs" })).toHaveAttribute("href", "https://example.test/docs");
    expect(screen.queryByRole("link", { name: "run" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("assistant message")).toHaveTextContent("run");
  });

  it("keeps changed-file metadata visible on otherwise empty successful tool results", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "changed-files-result",
        kind: "tool_result",
        role: null,
        title: "Tool result",
        status: "succeeded",
        exit_code: 0,
        metadata: { changed_files: ["src/features/grid/AgentChatView.tsx"] },
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    expect(await screen.findByText("Output")).toBeVisible();
    expect(screen.getByTitle("src/features/grid/AgentChatView.tsx")).toBeVisible();
  });

  it("shows changed-file system-viewer failures in the chat", async () => {
    const navigation = chatNavigation();
    invokeMock.mockImplementation(async (command) => {
      if (command === "load_agent_chat_page") {
        return [event({
          id: "user-change",
          kind: "message",
          role: "user",
          text: "Open the document.",
          sequence: 1,
        }), event({
          id: "changed-doc-call",
          kind: "tool_call",
          role: null,
          title: "Edit",
          status: "running",
          metadata: {
            tool_name: "Edit",
            tool_input: { file_path: "report.docx", old_string: "old", new_string: "new" },
          },
          sequence: 2,
        }), event({
          id: "assistant-change",
          kind: "message",
          role: "assistant",
          text: "Done.",
          sequence: 3,
        })];
      }
      if (command === "open_in_external_editor") throw new Error("no associated app");
      return null;
    });

    renderWithNavigation(
      <AgentChatView sessionId="agent-1" workspacePath="C:/repo" />,
      navigation,
    );

    await userEvent.click(await screen.findByRole("button", { name: /report\.docx/ }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Failed to open changed file: Error: no associated app",
    );
  });

  it.each([
    ["file://server/share/Design%20notes/report.HTML", "\\\\server\\share\\Design notes\\report.HTML"],
    ["../Summary.htm", "\\\\server\\share\\Summary.htm"],
  ])("opens validated HTML on a share in the system handler for %s", async (href, path) => {
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "load_agent_chat_page") {
        return [event({ kind: "message", role: "assistant", provider: "claude", text: "[report](" + href + ")" })];
      }
      return command === "terminal_link_target_exists" && args && "path" in args && args.path === path;
    });
    render(<AgentChatView sessionId="agent-1" workspacePath={"\\\\server\\share\\work"} />);
    await userEvent.click(await screen.findByRole("link", { name: "report" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_in_external_editor", {
      path, editor: { external_editor: "system", external_editor_custom_executable: null },
    }));
  });

  it("rejects HTML shell syntax even when the file validator finds a matching entry", async () => {
    const navigation = chatNavigation();
    invokeMock.mockImplementation(async (command) => {
      if (command === "load_agent_chat_page") {
        return [event({ kind: "message", role: "assistant", provider: "claude",
          text: "[report](file://server/share/a%26b.html)" })];
      }
      return command === "terminal_link_target_exists";
    });
    renderWithNavigation(<AgentChatView sessionId="agent-1" />, navigation);
    await userEvent.click(await screen.findByRole("link", { name: "report" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Cannot open this HTML path safely.");
    expect(invokeMock).not.toHaveBeenCalledWith("open_in_external_editor", expect.anything());
    expect(navigation.open).not.toHaveBeenCalled();
  });

  it("shows Markdown-link system-viewer failures in the chat", async () => {
    const navigation = chatNavigation();
    invokeMock.mockImplementation(async (command) => {
      if (command === "load_agent_chat_page") {
        return [event({
          id: "markdown-doc-message",
          kind: "message",
          role: "assistant",
          text: "Open [report.docx](file:///C:/repo/report.docx).",
          sequence: 1,
        })];
      }
      if (command === "terminal_link_target_exists") return true;
      if (command === "open_in_external_editor") throw new Error("no associated app");
      return null;
    });

    renderWithNavigation(
      <AgentChatView sessionId="agent-1" workspacePath="C:/repo" />,
      navigation,
    );

    await userEvent.click(await screen.findByRole("link", { name: "report.docx" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Failed to open terminal link: Error: no associated app",
    );
  });

  it("copies messages, code blocks, activity output, and grouped file paths", async () => {
    writeTextMock.mockResolvedValue(undefined);
    invokeMock.mockResolvedValue([
      event({
        id: "message-copy",
        kind: "message",
        role: "assistant",
        text: "Copy this message.\n\n```ts\nconst copied = true;\n```",
        sequence: 1,
      }),
      event({
        id: "tool-copy",
        kind: "tool_result",
        role: null,
        title: "Tool output",
        text: "{\"ok\":true}",
        sequence: 2,
      }),
      event({
        id: "message-separator",
        kind: "message",
        role: "assistant",
        text: "Continuing.",
        sequence: 3,
      }),
      event({
        id: "group-copy-1",
        kind: "tool_call",
        role: null,
        title: "Edit file",
        command: "apply_patch",
        text: "patch",
        path: "src/features/grid/AgentChatView.tsx",
        sequence: 4,
      }),
      event({
        id: "group-copy-2",
        kind: "tool_result",
        role: null,
        title: "Patch applied",
        text: "ok",
        sequence: 5,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const message = await screen.findByText("Copy this message.");
    const messageArticle = message.closest("article") as HTMLElement;
    const activityArticle = screen.getByRole("button", { name: "Output for Tool output" });

    fireEvent.contextMenu(message);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy message" }));
    await waitFor(() => expect(writeTextMock).toHaveBeenLastCalledWith("Copy this message.\n\n```ts\nconst copied = true;\n```"));

    fireEvent.click(within(messageArticle).getByRole("button", { name: "Copy code block" }));
    await waitFor(() => expect(writeTextMock).toHaveBeenLastCalledWith("const copied = true;"));

    fireEvent.contextMenu(activityArticle);
    const activityMenu = screen.getByRole("menu", { name: "Activity actions" });
    fireEvent.click(within(activityMenu).getByRole("menuitem", { name: "Copy activity output" }));
    await waitFor(() => expect(writeTextMock).toHaveBeenLastCalledWith("{\"ok\":true}"));

    fireEvent.keyDown(activityMenu, { key: "Escape" });
    expect(screen.queryByRole("menu", { name: "Activity actions" })).not.toBeInTheDocument();

    const changedFilesArticle = screen.getByRole("button", { name: "Output for Edited src/features/grid/AgentChatView.tsx" });
    fireEvent.contextMenu(changedFilesArticle);
    const changedFilesMenu = screen.getByRole("menu", { name: "Activity actions" });
    fireEvent.click(within(changedFilesMenu).getByRole("menuitem", { name: "Copy changed file paths" }));
    await waitFor(() => expect(writeTextMock).toHaveBeenLastCalledWith("src/features/grid/AgentChatView.tsx"));
  });

  it("renders lightweight syntax tokens for structured output", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "json-output",
        kind: "tool_result",
        role: null,
        title: "JSON output",
        text: "{\"status\":\"ok\",\"count\":2}",
        sequence: 1,
      }),
      event({
        id: "syntax-separator",
        kind: "message",
        role: "assistant",
        text: "Separator.",
        sequence: 2,
      }),
      event({
        id: "diff-output",
        kind: "tool_result",
        role: null,
        title: "Diff output",
        text: "+added\n-removed",
        language: "diff",
        sequence: 3,
      }),
    ]);

    const { container } = render(<AgentChatView sessionId="agent-1" />);
    await expandTurnWork();

    const jsonOutput = screen.getByRole("button", { name: "Output for JSON output", expanded: false });
    expect(container.querySelector('[data-token="json-key"]')).toBeNull();
    fireEvent.click(jsonOutput);
    fireEvent.click(screen.getByRole("button", { name: "Output for Diff output", expanded: false }));
    expect(container.querySelector('[data-token="json-key"]')).not.toBeNull();
    expect(container.querySelector('[data-token="json-string"]')).not.toBeNull();
    expect(container.querySelector('[data-token="diff-add"]')).not.toBeNull();
    expect(container.querySelector('[data-token="diff-remove"]')).not.toBeNull();
  });

  it("wraps fenced code blocks inside message bubbles", async () => {
    invokeMock.mockResolvedValue([
      event({
        id: "code-message",
        kind: "message",
        role: "assistant",
        text: "```txt\nthis-is-a-very-long-single-line-value-that-should-wrap-inside-the-chat-card\n```",
        sequence: 1,
      }),
    ]);

    render(<AgentChatView sessionId="agent-1" />);

    const code = await screen.findByText("this-is-a-very-long-single-line-value-that-should-wrap-inside-the-chat-card");
    expect(code.closest("pre")).toHaveClass("whitespace-pre-wrap");
    expect(code.closest("pre")).toHaveClass("break-words");
  });

  it("renders an empty state when the transcript has no events", async () => {
    invokeMock.mockResolvedValue([]);

    render(<AgentChatView sessionId="agent-empty" />);

    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();
  });

  it("renders an error state and retries the load", async () => {
    invokeMock
      .mockRejectedValueOnce(new Error("transcript missing"))
      .mockResolvedValueOnce([
        event({
          id: "message-after-retry",
          kind: "message",
          role: "assistant",
          text: "Recovered transcript",
        }),
      ]);

    render(<AgentChatView sessionId="agent-1" />);

    expect(await screen.findByText("Unable to load transcript")).toBeInTheDocument();
    expect(screen.getByText("transcript missing")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));

    expect(await screen.findByText("Recovered transcript")).toBeInTheDocument();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledTimes(2));
  });

  it("shows refresh failures alongside loaded rows and keeps manual Retry behind the active read", async () => {
    vi.useFakeTimers();
    const retry = deferred<AgentChatEvent[]>();
    const recent = event({ id: "recent", text: "Retained transcript row", sequence: 1 });
    invokeMock.mockResolvedValueOnce([recent]).mockRejectedValueOnce(new Error("Recent read failed"))
      .mockReturnValueOnce(retry.promise).mockResolvedValue([recent]);
    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={1_000} />);
      await act(async () => {});
      const row = screen.getByText("Retained transcript row").closest("[data-chat-row-key]");
      await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
      expect(screen.getByText("Recent read failed")).toBeInTheDocument();
      expect(row).toBeInTheDocument();
      const retryButton = screen.getByRole("button", { name: "Retry" });
      fireEvent.click(retryButton);
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      fireEvent.click(retryButton);
      fireEvent.click(retryButton);
      await act(async () => { await vi.advanceTimersByTimeAsync(30_001); });
      expect(invokeMock).toHaveBeenCalledTimes(3);
      expect(row).toBeInTheDocument();
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      await act(async () => { retry.resolve([recent, event({ id: "recovered", text: "Recovered refresh row", sequence: 2 })]); });
      expect(row).toBeInTheDocument();
      expect(screen.getByText("Recovered refresh row")).toBeInTheDocument();
      expect(screen.queryByText("Recent read failed")).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(invokeMock).toHaveBeenCalledTimes(4);
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("shows older read failures beside retained rows and Retry resumes the same older cursor", async () => {
    vi.useFakeTimers();
    const retry = deferred<AgentChatPage>();
    const recent = event({ id: "recent", text: "Retained recent row", sequence: 2 });
    invokeMock.mockResolvedValueOnce(olderReadPage({ events: [recent], progress: "ready" }))
      .mockRejectedValueOnce(new Error("Older read failed"))
      .mockReturnValueOnce(retry.promise);
    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60_000} />);
      await act(async () => {});
      const row = screen.getByText("Retained recent row").closest<HTMLElement>("[data-chat-row-key]")!;
      const scroll = screen.getByTestId("agent-chat-scroll-region");
      vi.spyOn(row, "getBoundingClientRect").mockImplementation(() => ({
        top: screen.queryByText("Recovered older row") ? 350 : 50,
        bottom: screen.queryByText("Recovered older row") ? 370 : 70,
      } as DOMRect));
      scroll.scrollTop = 100;
      fireEvent.click(screen.getByRole("button", { name: "Load older transcript" }));
      await act(async () => {});
      expect(screen.getByText("Older read failed")).toBeInTheDocument();
      expect(row).toBeInTheDocument();
      expect(scroll.scrollTop).toBe(100);
      fireEvent.click(screen.getByRole("button", { name: "Retry" }));
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(invokeMock).toHaveBeenCalledTimes(3);
      expect(invokeMock).toHaveBeenLastCalledWith("load_agent_chat_page", expect.objectContaining({ cursor: "saved-before" }));
      expect(screen.getByRole("button", { name: "Loading older transcript..." })).toBeDisabled();
      await act(async () => { await vi.advanceTimersByTimeAsync(30_001); });
      expect(invokeMock).toHaveBeenCalledTimes(3);
      expect(row).toBeInTheDocument();
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      await act(async () => { retry.resolve(olderReadPage({
        events: [event({ id: "older", text: "Recovered older row", sequence: 1 })], next_before: null, progress: "ready",
      })); });
      expect(row).toBeInTheDocument();
      expect(screen.getByText("Recovered older row")).toBeInTheDocument();
      expect(screen.queryByText("Older read failed")).not.toBeInTheDocument();
      expect(scroll.scrollTop).toBe(400);
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it.each(["success", "failure"] as const)("presents a slow first read with the original passive copy until actual %s", async (settlement) => {
    vi.useFakeTimers();
    const first = deferred<AgentChatEvent[]>();
    let firstChatRead = true;
    invokeMock.mockImplementation((command) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      if (firstChatRead) { firstChatRead = false; return first.promise; }
      return Promise.resolve([]);
    });
    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={100} />);
      await act(async () => { await vi.advanceTimersByTimeAsync(29_999); });
      expect(screen.getByText("Loading transcript...")).toBeInTheDocument();
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(screen.getByText("Waiting for transcript read")).toBeInTheDocument();
      expect(screen.getByText("A read for this conversation is still running. Waiting for it to settle.")).toBeInTheDocument();
      expect(screen.queryByText("Loading transcript...")).not.toBeInTheDocument();
      expect(screen.queryByText("Unable to load transcript")).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(90_000); });
      expect(invokeMock.mock.calls.filter(([command]) => command === "load_agent_chat_page")).toHaveLength(1);
      await act(async () => {
        if (settlement === "success") first.resolve([event({ text: "Settled transcript row" })]);
        else first.reject(new Error("Actual read failure"));
      });
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      expect(screen.queryByText("A read for this conversation is still running. Waiting for it to settle.")).not.toBeInTheDocument();
      if (settlement === "success") expect(screen.getByText("Settled transcript row")).toBeInTheDocument();
      else {
        expect(screen.getByText("Actual read failure")).toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Retry" }));
        await act(async () => { await vi.advanceTimersByTimeAsync(0); });
        expect(screen.getByText("No chat transcript yet")).toBeInTheDocument();
      }
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it.each([10_000, 30_000])("clears passive waiting on a session switch at %ims and ignores a retired read during current waiting", async (elapsed) => {
    vi.useFakeTimers();
    const retired = deferred<AgentChatEvent[]>();
    const current = deferred<AgentChatEvent[]>();
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = args as Record<string, unknown> | undefined;
      return request?.sessionId === "agent-1" ? retired.promise : current.promise;
    });
    try {
      const { rerender } = render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60_000} />);
      await act(async () => { await vi.advanceTimersByTimeAsync(elapsed); });
      expect(screen.queryByText("Waiting for transcript read") !== null).toBe(elapsed === 30_000);
      const admittedAt = Date.now();
      rerender(<AgentChatView sessionId="agent-2" refreshIntervalMs={60_000} />);
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      expect(screen.getByText("Loading transcript...")).toBeInTheDocument();
      expect(invokeMock.mock.calls.filter(([command]) => command === "load_agent_chat_page").map(([, request]) => request)).toEqual([
        { sessionId: "agent-1", cursor: undefined, revision: undefined, detailRef: undefined, recentPreview: true, previewBackingIds: [] },
        { sessionId: "agent-2", cursor: undefined, revision: undefined, detailRef: undefined, recentPreview: true, previewBackingIds: [] },
      ]);
      await act(async () => { await vi.advanceTimersByTimeAsync(29_999); });
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(Date.now() - admittedAt).toBe(30_000);
      expect(screen.getByText("Waiting for transcript read")).toBeInTheDocument();
      await act(async () => { retired.resolve([event({ text: "Retired transcript row" })]); });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      // A distinct conversation already used the second physical slot. The
      // retired owner's settlement cannot restart the current owner's clock.
      expect(screen.getByText("Waiting for transcript read")).toBeInTheDocument();
      expect(screen.queryByText("Retired transcript row")).not.toBeInTheDocument();
      expect(invokeMock.mock.calls.filter(([command]) => command === "load_agent_chat_page")).toHaveLength(2);
      await act(async () => { current.resolve([event({ session_id: "agent-2", text: "Current transcript row" })]); });
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      expect(screen.getByText("Current transcript row")).toBeInTheDocument();
    } finally {
      await act(async () => { retired.resolve([]); current.resolve([]); });
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("keeps an unbridged send in the composer during a pending first read", async () => {
    vi.useFakeTimers();
    const first = deferred<AgentChatEvent[]>();
    const delivery = deferred<unknown>();
    invokeMock.mockImplementation((command) => command === "load_agent_chat_page" ? first.promise : delivery.promise);
    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={60_000} />);
      const input = screen.getByLabelText("Message agent");
      fireEvent.change(input, { target: { value: "Retained pending message" } });
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
      await act(async () => {});
      expect(input).toHaveValue("Retained pending message");
      expect(screen.getByRole("button", { name: "Sending message" })).toBeInTheDocument();
      expect(input).toBeEnabled();
      expect(input).toHaveFocus();
      expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
      expect(screen.getByText("Waiting for transcript read")).toBeInTheDocument();
      expect(input).toHaveValue("Retained pending message");
      expect(invokeMock.mock.calls.filter(([command]) => command === "load_agent_chat_page")).toHaveLength(1);
      fireEvent.change(input, { target: { value: "A newer draft" } });
      fireEvent.keyDown(input, { key: "Enter" });
      await act(async () => { delivery.resolve({
        chat_event_id: "generated:conversation:pending", chat_agent_id: "agent-1",
        chat_conversation_id: "conversation", chat_source_epoch: null,
      }); });
      await act(async () => { first.resolve([event({ text: "Settled first read" })]); });
      expect(screen.queryByText("Waiting for transcript read")).not.toBeInTheDocument();
      expect(input).toHaveValue("A newer draft");
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "submit_prompt_to_agent")).toHaveLength(1);
      expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
      expect(screen.getByText("Settled first read")).toBeInTheDocument();
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("submits through the provider command without treating a generated receipt as transcript content", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") {
        expect(args).toEqual({ chatComposer: true, sessionId: "agent-1", prompt: "Run the focused tests." });
        return Promise.resolve({ chat_event_id: "generated:conversation:focused", chat_agent_id: "agent-1",
          chat_conversation_id: "conversation", chat_source_epoch: null });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Run the focused tests." } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "Run the focused tests.",
    }));
    await waitFor(() => expect(input).toHaveValue(""));
    expect(screen.queryByLabelText("user message")).not.toBeInTheDocument();
  });

  it("keeps the composer available for an offline agent", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") {
        expect(args).toEqual({ chatComposer: true, sessionId: "agent-1", prompt: "Run offline." });
        return Promise.resolve({
          runtime_state: "headless_process",
          delivery_state: "provider_applied",
        });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(
      <AgentChatView
        sessionId="agent-1"
        agent={{ session_name: "Alpha", agent_class: "Coder", provider: "mock" }}
        status="Off"
      />,
    );
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();

    const input = await screen.findByLabelText("Message agent");
    expect(input).not.toBeDisabled();
    fireEvent.change(input, { target: { value: "Run offline." } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
        chatComposer: true,
        sessionId: "agent-1",
        prompt: "Run offline.",
      }),
    );
  });

  it("completes slash commands from the composer and routes them as commands", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") {
        expect(args).toEqual({
          sessionId: "agent-1",
          prompt: "/compact",
          inputMode: "command",
        });
        return Promise.resolve(undefined);
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "/co" } });
    const menu = await screen.findByRole("listbox", { name: "Slash commands" });
    expect(within(menu).getByText("/compact")).toBeInTheDocument();
    expect(within(menu).queryByText("/cost")).not.toBeInTheDocument();

    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(input).toHaveValue("/compact ");

    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "/compact",
      inputMode: "command",
    }));
  });

  it("dismisses the slash menu with escape and submits plain messages without a mode flag", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") {
        expect(args).toEqual({ chatComposer: true, sessionId: "agent-1", prompt: "just text /with/slashes later" });
        return Promise.resolve(undefined);
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    expect(await screen.findByText("No chat transcript yet")).toBeInTheDocument();

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "/" } });
    expect(await screen.findByRole("listbox", { name: "Slash commands" })).toBeInTheDocument();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByRole("listbox", { name: "Slash commands" })).not.toBeInTheDocument();

    fireEvent.change(input, { target: { value: "just text /with/slashes later" } });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: false });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "just text /with/slashes later",
    }));
  });

  it("persists chat model and applies it to the live provider", async () => {
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({
          provider: "codex",
          version: "codex-cli 0.146.0",
          source: "live_catalog",
          refresh_error: null,
          models: [{
            id: "gpt-5.6-sol",
            display_name: "GPT-5.6 Sol",
            effort_options: ["low", "high"],
            default_effort: "low",
            is_default: true,
          }],
        });
      }
      if (command === "update_agent_model_selection") {
        expect(args).toEqual({
          sessionId: "agent-1",
          model: "gpt-5.6-sol",
          reasoningEffort: "low",
        });
        return Promise.resolve({
          config: {
            session_id: "agent-1",
            session_name: "Alpha",
            agent_class: "Coder",
            folder: "C:/repo",
            is_off: false,
            provider: "codex",
            model: "gpt-5.6-sol",
            provider_config: { type: "codex", reasoning_effort: "low" },
          },
          live_application: "applied",
          live_error: null,
        });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });
    const user = userEvent.setup();

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);

    await screen.findByRole("option", { name: "GPT-5.6 Sol" });
    await user.selectOptions(screen.getByLabelText("Model"), "gpt-5.6-sol");

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("update_agent_model_selection", {
      sessionId: "agent-1",
      model: "gpt-5.6-sol",
      reasoningEffort: "low",
    }));
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
    expect(screen.queryByText("Applies when this agent next starts or restarts.")).not.toBeInTheDocument();
  });

  it("restores the saved model after a Terminal round trip and preserves it for an effort-only change", async () => {
    const updateCalls: unknown[] = [];
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({
          provider: "codex",
          version: "codex-cli test",
          source: "live_catalog",
          refresh_error: null,
          models: [
            { id: "gpt-5.6-sol", display_name: "5.6 Sol", effort_options: ["low", "high"], default_effort: "low", is_default: true },
            { id: "gpt-5.6-luna", display_name: "5.6 Luna", effort_options: ["low", "high"], default_effort: "high", is_default: false },
          ],
        });
      }
      if (command === "update_agent_model_selection") {
        const selection = args as { model: string; reasoningEffort: string };
        updateCalls.push(args);
        return Promise.resolve({
          config: {
            session_id: "agent-1",
            session_name: "Alpha",
            agent_class: "Coder",
            folder: "C:/repo",
            is_off: false,
            provider: "codex",
            model: selection.model,
            provider_config: { type: "codex", reasoning_effort: selection.reasoningEffort },
          },
          live_application: "applied",
          live_error: null,
        });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    function Harness() {
      const [agent, setAgent] = useState<AgentConfig>({
        session_id: "agent-1",
        session_name: "Alpha",
        agent_class: "Coder",
        folder: "C:/repo",
        is_off: false,
        provider: "codex",
      });
      const [mode, setMode] = useState<"chat" | "terminal">("chat");
      return (
        <>
          <button onClick={() => setMode(mode === "chat" ? "terminal" : "chat")} type="button">
            {mode === "chat" ? "Show Terminal" : "Show Chat"}
          </button>
          {mode === "chat" ? (
            <AgentChatView
              agent={agent}
              onAgentConfigUpdated={setAgent}
              telemetry={{ session_id: "agent-1", current_status: "Idle", runtime_generation: 8, observed_model: {
                provider: "codex", generation: 8, provider_session_id: "native", model: "observed", source: "last_turn",
              } }}
              sessionId="agent-1"
              status="Idle"
            />
          ) : <div>Terminal view</div>}
        </>
      );
    }

    const user = userEvent.setup();
    render(<Harness />);
    await screen.findByRole("option", { name: "5.6 Luna" });
    await user.selectOptions(screen.getByLabelText("Model"), "gpt-5.6-luna");
    await waitFor(() => expect(updateCalls).toHaveLength(1));

    await user.click(screen.getByRole("button", { name: "Show Terminal" }));
    await user.click(screen.getByRole("button", { name: "Show Chat" }));
    const modelReadout = screen.getByText("observed", { exact: true });
    expect(modelReadout).toBeVisible();
    expect(modelReadout).toHaveAccessibleDescription("Reported on the last turn. Saved model: gpt-5.6-luna.");
    expect(await screen.findByLabelText("Model")).toHaveValue("gpt-5.6-luna");
    expect(screen.getByLabelText("Effort")).toHaveValue("high");

    await user.selectOptions(screen.getByLabelText("Effort"), "low");
    await waitFor(() => expect(updateCalls).toHaveLength(2));
    expect(updateCalls[1]).toEqual({
      sessionId: "agent-1",
      model: "gpt-5.6-luna",
      reasoningEffort: "low",
    });
  });

  it.each([
    {
      name: "reports a deferred live change as saved for restart",
      liveApplication: "deferred" as const,
      liveError: null,
      expected: "Saved for the next start or restart.",
      role: "status" as const,
    },
    {
      name: "reports a failed live change without rolling back persistence",
      liveApplication: "failed" as const,
      liveError: "Timed out waiting for Codex model picker",
      expected: "Saved, but the live model could not be changed: Timed out waiting for Codex model picker",
      role: "alert" as const,
    },
  ])("$name", async ({ liveApplication, liveError, expected, role }) => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({
          provider: "codex",
          version: "codex-cli 0.149.0",
          source: "live_catalog",
          refresh_error: null,
          models: [{
            id: "gpt-target",
            display_name: "GPT Target",
            effort_options: ["low"],
            default_effort: "low",
            is_default: false,
          }],
        });
      }
      if (command === "update_agent_model_selection") {
        return Promise.resolve({
          config: {
            session_id: "agent-1",
            session_name: "Alpha",
            agent_class: "Coder",
            folder: "C:/repo",
            is_off: liveApplication === "deferred",
            provider: "codex",
            model: "gpt-target",
            provider_config: { type: "codex", reasoning_effort: "low" },
          },
          live_application: liveApplication,
          live_error: liveError,
        });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });
    const user = userEvent.setup();

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    await screen.findByRole("option", { name: "GPT Target" });
    await user.selectOptions(screen.getByLabelText("Model"), "gpt-target");

    expect(await screen.findByRole(role)).toHaveTextContent(expected);
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
    expect(screen.getByLabelText("Model")).toHaveValue("gpt-target");
  });

  it.each([
    { runtime: "live", status: "Idle", isOff: false },
    { runtime: "off", status: "Off", isOff: true },
  ])("keeps a $runtime non-Codex model change deferred instead of sending a live command", async ({ status, isOff }) => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({
          provider: "claude",
          version: "claude-cli test",
          source: "live_catalog",
          refresh_error: null,
          models: [{
            id: "claude-target",
            display_name: "Claude Target",
            effort_options: [],
            is_default: false,
          }],
        });
      }
      if (command === "update_agent_model_selection") {
        return Promise.resolve({
          config: {
            session_id: "agent-1",
            session_name: "Alpha",
            agent_class: "Coder",
            folder: "C:/repo",
            is_off: isOff,
            provider: "claude",
            model: "claude-target",
            provider_config: { type: "claude" },
          },
          live_application: "deferred",
          live_error: null,
        });
      }
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });
    const user = userEvent.setup();

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "claude" }} status={status} />);
    await screen.findByRole("option", { name: "Claude Target" });
    await user.selectOptions(screen.getByLabelText("Model"), "claude-target");

    expect(await screen.findByRole("status")).toHaveTextContent("Saved for the next start or restart.");
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
  });

  it("blocks overlapping chat model saves until persistence and live application finish", async () => {
    const firstSave = deferred<AgentModelSelectionUpdateResult>();
    const updateCalls: unknown[] = [];
    invokeMock.mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({
          provider: "codex",
          version: "codex-cli 0.146.0",
          source: "live_catalog",
          refresh_error: null,
          models: [
            { id: "model-b", display_name: "Model B", effort_options: ["low", "high"], default_effort: "low", is_default: false },
            { id: "model-c", display_name: "Model C", effort_options: [], is_default: false },
          ],
        });
      }
      if (command === "update_agent_model_selection") {
        updateCalls.push(args);
        if (updateCalls.length === 1) return firstSave.promise;
        return Promise.resolve({
          config: {
            session_id: "agent-1",
            session_name: "Alpha",
            agent_class: "Coder",
            folder: "C:/repo",
            is_off: false,
            provider: "codex",
            model: "model-c",
            provider_config: { type: "codex" },
          },
          live_application: "applied",
          live_error: null,
        });
      }
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });
    const user = userEvent.setup();

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);

    await screen.findByRole("option", { name: "Model B" });
    const modelSelector = screen.getByLabelText("Model");
    await user.selectOptions(modelSelector, "model-b");

    await waitFor(() => expect(modelSelector).toBeDisabled());
    expect(screen.getByLabelText("Effort")).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Applying model…");
    await user.selectOptions(modelSelector, "model-c");
    expect(updateCalls).toHaveLength(1);

    firstSave.resolve({
      config: {
        session_id: "agent-1",
        session_name: "Alpha",
        agent_class: "Coder",
        folder: "C:/repo",
        is_off: false,
        provider: "codex",
        model: "model-b",
        provider_config: { type: "codex", reasoning_effort: "low" },
      },
      live_application: "applied",
      live_error: null,
    });

    await waitFor(() => expect(modelSelector).not.toBeDisabled());
    await user.selectOptions(modelSelector, "model-c");
    await waitFor(() => expect(updateCalls).toHaveLength(2));
  });

  it("stages image files with the provider paste shortcut and includes every attachment path in the sent prompt", async () => {
    const selectedImage = "C:\\Users\\agent\\Desktop\\screen.png";
    const selectedText = "C:\\Users\\agent\\Desktop\\notes.txt";
    const clipboardImage = { rid: 1 } as never;
    openMock.mockResolvedValue([selectedImage, selectedText]);
    imageFromPathMock.mockResolvedValue(clipboardImage);
    writeImageMock.mockResolvedValue(undefined);
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "inject_session_input") return Promise.resolve(undefined);
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    const agent = { session_name: "Alpha", agent_class: "Coder", provider: "codex" };
    const { rerender } = render(<AgentChatView sessionId="agent-1" agent={agent} status="Processing" />);
    await screen.findByRole("button", { name: "Interrupt agent" });

    fireEvent.click(screen.getByRole("button", { name: "Attach files" }));
    expect(await screen.findByText("screen.png")).toBeInTheDocument();
    expect(screen.getByText("notes.txt")).toBeInTheDocument();

    const input = screen.getByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Review these." } });
    fireEvent.click(screen.getByRole("button", { name: "Queue message" }));
    const picker = deferred<string[]>();
    openMock.mockReturnValueOnce(picker.promise);
    fireEvent.click(screen.getByRole("button", { name: "Attach files" }));
    expect(writeImageMock).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalledWith("inject_session_input", expect.anything());
    rerender(<AgentChatView sessionId="agent-1" agent={agent} status="Idle" />);

    await waitFor(() => expect(writeImageMock).toHaveBeenCalledWith(clipboardImage));
    expect(invokeMock).toHaveBeenCalledWith("inject_session_input", {
      chatAttachment: true,
      sessionId: "agent-1",
      text: "\u0016",
    });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      terminalAttachments: true,
      sessionId: "agent-1",
      prompt: `Review these.\n\nAttached files:\n- ${selectedImage}\n- ${selectedText}`,
    }));
    await waitFor(() => expect(screen.queryByText("screen.png")).not.toBeInTheDocument());
    await act(async () => picker.resolve(["next.txt"]));
    expect(screen.queryByText("screen.png")).not.toBeInTheDocument();
    expect(screen.queryByText("notes.txt")).not.toBeInTheDocument();
    expect(screen.getByText("next.txt")).toBeVisible();
  });

  it("captures file paths from drop and paste events", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);
    await screen.findByText("No chat transcript yet");
    const composer = screen.getByTestId("chat-composer");
    const droppedFile = new File(["drop"], "dropped.txt", { type: "text/plain" }) as File & { path?: string };
    const pastedFile = new File(["paste"], "pasted.md", { type: "text/markdown" }) as File & { path?: string };
    droppedFile.path = "C:\\Users\\agent\\Desktop\\dropped.txt";
    pastedFile.path = "C:\\Users\\agent\\Desktop\\pasted.md";

    fireEvent.drop(composer, { dataTransfer: { files: [droppedFile], getData: () => "" } });
    fireEvent.paste(composer, { clipboardData: { files: [pastedFile], getData: () => "" } });

    expect(await screen.findByText("dropped.txt")).toBeInTheDocument();
    expect(screen.getByText("pasted.md")).toBeInTheDocument();
  });

  it("accepts a file dragged from the Wardian Explorer", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);
    await screen.findByText("No chat transcript yet");
    const composer = screen.getByTestId("chat-composer");
    const dataTransfer = {
      types: [WARDIAN_FILE_PATH_MIME],
      files: [],
      getData: (type: string) => type === WARDIAN_FILE_PATH_MIME ? "C:\\repo\\src\\App.tsx" : "",
    };

    fireEvent.dragEnter(composer, { dataTransfer });
    expect(composer.className).toContain("color-wardian-accent");
    fireEvent.drop(composer, { dataTransfer });

    expect(await screen.findByText("App.tsx")).toBeInTheDocument();
  });

  it("accepts a native OS file drop once and ignores a duplicate browser drop", async () => {
    const previousDevicePixelRatio = window.devicePixelRatio;
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 2 });
    const composerBounds = vi.spyOn(HTMLFormElement.prototype, "getBoundingClientRect").mockReturnValue({
      width: 150,
      height: 100,
      top: 50,
      left: 100,
      right: 250,
      bottom: 150,
      x: 100,
      y: 50,
      toJSON: () => ({}),
    } as DOMRect);
    const listeners = new Map<string, (event: { payload: unknown }) => void>();
    listenMock.mockImplementation(async (eventName, handler) => {
      listeners.set(eventName, handler as (event: { payload: unknown }) => void);
      return () => {};
    });
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    try {
      render(<AgentChatView sessionId="agent-1" status="Idle" />);
      await screen.findByText("No chat transcript yet");
      await waitFor(() => expect(listeners.has("tauri://drag-drop")).toBe(true));

      const nativeDrop = listeners.get("tauri://drag-drop");
      if (!nativeDrop) throw new Error("expected native drag-drop listener");
      act(() => nativeDrop({
        payload: {
          paths: ["C:\\repo\\src\\App.tsx"],
          position: { x: 300, y: 180 },
        },
      }));

      const composer = screen.getByTestId("chat-composer");
      fireEvent.drop(composer, {
        dataTransfer: {
          types: [WARDIAN_FILE_PATH_MIME],
          files: [],
          getData: (type: string) => type === WARDIAN_FILE_PATH_MIME ? "C:\\repo\\src\\App.tsx" : "",
        },
      });

      expect(await screen.findByText("App.tsx")).toBeInTheDocument();
      expect(screen.getAllByText("App.tsx")).toHaveLength(1);
    } finally {
      composerBounds.mockRestore();
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: previousDevicePixelRatio });
    }
  });

  it("drops a staged paste when the target changes during clipboard preparation", async () => {
    const write = deferred<void>();
    writeImageMock.mockReturnValueOnce(write.promise);
    imageFromPathMock.mockResolvedValue({ rid: 1 } as never);
    openMock.mockResolvedValue(["image.png"]);
    invokeMock.mockResolvedValue([]);
    const { rerender } = render(<AgentChatView sessionId="agent-1" status="Idle" />);
    fireEvent.click(screen.getByRole("button", { name: "Attach files" }));
    await screen.findByText("image.png");
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(writeImageMock).toHaveBeenCalledOnce());
    rerender(<AgentChatView sessionId="agent-2" status="Idle" />);
    await act(async () => write.resolve());
    expect(invokeMock).not.toHaveBeenCalledWith("inject_session_input", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
  });

  it("captures a clipboard image without a filesystem path as an attachment", async () => {
    const clipboardImage = { rid: 2 } as never;
    readImageMock.mockResolvedValue(clipboardImage);
    writeImageMock.mockResolvedValue(undefined);
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "inject_session_input") return Promise.resolve(undefined);
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" agent={{ session_name: "Alpha", agent_class: "Coder", provider: "codex" }} status="Idle" />);
    await screen.findByText("No chat transcript yet");

    const composer = screen.getByTestId("chat-composer");
    const pastedImage = new File([new Uint8Array([1, 2, 3])], "Screenshot.png", { type: "image/png" });
    fireEvent.paste(composer, {
      clipboardData: {
        files: [pastedImage],
        items: [{ kind: "file", type: "image/png" }],
        getData: () => "",
      },
    });

    expect(await screen.findByText("pasted-image-1.png")).toBeInTheDocument();
    expect(readImageMock).toHaveBeenCalledOnce();

    fireEvent.change(screen.getByLabelText("Message agent"), { target: { value: "Review this screenshot." } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    await waitFor(() => expect(writeImageMock).toHaveBeenCalledWith(clipboardImage));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      terminalAttachments: true,
      sessionId: "agent-1",
      prompt: "Review this screenshot.\n\nAttached files:\n- pasted-image-1.png",
    }));
  });

  it("keeps the latest transcript rows anchored after sending a chat message", async () => {
    let scrollHeight = 1000;
    const scrollHeightSpy = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(() => scrollHeight);
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") {
        return Promise.resolve([
          event({
            id: "message-before-send",
            kind: "message",
            role: "assistant",
            text: "Ready for input.",
            sequence: 1,
          }),
        ]);
      }
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    try {
      render(<AgentChatView sessionId="agent-1" status="Idle" />);

      const scrollRegion = await screen.findByTestId("agent-chat-scroll-region");
      await waitFor(() => expect(scrollRegion.scrollTop).toBe(1000));

      act(() => {
        scrollRegion.scrollTop = 320;
        fireEvent.scroll(scrollRegion);
      });

      const input = await screen.findByLabelText("Message agent");
      fireEvent.change(input, { target: { value: "Stay at the newest message." } });
      scrollHeight = 1400;
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));

      await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
        chatComposer: true,
        sessionId: "agent-1",
        prompt: "Stay at the newest message.",
      }));
      await waitFor(() => expect(scrollRegion.scrollTop).toBe(1400));
    } finally {
      scrollHeightSpy.mockRestore();
    }
  });

  it("focuses the composer when requested", async () => {
    invokeMock.mockResolvedValue([]);

    render(<AgentChatView sessionId="agent-1" status="Idle" autoFocusComposer />);

    expect(await screen.findByLabelText("Message agent")).toHaveFocus();
  });

  it("keeps an empty composer compact and grows its message field for multiline input", async () => {
    const scrollHeightSpy = vi.spyOn(HTMLTextAreaElement.prototype, "scrollHeight", "get").mockReturnValue(72);
    invokeMock.mockResolvedValue([]);

    try {
      render(<AgentChatView sessionId="agent-1" status="Idle" />);

      const input = await screen.findByLabelText("Message agent");
      expect(input).toHaveStyle({ height: "28px", overflowY: "hidden" });
      expect(screen.getByRole("button", { name: "Send message" })).toBeDisabled();
      fireEvent.change(input, { target: { value: "line one\nline two" } });
      expect(input).toHaveValue("line one\nline two");
    } finally {
      scrollHeightSpy.mockRestore();
    }
  });

  it("notifies the parent when the requested composer focus is applied", async () => {
    invokeMock.mockResolvedValue([]);
    const onComposerAutoFocused = vi.fn();

    render(
      <AgentChatView
        sessionId="agent-1"
        status="Idle"
        autoFocusComposer
        onComposerAutoFocused={onComposerAutoFocused}
      />,
    );

    expect(await screen.findByLabelText("Message agent")).toHaveFocus();
    expect(onComposerAutoFocused).toHaveBeenCalledTimes(1);
  });

  it("can be controlled by a parent draft store", async () => {
    invokeMock.mockResolvedValue([]);
    const onDraftChange = vi.fn();

    render(
      <AgentChatView
        sessionId="agent-1"
        status="Idle"
        draft="Saved draft"
        onDraftChange={onDraftChange}
      />,
    );

    const input = await screen.findByLabelText("Message agent");
    expect(input).toHaveValue("Saved draft");

    fireEvent.change(input, { target: { value: "Updated draft" } });

    expect(onDraftChange).toHaveBeenCalledWith("Updated draft");
  });

  it("submits on Enter and keeps Shift Enter as textarea input", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "line one\nline two" } });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());

    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "line one\nline two",
    }));
  });

  it("submits on numpad Enter instead of inserting a textarea line break", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Inject this" } });
    fireEvent.keyDown(input, { code: "NumpadEnter", key: "NumpadEnter" });

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "Inject this",
    }));
    await waitFor(() => expect(input).toHaveValue(""));
  });

  it("keeps an older identical prompt and waits for producer rows for new submissions", async () => {
    let sends = 0;
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") {
        return Promise.resolve([
          event({
            id: "old-user-message",
            kind: "message",
            role: "user",
            text: "run tests",
            sequence: 1,
          }),
        ]);
      }
      if (command === "submit_prompt_to_agent") return Promise.resolve({
        chat_event_id: `generated:conversation:${++sends}`, chat_agent_id: "agent-1",
        chat_conversation_id: "conversation", chat_source_epoch: null,
      });
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    const input = await screen.findByLabelText("Message agent");
    expect(await screen.findAllByText("run tests")).toHaveLength(1);

    fireEvent.change(input, { target: { value: "run tests" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(input).toHaveValue(""));

    fireEvent.change(input, { target: { value: "run tests" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(input).toHaveValue(""));
    expect(sends).toBe(2);
    expect(screen.getAllByText("run tests")).toHaveLength(1);
  });

  it("renders one producer prompt even when its sequence is below the send snapshot", async () => {
    let loadCount = 0;
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") {
        loadCount += 1;
        const baseEvents = [
          event({
            id: "assistant-before-send",
            kind: "message",
            role: "assistant",
            text: "Ready.",
            sequence: 50,
          }),
        ];
        if (loadCount === 1) return Promise.resolve(baseEvents);
        return Promise.resolve([
          ...baseEvents,
          event({
            id: "captured-prompt",
            kind: "message",
            role: "user",
            text: "Summarize my status.",
            sequence: 2,
          }),
        ]);
      }
      if (command === "submit_prompt_to_agent") return Promise.resolve({
        chat_event_id: "generated:conversation:1", chat_agent_id: "agent-1",
        chat_conversation_id: "conversation", chat_source_epoch: null,
      });
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Summarize my status." } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    await waitFor(() => expect(loadCount).toBeGreaterThanOrEqual(2));
    await waitFor(() => expect(screen.getAllByText("Summarize my status.")).toHaveLength(1));
    expect(screen.getByText("Working...")).toBeInTheDocument();
  });

  it("keeps chat input editable while the agent is processing and still allows action required responses", async () => {
    const actionRequiredPage = deferred<AgentChatEvent[]>();
    const actionRequiredEvents = [
      event({
        id: "approval-required",
        session_id: "agent-2",
        kind: "approval",
        role: null,
        title: "Approval required",
        text: "Do you want to proceed?",
        status: "action_required",
        sequence: 1,
      }),
    ];
    invokeMock
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([])
      .mockReturnValueOnce(actionRequiredPage.promise)
      .mockResolvedValue(actionRequiredEvents);

    const { rerender } = render(<AgentChatView sessionId="agent-1" status="Processing" />);

    expect(await screen.findByLabelText("Message agent")).not.toBeDisabled();
    expect(screen.getByPlaceholderText("Message agent...")).toBeInTheDocument();

    rerender(<AgentChatView sessionId="agent-running" status="Running" />);

    expect(await screen.findByLabelText("Message agent")).not.toBeDisabled();
    expect(screen.getByPlaceholderText("Message agent...")).toBeInTheDocument();

    rerender(<AgentChatView sessionId="agent-2" status="Action Required" />);

    expect(await screen.findByLabelText("Message agent")).not.toBeDisabled();
    expect(invokeMock).toHaveBeenCalledWith("load_agent_chat_page", expect.objectContaining({ sessionId: "agent-2" }));

    await act(async () => {
      actionRequiredPage.resolve(actionRequiredEvents);
    });

    expect(await screen.findByPlaceholderText("Respond to action required...")).toBeInTheDocument();
  });

  it("turns the composer action into an interrupt control while the agent is executing", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "send_input_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Processing" />);

    await screen.findByLabelText("Message agent");
    const interruptButton = await screen.findByRole("button", { name: "Interrupt agent" });
    expect(interruptButton).toBeEnabled();

    fireEvent.click(interruptButton);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("send_input_to_agent", {
      sessionId: "agent-1",
      input: "\u0003",
    }));
  });

  it("queues typed chat text while the agent is executing", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") return Promise.resolve(undefined);
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    const { rerender } = render(<AgentChatView sessionId="agent-1" status="Processing" />);

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Follow up while you work" } });
    fireEvent.click(await screen.findByRole("button", { name: "Queue message" }));
    expect(await screen.findByText(/Queued until idle/)).toBeVisible();
    expect(input).toHaveFocus();
    fireEvent.change(input, { target: { value: "Next" } });
    fireEvent.keyDown(input, { key: "Enter" });
    rerender(<AgentChatView sessionId="agent-1" status="Action Required" />);
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
    rerender(<AgentChatView sessionId="agent-1" status="Idle" />);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("submit_prompt_to_agent", {
      chatComposer: true,
      sessionId: "agent-1",
      prompt: "Follow up while you work",
    }));
    rerender(<AgentChatView sessionId="agent-1" status="Idle" />);
    expect(input).toHaveValue("Next");
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "submit_prompt_to_agent")).toHaveLength(1);
    expect(invokeMock).not.toHaveBeenCalledWith("send_input_to_agent", {
      sessionId: "agent-1",
      input: "\u0003",
    });
  });

  it("never dispatches a cancelled or retired queue to a new agent", async () => {
    invokeMock.mockResolvedValue([]);
    const { rerender } = render(<AgentChatView sessionId="agent-1" status="Running" />);
    const input = screen.getByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "follow-up" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Cancel queue" }));
    rerender(<AgentChatView sessionId="agent-1" status="Idle" />);
    expect(input).toHaveValue("follow-up");
    rerender(<AgentChatView sessionId="agent-1" status="Running" />);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(screen.getByRole("button", { name: "Cancel queue" })).toBeVisible();
    rerender(<AgentChatView sessionId="agent-2" status="Idle" />);
    await act(async () => {});
    expect(screen.getByLabelText("Message agent")).toHaveValue("");
    expect(invokeMock).not.toHaveBeenCalledWith("submit_prompt_to_agent", expect.anything());
  });

  it("shows submit failures without clearing the draft", async () => {
    invokeMock.mockImplementation((command) => {
      if (command === "load_agent_chat_page") return Promise.resolve([]);
      if (command === "submit_prompt_to_agent") return Promise.reject(new Error("Input channel temporarily locked"));
      return Promise.reject(new Error(`unexpected command: ${command}`));
    });

    render(<AgentChatView sessionId="agent-1" status="Idle" />);

    const input = await screen.findByLabelText("Message agent");
    fireEvent.change(input, { target: { value: "Try again" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("Input channel temporarily locked");
    expect(input).toHaveValue("Try again");
  });

  it("refreshes the transcript while chat mode remains mounted", async () => {
    vi.useFakeTimers();
    invokeMock
      .mockResolvedValueOnce([
        event({
          id: "message-initial",
          kind: "message",
          role: "assistant",
          text: "Initial transcript",
          sequence: 1,
        }),
      ])
      .mockResolvedValueOnce([
        event({
          id: "message-updated",
          kind: "message",
          role: "assistant",
          text: "Updated transcript",
          sequence: 1,
        }),
      ])
      .mockResolvedValue([
        event({
          id: "message-updated",
          kind: "message",
          role: "assistant",
          text: "Updated transcript",
          sequence: 1,
        }),
      ]);

    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={10} />);

      await act(async () => {});
      expect(screen.getByText("Initial transcript")).toBeInTheDocument();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(10);
      });
      expect(screen.getByText("Updated transcript")).toBeInTheDocument();
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

  it("waits for the active Chat page before admitting another refresh", async () => {
    vi.useFakeTimers();
    const firstLoad = deferred<AgentChatEvent[]>();
    const secondLoad = deferred<AgentChatEvent[]>();
    invokeMock
      .mockReturnValueOnce(firstLoad.promise)
      .mockReturnValueOnce(secondLoad.promise);

    try {
      render(<AgentChatView sessionId="agent-1" refreshIntervalMs={10} />);

      await act(async () => {});
      expect(invokeMock).toHaveBeenCalledTimes(1);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10);
      });
      expect(invokeMock).toHaveBeenCalledTimes(1);

      await act(async () => {
        firstLoad.resolve([
          event({
            id: "newer-message",
            kind: "message",
            role: "assistant",
            text: "Newer transcript",
            sequence: 2,
          }),
        ]);
      });
      expect(screen.getByText("Newer transcript")).toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(10); });
      expect(invokeMock).toHaveBeenCalledTimes(2);

      await act(async () => {
        secondLoad.resolve([
          event({
            id: "older-message",
            kind: "message",
            role: "assistant",
            text: "Older transcript",
            sequence: 1,
          }),
        ]);
      });

      expect(screen.getByText("Older transcript")).toBeInTheDocument();
    } finally {
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });
  it("keeps the same transcript row and older pin through a later same-source reset", async () => {
    // SYNTHETIC_TRANSPORT_FRONTEND_UNIT_ONLY: actual view/hook/validator with mock IPC page transport.
    vi.useFakeTimers();
    const sourceRow = (label: string, provisional = false, sequence = 1) => event({
      id: "header-" + label,
      kind: "message",
      role: "user",
      text: label === "A" ? "Row A" : "Row " + label,
      sequence,
      metadata: {
        chat_source_ref: "source:" + label,
        chat_source_epoch: "fixture-source-epoch",
        chat_source_admission: "synthetic-admission",
        ...(provisional ? { chat_provisional: true } : {}),
      },
    });
    const withoutAdmission = (row: AgentChatEvent): AgentChatEvent => {
      const metadata = { ...row.metadata };
      delete metadata.chat_provisional;
      delete metadata.chat_source_admission;
      return { ...row, metadata };
    };
    const makePage = (overrides: Partial<AgentChatPage>) => olderReadPage({
      progress: "ready",
      ...overrides,
    });
    const provisional = ["A", "B", "C"].map((label, index) => sourceRow(label, true, index + 1));
    const recent = Array.from({ length: 80 }, (_, index) =>
      sourceRow("recent-" + String(index + 1).padStart(3, "0"), true, index + 4));
    const cohort = [...provisional, ...recent];
    const initial = makePage({
      revision: "dom-initial", progress: "provisional", events: provisional, next_before: "dom-older-cursor",
    });
    const recentPage = makePage({
      revision: "dom-recent", progress: "provisional", events: recent, next_before: "dom-older-cursor",
    });
    const olderReset = makePage({
      revision: "dom-older-reset", reset: true, progress: "provisional",
      events: recent, next_before: "dom-reset-cursor",
    });
    const laterReset = makePage({
      revision: "dom-later-reset", reset: true, progress: "ready",
      events: recent.map(withoutAdmission), next_before: "dom-later-cursor",
    });
    const bySource = new Map(cohort.map((row) => [row.metadata.chat_source_ref as string, row]));
    const renewalBatches = new Map<string, string[][]>();
    let laterPolls = 0;
    const isRequestRecord = (value: unknown): value is Record<string, unknown> =>
      typeof value === "object" && value !== null && !Array.isArray(value) && !(value instanceof ArrayBuffer);
    invokeMock.mockImplementation((command, args) => {
      if (command !== "load_agent_chat_page") return Promise.resolve(undefined);
      const request = isRequestRecord(args) ? args : undefined;
      const rawIds = request?.revalidateIds;
      if (Array.isArray(rawIds)) {
        const ids = rawIds.filter((id): id is string => typeof id === "string");
        const rows = ids.map((id) => {
          const row = bySource.get(id);
          if (!row) throw new Error("Synthetic IPC transport has no row for requested source ID: " + id);
          return row;
        });
        const revision = typeof request?.revision === "string" ? request.revision : "";
        renewalBatches.set(revision, [...(renewalBatches.get(revision) ?? []), ids]);
        return Promise.resolve(makePage({
          revision, progress: "ready", events: rows, revalidated_ids: ids,
          bytes_read: rows.length * 64, records_decoded: rows.length,
        }));
      }
      if (request?.cursor === "dom-older-cursor") return Promise.resolve(olderReset);
      if (request?.revision === undefined) return Promise.resolve(initial);
      if (request?.revision === initial.revision) return Promise.resolve(recentPage);
      if (request?.revision === recentPage.revision) return Promise.resolve(recentPage);
      if (request?.revision === olderReset.revision) {
        laterPolls += 1;
        return Promise.resolve(laterReset);
      }
      if (request?.revision === laterReset.revision) return Promise.resolve({ ...laterReset, reset: false });
      throw new Error("Unexpected synthetic IPC page request");
    });
    const view = render(
      <AgentChatView sessionId="agent-1" refreshIntervalMs={60_000} readOnly deferModelDiscovery />,
    );

    try {
      await act(async () => {});
      expect(screen.getByText("Row A")).toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
      expect(screen.getByText("Row recent-001")).toBeInTheDocument();
      const rowA = screen.getByText("Row A").closest<HTMLElement>("[data-chat-row-key]");
      expect(rowA).not.toBeNull();
      if (!rowA) throw new Error("Row A transcript element was not rendered");

      const olderButton = screen.getByRole("button", { name: "Load older transcript" });
      await act(async () => {
        fireEvent.click(olderButton);
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(renewalBatches.get(olderReset.revision)).toHaveLength(11);

      await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
      expect(laterPolls).toBe(1);
      expect(renewalBatches.get(laterReset.revision)).toHaveLength(11);
      const retainedRowA = screen.getByText("Row A").closest<HTMLElement>("[data-chat-row-key]");
      expect(retainedRowA).toBe(rowA);
      expect(screen.getByRole("button", { name: "Jump to latest" })).toBeEnabled();
      expect(screen.getByRole("button", { name: "Load older transcript" })).toBeEnabled();
    } finally {
      view.unmount();
      await settleOwnedDeferreds();
      vi.useRealTimers();
    }
  });

});

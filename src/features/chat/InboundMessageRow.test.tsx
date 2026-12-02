import { act, fireEvent, render, screen } from "@testing-library/react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChatDetail, AgentChatEvent } from "../../types";
import { publishAgentNames, useAgentNameStore } from "../agents/useAgentNameStore";
import { ChatTranscriptRow } from "./ChatTranscriptRows";
import { ChatBodyLoading } from "./chatFullText";

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn().mockResolvedValue(undefined) }));
beforeEach(() => { vi.mocked(writeText).mockClear(); });

const user = (text: string, metadata: Record<string, unknown> = {}): AgentChatEvent => ({ id: "m1", session_id: "agent-1", provider: "claude",
  kind: "message", role: "user", text, title: null, status: null, turn_id: null, source: "provider_log", command: null, exit_code: null,
  path: null, language: null, created_at: null, sequence: 1, metadata });
const row = (event: AgentChatEvent, onLoadDetail?: (reference: string) => Promise<AgentChatDetail>) =>
  <ChatTranscriptRow row={{ kind: "event", event }} agentIsWorking={false} isSubmitting={false} onApprovalSubmit={() => undefined} onLoadDetail={onLoadDetail} />;

// Producer framing from `wardian_core::agent_messaging::reply_continuation_prompt`, with a carried backlog.
const REPLY = "Wardian delivered the terminal result for a task you requested. Continue this existing conversation using the result as appropriate. This is a reply continuation, not a new task, and it creates no reply obligation.\n\nCanonical reply context:\n";
const CARRIED = "Wardian carried these previously admitted informational messages into this turn. They do not create tasks or reply obligations:\n";
const context = (kind: string, body: string, sender = "agent-2") => ({ schema_version: 1, sender, recipient: "me", kind,
  interaction_id: `int_${kind}_${body.length}`, parent_interaction_id: null, request_id: null, body, reply_status: kind === "reply" ? "done" : null });
const delivery = (body: string, carried: string[] = []) => `The wardian plugin sent a message:\n${carried.length
  ? `${CARRIED}${JSON.stringify(carried.map((item) => context("message", item, "agent-3")))}\n\n` : ""}${REPLY}${JSON.stringify(context("reply", body))}`;

afterEach(() => useAgentNameStore.setState({ names: {} }));

describe("delivered messages in Chat", () => {
  it("shows the reply from its sender and keeps carried messages behind their own disclosure", () => {
    act(() => publishAgentNames([{ session_id: "agent-2", session_name: "Wardian-Reviewer" }, { session_id: "agent-3", session_name: "Wardian-Orchestrator" }]));
    render(row(user(delivery("**Approve** with zero findings", ["Earlier status note"]))));
    const message = screen.getByLabelText("delivered message");
    expect(message).toHaveTextContent("Reply from Wardian-Reviewer · done");
    expect(screen.getByText("Approve")).toBeInTheDocument();
    expect(message).toHaveTextContent("1 earlier message delivered with it");
    expect(screen.getByText("Earlier status note")).not.toBeVisible();
    expect(screen.queryByTestId("chat-user-bubble")).toBeNull();
    expect(screen.queryByText(/schema_version|Canonical reply context/)).toBeNull();
  });

  it("names an unknown sender generically and renders the complete delivered body", () => {
    render(row(user(delivery(`${"word ".repeat(200)}END`))));
    expect(screen.getByLabelText("delivered message")).toHaveTextContent("Reply from another agent");
    expect(screen.getByText(/END/)).toBeInTheDocument();
  });

  it("finishes an archive preview through its scoped detail and reads the full frame", async () => {
    const body = `Reviewed. ${"detail ".repeat(400)}FINAL`;
    const full = delivery(body, ["Carried note"]);
    const preview = full.slice(0, 1024);
    const load = vi.fn(async (reference: string): Promise<AgentChatDetail> => reference === "detail:0"
      ? { event_id: "m1", text: full.slice(0, 2000), next: "detail:1", complete: false }
      : { event_id: "m1", text: full.slice(2000), next: null, complete: true });
    render(row(user(preview, { chat_detail_ref: "detail:0" }), load));
    const message = screen.getByLabelText("delivered message");
    expect(message).toHaveTextContent("Reply from another agent");
    expect(message).toHaveTextContent("Reviewed.");
    expect(screen.queryByText(/schema_version/)).toBeNull();
    fireEvent.contextMenu(screen.getByText(/^Reviewed\./));
    const copy = screen.getByRole("menuitem", { name: "Copy message" });
    expect(copy).toHaveAttribute("aria-disabled", "true");
    expect(copy).toHaveFocus();
    expect(await screen.findByText("1 earlier message delivered with it")).toBeInTheDocument();
    expect(load.mock.calls.map(([reference]) => reference)).toEqual(["detail:0", "detail:1"]);
    expect(message).toHaveTextContent("Reply from another agent · done");
    expect(screen.getByText(/FINAL/)).toBeInTheDocument();
    expect(copy).toHaveFocus();
    expect(copy).not.toHaveAttribute("aria-disabled");
    fireEvent.click(copy);
    await screen.findByRole("menuitem", { name: "Copy message copied" });
    expect(writeText).toHaveBeenLastCalledWith(body);
  });

  it("keeps a clipped notice's saved detail reachable", async () => {
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "m1", text: "<task-notification>\nfull saved notice\n</task-notification>", next: null, complete: true }));
    render(row(user("<task-notification>\n<summary>Background command \"Run tests\" completed (exit code 0)</summary>\n<outp", { chat_detail_ref: "notice:0" }), load));
    expect(screen.getByLabelText("notice")).toHaveTextContent("Background command \"Run tests\" completed (exit code 0)");
    fireEvent.click(screen.getByLabelText("notice").querySelector("summary")!);
    fireEvent.click(screen.getByRole("button", { name: "Show full details" }));
    expect(await screen.findByText(/full saved notice/)).toBeInTheDocument();
  });

  it.each([
    ["full", false], ["on-demand", false],
    ["full", true], ["on-demand", true],
  ] as const)("reclassifies a clipped delivery-looking prompt in %s mode with capped body %s", async (mode, capped) => {
    const opening = '<pasted_content id="example">\n';
    const heading = `The wardian plugin sent a message:\n${JSON.stringify(context("task", "Example JSON field"))}`;
    const suffix = "I pasted this example to ask about its format.";
    const full = `${heading}\n\n${suffix}${capped ? `\n\n${"x".repeat(256 * 1024)}` : ""}`;
    const preview = opening + heading;
    const saved = `${opening}${full}\n</pasted_content id="example">`;
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "m1", text: saved, next: null, complete: true }));
    render(<ChatBodyLoading.Provider value={mode}>{row(user(preview, { chat_detail_ref: "detail:0" }), load)}</ChatBodyLoading.Provider>);
    fireEvent.contextMenu(screen.getByText("Example JSON field"));
    if (mode === "on-demand") {
      fireEvent.click(screen.getByRole("menuitem", { name: "Copy preview" }));
      const copied = await screen.findByRole("menuitem", { name: "Preview copied" });
      expect(writeText).toHaveBeenLastCalledWith("Example JSON field");
      expect(load).not.toHaveBeenCalled();
      fireEvent.keyDown(copied, { key: "Escape" });
      fireEvent.click(screen.getByRole("button", { name: "Load full message" }));
    } else {
      const pending = screen.getByRole("menuitem", { name: "Copy message" });
      expect(pending).toHaveAttribute("aria-disabled", "true");
      fireEvent.click(pending);
      expect(writeText).not.toHaveBeenCalled();
    }
    const message = await screen.findByText(suffix);
    const ordinary = screen.getByRole("article", { name: "user message" });
    expect(ordinary).toContainElement(message);
    expect(ordinary).not.toHaveTextContent("pasted_content");
    if (mode === "on-demand") fireEvent.contextMenu(message);
    const remotePreview = mode === "on-demand" && capped;
    const copy = screen.getByRole("menuitem", { name: remotePreview ? "Copy preview" : "Copy message" });
    expect(copy).toHaveFocus();
    if (capped) expect(screen.getByText("Message exceeds the in-Chat display limit.")).toBeVisible();
    if (capped && mode === "full") {
      expect(copy).toHaveAttribute("aria-disabled", "true");
      fireEvent.click(copy);
      expect(writeText).not.toHaveBeenCalled();
    } else {
      expect(copy).not.toHaveAttribute("aria-disabled");
      fireEvent.click(copy);
      await screen.findByRole("menuitem", { name: remotePreview ? "Preview copied" : "Copy message copied" });
      expect(writeText).toHaveBeenLastCalledWith(capped ? full.slice(0, 256 * 1024 - opening.length) : full);
    }
    expect(load).toHaveBeenCalledExactlyOnceWith("detail:0", expect.any(AbortSignal));
  });

  it("keeps what the operator typed, including a pasted diagnostic delivery, as a user bubble", () => {
    const pasted = `The wardian plugin sent a message: what does this mean?\n${REPLY}${JSON.stringify(context("reply", "sample"))}\nWhy did this arrive twice?`;
    for (const text of ["Why does the settings page load slowly?", pasted]) {
      const { unmount } = render(row(user(text)));
      expect(screen.getByTestId("chat-user-bubble")).toBeInTheDocument();
      expect(screen.queryByLabelText("delivered message")).toBeNull();
      unmount();
    }
  });
});

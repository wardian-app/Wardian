import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChatDetail, AgentChatEvent } from "../../types";
import { derivePresentedChatRows } from "../grid/workLogPresentation";
import { ChatTranscriptRow } from "./ChatTranscriptRows";
import { ChatBodyLoading } from "./chatFullText";
import type { TurnWorkRow } from "./chatTurns";
import { withCollapsedTurnWork } from "./turnWorkRows";

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn().mockResolvedValue(undefined) }));
beforeEach(() => { vi.mocked(writeText).mockClear(); });

const event = (id: string, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "agent", provider: "claude", kind: "message",
  role: "assistant", text: null, title: null, status: null, turn_id: null, source: "provider_log", command: null, exit_code: null, path: null,
  language: null, created_at: null, sequence: 1, metadata: {}, ...fields });
const clipped = (id: string, preview: string) => event(id, { text: preview, metadata: { chat_detail_ref: `${id}:0`, chat_body_binding: `${id}-body` } });
const row = (item: AgentChatEvent, load?: (reference: string) => Promise<AgentChatDetail>) =>
  <ChatTranscriptRow row={{ kind: "event", event: item }} agentIsWorking={false} isSubmitting={false} onApprovalSubmit={() => undefined} onLoadDetail={load} />;

describe("full message text", () => {
  it("shows a clipped answer in full without a click", async () => {
    let finish!: (detail: AgentChatDetail) => void;
    const ending = new Promise<AgentChatDetail>((resolve) => { finish = resolve; });
    const load = vi.fn(async (reference: string): Promise<AgentChatDetail> => reference === "answer:0"
      ? { event_id: "answer", text: "The whole answer, ", next: "answer:1", complete: false }
      : ending);
    render(row(clipped("answer", "The whole ans"), load));
    fireEvent.contextMenu(screen.getByText("The whole ans"));
    const copy = screen.getByRole("menuitem", { name: "Copy message" });
    expect(copy).toHaveFocus();
    expect(copy).toHaveAttribute("aria-disabled", "true");
    expect(copy).toHaveAccessibleDescription("Loading full message…");
    fireEvent.click(copy);
    expect(writeText).not.toHaveBeenCalled();
    finish({ event_id: "answer", text: "including its ending.\n", next: null, complete: true });
    expect(await screen.findByText("The whole answer, including its ending.")).toBeVisible();
    expect(copy).toHaveFocus();
    expect(copy).not.toHaveAttribute("aria-disabled");
    fireEvent.click(copy);
    await screen.findByRole("menuitem", { name: "Copy message copied" });
    expect(writeText).toHaveBeenLastCalledWith("The whole answer, including its ending.\n");
    expect(load.mock.calls.map(([reference]) => reference)).toEqual(["answer:0", "answer:1"]);
    expect(screen.queryByRole("button", { name: "Show full details" })).toBeNull();
  });

  it("never fetches a complete message, and retries a failed read in the same bubble", async () => {
    const load = vi.fn().mockRejectedValueOnce(new Error("history updating"))
      .mockResolvedValueOnce({ event_id: "answer", text: "The **recovered** response.", next: null, complete: true });
    const { unmount } = render(row(event("short", { text: "Short and complete." }), load));
    expect(screen.getByText("Short and complete.")).toBeVisible();
    unmount();
    render(row(clipped("answer", "Preview of a long answer"), load));
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    expect(screen.getByText("Preview of a long answer")).toBeVisible();
    const retry = await screen.findByRole("button", { name: "Retry loading message" });
    fireEvent.contextMenu(screen.getByText("Preview of a long answer"));
    const copy = screen.getByRole("menuitem", { name: "Copy message" });
    expect(copy).toHaveAccessibleDescription("Full message unavailable");
    fireEvent.click(copy);
    expect(writeText).not.toHaveBeenCalled();
    fireEvent.keyDown(copy, { key: "Escape" });
    fireEvent.click(retry);
    expect(await screen.findByText("recovered", { selector: "strong" })).toBeVisible();
    expect(screen.queryByText("Preview of a long answer")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry loading message" })).toBeNull();
  });

  it("does not copy a Desktop message that exceeds the display limit", async () => {
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({
      event_id: "answer", text: "x".repeat(256 * 1024 + 1), next: null, complete: true,
    }));
    render(row(clipped("answer", "Clipped preview"), load));
    expect(await screen.findByText("Message exceeds the in-Chat display limit.")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Message actions" }));
    const copy = screen.getByRole("menuitem", { name: "Copy message" });
    expect(copy).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(copy);
    expect(writeText).not.toHaveBeenCalled();
  });

  it("shows a clipped pasted prompt in full without its paste tags", async () => {
    const paste = "<pasted_content id=\"p1\">\nRun the whole suite, then report.\n</pasted_content id=\"p1\">";
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "prompt", text: paste, next: null, complete: true }));
    render(row({ ...clipped("prompt", paste.slice(0, 40)), role: "user" }, load));
    expect(await screen.findByText("Run the whole suite, then report.")).toBeVisible();
    expect(screen.queryByText(/pasted_content/)).toBeNull();
  });

  it("loads desktop narration when turn work expands", async () => {
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "note", text: "Full narration", next: null, complete: true }));
    const events = [event("prompt", { role: "user", text: "Go" }), clipped("note", "Narration preview"),
      event("step", { kind: "tool_call", role: null, title: "Bash", command: "echo hi", status: "succeeded", exit_code: 0 }),
      event("answer", { text: "Done." })];
    const turn = withCollapsedTurnWork(derivePresentedChatRows(events)).find((item): item is TurnWorkRow => item.kind === "turn_work")!;
    render(<ChatTranscriptRow row={turn} agentIsWorking={false} isSubmitting={false} onApprovalSubmit={() => undefined} onLoadDetail={load} />);
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Worked · 1 step/ }));
    expect(await screen.findByText("Full narration")).toBeInTheDocument();
    expect(screen.queryByText("Narration preview")).toBeNull();
  });

  it("requests Remote bodies once and replaces the preview with Markdown", async () => {
    const load = vi.fn(async (reference: string): Promise<AgentChatDetail> => reference === "answer:0"
      ? { event_id: "answer", text: "**Saved ", next: "answer:1", complete: false }
      : { event_id: "answer", text: "answer**", next: null, complete: true });
    const initial = clipped("answer", "Clipped preview");
    const remote = (item: AgentChatEvent) => <ChatBodyLoading.Provider value="on-demand">{row(item, load)}</ChatBodyLoading.Provider>;
    const view = render(remote(initial));
    fireEvent.contextMenu(screen.getByText("Clipped preview"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy preview" }));
    const copied = await screen.findByRole("menuitem", { name: "Preview copied" });
    expect(writeText).toHaveBeenLastCalledWith("Clipped preview");
    expect(load).not.toHaveBeenCalled();
    fireEvent.keyDown(copied, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Load full message" }));
    expect(await screen.findByText("Saved answer", { selector: "strong" })).toBeVisible();
    expect(screen.queryByText("Clipped preview")).toBeNull();
    expect(view.container.querySelector("pre")).toBeNull();
    view.rerender(remote({ ...initial, metadata: { ...initial.metadata, chat_detail_ref: "renewed:0" } }));
    expect(screen.getByText("Saved answer", { selector: "strong" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Load full message" })).toBeNull();
    fireEvent.contextMenu(screen.getByText("Saved answer", { selector: "strong" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy message" }));
    await screen.findByRole("menuitem", { name: "Copy message copied" });
    expect(writeText).toHaveBeenLastCalledWith("**Saved answer**");
    expect(load.mock.calls.map(([reference]) => reference)).toEqual(["answer:0", "answer:1"]);
  });
});

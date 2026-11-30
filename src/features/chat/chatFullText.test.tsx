import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { AgentChatDetail, AgentChatEvent } from "../../types";
import { derivePresentedChatRows } from "../grid/workLogPresentation";
import { ChatTranscriptRow } from "./ChatTranscriptRows";
import type { TurnWorkRow } from "./chatTurns";
import { withCollapsedTurnWork } from "./turnWorkRows";

const event = (id: string, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "agent", provider: "claude", kind: "message",
  role: "assistant", text: null, title: null, status: null, turn_id: null, source: "provider_log", command: null, exit_code: null, path: null,
  language: null, created_at: null, sequence: 1, metadata: {}, ...fields });
const clipped = (id: string, preview: string) => event(id, { text: preview, metadata: { chat_detail_ref: `${id}:0`, chat_body_binding: `${id}-body` } });
const row = (item: AgentChatEvent, load?: (reference: string) => Promise<AgentChatDetail>) =>
  <ChatTranscriptRow row={{ kind: "event", event: item }} agentIsWorking={false} isSubmitting={false} onApprovalSubmit={() => undefined} onLoadDetail={load} />;

describe("full message text", () => {
  it("shows a clipped answer in full without a click", async () => {
    const load = vi.fn(async (reference: string): Promise<AgentChatDetail> => reference === "answer:0"
      ? { event_id: "answer", text: "The whole answer, ", next: "answer:1", complete: false }
      : { event_id: "answer", text: "including its ending.", next: null, complete: true });
    render(row(clipped("answer", "The whole ans"), load));
    expect(await screen.findByText("The whole answer, including its ending.")).toBeVisible();
    expect(load.mock.calls.map(([reference]) => reference)).toEqual(["answer:0", "answer:1"]);
    expect(screen.queryByRole("button", { name: "Show full details" })).toBeNull();
  });

  it("never fetches a complete message, and keeps the preview and its control when loading fails", async () => {
    const load = vi.fn().mockRejectedValue(new Error("history updating"));
    const { unmount } = render(row(event("short", { text: "Short and complete." }), load));
    expect(screen.getByText("Short and complete.")).toBeVisible();
    unmount();
    render(row(clipped("answer", "Preview of a long answer"), load));
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    expect(screen.getByText("Preview of a long answer")).toBeVisible();
    const more = screen.getByRole("button", { name: "Show full details" });
    expect(more).toBeVisible();
    // The control is a quiet icon: its label is a tooltip, not text in the transcript.
    expect(more).toHaveTextContent(/^$/);
    expect(more).toHaveAttribute("title", "Show full details");
  });

  it("shows a clipped pasted prompt in full without its paste tags", async () => {
    const paste = "<pasted_content id=\"p1\">\nRun the whole suite, then report.\n</pasted_content id=\"p1\">";
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "prompt", text: paste, next: null, complete: true }));
    render(row({ ...clipped("prompt", paste.slice(0, 40)), role: "user" }, load));
    expect(await screen.findByText("Run the whole suite, then report.")).toBeVisible();
    expect(screen.queryByText(/pasted_content/)).toBeNull();
  });

  it("leaves narration inside an open turn on demand", async () => {
    const load = vi.fn(async (): Promise<AgentChatDetail> => ({ event_id: "note", text: "Full narration", next: null, complete: true }));
    const events = [event("prompt", { role: "user", text: "Go" }), clipped("note", "Narration preview"),
      event("step", { kind: "tool_call", role: null, title: "Bash", command: "echo hi", status: "succeeded", exit_code: 0 }),
      event("answer", { text: "Done." })];
    const turn = withCollapsedTurnWork(derivePresentedChatRows(events)).find((item): item is TurnWorkRow => item.kind === "turn_work")!;
    render(<ChatTranscriptRow row={turn} agentIsWorking={false} isSubmitting={false} onApprovalSubmit={() => undefined} onLoadDetail={load} />);
    fireEvent.click(screen.getByRole("button", { name: /Worked · 1 step/ }));
    expect(screen.getByText("Narration preview")).toBeVisible();
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Show full details" }));
    expect(await screen.findByText("Full narration")).toBeInTheDocument();
  });
});

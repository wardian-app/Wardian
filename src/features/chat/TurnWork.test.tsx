import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { AgentChatEvent } from "../../types";
import { derivePresentedChatRows } from "../grid/workLogPresentation";
import { ChatTranscriptRow } from "./ChatTranscriptRows";
import type { TurnWorkRow } from "./chatTurns";
import { withCollapsedTurnWork } from "./turnWorkRows";

const step = (index: number): AgentChatEvent => ({ id: `step-${index}`, session_id: "agent-1", provider: "codex", kind: "tool_call", role: null,
  text: `output ${index}`, title: "Bash", status: "succeeded", turn_id: null, source: "provider_log", command: `echo ${index}`, exit_code: 0,
  path: null, language: "shell", created_at: null, sequence: index + 1, metadata: {} });
const prompt: AgentChatEvent = { ...step(0), id: "prompt", kind: "message", role: "user", text: "Run the steps", command: null, title: null };
const turnWork = (events: AgentChatEvent[]) => withCollapsedTurnWork(derivePresentedChatRows([prompt, ...events]))
  .find((row): row is TurnWorkRow => row.kind === "turn_work")!;
const props = { agentIsWorking: false, isSubmitting: false, onApprovalSubmit: () => undefined };
const summary = () => screen.getByRole("button", { name: /^Worked/ });
const output = (n: number) => screen.getByRole("button", { name: `Output for Ran echo ${n}` });

describe("TurnWork", () => {
  it("uses the live tense only for an unresolved active step and honors the producer's description", () => {
    const active = { ...step(1), command: "npm test", status: "running" as const, exit_code: null, turn_id: "call" };
    const live = (events: AgentChatEvent[]) => <ChatTranscriptRow {...props} agentIsWorking row={{ ...turnWork(events), trailing: true }} />;
    const view = render(live([active]));
    fireEvent.click(screen.getByRole("button", { name: "Working Running npm test" }));
    expect(screen.getByRole("button", { name: "Output for Running npm test" })).toBeVisible();
    view.rerender(live([active, { ...step(2), kind: "tool_result", turn_id: "call" }]));
    expect(screen.getByRole("button", { name: "Working Ran npm test" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Output for Ran npm test" })).toBeVisible();
    view.rerender(live([{ ...active, metadata: { tool_input: { description: "Run the settings tests" } } }]));
    expect(screen.getByRole("button", { name: "Working Run the settings tests" })).toBeVisible();
  });

  it("keeps open output mounted when individual events become a legacy group", () => {
    const events = [step(1), step(2)];
    const view = render(<ChatTranscriptRow {...props} row={turnWork(events)} />);
    expect(summary()).toHaveAccessibleName("Worked");
    fireEvent.click(summary());
    fireEvent.click(output(2));
    const detail = screen.getByText("output 2");
    expect(detail).toBeVisible();
    const group = turnWork([...events, step(3)]);
    expect(group.rows[0].kind).toBe("work_group");
    view.rerender(<ChatTranscriptRow {...props} row={group} />);
    expect(screen.getByText("output 2")).toBe(detail);
    expect(output(2)).toHaveAttribute("aria-expanded", "true");
    expect(screen.queryByTestId("chat-work-group")).toBeNull();
    expect(screen.queryByText("output 3")).toBeNull();
    expect(view.container.querySelectorAll("[data-step-key]")).toHaveLength(3);
    expect(summary()).toHaveAttribute("data-chat-anchor-keys", JSON.stringify(["step-1", "step-2", "step-3"]));
    fireEvent.contextMenu(output(3));
    expect(screen.getByRole("menuitem", { name: "Copy work log" })).toBeVisible();
    expect(screen.getByRole("menuitem", { name: "Copy activity output" })).toBeVisible();
  });

  it("requests paired details only from their owning step, retries, and keeps its continuation", async () => {
    const events = [{ ...step(1), text: null, turn_id: "call" },
      { ...step(2), kind: "tool_result" as const, command: null, text: "ok", turn_id: "call", metadata: { chat_detail_ref: "r:0" } },
      { ...step(3), text: null }];
    const load = vi.fn().mockRejectedValueOnce(new Error("retry")).mockResolvedValueOnce({ event_id: "step-2", text: "first", next: "r:1" })
      .mockResolvedValueOnce({ event_id: "step-2", text: " chunk", next: null });
    const row = turnWork(events);
    render(<ChatTranscriptRow {...props} row={row} onLoadDetail={load} />);
    fireEvent.click(summary());
    expect(load).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Output for Ran echo 3" })).toBeNull();
    fireEvent.click(output(1));
    fireEvent.click(await screen.findByRole("button", { name: "Retry output" }));
    const firstChunk = await screen.findByText("first");
    const details = document.getElementById(output(1).getAttribute("aria-controls")!)!;
    const viewport = firstChunk.closest<HTMLElement>(".chat-work-output")!;
    expect(details).toContainElement(viewport);
    let height = 900;
    let top = 0;
    Object.defineProperties(viewport, {
      scrollHeight: { get: () => height }, clientHeight: { value: 200 },
      scrollTop: { get: () => top, set: (value: number) => { top = Math.min(value, height - 200); } },
    });
    viewport.scrollTop = height;
    fireEvent.scroll(viewport);
    viewport.scrollTop = 50;
    fireEvent.scroll(viewport);
    expect(within(details).getByRole("button", { name: "Jump to latest output" })).toBeVisible();
    fireEvent.click(output(1));
    expect(details).not.toBeVisible();
    expect(screen.queryByRole("button", { name: "Read more" })).toBeNull();
    fireEvent.click(output(1));
    expect(screen.getByText("first")).toBe(firstChunk);
    expect(viewport.scrollTop).toBe(viewport.scrollHeight - viewport.clientHeight);
    // Chromium can deliver the reopen's programmatic scroll after a saved
    // chunk has grown but before ResizeObserver has realigned the tail.
    height += 180;
    fireEvent.scroll(viewport);
    expect(screen.queryByRole("button", { name: "Jump to latest output" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Read more" }));
    expect(await screen.findByText("first chunk")).toBeVisible();
    expect(load.mock.calls.map(([ref]) => ref)).toEqual(["r:0", "r:0", "r:1"]);
  });

  it("withholds unauthorized, pending and unavailable output controls", () => {
    const load = vi.fn();
    const events = [
      { ...step(1), text: null, metadata: { chat_detail_ref: "pending", chat_body_pending: true } },
      { ...step(2), text: null, metadata: { chat_detail_ref: "gone", chat_body_unavailable: true } },
      { ...step(3), metadata: { chat_provisional: true, chat_detail_ref: "preview" } },
      { ...step(4), metadata: { chat_detail_ref: "canonical" } },
    ];
    const row = turnWork(events);
    const view = render(<ChatTranscriptRow {...props} row={row} onLoadDetail={load} detailsDisabled />);
    fireEvent.click(summary());
    expect(screen.queryAllByRole("button", { name: /^Output for/ })).toHaveLength(0);
    view.rerender(<ChatTranscriptRow {...props} row={row} onLoadDetail={load} />);
    expect(screen.getAllByRole("button", { name: /^Output for/ })).toEqual([output(4)]);
    expect(load).not.toHaveBeenCalled();
  });

  it("restores expansion by bare display keys and keeps narration actions", async () => {
    const keys = new Set<string>();
    const expansion = { isOpen: (ids: string[]) => ids.some((id) => keys.has(id)),
      setOpen: (ids: string[], open: boolean) => ids.forEach((id) => open ? keys.add(id) : keys.delete(id)) };
    const row = turnWork([{ ...prompt, id: "note", role: "assistant", text: "Checking settings" }, step(1)]);
    const renderTurn = () => render(<ChatTranscriptRow {...props} row={row} workExpansion={expansion} />);
    const first = renderTurn();
    fireEvent.click(summary());
    expect([...keys]).toEqual(["note", "step-1"]);
    first.unmount();
    renderTurn();
    expect(summary()).toHaveAttribute("aria-expanded", "true");
    const note = screen.getByRole("article", { name: "assistant message" });
    fireEvent.contextMenu(within(note).getByText("Checking settings"));
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Copy message" })).toBeVisible());
  });
});

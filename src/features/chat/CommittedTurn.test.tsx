import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { committedChatFixture, splitCodexFinalFixture } from "../../test/committedChatFixture";
import { ChatTranscriptRow } from "./ChatTranscriptRows";
import { applyChatPage } from "./chatReadState";
import { deriveCommittedChatRows, mergeCommittedChatPresentation, useCommittedChatPresentation } from "./committedChatPresentation";
import { retainedStepText } from "./CommittedTurn";

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));
const props = { agentIsWorking: false, isSubmitting: false, onApprovalSubmit: vi.fn() };

describe("committed turns", () => {
  it("retains the committed answer and its details only for an unambiguous native Codex pair", () => {
    const { events, presentation, answer, response } = splitCodexFinalFixture();
    answer.metadata.chat_detail_ref = "detail:answer";
    response.metadata.chat_detail_ref = "detail:response";
    const joined = [...events, response];
    const rows = deriveCommittedChatRows(joined, presentation);
    expect(rows).toMatchObject([{ kind: "committed_turn", id: presentation.turns[0].turn_key, events, turn: presentation.turns[0] }]);
    const view = render(<ChatTranscriptRow {...props} row={rows[0]} />);
    expect(view.container.querySelector('[data-chat-anchor-keys*="response"]'))
      .toHaveAttribute("data-chat-anchor-keys", JSON.stringify([answer.id, response.id]));
    expect(joined[joined.length - 1]).toBe(response);
    expect(answer.metadata.chat_detail_ref).toBe("detail:answer");
    const retained = (...tail: typeof events) => deriveCommittedChatRows([...events, ...tail], presentation)
      .some((row) => row.kind === "event" && row.event.id === response.id);
    for (const change of [
      { provider_turn_id: "another-turn" }, { provider_turn_id: undefined }, { provider_session_id: "other" },
      { log_path: "another.jsonl" }, { chat_source_epoch: "other" }, { raw_type: "agent_message" },
      { codex_display_text_sha256: "a".repeat(64) }, { codex_display_text_bytes: undefined },
      { codex_display_turn_conflict: true }, { chat_turn_key: "other-owner" },
      { chat_turn_membership_partial: true }, { chat_turn_membership_contradiction: "conflict" },
      { chat_display_identity_sha256: "d".repeat(64) }, { chat_body_unavailable: true },
      { chat_compatibility_source_sequence: 15 }, { chat_provisional: true },
    ]) expect(retained({ ...response, metadata: { ...response.metadata, ...change } }), JSON.stringify(change)).toBe(true);
    expect(retained({ ...response, text: "Different answer" })).toBe(true);
    expect(retained({ ...response, provider: "claude" })).toBe(true);
    expect(retained({ ...events[1], id: "another-step" }, response)).toBe(true);
    expect(retained(response, { ...response, id: "repeat" })).toBe(true);
    presentation.state_event_refs.push({ turn_key: "another-turn", event_id: response.id });
    expect(retained(response)).toBe(true);
    presentation.state_event_refs.pop();
    delete answer.metadata.chat_detail_ref;
    expect(retained(response)).toBe(true);
    delete response.metadata.chat_detail_ref;
    answer.turn_id = "explicit-native-item";
    delete answer.metadata.chat_display_identity_sha256;
    expect(retained(response)).toBe(true);
  });

  it.each(["adopted", "mixed"])("keeps the %s standalone pair folded after an 80-record page", (origin) => {
    const { page, events, answer, response } = splitCodexFinalFixture();
    delete answer.metadata.chat_turn_key;
    delete answer.metadata.chat_display_identity_sha256;
    delete response.metadata.chat_display_identity_sha256;
    if (origin === "adopted") {
      answer.id = "archive-adoption:first";
      delete answer.metadata.chat_compatibility_source_sequence;
    }
    response.id = "archive-adoption:second";
    delete response.metadata.chat_compatibility_source_sequence;
    response.metadata.log_path = origin === "mixed" ? "import.jsonl" : answer.metadata.log_path;
    const later = Array.from({ length: 79 }, (_, index) => ({ ...events[0], id: `later-${index}` }));
    const recent = applyChatPage([], { ...page, presentation: undefined, events: [response, ...later], next_before: "previous" }, "recent");
    const joined = applyChatPage(recent, { ...page, presentation: undefined, events: [answer] }, "older");
    const rows = deriveCommittedChatRows(joined, null);
    expect(rows.filter((row) => row.kind === "event" && row.event.text === answer.text)).toHaveLength(1);
    expect(joined.slice(0, 2).map((event) => event.id)).toEqual([answer.id, response.id]);
  });

  it("shows one collapsed summary and final answer, and fetches output only inside an opened step", async () => {
    const { events, presentation, detail } = committedChatFixture();
    const load = vi.fn().mockResolvedValue(detail);
    const row = deriveCommittedChatRows(events, presentation)[0];
    const view = render(<ChatTranscriptRow {...props} row={row} onLoadStepDetail={load} />);
    expect(screen.getByTestId("chat-committed-turn")).toBeVisible();
    expect(screen.getByText("All 42 tests passed.")).toBeVisible();
    expect(screen.queryByText(/The configuration looks consistent/)).toBeNull();
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(screen.getByText(/The configuration looks consistent/)).toBeVisible();
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Output for Read sample.json" })[0]);
    await waitFor(() => expect(screen.getByText(/"valid": true/)).toBeVisible());
    expect(load).toHaveBeenCalledExactlyOnceWith("step:read");
    expect(screen.queryByRole("button", { name: "Show full details" })).toBeNull();
    view.rerender(<ChatTranscriptRow {...props} row={{ ...row }} onLoadStepDetail={load} />);
    expect(screen.getByRole("button", { name: "Worked for 12s" })).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: "Output for Read sample.json" })).toHaveAttribute("aria-expanded", "true");
  });

  it("keeps a positioned final outside clipped work without upgrading a prefix to a completed turn", () => {
    const { events, presentation } = committedChatFixture();
    const answer = { ...events[4], metadata: { chat_archive_positioned: true, provider_phase: "final_answer" } };
    const note = { ...events[2], metadata: { chat_archive_positioned: true, provider_phase: "commentary" } };
    const clipped = [events[1], answer, events[3], note];
    const prefix = { ...presentation, items: presentation.items.slice(1),
      turns: [{ ...presentation.turns[0], membership_complete: false, prefix_attributed: true, status: "incomplete" as const,
        references_complete: false, counts_complete: false, answer_recorded: false, answer_item_keys: [], prompt_item_keys: [] }] };
    for (const typed of [null, prefix]) {
      const rows = deriveCommittedChatRows(clipped, typed, undefined, true);
      expect(rows.map((row) => row.kind === "event" ? row.event.id : row.kind)).toEqual(["turn_work", "answer", "turn_work"]);
    }
    const unverified = deriveCommittedChatRows([events[1], events[4], events[3], note], prefix);
    expect(unverified).toHaveLength(1);
    const view = render(<ChatTranscriptRow {...props} row={unverified[0]} />);
    expect(screen.queryByText("All 42 tests passed.")).toBeNull();
    view.unmount();
  });

  it("ticks from the prompt time and removes the live action when the turn closes", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-01-01T00:00:34Z"));
      const { events, presentation } = committedChatFixture();
      events[0].created_at = "2026-01-01T00:00:00Z";
      presentation.turns[0].status = "running";
      const view = render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events, presentation)[0]} />);
      expect(screen.getByRole("button", { name: /Working for 34s.*Run focused tests/ })).toBeVisible();
      act(() => { vi.advanceTimersByTime(1000); });
      expect(screen.getByRole("button", { name: /Working for 35s/ })).toBeVisible();
      presentation.turns[0].status = "completed";
      presentation.turns[0].duration_ms = 134_000;
      view.rerender(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events, presentation)[0]} />);
      expect(screen.getByRole("button", { name: "Worked for 2m 14s" })).toBeVisible();
    } finally { vi.useRealTimers(); }
  });

  it("retries a failed detail request only when asked and leaves steps without output inert", async () => {
    const { events, presentation, detail } = committedChatFixture();
    presentation.items[3].step!.detail_availability = "unavailable";
    const load = vi.fn().mockRejectedValueOnce(new Error("offline")).mockResolvedValue(detail);
    render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events, presentation)[0]} onLoadStepDetail={load} />);
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(screen.queryByRole("button", { name: "Output for Run focused tests" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Output for Read sample.json" }));
    fireEvent.click(await screen.findByRole("button", { name: "Retry output" }));
    expect(await screen.findByText(/"valid": true/)).toBeVisible();
    expect(load).toHaveBeenCalledTimes(2);
  });

  it("falls back for incomplete membership, unknown version and native previews", () => {
    const { events, presentation, page } = committedChatFixture();
    expect(deriveCommittedChatRows(events, { ...presentation, turns: [{ ...presentation.turns[0], membership_complete: false }] })
      .every((row) => row.kind !== "committed_turn")).toBe(true);
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    const view = renderHook(({ current }) => useCommittedChatPresentation(current, events), { initialProps: { current: { ...page, presentation: { version: 99, payload: null } } } });
    expect(view.result.current).toBeNull(); expect(warning).toHaveBeenCalled(); warning.mockRestore();
    expect(deriveCommittedChatRows(events.map((event) => ({ ...event, metadata: { chat_provisional: true } })), presentation)
      .some((row) => row.kind === "committed_turn")).toBe(false);
  });

  it("extends one turn on Older pages without inferring counts from the subset", () => {
    const { events, presentation } = committedChatFixture();
    const tail = { ...presentation, turns: [{ ...presentation.turns[0], references_complete: false, counts_complete: false, step_count: 12 }], items: presentation.items.slice(2) };
    const merged = mergeCommittedChatPresentation(tail, { ...presentation, items: presentation.items.slice(0, 2) }, events);
    const rows = deriveCommittedChatRows(events, merged);
    expect(rows).toHaveLength(1);
    expect(rows[0].kind === "committed_turn" && rows[0].items).toHaveLength(5);
    const partial = deriveCommittedChatRows(events.slice(2), tail)[0];
    render(<ChatTranscriptRow {...props} row={partial} />);
    expect(screen.getByRole("button", { name: "Worked for 12s" })).toBeVisible();
    expect(screen.queryByText(/12 steps/)).toBeNull();
  });

  it("does not render both a canonical tail and legacy members of the same turn", () => {
    const { events, presentation } = committedChatFixture();
    const tagged = events.map((event) => ({ ...event, metadata: { ...event.metadata, chat_turn_key: presentation.turns[0].turn_key } }));
    expect(deriveCommittedChatRows(tagged, { ...presentation, items: presentation.items.slice(-2) })
      .some((row) => row.kind === "committed_turn")).toBe(false);
  });

  it("lets a proven running summary own the working indicator", () => {
    const { events, presentation } = committedChatFixture();
    presentation.turns[0].status = "running";
    const thinking = { ...events[1], id: "thinking", kind: "status" as const, source: "chat_ui", metadata: { chat_thinking_indicator: true } };
    expect(deriveCommittedChatRows([...events, thinking], presentation)).toHaveLength(1);
    expect(deriveCommittedChatRows([thinking], null)).toHaveLength(1);
  });

  it("loads the saved narration body when work expands", async () => {
    const { events, presentation } = committedChatFixture();
    events[2] = { ...events[2], metadata: { chat_detail_ref: "body:note", chat_body_binding: "note-body" } };
    const load = vi.fn().mockResolvedValue({ event_id: "note", text: "Complete saved narration body", next: null, complete: true });
    render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events, presentation)[0]} onLoadDetail={load} />);
    expect(load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(await screen.findByText("Complete saved narration body")).toBeVisible();
    expect(load).toHaveBeenCalledExactlyOnceWith("body:note", expect.any(AbortSignal));
  });

  it("keeps an answer-only page free of empty expanders and paging notes", () => {
    const { events, presentation } = committedChatFixture();
    const partial = { ...presentation, items: presentation.items.slice(-1), turns: [{ ...presentation.turns[0], references_complete: false }] };
    const view = render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events.slice(-1), partial)[0]} />);
    expect(screen.queryByRole("button", { name: "Worked for 12s" })).toBeNull();
    expect(screen.queryByText(/Earlier steps may be outside this page/)).toBeNull();
    expect(screen.getByText("All 42 tests passed.")).toBeVisible();
    view.rerender(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(events, presentation)[0]} />);
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(screen.getByText("Read sample.json")).toBeVisible();
    expect(screen.queryByText(/Earlier steps may be outside this page/)).toBeNull();
  });

  it("prunes evictions, retracts unsupported metadata and retires another revision or scope", () => {
    const { events, presentation, page } = committedChatFixture();
    const view = renderHook(({ current, retained }) => useCommittedChatPresentation(current, retained), { initialProps: { current: page, retained: events } });
    expect(view.result.current?.items).toHaveLength(5);
    view.rerender({ current: page, retained: events.slice(-1) });
    expect(view.result.current?.items).toHaveLength(1);
    view.rerender({ current: { ...page, revision: "next", presentation: undefined }, retained: events });
    expect(view.result.current).toBeNull();
    view.rerender({ current: { ...page, conversation_id: "other", presentation: undefined }, retained: [] });
    expect(view.result.current).toBeNull();
    expect(mergeCommittedChatPresentation(presentation, null, events)).toBeNull();
  });

  it("keeps clipped or partial JSON literal", () => {
    const { detail } = committedChatFixture();
    expect(retainedStepText(detail)).toContain('\n  "valid": true');
    for (const patch of [{ complete: false }, { truncated_before: true }, { pending: true }]) expect(retainedStepText({ ...detail, ...patch })).toBe(detail.text);
    expect(retainedStepText({ ...detail, text: '{"broken"' })).toBe('{"broken"');
  });

  it("keeps an interrupted turn's outcome visible when all its work is retained", () => {
    const { events, presentation } = committedChatFixture();
    presentation.items = presentation.items.filter((item) => item.kind !== "answer");
    presentation.turns[0] = { ...presentation.turns[0], status: "incomplete", answer_recorded: false, answer_item_keys: [] };
    const retained = events.filter((event) => event.id !== "answer");
    render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows(retained, presentation)[0]} />);
    expect(screen.getByRole("button", { name: "Incomplete" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("No final answer recorded")).toBeNull();
  });

  it("keeps approval actionable once while collapsed and a failed step visible", () => {
    const { events, presentation } = committedChatFixture();
    const approval = { ...events[1], id: "approval", status: "action_required" as const,
      text: "Do you want to proceed?\n> 1. Yes\n> 2. No" };
    presentation.items[1].step!.approval_ref = approval.id;
    presentation.items[1].step!.status = "failed";
    presentation.turns[0].failed_step_count = 1;
    presentation.state_event_refs.push({ event_id: approval.id, turn_key: presentation.turns[0].turn_key });
    const submit = vi.fn();
    render(<ChatTranscriptRow {...props} row={deriveCommittedChatRows([...events, approval], presentation)[0]} liveApprovalId="approval" onApprovalSubmit={submit} />);
    expect(screen.getAllByTestId("chat-approval-notice")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Send approval response 1: Yes" }));
    expect(submit).toHaveBeenCalledWith("1");
    fireEvent.click(screen.getByRole("button", { name: /Worked for 12s.*1 failed step/ }));
    expect(screen.getByText("Failed")).toBeInTheDocument();
  });

  it("mounts a bounded subset when a long list opens", () => {
    const { events, presentation } = committedChatFixture();
    const original = presentation.items[1];
    const work = Array.from({ length: 100 }, (_, index) => ({ ...original, item_key: `step:${index}`, event_refs: [`event:${index}`], order_key: `${index}`.padStart(4, "0") }));
    const workEvents = work.map((item) => ({ ...events[1], id: item.event_refs[0] }));
    presentation.items = work;
    presentation.turns[0] = { ...presentation.turns[0], step_count: 100 };
    render(<ChatTranscriptRow {...props} onLoadStepDetail={vi.fn()} row={deriveCommittedChatRows(workEvents, presentation)[0]} />);
    fireEvent.click(screen.getByRole("button", { name: "Worked for 12s" }));
    expect(screen.getAllByRole("button", { name: "Output for Read sample.json" }).length).toBeLessThan(50);
  });
});

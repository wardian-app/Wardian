import { describe, expect, it } from "vitest";
import type { AgentChatEvent, AgentChatPage } from "../../types";
import { absentLiveProjectionIds, applyChatPage, canAdmitOlderChatPage, chatReadProgress, chatRecentRefreshDelay, MAX_LOADED_CHAT_BYTES, MAX_LOADED_CHAT_HEADERS, utf8Window } from "./chatReadState";

const event = (id: string, metadata: Record<string, unknown> = {}): AgentChatEvent => ({
  id, session_id: "agent", provider: "codex", kind: "message", role: "user", text: "identical prompt",
  title: null, status: null, turn_id: null, source: null, command: null, exit_code: null,
  path: null, language: null, created_at: null, sequence: null, metadata,
});
const page = (events: AgentChatEvent[], overrides: Partial<AgentChatPage> = {}): AgentChatPage => ({
  session_id: "agent", conversation_id: "conversation", generation: "generation", source_epoch: "epoch",
  revision: "revision", events, next_before: null, unchanged: false, reset: false, progress: "ready",
  aliases: [], removed_ids: [], detail: null, bytes_read: 0, records_decoded: 0, ...overrides,
});

describe("bounded Chat state", () => {
  it("shares the original empty-window spacing and opening budget with admitted previews only", () => {
    for (const elapsed of [-1, 0, 99, 999, 1_000, 4_000]) {
      for (const interval of [50, 3_000]) {
        const emptyDelay = chatRecentRefreshDelay(interval, 5_000, 5_000 + elapsed, false);
        expect(chatRecentRefreshDelay(interval, 5_000, 5_000 + elapsed, true, true)).toBe(emptyDelay);
        expect(chatRecentRefreshDelay(interval, 5_000, 5_000 + elapsed, true)).toBe(interval);
        expect(chatRecentRefreshDelay(interval, 5_000, 5_000 + elapsed, true, false)).toBe(interval);
        expect(emptyDelay).toBe(elapsed >= 0 && elapsed < 1_000 ? Math.min(interval, 100) : interval);
      }
    }
  });

  it("distinguishes bounded no-row, unavailable, disabled, and partial history from empty success", () => {
    expect(chatReadProgress("ready", false)).toBeNull();
    expect(chatReadProgress("provisional", false)).toContain("No public message");
    expect(chatReadProgress("provisional", true)).toContain("Recent messages available");
    expect(chatReadProgress("privacy_disabled", false)).toContain("logging is disabled");
    expect(chatReadProgress("source_unavailable", false)).toContain("not available");
    expect(chatReadProgress("no_recent", false)).toContain("not available yet");
    expect(chatReadProgress("source_gap", false)).toBe("Recent history could not be read yet.");
    expect(chatReadProgress("source_gap", true)).toContain("Verified recent messages");
    expect(chatReadProgress("capture_source_replaced", true)).toContain("replaced");
    expect(chatReadProgress("capture_source_replaced", true)).toContain("paused");
  });

  it("preserves distinct producer identities with equal text across polls", () => {
    const current = [event("source:1", { chat_provisional: true })];
    expect(applyChatPage(current, page([], { unchanged: true }), "recent")).toBe(current);
    const nextPage = page([event("source:2")]);
    const next = applyChatPage(current, nextPage, "recent");
    expect(next.map((row) => row.id)).toEqual(["source:1", "source:2"]);
    expect(applyChatPage(next, nextPage, "recent")).toEqual(next);
  });

  it("applies live approval tombstones in a pinned Older window without admitting new projections", () => {
    const history = event("history");
    const approval = event("approval", { chat_live_projection: true, approval_source: "claude_permission_hook" });
    const current = [history, approval];
    const removed = applyChatPage(current, page([], { unchanged: true, removed_ids: [approval.id] }), "recent", "older");
    expect(removed.map((row) => row.id)).toEqual([history.id]);

    const newApproval = event("new-approval", { chat_live_projection: true });
    expect(applyChatPage([history], page([], { unchanged: true, live_projections: [newApproval] }), "recent", "older"))
      .toEqual([history]);
    expect(applyChatPage([history], page([], { unchanged: true, live_projections: [newApproval] }), "recent", "recent")
      .map((row) => row.id)).toEqual([history.id, newApproval.id]);
  });

  it("reconciles absent live approvals only from complete Recent snapshots", () => {
    const history = event("history");
    const approval = event("approval", { chat_live_projection: true });
    const current = [history, approval];
    const replacementRuntime = page([], { unchanged: true });

    expect(absentLiveProjectionIds(current, replacementRuntime, "recent")).toEqual([approval.id]);
    expect(applyChatPage(current, replacementRuntime, "recent", "older")).toEqual([history]);
    expect(applyChatPage(current, page([], { unchanged: true, older_page: true }), "recent", "older"))
      .toEqual(current);
    expect(applyChatPage(current, page([], { unchanged: true, revalidated_ids: [] }), "recent", "older"))
      .toEqual(current);
  });

  it("uses only verified aliases to replace an observation in its existing slot", () => {
    const current = [event("source:outside-tail", { chat_provisional: true }), event("recent")];
    const next = applyChatPage(current, page([event("generated:conversation:1", { generated: true })], {
      aliases: [{ observation_id: "source:outside-tail", canonical_id: "generated:conversation:1" }],
    }), "recent");
    expect(next.map((row) => row.id)).toEqual(["generated:conversation:1", "recent"]);
    expect(next[0].metadata.chat_display_key).toBe("source:outside-tail");
  });

  it("retains the visible observation slot when its canonical row was loaded earlier", () => {
    const canonical = event("generated:conversation:1", { generated: true });
    const current = [canonical, event("middle"), event("source:visible", { chat_provisional: true })];
    const next = applyChatPage(current, page([], {
      aliases: [{ observation_id: "source:visible", canonical_id: canonical.id }],
    }), "recent");
    expect(next.map((row) => row.id)).toEqual(["middle", canonical.id]);
    expect(next[1].metadata.chat_display_key).toBe("source:visible");
  });

  it("retains an unresolved observation outside the canonical recent window under the same admission", () => {
    const observed = event("source:outside-tail", { chat_provisional: true, chat_source_epoch: "epoch", chat_source_admission: "admission" });
    const recent = event("source:recent", { chat_provisional: true, chat_source_epoch: "epoch", chat_source_admission: "admission" });
    const canonical = event("generated:conversation:1", { generated: true });
    const next = applyChatPage([observed], page([canonical, recent], { reset: true }), "recent");
    expect(next.map((row) => row.id)).toEqual([observed.id, canonical.id, recent.id]);
    expect(next[0].metadata.chat_display_key).toBe(observed.id);
    const changed = { ...recent, metadata: { ...recent.metadata, chat_source_admission: "changed" } };
    expect(applyChatPage([observed], page([canonical, changed], { reset: true }), "recent").map((row) => row.id)).toEqual([canonical.id, recent.id]);
  });

  it("does not load unseen older headers through refresh, but prepends requested pages", () => {
    const current = [event("latest")];
    const older = event("older", { chat_older_header: true });
    expect(applyChatPage(current, page([older]), "recent").map((row) => row.id)).toEqual(["latest"]);
    expect(applyChatPage(current, page([older]), "older").map((row) => row.id)).toEqual(["older", "latest"]);
  });

  it("places newly captured history before the retained answer in producer order", () => {
    const answer = event("answer");
    const initial = applyChatPage([], page([event("loaded-history"), answer], { progress: "indexing" }), "recent");
    const refreshed = applyChatPage(initial, page([event("newly-captured-history"), answer], { progress: "indexing" }), "recent");
    expect(refreshed.map((row) => row.id)).toEqual(["loaded-history", "newly-captured-history", "answer"]);
    expect(refreshed[2].metadata.chat_display_key).toBe("answer");
  });

  it("retains a requested older page beyond 640 rows and updates its loaded window without snapping to recent", () => {
    const current = Array.from({ length: 640 }, (_, index) => event(String(index + 361)));
    const older = Array.from({ length: 80 }, (_, index) => event(String(index + 281)));
    expect(canAdmitOlderChatPage(page(older))).toBe(true);
    const next = applyChatPage(current, page(older), "older");
    expect(next.map((row) => row.id)).toEqual(Array.from({ length: 640 }, (_, index) => String(index + 281)));
    const changed = { ...event("300"), text: "Updated loaded row" };
    const refreshed = applyChatPage(next, page([changed, event("canonical-320"), event("1001")], {
      aliases: [{ observation_id: "320", canonical_id: "canonical-320" }], removed_ids: ["310"],
    }), "recent", "older");
    expect(refreshed[0].id).toBe("281");
    expect(refreshed.find((row) => row.id === "300")?.text).toBe(changed.text);
    expect(refreshed.find((row) => row.id === "canonical-320")?.metadata.chat_display_key).toBe("320");
    expect(refreshed.some((row) => row.id === "310" || row.id === "1001")).toBe(false);
  });

  it("retains the requested older page at the byte cap and refuses a page that cannot fit", () => {
    const large = (id: string) => ({ ...event(id), text: "x".repeat(4096) });
    const current = applyChatPage([], page(Array.from({ length: 620 }, (_, index) => large(String(index + 100)))), "recent");
    expect(current.length).toBeLessThan(MAX_LOADED_CHAT_HEADERS);
    const older = Array.from({ length: 20 }, (_, index) => large(`older-${index}`));
    const next = applyChatPage(current, page(older), "older");
    expect(next.slice(0, 20).map((row) => row.id)).toEqual(older.map((row) => row.id));
    expect(next.some((row) => row.id === current[current.length - 1].id)).toBe(false);
    expect(new TextEncoder().encode(JSON.stringify(next)).length).toBeLessThanOrEqual(MAX_LOADED_CHAT_BYTES);
    expect(canAdmitOlderChatPage(page([{ ...event("too-large"), text: "x".repeat(MAX_LOADED_CHAT_BYTES) }]))).toBe(false);
  });

  it("bounds loaded headers and UTF-8 body windows", () => {
    const rows = Array.from({ length: 1000 }, (_, index) => event(String(index)));
    const next = applyChatPage([], page(rows), "recent");
    expect(next).toHaveLength(MAX_LOADED_CHAT_HEADERS);
    expect(new TextEncoder().encode(JSON.stringify(next)).length).toBeLessThan(MAX_LOADED_CHAT_BYTES);
    const body = utf8Window("🙂".repeat(20_000), 64 * 1024);
    expect(new TextEncoder().encode(body).length).toBeLessThanOrEqual(64 * 1024);
    expect(body).not.toContain("�");
  });
});

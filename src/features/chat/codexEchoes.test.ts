import { describe, expect, it } from "vitest";
import type { AgentChatEvent } from "../../types";
import { withoutCodexEchoes } from "./codexEchoes";

let sequence = 0;
const event = (id: string, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "agent", provider: "codex", kind: "message",
  role: "assistant", text: null, title: null, status: null, turn_id: null, source: "provider_log", command: null, exit_code: null, path: null,
  language: null, created_at: null, sequence: ++sequence, metadata: {}, ...fields });
const message = (id: string, role: "user" | "assistant", raw: string, text: string, extra: Partial<AgentChatEvent> = {}) =>
  event(id, { role, text, metadata: { raw_type: raw }, ...extra });
const ids = (events: AgentChatEvent[]) => withoutCodexEchoes(events).map((item) => item.id);

describe("withoutCodexEchoes", () => {
  it("keeps one copy of a Codex prompt and of its answer", () => {
    expect(ids([
      message("p1", "user", "message", "Run the checks"), message("p2", "user", "user_message", "Run the checks"),
      event("tool", { kind: "tool_call", role: null, title: "exec" }),
      message("a1", "assistant", "agent_message", "All green."),
      event("tokens", { kind: "status", role: null, text: "token count" }),
      message("a2", "assistant", "message", "All green.\n\n<oai-mem-citation>internal</oai-mem-citation>"),
    ])).toEqual(["p1", "tool", "a1", "tokens"]);
  });

  it("keeps real repeats: after a step, from the same record type, or with different text", () => {
    expect(ids([
      message("a1", "assistant", "agent_message", "Retrying."), event("tool", { kind: "tool_call", role: null }),
      message("a2", "assistant", "message", "Retrying."),
      message("b1", "assistant", "agent_message", "Again."), message("b2", "assistant", "agent_message", "Again."),
      message("c1", "assistant", "agent_message", "First."), message("c2", "assistant", "message", "Second."),
    ])).toEqual(["a1", "tool", "a2", "b1", "b2", "c1", "c2"]);
  });

  it("leaves other providers untouched", () => {
    expect(ids([message("x1", "assistant", "agent_message", "Same", { provider: "claude" }),
      message("x2", "assistant", "message", "Same", { provider: "claude" })])).toEqual(["x1", "x2"]);
  });
});

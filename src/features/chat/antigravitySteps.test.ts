import { describe, expect, it } from "vitest";
import type { AgentChatEvent } from "../../types";
import { withReadableAntigravitySteps } from "./antigravitySteps";

let sequence = 0;
const event = (id: string, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "agent", provider: "antigravity",
  kind: "tool_call", role: "assistant", text: null, title: "Tool call", status: null, turn_id: null, source: "provider_log", command: null,
  exit_code: null, path: null, language: null, created_at: null, sequence: ++sequence, metadata: {}, ...fields });
const call = (id: string, tool: string, text: string, extra: Partial<AgentChatEvent> = {}) =>
  event(id, { text, metadata: { raw_type: tool, tool_name: tool, tool_call_id: `call-${id}`, tool_input: {} }, ...extra });
const result = (id: string, text: string) => event(id, { kind: "tool_result", role: "tool", title: "Generic action", status: "unknown", text, metadata: { raw_type: "GENERIC" } });

describe("withReadableAntigravitySteps", () => {
  it("labels calls from their tool and input", () => {
    const [read, ranged, write, edit, task, plan, other] = withReadableAntigravitySteps([
      call("r", "read_file", JSON.stringify({ Path: "D:\\work\\notes\\AGENTS.md" })),
      call("rr", "read_file", JSON.stringify({ Path: "/repo/src/app.ts", StartLine: 10, EndLine: 40 })),
      call("w", "write_file", JSON.stringify({ Path: "/repo/README.md", Content: "# Title\n" })),
      call("e", "edit_file", JSON.stringify({ Path: "/repo/a.ts", Target: "old()", Replacement: "next()" })),
      call("t", "manage_task", JSON.stringify({ Action: "kill", TaskId: "task-1" })),
      call("p", "update_steps", JSON.stringify({ steps: [] })),
      call("o", "list_dir", JSON.stringify({ Path: "/repo" })),
    ]);
    // A read is not a changed file, so it sets no path.
    expect(read).toMatchObject({ title: "Read AGENTS.md", path: null, text: null });
    expect(ranged.title).toBe("Read app.ts (lines 10–40)");
    expect(write).toMatchObject({ title: "Write README.md", text: "# Title\n" });
    expect(edit).toMatchObject({ title: "Edit a.ts", text: "-old()\n+next()", language: "diff" });
    expect(task.title).toBe("Task: kill");
    expect(plan.title).toBe("Update plan");
    expect(other.title).toBe("List dir");
  });

  it("names a clipped input's file without parsing the whole JSON", () => {
    const [clipped] = withReadableAntigravitySteps([call("w", "write_file", '{"Path":"C:\\\\Users\\\\me\\\\draft.md","Content":"long body cut sho')]);
    expect(clipped).toMatchObject({ title: "Write draft.md", path: "C:\\Users\\me\\draft.md" });
  });

  it("pairs a result with the call before it and drops its header", () => {
    const events = withReadableAntigravitySteps([
      call("a", "run_command", "npm test", { command: "npm test", title: "Run command" }),
      result("ra", "Created At: 2026-11-24T23:22:58-05:00\nCompleted At: 2026-11-24T23:23:01-05:00\n42 passed"),
      event("note", { kind: "message", text: "Tests pass." }),
      result("orphan", "Created At: x\nCompleted At: y\nstray"),
    ]);
    expect(events[1]).toMatchObject({ text: "42 passed", title: "Result", status: null, metadata: { tool_call_id: "call-a" } });
    expect(events[3].metadata.tool_call_id).toBeUndefined();
    expect(events[3].text).toBe("stray");
  });

  it("leaves other providers alone", () => {
    const claude = { ...call("c", "read_file", "{}"), provider: "claude" };
    expect(withReadableAntigravitySteps([claude])).toEqual([claude]);
  });
});

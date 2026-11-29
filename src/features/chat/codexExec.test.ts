import { describe, expect, it } from "vitest";
import type { AgentChatEvent } from "../../types";
import { codexExecSummary, withReadableCodexExec } from "./codexExec";

const event = (id: string, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "agent", provider: "codex", kind: "tool_call",
  role: null, text: null, title: "exec", status: "succeeded", turn_id: null, source: "provider_log", command: null, exit_code: null, path: null,
  language: null, created_at: null, sequence: 1, metadata: {}, ...fields });

describe("codexExecSummary", () => {
  it("reads shell commands from exec_command calls, in any quoting", () => {
    expect(codexExecSummary('const r = await tools.exec_command({ cmd: "npm run test -- settings" }); text(r);'))
      .toEqual({ command: "npm run test -- settings", title: null });
    expect(codexExecSummary("await tools.exec_command({cmd:'git status'}); await tools.exec_command({ \"cmd\": `echo \"hi\"` });"))
      .toEqual({ command: "git status\necho \"hi\"", title: null });
    expect(codexExecSummary('await tools.exec_command({ cmd: "printf \\"a\\\\nb\\"" });').command).toBe('printf "a\\nb"');
  });

  it("describes other tool calls instead of showing the program", () => {
    expect(codexExecSummary('const r = await tools.write_stdin({session_id:78677, chars:"", yield_time_ms:30000});').title).toBe("Read session output");
    expect(codexExecSummary('await tools.write_stdin({session_id:1, chars:"y\\n"});').title).toBe("Send input to session");
    expect(codexExecSummary("const r = await tools.clock__curr_time({}); text(r.current_time);").title).toBe("Check the time");
    expect(codexExecSummary("await tools.list_mcp_resources({});").title).toBe("Call list mcp resources");
    expect(codexExecSummary("text(1 + 1);")).toEqual({ command: null, title: null });
  });
});

describe("withReadableCodexExec", () => {
  it("labels exec steps, drops the result header and the empty task_started marker", () => {
    const events = withReadableCodexExec([
      event("started", { title: "task_started", status: "running", metadata: { raw_type: "task_started" } }),
      event("call", { metadata: { raw_type: "custom_tool_call", tool_input_text: 'await tools.exec_command({ cmd: "git diff --stat" });' } }),
      event("out", { kind: "tool_result", role: "tool", text: "Script completed\nWall time 1.6 seconds\nOutput:\n2 files changed", metadata: { raw_type: "custom_tool_call_output" } }),
      event("running", { kind: "tool_result", role: "tool", text: "Script running with cell 12\npartial", metadata: { raw_type: "custom_tool_call_output" } }),
    ]);
    expect(events.map((item) => item.id)).toEqual(["call", "out", "running"]);
    expect(events[0]).toMatchObject({ command: "git diff --stat", language: "shell", title: "exec" });
    expect(events[1].text).toBe("2 files changed");
    expect(events[2].text).toBe("Script running with cell 12\npartial");
  });

  it("leaves other providers and commands already set alone", () => {
    const claude = event("c", { provider: "claude", metadata: { raw_type: "task_started" } });
    const set = event("s", { command: "ls", metadata: { raw_type: "custom_tool_call", tool_input_text: 'tools.exec_command({cmd:"pwd"})' } });
    expect(withReadableCodexExec([claude, set])).toEqual([claude, set]);
  });
});

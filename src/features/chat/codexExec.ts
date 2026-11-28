import type { AgentChatEvent } from "../../types";

/**
 * Codex's `exec` tool runs a short JavaScript program that calls
 * `tools.<name>(…)`; the shell command, when there is one, sits inside it as
 * `exec_command({ cmd: "…" })`. Its result starts with a fixed
 * "Script completed / Wall time … / Output:" header. Chat reads the program to
 * label the step and drops the header, so a step reads as the command it ran.
 */
const CALL = /\btools\.([A-Za-z_]\w*)\s*\(/;
const COMMAND = /\bexec_command\s*\(\s*\{\s*["']?cmd["']?\s*:\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)/g;
const RESULT_HEADER = /^Script completed\r?\nWall time [\d.]+ seconds\r?\nOutput:(?:\r?\n|$)/;

function unquote(literal: string): string {
  if (literal.startsWith("\"")) {
    try { return JSON.parse(literal) as string; } catch { /* fall through */ }
  }
  return literal.slice(1, -1).replace(/\\(["'`\\])/g, "$1").replace(/\\n/g, "\n").replace(/\\t/g, "\t");
}

/** What an `exec` program does: its shell commands, or a description of its first tool call. */
export function codexExecSummary(program: string): { command: string | null; title: string | null } {
  const commands = [...program.matchAll(COMMAND)].map((match) => unquote(match[1]).trim()).filter(Boolean);
  if (commands.length) return { command: commands.join("\n"), title: null };
  const tool = CALL.exec(program)?.[1];
  if (!tool) return { command: null, title: null };
  if (tool === "write_stdin") return { command: null, title: /\bchars\s*:\s*(["'`])\1/.test(program) ? "Read session output" : "Send input to session" };
  if (tool === "clock__curr_time") return { command: null, title: "Check the time" };
  return { command: null, title: `Call ${tool.replace(/_+/g, " ").trim()}` };
}

const rawType = (event: AgentChatEvent) => typeof event.metadata.raw_type === "string" ? event.metadata.raw_type : null;

export function withReadableCodexExec(events: AgentChatEvent[]): AgentChatEvent[] {
  const result: AgentChatEvent[] = [];
  for (const event of events) {
    if (event.provider !== "codex") { result.push(event); continue; }
    const raw = rawType(event);
    // A lifecycle marker with no content; it is not a step.
    if (raw === "task_started" && !event.text?.trim()) continue;
    const program = typeof event.metadata.tool_input_text === "string" ? event.metadata.tool_input_text : null;
    if (raw === "custom_tool_call" && program && !event.command) {
      const { command, title } = codexExecSummary(program);
      result.push(command ? { ...event, command, language: event.language ?? "shell" } : title ? { ...event, title } : event);
      continue;
    }
    if (raw === "custom_tool_call_output" && event.text && RESULT_HEADER.test(event.text)) {
      result.push({ ...event, text: event.text.replace(RESULT_HEADER, "") });
      continue;
    }
    result.push(event);
  }
  return result;
}

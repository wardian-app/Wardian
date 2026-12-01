import type { AgentChatEvent } from "../../types";

/**
 * Antigravity tool calls arrive titled "Tool call" with their JSON input as
 * text, and their results titled "Generic action" with no call id and a fixed
 * "Created At / Completed At" header. Chat labels each call from its tool name
 * and input, shows file content or an edit as text, pairs a result with the
 * call directly before it, and drops the header, so a step reads like a step.
 */
const RESULT_HEADER = /^Created At: [^\n]*\r?\nCompleted At: [^\n]*\r?\n?/;
const PATH = /"Path"\s*:\s*"((?:[^"\\]|\\.)*)"/;

function input(text: string | null): Record<string, unknown> | null {
  if (!text?.trim().startsWith("{")) return null;
  try {
    const value: unknown = JSON.parse(text);
    return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
  } catch {
    return null;
  }
}

function pathOf(fields: Record<string, unknown> | null, text: string | null): string | null {
  if (typeof fields?.Path === "string") return fields.Path;
  const literal = text ? PATH.exec(text)?.[1] : undefined;
  if (literal === undefined) return null;
  try { return JSON.parse(`"${literal}"`) as string; } catch { return literal; }
}

const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
const humanize = (name: string) => name.replace(/_+/g, " ").trim().replace(/^./, (first) => first.toUpperCase());

function labeled(event: AgentChatEvent): AgentChatEvent {
  const tool = typeof event.metadata.tool_name === "string" ? event.metadata.tool_name
    : typeof event.metadata.raw_type === "string" ? event.metadata.raw_type : null;
  if (!tool || event.command) return event;
  const fields = input(event.text);
  const path = pathOf(fields, event.text);
  const file = path ? baseName(path) : null;
  switch (tool) {
    case "read_file": {
      const lines = typeof fields?.StartLine === "number"
        ? ` (lines ${fields.StartLine}${typeof fields.EndLine === "number" ? `–${fields.EndLine}` : "+"})` : "";
      // A read leaves `path` unset; a path marks a file the step changed.
      return { ...event, title: file ? `Read ${file}${lines}` : "Read file", text: fields ? null : event.text };
    }
    case "write_file":
      return { ...event, title: file ? `Write ${file}` : "Write file", path: path ?? event.path,
        text: typeof fields?.Content === "string" ? fields.Content : event.text };
    case "edit_file": {
      const edit = typeof fields?.Target === "string" && typeof fields.Replacement === "string"
        ? [...fields.Target.split("\n").map((line) => `-${line}`), ...fields.Replacement.split("\n").map((line) => `+${line}`)].join("\n") : null;
      return { ...event, title: file ? `Edit ${file}` : "Edit file", path: path ?? event.path,
        ...(edit !== null ? { text: edit, language: "diff" } : {}) };
    }
    case "manage_task":
      return { ...event, title: typeof fields?.Action === "string" ? `Task: ${fields.Action}` : "Manage task" };
    case "update_steps":
      return { ...event, title: "Update plan" };
    default:
      return event.title === "Tool call" ? { ...event, title: humanize(tool) } : event;
  }
}

export function withReadableAntigravitySteps(events: AgentChatEvent[]): AgentChatEvent[] {
  const result: AgentChatEvent[] = [];
  let open: AgentChatEvent | null = null;
  for (const event of events) {
    if (event.provider !== "antigravity") { result.push(event); open = null; continue; }
    if (event.kind === "tool_call") {
      const call = labeled(event);
      result.push(call);
      open = typeof call.metadata.tool_call_id === "string" ? call : null;
      continue;
    }
    if (event.kind === "tool_result" && typeof event.metadata.tool_call_id !== "string" && typeof event.metadata.call_id !== "string") {
      const text = event.text && RESULT_HEADER.test(event.text) ? event.text.replace(RESULT_HEADER, "") : event.text;
      // A result names no call; it answers the call directly before it.
      const metadata = open ? { ...event.metadata, tool_call_id: open.metadata.tool_call_id } : event.metadata;
      result.push({ ...event, text, metadata, title: event.title === "Generic action" ? "Result" : event.title,
        status: event.status === "unknown" ? null : event.status });
      open = null;
      continue;
    }
    result.push(event);
    open = null;
  }
  return result;
}

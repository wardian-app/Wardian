import type { AgentChatEvent } from "../../types";

/**
 * Codex records each prompt and each answer twice: once in its event stream
 * (`user_message`, `agent_message`) and once as a completed response item
 * (`message`). The conversation archive keeps both, so Chat drops the second
 * of a pair: same role, same visible text, the other half of the pair, with no
 * work in between. A real repeat (same source, or after a step) stays.
 */
const PAIRS = [new Set(["user_message", "message"]), new Set(["agent_message", "message"])];

const rawType = (event: AgentChatEvent) => typeof event.metadata.raw_type === "string" ? event.metadata.raw_type : null;
const visible = (text: string | null) => (text ?? "").replace(/<oai-mem-citation>[\s\S]*?<\/oai-mem-citation>/g, "").replace(/\s+/g, " ").trim();

function echoes(previous: AgentChatEvent, event: AgentChatEvent): boolean {
  const first = rawType(previous);
  const second = rawType(event);
  return previous.provider === "codex" && event.provider === "codex" && previous.role === event.role
    && first !== null && second !== null && first !== second && PAIRS.some((pair) => pair.has(first) && pair.has(second))
    && visible(previous.text) !== "" && visible(previous.text) === visible(event.text);
}

export function withoutCodexEchoes(events: AgentChatEvent[]): AgentChatEvent[] {
  const result: AgentChatEvent[] = [];
  let previous: AgentChatEvent | null = null;
  for (const event of events) {
    if (event.kind === "message") {
      if (previous && echoes(previous, event)) { previous = null; continue; }
      previous = event;
    } else if (event.kind !== "status") {
      previous = null;
    }
    result.push(event);
  }
  return result;
}

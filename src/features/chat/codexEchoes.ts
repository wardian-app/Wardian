import type { AgentChatEvent } from "../../types";
import { isArchiveAnswer } from "./turnWorkRows";

/**
 * Codex records each prompt and each answer twice: once in its event stream
 * (`user_message`, `agent_message`) and once as a completed response item
 * (`message`). The conversation archive keeps both, so Chat drops the second
 * of a pair: same role, same visible text, the other half of the pair, with no
 * work in between. A real repeat (same source, or after a step) stays.
 */
const PAIRS = [new Set(["user_message", "message"]), new Set(["agent_message", "message"])];

const rawType = (event: AgentChatEvent) => typeof event.metadata.raw_type === "string" ? event.metadata.raw_type : null;

function nativeFinal(event: AgentChatEvent): boolean {
  const meta = event.metadata;
  return event.provider === "codex" && isArchiveAnswer(event) && meta.provider_phase === "final_answer"
    && meta.provider_log === true && meta.codex_display_turn_conflict !== true && meta.chat_display_member_ids == null
    && meta.chat_turn_membership_partial !== true && meta.chat_turn_membership_contradiction == null
    && meta.chat_turn_after_closed !== true && meta.chat_source_admission == null
    && event.sequence !== null && Number.isSafeInteger(event.sequence) && event.sequence > 0
    && meta.chat_compatibility_source_sequence === event.sequence;
}

/** Only the archive reader sees both the full source identity and the native
 * turn_id before archive turn assignment. Require its digest on both forms. */
export function isCodexFinalMirror(answer: AgentChatEvent, response: AgentChatEvent): boolean {
  const a = answer.metadata;
  const b = response.metadata;
  return answer.source === "event_msg" && rawType(answer) === "agent_message"
    && response.source === "response_item" && rawType(response) === "message" && !!response.turn_id?.trim()
    && nativeFinal(answer) && nativeFinal(response) && answer.sequence !== null && response.sequence === answer.sequence + 1
    && !!answer.session_id.trim() && answer.session_id === response.session_id
    && ["provider_session_id", "provider_turn_id", "log_path"].every((key) =>
      typeof a[key] === "string" && a[key].trim() && a[key] === b[key])
    && typeof a.chat_display_identity_sha256 === "string" && /^[a-f0-9]{64}$/.test(a.chat_display_identity_sha256)
    && a.chat_display_identity_sha256 === b.chat_display_identity_sha256
    && ["conversation_archive_id", "source_path", "chat_source_epoch"].every((key) =>
      a[key] === b[key] && (a[key] == null || (typeof a[key] === "string" && a[key].trim())))
    && !!answer.text?.trim() && answer.text === response.text
    && typeof a.codex_display_text_sha256 === "string" && /^[a-f0-9]{64}$/.test(a.codex_display_text_sha256)
    && a.codex_display_text_sha256 === b.codex_display_text_sha256
    && typeof a.codex_display_text_bytes === "number" && Number.isSafeInteger(a.codex_display_text_bytes)
    && a.codex_display_text_bytes > 0 && a.codex_display_text_bytes === b.codex_display_text_bytes
    && a.chat_body_unavailable !== true && b.chat_body_unavailable !== true
    && (b.chat_detail_ref == null || (typeof a.chat_detail_ref === "string" && !!a.chat_detail_ref.trim()));
}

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

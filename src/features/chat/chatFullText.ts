import { createContext, useContext, useEffect, useRef, useState } from "react";
import type { AgentChatDetail, AgentChatEvent } from "../../types";

export type ChatDetailLoader = (reference: string) => Promise<AgentChatDetail>;

/**
 * Whether message rows replace a clipped preview with their full text. Rows
 * inside a turn's work (narration) stay on demand, so opening a long turn does
 * not read every narration body; answers and prompts load in full. Remote
 * stays on demand throughout, because its reads are bandwidth-budgeted.
 */
export const ChatBodyLoading = createContext<"full" | "on-demand">("full");

/** Upper bound on one message's text fetched to replace its clipped preview. */
const FULL_TEXT_BYTES = 256 * 1024;

const detailReference = (event: AgentChatEvent) =>
  typeof event.metadata.chat_detail_ref === "string" && event.metadata.chat_body_unavailable !== true ? event.metadata.chat_detail_ref : null;

/** Read a message's full saved text through its scoped detail reference. */
export async function loadFullText(event: Pick<AgentChatEvent, "id" | "metadata">, load: ChatDetailLoader): Promise<string> {
  let next = typeof event.metadata.chat_detail_ref === "string" ? event.metadata.chat_detail_ref : null;
  let text = "";
  while (next && text.length < FULL_TEXT_BYTES) {
    const chunk = await load(next);
    if (chunk.event_id !== event.id) throw new Error("detail belongs to another message");
    text += chunk.text;
    next = chunk.next;
  }
  return text;
}

/**
 * The full text of a message whose page row carries only a clipped preview.
 * The archive attaches a detail reference only to clipped bodies, so complete
 * messages never fetch. Null until loaded, and on failure, so the caller keeps
 * the preview and its explicit detail control.
 */
export function useFullMessageText(event: AgentChatEvent, requested?: ChatDetailLoader): string | null {
  const load = useContext(ChatBodyLoading) === "full" ? requested : undefined;
  const reference = detailReference(event);
  const key = reference && load ? `${event.id}\u0000${reference}` : null;
  const latest = useRef({ event, load });
  latest.current = { event, load };
  const [loaded, setLoaded] = useState<{ key: string; text: string } | null>(null);
  useEffect(() => {
    if (!key) return;
    let active = true;
    const { event: current, load: reader } = latest.current;
    if (!reader) return;
    loadFullText(current, reader).then((text) => { if (active && text) setLoaded({ key, text }); }, () => undefined);
    return () => { active = false; };
  }, [key]);
  return loaded?.key === key ? loaded.text : null;
}

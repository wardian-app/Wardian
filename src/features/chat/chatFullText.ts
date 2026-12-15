import { createContext, useContext, useEffect, useRef, useState, type RefObject } from "react";
import type { AgentChatDetail, AgentChatEvent } from "../../types";
import type { ChatCopyAction } from "../grid/chatCopy";

export type ChatDetailLoader = (reference: string, signal?: AbortSignal) => Promise<AgentChatDetail>;

/** Desktop reads mounted messages. Remote automatically reads only answers in view. */
export const ChatBodyLoading = createContext<"full" | "visible-answers" | "on-demand">("full");

/** Upper bound on one message's text fetched to replace its clipped preview. */
const FULL_TEXT_BYTES = 256 * 1024;

const detailReference = (event: AgentChatEvent) =>
  typeof event.metadata.chat_detail_ref === "string" && event.metadata.chat_body_unavailable !== true ? event.metadata.chat_detail_ref : null;

/** True when the event carries a preview with separate saved body state. */
export function hasChatBodyDetails(event: AgentChatEvent): boolean {
  return typeof event.metadata.chat_detail_ref === "string" || event.metadata.chat_body_pending === true || event.metadata.chat_body_unavailable === true;
}

/** Read a message's full saved text through its scoped detail reference. */
async function loadFullText(event: AgentChatEvent, load: ChatDetailLoader, signal: AbortSignal) {
  let next = typeof event.metadata.chat_detail_ref === "string" ? event.metadata.chat_detail_ref : null;
  let text = "";
  let bytes = 0;
  const encoder = new TextEncoder();
  const seen = new Set<string>();
  while (next) {
    signal.throwIfAborted();
    if (seen.has(next)) throw new Error("message body repeated a reference");
    seen.add(next);
    const chunk = await load(next, signal);
    signal.throwIfAborted();
    if (chunk.event_id !== event.id) throw new Error("detail belongs to another message");
    const encoded = encoder.encode(chunk.text);
    if (bytes + encoded.length > FULL_TEXT_BYTES) {
      const end = FULL_TEXT_BYTES - bytes;
      return { text: text + new TextDecoder("utf-8", { ignoreBOM: true }).decode(encoded.subarray(0, end), { stream: true }), limited: true };
    }
    text += chunk.text;
    bytes += encoded.length;
    next = chunk.next;
    if (!next && !chunk.complete) throw new Error("incomplete message body");
    if (next && bytes === FULL_TEXT_BYTES) return { text, limited: true };
  }
  return { text, limited: false };
}

type BodyRead = { text: string; limited: boolean };

/** Read a clipped message in place, keeping its preview visible until the read succeeds. */
export function useFullMessageText(event: AgentChatEvent, load?: ChatDetailLoader, answer?: RefObject<HTMLElement | null>) {
  const mode = useContext(ChatBodyLoading);
  const automatic = mode === "full";
  const reference = detailReference(event);
  const { chat_source_ref: source, chat_display_physical_id: physical, chat_body_binding: binding } = event.metadata;
  // An owned binding survives reference renewal. An unbound preview only
  // identifies its own read, so a different reference must replace its text.
  const identity = source || physical || binding ? null : event.id;
  const key = load && (binding || reference) ? JSON.stringify([
    event.session_id, identity, source, physical, binding ?? reference,
  ]) : null;
  const latest = useRef({ event, load });
  latest.current = { event, load };
  const [request, setRequest] = useState<{ key: string; attempt: number; manual?: boolean } | null>(null);
  const attempt = key && request?.key === key ? request.attempt : 0;
  const [result, setResult] = useState<{ key: string; reference: string; attempt: number; body: BodyRead | null } | null>(null);
  const current = result?.key === key ? result : null;
  const body = current?.body ?? null;
  // A mounted transcript can contain several pages. Admit a visible answer once
  // through the same request path as a tap, leaving failures for explicit retry.
  const observe = mode === "visible-answers" && answer && typeof IntersectionObserver !== "undefined"
    && key && reference && !body && !attempt;
  useEffect(() => {
    const element = answer?.current;
    if (!observe || !element || !key) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setRequest({ key, attempt: 1 });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [answer, key, observe]);
  const shouldLoad = Boolean(key && reference && !body && (automatic || attempt));
  const failed = Boolean(shouldLoad && current?.reference === reference && current.attempt === attempt);
  useEffect(() => {
    if (!key || !reference || !shouldLoad) return;
    const read = new AbortController();
    const { event: current, load: reader } = latest.current;
    if (!reader) return;
    loadFullText(current, reader, read.signal).then(
      (body) => { if (!read.signal.aborted) setResult({ key, reference, attempt, body }); },
      () => { if (!read.signal.aborted) setResult({ key, reference, attempt, body: null }); },
    );
    return () => read.abort();
  }, [key, reference, attempt, shouldLoad]);
  return {
    text: body?.text ?? null,
    manual: Boolean(attempt && request?.manual),
    limited: body?.limited ?? false,
    loading: shouldLoad && !failed,
    pendingBody: Boolean(observe || (shouldLoad && !failed)),
    allowPreviewCopy: !automatic,
    failed,
    canLoad: Boolean(reference && key && !body && !observe && (!shouldLoad || failed)),
    request: () => { if (key) setRequest({ key, attempt: attempt + 1, manual: true }); },
  };
}

/** Only Remote lets the operator copy the currently displayed preview. */
export function messageCopyActions(
  value: string | undefined,
  incomplete: boolean,
  body: Pick<ReturnType<typeof useFullMessageText>, "loading" | "allowPreviewCopy">,
): ChatCopyAction[] {
  const disabledReason = incomplete && !body.allowPreviewCopy
    ? body.loading ? "Loading full message…" : "Full message unavailable"
    : undefined;
  if (!value && !disabledReason) return [];
  return [{
    label: "Copy message",
    value: value ?? "",
    preview: incomplete && body.allowPreviewCopy,
    disabledReason,
  }];
}

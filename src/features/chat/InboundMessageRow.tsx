import { ChevronRight, Info, MessageSquare } from "lucide-react";
import { useState } from "react";
import type { AgentChatEvent } from "../../types";
import { useAgentNameStore } from "../agents/useAgentNameStore";
import { ChatRowActions } from "../grid/chatCopy";
import { ChatMarkdown, type ChatMarkdownLinkHandling } from "../grid/markdown/ChatMarkdown";
import { ChatEventDetails } from "./ChatTranscriptRows";
import { ChatMessageBodyControl } from "./ChatMessageBodyControl";
import { ChatMessageScrollAnchor } from "./ChatMessageScrollAnchor";
import { hasChatBodyDetails, messageCopyActions, useFullMessageText, type ChatDetailLoader as DetailLoader } from "./chatFullText";
import { inboundMessage, unwrapPastedContent, type DeliveredContext, type InboundMessage } from "./inboundMessages";

const RELATION: Record<string, string> = { message: "Message", notification: "Notification", reply: "Reply", task: "Task" };
const PREVIEW_CHARS = 600;

function useSenderName(sender: string | null) {
  return useAgentNameStore((state) => sender ? state.names[sender] : undefined) ?? "another agent";
}

function Delivered({ message, linkHandling, collapsible = true }: {
  message: DeliveredContext; linkHandling?: ChatMarkdownLinkHandling; collapsible?: boolean;
}) {
  const sender = useSenderName(message.sender);
  const [expanded, setExpanded] = useState(false);
  const long = collapsible && message.body.length > PREVIEW_CHARS;
  const body = long && !expanded ? `${message.body.slice(0, PREVIEW_CHARS).trimEnd()}…` : message.body;
  return <>
    <div className="mb-1 flex items-center gap-1.5 text-xs text-muted">
      <MessageSquare className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      <span>{RELATION[message.relation] ?? "Message"} from {message.automation ? `automation ${message.automation}` : sender}{message.status ? ` · ${message.status}` : ""}</span>
    </div>
    <ChatMarkdown linkHandling={linkHandling} source={body} />
    {long ? <button type="button" className="mt-1 inline-flex min-h-8 items-center gap-1 text-xs text-muted hover:text-primary"
      aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      <ChevronRight className={`h-3 w-3 ${expanded ? "rotate-90" : ""}`} aria-hidden="true" />{expanded ? "Show less" : "Show more"}
    </button> : null}
  </>;
}

function Carried({ items, linkHandling }: { items: DeliveredContext[]; linkHandling?: ChatMarkdownLinkHandling }) {
  if (!items.length) return null;
  return <details className="mt-2 text-xs text-muted">
    <summary className="flex min-h-8 cursor-pointer list-none items-center gap-1">
      <ChevronRight className="h-3 w-3" aria-hidden="true" />
      {items.length} earlier {items.length === 1 ? "message" : "messages"} delivered with it
    </summary>
    <div className="mt-1 space-y-2 border-t border-wardian-light pt-2">
      {items.map((item, index) => <div key={index}><Delivered message={item} linkHandling={linkHandling} /></div>)}
    </div>
  </details>;
}

/** A delivered agent message or a harness notice, shown as what it is rather than as the operator's prompt. */
export function InboundMessageRow({ event, message, linkHandling, onLoadDetail }: {
  event: AgentChatEvent; message: InboundMessage; linkHandling?: ChatMarkdownLinkHandling; onLoadDetail?: DetailLoader;
}) {
  if (message.kind === "notice") {
    return <article aria-label="notice" className="chat-row flex justify-start px-1" data-testid="chat-inbound-notice">
      <details className="min-w-0 max-w-full text-xs text-muted">
        <summary className="flex min-h-8 cursor-pointer list-none items-center gap-2">
          <Info className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">{message.label}</span>
        </summary>
        <pre className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap break-words">{message.detail}</pre>
        <ChatEventDetails events={[event]} load={onLoadDetail} />
      </details>
    </article>;
  }
  return <DeliveredMessageRow event={event} message={message} linkHandling={linkHandling} onLoadDetail={onLoadDetail} />;
}

function DeliveredMessageRow({ event, message, linkHandling, onLoadDetail }: {
  event: AgentChatEvent; message: Extract<InboundMessage, { kind: "wardian" }>;
  linkHandling?: ChatMarkdownLinkHandling; onLoadDetail?: DetailLoader;
}) {
  const body = useFullMessageText(event, onLoadDetail);
  const current = body.text === null ? message : inboundMessage(body.text, body.limited);
  const shown = current?.kind === "wardian" && current.complete ? current : null;
  const partial = current?.kind === "wardian" && !current.complete ? current.preview : null;
  const preview = partial ? { ...partial, body: `${partial.body}…` } : null;
  const raw = current === null && body.text !== null ? unwrapPastedContent(body.text, body.limited) : null;
  const copyText = shown?.primary.body ?? raw ?? preview?.body;
  // Framing can look complete in a clipped header. The saved suffix can change
  // how the full message is classified, so wait for the owned body for Copy.
  const incomplete = body.limited || (body.text === null && hasChatBodyDetails(event)) || (!shown && raw === null);
  return <article aria-label={raw !== null ? "user message" : "delivered message"} className="chat-row group/chat-message flex w-full flex-col items-start" data-testid="chat-inbound-message">
    <div className="chat-message-layout chat-message-layout--assistant">
      <ChatRowActions actions={messageCopyActions(copyText, incomplete, body)}>{(anchor) =>
        <div {...anchor} className="chat-message-content min-w-0 max-w-[92%] rounded-[var(--density-card-radius)] border border-wardian-light px-3 py-2">
          <ChatMessageScrollAnchor fullText={body.text} manual={body.manual} pending={body.pendingBody}>
            {shown ? <>
              <Delivered message={shown.primary} linkHandling={linkHandling} collapsible={false} />
              <Carried items={shown.carried} linkHandling={linkHandling} />
            </> : <>
              {raw !== null ? <ChatMarkdown source={raw} linkHandling={linkHandling} />
                : preview ? <Delivered message={preview} linkHandling={linkHandling} collapsible={false} />
                : <div className="mb-1 flex items-center gap-1.5 text-xs text-muted">
                  <MessageSquare className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>Message delivered by Wardian</span>
                </div>}
            </>}
            <ChatMessageBodyControl body={body} unavailable={event.metadata.chat_body_unavailable === true}
              pending={event.metadata.chat_body_pending === true} />
          </ChatMessageScrollAnchor>
        </div>}
      </ChatRowActions>
    </div>
  </article>;
}

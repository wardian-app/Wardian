import { Check, ChevronDown, ChevronRight, LoaderCircle } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";

import type { AgentChatEvent, AgentChatRole, ChatStepDetail } from "../../types";
import { CommittedTurn } from "./CommittedTurn";
import { InboundMessageRow } from "./InboundMessageRow";
import { inboundMessage, unwrapPastedContent } from "./inboundMessages";
import { hasChatBodyDetails, messageCopyActions, useFullMessageText, type ChatDetailLoader } from "./chatFullText";
import { ChatMessageBodyControl } from "./ChatMessageBodyControl";
import { ChatMessageScrollAnchor } from "./ChatMessageScrollAnchor";
import { TurnWork } from "./TurnWork";
import { WorkOutputViewport, WorkStepLine } from "./TurnWorkLog";
import { describeWorkItem, failedWorkEvent, workItemEvents, type LegacyWorkItem } from "./turnWorkRows";
import { utf8Window } from "./chatReadState";
import {
  classifyActivityLanguage,
  countLines,
  isGenericActivityTitle,
  isLowSignalActivityTitle,
  shouldCollapseActivity,
  toActivityBlock,
  type ActivityBlockModel,
} from "../grid/activityBlocks";
import { parseApprovalChoices } from "../grid/approvalChoices";
import { CodePanel, renderHighlightedCode } from "../grid/chatCode";
import { ChatRowActions } from "../grid/chatCopy";
import { ChatMarkdown, type ChatMarkdownLinkHandling } from "../grid/markdown/ChatMarkdown";
import {
  changedPathsFromEvents,
  formatPresentedEntryForCopy,
  formatPresentedWorkGroupForCopy,
  isSuppressibleToolResult,
  type PresentedChatRow,
  type PresentedWorkEntry,
} from "../grid/workLogPresentation";
import {
  compactPath,
  compactTerminalPreview,
  diffStats,
  formatStatus,
  formatTimestamp,
  isThinkingIndicator,
  outputWithoutCommandPrefix,
  parseTodoItems,
  previewContent,
  resolvedActivityTone,
  stringMetadata,
  toneDotClass,
  toolIconClass,
  toolPatchText,
  toolPresentation,
  withPatchContent,
  workGroupDurationLabel,
  workGroupTitleFromEntries,
  TONE_CLASSES,
  type ToolPresentation,
} from "./chatPresentation";
import { structuredEditDiffText, structuredEditFromEvent, type StructuredEdit } from "./structuredEdit";
import type { ChatTranscriptRowModel } from "./chatTurns";
import type { ChatWorkExpansion } from "./chatWorkExpansion";
import { chatEventDisplayKey } from "./chatEventIdentity";
import { TurnChangeCard } from "./TurnChangeCard";

const ROLE_CLASSES: Record<AgentChatRole, string> = {
  assistant: "chat-message-assistant text-primary",
  system: "border-[var(--color-wardian-warning)] bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_92%)]",
  tool: "border-wardian-light bg-[var(--color-wardian-card-bg-muted)]",
  user: "chat-message-user text-primary",
};

/**
 * Historical surface selector kept for remote callers; message geometry is now
 * role-driven (user messages are right-aligned bubbles on every surface), so
 * both values render identically.
 */
export type ChatMessageLayout = "bubble" | "full_width";

export interface ChatTranscriptRowProps {
  row: ChatTranscriptRowModel;
  /** True while the agent is producing output; gates the in-flight tone. */
  agentIsWorking: boolean;
  isSubmitting: boolean;
  layout?: ChatMessageLayout;
  linkHandling?: ChatMarkdownLinkHandling;
  onApprovalSubmit: (response: string) => void;
  /** Omitted on surfaces with no file viewer, which renders paths inert. */
  onOpenFile?: (path: string) => void;
  /** The one approval a response can still reach; null when none is pending. */
  liveApprovalId?: string | null;
  onLoadDetail?: ChatDetailLoader;
  onLoadStepDetail?: (reference: string) => Promise<ChatStepDetail>;
  workExpansion?: ChatWorkExpansion;
  /** A provisional snapshot grants no body or step-detail authority, including legacy groups. */
  detailsDisabled?: boolean;
}


/** Keep body chunks attached to the producer's physical source across stable display aliases. */
function chatBodyCacheIdentity(event: AgentChatEvent): string {
  const sourceRef = typeof event.metadata.chat_source_ref === "string" ? event.metadata.chat_source_ref : null;
  const physicalId = typeof event.metadata.chat_display_physical_id === "string"
    ? event.metadata.chat_display_physical_id : null;
  const binding = typeof event.metadata.chat_body_binding === "string" ? event.metadata.chat_body_binding : null;
  const fallbackId = sourceRef || physicalId || binding ? null : event.id;
  return JSON.stringify([sourceRef, physicalId, binding, fallbackId]);
}

/** Dispatches a derived transcript row to its renderer. */
export function ChatTranscriptRow({
  row,
  agentIsWorking,
  isSubmitting,
  linkHandling,
  onApprovalSubmit,
  onOpenFile,
  liveApprovalId = null,
  onLoadDetail: requestedDetail,
  onLoadStepDetail: requestedStepDetail,
  workExpansion,
  detailsDisabled = false,
}: ChatTranscriptRowProps) {
  const onLoadDetail = detailsDisabled ? undefined : requestedDetail;
  const onLoadStepDetail = detailsDisabled ? undefined : requestedStepDetail;
  if (row.kind === "committed_turn") return <CommittedTurn row={row} agentIsWorking={agentIsWorking} isSubmitting={isSubmitting}
    linkHandling={linkHandling} onApprovalSubmit={onApprovalSubmit} onOpenFile={onOpenFile} liveApprovalId={liveApprovalId}
    onLoadDetail={onLoadDetail} onLoadStepDetail={onLoadStepDetail} workExpansion={workExpansion} detailsDisabled={detailsDisabled} />;
  if (row.kind === "turn_work") return <TurnWork row={row} agentIsWorking={agentIsWorking} isSubmitting={isSubmitting}
    linkHandling={linkHandling} onApprovalSubmit={onApprovalSubmit} onOpenFile={onOpenFile} liveApprovalId={liveApprovalId}
    onLoadDetail={onLoadDetail} onLoadStepDetail={onLoadStepDetail} workExpansion={workExpansion} detailsDisabled={detailsDisabled} />;
  if (row.kind === "turn_change_summary") return <TurnChangeCard onOpenFile={onOpenFile} row={row} />;
  return row.kind === "work_group" ? <WorkGroupRow agentIsWorking={agentIsWorking} onLoadDetail={onLoadDetail} row={row} workExpansion={workExpansion} />
    : row.event.kind === "memory" ? <MemoryRow event={row.event} linkHandling={linkHandling} onLoadDetail={onLoadDetail} />
    : row.event.kind === "message" ? (
    <MessageRow answer event={row.event} linkHandling={linkHandling} onLoadDetail={onLoadDetail} />
  ) : (
    <ActivityEvent
      agentIsWorking={agentIsWorking}
      approvalIsLive={row.event.id === liveApprovalId}
      entry={row.entry}
      event={row.event}
      isSubmitting={isSubmitting}
      onApprovalSubmit={onApprovalSubmit}
      onLoadDetail={onLoadDetail}
    />
  );
}

export function ChatEventDetails({ events, load }: { events: AgentChatEvent[]; load?: ChatDetailLoader }) {
  return <>
    {events.filter(hasChatBodyDetails).map((event) => {
      const displayKey = typeof event.metadata.chat_display_key === "string" ? event.metadata.chat_display_key : event.id;
      return <ChatBodyDetails event={event} key={JSON.stringify([displayKey, chatBodyCacheIdentity(event)])} load={load} />;
    })}
  </>;
}

/** A quiet chevron that continues a clipped body; its label is the tooltip and accessible name. */
function BodyMoreButton({ busy, label, onClick }: { busy: boolean; label: string; onClick: () => void }) {
  const Icon = busy ? LoaderCircle : ChevronDown;
  return <button type="button" data-chat-expand aria-label={label} title={label} disabled={busy} onClick={onClick}
    className="chat-body-more -ml-1 inline-flex h-7 w-7 items-center justify-center rounded-full text-muted-neutral hover:bg-[var(--color-wardian-card-bg-muted)] hover:text-primary">
    <Icon className={`h-4 w-4 ${busy ? "animate-spin" : ""}`} aria-hidden="true" />
  </button>;
}

function ChatBodyDetails({ event, load, readOnMount = false }: { event: AgentChatEvent; load?: ChatDetailLoader; readOnMount?: boolean }) {
  const unavailable = event.metadata.chat_body_unavailable === true;
  const initial = typeof event.metadata.chat_detail_ref === "string" ? event.metadata.chat_detail_ref : null;
  const [next, setNext] = useState(initial);
  const [text, setText] = useState("");
  const [opened, setOpened] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const scope = useRef(0);
  const identity = useRef(event.id);
  const binding = useRef(event.metadata.chat_body_binding);
  const consumed = useRef(0);
  const skip = useRef(0);
  const latestInitial = useRef(initial);
  const activeRead = useRef<AbortController | null>(null);
  latestInitial.current = initial;
  useEffect(() => {
    const aliased = identity.current !== event.id;
    const changedBody = binding.current !== undefined && event.metadata.chat_body_binding !== undefined && binding.current !== event.metadata.chat_body_binding;
    if (aliased || changedBody) {
      scope.current += 1;
      if (changedBody) { setText(""); consumed.current = 0; }
      skip.current = consumed.current;
      setNext(initial); setError(""); setBusy(false);
    }
    identity.current = event.id; binding.current = event.metadata.chat_body_binding;
  }, [event.id, event.metadata.chat_body_binding, initial]);
  useLayoutEffect(() => () => { scope.current += 1; activeRead.current?.abort(); }, []);
  // A header whose body was initially pending becomes openable after a later
  // checkpoint without discarding chunks already requested by the reader.
  useEffect(() => { if (consumed.current === 0 && initial) setNext(initial); }, [initial]);
  const readMore = async () => {
    if (!next || busy || !load) return;
    const epoch = scope.current;
    const controller = new AbortController();
    activeRead.current = controller;
    setBusy(true); setOpened(true); setError("");
    try {
      const chunk = await load(next, controller.signal);
      if (scope.current !== epoch) return;
      if (chunk.event_id !== event.id) throw new Error("Details belong to another event");
      // Keep a bounded body window. Each click reads the next chunk rather
      // than retaining an arbitrarily large tool payload in the browser.
      const bytes = new TextEncoder().encode(chunk.text);
      let omit = Math.min(skip.current, bytes.length);
      while (omit < bytes.length && (bytes[omit] & 0xc0) === 0x80) omit += 1;
      skip.current = Math.max(0, skip.current - omit);
      const addition = new TextDecoder().decode(bytes.subarray(omit));
      consumed.current += bytes.length - omit;
      setText((current) => utf8Window(current + addition, 64 * 1024));
      setNext(chunk.next);
    } catch (reason) {
      if (scope.current === epoch) {
        setError(String(reason));
        if (latestInitial.current !== next) { skip.current = consumed.current; setNext(latestInitial.current); }
      }
    }
    finally { if (scope.current === epoch) setBusy(false); }
  };
  // Expanding the owning step requests the first chunk. Later chunks and retries
  // remain explicit, including on Remote. Skip the read if the step closes first.
  useEffect(() => {
    if (!readOnMount || opened || !next || !load) return;
    let active = true;
    void Promise.resolve().then(() => { if (active) void readMore(); });
    return () => { active = false; };
  });
  return <div className="px-3 py-1 text-xs text-muted-neutral">
    {opened && (text || (!readOnMount && !unavailable)) ? <pre className="max-h-80 overflow-auto whitespace-pre-wrap break-words text-primary">{text || "Details are updating."}</pre> : null}
    {readOnMount && error ? <button type="button" data-chat-expand className="underline" onClick={() => void readMore()}>Retry output</button>
      : next && load ? <BodyMoreButton busy={busy} label={busy ? "Loading details..." : text ? "Read more" : "Show full details"} onClick={() => void readMore()} />
      : !unavailable && event.metadata.chat_body_pending === true ? <span>Details are updating.</span> : null}
    {unavailable ? <span role="status" className="ml-2">Saved details are unavailable.</span>
      : error && !readOnMount ? <span role="status" className="ml-2">Details are updating. Retry when history is ready.</span> : null}
  </div>;
}

function MemoryRow({
  event,
  linkHandling,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  linkHandling?: ChatMarkdownLinkHandling;
  onLoadDetail?: ChatDetailLoader;
}) {
  const [expanded, setExpanded] = useState(false);
  const [hasOpened, setHasOpened] = useState(false);
  const details = event.text?.trim() ?? "";
  const hasDetails = Boolean(details) || hasChatBodyDetails(event);
  return (
    <article
      aria-label={event.title ?? "Memory event"}
      className="rounded-[var(--density-card-radius)] border border-[var(--color-wardian-border)] bg-[var(--color-wardian-card-bg-muted)] px-3 py-2"
      data-testid="memory-event"
    >
      <button
        className="flex w-full items-center gap-2 text-left text-[12px] leading-5 text-primary"
        aria-expanded={hasDetails ? expanded : undefined}
        onClick={() => { if (hasDetails) { setHasOpened(true); setExpanded((value) => !value); } }}
        type="button"
      >
        <Check className="h-3.5 w-3.5 text-[var(--color-wardian-idle)]" aria-hidden="true" />
        <span className="font-medium">{event.title ?? "Memory"}</span>
        {event.created_at ? <span className="ml-auto text-muted-neutral">{formatTimestamp(event.created_at)}</span> : null}
        {hasDetails ? (
          <ChevronRight
            className={`h-3.5 w-3.5 text-muted-neutral transition-transform ${expanded ? "rotate-90" : ""}`}
            aria-hidden="true"
          />
        ) : null}
      </button>
      {hasOpened && hasDetails ? (
        <div hidden={!expanded} className="mt-2 border-t border-[var(--color-wardian-border)] pt-2 text-[12px] text-secondary">
          <ChatMarkdown linkHandling={linkHandling} source={details} />
          <ChatEventDetails events={[event]} load={onLoadDetail} />
        </div>
      ) : null}
    </article>
  );
}

export function MessageRow({
  event,
  answer = false,
  linkHandling,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  answer?: boolean;
  linkHandling?: ChatMarkdownLinkHandling;
  onLoadDetail?: ChatDetailLoader;
}) {
  const role = event.role ?? "assistant";
  // A clipped preview with saved detail can still be a delivery; its full text decides.
  const inbound = role === "user" ? inboundMessage(event.text, hasChatBodyDetails(event)) : null;
  if (inbound) return <InboundMessageRow event={event} message={inbound} linkHandling={linkHandling} onLoadDetail={onLoadDetail} />;
  return <PlainMessageRow event={event} answer={answer && role === "assistant"} linkHandling={linkHandling} onLoadDetail={onLoadDetail} />;
}

/** A message as the operator or agent wrote it, shown in full once its clipped preview's saved text loads. */
function PlainMessageRow({
  event,
  answer,
  linkHandling,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  answer: boolean;
  linkHandling?: ChatMarkdownLinkHandling;
  onLoadDetail?: ChatDetailLoader;
}) {
  const role = event.role ?? "assistant";
  const article = useRef<HTMLElement>(null);
  const body = useFullMessageText(event, onLoadDetail, answer ? article : undefined);
  const preview = body.limited || (body.text === null && hasChatBodyDetails(event));
  const raw = body.text ?? event.text;
  // A paste that is the whole message shows as its own text, not Claude Code's tags.
  const source = role === "user" && raw ? unwrapPastedContent(raw, preview) : raw;
  const markdown = source?.trimEnd();
  const text = markdown || event.title || "";
  const copyText = !preview && markdown ? source ?? text : text;
  const isAssistant = role === "assistant";
  const isCardRole = role === "system" || role === "tool";
  const content = (
    <ChatMessageScrollAnchor fullText={body.text} manual={body.manual} pending={body.pendingBody}>
      {text ? (
        <ChatMarkdown linkHandling={linkHandling} source={text} />
      ) : (
        <div className="text-[13px] leading-5 text-muted-neutral">No message content</div>
      )}
      <ChatMessageBodyControl body={body} unavailable={event.metadata.chat_body_unavailable === true}
        pending={event.metadata.chat_body_pending === true} />
    </ChatMessageScrollAnchor>
  );

  if (isCardRole) {
    return (
      <article aria-label={`${role} message`} className="chat-row relative flex justify-start">
        <div
          className={`chat-message-content group/message relative max-w-[92%] rounded-[var(--density-card-radius)] border px-3 py-2.5 ${ROLE_CLASSES[role]}`}
        >
          {content}
        </div>
      </article>
    );
  }

  const messageContent = (
    <ChatRowActions actions={messageCopyActions(copyText, preview, body)}>{(anchor) => <div
      {...anchor}
      className={`chat-message-content min-w-0 max-w-full break-words ${isAssistant ? "" : "chat-message-user max-w-[92%] px-3 py-2"}`}
      data-testid={isAssistant ? undefined : "chat-user-bubble"}
    >
      {content}
    </div>}</ChatRowActions>
  );

  return (
    <article
      ref={article}
      aria-label={`${role} message`}
      className={`chat-row group/chat-message flex w-full flex-col ${
        isAssistant ? "min-w-0 items-start px-1 py-0.5" : "items-end"
      }`}
    >
      {text ? (
        <div className={`chat-message-layout ${isAssistant ? "chat-message-layout--assistant" : "chat-message-layout--user"}`}>
          {messageContent}
        </div>
      ) : (
        messageContent
      )}
    </article>
  );
}

export function ActivityEvent({
  event,
  entry,
  agentIsWorking,
  approvalIsLive,
  isSubmitting,
  onApprovalSubmit,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  entry?: PresentedWorkEntry;
  agentIsWorking: boolean;
  approvalIsLive: boolean;
  isSubmitting: boolean;
  onApprovalSubmit: (response: string) => void;
  onLoadDetail?: ChatDetailLoader;
}) {
  const baseBlock = entry ? workEntryBlock(entry) : toActivityBlock(event);
  const block: ActivityBlockModel = {
    ...baseBlock,
    tone: resolvedActivityTone(baseBlock.tone, agentIsWorking),
  };
  if (isThinkingIndicator(event)) return <ThinkingRow />;
  if (event.kind === "status") return <StatusRow event={event} block={block} onLoadDetail={onLoadDetail} />;
  if (event.kind === "terminal_output") return <TerminalFallback block={block} event={event} onLoadDetail={onLoadDetail} />;
  if (shouldRenderCompactToolCall(event, entry, block)) {
    return <CompactToolCallRow agentIsWorking={agentIsWorking} block={block} entry={entry} event={event} onLoadDetail={onLoadDetail} />;
  }
  return (
    <ActivityRow
      approvalIsLive={approvalIsLive}
      block={block}
      entry={entry}
      event={event}
      isSubmitting={isSubmitting}
      onApprovalSubmit={onApprovalSubmit}
      onLoadDetail={onLoadDetail}
    />
  );
}

function shouldRenderCompactToolCall(
  event: AgentChatEvent,
  entry: PresentedWorkEntry | undefined,
  block: ActivityBlockModel,
): boolean {
  if (event.kind !== "tool_call" || !event.command?.trim()) return false;
  if (event.status === "action_required") return false;
  const title = event.title?.trim();
  if (title && !isGenericActivityTitle(title) && !isLowSignalActivityTitle(title)) return false;
  if (structuredEditFromEvent(event)) return false;
  if ((entry?.changed_paths ?? changedPathsFromEvents([event])).length > 0) return false;
  return !outputWithoutCommandPrefix(withPatchContent(event, block).content, event.command).trim();
}

export function CompactToolCallRow({
  event,
  entry,
  block,
  agentIsWorking,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  entry?: PresentedWorkEntry;
  block: ActivityBlockModel;
  agentIsWorking: boolean;
  onLoadDetail?: ChatDetailLoader;
}) {
  const presentation = toolPresentation(event, block);
  const Icon = presentation.icon;
  const tone = resolvedActivityTone(block.tone, agentIsWorking);
  const details = (entry?.details ?? []).filter((detail) => !/^1 line$/i.test(detail));
  const copyValue = entry ? formatPresentedEntryForCopy(entry) : `$ ${event.command?.trim() ?? ""}`;

  return (
    <ChatRowActions actions={[{ label: "Copy tool call", value: copyValue }]} label="Tool call actions">{(anchor) => <article
      {...anchor}
      aria-label={`Tool call: ${event.command?.trim() ?? presentation.title}`}
      className={`chat-row chat-tool-call-summary relative border-l-2 bg-[var(--color-wardian-card-bg-muted)] px-2.5 py-1.5 ${TONE_CLASSES[tone]}`}
      data-testid="chat-tool-call-summary"
    >
      <div className="flex min-w-0 items-center gap-2">
        <span className={`inline-flex h-6 w-6 shrink-0 items-center justify-center rounded border ${toolIconClass(presentation.kind)}`}>
          <Icon className="h-3.5 w-3.5" aria-hidden="true" />
        </span>
        <code className="min-w-0 flex-1 truncate text-[12px] leading-5 text-primary" title={event.command ?? undefined}>
          $ {event.command}
        </code>
        {details.length > 0 ? <span className="shrink-0 truncate text-[11px] text-muted-neutral">{details.join(" - ")}</span> : null}
      </div>
      <ChatEventDetails events={entry ? [event, ...entry.merged_result_events] : [event]} load={onLoadDetail} />
    </article>}</ChatRowActions>
  );
}

export function ThinkingRow() {
  return (
    <article aria-label="agent working" className="flex justify-start">
      <div className="inline-flex items-center gap-1.5 px-1 py-0.5 text-[12px] leading-5 text-muted-neutral">
        <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-wardian-processing)]" aria-hidden="true" />
        <span className="sr-only">Working...</span>
        <span aria-hidden="true">
          Working
          <span data-testid="thinking-dots" className="wardian-thinking-dots">
            <span className="wardian-thinking-dot wardian-thinking-dot-1">.</span>
            <span className="wardian-thinking-dot wardian-thinking-dot-2">.</span>
            <span className="wardian-thinking-dot wardian-thinking-dot-3">.</span>
          </span>
        </span>
      </div>
    </article>
  );
}

export function StatusRow({ event, block, onLoadDetail }: { event: AgentChatEvent; block: ActivityBlockModel; onLoadDetail?: ChatDetailLoader }) {
  const statusText = event.text?.trim() || formatStatus(event.status) || block.title;
  return (
    <div className="flex items-center gap-2 py-0.5 text-[11px] leading-4 text-muted-neutral">
      <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${toneDotClass(block.tone)}`} aria-hidden="true" />
      <span className="truncate">
        {block.title}: <span className="text-primary">{statusText}</span>
      </span>
      {event.created_at ? <span className="ml-auto shrink-0">{formatTimestamp(event.created_at)}</span> : null}
      <ChatEventDetails events={[event]} load={onLoadDetail} />
    </div>
  );
}

export function ActivityRow({
  event,
  entry,
  block: rawBlock,
  approvalIsLive,
  isSubmitting,
  onApprovalSubmit,
  onLoadDetail,
}: {
  event: AgentChatEvent;
  entry?: PresentedWorkEntry;
  block: ActivityBlockModel;
  approvalIsLive: boolean;
  isSubmitting: boolean;
  onApprovalSubmit: (response: string) => void;
  onLoadDetail?: ChatDetailLoader;
}) {
  const block = withPatchContent(event, rawBlock);
  const isApproval = block.kind === "approval" || block.tone === "warning";
  const approvalChoices = isApproval ? parseApprovalChoices(event.text ?? block.content) : [];
  const presentation = toolPresentation(event, block);
  const details = entry?.details ?? presentation.details;
  const Icon = presentation.icon;
  const output = outputWithoutCommandPrefix(block.content, event.command);
  const structuredEdit = structuredEditFromEvent(event);
  // The panel names the file and counts the lines, so the path chips below it
  // would only repeat what the reader is already looking at.
  const changedPaths = structuredEdit ? [] : entry?.changed_paths ?? changedPathsFromEvents([event]);
  const result = entry?.merged_result_events[entry.merged_result_events.length - 1];
  const resultStatus = result?.status ?? event.status;
  const collapsedByDefault = shouldCollapseRoutineActivity({ ...event, status: resultStatus }, block, isApproval, structuredEdit, changedPaths);
  const [expanded, setExpanded] = useState(!collapsedByDefault);
  const visibleContent = expanded ? block.content : previewContent(block.content);
  const copyValue = structuredEdit && entry?.merged_result_events.length
    ? `${structuredEditDiffText(structuredEdit)}\n\n${formatPresentedEntryForCopy(entry)}`
    : structuredEdit
    ? structuredEditDiffText(structuredEdit)
    : entry && entry.merged_result_events.length > 0
      ? formatPresentedEntryForCopy(entry)
      : block.content;
  const copyActions = [
    { label: "Copy activity output", value: copyValue },
    ...(changedPaths.length > 0 ? [{ label: "Copy changed file paths", value: changedPaths.join("\n") }] : []),
  ];

  return (
    <ChatRowActions actions={copyActions} label="Activity actions">{(anchor) => <article
      {...anchor}
      className={`chat-row chat-activity-row relative border-l-2 bg-[var(--color-wardian-card-bg-muted)] px-2.5 py-1.5 ${
        expanded ? "chat-activity-row-expanded" : "chat-activity-row-collapsed"
      } ${TONE_CLASSES[block.tone]}`}
      data-testid={isApproval ? "chat-activity-row-approval" : "chat-activity-row"}
      data-collapsed={expanded ? "false" : "true"}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className={`inline-flex h-6 w-6 shrink-0 items-center justify-center rounded border ${toolIconClass(presentation.kind)}`}>
              <Icon className="h-3.5 w-3.5" aria-hidden="true" />
            </span>
            <div className="min-w-0">
              <div className="truncate text-[12px] font-semibold leading-5 text-primary">{presentation.title}</div>
              <div className="chat-activity-detail truncate text-[11px] leading-4 text-muted-neutral">{details.join(" - ")}</div>
            </div>
          </div>
          {event.command?.trim() ? (
            <div className="mt-2 flex min-w-0 items-center gap-1.5 rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)] px-2 py-1 font-mono text-[11px] leading-4 text-primary">
              <span className="shrink-0 text-[var(--color-wardian-accent)]">$</span>
              <span className="min-w-0 truncate" title={event.command}>
                {event.command}
              </span>
            </div>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {collapsedByDefault ? (
            <button
              type="button"
              className="rounded border border-wardian-light px-2 py-1 text-[11px] font-semibold leading-4 text-muted-neutral hover:text-primary"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
            >
              {expanded ? "Collapse" : "Show output"}
            </button>
          ) : null}
        </div>
      </div>
      {isApproval ? (
        <div
          className={`mt-2 rounded border px-2 py-1 text-[11px] leading-4 text-muted-neutral ${
            approvalIsLive
              ? "border-[color-mix(in_srgb,var(--color-wardian-warning),transparent_45%)] bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_92%)]"
              : "border-wardian-light bg-[var(--color-wardian-card)]"
          }`}
          data-testid="chat-approval-notice"
        >
          {!approvalIsLive
            ? "This request is no longer awaiting a response."
            : approvalChoices.length > 0
              ? "Action required. Choose a response or type below."
              : "Action required. Respond below or switch to terminal mode."}
        </div>
      ) : null}
      {changedPaths.length > 0 ? <ChangedFiles paths={changedPaths} /> : null}
      {approvalChoices.length > 0 ? (
        <div className="mt-2 flex flex-wrap gap-1.5" aria-label="Approval choices">
          {approvalChoices.map((choice) => (
            <button
              type="button"
              key={`${choice.value}-${choice.label}`}
              aria-label={
                approvalIsLive
                  ? `Send approval response ${choice.value}: ${choice.label}`
                  : `Past approval choice ${choice.value}: ${choice.label}`
              }
              className={`inline-flex max-w-full items-center gap-1.5 rounded border px-2 py-1 text-left text-[11px] font-semibold leading-4 transition-colors disabled:cursor-not-allowed disabled:opacity-60 ${
                approvalIsLive
                  ? "border-[color-mix(in_srgb,var(--color-wardian-warning),transparent_35%)] bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_88%)] text-primary hover:bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_80%)]"
                  : "border-wardian-light bg-[var(--color-wardian-card)] text-muted-neutral"
              }`}
              disabled={isSubmitting || !approvalIsLive}
              onClick={() => onApprovalSubmit(choice.value)}
            >
              <span
                className={`shrink-0 font-mono ${approvalIsLive ? "text-[var(--color-wardian-warning)]" : "text-muted-neutral"}`}
              >
                {choice.value}
              </span>
              <span className="min-w-0 truncate">{choice.label}</span>
            </button>
          ))}
        </div>
      ) : null}
      {expanded || (block.language !== "json" && !/^\s*[[{]/.test(output)) ? <WorkToolBody
        entry={entry}
        block={block}
        content={event.command ? outputWithoutCommandPrefix(visibleContent, event.command) : visibleContent}
        output={output}
        presentation={presentation}
        structuredEdit={structuredEdit}
        inputTruncated={event.metadata.chat_tool_input_truncated === true}
      /> : null}
      <ChatEventDetails events={entry ? [event, ...entry.merged_result_events] : [event]} load={onLoadDetail} />
    </article>}</ChatRowActions>
  );
}

/** A specialized invocation panel must not replace the tool's result evidence. */
function WorkToolBody(props: Parameters<typeof ToolBody>[0] & { entry?: PresentedWorkEntry }) {
  const specialized = Boolean(props.structuredEdit) || props.presentation.kind === "todo";
  const invocation = specialized && props.entry
    ? withPatchContent(props.entry.primary_event, toActivityBlock(props.entry.primary_event)) : null;
  return <>
    <ToolBody {...props} {...(invocation ? { block: invocation, content: invocation.content,
      output: outputWithoutCommandPrefix(invocation.content, props.entry?.primary_event.command ?? null) } : {})} />
    {specialized ? props.entry?.merged_result_events
      .filter((event) => !isSuppressibleToolResult(event) && event.text?.trim())
      .map((event) => <CodePanel key={event.id} content={event.text ?? ""} language={classifyActivityLanguage(event)} />) : null}
  </>;
}

function shouldCollapseRoutineActivity(
  event: AgentChatEvent,
  block: ActivityBlockModel,
  isApproval: boolean,
  structuredEdit: StructuredEdit | null,
  changedPaths: string[],
): boolean {
  if (block.defaultCollapsed) return true;
  if (isApproval || event.kind === "error" || structuredEdit || changedPaths.length > 0) return false;
  if (block.tone === "error" || block.tone === "warning") return false;
  if (event.status === "running" || event.status === "processing") return false;
  return event.kind === "tool_call" || event.kind === "tool_result";
}

export function ToolBody({
  block,
  content,
  output,
  presentation,
  structuredEdit,
  inputTruncated = false,
}: {
  block: ActivityBlockModel;
  content: string;
  output: string;
  presentation: ToolPresentation;
  structuredEdit?: StructuredEdit | null;
  inputTruncated?: boolean;
}) {
  const safeContent = content.trimEnd() || "No activity content";

  // Structured input beats text sniffing: providers that emit no patch text at
  // all still describe the change here, and it is exact rather than inferred.
  if (structuredEdit) {
    return <StructuredEditPanel edit={structuredEdit} />;
  }

  if (presentation.kind === "todo") {
    const items = parseTodoItems(output || safeContent);
    if (items.length > 0) {
      return (
        <ul
          className="mt-2 space-y-1 rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)] p-2"
          data-testid="tool-todo-list"
        >
          {items.map((item, index) => (
            <li className="flex items-start gap-2 text-[12px] leading-5 text-primary" key={`${index}-${item.label.slice(0, 24)}`}>
              <span
                aria-hidden="true"
                className={`mt-1 inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded border ${
                  item.done
                    ? "border-[var(--color-wardian-success)] bg-[color-mix(in_srgb,var(--color-wardian-success),transparent_82%)]"
                    : "border-wardian-light bg-[var(--color-wardian-card-bg-muted)]"
                }`}
              >
                {item.done ? <Check className="h-2.5 w-2.5 text-[var(--color-wardian-success)]" aria-hidden="true" /> : null}
              </span>
              <span className="break-words">{item.label}</span>
            </li>
          ))}
        </ul>
      );
    }
  }

  if (presentation.kind === "diff") {
    const stats = diffStats((output || safeContent).trimEnd());
    if (inputTruncated) stats.counts_unknown = true;
    // An edit tool's *result* is usually a plain acknowledgement carrying no
    // patch at all. Framing that as a diff panel headed "Patch +0 -0" invents
    // a change summary for text that has none.
    if (stats.added === 0 && stats.removed === 0 && stats.files.length === 0) {
      return <CodePanel content={safeContent} language={block.language} />;
    }
    return (
      <div className="mt-2 rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)]" data-testid="tool-diff-panel">
        <div className="flex flex-wrap items-center gap-2 border-b border-wardian-light px-2 py-1 text-[11px] leading-4 text-muted-neutral">
          <span>{stats.files.length > 0 ? `${stats.files.length} ${stats.files.length === 1 ? "file" : "files"}` : "Patch"}</span>
          {inputTruncated ? <span>Input preview</span> : null}
          {stats.counts_unknown && stats.added === 0 && stats.removed === 0 ? (
            // Every named file is header-only, so the patch supplies no counts
            // at all. "+0 -0" would be a claim about the file's size.
            <span title="This patch reports no line counts.">Line counts not reported</span>
          ) : (
            <>
              <span className="text-[var(--color-wardian-success)]">+{stats.added}</span>
              <span className="text-[var(--color-wardian-error)]">-{stats.removed}</span>
              {stats.counts_unknown ? (
                <span title="Some files in this patch report no line counts, so these totals cover only the rest.">
                  partial
                </span>
              ) : null}
            </>
          )}
          {stats.files.slice(0, 3).map((file) => (
            <span className="max-w-[180px] truncate font-mono text-primary" key={file} title={file}>
              {compactPath(file)}
            </span>
          ))}
        </div>
        <CodePanel content={safeContent} language="diff" />
      </div>
    );
  }

  return <CodePanel content={safeContent} language={block.language} />;
}

/**
 * Renders a change recovered from provider tool input. Deliberately labelled
 * "Before/after" rather than shown as a positioned diff: these tools carry no
 * line numbers, so the panel states exactly what the provider supplied.
 */
export function StructuredEditPanel({ edit }: { edit: StructuredEdit }) {
  return (
    <div className="mt-2 rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)]" data-testid="tool-structured-edit">
      <div className="flex flex-wrap items-center gap-2 border-b border-wardian-light px-2 py-1 text-[11px] leading-4 text-muted-neutral">
        <span>{edit.kind === "write" ? "New contents" : "Before/after"}</span>
        <span className="text-[var(--color-wardian-success)]">+{edit.added}</span>
        {/* A whole-file write states what the file now holds, never what it
            replaced, so claiming "-0" would assert the file was empty. */}
        {edit.kind === "write" ? (
          <span className="text-muted-neutral">replaced contents</span>
        ) : (
          <span className="text-[var(--color-wardian-error)]">-{edit.removed}</span>
        )}
        {edit.file_path ? (
          <span className="max-w-[220px] truncate font-mono text-primary" title={edit.file_path}>
            {compactPath(edit.file_path)}
          </span>
        ) : null}
      </div>
      <CodePanel content={structuredEditDiffText(edit)} language="diff" />
    </div>
  );
}

export function TerminalFallback({ block, event, onLoadDetail }: { block: ActivityBlockModel; event?: AgentChatEvent; onLoadDetail?: ChatDetailLoader }) {
  const [expanded, setExpanded] = useState(false);
  const [hasOpened, setHasOpened] = useState(false);
  const lineLabel = `${block.lineCount} ${block.lineCount === 1 ? "line" : "lines"}`;
  const preview = compactTerminalPreview(block.content);

  return (
    <ChatRowActions actions={[{ label: "Copy terminal output", value: block.content }]} label="Terminal actions">{(anchor) => <article
      {...anchor}
      className="chat-row relative border-l-2 border-wardian-light bg-[color-mix(in_srgb,var(--color-wardian-card-bg-muted),transparent_28%)] px-3 py-2"
      data-testid="terminal-fallback-row"
    >
      <div className="flex items-center gap-3">
        <div className="min-w-0 flex-1">
          <div className="truncate text-[12px] font-semibold leading-5 text-primary">Terminal fallback</div>
          <div className="truncate text-[11px] leading-4 text-muted-neutral">Raw watch output - {lineLabel}</div>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <button
            type="button"
            className="rounded border border-wardian-light px-2 py-1 text-[11px] font-semibold leading-4 text-muted-neutral hover:text-primary"
            aria-expanded={expanded}
            onClick={() => { setHasOpened(true); setExpanded((value) => !value); }}
          >
            {expanded ? "Hide details" : "Show terminal"}
          </button>
        </div>
      </div>
      {preview && !expanded ? (
        <div className="mt-1 truncate font-mono text-[11px] leading-4 text-muted-neutral">{preview}</div>
      ) : null}
      {expanded ? (
        <pre className="mt-2 max-h-[260px] overflow-auto whitespace-pre-wrap break-words rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)] p-2 text-[12px] leading-5 text-primary">
          <code data-language={block.language}>
            {renderHighlightedCode(block.content || "No terminal output", block.language)}
          </code>
        </pre>
      ) : null}
      {hasOpened && event ? <div hidden={!expanded}><ChatEventDetails events={[event]} load={onLoadDetail} /></div> : null}
    </article>}</ChatRowActions>
  );
}

export function WorkGroupRow({
  row,
  agentIsWorking,
  onLoadDetail,
  workExpansion,
}: {
  row: Extract<PresentedChatRow, { kind: "work_group" }>;
  agentIsWorking: boolean;
  onLoadDetail?: ChatDetailLoader;
  workExpansion?: ChatWorkExpansion;
}) {
  const anchorKeys = row.entries.flatMap((entry) => [entry.primary_event, ...entry.merged_result_events]).map(chatEventDisplayKey);
  const [expanded, setExpanded] = useState(() => workExpansion?.isOpen(anchorKeys) ?? false);
  const [hasOpened, setHasOpened] = useState(false);
  const toggle = () => { setHasOpened(true); workExpansion?.setOpen(anchorKeys, !expanded); setExpanded(!expanded); };
  const title = workGroupTitleFromEntries(row.entries);
  const duration = workGroupDurationLabel(row.entries);
  const latestEntry = row.entries[row.entries.length - 1];
  const copyValue = () => formatPresentedWorkGroupForCopy(row);

  return (
    <article
      className="chat-row chat-work-group relative border-l-2 border-wardian-light bg-[color-mix(in_srgb,var(--color-wardian-card-bg-muted),transparent_18%)] px-2.5 py-1.5"
      data-testid="chat-work-group"
      data-expanded={expanded ? "true" : "false"}
    >
      <div className="flex min-w-0 items-center gap-2" data-chat-anchor-keys={JSON.stringify(anchorKeys)}>
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-wardian-processing)]" aria-hidden="true" />
        <ChatRowActions actions={[
          { label: "Copy work log", value: copyValue },
          ...(row.changedPaths.length > 0
            ? [{ label: "Copy changed file paths", value: () => row.changedPaths.join("\n") }]
            : []),
        ]} label="Work log actions">{(anchor) => <button
          {...anchor}
          type="button"
          tabIndex={0}
          aria-expanded={expanded}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
          onClick={toggle}
        >
          <span className="shrink-0 text-[11px] font-semibold leading-5 text-primary">{title}</span>
          <span className="shrink-0 text-[11px] leading-5 text-muted-neutral">
            {row.entries.length} {row.entries.length === 1 ? "event" : "events"}{duration ? ` · ${duration}` : ""}
          </span>
          {!expanded && latestEntry ? (
            <span className="min-w-0 truncate text-[11px] leading-5 text-muted-neutral">
              · {latestEntry.title}{latestEntry.summary ? ` · ${latestEntry.summary}` : ""}
            </span>
          ) : null}
        </button>}</ChatRowActions>
        <div className="flex shrink-0 items-center gap-1.5">
          <button
            type="button"
            aria-expanded={expanded}
            className="chat-work-group-toggle inline-flex h-7 w-7 items-center justify-center rounded border border-wardian-light text-muted-neutral hover:text-primary"
            onClick={toggle}
            title={expanded ? "Collapse work log" : "Show all work"}
          >
            <ChevronRight aria-hidden="true" className={`h-3.5 w-3.5 transition-transform ${expanded ? "rotate-90" : ""}`} />
            <span className="sr-only">{expanded ? "Collapse" : "Show all"}</span>
          </button>
        </div>
      </div>
      {hasOpened ? (
        <div hidden={!expanded}>
          {row.changedPaths.length > 0 ? <ChangedFiles paths={row.changedPaths} /> : null}
          <div className="mt-2 space-y-1">
            {row.entries.map((entry) => (
              <WorkEntry agentIsWorking={agentIsWorking} entry={entry} key={entry.id} onLoadDetail={onLoadDetail} />
            ))}
          </div>
        </div>
      ) : null}
    </article>
  );
}

function workEntryBlock(entry: PresentedWorkEntry): ActivityBlockModel {
  return {
    ...entry.block,
    content: entry.content,
    language: classifyActivityLanguage({ ...entry.primary_event, text: entry.content }),
    lineCount: countLines(entry.content),
    defaultCollapsed: shouldCollapseActivity(entry.content),
  };
}

/** One flat fallback step, retaining the primary event, paired results and their scoped readers. */
export function LegacyWorkStep({ item, running, detailsDisabled, onLoadDetail }: {
  item: LegacyWorkItem; running: boolean; detailsDisabled?: boolean; onLoadDetail?: ChatDetailLoader;
}) {
  const { event, entry, group } = item;
  const events = workItemEvents(item);
  const anchorKeys = events.map(chatEventDisplayKey);
  const { kind, label } = describeWorkItem(item, running);
  const block = withPatchContent(event, entry?.block ?? toActivityBlock(event));
  const edit = structuredEditFromEvent(event);
  const patch = toolPatchText(event);
  const output = event.text?.trim() || patch ? outputWithoutCommandPrefix(block.content, event.command) : "";
  const hasPrimary = Boolean(edit || (output.trim() && !isSuppressibleToolResult(event)));
  const results = entry?.merged_result_events.filter((result) => !isSuppressibleToolResult(result) && result.text?.trim()) ?? [];
  const saved = onLoadDetail ? events.filter((part) => stringMetadata(part.metadata, "chat_detail_ref")
    && part.metadata.chat_body_unavailable !== true && part.metadata.chat_body_pending !== true) : [];
  const canExpand = !detailsDisabled && !events.some((part) => part.metadata.chat_provisional === true)
    && (hasPrimary || results.length > 0 || saved.length > 0);
  const [opened, setOpened] = useState(false);
  const [open, setOpen] = useState(false);
  const id = useId();
  const compact = shouldRenderCompactToolCall(event, entry, block) && !results.length;
  const paths = group?.changedPaths ?? entry?.changed_paths ?? changedPathsFromEvents(events);
  const copyStep = () => {
    if (compact) return entry ? formatPresentedEntryForCopy(entry) : `$ ${event.command}`;
    if (edit) return [structuredEditDiffText(edit), entry?.merged_result_events.length ? formatPresentedEntryForCopy(entry) : ""].filter(Boolean).join("\n\n");
    return entry?.merged_result_events.length ? formatPresentedEntryForCopy(entry) : block.content;
  };
  const actions = [{ label: compact ? "Copy tool call" : event.kind === "terminal_output" ? "Copy terminal output" : "Copy activity output", value: copyStep }];
  if (group) actions.push({ label: "Copy work log", value: () => formatPresentedWorkGroupForCopy(group) });
  if (paths.length) actions.push({ label: "Copy changed file paths", value: () => paths.join("\n") });
  const menu = group ? "Work log actions" : compact ? "Tool call actions" : event.kind === "terminal_output" ? "Terminal actions" : "Activity actions";
  return <div data-chat-inner-row-key={group?.id ?? anchorKeys[0]} data-chat-anchor-keys={JSON.stringify(anchorKeys)} data-step-key={anchorKeys[0]}>
    <ChatRowActions label={menu} actions={actions}>{(anchor) =>
      <WorkStepLine anchor={anchor} kind={kind} label={label} failed={events.some(failedWorkEvent)}
        open={canExpand && open} controls={id} onToggle={canExpand ? () => { setOpened(true); setOpen(!open); } : undefined} />}
    </ChatRowActions>
    {canExpand && opened ? <div id={id} hidden={!open} className="ml-5 [&_pre]:max-h-none [&_pre]:overflow-visible">
      <WorkOutputViewport open={open}>
        {hasPrimary ? <ToolBody block={block} content={output} output={output} presentation={toolPresentation(event, block)}
          structuredEdit={edit} inputTruncated={event.metadata.chat_tool_input_truncated === true} /> : null}
        {results.map((part) => <CodePanel key={chatEventDisplayKey(part)} content={part.text ?? ""} language={classifyActivityLanguage(part)} />)}
        {saved.map((part) => <ChatBodyDetails key={JSON.stringify([chatEventDisplayKey(part), chatBodyCacheIdentity(part)])}
          event={part} load={onLoadDetail} readOnMount={open} />)}
      </WorkOutputViewport>
    </div> : null}
  </div>;
}

/** Keep previews and lazy bodies, including paired results, within their owning work item. */
export function WorkEntry({ entry, agentIsWorking, onLoadDetail }: { entry: PresentedWorkEntry; agentIsWorking: boolean; onLoadDetail?: ChatDetailLoader }) {
  const [expanded, setExpanded] = useState(false);
  const tone = resolvedActivityTone(entry.block.tone, agentIsWorking);
  const event = entry.primary_event;
  const block = withPatchContent(event, workEntryBlock(entry));
  const output = outputWithoutCommandPrefix(block.content, event.command);
  const structuredEdit = structuredEditFromEvent(event);
  // The activity block may contain only a status fallback already in the label.
  const hasOutput = Boolean(structuredEdit || (output.trim() && (event.text?.trim() || block.content !== entry.block.content)));
  return (
    <div className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 rounded border border-transparent py-1 text-[12px] leading-4">
      <span className={`mt-1 h-1.5 w-1.5 rounded-full ${toneDotClass(tone)}`} aria-hidden="true" />
      <div className="min-w-0">
        <div className="truncate font-medium text-primary">{entry.title}</div>
        {entry.summary ? (
          <div className="truncate font-mono text-[11px] text-muted-neutral" title={entry.summary}>
            {entry.summary}
          </div>
        ) : null}
        {entry.details.length > 0 ? (
          <div className="truncate text-[11px] text-muted-neutral">{entry.details.join(" - ")}</div>
        ) : null}
        {hasOutput ? <button type="button" aria-expanded={expanded}
          className="text-[11px] text-muted-neutral underline hover:text-primary"
          onClick={() => setExpanded((value) => !value)}>{expanded ? "Hide output" : "Show output"}</button> : null}
        {expanded ? <WorkToolBody entry={entry} block={block} content={output} output={output}
          presentation={toolPresentation(event, block)} structuredEdit={structuredEdit}
          inputTruncated={event.metadata.chat_tool_input_truncated === true} /> : null}
        <ChatEventDetails events={[event, ...entry.merged_result_events]} load={onLoadDetail} />
      </div>
    </div>
  );
}

export function ChangedFiles({ paths }: { paths: string[] }) {
  const shown = paths.slice(0, 6);
  const remaining = paths.length - shown.length;
  return (
    <div className="mt-2 flex flex-wrap items-center gap-1.5">
      <span className="text-[11px] font-semibold leading-4 text-muted-neutral">Changed files</span>
      {shown.map((path) => (
        <span
          className="max-w-[220px] truncate rounded border border-wardian-light bg-[var(--color-wardian-sidebar-primary)] px-1.5 py-0.5 font-mono text-[11px] leading-4 text-primary"
          key={path}
          title={path}
        >
          {compactPath(path)}
        </span>
      ))}
      {remaining > 0 ? <span className="text-[11px] leading-4 text-muted-neutral">+{remaining} more</span> : null}
    </div>
  );
}

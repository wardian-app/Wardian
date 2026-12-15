import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { ChatPresentedItem, ChatStepDetail } from "../../types";
import { ChatRowActions } from "../grid/chatCopy";
import { derivePresentedChatRows } from "../grid/workLogPresentation";
import { ActivityEvent, MessageRow, type ChatTranscriptRowProps } from "./ChatTranscriptRows";
import type { CommittedTurnRow } from "./committedChatPresentation";
import { withTurnChangeSummaries } from "./chatTurns";
import { TurnChangeCard } from "./TurnChangeCard";
import { chatEventDisplayKey } from "./chatEventIdentity";
import { useWorkListFollow, workKind, WorkHeader, WorkOutputViewport, WorkStepLine } from "./TurnWorkLog";

/** Render proven canonical membership identically in desktop and Remote Chat. */
export function CommittedTurn({ row, ...props }: Omit<ChatTranscriptRowProps, "row"> & { row: CommittedTurnRow }) {
  const { turn, items, events } = row;
  const prefix = !turn.membership_complete;
  const work = items.filter((item) => item.kind === "step" || item.kind === "narration" || (prefix && item.kind === "answer"));
  const workRefs = new Set(work.flatMap((item) => item.event_refs));
  const anchorKeys = events.filter((event) => workRefs.has(event.id)).map(chatEventDisplayKey);
  const [open, setOpen] = useState(() => props.workExpansion?.isOpen(anchorKeys) ?? false);
  const toggleWork = () => { props.workExpansion?.setOpen(anchorKeys, !open); setOpen(!open); };
  const detailsDisabled = row.provisional || props.detailsDisabled;
  const loadBody = detailsDisabled ? undefined : props.onLoadDetail;
  const [openedSteps, setOpenedSteps] = useState<Set<string>>(() => new Set());
  const workId = useId();
  const byId = new Map(events.map((event) => [event.id, event]));
  const messagesFor = (item: ChatPresentedItem) => item.event_refs.flatMap((id) => {
    const event = byId.get(id); return event?.kind === "message" ? [event] : [];
  });
  useEffect(() => {
    const keys = new Set(items.map((item) => item.item_key));
    setOpenedSteps((current) => [...current].every((key) => keys.has(key)) ? current : new Set([...current].filter((key) => keys.has(key))));
  }, [items]);
  const answers = prefix ? [] : items.filter((item) => item.kind === "answer");
  const approvalRefs = new Set(items.flatMap((item) => item.step?.approval_ref ? [item.step.approval_ref] : []));
  // Preview step references carry no canonical authority. The admitted approval
  // event still exposes the existing control, fenced by liveApprovalId below.
  const approvals = events.filter((event) => row.provisional ? event.kind === "approval" : approvalRefs.has(event.id));
  const changeCard = turn.references_complete && turn.counts_complete && items.filter((item) => item.step).length === turn.step_count
    ? withTurnChangeSummaries(derivePresentedChatRows(events)).slice().reverse().find((value) => value.kind === "turn_change_summary") : undefined;
  const latest = work.slice().reverse().find((item) => item.step)?.step;
  const running = turn.status === "running";
  const prompt = items.find((item) => item.kind === "prompt");
  const startedAt = prompt && messagesFor(prompt)[0]?.created_at;
  const endedAt = answers.flatMap(messagesFor).pop()?.created_at;
  const duration = turn.duration_ms ?? (startedAt && endedAt ? Date.parse(endedAt) - Date.parse(startedAt) : null);
  const noAnswer = !prefix && !turn.answer_recorded && !answers.length && turn.references_complete
    && ["completed", "failed", "cancelled"].includes(turn.status);
  const toggleStep = (key: string) => setOpenedSteps((current) => {
    const next = new Set(current); if (next.has(key)) next.delete(key); else next.add(key); return next;
  });
  return <section className="min-w-0 space-y-3" data-testid="chat-committed-turn" data-turn-key={turn.turn_key}>
    {items.filter((item) => item.kind === "prompt").map((item) => <div key={item.item_key}>
      {messagesFor(item).map((event) => <div key={event.id} data-chat-anchor-key={chatEventDisplayKey(event)}><MessageRow event={event} linkHandling={props.linkHandling} onLoadDetail={loadBody} /></div>)}
    </div>)}
    {work.length > 0 || turn.step_count > 0 || running || turn.status === "incomplete" ? <div className="min-w-0 text-muted" data-testid="chat-turn-work">
      <WorkHeader label={running ? "Working" : turn.status === "incomplete" ? "Incomplete" : prefix ? "Earlier work" : "Worked"} running={running} action={latest?.description}
        kind={latest ? workKind(latest.category, latest.tool_name) : undefined} durationMs={turn.status === "incomplete" ? null : duration} startedAt={startedAt}
        failed={turn.failed_step_count} open={open} controls={workId} anchorKeys={anchorKeys} onToggle={toggleWork} canExpand={work.length > 0} />
      <div id={workId} hidden={!open}>
        {open && work.length > 0 ? <WorkList items={work} renderItem={(item) => {
            if (item.kind === "narration" || item.kind === "answer") {
              return <div className="chat-turn-narration py-0.5 text-sm text-muted">
                {messagesFor(item).map((event) => <MessageRow key={event.id} event={event} linkHandling={props.linkHandling} onLoadDetail={loadBody} />)}
              </div>;
            }
            const step = item.step;
            if (!step) return null;
            const canLoad = !detailsDisabled && !!props.onLoadStepDetail && !!step.detail_ref && step.detail_availability === "available";
            const expanded = openedSteps.has(item.item_key);
            const detailId = `${workId}-${item.item_key}`;
            return <div className="min-w-0" data-step-key={item.item_key}>
              <WorkStepLine kind={workKind(step.category, step.tool_name)} label={step.description} failed={step.status === "failed"}
                open={expanded} controls={detailId} onToggle={canLoad ? () => toggleStep(item.item_key) : undefined} />
              {canLoad && expanded ? <StepOutput key={`${item.item_key}:${step.detail_ref}`} id={detailId} item={item} load={props.onLoadStepDetail} /> : null}
            </div>;
          }} /> : null}
      </div>
    </div> : null}
    {approvals.map((event) => <ActivityEvent key={event.id} event={event} agentIsWorking={props.agentIsWorking} approvalIsLive={event.id === props.liveApprovalId}
      isSubmitting={props.isSubmitting} onApprovalSubmit={props.onApprovalSubmit} />)}
    {answers.map((item) => <div key={item.item_key}>
      {messagesFor(item).map((event) => {
        const key = chatEventDisplayKey(event);
        const mirror = row.answerMirrorKeys?.get(event.id);
        return <div key={event.id} data-chat-anchor-key={mirror ? undefined : key}
          data-chat-anchor-keys={mirror ? JSON.stringify([key, mirror]) : undefined}>
          <MessageRow answer event={event} linkHandling={props.linkHandling} onLoadDetail={loadBody} />
        </div>;
      })}
    </div>)}
    {noAnswer ? <p className="text-xs text-muted">{turn.status === "cancelled" ? "Stopped before an answer" : turn.status === "failed" ? "Turn failed" : "No final answer recorded"}</p> : null}
    {changeCard?.kind === "turn_change_summary" ? <TurnChangeCard row={changeCard} onOpenFile={props.onOpenFile} /> : null}
  </section>;
}

/** Only complete retained JSON values are formatted; clipped output stays literal text. */
export function retainedStepText(detail: ChatStepDetail): string {
  if (detail.format === "json" && detail.complete && !detail.truncated_before && !detail.pending && !detail.unavailable) {
    try { return JSON.stringify(JSON.parse(detail.text), null, 2); } catch { /* Incomplete provider JSON remains inspectable. */ }
  }
  return detail.text;
}

function StepOutput({ item, load, id }: { item: ChatPresentedItem; load?: ChatTranscriptRowProps["onLoadStepDetail"]; id: string }) {
  const [detail, setDetail] = useState<ChatStepDetail | null>(null);
  const [error, setError] = useState(false);
  const [retry, setRetry] = useState(0);
  const reference = item.step?.detail_ref;
  useEffect(() => {
    let active = true;
    if (!reference || !load) return;
    void load(reference).then((value) => {
      if (active) { if (value.step_key !== item.item_key) { setError(true); return; } setDetail(value); setError(false); }
    }, () => { if (active) setError(true); });
    return () => { active = false; };
  }, [reference, load, item.item_key, retry]);
  const text = detail ? retainedStepText(detail) : "";
  const unavailable = detail?.unavailable || item.step?.detail_availability === "unavailable";
  return <ChatRowActions label="Step output actions" actions={text ? [
    { label: "Copy output", value: `${detail?.truncated_before ? "Earlier output not shown\n" : ""}${text}` },
  ] : []}>{(anchor) => <div {...anchor} id={id} className="ml-5 min-w-0 pb-1 text-xs text-muted">
    {error || unavailable ? <button type="button" className="min-h-6 underline" onClick={() => { setError(false); setDetail(null); setRetry((n) => n + 1); }}>Retry output</button> : null}
    {!detail && !error && !unavailable ? <p role="status">Output pending</p> : null}
    {detail?.pending ? <p role="status">Output pending</p> : null}
    {detail?.truncated_before ? <p>Earlier output not shown</p> : null}
    {detail?.input_truncated ? <p>Earlier input not shown</p> : null}
    <WorkOutputViewport>
      {detail?.input_text ? <><p className="text-muted">Input</p><pre className="whitespace-pre-wrap break-words text-primary">{detail.input_text}</pre></> : null}
      {detail?.result_summary ? <p>{detail.result_summary}</p> : null}
      {text ? <pre className="whitespace-pre-wrap break-words text-primary"><code>{text}</code></pre> : null}
    </WorkOutputViewport>
  </div>}</ChatRowActions>;
}

function MeasuredItem({ children, measure }: { children: ReactNode; measure: (height: number) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = ref.current!;
    measure(element.getBoundingClientRect().height);
    const observer = new ResizeObserver(() => measure(element.getBoundingClientRect().height));
    observer.observe(element); return () => observer.disconnect();
  }, [measure]);
  return <div ref={ref}>{children}</div>;
}

/** Bound mounted work for large turns while measuring variable-height narration and output. */
function WorkList({ items, renderItem }: { items: ChatPresentedItem[]; renderItem: (item: ChatPresentedItem) => ReactNode }) {
  const { viewport, content, onScroll } = useWorkListFollow();
  const [top, setTop] = useState(0);
  const [sizes, setSizes] = useState<Record<string, number>>({});
  useEffect(() => {
    const keys = new Set(items.map((item) => item.item_key));
    setSizes((current) => Object.keys(current).every((key) => keys.has(key)) ? current : Object.fromEntries(Object.entries(current).filter(([key]) => keys.has(key))));
  }, [items]);
  const virtual = items.length > 50;
  const offsets = [0];
  items.forEach((item) => offsets.push(offsets[offsets.length - 1] + (sizes[item.item_key] || 24)));
  const first = virtual ? Math.max(0, offsets.findIndex((offset) => offset > top) - 3) : 0;
  const afterWindow = offsets.findIndex((offset) => offset > top + 400);
  const last = virtual && afterWindow >= 0 ? Math.min(items.length, afterWindow + 2) : items.length;
  return <div ref={viewport} className="max-h-[min(18rem,50dvh)] min-w-0 overflow-auto overscroll-contain pl-4 pr-1" onScroll={(event) => { onScroll(); setTop(event.currentTarget.scrollTop); }}>
    <div ref={content} style={{ paddingTop: offsets[first], paddingBottom: offsets[items.length] - offsets[last] }}>
      {items.slice(first, last).map((item) => <MeasuredItem key={item.item_key} measure={(height) => setSizes((current) =>
        current[item.item_key] === height ? current : { ...current, [item.item_key]: height })}>{renderItem(item)}</MeasuredItem>)}
    </div>
  </div>;
}

import { useId, useState } from "react";
import { LegacyWorkStep, MessageRow, type ChatTranscriptRowProps } from "./ChatTranscriptRows";
import { chatEventDisplayKey } from "./chatEventIdentity";
import type { TurnWorkRow } from "./chatTurns";
import { turnWorkAnchorKeys, turnWorkItems } from "./turnWorkRows";
import { useWorkListFollow, WorkHeader } from "./TurnWorkLog";

/** A single disclosure owns the fallback turn's narration and individual work steps. */
export function TurnWork({ row, ...props }: Omit<ChatTranscriptRowProps, "row"> & { row: TurnWorkRow }) {
  const anchorKeys = turnWorkAnchorKeys(row);
  const [open, setOpen] = useState(() => props.workExpansion?.isOpen(anchorKeys) ?? false);
  const toggle = () => {
    props.workExpansion?.setOpen(anchorKeys, !open);
    setOpen(!open);
  };
  const id = useId();
  const follow = useWorkListFollow(open);
  const running = row.trailing && !row.answered && props.agentIsWorking;
  return <section className="chat-row chat-turn-work min-w-0 text-muted" data-testid="chat-turn-work-summary" data-expanded={open}>
    <WorkHeader label={running ? "Working" : row.leading ? "Earlier work" : "Worked"} running={running}
      kind={row.latest_step.kind} action={row.latest_step.label} startedAt={row.started_at} durationMs={row.duration_ms}
      failed={row.failed_step_count} open={open} controls={id} anchorKeys={anchorKeys} onToggle={toggle} />
    {open ? <div id={id} ref={follow.viewport} onScroll={follow.onScroll} className="max-h-[min(18rem,50dvh)] min-w-0 overflow-auto overscroll-contain">
      <div ref={follow.content}>{turnWorkItems(row.rows).map((item) => {
        const key = chatEventDisplayKey(item.event);
        return item.event.kind === "message"
          ? <div key={key} data-chat-inner-row-key={key} data-chat-anchor-key={key} className="chat-turn-narration py-0.5 text-sm text-muted">
              <MessageRow event={item.event} linkHandling={props.linkHandling} onLoadDetail={props.detailsDisabled ? undefined : props.onLoadDetail} />
            </div>
          : <LegacyWorkStep key={key} item={item} running={running} detailsDisabled={props.detailsDisabled} onLoadDetail={props.onLoadDetail} />;
      })}</div>
    </div> : null}
  </section>;
}

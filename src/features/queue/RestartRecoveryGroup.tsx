import type { ReactNode } from "react";
import type { QueueItem } from "../../types";

type RecoveryRow = { item: QueueItem } | { id: string; members: QueueItem[] };

function evidenceFor(item: QueueItem) {
  const evidence = item.restart_recovery;
  return item.type === "automation_completed" && item.status === "failed"
    && item.automation_id && item.automation_run_id
    && evidence?.version === 1 && evidence.decision_id && evidence.event_id
    && Number.isSafeInteger(evidence.event_seq) && evidence.event_seq >= 0
    ? evidence : undefined;
}

/** Group only rows already admitted by the view's scope, filters and window. */
export function groupRestartRecoveryRows(items: readonly QueueItem[]): RecoveryRow[] {
  const rows: RecoveryRow[] = [];
  const decisions = new Map<string, QueueItem[]>();
  for (const item of items) {
    const evidence = evidenceFor(item);
    if (!evidence) {
      rows.push({ item });
      continue;
    }
    const existing = decisions.get(evidence.decision_id);
    if (existing) {
      existing.push(item);
      continue;
    }
    const members = [item];
    decisions.set(evidence.decision_id, members);
    rows.push({ id: evidence.decision_id, members });
  }
  return rows.flatMap<RecoveryRow>((row) => {
    if ("item" in row) return [row];
    const eventIds = new Set(row.members.map((item) => item.restart_recovery?.event_id));
    const runIds = new Set(row.members.map((item) => JSON.stringify([item.automation_id, item.automation_run_id])));
    return row.members.length > 1 && eventIds.size === row.members.length && runIds.size === row.members.length
      ? [row] : row.members.map((item) => ({ item }));
  });
}

export function RestartRecoveryGroup({ members, renderCard, relativeTime }: {
  members: readonly QueueItem[];
  renderCard: (item: QueueItem) => ReactNode;
  relativeTime: (timestamp: number) => string;
}) {
  const oldest = Math.min(...members.map((item) => item.timestamp));
  const unread = members.some((item) => !item.read);
  return (
    <details className="shrink-0 rounded-lg border border-wardian-border bg-wardian-card-bg">
      <summary className="cursor-pointer rounded-lg px-3 py-3 text-sm font-semibold text-primary">
        Marked failed by the same restart recovery
        <span className="mt-1 block text-xs font-medium text-muted">
          {members.length} affected runs · {unread ? "Needs review" : "Reviewed"} · Oldest {relativeTime(oldest)}
        </span>
      </summary>
      <div className="space-y-2 px-3 pb-3">
        {members.map(renderCard)}
      </div>
    </details>
  );
}

/** The exact durable event behind this member, without local artifact paths. */
export function RestartRecoveryEvidence({ item }: { item: QueueItem }) {
  const evidence = evidenceFor(item);
  if (!evidence) return null;
  return (
    <details className="mt-2 text-xs text-muted" onClick={(event) => event.stopPropagation()}>
      <summary className="cursor-pointer font-semibold text-primary">Run evidence</summary>
      <dl className="mt-1 grid gap-1 break-all">
        <div><dt className="inline font-semibold">Blueprint </dt><dd className="inline">{item.automation_id}</dd></div>
        <div><dt className="inline font-semibold">Run </dt><dd className="inline">{item.automation_run_id}</dd></div>
        <div><dt className="inline font-semibold">Failure event </dt><dd className="inline">{evidence.event_seq}</dd></div>
      </dl>
    </details>
  );
}

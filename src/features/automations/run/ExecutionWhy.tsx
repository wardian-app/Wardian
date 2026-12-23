import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

type Evidence = { kind: string; id: string };

interface Explanation {
  schema_version: number;
  subject_id: string;
  origin: { kind: 'automation'; run_id: string; node_id: string } |
          { kind: 'user' | 'agent' | 'provider_child' | 'unknown' };
  subject: { status: string | null; native_phase?: string | null; managed_delivery_state?: string | null };
  parent: Evidence | null;
  authority: Evidence | null;
  reply: { status: string } | null;
  supersession: { kind: string };
}

interface ExecutionWhyProps {
  blueprintId: string;
  runId: string;
  nodeId: string;
  kind: 'interaction' | 'worker';
  id: string;
}

const originLabels = {
  automation: 'Automation',
  user: 'User',
  agent: 'Wardian agent',
  provider_child: 'Provider child',
  unknown: 'Unknown',
};

function words(value: string | null | undefined): string {
  return value?.replace(/_/g, ' ') ?? 'Unknown';
}

export function ExecutionWhy({ blueprintId, runId, nodeId, kind, id }: ExecutionWhyProps) {
  const [open, setOpen] = useState(false);
  return (
    <details className="mt-2 text-xs text-muted" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary className="w-fit cursor-pointer font-medium text-[var(--color-wardian-text)]">Why</summary>
      {open ? <ExplanationRows blueprintId={blueprintId} runId={runId} nodeId={nodeId} kind={kind} id={id} /> : null}
    </details>
  );
}

function ExplanationRows({ blueprintId, runId, nodeId, kind, id }: ExecutionWhyProps) {
  const [result, setResult] = useState<Explanation | 'unavailable' | null>(null);
  useEffect(() => {
    let active = true;
    void invoke<Explanation>('automation_node_why', { blueprintId, runId, nodeId, query: { kind, id } })
      .then((report) => {
        if (active) setResult(report.schema_version === 1 && report.subject_id === id ? report : 'unavailable');
      })
      .catch(() => { if (active) setResult('unavailable'); });
    return () => { active = false; };
  }, [blueprintId, runId, nodeId, kind, id]);

  if (result === null) return <p className="mt-1" role="status">Loading execution evidence…</p>;
  if (result === 'unavailable') return <p className="mt-1" role="status">Execution evidence is unavailable.</p>;

  const origin = result.origin.kind === 'automation'
    ? `${originLabels.automation} · ${result.origin.node_id}`
    : originLabels[result.origin.kind];
  const status = result.reply?.status ?? result.subject.native_phase ?? result.subject.managed_delivery_state ?? result.subject.status;
  return (
    <dl className="mt-2 grid grid-cols-[max-content_minmax(0,1fr)] gap-x-3 gap-y-1 break-words">
      <dt>Origin</dt><dd>{origin}</dd>
      <dt>Authority</dt><dd>{words(result.authority?.kind)}</dd>
      <dt>Latest status</dt><dd className="capitalize">{words(status)}</dd>
      <dt>Parent</dt><dd className="break-all font-mono">{result.parent?.id ?? 'Unknown'}</dd>
      <dt>Evidence</dt><dd className="break-all font-mono">{result.subject_id}</dd>
      {result.supersession.kind === 'conflicting_turn_outcome_disregarded' ? (
        <><dt>Settlement</dt><dd>Canonical reply kept after a conflicting turn outcome</dd></>
      ) : null}
    </dl>
  );
}

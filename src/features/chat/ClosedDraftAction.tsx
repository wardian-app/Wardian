import type { useDraftPresence } from "./useDraftPresence";

export function ClosedDraftAction({ presence }: { presence: ReturnType<typeof useDraftPresence> }) {
  if (!presence.hasClosedClaim) return null;
  return (
    <div className="px-2 py-1 text-xs text-muted-neutral">
      <button type="button" className="rounded px-2 py-1 text-primary hover:bg-wardian-card-bg-muted"
        disabled={presence.discarding} onClick={() => void presence.discard()}>
        Discard closed draft
      </button>
      {presence.discardError ? <p role="status">{presence.discardError}</p> : null}
    </div>
  );
}

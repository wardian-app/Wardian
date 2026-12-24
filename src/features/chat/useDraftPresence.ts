import { invoke } from "@tauri-apps/api/core";
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";

type DraftClaim = { id: string; generation: number | null };
type ReleaseDraft = (id: string, generation: number) => Promise<unknown>;
const changedEvent = "wardian-closed-draft-claims-changed";
const localClaims = new Map<string, DraftClaim>();
const restoredEditors = new Set<string>();

function claimStorageKey(key: string, claim: DraftClaim) {
  return `${key}:${claim.id}`;
}

function claimLock(item: string) {
  return `${item}:editor-owner`;
}

function holdRemoteClaim(item: string): Promise<(() => Promise<unknown>) | null> {
  const locks = navigator.locks;
  if (!locks) return Promise.resolve(null);
  return new Promise((resolve, reject) => {
    const released = locks.request(claimLock(item), { ifAvailable: true }, async (lock) => {
      if (!lock) {
        resolve(null);
        return;
      }
      await new Promise<void>((release) => resolve(() => {
        release();
        return released;
      }));
    });
    void released.catch(reject);
  });
}

function storedClaims(storage: Storage, key: string) {
  const result = new Map<string, DraftClaim>();
  for (const item of Object.keys(storage)) {
    if (!item.startsWith(`${key}:`)) continue;
    const claim = JSON.parse(storage.getItem(item) ?? "null") as DraftClaim | null;
    if (typeof claim?.id === "string" && (claim.generation === null || Number.isSafeInteger(claim.generation))) result.set(item, claim);
  }
  return result;
}

function savedClaims(key: string): DraftClaim[] {
  try { return Array.from(storedClaims(localStorage, key).values()); } catch {
    return Array.from(localClaims).filter(([item]) => item.startsWith(`${key}:`)).map(([, claim]) => claim);
  }
}

function forgetClaim(key: string, claim: DraftClaim) {
  const item = claimStorageKey(key, claim);
  localClaims.delete(item);
  try { localStorage.removeItem(item); } catch { /* The server release has already succeeded. */ }
  window.dispatchEvent(new Event(changedEvent));
}

async function firstClosedClaim(key: string, kind: "desktop" | "remote") {
  const claims = savedClaims(key);
  if (kind === "desktop") return claims[0];
  if (!navigator.locks) return undefined;
  const { held } = await navigator.locks.query();
  const live = new Set(held?.map((lock) => lock.name));
  return claims.find((claim) => !live.has(claimLock(claimStorageKey(key, claim))));
}

function stashClosedClaim(key: string, claim: DraftClaim) {
  const item = claimStorageKey(key, claim);
  localClaims.set(item, claim);
  try { localStorage.setItem(item, JSON.stringify(claim)); } catch { /* Keep the in-process receipt. */ }
  window.dispatchEvent(new Event(changedEvent));
}

function restoreClosedClaims(key: string) {
  if (restoredEditors.has(key)) return;
  restoredEditors.add(key);
  try {
    // Session storage belongs to this tab. These receipts are from a prior
    // document, so no current editor in this tab can still be using them.
    for (const [item, claim] of storedClaims(sessionStorage, key)) {
      stashClosedClaim(key, claim);
      sessionStorage.removeItem(item);
    }
  } catch { /* A missing receipt does not allow implicit release. */ }
}

/** Require an acknowledged runtime claim before allowing a visible editor. */
export function useDraftPresence(
  agentId: string,
  kind: "desktop" | "remote",
  key: string | null,
  dirty: boolean,
  attach: (id: string) => Promise<number>,
  release: ReleaseDraft,
  recovery: { generation?: number | null; lookup?: (id: string) => Promise<number | null>; discardAttempt?: (id: string) => Promise<unknown> } = {},
) {
  const claimKey = `wardian-closed-draft:${kind}:${encodeURIComponent(agentId)}`;
  const [attemptRevision, setAttemptRevision] = useState(0);
  const scope = useMemo(() => key == null ? null : { key, attemptRevision }, [key, attemptRevision]);
  const [receipt, setReceipt] = useState<{ scope: NonNullable<typeof scope>; attached: boolean } | null>(null);
  const [hasClosedClaim, setHasClosedClaim] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [discardError, setDiscardError] = useState<string | null>(null);
  const lastDraft = useRef({ agentId, dirty });

  useLayoutEffect(() => { lastDraft.current = { agentId, dirty }; }, [agentId, dirty]);
  useLayoutEffect(() => {
    if (kind === "desktop") restoreClosedClaims(claimKey);
    let disposed = false;
    const refresh = () => {
      void firstClosedClaim(claimKey, kind).then(
        (claim) => { if (!disposed) setHasClosedClaim(claim != null); },
        () => { if (!disposed) setHasClosedClaim(false); },
      );
    };
    refresh();
    window.addEventListener(changedEvent, refresh);
    window.addEventListener("storage", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      disposed = true;
      window.removeEventListener(changedEvent, refresh);
      window.removeEventListener("storage", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [claimKey, kind]);
  useLayoutEffect(() => {
    if (scope == null) return;
    let disposed = false;
    const id = crypto.randomUUID();
    const attempt = { id, generation: recovery.generation ?? null };
    if (kind === "remote") {
      const item = claimStorageKey(claimKey, attempt);
      let unlock: (() => Promise<unknown>) | null = null;
      let acceptedGeneration: number | null = null;
      const releaseLock = () => {
        const released = unlock?.();
        unlock = null;
        void Promise.resolve(released).finally(() => window.dispatchEvent(new Event(changedEvent))).catch(() => {});
      };
      void (async () => {
        try {
          unlock = await holdRemoteClaim(item);
          if (!unlock || disposed) throw new Error("Unable to own the draft attempt");
          localStorage.setItem(item, JSON.stringify(attempt));
          acceptedGeneration = await attach(id);
          if (!disposed) {
            try { localStorage.setItem(item, JSON.stringify({ id, generation: acceptedGeneration })); } catch { /* The original attempt can still recover its generation. */ }
            setReceipt({ scope, attached: true });
          }
        } catch {
          releaseLock();
          if (!disposed) setReceipt({ scope, attached: false });
        }
      })();
      return () => {
        disposed = true;
        const clean = lastDraft.current.agentId === agentId && !lastDraft.current.dirty;
        if (acceptedGeneration != null && clean) {
          void release(id, acceptedGeneration).then(() => forgetClaim(claimKey, attempt))
            .catch(() => { /* Keep the attempt for a later explicit discard. */ }).finally(releaseLock);
        } else {
          releaseLock();
        }
      };
    }
    try {
      sessionStorage.setItem(claimStorageKey(claimKey, attempt), JSON.stringify(attempt));
    } catch { /* Keep the exact receipt in this editor. */ }
    const claim = attach(id).then(
      (generation) => {
        const receipt = { id, generation };
        try { sessionStorage.setItem(claimStorageKey(claimKey, receipt), JSON.stringify(receipt)); } catch { /* Keep the exact receipt in this editor. */ }
        if (!disposed) setReceipt({ scope, attached: true });
        return receipt;
      },
      () => {
        stashClosedClaim(claimKey, attempt);
        try { sessionStorage.removeItem(claimStorageKey(claimKey, attempt)); } catch { /* Keep the old receipt for recovery. */ }
        if (!disposed) setReceipt({ scope, attached: false });
        return null;
      },
    );
    const detach = () => {
      if (disposed) return;
      disposed = true;
      const clean = lastDraft.current.agentId === agentId && !lastDraft.current.dirty;
      void claim.then(async (acknowledged) => {
        if (!acknowledged) return;
        if (clean) {
          try {
            await release(acknowledged.id, acknowledged.generation);
            sessionStorage.removeItem(claimStorageKey(claimKey, acknowledged));
            return;
          } catch { /* Preserve a release that needs to be retried. */ }
        }
        stashClosedClaim(claimKey, acknowledged);
        try { sessionStorage.removeItem(claimStorageKey(claimKey, acknowledged)); } catch { /* Keep the old receipt for recovery. */ }
      });
    };
    const pageClosed = (event: PageTransitionEvent) => { if (!event.persisted) detach(); };
    window.addEventListener("pagehide", pageClosed);
    return () => {
      window.removeEventListener("pagehide", pageClosed);
      detach();
    };
  }, [agentId, attach, claimKey, kind, recovery.generation, release, scope]);

  const discard = async () => {
    if (discarding) return;
    setDiscarding(true);
    setDiscardError(null);
    let unlock: (() => Promise<unknown>) | null = null;
    try {
      const claim = await firstClosedClaim(claimKey, kind);
      if (!claim) return;
      if (kind === "remote") {
        const item = claimStorageKey(claimKey, claim);
        unlock = await holdRemoteClaim(item);
        if (!unlock || localStorage.getItem(item) == null) return;
      }
      const generation = claim.generation ?? await recovery.lookup?.(claim.id);
      if (generation != null) await release(claim.id, generation);
      else if (recovery.discardAttempt) await recovery.discardAttempt(claim.id);
      else throw new Error("Draft claim has no verified generation");
      forgetClaim(claimKey, claim);
      if (receipt?.scope === scope && !receipt?.attached) setAttemptRevision((revision) => revision + 1);
    } catch {
      setDiscardError("Could not discard the closed draft. Retry after reconnecting.");
    } finally {
      await unlock?.().catch(() => undefined);
      setDiscarding(false);
    }
  };
  const reason = scope == null || (receipt?.scope === scope && receipt.attached)
    ? null : receipt?.scope === scope ? "Draft protection unavailable" : "Preparing message composer…";
  return { reason, hasClosedClaim, discarding, discard, discardError };
}

/** Hold the exact runtime open while this editor is editable or retains a draft. */
export function useDesktopDraftPresence(
  sessionId: string,
  generation: number | null | undefined,
  visible: boolean,
  dirty: boolean,
  enabled: boolean,
) {
  const required = enabled && Boolean(window.__TAURI_INTERNALS__);
  const retain = required && generation != null && (visible || dirty);
  const attach = useCallback(async (presentationId: string) => {
    if (generation == null) throw new Error("No terminal generation");
    await invoke<void>("update_chat_draft_presence", {
      sessionId, runtimeGeneration: generation, presentationId, attached: true,
    });
    return generation;
  }, [generation, sessionId]);
  const release = useCallback((presentationId: string, runtimeGeneration: number) => invoke<void>("update_chat_draft_presence", {
    sessionId, runtimeGeneration, presentationId, attached: false,
  }), [sessionId]);
  const protection = useDraftPresence(sessionId, "desktop", retain ? `${sessionId}:${generation}` : null, dirty, attach, release, { generation });
  return required && visible && generation == null ? { ...protection, reason: "Waiting for the current runtime…" } : protection;
}

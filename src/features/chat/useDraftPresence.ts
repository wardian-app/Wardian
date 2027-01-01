import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

type DraftClaim = { id: string; generation: number | null; dirty?: boolean; session?: string | null };
type LookupDraft = (id: string) => Promise<number | null>;
type DraftSession = () => string | null;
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
    try {
      const claim = JSON.parse(storage.getItem(item) ?? "null") as DraftClaim | null;
      if (typeof claim?.id === "string" && item === claimStorageKey(key, claim)
        && (claim.generation === null || Number.isSafeInteger(claim.generation))) result.set(item, claim);
    } catch { /* A malformed receipt cannot authorize a release. */ }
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
  window.dispatchEvent(new CustomEvent(changedEvent, { detail: key }));
}

function matchesEditor(claim: DraftClaim, generation: number | null, session?: string | null) {
  // Absence only authorizes a late-attach tombstone in the originating
  // session. After reload or re-pairing require a positive device lookup.
  if (generation === null) return claim.generation === null && !claim.dirty && !!session && claim.session === session;
  return Number.isSafeInteger(generation) && generation > 0
    && (claim.generation === null ? !claim.dirty : claim.generation === generation);
}

async function firstClosedClaim(key: string, kind: "desktop" | "remote", includeEditors: boolean, after?: string) {
  const claims = savedClaims(key);
  if (kind === "desktop") return claims[0];
  if (!navigator.locks || !claims.length) return;
  const { held } = await navigator.locks.query();
  if (!held) return;
  const live = new Set(held.map((lock) => lock.name));
  // A registration protects an editor even before its first edit. Only the
  // browser knows about unsent content, only the gateway knows the device.
  const closed = claims.filter((claim) => (claim.dirty === true || includeEditors)
    && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(claim.id)
    && !live.has(claimLock(claimStorageKey(key, claim))));
  closed.sort((a, b) => Number(b.dirty === true) - Number(a.dirty === true));
  // Move past a stale receipt on the next check, never sweep the gateway.
  return closed[closed.findIndex((claim) => claim.id === after) + 1] ?? closed[0];
}

function stashClosedClaim(key: string, claim: DraftClaim) {
  const item = claimStorageKey(key, claim);
  localClaims.set(item, claim);
  try { localStorage.setItem(item, JSON.stringify(claim)); } catch { /* Keep the in-process receipt. */ }
  window.dispatchEvent(new CustomEvent(changedEvent, { detail: key }));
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
  recovery: { generation?: number | null; lookup?: LookupDraft; session?: DraftSession; active?: boolean; inspectEditors?: boolean; discardAttempt?: (id: string) => Promise<unknown> } = {},
) {
  const claimKey = `wardian-closed-draft:${kind}:${encodeURIComponent(agentId)}`;
  const [attemptRevision, setAttemptRevision] = useState(0);
  const scope = useMemo(() => key == null ? null : { key, attemptRevision }, [key, attemptRevision]);
  const [receipt, setReceipt] = useState<{ scope: NonNullable<typeof scope>; attached: boolean; remote?: DraftClaim } | null>(null);
  const [closed, setClosed] = useState<{ key: string; claim: DraftClaim } | null>(null);
  const { lookup, session, active = true } = recovery;
  const registrationFailed = receipt?.scope === scope && !receipt?.attached;
  const includeEditors = registrationFailed || !!recovery.inspectEditors;
  const lastMiss = useRef<string | undefined>(undefined);
  const target = active && closed?.key === claimKey ? closed.claim : null;
  const [discarding, setDiscarding] = useState(false);
  const [discardError, setDiscardError] = useState<string | null>(null);
  const lastDraft = useRef({ agentId, dirty });

  useLayoutEffect(() => { lastDraft.current = { agentId, dirty }; }, [agentId, dirty]);
  useLayoutEffect(() => {
    if (!receipt?.remote || receipt.scope !== scope) return;
    const claim = receipt.remote;
    try {
      // Persist only the content bit while we own the editor lock. A tab can
      // disappear without React cleanup, including during an attachment upload.
      localStorage.setItem(claimStorageKey(claimKey, claim), JSON.stringify({ ...claim, dirty }));
    } catch { /* Preserve the original attempt for explicit recovery. */ }
  }, [claimKey, dirty, receipt, scope]);
  useLayoutEffect(() => {
    if (kind === "desktop") restoreClosedClaims(claimKey);
    else if (!active || !lookup) { setClosed(null); return; }
    let revision = 0;
    let running = false;
    let disposed = false;
    const check = async () => {
      running = true;
      const current = revision;
      try {
        const claim = await firstClosedClaim(claimKey, kind, includeEditors, lastMiss.current);
        if (!claim || disposed || current !== revision) return;
        if (kind === "remote" && lookup) {
          const authority = session?.();
          const generation = await lookup(claim.id);
          if (disposed || current !== revision || session?.() !== authority) return;
          if (!matchesEditor(claim, generation, authority)) {
            lastMiss.current = claim.id;
            return;
          }
        }
        lastMiss.current = undefined;
        setClosed({ key: claimKey, claim });
      } catch { /* No positive evidence of a closed editor. */ }
      finally {
        running = false;
        if (!disposed && current !== revision) void check();
      }
    };
    const refresh = (event?: Event) => {
      if (event instanceof StorageEvent && event.key && !event.key.startsWith(`${claimKey}:`)) return;
      if (event instanceof CustomEvent && event.detail !== claimKey) return;
      revision++;
      setClosed(null);
      if (!running) void check();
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
  }, [active, claimKey, includeEditors, kind, lookup, session]);
  // A parked send can clear the last attachment and detach in one commit.
  // Passive cleanup observes the content recorded by that commit's layout effects.
  useEffect(() => {
    if (scope == null || kind !== "remote") return;
    let disposed = false;
    const id = crypto.randomUUID();
    const attempt = { id, generation: null, session: session?.() };
    const item = claimStorageKey(claimKey, attempt);
    let unlock: (() => Promise<unknown>) | null = null;
    let acceptedGeneration: number | null = null;
    let closedClean = false;
    const releaseLock = (notify = true) => {
      if (!unlock) return;
      const released = unlock();
      unlock = null;
      void released.finally(() => {
        if (notify) window.dispatchEvent(new CustomEvent(changedEvent, { detail: claimKey }));
      }).catch(() => {});
    };
    const detach = () => {
      if (acceptedGeneration == null || !closedClean || attempt.session !== session?.()) {
        releaseLock();
        return;
      }
      try { localStorage.setItem(item, JSON.stringify({ id, generation: acceptedGeneration, dirty: false })); }
      catch { /* Keep the last receipt until release succeeds. */ }
      void release(id, acceptedGeneration).catch(async (error) => {
        // A lost reply may follow a committed release. Only this clean
        // receipt, still locked under its original session, can be retired.
        if (!attempt.session || attempt.session !== session?.() || !lookup
          || await lookup(id) !== null || attempt.session !== session?.()) throw error;
      }).then(() => forgetClaim(claimKey, attempt))
        .catch(() => { /* Keep ambiguous protection for explicit recovery. */ }).finally(releaseLock);
    };
    void (async () => {
      try {
        unlock = await holdRemoteClaim(item);
        if (!unlock || disposed || attempt.session !== session?.()) throw new Error("Unable to own the draft attempt");
        localStorage.setItem(item, JSON.stringify(attempt));
        acceptedGeneration = await attach(id);
        if (!disposed) {
          setReceipt({ scope, attached: true, remote: { id, generation: acceptedGeneration } });
        } else if (closedClean) {
          // The editor left before it was enabled. Explicit recovery may
          // already have settled the attempt while the reply was in flight.
          unlock = await holdRemoteClaim(item);
          if (unlock && localStorage.getItem(item) === JSON.stringify(attempt)) detach();
          else releaseLock();
        }
      } catch {
        releaseLock();
        if (!disposed) setReceipt({ scope, attached: false });
      }
    })();
    // A closing document may never unmount React. Surrender just its browser
    // lock and leave the durable receipt for recovery. Cached pages can resume.
    const pageClosed = (event: PageTransitionEvent) => {
      if (event.persisted) return;
      disposed = true;
      releaseLock(false);
    };
    window.addEventListener("pagehide", pageClosed);
    return () => {
      window.removeEventListener("pagehide", pageClosed);
      if (disposed) return;
      disposed = true;
      closedClean = lastDraft.current.agentId === agentId && !lastDraft.current.dirty;
      detach();
    };
  }, [agentId, attach, claimKey, kind, lookup, release, scope, session]);
  useLayoutEffect(() => {
    if (scope == null || kind !== "desktop") return;
    let disposed = false;
    const id = crypto.randomUUID();
    const attempt = { id, generation: recovery.generation ?? null };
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
    if (discarding || !target) return;
    setDiscarding(true);
    setDiscardError(null);
    let unlock: (() => Promise<unknown>) | null = null;
    try {
      const claim = target;
      let generation = claim.generation;
      if (kind === "remote") {
        const item = claimStorageKey(claimKey, claim);
        unlock = await holdRemoteClaim(item);
        if (!unlock || !lookup) {
          setClosed(null);
          return;
        }
        const authority = session?.();
        generation = await lookup(claim.id);
        const stored = storedClaims(localStorage, claimKey).get(item);
        if (!stored || stored.generation !== claim.generation || stored.dirty !== claim.dirty
          || stored.session !== claim.session || session?.() !== authority || !matchesEditor(claim, generation, authority)) {
          window.dispatchEvent(new CustomEvent(changedEvent, { detail: claimKey }));
          return;
        }
      }
      if (generation != null) await release(claim.id, generation);
      else if (recovery.discardAttempt) await recovery.discardAttempt(claim.id);
      else throw new Error("Draft claim has no verified generation");
      forgetClaim(claimKey, claim);
      if (receipt?.scope === scope && !receipt?.attached) setAttemptRevision((revision) => revision + 1);
    } catch {
      setDiscardError("Could not release the editor. Retry after reconnecting.");
    } finally {
      await unlock?.().catch(() => undefined);
      setDiscarding(false);
    }
  };
  const reason = scope == null || (receipt?.scope === scope && receipt.attached)
    ? null : receipt?.scope === scope ? "Draft protection unavailable" : "Preparing message composer…";
  const hasClosedClaim = target !== null && (kind === "desktop" || target.dirty === true);
  return { reason, hasClosedClaim, registrationFailed, canRecoverEditor: target !== null && !hasClosedClaim, discarding, discard, discardError };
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

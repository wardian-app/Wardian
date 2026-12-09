import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  TerminalActivationAckResult,
  TerminalActivationBeginResult,
  TerminalBrokerEvent,
  TerminalBrokerState,
  TerminalEventBatch,
  TerminalEventSubscriptionResult,
  TerminalEventsReady,
  TerminalGeometryCommitResult,
  TerminalLeaseDecision,
  TerminalOwnerResyncAckResult,
  TerminalOwnerResyncBeginResult,
  TerminalPresentationRegistration,
  TerminalPresentationRegistrationResult,
  TerminalPresentationState,
  TerminalPresentationUpdateResult,
  TerminalSessionLifecycleNotification,
  TerminalSnapshot,
} from "../../types";

const MAX_EVENTS_PER_BATCH = 256;
const MAX_BYTES_PER_BATCH = 256 * 1024;
const MAX_BATCHES_PER_TURN = 32;
const FOREGROUND_RESUME_YIELD_MS = 16;
const FOREGROUND_RESUME_IDLE_TIMEOUT_MS = 250;
const TERMINAL_TIMING_LOG_THRESHOLD_MS = 50;
let terminalApplicationVisible = true;

type ForegroundResumeTiming = {
  snapshot_request_ms: number;
  snapshot_apply_ms: number;
  acknowledge_ms: number;
  total_ms: number;
};

function terminalTimingNow() {
  return typeof performance === "undefined" ? Date.now() : performance.now();
}

function terminalTimingDebugEnabled() {
  return import.meta.env.DEV || import.meta.env.VITE_WARDIAN_TERMINAL_DEBUG === "1";
}

function recordForegroundResumeTiming(
  sessionId: string,
  queueWaitMs: number,
  priority: number,
  presentationCount: number,
  timing: ForegroundResumeTiming,
) {
  if (
    !terminalTimingDebugEnabled() ||
    timing.total_ms < TERMINAL_TIMING_LOG_THRESHOLD_MS
  ) {
    return;
  }
  console.debug("[Wardian] terminal foreground resume timing", {
    session_id: sessionId,
    queue_wait_ms: Math.round(queueWaitMs),
    priority,
    presentation_count: presentationCount,
    ...Object.fromEntries(
      Object.entries(timing).map(([key, value]) => [key, Math.round(value)]),
    ),
  });
}

export type TerminalPresentationCallbacks = {
  applySnapshot: (
    snapshot: TerminalSnapshot,
    options?: { geometryCommit?: boolean; preserveLocalScrollback?: boolean },
  ) => void | Promise<void>;
  applyEvents: (events: readonly TerminalBrokerEvent[]) => boolean | void | Promise<boolean | void>;
  onBrokerState?: (state: TerminalBrokerState) => void;
  onRegistrationRecovered?: (result: TerminalPresentationRegistrationResult) => void;
  onLeaseDecision?: (decision: TerminalLeaseDecision) => void;
  onLifecycle?: (notification: TerminalSessionLifecycleNotification) => void;
};

export type TerminalPresentationRegistrationOptions = {
  beforeInitialSnapshot?: (
    result: TerminalPresentationRegistrationResult,
  ) => void | Promise<void>;
  ownerToken?: symbol;
};

type PresentationBinding = {
  ownerToken: symbol;
  callbacks: TerminalPresentationCallbacks;
  registration: TerminalPresentationRegistration;
  state: TerminalPresentationState | null;
  runtimeGeneration: number;
  appliedSequence: number;
};

function consumerId(sessionId: string) {
  return `desktop:${sessionId}`;
}

function terminalLease(
  sessionId: string,
  presentationId: string,
  brokerState: TerminalBrokerState,
) {
  return {
    session_id: sessionId,
    presentation_id: presentationId,
    runtime_generation: brokerState.runtime_generation,
    lease_epoch: brokerState.lease_epoch,
  };
}

function isPresentationNotFound(error: unknown) {
  return String(error).includes("PresentationNotFound");
}

/**
 * One ordered desktop broker feed for a native terminal session.
 *
 * Presentations remain independent xterms. This client owns only the shared
 * consumer/cursor, serializes snapshot/event application, and fans canonical
 * broker events to every currently registered local presentation.
 */
export class TerminalSessionClient {
  readonly sessionId: string;
  readonly #consumerId: string;
  readonly #presentations = new Map<string, PresentationBinding>();
  readonly #closingPresentations = new Map<string, symbol | null>();
  #brokerState: TerminalBrokerState | null = null;
  #replacementOwnerCandidate: string | null = null;
  #lastOwnerPresentationId: string | null = null;
  #runtimeTransitionPending = false;
  #lastRecoveredReplacementGeneration = 0;
  #runtimeGeneration = 0;
  #cursor = 0;
  #repaintSnapshotPending: { runtimeGeneration: number; afterSequence: number } | null = null;
  #subscription: Promise<TerminalEventSubscriptionResult> | null = null;
  #eventUnlisten: UnlistenFn | null = null;
  #lifecycleUnlisten: UnlistenFn | null = null;
  #listenerSetup: Promise<void> | null = null;
  #drainInFlight = false;
  #drainQueued = false;
  #destroyed = false;
  #destruction: Promise<void> | null = null;
  #lifetimeEpoch = 0;
  #pendingRegistrations = 0;
  #applicationVisible = terminalApplicationVisible;
  #foregroundSnapshotRequired = !terminalApplicationVisible;
  #applicationVisibilityEpoch = 0;
  #operation = Promise.resolve();
  #inputOperation = Promise.resolve();

  constructor(sessionId: string) {
    if (!sessionId) {
      throw new Error("Terminal session id is required");
    }
    this.sessionId = sessionId;
    this.#consumerId = consumerId(sessionId);
  }

  get brokerState() {
    return this.#brokerState;
  }

  get presentationCount() {
    return this.#presentations.size;
  }

  get foregroundResumeRequired() {
    return this.#needsForegroundResume();
  }

  /** Refreshes a mounted view's callbacks without replaying broker registration. */
  rebindPresentation(
    presentationId: string,
    callbacks: TerminalPresentationCallbacks,
    ownerToken?: symbol,
  ): boolean {
    const binding = this.#presentations.get(presentationId);
    if (!binding) return false;
    binding.callbacks = callbacks;
    if (ownerToken) {
      binding.ownerToken = ownerToken;
    }
    return true;
  }

  /** Attach within a live client lifetime, after any teardown of its shared consumer. */
  async registerPresentation(
    registration: TerminalPresentationRegistration,
    callbacks: TerminalPresentationCallbacks,
    options?: TerminalPresentationRegistrationOptions,
  ) {
    if (registration.session_id !== this.sessionId) {
      throw new Error("Presentation registration targets a different terminal session");
    }
    this.#pendingRegistrations += 1;
    try {
      const result = await this.#serialize(async () => {
        // The consumer ID belongs to the session. Finish its old unsubscribe
        // before a remount can subscribe again or attach new listeners.
        await this.#destruction;
        const current = terminalSessionClients.get(this.sessionId);
        if (current && current !== this) {
          throw new Error("Terminal session client was superseded");
        }
        this.#destroyed = false;
        terminalSessionClients.set(this.sessionId, this);
        const lifetimeEpoch = this.#lifetimeEpoch;
        const assertCurrentLifetime = () => {
          if (this.#destroyed || this.#lifetimeEpoch !== lifetimeEpoch) {
            throw new Error("Terminal session client was destroyed during registration");
          }
        };
        await this.#ensureListeners();
        assertCurrentLifetime();
        const binding: PresentationBinding = {
          ownerToken: options?.ownerToken ?? Symbol("terminal-presentation"),
          callbacks,
          registration,
          state: null,
          runtimeGeneration: 0,
          appliedSequence: 0,
        };
        this.#presentations.set(registration.presentation_id, binding);
        try {
          const result = await invoke<TerminalPresentationRegistrationResult>(
            "register_terminal_presentation",
            { request: registration },
          );
          assertCurrentLifetime();
          if (!result) {
            this.#presentations.delete(registration.presentation_id);
            throw new Error("TerminalSessionProtocolUnavailable");
          }
          if (this.#presentations.get(registration.presentation_id) !== binding) {
            return result;
          }
          binding.state = result.presentation;
          this.#setBrokerState(result.broker_state);
          await options?.beforeInitialSnapshot?.(result);
          assertCurrentLifetime();
          if (this.#presentations.get(registration.presentation_id) !== binding) {
            return result;
          }
          await this.#applySnapshot(binding, result.initial_snapshot);
          assertCurrentLifetime();
          await this.#ensureSubscription(result.broker_state.runtime_generation);
          assertCurrentLifetime();
          return result;
        } catch (error) {
          // A restoring placeholder can register before its PTY exists. Keep the
          // logical binding and retry when the broker announces a newer runtime.
          if (!String(error).includes("SessionNotFound")) {
            this.#presentations.delete(registration.presentation_id);
          }
          throw error;
        }
      });
      this.#scheduleForegroundResumeIfNeeded();
      return result;
    } finally {
      this.#pendingRegistrations -= 1;
      this.#releaseDestroyedClient();
    }
  }

  async updatePresentation(
    presentationId: string,
    update: Omit<
      TerminalPresentationRegistration,
      "presentation_id" | "session_id" | "client_kind"
    >,
  ) {
    const result = await this.#serialize(async () => {
      const binding = this.#presentations.get(presentationId);
      if (!binding) {
        throw new Error(`Terminal presentation not registered: ${presentationId}`);
      }
      binding.registration = {
        ...binding.registration,
        ...update,
      };
      if (!this.#brokerState || this.#runtimeTransitionPending) {
        return null;
      }
      let result: TerminalPresentationUpdateResult;
      try {
        result = await invoke<TerminalPresentationUpdateResult>(
          "update_terminal_presentation",
          {
            request: {
              presentation_id: presentationId,
              session_id: this.sessionId,
              runtime_generation: this.#brokerState.runtime_generation,
              desired_geometry: update.desired_geometry,
              visibility: update.visibility,
              render_state: update.render_state,
              requested_interaction: update.requested_interaction,
              observed_lease_epoch: update.observed_lease_epoch,
            },
          },
        );
      } catch (error) {
        if (!isPresentationNotFound(error)) {
          throw error;
        }
        const recovered = await this.#recoverPresentation(binding);
        return {
          presentation: recovered.presentation,
          broker_state: recovered.broker_state,
        };
      }
      binding.state = result.presentation;
      this.#setBrokerState(result.broker_state);
      return result;
    });
    this.#scheduleForegroundResumeIfNeeded();
    return result;
  }

  async unregisterPresentation(presentationId: string, ownerToken?: symbol) {
    const currentBinding = this.#presentations.get(presentationId);
    if (currentBinding && ownerToken && currentBinding.ownerToken !== ownerToken) {
      return;
    }
    const closingOwnerToken = ownerToken ?? currentBinding?.ownerToken ?? null;
    if (this.#closingPresentations.get(presentationId) === closingOwnerToken) {
      return;
    }
    this.#closingPresentations.set(presentationId, closingOwnerToken);
    try {
      return await this.#serialize(async () => {
        await this.#inputOperation;
        const binding = this.#presentations.get(presentationId);
        if (!binding || (closingOwnerToken && binding.ownerToken !== closingOwnerToken)) {
          return;
        }
        this.#presentations.delete(presentationId);
        try {
          if (binding) {
            try {
              const state = await invoke<TerminalBrokerState>("unregister_terminal_presentation", {
                request: {
                  session_id: this.sessionId,
                  presentation_id: presentationId,
                  runtime_generation: this.#brokerState?.runtime_generation ?? 0,
                },
              });
              this.#setBrokerState(state);
            } catch (error) {
              if (!String(error).includes("SessionNotFound")) {
                throw error;
              }
            }
          }
        } finally {
          if (this.#presentations.size === 0) {
            await this.destroy();
          }
        }
      });
    } finally {
      if (this.#closingPresentations.get(presentationId) === closingOwnerToken) {
        this.#closingPresentations.delete(presentationId);
      }
    }
  }

  /**
   * Requests a fresh snapshot and applies it only while the initiating
   * presentation generation still owns the restore. The guard is evaluated
   * after IPC resolves, immediately before callback dispatch, so a rebind
   * cannot redirect stale snapshot work into replacement callbacks.
   */
  async requestPresentationSnapshot(
    presentationId: string,
    shouldApply?: () => boolean,
  ) {
    const binding = this.#requiredPresentation(presentationId);
    return this.#serialize(async () => {
      if (this.#runtimeTransitionPending) {
        return null;
      }
      const snapshot = await invoke<TerminalSnapshot>("request_terminal_snapshot", {
        request: { session_id: this.sessionId },
      });
      await this.#applySnapshot(binding, snapshot, true, shouldApply);
      if (snapshot.runtime_generation > this.#runtimeGeneration) {
        this.#runtimeGeneration = snapshot.runtime_generation;
      }
      return snapshot;
    });
  }

  async activate(presentationId: string) {
    const binding = this.#requiredPresentation(presentationId);
    return this.#serialize(() => this.#activatePresentation(presentationId, binding));
  }

  /** Claims a recovered startup runtime only if no presentation owns it when the queued work runs. */
  async activateWhenUnowned(presentationId: string) {
    const binding = this.#requiredPresentation(presentationId);
    return this.#serialize(async () => {
      const state = this.#requiredBrokerState();
      if (state.owner_presentation_id !== null || state.pending_activation !== null) return null;
      const result = await this.#activatePresentation(presentationId, binding);
      (Reflect.get(window, "__terminalSmokeTrace") as ((entry: object) => void) | undefined)?.({
        type: "activated", presentationId, requested: binding.state?.desired_geometry,
        begin: result?.begin.snapshot?.geometry, ack: result?.ack?.broker_state,
      });
      return result;
    });
  }

  async resyncOwner(presentationId: string) {
    const binding = this.#requiredPresentation(presentationId);
    return this.#serialize(async () => {
      const state = this.#requiredBrokerState();
      const begin = await invoke<TerminalOwnerResyncBeginResult>(
        "begin_terminal_owner_resync",
        {
          request: {
            session_id: this.sessionId,
            presentation_id: presentationId,
            runtime_generation: state.runtime_generation,
            lease_epoch: state.lease_epoch,
          },
        },
      );
      this.#notifyDecision(begin.decision);
      if (begin.decision.status !== "accepted" || !begin.resync_id || !begin.snapshot) {
        return { begin, ack: null };
      }
      await this.#applySnapshot(binding, begin.snapshot);
      const ack = await invoke<TerminalOwnerResyncAckResult>("ack_terminal_owner_resync", {
        request: {
          session_id: this.sessionId,
          presentation_id: presentationId,
          runtime_generation: begin.decision.runtime_generation,
          lease_epoch: begin.decision.lease_epoch,
          resync_id: begin.resync_id,
        },
      });
      this.#setBrokerState(ack.broker_state);
      this.#notifyDecision(ack.decision);
      this.queueDrain();
      return { begin, ack };
    });
  }

  async sendText(presentationId: string, input: string) {
    this.#assertPresentationAcceptsInput(presentationId);
    return this.#serializeInput(async () => {
      const state = this.#requiredBrokerState();
      const decision = await invoke<TerminalLeaseDecision>(
        "send_terminal_presentation_input",
        {
          request: {
            ...terminalLease(this.sessionId, presentationId, state),
            input,
          },
        },
      );
      this.#notifyDecision(decision);
      return decision;
    });
  }

  async sendBinary(presentationId: string, input: readonly number[]) {
    this.#assertPresentationAcceptsInput(presentationId);
    return this.#serializeInput(async () => {
      const state = this.#requiredBrokerState();
      const decision = await invoke<TerminalLeaseDecision>(
        "send_terminal_presentation_binary",
        {
          request: {
            ...terminalLease(this.sessionId, presentationId, state),
            input: Array.from(input),
          },
        },
      );
      this.#notifyDecision(decision);
      return decision;
    });
  }

  async resize(
    presentationId: string,
    geometrySequence: number,
    cols: number,
    rows: number,
  ) {
    return this.#serialize(async () => {
      const binding = this.#requiredPresentation(presentationId);
      const state = this.#requiredBrokerState();
      const result = await invoke<TerminalGeometryCommitResult>("resize_terminal_presentation", {
        request: {
          ...terminalLease(this.sessionId, presentationId, state),
          geometry_sequence: geometrySequence,
          cols,
          rows,
        },
      });
      if (result.snapshot) {
        // The current owner already has the renderer's native scrollback and
        // has just reflowed it to this geometry. Some inline TUIs (Codex) use
        // a scroll region that the canonical VT parser cannot project into a
        // broker snapshot, so mark this one owner-resize snapshot as a local
        // history-preserving boundary rather than overwriting that buffer.
        await this.#applySnapshot(binding, result.snapshot, false, undefined, {
          geometryCommit: true,
          preserveLocalScrollback: true,
        });
      }
      this.#notifyDecision(result.decision);
      return result;
    });
  }

  async reportViewport(presentationId: string, cols: number, rows: number) {
    const state = this.#requiredBrokerState();
    const trace = Reflect.get(window, "__terminalSmokeTrace") as ((entry: object) => void) | undefined;
    trace?.({ type: "viewport-request", presentationId, cols, rows, generation: state.runtime_generation });
    const presentation = await invoke<TerminalPresentationState>(
      "report_terminal_presentation_viewport",
      {
        request: {
          session_id: this.sessionId,
          presentation_id: presentationId,
          runtime_generation: state.runtime_generation,
          cols,
          rows,
        },
      },
    );
    const binding = this.#presentations.get(presentationId);
    trace?.({ type: "viewport-result", presentationId, desired: presentation.desired_geometry });
    if (binding) {
      binding.state = presentation;
    }
    return presentation;
  }

  /**
   * Pauses or resumes this client's browser-side event consumption for a real
   * desktop application background transition. It deliberately leaves the
   * native PTY, broker subscription, presentation lifecycle, and geometry
   * untouched. Foreground recovery is completed by
   * `resumeAfterApplicationForeground`, which advances the shared cursor from
   * an authoritative snapshot barrier before draining live output again.
   */
  setApplicationVisibility(visible: boolean) {
    if (!visible) {
      if (!this.#applicationVisible && this.#foregroundSnapshotRequired) {
        return;
      }
      this.#applicationVisible = false;
      this.#foregroundSnapshotRequired = true;
      this.#applicationVisibilityEpoch += 1;
      this.#drainQueued = false;
      return;
    }
    if (this.#applicationVisible) {
      return;
    }
    this.#applicationVisible = true;
    this.#applicationVisibilityEpoch += 1;
  }

  get foregroundResumePriority() {
    let priority = 0;
    for (const [presentationId, binding] of this.#presentations) {
      if (
        binding.state?.visibility !== "visible" ||
        binding.state.render_state !== "mounted"
      ) {
        continue;
      }
      if (
        this.#brokerState?.owner_presentation_id === presentationId &&
        binding.state.interaction_capability === "interactive"
      ) {
        return 2;
      }
      priority = 1;
    }
    return priority;
  }

  /**
   * Resynchronizes an application-backgrounded client from a snapshot barrier.
   * This is intentionally separate from renderer-only snapshots and owner
   * resynchronization: neither of those may advance the shared event cursor.
   */
  async resumeAfterApplicationForeground() {
    if (!this.#needsForegroundResume()) {
      return;
    }
    const startedAt = terminalTimingNow();
    return this.#serialize(async () => {
      if (!this.#needsForegroundResume() || this.#runtimeTransitionPending) {
        return;
      }
      const state = this.#brokerState;
      if (!state) {
        return;
      }
      const visibilityEpoch = this.#applicationVisibilityEpoch;
      await this.#ensureSubscription(state.runtime_generation);
      if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
        return;
      }
      const snapshotStartedAt = terminalTimingNow();
      const snapshot = await invoke<TerminalSnapshot>("request_terminal_snapshot", {
        request: { session_id: this.sessionId },
      });
      const snapshotRequestMs = terminalTimingNow() - snapshotStartedAt;
      if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
        return;
      }
      if (snapshot.runtime_generation < this.#runtimeGeneration) {
        return;
      }
      if (snapshot.runtime_generation > this.#runtimeGeneration) {
        this.#subscription = null;
        this.#runtimeGeneration = snapshot.runtime_generation;
        await this.#ensureSubscription(snapshot.runtime_generation);
      } else {
        const snapshotApplyStartedAt = terminalTimingNow();
        await this.#applySnapshotToAll(snapshot);
        const snapshotApplyMs = terminalTimingNow() - snapshotApplyStartedAt;
        this.#cursor = snapshot.sequence_barrier;
        if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
          return;
        }
        const acknowledgeStartedAt = terminalTimingNow();
        await this.#ackCursor();
        const acknowledgeMs = terminalTimingNow() - acknowledgeStartedAt;
        if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
          return;
        }
        this.#foregroundSnapshotRequired = false;
        this.queueDrain();
        return {
          snapshot_request_ms: snapshotRequestMs,
          snapshot_apply_ms: snapshotApplyMs,
          acknowledge_ms: acknowledgeMs,
          total_ms: terminalTimingNow() - startedAt,
        } satisfies ForegroundResumeTiming;
      }
      if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
        return;
      }
      const acknowledgeStartedAt = terminalTimingNow();
      await this.#ackCursor();
      const acknowledgeMs = terminalTimingNow() - acknowledgeStartedAt;
      if (!this.#foregroundResyncIsCurrent(visibilityEpoch)) {
        return;
      }
      this.#foregroundSnapshotRequired = false;
      this.queueDrain();
      return {
        snapshot_request_ms: snapshotRequestMs,
        snapshot_apply_ms: 0,
        acknowledge_ms: acknowledgeMs,
        total_ms: terminalTimingNow() - startedAt,
      } satisfies ForegroundResumeTiming;
    });
  }

  queueDrain() {
    if (!this.#canDrainEvents() || this.#presentations.size === 0) {
      return;
    }
    if (this.#drainInFlight) {
      this.#drainQueued = true;
      return;
    }
    this.#drainInFlight = true;
    queueMicrotask(() => {
      void this.#serialize(() => this.#drain())
        .catch((error) => {
          if (!this.#destroyed) {
            console.warn("Terminal broker event drain failed; waiting for the next wake-up.", error);
          }
        })
        .finally(() => {
          this.#drainInFlight = false;
          if (this.#drainQueued) {
            this.#drainQueued = false;
            this.queueDrain();
          }
        });
    });
  }

  /** Retire this lifetime and finish its listener/subscription teardown before reuse. */
  async destroy() {
    if (this.#destruction) {
      return this.#destruction;
    }
    if (this.#destroyed) {
      this.#releaseDestroyedClient();
      return;
    }
    this.#destroyed = true;
    this.#lifetimeEpoch += 1;
    this.#drainQueued = false;
    const subscription = this.#subscription;
    const listenerSetup = this.#listenerSetup;
    const eventUnlisten = this.#eventUnlisten;
    const lifecycleUnlisten = this.#lifecycleUnlisten;
    this.#subscription = null;
    this.#eventUnlisten = null;
    this.#lifecycleUnlisten = null;
    this.#listenerSetup = null;
    const destruction = (async () => {
      if (subscription) {
        try {
          // A delayed subscribe must settle before its shared consumer can be
          // removed. Otherwise it can recreate the consumer after teardown.
          await subscription;
        } catch {
          // A failed subscribe may still have reached the backend.
        }
        try {
          await invoke("unsubscribe_terminal_events", {
            request: { session_id: this.sessionId, consumer_id: this.#consumerId },
          });
        } catch {
          // The runtime may have ended before the final local presentation.
        }
      }
      try {
        await listenerSetup;
      } catch {
        // Failed setup has no completed listeners beyond those retained here.
      }
      eventUnlisten?.();
      lifecycleUnlisten?.();
    })();
    this.#destruction = destruction;
    try {
      await destruction;
    } finally {
      if (this.#destruction === destruction) {
        this.#destruction = null;
      }
      this.#releaseDestroyedClient();
    }
  }

  #releaseDestroyedClient() {
    // Keep the teardown barrier discoverable until unsubscribe finishes, even
    // when a retired registration was the last pending user of this feed.
    // Late teardown must neither evict a remount nor delete a successor.
    if (
      this.#destroyed &&
      this.#destruction === null &&
      this.#pendingRegistrations === 0 &&
      terminalSessionClients.get(this.sessionId) === this
    ) {
      terminalSessionClients.delete(this.sessionId);
    }
  }

  async #ensureListeners() {
    if (this.#listenerSetup) {
      return this.#listenerSetup;
    }
    const lifetimeEpoch = this.#lifetimeEpoch;
    this.#listenerSetup = Promise.all([
      listen<TerminalEventsReady>("terminal-session-events-ready", (event) => {
        if (event.payload.session_id !== this.sessionId) {
          return;
        }
        if (event.payload.runtime_generation < this.#runtimeGeneration) {
          return;
        }
        this.queueDrain();
      }).then((unlisten) => {
        if (this.#destroyed || this.#lifetimeEpoch !== lifetimeEpoch) {
          unlisten();
        } else {
          this.#eventUnlisten = unlisten;
        }
      }),
      listen<TerminalSessionLifecycleNotification>(
        "terminal-session-lifecycle",
        (event) => {
          const notification = event.payload;
          if (notification.session_id !== this.sessionId) {
            return;
          }
          void this.#serialize(async () => {
            if (
              this.#destroyed ||
              notification.runtime_generation < this.#runtimeGeneration
            ) {
              return;
            }
            const generationAdvanced =
              notification.runtime_generation > this.#runtimeGeneration;
            const sameGenerationReplacementNeedsRecovery =
              notification.lifecycle === "runtime_replaced" &&
              notification.runtime_generation === this.#runtimeGeneration &&
              notification.runtime_generation !== this.#lastRecoveredReplacementGeneration;
            if (
              notification.runtime_generation === this.#runtimeGeneration &&
              (notification.lifecycle === "runtime_paused" ||
                notification.lifecycle === "runtime_replaced") &&
              !this.#runtimeTransitionPending
            ) {
              this.#replacementOwnerCandidate = this.#currentLocalOwnerPresentationId()
                ?? this.#lastOwnerPresentationId;
              this.#runtimeTransitionPending = true;
              // The paused actor and its presentation registry are no longer a
              // valid IPC target. The next generation will establish a fresh
              // consumer after each local presentation re-registers.
              this.#subscription = null;
            }
            for (const binding of this.#presentations.values()) {
              binding.callbacks.onLifecycle?.(notification);
            }
            if (generationAdvanced || sameGenerationReplacementNeedsRecovery) {
              this.#runtimeTransitionPending = true;
              const previousOwnerPresentationId = this.#replacementOwnerCandidate
                ?? this.#currentLocalOwnerPresentationId()
                ?? this.#lastOwnerPresentationId
                ?? null;
              this.#replacementOwnerCandidate = null;
              this.#runtimeGeneration = notification.runtime_generation;
              this.#repaintSnapshotPending = null;
              this.#subscription = null;
              const recovered = await this.#retryRegistrationsForGeneration(
                previousOwnerPresentationId,
              );
              if (recovered && notification.lifecycle === "runtime_replaced") {
                this.#lastRecoveredReplacementGeneration = notification.runtime_generation;
              }
            } else {
              this.queueDrain();
            }
          }).catch(() => undefined);
        },
      ).then((unlisten) => {
        if (this.#destroyed || this.#lifetimeEpoch !== lifetimeEpoch) {
          unlisten();
        } else {
          this.#lifecycleUnlisten = unlisten;
        }
      }),
    ]).then(() => undefined);
    return this.#listenerSetup;
  }

  async #retryRegistrationsForGeneration(previousOwnerPresentationId: string | null = null) {
    let recoveredPresentations = 0;
    for (const [presentationId, binding] of this.#presentations) {
      try {
        const result = await invoke<TerminalPresentationRegistrationResult>(
          "register_terminal_presentation",
          { request: binding.registration },
        );
        if (!this.#presentations.has(presentationId)) {
          continue;
        }
        binding.state = result.presentation;
        this.#setBrokerState(result.broker_state);
        await this.#applySnapshot(binding, result.initial_snapshot);
        binding.callbacks.onRegistrationRecovered?.(result);
        recoveredPresentations += 1;
      } catch {
        // A later lifecycle notification or explicit remount retries again.
      }
    }
    if (this.#brokerState) {
      await this.#ensureSubscription(this.#brokerState.runtime_generation).catch(() => undefined);
      await this.#restorePreviousOwner(previousOwnerPresentationId);
      this.queueDrain();
      this.#scheduleForegroundResumeIfNeeded();
    }
    if (recoveredPresentations === this.#presentations.size) {
      this.#runtimeTransitionPending = false;
      return true;
    }
    return false;
  }

  async #recoverPresentation(
    binding: PresentationBinding,
  ) {
    this.#runtimeTransitionPending = true;
    const previousGeneration = this.#runtimeGeneration;
    const result = await invoke<TerminalPresentationRegistrationResult>(
      "register_terminal_presentation",
      { request: binding.registration },
    );
    if (result.broker_state.runtime_generation !== previousGeneration) {
      this.#subscription = null;
    }
    binding.state = result.presentation;
    this.#setBrokerState(result.broker_state);
    await this.#applySnapshot(binding, result.initial_snapshot);
    await this.#ensureSubscription(result.broker_state.runtime_generation);
    binding.callbacks.onRegistrationRecovered?.(result);
    await this.#restorePreviousOwner(this.#lastOwnerPresentationId);
    this.#runtimeTransitionPending = false;
    return result;
  }

  async #restorePreviousOwner(previousOwnerPresentationId: string | null) {
    const previousOwner = previousOwnerPresentationId === null
      ? null
      : this.#presentations.get(previousOwnerPresentationId);
    const previousOwnerState = previousOwner?.state;
    if (
      previousOwner &&
      previousOwnerState?.visibility === "visible" &&
      previousOwnerState.render_state === "mounted" &&
      previousOwnerState.interaction_capability === "interactive" &&
      this.#brokerState?.owner_presentation_id === null
    ) {
      // A replacement runtime intentionally starts with no owner. Restore the
      // exact presentation that owned the previous generation only after it
      // has re-registered and synchronized; never promote a mirror merely
      // because it happened to register first.
      await this.#activatePresentation(previousOwner.registration.presentation_id, previousOwner)
        .catch(() => undefined);
    }
  }

  async #activatePresentation(
    presentationId: string,
    binding: PresentationBinding,
  ) {
    const state = this.#requiredBrokerState();
    const begin = await invoke<TerminalActivationBeginResult>("begin_terminal_activation", {
      request: {
        session_id: this.sessionId,
        presentation_id: presentationId,
        runtime_generation: state.runtime_generation,
        observed_lease_epoch: state.lease_epoch,
      },
    });
    this.#notifyDecision(begin.decision);
    if (begin.decision.status !== "accepted" || !begin.activation_id || !begin.snapshot) {
      return { begin, ack: null };
    }
    await this.#applySnapshot(binding, begin.snapshot);
    const ack = await invoke<TerminalActivationAckResult>("ack_terminal_activation", {
      request: {
        session_id: this.sessionId,
        presentation_id: presentationId,
        runtime_generation: begin.decision.runtime_generation,
        lease_epoch: begin.decision.lease_epoch,
        activation_id: begin.activation_id,
      },
    });
    if (ack.snapshot) {
      await this.#applySnapshot(binding, ack.snapshot, false, undefined, {
        geometryCommit: begin.snapshot.geometry.cols !== ack.snapshot.geometry.cols ||
          begin.snapshot.geometry.rows !== ack.snapshot.geometry.rows,
        preserveLocalScrollback: true,
      });
    }
    this.#setBrokerState(ack.broker_state);
    this.#notifyDecision(ack.decision);
    this.queueDrain();
    return { begin, ack };
  }

  async #ensureSubscription(runtimeGeneration: number) {
    if (this.#subscription && this.#runtimeGeneration === runtimeGeneration) {
      return this.#subscription;
    }
    if (this.#runtimeGeneration !== runtimeGeneration) {
      this.#repaintSnapshotPending = null;
    }
    this.#runtimeGeneration = runtimeGeneration;
    const subscription = invoke<TerminalEventSubscriptionResult>("subscribe_terminal_events", {
      request: {
        session_id: this.sessionId,
        consumer_id: this.#consumerId,
        client_kind: "desktop",
        runtime_generation: runtimeGeneration,
      },
    });
    this.#subscription = subscription;
    try {
      const result = await subscription;
      if (this.#subscription !== subscription) {
        return result;
      }
      this.#setBrokerState(result.broker_state);
      this.#cursor = result.initial_snapshot.sequence_barrier;
      await this.#applySnapshotToAll(result.initial_snapshot);
      return result;
    } catch (error) {
      if (this.#subscription === subscription) {
        this.#subscription = null;
      }
      throw error;
    }
  }

  async #drain() {
    const state = this.#brokerState;
    if (!state || !this.#canDrainEvents()) {
      return;
    }
    await this.#ensureSubscription(state.runtime_generation);
    if (!this.#canDrainEvents()) {
      return;
    }
    let batches = 0;
    while (this.#canDrainEvents() && batches < MAX_BATCHES_PER_TURN) {
      batches += 1;
      const batch = await invoke<TerminalEventBatch>("read_terminal_events", {
        request: {
          session_id: this.sessionId,
          consumer_id: this.#consumerId,
          runtime_generation: this.#runtimeGeneration,
          after_sequence: this.#cursor,
          max_events: MAX_EVENTS_PER_BATCH,
          max_bytes: MAX_BYTES_PER_BATCH,
        },
      });
      if (!this.#canDrainEvents()) {
        return;
      }
      if (batch.runtime_generation < this.#runtimeGeneration) {
        return;
      }
      if (batch.status === "gap" || batch.status === "generation_changed") {
        if (!batch.recovery_snapshot) {
          throw new Error(`Terminal ${batch.status} response omitted its recovery snapshot`);
        }
        await this.#applySnapshotToAll(batch.recovery_snapshot);
        this.#runtimeGeneration = batch.recovery_snapshot.runtime_generation;
        this.#cursor = batch.recovery_snapshot.sequence_barrier;
        if (batch.status === "generation_changed") {
          this.#subscription = null;
          await this.#ensureSubscription(this.#runtimeGeneration);
        }
        continue;
      }
      if (batch.status === "terminated") {
        return;
      }
      if (batch.events.length > 0) {
        this.#applyBrokerEventState(batch.events);
        const repaintNeeded = await Promise.all(
          Array.from(this.#presentations.values(), (binding) =>
            this.#applyEvents(binding, batch.events),
          ),
        );
        if (repaintNeeded.some(Boolean)) {
          this.#repaintSnapshotPending = {
            runtimeGeneration: this.#runtimeGeneration,
            afterSequence: batch.events[batch.events.length - 1]?.sequence ?? batch.next_sequence,
          };
        }
      }
      const pendingRepaint = this.#repaintSnapshotPending;
      if (pendingRepaint?.runtimeGeneration === this.#runtimeGeneration) {
        const snapshot = await invoke<TerminalSnapshot>("request_terminal_snapshot", {
          request: { session_id: this.sessionId },
        });
        if (snapshot.runtime_generation !== pendingRepaint.runtimeGeneration ||
            snapshot.sequence_barrier < pendingRepaint.afterSequence) {
          throw new Error("Post-geometry terminal snapshot does not cover the applied output");
        }
        await this.#applySnapshotToAll(snapshot, true);
        this.#cursor = Math.max(this.#cursor, snapshot.sequence_barrier);
      }
      if (!this.#canDrainEvents()) {
        return;
      }
      this.#cursor = Math.max(this.#cursor, batch.next_sequence);
      await this.#ackCursor();
      if (this.#cursor >= batch.latest_sequence || batch.events.length === 0) {
        return;
      }
    }
    if (this.#canDrainEvents()) {
      this.#drainQueued = true;
    }
  }

  async #ackCursor() {
    await invoke("ack_terminal_events", {
      request: {
        session_id: this.sessionId,
        consumer_id: this.#consumerId,
        runtime_generation: this.#runtimeGeneration,
        applied_sequence: this.#cursor,
      },
    });
  }

  async #applySnapshotToAll(snapshot: TerminalSnapshot, force = false) {
    const pendingRepaint = this.#repaintSnapshotPending;
    const coversRepaint = pendingRepaint?.runtimeGeneration === snapshot.runtime_generation &&
      snapshot.sequence_barrier >= pendingRepaint.afterSequence;
    await Promise.all(
      Array.from(this.#presentations.values(), (binding) =>
        this.#applySnapshot(binding, snapshot, force || coversRepaint),
      ),
    );
    if (pendingRepaint && this.#repaintSnapshotPending === pendingRepaint &&
        (coversRepaint || snapshot.runtime_generation > pendingRepaint.runtimeGeneration)) {
      this.#repaintSnapshotPending = null;
    }
  }

  async #applySnapshot(
    binding: PresentationBinding,
    snapshot: TerminalSnapshot,
    force = false,
    shouldApply?: () => boolean,
    options?: { geometryCommit?: boolean; preserveLocalScrollback?: boolean },
  ) {
    if (
      !force &&
      (snapshot.runtime_generation < binding.runtimeGeneration ||
        (snapshot.runtime_generation === binding.runtimeGeneration &&
          snapshot.sequence_barrier <= binding.appliedSequence))
    ) {
      return;
    }
    if (shouldApply && !shouldApply()) {
      return;
    }
    await binding.callbacks.applySnapshot(snapshot, options);
    binding.runtimeGeneration = snapshot.runtime_generation;
    binding.appliedSequence = snapshot.sequence_barrier;
  }

  async #applyEvents(
    binding: PresentationBinding,
    events: readonly TerminalBrokerEvent[],
  ) {
    const pending = events.filter(
      (event) =>
        event.runtime_generation === binding.runtimeGeneration &&
        event.sequence > binding.appliedSequence,
    );
    if (pending.length === 0) {
      return false;
    }
    const needsRepaintSnapshot = await binding.callbacks.applyEvents(pending);
    binding.appliedSequence = pending[pending.length - 1]?.sequence ?? binding.appliedSequence;
    return Boolean(needsRepaintSnapshot);
  }

  #applyBrokerEventState(events: readonly TerminalBrokerEvent[]) {
    if (!this.#brokerState) {
      return;
    }
    let next = this.#brokerState;
    for (const event of events) {
      if (event.runtime_generation !== next.runtime_generation) {
        continue;
      }
      if (event.type === "geometry") {
        next = { ...next, geometry: event.geometry, stream_sequence: event.sequence };
      } else if (event.type === "ownership") {
        next = {
          ...next,
          lease_epoch: event.lease_epoch,
          owner_presentation_id: event.owner_presentation_id,
          pending_activation: event.activation_id === null ? null : next.pending_activation,
          stream_sequence: event.sequence,
        };
      } else if (event.type === "lifecycle") {
        const runtimeState = event.lifecycle === "runtime_paused"
          ? "paused"
          : event.lifecycle === "runtime_terminated"
            ? "terminated"
            : "live";
        next = { ...next, runtime_state: runtimeState, stream_sequence: event.sequence };
      } else {
        next = { ...next, stream_sequence: event.sequence };
      }
    }
    if (next !== this.#brokerState) {
      this.#setBrokerState(next);
    }
  }

  #setBrokerState(state: TerminalBrokerState) {
    if (state.runtime_generation < this.#runtimeGeneration) {
      return;
    }
    if (state.runtime_generation > this.#runtimeGeneration) {
      this.#repaintSnapshotPending = null;
    }
    this.#brokerState = state;
    this.#runtimeGeneration = state.runtime_generation;
    if (state.owner_presentation_id && this.#presentations.has(state.owner_presentation_id)) {
      this.#lastOwnerPresentationId = state.owner_presentation_id;
    }
    for (const binding of this.#presentations.values()) {
      binding.callbacks.onBrokerState?.(state);
    }
  }

  #notifyDecision(decision: TerminalLeaseDecision) {
    if (this.#brokerState && decision.runtime_generation >= this.#runtimeGeneration) {
      if (decision.runtime_generation > this.#runtimeGeneration) {
        this.#repaintSnapshotPending = null;
      }
      this.#brokerState = {
        ...this.#brokerState,
        runtime_generation: decision.runtime_generation,
        lease_epoch: decision.lease_epoch,
        owner_presentation_id: decision.owner_presentation_id,
      };
      this.#runtimeGeneration = decision.runtime_generation;
      if (
        decision.owner_presentation_id &&
        this.#presentations.has(decision.owner_presentation_id)
      ) {
        this.#lastOwnerPresentationId = decision.owner_presentation_id;
      }
    }
    for (const binding of this.#presentations.values()) {
      binding.callbacks.onLeaseDecision?.(decision);
    }
  }

  #requiredPresentation(presentationId: string) {
    const binding = this.#presentations.get(presentationId);
    if (!binding) {
      throw new Error(`Terminal presentation not registered: ${presentationId}`);
    }
    return binding;
  }

  #assertPresentationAcceptsInput(presentationId: string) {
    const binding = this.#presentations.get(presentationId);
    const closingOwnerToken = this.#closingPresentations.get(presentationId);
    if (
      binding &&
      this.#closingPresentations.has(presentationId) &&
      (closingOwnerToken === null || closingOwnerToken === binding.ownerToken)
    ) {
      throw new Error(`Terminal presentation is closing: ${presentationId}`);
    }
    if (this.#destroyed || !binding) {
      throw new Error(`Terminal presentation not registered: ${presentationId}`);
    }
  }

  #canDrainEvents() {
    return (
      !this.#destroyed &&
      terminalApplicationVisible &&
      this.#applicationVisible &&
      !this.#foregroundSnapshotRequired
    );
  }

  #needsForegroundResume() {
    return (
      !this.#destroyed &&
      terminalApplicationVisible &&
      this.#applicationVisible &&
      this.#foregroundSnapshotRequired &&
      this.foregroundResumePriority > 0
    );
  }

  #foregroundResyncIsCurrent(visibilityEpoch: number) {
    return this.#needsForegroundResume() && this.#applicationVisibilityEpoch === visibilityEpoch;
  }

  #scheduleForegroundResumeIfNeeded() {
    if (this.#needsForegroundResume()) {
      enqueueTerminalForegroundResume(this);
    }
  }

  #currentLocalOwnerPresentationId() {
    const ownerPresentationId = this.#brokerState?.owner_presentation_id ?? null;
    return ownerPresentationId !== null && this.#presentations.has(ownerPresentationId)
      ? ownerPresentationId
      : null;
  }

  #requiredBrokerState() {
    if (!this.#brokerState) {
      throw new Error(`Terminal runtime is not available: ${this.sessionId}`);
    }
    return this.#brokerState;
  }

  #serialize<T>(operation: () => Promise<T>) {
    const result = this.#operation.then(operation, operation);
    this.#operation = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  #serializeInput<T>(operation: () => Promise<T>) {
    const result = this.#inputOperation.then(operation, operation);
    this.#inputOperation = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }
}

const terminalSessionClients = new Map<string, TerminalSessionClient>();
let terminalForegroundResumeEpoch = 0;
let terminalForegroundResumeQueue = Promise.resolve();
const queuedTerminalForegroundResumes = new Map<TerminalSessionClient, number>();
const requeueAfterForegroundEpochChange = new Set<TerminalSessionClient>();

function yieldTerminalForegroundResume(priority: number) {
  if (priority > 1) {
    return Promise.resolve();
  }
  return new Promise<void>((resolve) => {
    const idleWindow = window as Window & {
      requestIdleCallback?: (callback: () => void, options?: { timeout: number }) => number;
    };
    if (idleWindow.requestIdleCallback) {
      idleWindow.requestIdleCallback(resolve, { timeout: FOREGROUND_RESUME_IDLE_TIMEOUT_MS });
    } else {
      window.setTimeout(resolve, FOREGROUND_RESUME_YIELD_MS);
    }
  });
}

function enqueueTerminalForegroundResume(client: TerminalSessionClient) {
  const resumeEpoch = terminalForegroundResumeEpoch;
  if (
    !terminalApplicationVisible ||
    client.foregroundResumePriority === 0 ||
    (queuedTerminalForegroundResumes.has(client) &&
      queuedTerminalForegroundResumes.get(client) === resumeEpoch)
  ) {
    return terminalForegroundResumeQueue;
  }
  if (queuedTerminalForegroundResumes.has(client)) {
    // A visibility transition invalidated an older queue item. That item must
    // finish before this client can be enqueued again, but the new epoch must
    // not be lost while the old item is still in flight.
    requeueAfterForegroundEpochChange.add(client);
    return terminalForegroundResumeQueue;
  }
  requeueAfterForegroundEpochChange.delete(client);
  queuedTerminalForegroundResumes.set(client, resumeEpoch);
  const queuedAt = terminalTimingNow();
  const priority = client.foregroundResumePriority;
  terminalForegroundResumeQueue = terminalForegroundResumeQueue
    .catch(() => undefined)
    .then(async () => {
      try {
        if (
          priority === 1 &&
          terminalApplicationVisible &&
          resumeEpoch === terminalForegroundResumeEpoch
        ) {
          await yieldTerminalForegroundResume(priority);
        }
        const resumeStartedAt = terminalTimingNow();
        if (terminalApplicationVisible && resumeEpoch === terminalForegroundResumeEpoch) {
          const timing = await client.resumeAfterApplicationForeground();
          if (timing) {
            recordForegroundResumeTiming(
              client.sessionId,
              resumeStartedAt - queuedAt,
              priority,
              client.presentationCount,
              timing,
            );
          }
        }
      } catch (error) {
        if (terminalApplicationVisible && resumeEpoch === terminalForegroundResumeEpoch) {
          console.warn("Terminal foreground resynchronization failed; keeping the client paused.", error);
        }
      } finally {
        queuedTerminalForegroundResumes.delete(client);
        const shouldRequeue =
          requeueAfterForegroundEpochChange.has(client) ||
          resumeEpoch !== terminalForegroundResumeEpoch;
        if (
          shouldRequeue &&
          terminalApplicationVisible &&
          client.foregroundResumeRequired
        ) {
          requeueAfterForegroundEpochChange.delete(client);
          queueMicrotask(() => {
            enqueueTerminalForegroundResume(client);
          });
        }
      }
    });
  return terminalForegroundResumeQueue;
}

/**
 * Coordinates true desktop application visibility across every local terminal
 * broker client. The interactive owner resumes first; other visible
 * presentations wait for an idle callback so foregrounding cannot fan out
 * snapshot parsing and renderer writes in the same UI turn.
 */
export function setTerminalApplicationVisibility(visible: boolean) {
  const changed = terminalApplicationVisible !== visible;
  terminalApplicationVisible = visible;
  if (changed) {
    terminalForegroundResumeEpoch += 1;
  }
  const clients = Array.from(terminalSessionClients.values());
  for (const client of clients) {
    client.setApplicationVisibility(visible);
  }
  if (!visible) {
    return Promise.resolve();
  }
  for (const client of clients.sort(
    (left, right) => right.foregroundResumePriority - left.foregroundResumePriority,
  )) {
    enqueueTerminalForegroundResume(client);
  }
  return terminalForegroundResumeQueue;
}

export function terminalSessionClientFor(sessionId: string) {
  const existing = terminalSessionClients.get(sessionId);
  if (existing) {
    return existing;
  }
  const client = new TerminalSessionClient(sessionId);
  terminalSessionClients.set(sessionId, client);
  return client;
}

/** @internal Test support, no production caller: resets module state between tests. */
export async function resetTerminalSessionClientsForTesting() {
  const clients = Array.from(terminalSessionClients.values());
  terminalSessionClients.clear();
  terminalApplicationVisible = true;
  terminalForegroundResumeEpoch += 1;
  terminalForegroundResumeQueue = Promise.resolve();
  queuedTerminalForegroundResumes.clear();
  requeueAfterForegroundEpochChange.clear();
  await Promise.all(clients.map((client) => client.destroy()));
}

/** @internal Test support, no production caller: test seam exposing internals to terminalSessionClient tests. */
export const __terminalSessionClientTesting = {
  MAX_BATCHES_PER_TURN,
  MAX_BYTES_PER_BATCH,
  MAX_EVENTS_PER_BATCH,
  consumerId,
  clientCount: () => terminalSessionClients.size,
  terminalApplicationVisible: () => terminalApplicationVisible,
};

import { Component, useRef, type ReactNode, type RefObject } from "react";
import { captureChatScrollAnchor, ChatBodyScroll, findChatScrollTarget, restoreChatScrollAnchor, type ChatScrollAnchor, type ChatScrollSnapshot as Snapshot } from "./chatScrollAnchor";
import type { ChatTranscriptRowModel } from "./chatTurns";

type SavedPosition = { anchor: ChatScrollAnchor; browsingOlder: boolean };

/** Owned by the card/tab host so hiding Chat never requires keeping its reader mounted. */
export function useChatScrollPositions() {
  return useRef(new Map<string, SavedPosition>());
}

type Props = {
  scrollRef: RefObject<HTMLElement | null>;
  rows: ChatTranscriptRowModel[];
  scope: string;
  source?: string;
  positions?: ReturnType<typeof useChatScrollPositions>;
  positionKey?: string;
  bridgeGeneration?: string | null;
  layout?: string;
  jump?: RefObject<boolean>;
  browsingOlder?: boolean;
  history?: { before?: string | null; busy: boolean; failed: boolean; load: () => Promise<void> };
  prepend?: RefObject<ChatScrollAnchor | null>;
  settled?: ChatScrollAnchor | null;
  onScroll?: () => void;
  children: ReactNode;
};

const end = (node: HTMLElement) => Math.max(0, node.scrollHeight - node.clientHeight);
const atEnd = (node: HTMLElement) => end(node) - node.scrollTop <= 1;

/** Sample intent before React changes the DOM. A single animation follows the
 * current extent, including body-only commits and late markdown reflows. */
export class ChatScrollBoundary extends Component<Props, object, Snapshot> {
  private observer?: ResizeObserver;
  private list: Element | null = null;
  private frame: number | null = null;
  private lastTime = 0;
  private velocity = 0;
  private tailTop: number | null = null;
  private height = 0;
  private width = 0;
  private initial = true;
  private restoring?: SavedPosition;
  private previewTop = 0;
  private readonly requested = new Set<string>();
  private pendingRead?: { request: ChatScrollAnchor; anchor: ChatScrollAnchor };

  private canFollow() {
    return !this.props.browsingOlder && !this.props.prepend?.current;
  }

  // The browser may clamp our last write when work collapses. Any other
  // movement belongs to the reader, even if its scroll event is still queued.
  private ownsTop(node: HTMLElement) {
    return this.tailTop !== null && Math.abs(node.scrollTop - Math.min(this.tailTop, end(node))) <= 1;
  }

  private record(node: HTMLElement, following: boolean) {
    this.tailTop = following ? node.scrollTop : null;
    node.style.overflowAnchor = following ? "none" : "";
    if (!following) this.stop();
  }

  private stop() {
    if (this.frame !== null) cancelAnimationFrame(this.frame);
    this.frame = null;
  }

  private readonly advance = (now: number) => {
    this.frame = null;
    const node = this.props.scrollRef.current;
    if (!node || !this.canFollow() || !this.ownsTop(node)) {
      if (node) this.record(node, this.canFollow() && atEnd(node));
      return;
    }
    if (!node.clientHeight || document.hidden) return;
    // Critically damped motion. Keep velocity across retargets, and cap the
    // elapsed time so a slow frame cannot jump across the entire reply.
    const dt = Math.max(1, Math.min(32, now - this.lastTime));
    this.lastTime = now;
    const gap = end(node) - node.scrollTop;
    if (gap <= 1 || window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      node.scrollTop = node.scrollHeight;
    } else {
      const rate = 0.024;
      const decay = Math.exp(-rate * dt);
      const change = (rate * gap - this.velocity) * dt;
      this.velocity = (this.velocity + rate * change) * decay;
      node.scrollTop += Math.ceil(gap - (gap + change) * decay);
    }
    if (gap > 1 && !atEnd(node)) this.frame = requestAnimationFrame(this.advance);
    else if (gap > 1) node.scrollTop = node.scrollHeight;
    this.record(node, true);
  };

  private follow(node: HTMLElement, immediate = false) {
    this.record(node, true);
    if (immediate || !window.matchMedia?.("(prefers-reduced-motion: no-preference)").matches) {
      this.stop();
      node.scrollTop = node.scrollHeight;
      this.record(node, true);
    } else if (this.frame === null && !atEnd(node) && node.clientHeight && !document.hidden) {
      this.velocity = 0;
      this.lastTime = performance.now();
      this.frame = requestAnimationFrame(this.advance);
    }
  }

  private readonly handleScroll = () => {
    const node = this.props.scrollRef.current;
    if (!node) return;
    // Only a write that actually moved the viewport can mask a scroll to Older.
    if (this.tailTop && this.canFollow() && this.ownsTop(node)) return;
    if (this.restoring) {
      if (Math.abs(node.scrollTop - Math.min(this.previewTop, end(node))) <= 1) return;
      this.cancelRestore();
    }
    const request = this.props.prepend?.current;
    if (request && request !== this.props.settled) {
      // A slow Older request must not undo scrolling since it was started.
      this.pendingRead = { request, anchor: captureChatScrollAnchor(node) };
    }
    this.record(node, this.canFollow() && atEnd(node));
    this.props.onScroll?.();
  };

  private readonly handleExpansion = (event: MouseEvent) => {
    const node = this.props.scrollRef.current;
    // Explicitly opened details should expand below the reader's position.
    if (node && event.target instanceof Element
      && event.target.closest('button[aria-expanded="false"], details:not([open]) > summary, [data-chat-expand]')) {
      this.cancelRestore();
      this.record(node, false);
    }
  };

  private readonly interrupt = () => {
    this.cancelRestore();
    const node = this.props.scrollRef.current;
    if (node && this.frame !== null) this.record(node, false);
  };

  private readonly resize = () => {
    const node = this.props.scrollRef.current;
    if (!node || !node.clientHeight || document.hidden || this.restoring) return;
    const viewportChanged = node.clientHeight !== this.height || node.clientWidth !== this.width;
    if (this.canFollow() && this.ownsTop(node)) this.follow(node, viewportChanged && this.frame === null);
    else this.record(node, this.canFollow() && atEnd(node));
    this.width = node.clientWidth;
    this.height = node.clientHeight;
  };

  private readonly bodyScroll = {
    snapshot: (manual = false): Snapshot => {
      const node = this.props.scrollRef.current;
      if (!node || this.props.prepend?.current) return null;
      // Siblings can finish in one commit. None of their preview-era
      // snapshots may overwrite the position consumed by the first callback.
      if (this.restoring) return "resume";
      // Another layout change can land before the resize observer fires.
      // A manual expansion should open at the preview, even on the last row.
      return !manual && this.canFollow() && (atEnd(node) || this.ownsTop(node))
        ? "tail" : captureChatScrollAnchor(node);
    },
    restore: (snapshot: Snapshot) => {
      const node = this.props.scrollRef.current;
      if (!node || !snapshot || this.props.prepend?.current) return;
      if (snapshot === "resume") {
        this.resume(node);
        return;
      }
      if (snapshot === "tail") {
        if (this.canFollow()) this.follow(node);
      } else {
        restoreChatScrollAnchor(node, snapshot, "position");
        this.record(node, this.canFollow() && atEnd(node));
      }
    },
  };

  getSnapshotBeforeUpdate(previous: Props): Snapshot {
    if (!previous.rows.length || (previous.rows === this.props.rows && previous.layout === this.props.layout)) return null;
    const node = this.props.scrollRef.current;
    if (this.restoring) return "resume";
    if (node && previous.bridgeGeneration !== this.props.bridgeGeneration) return captureChatScrollAnchor(node);
    return this.bodyScroll.snapshot();
  }

  componentDidMount() {
    const node = this.props.scrollRef.current;
    if (!node) return;
    node.addEventListener("scroll", this.handleScroll);
    node.addEventListener("click", this.handleExpansion);
    node.addEventListener("wheel", this.interrupt, { passive: true });
    node.addEventListener("touchstart", this.interrupt, { passive: true });
    document.addEventListener("visibilitychange", this.resize);
    if (typeof ResizeObserver !== "undefined") {
      this.observer = new ResizeObserver(this.resize);
      this.observer.observe(node);
    }
    this.commit(null);
  }

  componentWillUnmount() {
    this.stop();
    this.observer?.disconnect();
    this.list = null;
    document.removeEventListener("visibilitychange", this.resize);
    const { scrollRef, positions, scope } = this.props;
    const node = scrollRef.current;
    if (!node) return;
    node.removeEventListener("scroll", this.handleScroll);
    node.removeEventListener("click", this.handleExpansion);
    node.removeEventListener("wheel", this.interrupt);
    node.removeEventListener("touchstart", this.interrupt);
    if (positions && !this.initial && !this.restoring && !this.ownsTop(node)) {
      const saved = positions.current;
      if (saved.size >= 64) saved.delete(saved.keys().next().value!);
      saved.set(this.props.positionKey ?? scope, { anchor: captureChatScrollAnchor(node), browsingOlder: Boolean(this.props.browsingOlder) });
    }
  }

  componentDidUpdate(previous: Props, _state: object, snapshot: Snapshot) {
    if (!this.initial && (previous.scope !== this.props.scope || previous.positionKey !== this.props.positionKey)) {
      previous.positions?.current.delete(previous.positionKey ?? previous.scope);
      this.cancelRestore();
    }
    if (previous.scope !== this.props.scope && previous.source !== this.props.source) {
      if (this.props.prepend) this.props.prepend.current = null;
      this.initial = true;
    }
    this.commit(snapshot);
  }

  private cancelRestore() {
    if (!this.restoring) return;
    this.props.positions?.current.delete(this.props.positionKey ?? this.props.scope);
    this.restoring = undefined;
    this.previewTop = 0;
    const node = this.props.scrollRef.current;
    if (node && this.tailTop === null) node.style.overflowAnchor = "";
    this.requested.clear();
  }

  /** Remounting Desktop starts at Recent. Re-admit previously requested history
   * through the normal scope-checked pager, stopping at the first matching row.
   * Never retain message payloads or walk more than eight pages on activation. */
  private resume(node: HTMLElement) {
    const saved = this.restoring;
    if (!saved) return false;
    const { history } = this.props;
    node.style.overflowAnchor = "none";
    const target = findChatScrollTarget(node, saved.anchor);
    if (target) {
      // Put the preview in view for Remote's intersection observer. A deep
      // offset only makes sense once the full body has replaced the preview.
      if (target.querySelector("[data-chat-body-pending]")) {
        node.scrollTop += target.getBoundingClientRect().top - node.getBoundingClientRect().top
          - Math.max(0, saved.anchor.offset);
        this.previewTop = node.scrollTop;
        return true;
      }
      this.cancelRestore();
      this.bodyScroll.restore(saved.anchor);
      return true;
    }
    if (history?.busy || history?.failed) return true;
    if (!saved.browsingOlder || !history?.before || this.requested.size >= 8) {
      this.cancelRestore();
      return false;
    }
    if (!this.requested.has(history.before)) {
      this.requested.add(history.before);
      void history.load();
    }
    return true;
  }

  private commit(snapshot: Snapshot) {
    const { scrollRef, rows, jump, prepend, settled, scope, positions } = this.props;
    const node = scrollRef.current;
    if (!node) return;
    const list = node.querySelector(".chat-transcript-list");
    if (list !== this.list) {
      if (this.list) this.observer?.unobserve(this.list);
      this.list = list;
      if (list) this.observer?.observe(list);
    }
    if (!rows.length) {
      this.record(node, false);
      return;
    }
    if (prepend?.current) {
      this.record(node, false);
      if (prepend.current === settled) {
        restoreChatScrollAnchor(node, this.pendingRead?.request === prepend.current ? this.pendingRead.anchor : prepend.current);
        this.pendingRead = undefined;
        prepend.current = null;
      }
      return;
    }
    this.pendingRead = undefined;
    const opening = this.initial;
    if (opening) {
      this.initial = false;
      this.requested.clear();
      this.restoring = positions?.current.get(this.props.positionKey ?? scope);
      if (jump) jump.current = false;
    }
    if (jump?.current) this.cancelRestore();
    if (this.resume(node)) return;
    if (opening || jump?.current) {
      if (jump) jump.current = false;
      this.follow(node, true);
    } else this.bodyScroll.restore(snapshot);
  }

  render() {
    return <ChatBodyScroll.Provider value={this.bodyScroll}>{this.props.children}</ChatBodyScroll.Provider>;
  }
}

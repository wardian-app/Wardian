import { Bot, ChevronRight, FileText, Globe, Pencil, Search, Terminal, Wrench, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { ChatActionAnchorProps } from "../grid/chatCopy";

const icons = { read: FileText, edit: Pencil, command: Terminal, search: Search, web: Globe, agent: Bot, tool: Wrench };
export type WorkKind = keyof typeof icons;

/** Resolve presentation-only kinds without changing the archive's tool categories. */
export function workKind(category: string, toolName = ""): WorkKind {
  const tool = toolName.toLowerCase();
  if (/web[_-]?(search|fetch)|browser/.test(tool)) return "web";
  if (/grep|glob|search|find_files/.test(tool)) return "search";
  if (/agent|^task$/.test(tool)) return "agent";
  switch (category) {
    case "read": case "edit": case "command": case "web": case "agent": case "search": return category;
    case "shell": return "command";
    case "browser": return "web";
    default: return "tool";
  }
}

function elapsedLabel(ms: number) {
  const seconds = Math.floor(ms / 1000);
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

interface WorkHeaderProps {
  label: string;
  running: boolean;
  startedAt?: string | null;
  durationMs?: number | null;
  action?: string | null;
  failed: number;
  kind?: WorkKind;
  open: boolean;
  canExpand?: boolean;
  onToggle: () => void;
  controls: string;
  anchorKeys: string[];
}

export function WorkHeader({ label, running, startedAt, durationMs, action, failed, kind = "tool",
  open, canExpand = true, onToggle, controls, anchorKeys }: WorkHeaderProps) {
  const start = startedAt ? Date.parse(startedAt) : NaN;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!running || !Number.isFinite(start)) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [running, start]);
  const duration = running && Number.isFinite(start) ? Math.max(0, now - start) : durationMs;
  const summary = duration != null && Number.isFinite(duration) && duration >= 0 ? `${label} for ${elapsedLabel(duration)}` : label;
  const failureLabel = !running && failed > 0 ? `${failed} failed ${failed === 1 ? "step" : "steps"}` : "";
  const Icon = icons[kind];
  const content = <>
    <Icon aria-hidden="true" className={`size-3.5 shrink-0 ${running ? "motion-safe:animate-pulse" : ""}`} />
    <span className="shrink-0">{summary}</span>
    {running && action ? <span className="truncate" title={action}>{action}</span> : null}
    {failureLabel ? <span className="inline-flex shrink-0 items-center text-xs text-[var(--color-wardian-error)]">
      <X aria-hidden="true" className="size-3" /><span aria-hidden="true">{failed}</span><span className="sr-only">{failureLabel}</span>
    </span> : null}
  </>;
  const className = "flex min-h-7 w-full min-w-0 items-center gap-2 px-1 text-left text-sm text-muted";
  return canExpand
    ? <button type="button" className={`${className} hover:text-primary`} data-chat-anchor-keys={JSON.stringify(anchorKeys)}
        aria-label={[summary, running && action, failureLabel].filter(Boolean).join(" ")}
        aria-expanded={open} aria-controls={controls} onClick={onToggle}>{content}</button>
    : <div className={className} data-chat-anchor-keys={JSON.stringify(anchorKeys)}>{content}</div>;
}

export function WorkStepLine({ anchor, kind, label, failed, open = false, controls, onToggle }: {
  anchor?: ChatActionAnchorProps; kind: WorkKind; label: string; failed: boolean; open?: boolean; controls?: string; onToggle?: () => void;
}) {
  const Icon = icons[kind];
  const content = <>
    <Icon className="size-3.5 shrink-0" aria-hidden="true" />
    <span className="min-w-0 truncate" title={label}>{label}</span>
    {failed ? <span className="text-[var(--color-wardian-error)]"><X className="size-3" aria-hidden="true" /><span className="sr-only">Failed</span></span> : null}
    {onToggle ? <ChevronRight className={`ml-auto size-3.5 shrink-0 ${open ? "rotate-90" : ""}`} aria-hidden="true" /> : null}
  </>;
  const className = "flex min-h-6 w-full min-w-0 items-center gap-2 text-left text-sm text-muted";
  return onToggle
    ? <button {...anchor} type="button" tabIndex={0} className={`${className} hover:text-primary`} aria-label={`Output for ${label}${failed ? " (failed)" : ""}`}
        aria-expanded={open} aria-controls={controls} onClick={onToggle}>{content}</button>
    : <div {...anchor} tabIndex={anchor?.["data-chat-action-anchor"] ? 0 : undefined} className={className}>{content}</div>;
}

/** Follow appended or resized work only while the reader is at the end. */
export function useWorkListFollow(open = true, startAtEnd = false) {
  const viewport = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const following = useRef(false);
  const lastTop = useRef(0);
  const [paused, setPaused] = useState(false);
  const jumpToEnd = () => {
    following.current = true;
    if (viewport.current) {
      viewport.current.scrollTop = viewport.current.scrollHeight;
      lastTop.current = viewport.current.scrollTop;
    }
    setPaused(false);
  };
  const onScroll = () => {
    const node = viewport.current;
    if (node) {
      // Content can grow before a previously queued scroll event arrives.
      // Only an actual move up releases the tail in that interval.
      if (node.scrollHeight - node.scrollTop - node.clientHeight <= 2) following.current = true;
      else if (node.scrollTop < lastTop.current) following.current = false;
      lastTop.current = node.scrollTop;
      if (startAtEnd) setPaused(!following.current);
    }
  };
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!open || !node || !content.current) return;
    if (startAtEnd) jumpToEnd();
    else {
      following.current = node.scrollHeight - node.scrollTop - node.clientHeight <= 2;
      lastTop.current = node.scrollTop;
    }
    const observer = new ResizeObserver(() => {
      if (node.scrollTop < lastTop.current && node.scrollHeight - node.scrollTop - node.clientHeight > 2) {
        following.current = false;
        if (startAtEnd) setPaused(true);
      }
      if (following.current) {
        node.scrollTop = node.scrollHeight;
        lastTop.current = node.scrollTop;
      }
    });
    observer.observe(content.current);
    observer.observe(node);
    return () => observer.disconnect();
  }, [open, startAtEnd]);
  return { viewport, content, onScroll, paused, jumpToEnd };
}

/** Retained output opens at its tail without scrolling the enclosing list or transcript. */
export function WorkOutputViewport({ children, open = true }: { children: ReactNode; open?: boolean }) {
  const follow = useWorkListFollow(open, true);
  return <>
    <div className="chat-work-output max-h-[min(20rem,40dvh)] overflow-auto overscroll-contain font-mono text-xs" ref={follow.viewport} onScroll={follow.onScroll}>
      <div ref={follow.content}>{children}</div>
    </div>
    {follow.paused ? <button type="button" className="min-h-6 text-xs underline" onClick={follow.jumpToEnd}>Jump to latest output</button> : null}
  </>;
}

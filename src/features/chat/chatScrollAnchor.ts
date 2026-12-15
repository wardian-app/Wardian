import { createContext } from "react";

export type ChatScrollSnapshot = ChatScrollAnchor | "tail" | "resume" | null;

export const ChatBodyScroll = createContext<{
  snapshot: (manual?: boolean) => ChatScrollSnapshot;
  restore: (snapshot: ChatScrollSnapshot) => void;
} | null>(null);

export interface ChatScrollAnchor {
  height: number;
  top: number;
  key: string | null;
  offset: number;
  eventKeys?: string[];
}

function eventKeys(element: HTMLElement): string[] {
  if (element.dataset.chatAnchorKey) return [element.dataset.chatAnchorKey];
  try { return JSON.parse(element.dataset.chatAnchorKeys ?? "[]") as string[]; } catch { return []; }
}

const eventAnchors = (scroll: HTMLElement) => Array.from(scroll.querySelectorAll<HTMLElement>("[data-chat-anchor-key], [data-chat-anchor-keys]"));

/** Treat small layout shifts near the end of the transcript as following its tail. */
export function isNearTranscriptBottom(scroll: HTMLElement): boolean {
  return scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight <= 48;
}

/** Keep a visible row fixed when prepend and opposite-end eviction cancel in height. */
export function captureChatScrollAnchor(scroll: HTMLElement): ChatScrollAnchor {
  const { top: viewportTop, bottom: viewportBottom } = scroll.getBoundingClientRect();
  const visible = (element: HTMLElement) => {
    const rect = element.getBoundingClientRect();
    return (rect.height ?? rect.bottom - rect.top) > 0 && rect.bottom > viewportTop
      && (viewportBottom <= viewportTop || rect.top < viewportBottom);
  };
  const root = Array.from(scroll.querySelectorAll<HTMLElement>("[data-chat-row-key]")).find(visible);
  const event = (root ? eventAnchors(root) : eventAnchors(scroll)).find(visible);
  const row = event ?? root;
  return { height: scroll.scrollHeight, top: scroll.scrollTop,
    key: row?.dataset.chatRowKey ?? row?.closest<HTMLElement>("[data-chat-row-key]")?.dataset.chatRowKey ?? null,
    eventKeys: event ? eventKeys(event) : row?.dataset.chatRowKey ? [row.dataset.chatRowKey] : [],
    offset: row ? row.getBoundingClientRect().top - viewportTop : 0 };
}

/** Prefer the exact message when a turn contains several independently loaded bodies. */
export function findChatScrollTarget(scroll: HTMLElement, anchor: ChatScrollAnchor) {
  const event = anchor.eventKeys?.length ? eventAnchors(scroll).find((element) =>
    element.getBoundingClientRect().height > 0 && eventKeys(element).some((key) => anchor.eventKeys!.includes(key))) : undefined;
  return event ?? (anchor.key ? Array.from(scroll.querySelectorAll<HTMLElement>("[data-chat-row-key]"))
    .find((element) => element.dataset.chatRowKey === anchor.key) : undefined);
}

/** Restore by stable display key, falling back to height for an unavailable anchor. */
export function restoreChatScrollAnchor(scroll: HTMLElement, anchor: ChatScrollAnchor, fallback: "prepend" | "position" = "prepend"): void {
  const row = findChatScrollTarget(scroll, anchor);
  if (row) scroll.scrollTop += row.getBoundingClientRect().top - scroll.getBoundingClientRect().top - anchor.offset;
  else scroll.scrollTop = fallback === "position" ? anchor.top : scroll.scrollHeight - anchor.height + anchor.top;
}

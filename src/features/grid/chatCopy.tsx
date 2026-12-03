import { Check, Copy } from "lucide-react";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type HTMLAttributes, type KeyboardEvent, type ReactNode, type RefCallback } from "react";
import { createPortal } from "react-dom";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { useContextMenuSurface } from "../../components/useContextMenuSurface";

type CopyState = "idle" | "copied" | "preview-copied" | "error";

/** A synchronous value factory runs once per Copy gesture, never while rendering actions. */
type ChatCopyValue = string | (() => string);

export interface ChatCopyAction {
  label: string;
  value: ChatCopyValue;
  /** The value contains only the part of a message shown so far. */
  preview?: boolean;
  /** A disabled item keeps its menu focus and explains why it cannot copy. */
  disabledReason?: string;
}

async function writeClipboardText(value: string) {
  try {
    await writeText(value);
    return;
  } catch (nativeError) {
    const browserWriteText = typeof navigator === "undefined" ? undefined : navigator.clipboard?.writeText;
    if (!browserWriteText) throw nativeError;
    await browserWriteText.call(navigator.clipboard, value);
  }
}

function useCopyValue(value: ChatCopyValue, preview = false) {
  const [state, setState] = useState<CopyState>("idle");
  const resetTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const scheduleReset = (delay: number) => {
    if (resetTimer.current !== null) clearTimeout(resetTimer.current);
    resetTimer.current = setTimeout(() => {
      resetTimer.current = null;
      setState("idle");
    }, delay);
  };

  useEffect(
    () => () => {
      if (resetTimer.current !== null) clearTimeout(resetTimer.current);
    },
    [],
  );

  const copy = async () => {
    try {
      const text = typeof value === "function" ? value() : value;
      if (!text) return;
      await writeClipboardText(text);
      setState(preview ? "preview-copied" : "copied");
      scheduleReset(1400);
    } catch {
      setState("error");
      scheduleReset(2200);
    }
  };

  return { copy, state };
}

function copyStateLabel(label: string, state: CopyState) {
  if (state === "preview-copied") return "Preview copied";
  return state === "copied" ? `${label} copied` : state === "error" ? `${label} failed` : label;
}

export function CopyIconButton({ label, value }: { label: string; value: ChatCopyValue }) {
  const { copy, state } = useCopyValue(value);

  return (
    <button
      type="button"
      aria-label={copyStateLabel(label, state)}
      title={state === "copied" ? "Copied" : state === "error" ? "Copy failed" : label}
      className={`chat-copy-icon inline-flex h-6 w-6 items-center justify-center rounded text-muted-neutral transition-colors ${
        state === "copied"
          ? "bg-[color-mix(in_srgb,var(--color-wardian-success),transparent_86%)] text-[var(--color-wardian-success)]"
          : state === "error"
            ? "bg-[color-mix(in_srgb,var(--color-wardian-error),transparent_88%)] text-[var(--color-wardian-error)]"
            : "hover:bg-[var(--color-wardian-card-bg-muted)] hover:text-primary"
      }`}
      onClick={() => void copy()}
    >
      {state === "copied" ? <Check className="h-3.5 w-3.5" aria-hidden="true" /> : <Copy className="h-3.5 w-3.5" aria-hidden="true" />}
    </button>
  );
}

function CopyMenuItem({ action }: { action: ChatCopyAction }) {
  const { copy, state: feedback } = useCopyValue(action.value, action.preview);
  const reasonId = useId();
  const disabled = Boolean(action.disabledReason);
  const state = disabled ? "idle" : feedback;
  const label = action.preview ? "Copy preview" : action.label;
  const copied = state === "copied" || state === "preview-copied";

  return (
    <button
      type="button"
      role="menuitem"
      tabIndex={-1}
      className={`flex min-h-11 w-full items-center gap-2 rounded px-2.5 py-2 text-left text-xs font-medium ${
        disabled ? "cursor-default text-muted-neutral" : "text-primary hover:bg-[var(--color-wardian-card-bg-muted)]"
      }`}
      aria-label={copyStateLabel(label, state)}
      aria-disabled={disabled || undefined}
      aria-describedby={disabled ? reasonId : undefined}
      onClick={() => { if (!disabled) void copy(); }}
    >
      {copied ? <Check className="h-3.5 w-3.5 text-[var(--color-wardian-success)]" aria-hidden="true" /> : <Copy className="h-3.5 w-3.5 text-muted-neutral" aria-hidden="true" />}
      <span>
        <span aria-live="polite">{state === "preview-copied" ? "Preview copied" : copied ? "Copied" : state === "error" ? "Copy failed" : label}</span>
        {disabled ? <span id={reasonId} className="block">{action.disabledReason}</span> : null}
      </span>
    </button>
  );
}

const HOLD_MS = 500;
const MOVE_PX = 8;
const INTERACTIVE = "a, button, input, select, textarea, summary, [contenteditable=true], [role=button]";

export type ChatActionAnchorProps = HTMLAttributes<HTMLElement> & { ref?: RefCallback<HTMLElement>; "data-chat-action-anchor"?: string };
type Press = { id: number; x: number; y: number; timer: ReturnType<typeof setTimeout> };

function isActionTarget(anchor: HTMLElement, target: EventTarget) {
  if (!(target instanceof Element) || target.closest("[data-chat-action-anchor]") !== anchor) return false;
  const interactive = target.closest(INTERACTIVE);
  return !interactive || interactive === anchor || !anchor.contains(interactive);
}

function hasTextSelection(anchor: HTMLElement) {
  const selection = anchor.ownerDocument.getSelection();
  return Boolean(selection && !selection.isCollapsed && selection.containsNode(anchor, true));
}

function isMenuShortcut(event: KeyboardEvent<HTMLElement>) {
  return event.key === "ContextMenu" || event.key === "Menu" || (event.shiftKey && event.key === "F10");
}

/** Mount the gestures on the bubble or its existing summary control. */
export function ChatRowActions({ actions, label = "Message actions", children }: {
  actions: ChatCopyAction[];
  label?: string;
  children: (anchor: ChatActionAnchorProps) => ReactNode;
}) {
  const [position, setPosition] = useState<{ x: number; y: number } | null>(null);
  const menuId = useId();
  const anchorRef = useRef<HTMLElement | null>(null);
  const focusOrigin = useRef<HTMLElement | null>(null);
  const press = useRef<Press | null>(null);
  const consumeClick = useRef(false);
  const close = useCallback(() => setPosition(null), []);
  const setAnchor: RefCallback<HTMLElement> = useCallback((element) => { anchorRef.current = element; }, []);
  const { menuRef, style } = useContextMenuSurface<HTMLDivElement>(position?.x ?? 0, position?.y ?? 0, close, position !== null);

  const cancelPress = () => {
    if (!press.current) return;
    clearTimeout(press.current.timer);
    press.current = null;
  };
  useEffect(() => () => {
    if (press.current) clearTimeout(press.current.timer);
  }, []);

  const open = (anchor: HTMLElement, point?: { x: number; y: number }, origin = anchor) => {
    focusOrigin.current = origin;
    const bounds = anchor.getBoundingClientRect();
    setPosition(point ?? { x: bounds.left, y: bounds.bottom + 4 });
  };
  const restore = useCallback(() => {
    close();
    focusOrigin.current?.focus({ preventScroll: true });
  }, [close]);

  useLayoutEffect(() => {
    if (!position) return;
    menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus({ preventScroll: true });
  }, [menuRef, position]);
  useEffect(() => {
    if (!position) return;
    const menu = menuRef.current;
    const dismissOutside = (event: Event) => {
      if (event.target instanceof Node && !menu?.contains(event.target)) close();
    };
    const dismissOnScroll = (event: Event) => {
      if (!(event.target instanceof Node) || menu?.contains(event.target)) return;
      if (menu?.contains(document.activeElement)) restore();
      else close();
    };
    document.addEventListener("pointerdown", dismissOutside, true);
    document.addEventListener("focusin", dismissOutside);
    document.addEventListener("scroll", dismissOnScroll, true);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside, true);
      document.removeEventListener("focusin", dismissOutside);
      document.removeEventListener("scroll", dismissOnScroll, true);
    };
  }, [close, menuRef, position, restore]);

  const onMenuKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape" || event.key === "Tab") {
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); }
      restore();
      return;
    }
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]'));
    const index = items.findIndex((item) => item === document.activeElement);
    let next: number;
    switch (event.key) {
      case "ArrowDown": next = (index + 1) % items.length; break;
      case "ArrowUp": next = (index - 1 + items.length) % items.length; break;
      case "Home": next = 0; break;
      case "End": next = items.length - 1; break;
      default: return;
    }
    event.preventDefault();
    items[next]?.focus();
  };

  const anchor: ChatActionAnchorProps = {
    ref: setAnchor,
    tabIndex: -1,
    "data-chat-action-anchor": "",
    "aria-keyshortcuts": "Shift+F10 ContextMenu",
    onPointerDown: (event) => {
      if (event.target instanceof Node && event.currentTarget.contains(event.target)) consumeClick.current = false;
      if (event.button !== 0 || event.isPrimary === false || !isActionTarget(event.currentTarget, event.target)) return;
      cancelPress();
      const element = event.currentTarget;
      const point = { x: event.clientX, y: event.clientY };
      press.current = { id: event.pointerId, ...point, timer: setTimeout(() => {
        press.current = null;
        if (!element.isConnected || hasTextSelection(element)) return;
        consumeClick.current = true;
        open(element, point);
      }, HOLD_MS) };
    },
    onPointerMove: (event) => {
      const current = press.current;
      if (current?.id === event.pointerId && Math.hypot(event.clientX - current.x, event.clientY - current.y) > MOVE_PX) cancelPress();
    },
    onPointerUp: cancelPress,
    onPointerCancel: cancelPress,
    onPointerLeave: cancelPress,
    onMouseDownCapture: (event) => {
      // A completed touch hold can emit a compatibility mouse down on release.
      if (consumeClick.current) event.preventDefault();
    },
    onClickCapture: (event) => {
      if (!consumeClick.current || event.detail === 0) return;
      consumeClick.current = false;
      event.preventDefault();
      event.stopPropagation();
    },
    onContextMenu: (event) => {
      if (!isActionTarget(event.currentTarget, event.target) || (!position && hasTextSelection(event.currentTarget))) return;
      event.preventDefault();
      event.stopPropagation();
      if (press.current) consumeClick.current = true;
      cancelPress();
      if (!position) open(event.currentTarget, { x: event.clientX, y: event.clientY });
    },
    onKeyDown: (event) => {
      if (event.target !== event.currentTarget || !isMenuShortcut(event)) return;
      event.preventDefault();
      event.stopPropagation();
      cancelPress();
      open(event.currentTarget);
    },
  };
  const openFromTrigger = (trigger: HTMLButtonElement) => {
    if (!anchorRef.current) return;
    cancelPress();
    open(anchorRef.current, undefined, trigger);
  };

  return <>
    {children(actions.length ? anchor : {})}
    {actions.length > 0 && <button
      type="button"
      className="chat-row-actions-trigger sr-only"
      aria-label={label}
      aria-haspopup="menu"
      aria-expanded={position !== null}
      aria-controls={position ? menuId : undefined}
      aria-keyshortcuts="Shift+F10 ContextMenu"
      onClick={(event) => openFromTrigger(event.currentTarget)}
      onKeyDown={(event) => {
        if (!isMenuShortcut(event)) return;
        event.preventDefault();
        event.stopPropagation();
        openFromTrigger(event.currentTarget);
      }}
    />}
    {position && actions.length > 0 && createPortal(
      <div ref={menuRef} id={menuId} style={style} className="chat-row-actions-menu wardian-menu fixed z-[9999] p-1"
        role="menu" aria-label={label} onKeyDown={onMenuKeyDown} onContextMenu={(event) => event.preventDefault()}>
        {actions.map((action) => <CopyMenuItem action={action} key={action.label} />)}
      </div>,
      document.body,
    )}
  </>;
}

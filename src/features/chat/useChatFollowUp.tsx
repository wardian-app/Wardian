import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { normalizeAgentStatus } from "../../utils/statusUtils";

/** Own primary+A before it can bubble to shell shortcuts, including Cmd+A on a remote keyboard. */
export function selectComposerText(event: KeyboardEvent<HTMLTextAreaElement>) {
  if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey
    || event.key.toLowerCase() !== "a" || event.nativeEvent.isComposing) return;
  event.preventDefault();
  event.stopPropagation();
  event.currentTarget.select();
}

interface ChatScope {
  session_id: string;
  activation?: number;
  conversation_id?: string | null;
  source_epoch?: string | null;
}

/**
 * One local follow-up per mounted composer. The provider rejects busy prompts.
 * Claim the snapshot synchronously before dispatch so repeated idle updates,
 * effect replays and failed sends cannot deliver the same intent twice.
 */
export function useChatFollowUp<T>(
  scope: ChatScope,
  status: string | null | undefined,
  blocked: boolean,
  deliver: (value: T) => void,
) {
  const current = useRef(scope);
  const generation = useRef(0);
  const slot = useRef<T | null>(null);
  const [queued, setQueued] = useState<T | null>(null);
  const working = normalizeAgentStatus(status ?? undefined) === "Processing...";
  const cancel = useCallback(() => {
    slot.current = null;
    setQueued(null);
  }, []);
  useLayoutEffect(() => {
    const previous = current.current;
    if (previous.session_id !== scope.session_id || previous.activation !== scope.activation
      || (previous.conversation_id && previous.conversation_id !== scope.conversation_id)
      || (previous.source_epoch && previous.source_epoch !== scope.source_epoch)) {
      generation.current++;
      cancel();
    }
    current.current = scope;
    if (slot.current && !blocked && normalizeAgentStatus(status ?? undefined) === "Idle") {
      const value = slot.current;
      cancel();
      deliver(value);
    }
  });
  useLayoutEffect(() => () => { generation.current++; }, []);
  return {
    working, queued, cancel,
    captureScope() {
      const token = generation.current;
      return () => generation.current === token;
    },
    queue(value: T) {
      if (slot.current) return;
      slot.current = value;
      setQueued(value);
    },
  };
}

export function QueuedPrompt({ prompt, onCancel }: { prompt: string; onCancel: () => void }) {
  return <div className="flex min-w-0 items-center gap-2 py-1 text-xs text-muted-neutral">
    <span role="status" className="min-w-0 flex-1 truncate" title={prompt}>Queued until idle · Keep Chat open · {prompt || "Attachments"}</span>
    <button type="button" className="shrink-0 text-primary underline" onClick={onCancel}>Cancel queue</button>
  </div>;
}

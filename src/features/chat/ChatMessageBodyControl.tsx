import type { useFullMessageText } from "./chatFullText";

export function ChatMessageBodyControl({ body, unavailable, pending }: {
  body: ReturnType<typeof useFullMessageText>;
  unavailable?: boolean;
  pending?: boolean;
}) {
  if (body.canLoad) return <button type="button" onClick={body.request}
    className="mt-1 inline-flex min-h-8 items-center text-xs text-muted underline hover:text-primary">
    {body.failed ? "Retry loading message" : "Load full message"}
  </button>;
  const status = body.limited ? "Message exceeds the in-Chat display limit."
    : body.text !== null ? null
    : unavailable ? "Saved details are unavailable."
    : body.loading ? "Loading message…"
    : pending ? "Details are updating." : null;
  return status ? <span role="status" className="block text-xs text-muted">{status}</span> : null;
}

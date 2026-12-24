import { useCallback, useLayoutEffect, useState } from "react";
import type { AgentChatPage, RemoteAgentSummary } from "../../types";
import { lifecycleHoldMessage } from "../../utils/statusUtils";
import { RemoteAttachmentComposer } from "./RemoteAttachmentComposer";
import { useRemoteStore } from "./useRemoteStore";

function chatInputDisabledReason(status: string | null | undefined): string | null {
  const normalized = (status ?? "").toLowerCase();
  if (normalized.includes("action")) return null;
  if (normalized.includes("off")) return "Agent is off";
  if (normalized.includes("headless")) return "Agent is headless";
  if (normalized.includes("error")) return "Agent is in an error state";
  return null;
}

function draftConversation(page: AgentChatPage | null, agentId: string): string | null {
  if (page?.session_id !== agentId) return null;
  return page.conversation_id || page.source_epoch ? JSON.stringify([page.conversation_id, page.source_epoch]) : null;
}

function ScopedComposer({ agent, selected, onDraftChange }: {
  agent: RemoteAgentSummary;
  selected: boolean;
  onDraftChange: (agentId: string, dirty: boolean) => void;
}) {
  const page = useRemoteStore((state) => selected ? state.chatPage : null);
  const chatMode = useRemoteStore((state) => state.activeAgentViewMode === "chat");
  const sending = useRemoteStore((state) => state.sending);
  const auth = useRemoteStore((state) => state.composerSession);
  const scope = useRemoteStore((state) => state.composerScopes[agent.session_id]);
  const sendText = useRemoteStore((state) => state.sendPromptToActiveAgent);
  const conversation = draftConversation(page, agent.session_id);
  const [draft, setDraft] = useState({ conversation, parked: false, incarnation: 0 });

  if (!selected && !draft.parked) {
    setDraft({ ...draft, parked: true });
  } else if (conversation !== null && conversation !== draft.conversation) {
    // A first read can bind a still-open composer. Returning to a different
    // conversation must start with a fresh composer and submission state.
    const replaced = draft.parked || draft.conversation !== null;
    setDraft({ conversation, parked: false, incarnation: draft.incarnation + Number(replaced) });
  } else if (selected && draft.parked && conversation !== null) {
    setDraft({ ...draft, parked: false });
  }

  const verified = conversation !== null && conversation === draft.conversation;
  const waitingForDraftScope = draft.parked && !verified;
  const visible = selected && chatMode && !waitingForDraftScope;
  const reportDirty = useCallback((dirty: boolean) => {
    onDraftChange(agent.session_id, dirty);
  }, [agent.session_id, onDraftChange]);

  const ownsVisibleChat = () => {
    const state = useRemoteStore.getState();
    return visible && state.status === "ready" && state.composerSession === auth
      && !scope?.denied && !scope?.clearing && state.composerScopes[agent.session_id] === scope
      && state.activeAgentId === agent.session_id && state.activeAgentViewMode === "chat"
      && state.agents.some(({ session_id, provider }) => session_id === agent.session_id && provider === agent.provider)
      && draftConversation(state.chatPage, agent.session_id) === draft.conversation;
  };

  return <>
    {selected && chatMode && waitingForDraftScope && <p role="status" className="shrink-0 border-t border-wardian-border p-3 text-sm text-muted">
      Waiting for Chat to verify the draft conversation.
    </p>}
    <div hidden={!visible} className="shrink-0">
      <RemoteAttachmentComposer key={draft.incarnation} agent={agent}
        activation={scope?.clearAttempt} conversationId={draft.conversation ?? "unverified"}
        disabledReason={scope?.denied ? "Chat access is unavailable" : lifecycleHoldMessage(agent.status) ?? chatInputDisabledReason(agent.status)}
        automaticDeliveryBlocked={!verified}
        submissionLocked={scope?.clearing}
        inactive={!visible || sending} parked={!visible} canSubmit={ownsVisibleChat}
        onDraftChange={reportDirty}
        sendText={sendText}
        onAccepted={() => { if (ownsVisibleChat()) void useRemoteStore.getState().refreshActiveAgentChat(); }} />
    </div>
  </>;
}

/** The authorized tab owns dirty composers and their in-flight work across navigation. */
export function RemoteChatComposers() {
  const agents = useRemoteStore((state) => state.agents);
  const activeAgentId = useRemoteStore((state) => state.activeAgentId);
  const scopes = useRemoteStore((state) => state.composerScopes);
  const [retained, setRetained] = useState<string[]>([]);
  useLayoutEffect(() => {
    const authorized = new Set(agents.map((agent) => agent.session_id));
    setRetained((current) => current.every((id) => authorized.has(id))
      ? current : current.filter((id) => authorized.has(id)));
  }, [agents]);

  const onDraftChange = useCallback((id: string, dirty: boolean) => {
    setRetained((current) => {
      const present = current.includes(id);
      if (dirty === present) return current;
      return dirty ? [...current, id] : current.filter((entry) => entry !== id);
    });
  }, []);

  return <>{agents.filter(({ session_id }) => session_id === activeAgentId || retained.includes(session_id))
    .map((agent) => <ScopedComposer key={JSON.stringify([agent.session_id, agent.provider, scopes[agent.session_id]?.revision ?? 0])}
      agent={agent} selected={agent.session_id === activeAgentId} onDraftChange={onDraftChange} />)}</>;
}

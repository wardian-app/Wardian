import type { AgentPowerFailure, AgentPowerFailureReason } from "./useAgentPowerActions";

interface AgentPowerFailureNoticeProps {
  failures: AgentPowerFailure[];
  agents: readonly { session_id: string; session_name: string }[];
  onDismiss: () => void;
}

const MAX_LISTED = 3;

const NEXT_STEP: Record<AgentPowerFailureReason, string> = {
  busy: "Another operation is still using its conversation. Wait for it to finish, then try again.",
  unverified: "An earlier session was never verified as stopped, so trying again will not help. See “Stop unconfirmed” in the Agents guide.",
  other: "Check its status before you try again.",
};

function failureMessage(failure: AgentPowerFailure, name: string): string {
  const outcome = failure.action === "pause"
    ? `Wardian could not confirm that ${name} stopped. It may still be running.`
    : `Wardian could not start ${name}.`;
  return `${outcome} ${NEXT_STEP[failure.reason]}`;
}

/** Tells the user that a pause or start failed. It stays until dismissed or retried. */
export const AgentPowerFailureNotice = ({ failures, agents, onDismiss }: AgentPowerFailureNoticeProps) => {
  const messages = failures.flatMap((failure) => {
    const agent = agents.find((candidate) => candidate.session_id === failure.session_id);
    return agent ? [{ id: failure.session_id, text: failureMessage(failure, agent.session_name) }] : [];
  });
  if (messages.length === 0) return null;
  const hidden = messages.length - MAX_LISTED;
  return (
    <section
      className="fixed right-4 top-12 z-50 flex max-w-md items-start gap-3 rounded border border-wardian-error bg-wardian-card px-3 py-2 text-sm text-primary shadow-lg"
      data-testid="agent-power-failure-notice"
      role="alert"
    >
      <div className="min-w-0 flex-1 space-y-1 break-words">
        {messages.slice(0, MAX_LISTED).map((message) => <p key={message.id}>{message.text}</p>)}
        {hidden > 0 ? <p>{hidden} more failed.</p> : null}
      </div>
      <button
        className="shrink-0 rounded px-2 py-1 text-sm text-muted-neutral hover:bg-wardian-card-bg-muted hover:text-primary"
        onClick={onDismiss}
        type="button"
      >
        Dismiss
      </button>
    </section>
  );
};

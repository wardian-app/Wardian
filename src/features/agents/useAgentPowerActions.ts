import { useCallback, useRef, useState } from "react";

export type AgentPowerAction = "pause" | "start";

/**
 * `busy`: another operation holds the saved conversation, so a later try can work.
 * `unverified`: an earlier session has no exit proof, so another try cannot work.
 */
export type AgentPowerFailureReason = "busy" | "unverified" | "other";

export interface AgentPowerFailure {
  session_id: string;
  action: AgentPowerAction;
  reason: AgentPowerFailureReason;
}

function failureReason(error: unknown): AgentPowerFailureReason {
  const message = String(error);
  if (/earlier runtime stop is still unconfirmed|exact old-provider exit evidence/.test(message)) {
    return "unverified";
  }
  return message.includes("saved conversation is in use") ? "busy" : "other";
}

/**
 * Pause and start agents, and keep the last failure of each agent visible.
 *
 * Calls for one agent can overlap. Only the latest one may report a failure,
 * and a success clears a failure of the same action whichever call came first.
 * The backend error can contain internal owner IDs, so it goes to the console
 * and the failure carries only its kind.
 */
export function useAgentPowerActions(
  pauseAgent: (sessionId: string) => Promise<void>,
  startAgent: (sessionId: string) => Promise<void>,
) {
  const [failures, setFailures] = useState<AgentPowerFailure[]>([]);
  const latest = useRef(new Map<string, symbol>());

  const run = useCallback(async (
    session_id: string,
    action: AgentPowerAction,
    command: (sessionId: string) => Promise<void>,
  ) => {
    const request = Symbol(action);
    latest.current.set(session_id, request);
    const others = (current: AgentPowerFailure[]) =>
      current.filter((failure) => failure.session_id !== session_id);
    setFailures(others);
    try {
      await command(session_id);
      setFailures((current) => current.filter(
        (failure) => failure.session_id !== session_id || failure.action !== action,
      ));
    } catch (error) {
      console.error(error);
      if (latest.current.get(session_id) !== request) return;
      const reason = failureReason(error);
      setFailures((current) => [...others(current), { session_id, action, reason }]);
    }
  }, []);

  return {
    failures,
    dismissFailures: useCallback(() => setFailures([]), []),
    onPause: useCallback((id: string) => run(id, "pause", pauseAgent), [pauseAgent, run]),
    onRestart: useCallback((id: string) => run(id, "start", startAgent), [startAgent, run]),
  };
}

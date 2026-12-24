import type { AgentConfig, AgentTelemetry, ObservedModel } from "../types";
import { normalizeAgentStatus } from "./statusUtils";

/** Only show evidence for the current agent, runtime and provider conversation. */
export function observedModelFor(
  agent: Pick<AgentConfig, "session_id" | "provider" | "resume_session" | "is_off">,
  metrics: Pick<AgentTelemetry, "session_id" | "current_status" | "observed_model" | "runtime_generation"> | undefined,
  off = false,
): ObservedModel | undefined {
  const observed = metrics?.observed_model;
  if (!metrics || !observed || off || agent.is_off || normalizeAgentStatus(metrics.current_status) === "Off") return;
  if (metrics.session_id !== agent.session_id || observed.provider !== agent.provider) return;
  // Fresh conversations can be verified by the backend before the roster has a resume ID.
  if (!observed.provider_session_id || (agent.resume_session && observed.provider_session_id !== agent.resume_session)) return;
  if (metrics.runtime_generation != null && metrics.runtime_generation !== observed.generation) return;
  return observed;
}

export function observedModelName(
  observed: Pick<ObservedModel, "model"> | undefined,
  savedFallback?: string,
): string {
  return observed?.model ?? (savedFallback || "Model not reported");
}

/** Explain the evidence separately from the compact model name. */
export function observedModelDetails(
  observed: Pick<ObservedModel, "source"> | undefined,
  savedModel?: string,
): string {
  const evidence = observed
    ? observed.source === "selected" ? "Selected in the provider." : "Reported on the last turn."
    : "Provider has not reported a model.";
  return savedModel ? evidence + " Saved model: " + savedModel + "." : evidence;
}

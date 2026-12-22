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

/** A last turn describes past usage, not necessarily the current selection. */
export function observedModelText(observed: ObservedModel | undefined, savedFallback?: string): string {
  if (!observed) return savedFallback ? `Saved · ${savedFallback}` : "Model not reported";
  return `${observed.source === "selected" ? "Selected" : "Last turn"} · ${observed.model}`;
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AgentConfig,
  AgentJsonEvent,
  AgentStatusUpdate,
  AgentTelemetry,
  AppTelemetry,
  CloneMode,
  QueueItem,
} from "../../types";
import { useSettingsStore } from "../../store/useSettingsStore";
import { classifyJsonEvent } from "../../utils/statusUtils";
import {
  resetAgentTelemetryStore,
  useAgentTelemetryStore,
} from "./useAgentTelemetryStore";
import { resetAgentRosterStore, useAgentRosterStore } from "./useAgentRosterStore";
import { normalizeAgentConfig, normalizeAgentConfigs } from "./configUtils";
import { publishAgentNames } from "./useAgentNameStore";

export type AgentStatusTransitionSource = "metrics" | "status_event";

export type AgentStatusTransition = {
  session_id: string;
  current_status: string;
  previous_status: string | undefined;
  source: AgentStatusTransitionSource;
  agent: AgentConfig | undefined;
};

/** A provider turn boundary, or a completion card the backend persisted. */
export type AgentTurnCompletion = {
  session_id: string;
  agent: AgentConfig | undefined;
  inbox_item?: QueueItem;
};

export type AgentResourceControllerOptions = {
  /** Receives the provider event after the resource controller updates its thought projection. */
  on_agent_json_event?: (session_id: string, data: Record<string, unknown>, agent_name?: string) => void;
  /** Receives status transitions so queue policy can remain outside this resource owner. */
  on_agent_status_transition?: (transition: AgentStatusTransition) => void;
  /** Receives provider completion boundaries or already persisted turn notices; never inferred from Idle. */
  on_agent_turn_completed?: (completion: AgentTurnCompletion) => void;
  /** Receives one coalesced interaction update per telemetry payload. */
  on_agent_interactions?: (updates: Readonly<Record<string, string>>) => void;
  on_error?: (operation: string, error: unknown) => void;
  now?: () => string;
};

export type AgentResourceController = {
  agents: AgentConfig[];
  off_agent_ids: Set<string>;
  refresh_agents: (spawned_agent?: AgentConfig) => Promise<readonly AgentConfig[]>;
  apply_agent_config: (agent: AgentConfig) => void;
  set_terminal_title: (session_id: string, title: string) => void;
  rename_agent: (session_id: string, new_name: string) => Promise<void>;
  pause_agent: (session_id: string) => Promise<void>;
  resume_agent: (session_id: string) => Promise<void>;
  clear_agent: (session_id: string) => Promise<void>;
  clone_agent: (
    session_id: string,
    mode: Exclude<CloneMode, "custom">,
  ) => Promise<AgentConfig>;
  delete_agents: (session_ids: readonly string[]) => Promise<readonly string[]>;
  reorder_agents: (session_ids: readonly string[]) => Promise<void>;
};

const AGENT_ROSTER_REFRESH_DEBOUNCE_MS = 100;

function makeStatusTelemetry(
  session_id: string,
  current_status: string,
  previous: AgentTelemetry | undefined,
): AgentTelemetry {
  return {
    session_id,
    runtime_generation: previous?.runtime_generation,
    observed_model: ["Off", "Booting", "Restoring", "Headless", "Error"].includes(current_status)
      ? undefined
      : previous?.observed_model,
    cpu_usage: previous?.cpu_usage ?? 0,
    memory_mb: previous?.memory_mb ?? 0,
    uptime_seconds: previous?.uptime_seconds ?? 0,
    query_count: previous?.query_count ?? 0,
    init_timestamp: previous?.init_timestamp ?? null,
    last_query_timestamp: previous?.last_query_timestamp ?? null,
    current_status,
    log_path: previous?.log_path ?? null,
  };
}

/**
 * Every field of `AgentTelemetry`, listed so the compiler can enforce it.
 *
 * The comparison below decides whether a tick is dropped, so a field missing
 * from it would be silently discarded rather than displayed. Keying off
 * `Record<keyof AgentTelemetry, true>` turns adding a field without comparing
 * it into a type error instead of a reporting bug.
 */
const TELEMETRY_FIELDS = Object.keys({
  session_id: true,
  runtime_generation: true,
  observed_model: true,
  cpu_usage: true,
  memory_mb: true,
  uptime_seconds: true,
  query_count: true,
  init_timestamp: true,
  last_query_timestamp: true,
  current_status: true,
  log_path: true,
} satisfies Record<keyof AgentTelemetry, true>) as (keyof AgentTelemetry)[];

function telemetryEquals(
  left: AgentTelemetry | undefined,
  right: AgentTelemetry,
): boolean {
  if (left === undefined) return false;
  const a = left.observed_model;
  const b = right.observed_model;
  return TELEMETRY_FIELDS.every((field) => field === "observed_model"
    ? a?.model === b?.model && a?.source === b?.source && a?.provider === b?.provider
      && a?.provider_session_id === b?.provider_session_id && a?.generation === b?.generation
    : left[field] === right[field]);
}

/**
 * Folds one agent's telemetry into the map, preserving identity where nothing moved.
 *
 * The backend re-serializes every metric on each tick, so payload identity always
 * differs even when no value did. Reusing the previous record keeps memoized
 * consumers from invalidating, and returning the previous map keeps an unchanged
 * tick from re-rendering the application at all.
 */
function mergeTelemetry(
  previous: Record<string, AgentTelemetry>,
  metrics: readonly AgentTelemetry[],
): Record<string, AgentTelemetry> {
  let next: Record<string, AgentTelemetry> | null = null;
  for (const metric of metrics) {
    if (telemetryEquals(previous[metric.session_id], metric)) continue;
    next ??= { ...previous };
    next[metric.session_id] = metric;
  }
  return next ?? previous;
}

/**
 * Owns the single desktop subscription and load path for shared agent resources.
 * Inbox, watchlist, confirmation, and interaction persistence policies enter only
 * through callbacks or returned operation results; they are not mirrored here.
 */
export function useAgentResourceController(
  options: AgentResourceControllerOptions = {},
): AgentResourceController {
  const options_ref = useRef(options);
  options_ref.current = options;

  const [agents, setAgents] = useState<AgentConfig[]>([]);
  const agents_ref = useRef(agents);
  // Telemetry, titles and thoughts live in a store rather than in state here,
  // so a five-second tick or a line of provider output re-renders only what
  // displays them. See `useAgentTelemetryStore`.
  const setTelemetry = useCallback((next: Record<string, AgentTelemetry>) => {
    useAgentTelemetryStore.setState({ telemetry: next });
  }, []);
  const setAppTelemetry = useCallback(
    (update: (previous: AppTelemetry) => AppTelemetry) => {
      useAgentTelemetryStore.setState((state) => ({
        app_telemetry: update(state.app_telemetry),
      }));
    },
    [],
  );
  const setTerminalTitles = useCallback(
    (update: (previous: Record<string, string>) => Record<string, string>) => {
      useAgentTelemetryStore.setState((state) => ({
        terminal_titles: update(state.terminal_titles),
      }));
    },
    [],
  );
  const setCurrentThoughts = useCallback(
    (update: (previous: Record<string, string>) => Record<string, string>) => {
      useAgentTelemetryStore.setState((state) => ({
        current_thoughts: update(state.current_thoughts),
      }));
    },
    [],
  );
  const [offAgentIds, setOffAgentIds] = useState<Set<string>>(new Set());
  const agent_status_ref = useRef<Record<string, string>>({});
  const fetch_request_ref = useRef(0);
  const mounted_ref = useRef(true);
  const refresh_in_flight_ref = useRef<Promise<readonly AgentConfig[]> | null>(null);
  const refresh_pending_ref = useRef(false);
  const pending_spawned_agent_ref = useRef<AgentConfig | undefined>(undefined);
  const roster_refresh_timer_ref = useRef<ReturnType<typeof setTimeout> | null>(null);
  const roster_restored_ref = useRef(false);

  const reportError = useCallback((operation: string, error: unknown) => {
    const handler = options_ref.current.on_error;
    if (handler) {
      handler(operation, error);
      return;
    }
    console.error(`Agent resource operation ${operation} failed:`, error);
  }, []);

  const commitAgents = useCallback((next_agents: AgentConfig[]) => {
    agents_ref.current = next_agents;
    setAgents(next_agents);
    publishAgentNames(next_agents);
    setOffAgentIds(new Set(
      next_agents
        .filter((agent) => agent.is_off)
        .map((agent) => agent.session_id),
    ));
  }, []);

  const refreshAgents = useCallback(async (
    spawned_agent?: AgentConfig,
  ): Promise<readonly AgentConfig[]> => {
    if (roster_refresh_timer_ref.current !== null) {
      clearTimeout(roster_refresh_timer_ref.current);
      roster_refresh_timer_ref.current = null;
    }
    if (spawned_agent) {
      pending_spawned_agent_ref.current = spawned_agent;
    }
    if (refresh_in_flight_ref.current) {
      // A mutation or lifecycle event arrived while the roster request was in
      // flight. Let the current request finish, then perform one newer load;
      // callers never create a parallel list_agents request.
      refresh_pending_ref.current = true;
      return refresh_in_flight_ref.current;
    }

    const request = (async (): Promise<readonly AgentConfig[]> => {
      let latest_agents = agents_ref.current;
      do {
        refresh_pending_ref.current = false;
        const requested_spawned_agent = pending_spawned_agent_ref.current;
        pending_spawned_agent_ref.current = undefined;
        const request_id = ++fetch_request_ref.current;
        useAgentRosterStore.setState((roster) => (
          roster.status === "loaded" ? roster : { status: "loading" }
        ));
        try {
          // Asked before listing, never after: the backend's flag is monotonic,
          // so only a `true` read first can vouch for the list that follows,
          // and once seen it never needs asking again. A failed check costs
          // nothing but authority; the roster still loads.
          const roster_restored = roster_restored_ref.current
            || await invoke<boolean>("agent_roster_restored")
              .then((restored) => restored === true, () => false);
          roster_restored_ref.current = roster_restored;
          const listed_agents = await invoke<AgentConfig[]>("list_agents");
          if (!mounted_ref.current || request_id !== fetch_request_ref.current) {
            return agents_ref.current;
          }

          const normalized = normalizeAgentConfigs(listed_agents);
          // Published before the roster itself, so anything that reacts to the
          // new agents already sees whether they are the complete set. While
          // startup restoration is still publishing agents, a successful list
          // is only part of the roster and stays `loading`.
          useAgentRosterStore.setState(roster_restored
            ? { status: "loaded", session_ids: normalized.map((agent) => agent.session_id) }
            : { status: "loading" });
          const spawned_agent_id = requested_spawned_agent?.session_id;
          const should_place_new_agent = Boolean(spawned_agent_id);
          const new_agent_position = useSettingsStore.getState().watchlistNewAgentPosition;
          const next_agents = should_place_new_agent
            ? new_agent_position === "bottom"
              ? [
                  ...normalized.filter((agent) => agent.session_id !== spawned_agent_id),
                  ...normalized.filter((agent) => agent.session_id === spawned_agent_id),
                ]
              : [
                  ...normalized.filter((agent) => agent.session_id === spawned_agent_id),
                  ...normalized.filter((agent) => agent.session_id !== spawned_agent_id),
                ]
            : normalized;

          commitAgents(next_agents);
          latest_agents = next_agents;

          const order_changed = next_agents.some(
            (agent, index) => agent.session_id !== normalized[index]?.session_id,
          );
          if (
            should_place_new_agent
            && order_changed
            && next_agents.some((agent) => agent.session_id === spawned_agent_id)
          ) {
            try {
              await invoke("reorder_agents", {
                sessionIds: next_agents.map((agent) => agent.session_id),
              });
            } catch (error) {
              reportError("reorder_spawned_agent", error);
            }
          }
        } catch (error) {
          if (request_id === fetch_request_ref.current) {
            useAgentRosterStore.setState({ status: "failed" });
            reportError("list_agents", error);
          }
          latest_agents = agents_ref.current;
        }
      } while (refresh_pending_ref.current && mounted_ref.current);
      return latest_agents;
    })();
    const tracked_request = request.finally(() => {
      if (refresh_in_flight_ref.current === tracked_request) {
        refresh_in_flight_ref.current = null;
      }
    });
    refresh_in_flight_ref.current = tracked_request;
    return tracked_request;
  }, [commitAgents, reportError]);

  const scheduleRefreshAgents = useCallback(() => {
    if (roster_refresh_timer_ref.current !== null) return;
    roster_refresh_timer_ref.current = setTimeout(() => {
      roster_refresh_timer_ref.current = null;
      void refreshAgents();
    }, AGENT_ROSTER_REFRESH_DEBOUNCE_MS);
  }, [refreshAgents]);

  const applyAgentConfig = useCallback((updated_agent: AgentConfig) => {
    const normalized_agent = normalizeAgentConfig(updated_agent);
    const current_agents = agents_ref.current;
    if (!current_agents.some((agent) => agent.session_id === normalized_agent.session_id)) return;
    // This backend result is newer than any roster load that began before it.
    // Prevent an older list_agents snapshot from restoring the pre-save model.
    fetch_request_ref.current += 1;
    commitAgents(current_agents.map((agent) => (
      agent.session_id === normalized_agent.session_id ? normalized_agent : agent
    )));
  }, [commitAgents]);

  const applyStatus = useCallback((
    session_id: string,
    current_status: string,
    source: AgentStatusTransitionSource,
    notify_initial: boolean,
  ) => {
    const previous_status = agent_status_ref.current[session_id];
    if (notify_initial || previous_status !== undefined) {
      options_ref.current.on_agent_status_transition?.({
        session_id,
        current_status,
        previous_status,
        source,
        agent: agents_ref.current.find((agent) => agent.session_id === session_id),
      });
    }
    agent_status_ref.current[session_id] = current_status;
  }, []);

  useEffect(() => {
    mounted_ref.current = true;
    resetAgentTelemetryStore();
    resetAgentRosterStore();
    void refreshAgents();

    const subscriptions = [
      listen<AgentJsonEvent>("agent-json-event", (event) => {
        const { session_id, data } = event.payload;
        const json_data = data as Record<string, unknown>;
        options_ref.current.on_agent_json_event?.(
          session_id,
          json_data,
          agents_ref.current.find((agent) => agent.session_id === session_id)?.session_name,
        );
        const effect = classifyJsonEvent(json_data);
        // One event per JSON line of provider output. Without the identity check
        // a streaming agent re-rendered the whole application per line, including
        // for the common case of the thought not having changed.
        if (effect.type === "progress") {
          setCurrentThoughts((previous) => (
            previous[session_id] === effect.thought
              ? previous
              : { ...previous, [session_id]: effect.thought }
          ));
        } else if (effect.type === "clear_thought") {
          setCurrentThoughts((previous) => (
            previous[session_id] === "" ? previous : { ...previous, [session_id]: "" }
          ));
        }
      }),
      listen("agents-updated", () => {
        scheduleRefreshAgents();
      }),
      listen<AgentTelemetry[]>("agent-metrics", (event) => {
        const previous_telemetry = useAgentTelemetryStore.getState().telemetry;
        const interaction_updates: Record<string, string> = {};
        // A delayed sample from a retired terminal must not restore its
        // model or status after a replacement with the same agent id.
        const current = event.payload.filter((metric) => {
          const previous = previous_telemetry[metric.session_id]?.runtime_generation;
          return previous == null || metric.runtime_generation == null || metric.runtime_generation >= previous;
        });
        for (const metric of current) {
          applyStatus(metric.session_id, metric.current_status, "metrics", false);

          const previous_metric = previous_telemetry[metric.session_id];
          if (
            typeof metric.last_query_timestamp === "string"
            && metric.last_query_timestamp !== previous_metric?.last_query_timestamp
          ) {
            interaction_updates[metric.session_id] = metric.last_query_timestamp;
          }
          const previous_query_count = previous_metric?.query_count ?? 0;
          const current_query_count = metric.query_count ?? 0;
          const is_transcript_hydration = Boolean(
            previous_metric
            && previous_query_count === 0
            && current_query_count > 0
            && metric.current_status === "Idle"
            && metric.log_path,
          );
          if (
            typeof metric.last_query_timestamp !== "string"
            &&
            previous_metric
            && current_query_count > previous_query_count
            && !is_transcript_hydration
          ) {
            const occurred_at = options_ref.current.now?.() ?? new Date().toISOString();
            interaction_updates[metric.session_id] = occurred_at;
          }
        }
        if (Object.keys(interaction_updates).length > 0) {
          options_ref.current.on_agent_interactions?.(interaction_updates);
        }
        const next_telemetry = mergeTelemetry(previous_telemetry, current);
        if (next_telemetry === previous_telemetry) return;
        setTelemetry(next_telemetry);
      }),
      listen<AppTelemetry>("app-metrics", (event) => {
        setAppTelemetry((previous) => (
          previous.cpu_usage === event.payload.cpu_usage
            && previous.memory_mb === event.payload.memory_mb
            ? previous
            : event.payload
        ));
      }),
      listen<AgentStatusUpdate>("agent-status-updated", (event) => {
        const { session_id, current_status } = event.payload;
        if (
          current_status === "Idle"
          || current_status === "Off"
          || current_status === "Action Needed"
        ) {
          setCurrentThoughts((previous) => (
            previous[session_id] === "" ? previous : { ...previous, [session_id]: "" }
          ));
        }
        applyStatus(session_id, current_status, "status_event", true);
        const previous_telemetry = useAgentTelemetryStore.getState().telemetry;
        const next_telemetry = mergeTelemetry(previous_telemetry, [makeStatusTelemetry(
          session_id,
          current_status,
          previous_telemetry[session_id],
        )]);
        if (next_telemetry === previous_telemetry) return;
        setTelemetry(next_telemetry);
      }),
      listen<{
        session_id: string;
        inbox_item?: QueueItem;
      }>("agent-turn-completed", (event) => {
        const { session_id } = event.payload;
        options_ref.current.on_agent_turn_completed?.({
          session_id,
          agent: agents_ref.current.find((agent) => agent.session_id === session_id),
          ...(event.payload.inbox_item !== undefined && { inbox_item: event.payload.inbox_item }),
        });
      }),
      listen<{ session_id: string; inbox_item: QueueItem }>("agent-turn-ended", (event) => {
        if (event.payload.inbox_item?.type !== "agent_turn_ended") return;
        const { session_id, inbox_item } = event.payload;
        // Only project the already durable notice. Never dispatch a bare
        // completion boundary or advance successful-completion behavior.
        options_ref.current.on_agent_turn_completed?.({
          session_id,
          agent: agents_ref.current.find((agent) => agent.session_id === session_id),
          inbox_item,
        });
      }),
    ];

    for (const subscription of subscriptions) {
      void subscription.catch((error) => reportError("listen_agent_resources", error));
    }

    return () => {
      mounted_ref.current = false;
      fetch_request_ref.current += 1;
      if (roster_refresh_timer_ref.current !== null) {
        clearTimeout(roster_refresh_timer_ref.current);
        roster_refresh_timer_ref.current = null;
      }
      for (const subscription of subscriptions) {
        void subscription.then((unlisten) => unlisten()).catch(() => undefined);
      }
    };
  }, [applyStatus, refreshAgents, reportError, scheduleRefreshAgents]);

  const setTerminalTitle = useCallback((session_id: string, title: string) => {
    setTerminalTitles((previous) => ({ ...previous, [session_id]: title }));
  }, []);

  const renameAgent = useCallback(async (session_id: string, new_name: string) => {
    await invoke("rename_agent", { sessionId: session_id, newName: new_name });
    commitAgents(agents_ref.current.map((agent) => agent.session_id === session_id
      ? { ...agent, session_name: new_name }
      : agent));
  }, [commitAgents]);

  const pauseAgent = useCallback(async (session_id: string) => {
    await invoke("pause_agent", { sessionId: session_id });
    setOffAgentIds((previous) => new Set(previous).add(session_id));
    await refreshAgents();
  }, [refreshAgents]);

  const resumeAgent = useCallback(async (session_id: string) => {
    await invoke("resume_agent", { sessionId: session_id });
    setOffAgentIds((previous) => {
      const next = new Set(previous);
      next.delete(session_id);
      return next;
    });
    await refreshAgents();
  }, [refreshAgents]);

  const clearAgent = useCallback(async (session_id: string) => {
    await invoke("clear_agent_session", { sessionId: session_id });
    setCurrentThoughts((previous) => ({ ...previous, [session_id]: "" }));
    setTerminalTitles((previous) => ({ ...previous, [session_id]: "" }));
    setOffAgentIds((previous) => {
      const next = new Set(previous);
      next.delete(session_id);
      return next;
    });
    await refreshAgents();
  }, [refreshAgents]);

  const cloneAgent = useCallback(async (
    session_id: string,
    mode: Exclude<CloneMode, "custom">,
  ) => {
    const cloned_agent = normalizeAgentConfig(await invoke<AgentConfig>("clone_agent", {
      req: {
        source_session_id: session_id,
        mode,
      },
    }));
    await refreshAgents();
    return cloned_agent;
  }, [refreshAgents]);

  const deleteAgents = useCallback(async (session_ids: readonly string[]) => {
    const deleted_ids: string[] = [];
    for (const session_id of session_ids) {
      try {
        await invoke("kill_agent", { sessionId: session_id });
        deleted_ids.push(session_id);
      } catch (error) {
        reportError("kill_agent", error);
      }
    }
    if (deleted_ids.length > 0) {
      await refreshAgents();
    }
    return deleted_ids;
  }, [refreshAgents, reportError]);

  const reorderAgents = useCallback(async (session_ids: readonly string[]) => {
    const by_id = new Map(agents_ref.current.map((agent) => [agent.session_id, agent]));
    const explicitly_ordered = session_ids.flatMap((session_id) => {
      const agent = by_id.get(session_id);
      if (!agent) return [];
      by_id.delete(session_id);
      return [agent];
    });
    const next_agents = [...explicitly_ordered, ...by_id.values()];
    commitAgents(next_agents);
    try {
      await invoke("reorder_agents", {
        sessionIds: next_agents.map((agent) => agent.session_id),
      });
    } catch (error) {
      await refreshAgents();
      throw error;
    }
  }, [commitAgents, refreshAgents]);

  return useMemo(() => ({
    agents,
    off_agent_ids: offAgentIds,
    refresh_agents: refreshAgents,
    apply_agent_config: applyAgentConfig,
    set_terminal_title: setTerminalTitle,
    rename_agent: renameAgent,
    pause_agent: pauseAgent,
    resume_agent: resumeAgent,
    clear_agent: clearAgent,
    clone_agent: cloneAgent,
    delete_agents: deleteAgents,
    reorder_agents: reorderAgents,
  }), [
    agents,
    applyAgentConfig,
    clearAgent,
    cloneAgent,
    deleteAgents,
    offAgentIds,
    pauseAgent,
    refreshAgents,
    renameAgent,
    reorderAgents,
    resumeAgent,
    setTerminalTitle,
  ]);
}

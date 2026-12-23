import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { PairActivityResult } from "../../types";
import type { AtlasAgent, Layer } from "./atlasLayout";
import { normalizeEntityPath } from "./entityRef";
import { useTerrainChanges } from "./useTerrainChanges";

// The Changes reader bounds concurrency. Also limit total repository probes
// when a very large organization has a separate checkout per agent.
const MAX_ROOTS = 32;

function changeRoot(agent: AtlasAgent) {
  return normalizeEntityPath(agent.git_worktree_folder) ?? normalizeEntityPath(agent.folder);
}

/** The same bounded pair activity as Graph. No message bodies, agent tasks or inferred ties. */
export function useAtlasSignals(layer: Layer, agents: readonly AtlasAgent[], visible: ReadonlySet<string> | undefined,
  desktop: boolean, selected?: string) {
  const [recent, setRecent] = useState<PairActivityResult | null>();
  useEffect(() => {
    if (!desktop || layer !== "Communication") return;
    let sequence = 0;
    const refresh = async () => {
      const request = ++sequence;
      try {
        const result = await invoke<PairActivityResult>("get_pair_activity");
        if (request === sequence) setRecent(result);
      } catch {
        if (request === sequence) setRecent(null);
      }
    };
    let active = true;
    const unsubscribe = listen("pair-activity-changed", () => { if (active) void refresh(); });
    void refresh();
    return () => {
      active = false;
      sequence++;
      void unsubscribe.then(stop => stop()).catch(() => undefined);
    };
  }, [desktop, layer]);

  const enabled = desktop && layer === "Changes";
  const workspaces = useMemo(() => {
    const roots = new Set<string>();
    const focus = enabled && selected && (!visible || visible.has(selected)) && agents.find(agent => agent.id === selected);
    const selectedRoot = focus && changeRoot(focus);
    if (selectedRoot) roots.add(selectedRoot);
    if (enabled) for (const agent of agents) {
      if (visible && !visible.has(agent.id)) continue;
      const root = changeRoot(agent);
      if (root) roots.add(root);
    }
    return [...roots];
  }, [enabled, agents, visible, selected]);
  const roots = useMemo(() => workspaces.slice(0, MAX_ROOTS), [workspaces]);
  const { entries, errors } = useTerrainChanges({ enabled, roots });
  const changes = useMemo(() => {
    const counts = new Map<string, number>();
    for (const { entry } of entries.values()) {
      if (entry.evidence !== "attributed") continue;
      for (const id of entry.agent_ids) counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    return counts;
  }, [entries]);
  return {
    pairs: recent?.pairs,
    changes,
    communication: recent === null ? "Pair activity unavailable" : !recent ? "Loading recent pairs…" :
      recent.truncated ? "Linked agents · partial history" : "Agents in recent pairs",
    changesLabel: errors.size || workspaces.length > MAX_ROOTS ? "Attributed changes · partial" : "Agents with attributed changes",
  };
}

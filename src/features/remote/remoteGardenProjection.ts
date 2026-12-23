import type { AgentTeam } from "../../layout/watchlist/types";
import type { AtlasMemory } from "../garden/atlasLayout";
import type { RemoteAgentSummary } from "../../types/remote";
import { COMMONS_DISTRICT_ID } from "../garden/districts";
import { entityKey, agentRef } from "../garden/entityRef";
import type { GardenPosition } from "../garden/garden.types";
import { buildAgentUnits, computeGardenLayout, gardenLayoutSignature } from "../garden/gardenProjection";
import { createScene } from "../garden/gardenScene";
import { gardenAgentStatusColor } from "../garden/gardenStatus";
import { buildTerrain } from "../garden/terrain";
import type { FitTransform, ViewportSize } from "../garden/gardenViewport";

function computeGeometry(signature: string, input: Parameters<typeof computeGardenLayout>[0]) {
  const layout = computeGardenLayout(input);
  const ground = buildTerrain({ districts: layout.districts, listings: new Map(),
    minSubdivideArea: Infinity, maxCells: layout.positions.size });
  const membership = new Map(input.projection.nodes.map(({ id }) =>
    [id, layout.placement.get(entityKey(agentRef(id)))?.districtId ?? COMMONS_DISTRICT_ID]));
  const fitPoints: GardenPosition[] = [...layout.districts.values()].flatMap(({ origin, radius }) => [
    { x: origin.x - radius, y: origin.y - radius }, { x: origin.x + radius, y: origin.y + radius },
  ]);
  return { signature, layout, ground, membership, fitPoints };
}

export interface RemoteGardenMemory {
  atlas?: AtlasMemory;
  overview?: boolean;
  geometry?: ReturnType<typeof computeGeometry>;
  camera?: { transform: FitTransform; size: ViewportSize };
}

/** Project only the paired roster and the team memberships it can substantiate. */
export function projectRemoteGarden(agents: readonly RemoteAgentSummary[], teams: readonly AgentTeam[], memory: RemoteGardenMemory) {
  const nodes = agents.map((summary) => ({
    id: summary.session_id, label: summary.session_name, status: summary.status,
    color: gardenAgentStatusColor(summary.status),
    agent: { folder: summary.workspace, agent_class: summary.agent_class, provider: summary.provider },
  })).sort((a, b) => a.id.localeCompare(b.id));
  const ids = new Set(nodes.map(({ id }) => id));
  const visibleTeams = teams.map((team) => ({ ...team, agentIds: team.agentIds.filter((id) => ids.has(id)) }))
    .filter((team) => team.agentIds.length > 0);
  const projection = { nodes, commEdges: [] };
  const signature = gardenLayoutSignature(projection, visibleTeams, []);
  const previous = memory.geometry;
  const geometry = previous?.signature === signature ? previous : computeGeometry(signature, {
    projection, teams: visibleTeams, automations: [], scene: previous?.layout.scene ?? createScene(), includeRootlessDistricts: true,
  });
  return { geometry, units: buildAgentUnits(projection, geometry.layout.positions) };
}

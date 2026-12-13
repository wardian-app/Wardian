import type { GardenAgentUnit, GardenPosition } from "./garden.types";
import type { GardenAutomationInput } from "./gardenProjection";
import type { SituatedAutomationInput } from "./automationProjection";
import type { TerrainDistrict } from "./terrain";
import { formatAgentStatusLabel, normalizeAgentStatus } from "../../utils/statusUtils";
import { automationCanvasPresentation, canvasWorkspaceAnchor } from "./automationCanvasPresentation";

export type DistrictBand = "habitat" | "workstream";

/** Bound single-line labels in screen space without moving authored agent positions. */
export function agentLabelWidths(agents: readonly GardenAgentUnit[], scale: number): Map<string, number> {
  return new Map(agents.map((agent) => {
    let width = 140;
    for (const other of agents) {
      if (other.ref.id === agent.ref.id || Math.abs(other.position.y - agent.position.y) * scale >= 18) continue;
      width = Math.min(width, Math.max(0, Math.abs(other.position.x - agent.position.x) * scale - 12));
    }
    return [agent.ref.id, width];
  }));
}

export interface DistrictPopulation {
  agentIds: string[];
  statuses: { status: string; label: string; count: number }[];
  summary: string;
  clustered: boolean;
}

/** A crowded district becomes one population target, including its signal paint. */
export function districtPopulations(agents: readonly GardenAgentUnit[], districts: ReadonlyMap<string, TerrainDistrict>, bands: ReadonlyMap<string, DistrictBand>, scale: number, membership?: ReadonlyMap<string, string>, targetSpacing = 28): Map<string, DistrictPopulation> {
  const members = new Map([...districts.keys()].map((id) => [id, [] as GardenAgentUnit[]]));
  for (const agent of agents) {
    const id = agentDistrict(agent, districts, membership);
    if (id) members.get(id)?.push(agent);
  }
  return new Map([...members].map(([id, units]) => {
    const counts = new Map<string, number>();
    for (const unit of units) {
      const status = normalizeAgentStatus(unit.status) ?? "Unknown";
      counts.set(status, (counts.get(status) ?? 0) + 1);
    }
    const statuses = [...counts].sort(([a], [b]) => a.localeCompare(b)).map(([status, count]) => ({ status, label: status === "Unknown" ? "Unknown" : formatAgentStatusLabel(status), count }));
    const clustered = bands.get(id) === "habitat" && units.some((unit, index) =>
      units.slice(index + 1).some((other) => Math.hypot(unit.position.x - other.position.x, unit.position.y - other.position.y) * scale < targetSpacing));
    return [id, { agentIds: units.map((unit) => unit.ref.id), statuses,
      summary: `${units.length} ${units.length === 1 ? "agent" : "agents"}${statuses.length ? ` · ${statuses.map((entry) => `${entry.count} ${entry.label}`).join(" · ")}` : ""}`, clustered }];
  }));
}

export const WORKSTREAM_MIN_EXTENT = 340;

/** Screen extent, with a dead band to avoid flickering at a resting threshold. */
export function districtBand(radius: number, scale: number, previous: DistrictBand = "habitat"): DistrictBand {
  const extent = radius * 2 * scale;
  return extent >= (previous === "workstream" ? 280 : WORKSTREAM_MIN_EXTENT) ? "workstream" : "habitat";
}

/** Membership supplied by the projection wins; geometry is a legacy fallback. */
export function agentDistrict(unit: GardenAgentUnit, districts: ReadonlyMap<string, TerrainDistrict>, membership?: ReadonlyMap<string, string>): string | undefined {
  const assigned = membership?.get(unit.ref.id);
  if (assigned) return assigned;
  return [...districts].find(([, district]) => Math.hypot(unit.position.x - district.origin.x, unit.position.y - district.origin.y) <= district.radius)?.[0];
}

export interface SituatedRoute {
  input: GardenAutomationInput;
  points: GardenPosition[];
  anchor: GardenPosition;
  presentation: ReturnType<typeof automationCanvasPresentation>;
}

/**
 * Pack attachments into expanding rings instead of turning an agent into the
 * origin of an unbounded vertical list. The sequence is deterministic so
 * refreshes do not make routine anchors orbit between frames.
 */
export function radialAttachmentPosition(base: GardenPosition, slot: number): GardenPosition {
  let ring = 0;
  let index = slot;
  let capacity = 8;
  while (index >= capacity) {
    index -= capacity;
    ring += 1;
    capacity = 8 + ring * 4;
  }
  const radius = 46 + ring * 30;
  const stagger = ring % 2 ? Math.PI / capacity : 0;
  const angle = stagger + index * Math.PI * 2 / capacity;
  return { x: base.x + Math.cos(angle) * radius, y: base.y + Math.sin(angle) * radius };
}

/** Shared participant routes fan cleanly in distinct arcs around their midpoint. */
function sharedRouteAnchor(points: readonly GardenPosition[], slot: number): GardenPosition {
  const first = points[0];
  const second = points[1];
  const dx = second.x - first.x;
  const dy = second.y - first.y;
  const midpoint = { x: (first.x + second.x) / 2, y: (first.y + second.y) / 2 };
  const length = Math.hypot(dx, dy);
  if (length === 0) return midpoint;
  let distance: number;
  if (points.length === 2 && length > 44) {
    // Anchor slot 0 on a gentle bow and step sibling slots out by >= 28u on alternating sides.
    const baseBow = Math.min(34, length * 0.14);
    distance = slot % 2 === 1
      ? -Math.ceil(slot / 2) * 28
      : baseBow + (slot / 2) * 28;
  } else {
    distance = slot === 0 ? 0 : Math.ceil(slot / 2) * 28 * (slot % 2 ? 1 : -1);
  }
  return {
    x: midpoint.x - (dy / length) * distance,
    y: midpoint.y + (dx / length) * distance,
  };
}

/** Shared cardinal spline tension for multi-agent automation routes. */
export const ROUTE_TENSION = 0.45;

/** Endpoints clipped clear of agent medallions, threaded through `anchor` for two-agent arcs. */
export function routePathPoints(points: readonly GardenPosition[], anchor: GardenPosition): GardenPosition[] {
  const path = points.length === 1 ? [points[0], anchor] : points;
  if (path.length === 2) {
    const [from, to] = path;
    const dx = to.x - from.x;
    const dy = to.y - from.y;
    const len = Math.hypot(dx, dy);
    if (len > 44) {
      const startTrim = 19 / len;
      const endTrim = points.length === 1 ? 0 : 19 / len;
      const start = { x: from.x + dx * startTrim, y: from.y + dy * startTrim };
      const end = { x: to.x - dx * endTrim, y: to.y - dy * endTrim };
      return points.length === 1 ? [start, end] : [start, anchor, end];
    }
  }
  return [...path];
}

/** Polyline sampling Konva's cardinal tension spline so curved arcs never cull off-chord. */
export function routeVisibilityPolyline(
  points: readonly GardenPosition[],
  anchor: GardenPosition,
  tension = ROUTE_TENSION,
): GardenPosition[] {
  const control = routePathPoints(points, anchor);
  if (points.length < 2 || control.length < 3 || tension === 0) return control;
  const handles: Array<{ left: GardenPosition; right: GardenPosition }> = [];
  for (let i = 1; i < control.length - 1; i += 1) {
    const p0 = control[i - 1], p1 = control[i], p2 = control[i + 1];
    const d01 = Math.hypot(p1.x - p0.x, p1.y - p0.y);
    const d12 = Math.hypot(p2.x - p1.x, p2.y - p1.y);
    const total = d01 + d12 || 1;
    const fa = (tension * d01) / total;
    const fb = (tension * d12) / total;
    handles.push({
      left: { x: p1.x - fa * (p2.x - p0.x), y: p1.y - fa * (p2.y - p0.y) },
      right: { x: p1.x + fb * (p2.x - p0.x), y: p1.y + fb * (p2.y - p0.y) },
    });
  }
  const sampled: GardenPosition[] = [control[0]];
  const quadSample = (a: GardenPosition, b: GardenPosition, c: GardenPosition) => {
    for (let step = 1; step <= 6; step += 1) {
      const t = step / 6;
      const u = 1 - t;
      sampled.push({
        x: u * u * a.x + 2 * u * t * b.x + t * t * c.x,
        y: u * u * a.y + 2 * u * t * b.y + t * t * c.y,
      });
    }
  };
  const cubicSample = (a: GardenPosition, b: GardenPosition, c: GardenPosition, d: GardenPosition) => {
    for (let step = 1; step <= 6; step += 1) {
      const t = step / 6;
      const u = 1 - t;
      sampled.push({
        x: u * u * u * a.x + 3 * u * u * t * b.x + 3 * u * t * t * c.x + t * t * t * d.x,
        y: u * u * u * a.y + 3 * u * u * t * b.y + 3 * u * t * t * c.y + t * t * t * d.y,
      });
    }
  };
  quadSample(control[0], handles[0].left, control[1]);
  for (let i = 1; i < control.length - 2; i += 1) {
    cubicSample(control[i], handles[i - 1].right, handles[i].left, control[i + 1]);
  }
  const lastH = handles[handles.length - 1];
  quadSample(control[control.length - 2], lastH.right, control[control.length - 1]);
  return sampled;
}

/** Associations are location. Missing participants never manufacture a route. */
export function situatedRoutes(inputs: readonly GardenAutomationInput[], agents: readonly GardenAgentUnit[], districts: ReadonlyMap<string, TerrainDistrict>): SituatedRoute[] {
  const byId = new Map(agents.map((unit) => [unit.ref.id, unit.position]));
  const slots = new Map<string, number>();
  return inputs.flatMap((input) => {
    const situated = input as GardenAutomationInput & Partial<Pick<SituatedAutomationInput, "executionAgentIds">>;
    const orderedIds = situated.executionAgentIds?.length ? situated.executionAgentIds : input.agentIds ?? [];
    const ids = orderedIds.filter((id, index) => index === 0 || id !== orderedIds[index - 1]);
    const points = ids.flatMap((id) => byId.has(id) ? [byId.get(id)!] : []);
    if (ids.length > 0 && points.length !== ids.length) return [];
    if (!points.length) {
      const workspace = input.workspacePaths?.map((path) => canvasWorkspaceAnchor(path, districts)).find((point) => point !== undefined);
      if (!workspace) return [];
      points.push(workspace);
    }
    const base = points[0];
    const slotKey = points.map((point) => `${point.x},${point.y}`).join("→");
    const slot = slots.get(slotKey) ?? 0;
    slots.set(slotKey, slot + 1);
    const anchor = points.length === 1 ? radialAttachmentPosition(base, slot) : sharedRouteAnchor(points, slot);
    return [{ input, points, anchor, presentation: automationCanvasPresentation(input, agents, districts) }];
  });
}

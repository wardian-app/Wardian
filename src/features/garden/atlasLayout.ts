import type { AgentTeam } from "../../layout/watchlist/types";
import type { PairActivityEntry } from "../../types";
import { districtCenter, districtId, resolveAgentDistrict } from "./districts";
import { gardenAgentStatusLabel, isActiveAgentStatus } from "./gardenStatus";
import type { GardenPosition } from "./garden.types";
import type { FitTransform, ViewportSize } from "./gardenViewport";
import { basename } from "./terrain";

// Switch on by default at two full plots. The overview remains available below this.
export const ATLAS_THRESHOLD = 96;
export const PITCH = 840;
export const SECTOR_SCALE = 22 / PITCH;
export const SECTOR_PITCH = 5 * PITCH;
export const LABEL_PITCH = 78;
export const sectorAxis = (value: number) => Math.round(value / SECTOR_PITCH) * SECTOR_PITCH;
export const GROUP_SCALE = .26;
export const PERSON_SCALE = .68;
const GROUP_SIZE = 12;
const PLOT_SIZE = GROUP_SIZE * 4;

export type Layer = "Activity" | "Communication" | "Attention" | "Changes";
export interface AtlasAgent {
  id: string;
  label: string;
  role: string;
  status: string;
  folder: string;
  git_worktree_source?: string;
  git_worktree_folder?: string;
}

interface Seat { district: string; index: number }
interface Plan { slots: Map<string, number>; seats: Map<string, Seat> }
export interface AtlasMemory {
  revealSequence?: number;
  plan?: Plan;
  camera?: FitTransform;
  size?: ViewportSize;
  history?: FitTransform[];
  selected?: string;
  layer?: Layer;
}

export interface Member extends GardenPosition {
  id: string;
  label: string;
  status: string;
  role: string;
  district: string;
  plot: string;
  group: number;
  focus: Record<Layer, boolean>;
  peers: Set<string>;
  changes: number;
}

export interface Summary extends GardenPosition {
  members: Member[];
  statuses: Map<string, number>;
  counts: Record<Layer, number>;
}
export interface Plot extends Summary {
  id: string;
  label: string;
  groups: Map<number, Summary>;
}
export interface Atlas {
  plan: Plan;
  plots: Map<string, Plot>;
  members: Map<string, Member>;
  total: Summary;
  tiles: Map<string, Plot[]>;
  sectors: Map<string, Summary>;
  links: [Member, Member][];
  bounds: { left: number; top: number; right: number; bottom: number };
}

function summary(x: number, y: number): Summary {
  return { x, y, members: [], statuses: new Map(),
    counts: { Activity: 0, Attention: 0, Communication: 0, Changes: 0 } };
}

function add(target: Summary, agent: Member) {
  target.members.push(agent);
  target.statuses.set(agent.status, (target.statuses.get(agent.status) ?? 0) + 1);
  for (const layer of Object.keys(agent.focus) as Layer[]) if (agent.focus[layer]) target.counts[layer]++;
}

const tile = (value: number) => Math.floor(value / PITCH);

/**
 * Place the full roster before applying the watchlist mask. Slots are Garden's
 * existing ring cells. Within each district, survivors reserve their seats
 * before newcomers take vacancies. Additional plots grow at the frontier.
 */
export function buildAtlas(agents: readonly AtlasAgent[], teams: readonly AgentTeam[],
  visible: ReadonlySet<string> | undefined, previous?: Plan, cells: Record<string, number> = {},
  pairs: readonly PairActivityEntry[] = [], changes: ReadonlyMap<string, number> = new Map()): Atlas {
  const membership = new Map<string, string[]>();
  const names = new Map(teams.map(team => [team.id, team.name]));
  for (const team of teams) for (const id of team.agentIds) {
    const list = membership.get(id) ?? [];
    list.push(team.id);
    membership.set(id, list);
  }
  const seats = new Map<string, Seat>();
  const slots = new Map(previous?.slots ?? Object.entries(cells));
  const used = new Set(slots.values());
  const taken = new Map<string, Set<number>>();
  const next = new Map<string, number>();
  const rows = agents.map(agent => {
    const key = resolveAgentDistrict(agent, { teamIds: membership.get(agent.id) });
    const district = districtId(key);
    const label = key.tier === "team" ? names.get(key.id) : key.tier === "workspace" ? basename(key.id) : "Commons";
    const occupied = taken.get(district) ?? new Set<number>();
    taken.set(district, occupied);
    const old = previous?.seats.get(agent.id);
    if (old?.district === district) {
      seats.set(agent.id, old);
      occupied.add(old.index);
    }
    return { agent, district, label: label || "Commons", occupied };
  }).sort((a, b) => a.district.localeCompare(b.district) || a.agent.role.localeCompare(b.agent.role) || a.agent.id.localeCompare(b.agent.id));
  const peers = new Map<string, Set<string>>();
  const known = visible ?? new Set(agents.map(agent => agent.id));
  for (const { a, b } of pairs) {
    if (a === b || !known.has(a) || !known.has(b)) continue;
    for (const [id, peer] of [[a, b], [b, a]]) {
      const links = peers.get(id) ?? new Set<string>();
      links.add(peer);
      peers.set(id, links);
    }
  }
  const plots = new Map<string, Plot>();
  const members = new Map<string, Member>();
  const tiles = new Map<string, Plot[]>();
  const sectors = new Map<string, Summary>();
  const total = summary(0, 0);
  const bounds = { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
  let free = 0;
  for (const { agent, district, label, occupied } of rows) {
    let index = seats.get(agent.id)?.index;
    if (index === undefined) {
      index = next.get(district) ?? 0;
      while (occupied.has(index)) index++;
      occupied.add(index);
      next.set(district, index + 1);
      seats.set(agent.id, { district, index });
    }
    const page = Math.floor(index / PLOT_SIZE);
    const id = page ? JSON.stringify([district, page]) : district;
    if (!slots.has(id)) {
      while (used.has(free)) free++;
      slots.set(id, free);
      used.add(free);
    }
    let plot = plots.get(id);
    if (!plot) {
      const { x, y } = districtCenter(slots.get(id)!, { spacing: PITCH });
      plot = { ...summary(x, y), id, label: page ? `${label} · ${page + 1}` : label, groups: new Map() };
      plots.set(id, plot);
      bounds.left = Math.min(bounds.left, x - 380);
      bounds.right = Math.max(bounds.right, x + 380);
      bounds.top = Math.min(bounds.top, y - 380);
      bounds.bottom = Math.max(bounds.bottom, y + 380);
      const key = `${tile(x)},${tile(y)}`;
      const bucket = tiles.get(key) ?? [];
      bucket.push(plot);
      tiles.set(key, bucket);
    }
    if (visible && !visible.has(agent.id)) continue;
    const quadrant = Math.floor(index % PLOT_SIZE / GROUP_SIZE);
    const group = plot.groups.get(quadrant) ?? summary(
      plot.x + (quadrant % 2 ? 160 : -160), plot.y + (quadrant < 2 ? -132 : 132));
    plot.groups.set(quadrant, group);
    const status = gardenAgentStatusLabel(agent.status);
    const contacts = peers.get(agent.id) ?? new Set<string>();
    const count = changes.get(agent.id) ?? 0;
    const member: Member = {
      id: agent.id, label: agent.label, role: agent.role, district: label, status, plot: id, group: quadrant,
      x: group.x + (index % 4 - 1.5) * 72, y: group.y + (Math.floor(index % GROUP_SIZE / 4) - 1) * 80,
      peers: contacts, changes: count,
      focus: { Activity: isActiveAgentStatus(status), Attention: status === "Action Required" || status === "Error",
        Communication: contacts.size > 0, Changes: count > 0 },
    };
    members.set(agent.id, member);
    const sx = sectorAxis(plot.x);
    const sy = sectorAxis(plot.y);
    const sectorKey = `${sx},${sy}`;
    const sector = sectors.get(sectorKey) ?? summary(sx, sy);
    sectors.set(sectorKey, sector);
    for (const level of [group, plot, sector, total]) add(level, member);
  }
  const links: [Member, Member][] = [];
  for (const pair of pairs) {
    const a = members.get(pair.a);
    const b = members.get(pair.b);
    if (a && b && a !== b) links.push([a, b]);
  }
  return { plan: { slots, seats }, members, plots, total, tiles, sectors, links, bounds };
}

/** Enumerate intersecting buckets when zoomed in, never empty acres off-map. */
export function visiblePlots(atlas: Atlas, camera: FitTransform, size: ViewportSize): Iterable<Plot> {
  const { position, scale } = camera;
  const left = tile(-position.x / scale - 420);
  const top = tile(-position.y / scale - 420);
  const right = tile((size.width - position.x) / scale + 420);
  const bottom = tile((size.height - position.y) / scale + 420);
  if ((right - left + 1) * (bottom - top + 1) >= atlas.plots.size) return atlas.plots.values();
  const result: Plot[] = [];
  for (let x = left; x <= right; x++) for (let y = top; y <= bottom; y++) {
    const bucket = atlas.tiles.get(`${x},${y}`);
    if (bucket) result.push(...bucket);
  }
  return result;
}

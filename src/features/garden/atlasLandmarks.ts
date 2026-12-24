import { LABEL_PITCH, PITCH, SECTOR_PITCH, SECTOR_SCALE, sectorAxis, type Atlas, type Layer, type Plot } from "./atlasLayout";
import type { FitTransform, ViewportSize } from "./gardenViewport";

/** Bound per-frame work to two 8×8 grids of geographic representatives.
 * One considers all plots, the other only the leading plot of each district. */
export function landmarkCandidates(atlas: Atlas, layer: Layer): Plot[] {
  const { left, top, right, bottom } = atlas.bounds;
  const bins = new Map<number, Plot>();
  const districts = new Map<string, Plot>();
  const rank = (a: Plot, b: Plot) =>
    Number(b.statuses.has("Error")) - Number(a.statuses.has("Error"))
    || b.counts.Attention - a.counts.Attention
    || b.counts[layer] - a.counts[layer] || b.members.length - a.members.length
    || a.id.localeCompare(b.id);
  const include = (grid: Map<number, Plot>, plot: Plot) => {
    const bin = Math.floor((plot.x - left) * 8 / (right - left))
      + 8 * Math.floor((plot.y - top) * 8 / (bottom - top));
    const prior = grid.get(bin);
    if (!prior || rank(plot, prior) < 0) grid.set(bin, plot);
  };
  for (const plot of atlas.plots.values()) {
    if (!plot.members.length) continue;
    include(bins, plot);
    const name = plot.members[0].district;
    const lead = districts.get(name);
    if (!lead || rank(plot, lead) < 0) districts.set(name, plot);
  }
  // A district spanning many plots gets just one vote in this second pass.
  const leads = new Map<number, Plot>();
  for (const plot of districts.values()) include(leads, plot);
  return [...new Set([...leads.values(), ...bins.values()])].sort(rank);
}

interface Landmark { plot: Plot; x: number; y: number; left: number; top: number; width: number; above: boolean }

/** Pin a short caption to the plot centre. Choose the top priority first,
 * then favour distinct names and spread the remaining pins across the map. */
export function placeLandmarks(candidates: Plot[], camera: FitTransform, size: ViewportSize): Landmark[] {
  const pins: Landmark[] = [];
  if (size.width < 120 || PITCH * camera.scale > LABEL_PITCH) return pins;
  const names = new Set<string>();
  const regions = camera.scale < SECTOR_SCALE;
  const project = (value: number, origin: number, extent: number) => {
    const sector = origin + camera.scale * sectorAxis(value);
    // A rounded sector centre can fall beyond the fitted plot bounds.
    return regions && sector >= 6 && sector <= extent - 6 ? sector : origin + camera.scale * value;
  };
  const offset = regions ? Math.max(30, SECTOR_PITCH * camera.scale / 2) : 34;
  const points = candidates.map(plot => ({
    plot, x: project(plot.x, camera.position.x, size.width),
    y: project(plot.y, camera.position.y, size.height),
    width: Math.min(size.width - 12, Math.max(92, Math.min(192,
      28 + 7 * plot.label.length + (plot.counts.Attention ? 36 : 0)))),
  })).filter(({ x, y }) => x >= 6 && x <= size.width - 6 && y >= 6 && y <= size.height - 6);
  const limit = Math.min(12, Math.max(3, Math.floor(size.width * size.height / 51000)));
  while (pins.length < limit) {
    let best: Landmark | undefined;
    let score = -1;
    for (const point of points) {
      const { x, y, plot } = point;
      const left = Math.max(6, Math.min(x - point.width / 2, size.width - point.width - 6));
      let distance = Infinity;
      for (const pin of pins) distance = Math.min(distance, (x - pin.x) ** 2 + (y - pin.y) ** 2);
      if (distance < 64 ** 2) continue;
      const weight = distance + (names.has(plot.members[0].district) ? 0 : size.width ** 2 + size.height ** 2);
      if (weight <= score) continue;
      for (const above of [true, false]) {
        const top = y - 22 + (above ? -offset : offset);
        if (top < 4 || top + 44 > size.height - 4) continue;
        if (pins.some(pin => left < pin.left + pin.width + 8 && pin.left < left + point.width + 8
          && Math.abs(top - pin.top) < 72)) continue;
        best = { ...point, left, top, above };
        score = weight;
        break;
      }
    }
    if (!best) break;
    pins.push(best);
    names.add(best.plot.members[0].district);
  }
  return pins;
}

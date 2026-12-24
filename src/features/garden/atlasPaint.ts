import { agentMonogram } from "./agentMonogram";
import { GROUP_SCALE, LABEL_PITCH, PERSON_SCALE, PITCH, SECTOR_SCALE, visiblePlots, type Atlas, type Layer, type Member, type Summary } from "./atlasLayout";
import type { GardenPosition } from "./garden.types";
import { gardenAgentStatusColor } from "./gardenStatus";
import type { FitTransform, ViewportSize } from "./gardenViewport";
import { resolveCssVar } from "./resolveColor";
import type { GardenTheme } from "./useGardenTheme";

export interface Mark extends GardenPosition {
  radius: number;
  target: GardenPosition;
  label: string;
  member?: Member;
  scale: number;
}

const turn = Math.PI * 2;
export function levelAt(scale: number) {
  return scale < SECTOR_SCALE ? "Regions" : scale < GROUP_SCALE ? "Districts" : scale < PERSON_SCALE ? "Groups" : "Agents";
}

/** Paint and hit-test the same projected marks. No individual glyphs at overview scale. */
export function paintAtlas(ctx: CanvasRenderingContext2D, theme: GardenTheme, atlas: Atlas,
  camera: FitTransform, size: ViewportSize, layer: Layer, selected?: string): Mark[] {
  const { scale, position } = camera;
  const screen = (point: GardenPosition) => ({ x: point.x * scale + position.x, y: point.y * scale + position.y });
  const marks: Mark[] = [];
  // A dense overview repeats the same few colours across hundreds of arcs.
  // Resolve each token once per paint so a theme change still applies at once.
  const palette = new Map<string, string>();
  const color = (status: string) => {
    const known = palette.get(status);
    if (known !== undefined) return known;
    const ink = resolveCssVar(gardenAgentStatusColor(status));
    palette.set(status, ink);
    return ink;
  };
  const accent = { Activity: color("Processing"), Communication: theme.selection,
    Attention: color("Action Required"), Changes: theme.change.added }[layer];
  const circle = (x: number, y: number, r: number, fill: string, stroke?: string, width = 1) => {
    ctx.beginPath();
    ctx.arc(x, y, r, 0, turn);
    ctx.fillStyle = fill;
    ctx.fill();
    if (stroke) {
      ctx.strokeStyle = stroke;
      ctx.lineWidth = width;
      ctx.stroke();
    }
  };
  const text = (x: number, y: number, value: string, width: number, font = 12, ink = theme.label) => {
    ctx.font = `600 ${font}px ${theme.font}`;
    ctx.fillStyle = ink;
    const cap = Math.floor(width / (font * .62));
    ctx.fillText(value.length > cap ? value.slice(0, Math.max(1, cap - 1)) + "…" : value, x, y, width);
  };
  const medallion = (node: Summary, name: string, extent: number, target: number) => {
    const { x, y } = screen(node);
    const count = node.members.length;
    const focus = node.counts[layer];
    const r = Math.min(36, extent * .24);
    const warnings = node.counts.Attention;
    const error = node.statuses.has("Error");
    ctx.globalAlpha = focus || layer === "Activity" ? 1 : .48;
    circle(x, y, r, theme.elevated, theme.groundBorder);
    let angle = -Math.PI / 2;
    for (const [status, n] of node.statuses) {
      const end = angle + turn * n / count;
      ctx.beginPath();
      ctx.arc(x, y, r, angle, end);
      ctx.strokeStyle = color(status);
      ctx.lineWidth = Math.min(4, r * .28);
      ctx.stroke();
      angle = end;
    }
    if (r >= 11) text(x, y, String(layer === "Activity" ? count : focus), r * 1.64, Math.min(20, r * .76));
    if (extent > LABEL_PITCH && scale >= SECTOR_SCALE) {
      text(x, y - r - 14, name, extent * .83, 12);
      if (extent > 110) {
        const label = layer === "Activity" ? "active" : layer === "Attention" ? "alerts" : layer === "Changes" ? "writers" : "linked";
        text(x, y + r + 15, `${focus} ${label}`, extent * .8, 11, theme.labelMuted);
      }
    }
    ctx.globalAlpha = 1;
    if (warnings) {
      const badge = color(error ? "Error" : "Action Required");
      const bx = x + r * .8, by = y - r * .8;
      circle(bx, by, Math.min(9, r * .46), r < 18 ? badge : theme.elevated, badge, 2);
      if (r >= 18) text(bx, by, String(warnings), 15, 10);
    }
    marks.push({ x, y, radius: Math.min(extent * .48, Math.max(22, r + 22)), target: node,
      label: `${name} · ${count} agents · ${warnings} alerts`, scale: target });
  };
  ctx.clearRect(0, 0, size.width, size.height);
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  const pitch = PITCH * scale;
  if (scale < SECTOR_SCALE) {
    for (const region of atlas.sectors.values()) {
      const { x, y } = screen(region);
      const extent = pitch * 2.5;
      if (x < -extent || y < -extent || x > size.width + extent || y > size.height + extent) continue;
      medallion(region, "Region", pitch * 5, .09);
    }
    return marks;
  }
  const plots = Array.from(visiblePlots(atlas, camera, size)).filter(plot => plot.members.length);
  for (const plot of plots) {
    const { x, y } = screen(plot);
    const radius = pitch * .45;
    circle(x, y, radius, theme.ground, theme.groundBorder);
    if (radius > 38) {
      ctx.setLineDash([2, 5]);
      circle(x, y, radius * .92, theme.groundDir, theme.gridDot);
      ctx.setLineDash([]);
    }
  }
  if (layer === "Communication") {
    ctx.strokeStyle = accent;
    ctx.lineWidth = 1.5;
    ctx.globalAlpha = .55;
    const end = (member: Member) => {
      if (scale >= PERSON_SCALE) return screen(member);
      const plot = atlas.plots.get(member.plot)!;
      return screen(scale < GROUP_SCALE ? plot : plot.groups.get(member.group)!);
    };
    for (const [a, b] of atlas.links) {
      if (selected && selected !== a.id && selected !== b.id) continue;
      const left = end(a), right = end(b);
      if (left.x === right.x && left.y === right.y) continue;
      ctx.beginPath();
      ctx.moveTo(left.x, left.y);
      ctx.quadraticCurveTo((left.x + right.x) / 2, (left.y + right.y) / 2 - 28, right.x, right.y);
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }
  const active = selected ? atlas.members.get(selected) : undefined;
  for (const plot of plots) {
    const origin = screen(plot);
    if (scale < GROUP_SCALE) {
      medallion(plot, plot.label, pitch, .55);
      continue;
    }
    text(origin.x, origin.y - pitch * .36, plot.label, pitch * .5, 14);
    for (const group of plot.groups.values()) {
      if (scale < PERSON_SCALE) {
        const role = group.members[0].role;
        const label = group.members.every(member => member.role === role) ? role : `${group.members.length} agents`;
        medallion(group, label, 250 * scale, 1.35);
        continue;
      }
      for (const member of group.members) {
        const { x, y } = screen(member);
        if (x < -80 || y < -80 || x > size.width + 80 || y > size.height + 80) continue;
        const r = Math.min(30, scale * 20);
        const ink = color(member.status);
        const highlight = member.id === selected || (layer === "Communication" && active?.peers.has(member.id));
        if (highlight) circle(x, y, r + 6, theme.elevated, theme.selection, 2);
        ctx.globalAlpha = layer === "Activity" || member.focus[layer] || highlight ? 1 : .45;
        circle(x, y, r, theme.elevated, ink, member.focus[layer] ? 3.5 : 1.5);
        text(x, y, agentMonogram(member.label), r * 1.55, Math.min(r * .82, 16));
        ctx.globalAlpha = 1;
        if (member.focus.Attention) {
          circle(x + r * .74, y - r * .74, 7, theme.elevated, ink, 2);
          text(x + r * .74, y - r * .74, "!", 10, 10);
        }
        if (scale > .86) text(x, y + r + 15, member.label, 67 * scale);
        if (scale > 1.4) text(x, y + r + 30, member.status, 67 * scale, 11, theme.labelMuted);
        marks.push({ x, y, radius: Math.max(23, r + 9), target: member, member,
          label: `${member.label} · ${member.status}`, scale: 2 });
      }
    }
  }
  return marks;
}

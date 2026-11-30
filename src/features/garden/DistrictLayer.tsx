import { Arc, Circle, Group, Rect, Text } from "react-konva";
import type { TerrainDistrict } from "./terrain";
import { GROUND_INSET_SCALE } from "./terrain";
import type { GardenTheme } from "./useGardenTheme";
import type { DistrictBand, DistrictPopulation } from "./canvasHierarchy";
import { gardenAgentStatusColor } from "./gardenStatus";
import { resolveCssVar } from "./resolveColor";
import { revealBetween } from "./gardenSpatialZoom";
import { pointInCanvasViewport, type CanvasWorldRect } from "./canvasVisibility";
import { districtCountLabel, districtLabel, districtSummaryLabel } from "./canvasLabels";

export function DistrictLayer({ districts, labels, populations, bands, scale, selectedKey, theme, onSelect, onOpen, continuousZoom = false, viewport = null, visibleLabelIds }: {
  /** Shared collision result; omission preserves standalone rendering. */
  visibleLabelIds?: ReadonlySet<string>;
  viewport?: CanvasWorldRect | null;
  districts: ReadonlyMap<string, TerrainDistrict>;
  labels?: ReadonlyMap<string, string>;
  populations?: ReadonlyMap<string, DistrictPopulation>;
  bands?: ReadonlyMap<string, DistrictBand>;
  scale: number;
  continuousZoom?: boolean;
  selectedKey: string | null;
  theme: GardenTheme;
  onSelect: (id: string) => void;
  onOpen: (id: string) => void;
}) {
  return <>{[...districts].map(([id, district]) => {
    if (!pointInCanvasViewport(district.origin, viewport, district.radius)) return null;
    const population = populations?.get(id);
    const habitat = bands?.get(id) === "habitat";
    const labelPosition = { x: district.origin.x, y: district.origin.y - district.radius };
    const labelVisible = pointInCanvasViewport(labelPosition, viewport, 160 / scale);
    const summaryOpacity = continuousZoom ? 1 - revealBetween(district.radius * 2 * scale, 240, 400) : 1;
    const clusterOpacity = continuousZoom ? 1 - revealBetween(district.radius * 2 * scale, 80, 240) : 1;
    const selected = selectedKey === `district:${id}`;
    const headingText = labels?.get(id) ?? (id === "commons" ? "Commons" : id.replace(/^[^:]+:/, ""));
    const showHeading = labelVisible && (!visibleLabelIds || visibleLabelIds.has(districtLabel(id, district, scale, theme.labelSize).id));
    const pillWidth = Math.min(district.radius * 2, Math.max(96, headingText.length * 7.2 + 28) / scale);
    const pillHeight = 18 / scale;
    const parcelHalf = district.radius * GROUND_INSET_SCALE + 4 / scale;
    const totalAgents = population?.agentIds.length ?? 0;
    let arcStart = -90;
    return <Group key={id}>
    <Circle x={district.origin.x} y={district.origin.y} radius={district.radius}
      fill={theme.ground} opacity={0.58} stroke={selected ? theme.selection : theme.groundBorder}
      // As with terrain hairlines, avoid a full-stage buffer copy for translucent ground.
      perfectDrawEnabled={false}
      strokeWidth={(selected ? 2.6 : 1.2) / scale}
      onClick={() => onSelect(id)} onTap={() => onSelect(id)} onDblClick={() => onOpen(id)} />
    {district.radius * scale >= 60 && (
      <Circle x={district.origin.x} y={district.origin.y} radius={Math.max(1, district.radius - 6 / scale)}
        stroke={theme.groundBorder} strokeWidth={0.8 / scale} opacity={0.5}
        listening={false} perfectDrawEnabled={false} />
    )}
    {district.roots.length > 0 && (!continuousZoom || scale > 0.35) && (
      <Rect x={district.origin.x - parcelHalf} y={district.origin.y - parcelHalf}
        width={parcelHalf * 2} height={parcelHalf * 2}
        cornerRadius={12 / scale}
        fill={theme.labelBackdrop} opacity={0.45}
        stroke={theme.groundBorder} strokeWidth={0.85 / scale}
        listening={false} perfectDrawEnabled={false} />
    )}
    {showHeading && (
      <Group onClick={() => onSelect(id)} onTap={() => onSelect(id)} onDblClick={() => onOpen(id)}>
        <Rect x={district.origin.x - pillWidth / 2} y={district.origin.y - district.radius - 3 / scale}
          width={pillWidth} height={pillHeight} cornerRadius={pillHeight / 2}
          fill={theme.elevated} stroke={selected ? theme.selection : theme.groundBorder}
          strokeWidth={(selected ? 1.5 : 1) / scale} perfectDrawEnabled={false} />
        <Text x={district.origin.x - district.radius} y={district.origin.y - district.radius}
          width={district.radius * 2} align="center" text={headingText}
          height={theme.labelSize / scale} wrap="none" ellipsis
          fontSize={theme.labelSize / scale} fontStyle="600" fontFamily={theme.font} fill={theme.label} />
      </Group>
    )}
    {(habitat || continuousZoom) && population && labelVisible && summaryOpacity > 0 && (!visibleLabelIds || visibleLabelIds.has(districtSummaryLabel(id, district, scale, theme.subLabelSize).id)) && <Text opacity={summaryOpacity} x={district.origin.x - 150 / scale} y={district.origin.y - district.radius + 20 / scale}
      width={300 / scale} align="center" text={population.summary} fontSize={theme.subLabelSize / scale}
      height={theme.subLabelSize / scale} wrap="none" ellipsis
      fontFamily={theme.font} fill={theme.labelMuted}
      onClick={() => onSelect(id)} onTap={() => onSelect(id)} onDblClick={() => onOpen(id)} />}
    {habitat && population?.clustered && clusterOpacity > 0 && pointInCanvasViewport(district.origin, viewport, 28 / scale) && <Group opacity={clusterOpacity} name="district-population" id={id} x={district.origin.x} y={district.origin.y}
      onClick={() => onSelect(id)} onTap={() => onSelect(id)} onDblClick={() => onOpen(id)}>
      <Circle radius={22 / scale} fill={theme.elevated} stroke={selected ? theme.selection : theme.groundBorder}
        perfectDrawEnabled={false}
        strokeWidth={1.5 / scale} hitStrokeWidth={4 / scale} />
      {totalAgents > 0 && population.statuses.map((entry) => {
        const angle = (entry.count / totalAgents) * 360;
        const start = arcStart;
        arcStart += angle;
        const gap = population.statuses.length > 1 ? 6 : 0;
        return (
          <Arc key={entry.status} innerRadius={20 / scale} outerRadius={23.5 / scale}
            angle={Math.max(2, angle - gap)} rotation={start + gap / 2}
            fill={resolveCssVar(gardenAgentStatusColor(entry.status))}
            listening={false} perfectDrawEnabled={false} />
        );
      })}
      {(!visibleLabelIds || visibleLabelIds.has(districtCountLabel(id, district, scale, theme.labelSize).id)) && <Text
        x={-20 / scale} y={-7 / scale} width={40 / scale} height={theme.labelSize / scale}
        wrap="none" ellipsis align="center" text={String(population.agentIds.length)}
        fontFamily={theme.font} fontStyle="bold" fontSize={theme.labelSize / scale} fill={theme.label} listening={false} />}
    </Group>}
  </Group>; })}</>;
}

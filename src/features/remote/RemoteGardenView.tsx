import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type RefObject } from "react";
import { Maximize, Minus, Plus } from "lucide-react";
import { agentMonogram } from "../garden/agentMonogram";
import { ATLAS_THRESHOLD } from "../garden/atlasLayout";
import { GardenAtlas } from "../garden/GardenAtlas";
import { agentLabelWidths, districtBand, districtPopulations, WORKSTREAM_MIN_EXTENT, type DistrictPopulation } from "../garden/canvasHierarchy";
import { canvasWorldViewport, pointInCanvasViewport, rectInCanvasViewport } from "../garden/canvasVisibility";
import { COMMONS_DISTRICT_ID } from "../garden/districts";
import type { GardenPosition } from "../garden/garden.types";
import { cameraForBounds, projectBounds } from "../garden/gardenSpatialZoom";
import { gardenAgentStatusColor, gardenAgentStatusLabel } from "../garden/gardenStatus";
import { fitTransform, MAX_SCALE, zoomAt, type FitTransform, type ViewportSize } from "../garden/gardenViewport";
import { basename, type TerrainDistrict } from "../garden/terrain";
import { removeOverlaps } from "../garden/vpsc";
import { projectRemoteGarden, type RemoteGardenMemory } from "./remoteGardenProjection";
import { useGardenTouch } from "./useGardenTouch";
import { useRemoteStore } from "./useRemoteStore";
import "./remote-garden.css";

const TOUCH_TARGET = 44;
const ZOOM_STEP = 1.45;

function populationRing(population: DistrictPopulation): string {
  let start = 0;
  const segments = population.statuses.map(({ status, count }) => {
    const end = start + count / population.agentIds.length * 100;
    const segment = `${gardenAgentStatusColor(status)} ${start}% ${end}%`;
    start = end;
    return segment;
  });
  return `conic-gradient(${segments.join(", ")})`;
}

export function RemoteGardenView({ memory }: { memory: RefObject<RemoteGardenMemory> }) {
  const agents = useRemoteStore(state => state.agents);
  const teams = useRemoteStore(state => state.teams);
  const openAgent = useRemoteStore(state => state.openAgent);
  const [overview, show] = useState(memory.current.overview);
  const large = agents.length >= ATLAS_THRESHOLD;
  const projected = useMemo(() => agents.map(agent => ({
    id: agent.session_id, label: agent.session_name, status: agent.status,
    role: agent.agent_class, folder: agent.workspace,
  })), [agents]);
  const toggle = (next: boolean) => show(memory.current.overview = next);
  useLayoutEffect(() => {
    if (agents.length && memory.current.overview === undefined) show(memory.current.overview = large);
  }, [agents.length, large, memory]);
  if (overview ?? large) return <GardenAtlas remote agents={projected} teams={teams}
    memory={memory.current.atlas ??= {}} onOpen={id => void openAgent(id)}
    onExit={() => toggle(false)} />;
  return <LocalGarden memory={memory} onOverview={() => toggle(true)} />;
}

function LocalGarden({ memory, onOverview }: { memory: RefObject<RemoteGardenMemory>; onOverview: () => void }) {
  const agents = useRemoteStore((state) => state.agents);
  const teams = useRemoteStore((state) => state.teams);
  const openAgent = useRemoteStore((state) => state.openAgent);
  const viewport = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<ViewportSize>({ width: 0, height: 0 });
  const [manual, setManual] = useState(memory.current.camera);
  const { geometry, units } = useMemo(() => projectRemoteGarden(agents, teams, memory.current), [agents, teams, memory]);
  const teamNames = useMemo(() => new Map(teams.map((team) => [`team:${team.id}`, team.name])), [teams]);
  const { districts } = geometry.layout;
  const fit = useMemo(() => fitTransform(geometry.fitPoints, {
    width: size.width - 24, height: size.height - 120,
  }), [geometry, size]);
  const centre = { x: size.width / 2, y: size.height / 2 };
  const transform = useMemo(() => manual && fit ? {
    scale: manual.transform.scale,
    position: {
      x: manual.transform.position.x + (size.width - manual.size.width) / 2,
      y: manual.transform.position.y + (size.height - manual.size.height) / 2,
    },
  } : fit && { scale: fit.scale, position: { x: fit.position.x + 12, y: fit.position.y + 60 } }, [manual, fit, size]);
  const camera = useRef(transform);
  const scale = transform?.scale ?? 1;
  const limits = { min: Math.min(scale, fit?.scale ?? scale), max: MAX_SCALE };

  useLayoutEffect(() => {
    const element = viewport.current;
    if (!element) return;
    const measure = () => setSize({ width: element.clientWidth, height: element.clientHeight });
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => { memory.current.geometry = geometry; }, [geometry, memory]);
  useLayoutEffect(() => { camera.current = transform; }, [transform]);

  const setCamera = (next: FitTransform) => {
    camera.current = next;
    const saved = { transform: next, size };
    memory.current.camera = saved;
    setManual(saved);
  };
  const touch = useGardenTouch(() => camera.current, setCamera, limits);
  const zoom = (factor: number) => {
    if (camera.current) setCamera(zoomAt(centre, camera.current, factor, limits));
  };
  const reset = () => {
    memory.current.camera = undefined;
    setManual(undefined);
  };
  const zoomToDistrict = ({ origin, radius }: TerrainDistrict) => {
    const framed = cameraForBounds({ x: origin.x - radius, y: origin.y - radius, width: radius * 2, height: radius * 2 }, size);
    const workstreamScale = (WORKSTREAM_MIN_EXTENT + 1) / (radius * 2);
    const nextScale = Math.min(MAX_SCALE, Math.max(framed.scale, workstreamScale, scale * 2));
    setCamera({ scale: nextScale, position: { x: centre.x - origin.x * nextScale, y: centre.y - origin.y * nextScale } });
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget || !camera.current) return;
    const pan: Record<string, GardenPosition> = {
      ArrowLeft: { x: 64, y: 0 }, ArrowRight: { x: -64, y: 0 },
      ArrowUp: { x: 0, y: 64 }, ArrowDown: { x: 0, y: -64 },
    };
    const delta = pan[event.key];
    if (delta) {
      const { position, scale } = camera.current;
      setCamera({ scale, position: { x: position.x + delta.x, y: position.y + delta.y } });
    } else if (event.key === "+" || event.key === "=") zoom(ZOOM_STEP);
    else if (event.key === "-") zoom(1 / ZOOM_STEP);
    else if (event.key === "0") reset();
    else return;
    event.preventDefault();
  };

  const populations = useMemo(() => {
    const bands = new Map([...districts].map(([id, district]) => [id, districtBand(district.radius, scale)]));
    return districtPopulations(units, districts, bands, scale, geometry.membership, TOUCH_TARGET);
  },
    [units, districts, scale, geometry.membership]);
  const targets = useMemo(() => {
    const agents = units.filter((unit) => !populations.get(geometry.membership.get(unit.ref.id) ?? "")?.clustered);
    const footprint = TOUCH_TARGET / scale;
    // Keep the desktop positions authoritative. Only the mobile hit targets
    // separate, even when the projection leaves a pair close at maximum zoom.
    const { positions } = removeOverlaps(agents.map(({ ref, position }) => ({
      key: ref.id, position, width: footprint, height: footprint,
    })), { padding: 2 / scale });
    return agents.map((unit) => ({ ...unit, anchor: unit.position, position: positions.get(unit.ref.id) ?? unit.position }));
  }, [units, populations, geometry.membership, scale]);
  const widths = useMemo(() => agentLabelWidths(targets, scale), [targets, scale]);
  const world = transform ? canvasWorldViewport(transform, size) : null;
  const visible = transform ? canvasWorldViewport(transform, size, 0) : null;
  const screenPoint = (point: GardenPosition) => transform && ({
    left: point.x * transform.scale + transform.position.x, top: point.y * transform.scale + transform.position.y,
  });

  return (
    <section className="remote-garden" aria-labelledby="remote-garden-title">
      <div ref={viewport} className="remote-garden-viewport" role="region" aria-label="Garden map"
        aria-description={units.length ? "Use arrow keys to pan, plus or minus to zoom, and zero to fit." : undefined}
        tabIndex={units.length ? 0 : undefined} onKeyDown={onKeyDown} {...touch}>
        {transform && <>
          <div className="remote-garden-world" aria-hidden="true" style={{
            transform: `translate(${transform.position.x}px, ${transform.position.y}px) scale(${scale})`,
          }}>
            {districts.size > 1 && [420, 840, 1260].map((radius) => <div key={radius} className="remote-garden-orbit"
              style={{ left: -radius, top: -radius, width: radius * 2, height: radius * 2 }} />)}
            {[...districts].filter(([, district]) => pointInCanvasViewport(district.origin, world, district.radius)).map(([id, { origin, radius }]) =>
              <div key={id} className="remote-garden-disc" style={{ left: origin.x - radius, top: origin.y - radius, width: radius * 2, height: radius * 2 }} />)}
          </div>
          {geometry.ground.filter((cell) => rectInCanvasViewport(cell.rect, world)).map((cell) => {
            const rect = projectBounds(cell.rect, transform);
            return <div key={`${cell.districtId}:${cell.path}`} className="remote-garden-ground" aria-hidden="true"
              style={{ left: rect.x, top: rect.y, width: rect.width, height: rect.height }}>
              {rect.width >= 84 && rect.height >= 72 && <span>{cell.name}</span>}
            </div>;
          })}
          {[...districts].map(([id, district]) => {
            const { origin, radius } = district;
            const label = teamNames.get(id) ?? (id === COMMONS_DISTRICT_ID ? "Commons" : basename(id.replace(/^[^:]+:/, "")));
            const population = populations.get(id);
            const heading = { x: origin.x, y: origin.y - radius };
            return <div key={id} data-testid="remote-garden-district">
              {pointInCanvasViewport(heading, world) && <span className="remote-garden-district-label"
                style={{ ...screenPoint(heading), maxWidth: Math.max(68, Math.min(160, radius * scale * 2 + 12)) }}>{label}</span>}
              {population?.clustered && pointInCanvasViewport(origin, world) && <button type="button"
                className="remote-garden-population" style={{ ...screenPoint(origin), background: populationRing(population) }}
                tabIndex={pointInCanvasViewport(origin, visible) ? 0 : -1}
                aria-label={`Zoom to ${label}, ${population.summary}`} onClick={() => zoomToDistrict(district)}>
                <span>{population.agentIds.length}</span>
              </button>}
            </div>;
          })}
          {targets.filter((unit) => pointInCanvasViewport(unit.position, world)).map((unit) => {
            const status = gardenAgentStatusLabel(unit.status);
            const dx = (unit.position.x - unit.anchor.x) * scale;
            const dy = (unit.position.y - unit.anchor.y) * scale;
            const distance = Math.hypot(dx, dy);
            return <div key={unit.ref.id}>
              {distance > 20 && <span className="remote-garden-agent-leader" aria-hidden="true"
                style={{ ...screenPoint(unit.anchor), width: distance, transform: `rotate(${Math.atan2(dy, dx)}rad)` }} />}
              <button type="button" className="remote-garden-agent"
                style={{ ...screenPoint(unit.position), "--garden-agent-status": unit.color,
                  "--garden-agent-label-width": `${Math.max(44, widths.get(unit.ref.id) ?? 44)}px` } as CSSProperties}
                tabIndex={pointInCanvasViewport(unit.position, visible) ? 0 : -1}
                aria-label={`${unit.label}, ${status}`} onClick={() => void openAgent(unit.ref.id)}>
                <span className="remote-garden-cell" aria-hidden="true">{agentMonogram(unit.label)}</span>
                <span className="remote-garden-agent-caption" aria-hidden="true">
                  <span>{unit.label}</span>{scale >= 0.85 && <small>{status}</small>}
                </span>
              </button>
            </div>;
          })}
        </>}
      </div>
      <header className="remote-garden-heading">
        <h1 id="remote-garden-title">Garden</h1>
        <button type="button" className="garden-atlas-launch" onClick={onOverview}>Overview</button>
        {units.length > 0 && <p>{units.length} {units.length === 1 ? "agent" : "agents"} · {districts.size} {districts.size === 1 ? "district" : "districts"}</p>}
      </header>
      {units.length === 0 ? <p className="remote-garden-empty" role="status">No agents in this Garden.</p> : (
        <div className="remote-garden-controls" role="group" aria-label="Garden zoom controls">
          <button type="button" aria-label="Zoom out" disabled={!transform || scale <= limits.min} onClick={() => zoom(1 / ZOOM_STEP)}><Minus aria-hidden="true" /></button>
          <button type="button" aria-label="Zoom in" disabled={!transform || scale >= MAX_SCALE} onClick={() => zoom(ZOOM_STEP)}><Plus aria-hidden="true" /></button>
          <button type="button" aria-label="Fit Garden" disabled={!transform} onClick={reset}><Maximize aria-hidden="true" /></button>
        </div>
      )}
    </section>
  );
}

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Activity, ArrowLeft, ArrowUpRight, CircleAlert, GitBranch, Maximize, MessagesSquare, Minus, Plus, Search, X } from "lucide-react";
import type { AgentTeam } from "../../layout/watchlist/types";
import { buildAtlas, type Atlas, type AtlasAgent, type AtlasMemory, type Layer, type Member, type Plot } from "./atlasLayout";
import { levelAt, paintAtlas, type Mark } from "./atlasPaint";
import { landmarkCandidates, placeLandmarks } from "./atlasLandmarks";
import { gardenAgentStatusColor } from "./gardenStatus";
import { useAtlasCamera } from "./useAtlasCamera";
import { useAtlasSignals } from "./useAtlasSignals";
import { useGardenTheme } from "./useGardenTheme";
import type { FitTransform, ViewportSize } from "./gardenViewport";
import { resolveCssVar } from "./resolveColor";
import "./garden-atlas.css";

interface Props {
  agents: readonly AtlasAgent[];
  visible?: ReadonlySet<string>;
  teams: readonly AgentTeam[];
  memory: AtlasMemory;
  cells?: Record<string, number>;
  remote?: boolean;
  onOpen: (id: string) => void;
  onExplore?: (ids: string[], focus?: string) => void;
  onExit?: () => void;
  reveal?: { agent_id: string; sequence: number } | null;
}
const layers = { Activity, Attention: CircleAlert, Communication: MessagesSquare, Changes: GitBranch };
const pageSize = 12;

/** Cache the district field across gestures. Only the viewfinder moves per frame. */
function Locator({ atlas, camera, size }: { atlas: Atlas; camera: FitTransform; size: ViewportSize }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const theme = useGardenTheme();
  const { left, right, top, bottom } = atlas.bounds;
  const scale = 116 / Math.max(right - left, bottom - top);
  const x = 88 - (left + right) * scale / 2, y = 64 - (top + bottom) * scale / 2;
  useLayoutEffect(() => {
    const ctx = ref.current?.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(2, 0, 0, 2, 0, 0);
    ctx.clearRect(0, 0, 176, 128);
    const ink = resolveCssVar(gardenAgentStatusColor("Action Required"));
    for (const plot of atlas.plots.values()) {
      if (!plot.members.length) continue;
      ctx.fillStyle = plot.counts.Attention ? ink : theme.labelMuted;
      ctx.beginPath();
      ctx.arc(x + plot.x * scale, y + plot.y * scale, Math.max(.7, Math.min(9, 250 * scale)), 0, Math.PI * 2);
      ctx.fill();
    }
  }, [atlas, scale, theme, x, y]);
  const ratio = scale / camera.scale;
  return <div className="atlas-locator" aria-hidden="true">
    <canvas ref={ref} width="352" height="256" />
    <span style={{ left: x - camera.position.x * ratio, top: y - camera.position.y * ratio,
      width: size.width * ratio, height: size.height * ratio }} />
  </div>;
}

function description(agent: Member, layer: Layer) {
  if (layer === "Changes") return agent.changes === 1 ? "1 attributed file" : `${agent.changes} attributed files`;
  if (layer === "Communication") return agent.peers.size === 1 ? "1 recent contact" : `${agent.peers.size} recent contacts`;
  return agent.status;
}

/** Shared desktop and paired Garden navigation, with a searchable equivalent for the canvas. */
export function GardenAtlas({ agents, visible, teams, memory, cells, remote = false, onOpen, onExplore, onExit, reveal }: Props) {
  const [layer, setLayer] = useState<Layer>(memory.layer ?? "Activity");
  const [selected, setSelected] = useState(memory.selected);
  const [directory, setDirectory] = useState<"all" | "alerts" | "matches" | "contacts">();
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(0);
  const signals = useAtlasSignals(layer, agents, visible, !remote, selected);
  const atlas = useMemo(() => buildAtlas(agents, teams, visible, memory.plan, cells, signals.pairs, signals.changes),
    [agents, teams, visible, memory, cells, signals.pairs, signals.changes]);
  useLayoutEffect(() => { memory.plan = atlas.plan; }, [memory, atlas]);
  const theme = useGardenTheme();
  const current = selected ? atlas.members.get(selected) : undefined;
  const select = (member?: Member) => {
    setSelected(memory.selected = member?.id);
    setDirectory(undefined);
  };
  const focus = (member: Member) => {
    select(member);
    map.focus(member, 2);
  };
  const activate = (mark?: Mark) => {
    if (mark?.member) select(mark.member);
    else {
      select();
      if (mark) map.focus(mark.target, mark.scale);
    }
  };
  const map = useAtlasCamera(atlas.bounds, memory, activate);
  const { camera, size, canvas, marks } = map;
  const candidates = useMemo(() => landmarkCandidates(atlas, layer), [atlas, layer]);
  const pins = camera && placeLandmarks(candidates, camera, size);
  useEffect(() => {
    if (!reveal || memory.revealSequence === reveal.sequence || !size.width) return;
    const member = atlas.members.get(reveal.agent_id);
    if (!member) return;
    memory.revealSequence = reveal.sequence;
    focus(member);
  });
  useLayoutEffect(() => {
    const element = canvas.current;
    if (!camera || !element || !size.width || !size.height) return;
    const ratio = Math.min(2, window.devicePixelRatio || 1);
    const width = Math.round(size.width * ratio), height = Math.round(size.height * ratio);
    if (element.width !== width || element.height !== height) { element.width = width; element.height = height; }
    const ctx = element.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    marks.current = paintAtlas(ctx, theme, atlas, camera, size, layer, current?.id);
  }, [atlas, camera, size, canvas, marks, theme, layer, current]);

  const openList = (kind: typeof directory) => {
    setDirectory(kind);
    setSearch("");
    setPage(0);
    if (!kind) canvas.current?.focus();
  };
  const results = useMemo(() => {
    if (!directory) return [];
    const term = search.trim().toLowerCase();
    return atlas.total.members.filter(person => {
      if (directory === "alerts" && !person.focus.Attention) return false;
      if (directory === "matches" && !person.focus[layer]) return false;
      if (directory === "contacts" && !current?.peers.has(person.id)) return false;
      return !term || [person.label, person.district, person.role, person.status].some(field => field.toLowerCase().includes(term));
    });
  }, [atlas, search, layer, directory, current]);
  const offset = Math.min(page, Math.max(0, Math.ceil(results.length / pageSize) - 1)) * pageSize;
  const { counts, members } = atlas.total;
  const labels = { Activity: "Active agents", Attention: "Errors and action required",
    Communication: signals.communication, Changes: signals.changesLabel };
  const plot = current && atlas.plots.get(current.plot);
  const ranked = useMemo(() => [...atlas.plots.values()].filter(p => p.counts[layer] > 0)
    .sort((a, b) => b.counts[layer] - a.counts[layer] || a.label.localeCompare(b.label))
    .slice(0, 6), [atlas, layer]);
  const visit = (district: Plot) => {
    select();
    map.focus(district, .55);
  };
  const back = () => {
    if (directory) openList(undefined);
    else if (current && !map.canGoBack) select();
    else { select(); map.back(); }
  };

  return <section className="garden-atlas" aria-label="Garden overview" onKeyDownCapture={event => {
    if (event.key === "Escape") { event.stopPropagation(); back(); }
  }}>
    <header>
      <div className="atlas-heading">
        {onExit && <button onClick={onExit} aria-label="Return to local Garden"
          title="Open local Garden · slower for large rosters"><ArrowLeft /></button>}
        <strong>Garden</strong>
        <span>{members.length.toLocaleString()} {members.length === 1 ? "agent" : "agents"}</span>
      </div>
      <div role="group" aria-label="Map layer" className="atlas-layers">
        {(Object.keys(layers) as Layer[]).map(key => {
          if (remote && (key === "Communication" || key === "Changes")) return null;
          const Icon = layers[key];
          return <button key={key} aria-label={key} aria-pressed={layer === key} title={key}
            onClick={() => { setLayer(memory.layer = key); openList(undefined); }}>
            <Icon /><span>{key}</span>
          </button>;
        })}
      </div>
      <div className="atlas-tools">
        <button aria-label={`Show ${counts.Attention} ${counts.Attention === 1 ? "alert" : "alerts"}`} title="Errors and action required" onClick={() => openList("alerts")}>
          <CircleAlert />{counts.Attention}
        </button>
        <button aria-label="Find agent" title="Find an agent, team or class" onClick={() => openList("all")}><Search /></button>
      </div>
    </header>
    <div className="atlas-stage">
      <aside aria-label="Garden key">
        {camera && atlas.plots.size > 0 && <Locator atlas={atlas} camera={camera} size={size} />}
        <h3>Population</h3>
        <div className="atlas-strip">{[...atlas.total.statuses].map(([status, count]) =>
          <span key={status} style={{ flex: count, background: gardenAgentStatusColor(status) }} />)}</div>
        {[...atlas.total.statuses].map(([status, count]) => <p key={status}>
          <i style={{ background: gardenAgentStatusColor(status) }} />{status}<b>{count.toLocaleString()}</b>
        </p>)}
        <h3>By district</h3>
        <small>{labels[layer]}</small>
        {ranked.map(district => <button key={district.id} onClick={() => visit(district)}>
          <span>{district.label}</span><b>{district.counts[layer]}</b>
        </button>)}
        {!ranked.length && <p>No matches</p>}
        <small>Rings show status. Badges flag errors and requests for action.</small>
      </aside>
      <div className="atlas-map">
      <canvas ref={canvas} tabIndex={0} role="region" aria-label="Garden map"
        aria-description="Arrows pan, plus and minus zoom, zero fits, Escape goes back. Find agent lists every visible agent."
        data-garden-fit={camera && [map.fit.position.x, map.fit.position.y, map.fit.scale].join(",")}
        data-camera={camera && [camera.position.x, camera.position.y, camera.scale].join(",")}
        {...map.handlers} />
      {pins?.map(({ plot: target, left, top, width, x, above }) => {
        const alerts = target.counts.Attention;
        const name = target.members[0].district;
        const label = `${target.label} · ${target.members.length} agents · ${alerts} alerts`;
        return <button key={target.id} type="button" className="atlas-landmark"
          title={label} aria-label={`Zoom to ${label}`} style={{ transform: `translate(${left}px, ${top}px)`, width }}
          onPointerDown={event => map.handlers.onPointerDown(event, () => visit(target))}
          onClick={event => { if (!event.detail) visit(target); }}>
          <span><strong>{name}</strong>{target.label.slice(name.length)}
            {alerts > 0 && <b style={{ color: gardenAgentStatusColor(target.statuses.has("Error") ? "Error" : "Action Required") }}>
              <CircleAlert />{alerts}
            </b>}
          </span>
          <i style={{ left: x - left, top: above ? "100%" : undefined, bottom: above ? undefined : "100%" }} />
        </button>;
      })}
      {!members.length && <p className="atlas-empty">No agents in this view</p>}
      {current && !directory && <div className="atlas-inspector" role="region" aria-label="Selected agent">
        <div>
          <strong>{current.label}</strong>
          <button aria-label="Close selection" onClick={() => { select(); canvas.current?.focus(); }}><X /></button>
        </div>
        <p>{current.district} · {current.role}</p>
        <p><i style={{ background: gardenAgentStatusColor(current.status) }} />{current.status}</p>
        {layer === "Communication" && <button onClick={() => openList("contacts")}>{description(current, layer)}</button>}
        {layer === "Changes" && <p>{description(current, layer)}</p>}
        <div>
          {plot && onExplore && <button onClick={() => onExplore(plot.members.map(m => m.id), current.id)}>Explore</button>}
          <button className="atlas-primary" onClick={() => onOpen(current.id)}>Open agent <ArrowUpRight /></button>
        </div>
      </div>}
      {directory && <div className="atlas-directory" role="region" aria-label="Agent directory">
        <div><strong>{{ all: "Find agent", alerts: "Needs attention", contacts: "Recent contacts", matches: layer }[directory]}</strong>
          <button aria-label="Close directory" onClick={() => openList(undefined)}><X /></button></div>
        <input autoFocus type="search" placeholder="Name, team, class or status" aria-label="Search agents" value={search}
          onChange={event => { setSearch(event.target.value); setPage(0); }} />
        <ul>{results.slice(offset, offset + pageSize).map(agent =>
          <li key={agent.id}><button onClick={() => focus(agent)}>
            <i style={{ background: gardenAgentStatusColor(agent.status) }} />
            <span>{agent.label}<small>{agent.district} · {directory === "matches" ? description(agent, layer) : agent.status}</small></span>
          </button></li>)}</ul>
        <div>
          <button disabled={!offset} onClick={() => setPage(offset / pageSize - 1)}>Previous</button>
          <span role="status">{results.length ? `${offset + 1}–${Math.min(results.length, offset + pageSize)} of ${results.length}` : "No matches"}</span>
          <button disabled={offset + pageSize >= results.length} onClick={() => setPage(offset / pageSize + 1)}>Next</button>
        </div>
      </div>}
      </div>
    </div>
    <footer>
      <button onClick={() => openList("matches")} className="atlas-count"><b>{counts[layer]}</b> <span>{labels[layer]}</span></button>
      <span className="atlas-level">{camera && levelAt(camera.scale)}</span>
      <div role="group" aria-label="Garden zoom controls">
        <button aria-label="Back one level" disabled={!map.canGoBack} onClick={back}><ArrowLeft /></button>
        <button aria-label="Zoom out" disabled={!!camera && camera.scale <= map.fit.scale} onClick={() => map.zoom(.7)}><Minus /></button>
        <span data-testid="garden-zoom-level">{camera && `${Math.round(camera.scale * 100)}%`}</span>
        <button aria-label="Zoom in" disabled={camera?.scale === 4} onClick={() => map.zoom(1 / .7)}><Plus /></button>
        <button aria-label="Fit Garden" onClick={() => { select(); map.reset(); }}><Maximize /></button>
      </div>
    </footer>
  </section>;
}

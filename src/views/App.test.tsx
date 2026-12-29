import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, act, fireEvent, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { EventCallback } from "@tauri-apps/api/event";
import App, { scrollAgentCardWithinOverview } from "./App";
import type {
  AgentConfig,
  AgentClassDefinition,
  AgentClonePreview,
  ChangeReviewLoadResponse,
  ProviderReadiness,
} from "../types";
import type { AgentTelemetry, QueueItem } from "../types";
import { useLayoutStore } from "../store/useLayoutStore";
import { useLibraryStore } from "../store/useLibraryStore";
import { useQueueStore } from "../store/useQueueStore";
import { normalizeQueuePreferences } from "../features/queue/queueFilters";
import { useSettingsStore } from "../store/useSettingsStore";
import { normalizeWatchlistState } from "../layout/watchlist/watchlistUtils";
import type { AgentInteractions, WatchlistPrefs } from "../layout/watchlist/types";
import { ConfirmProvider } from "../components/ConfirmDialog";
import { makeSingleGroupDocument, makeSurface } from "../features/workbench/workbenchTestUtils";
import type { WorkbenchSaveRequest, WorkbenchSaveResult } from "../features/workbench/workbenchPersistence";
import { createCoreWorkbenchSurfaceRegistry } from "../features/workbench/coreSurfaceRegistry";
import type { TelemetryFleet } from "../features/telemetry/telemetryTypes";
import { chatPageInvokeFixture } from "../test/chatPageTestFixture";

// Mock window.matchMedia globally for tests
Object.defineProperty(window, 'matchMedia', {
  writable: true,
  value: vi.fn().mockImplementation(query => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: vi.fn(), // deprecated
    removeListener: vi.fn(), // deprecated
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })),
});

const originalOuterWidth = window.outerWidth;
const originalOuterHeight = window.outerHeight;
const originalInnerWidth = window.innerWidth;
const graphViewFilteredAgentsSpy = vi.hoisted(() => vi.fn());

vi.mock("../features/terminal/AgentTerminal", () => ({
  AgentTerminal: ({
    sessionId,
    onTerminalFocus,
  }: {
    sessionId: string;
    onTerminalFocus?: () => void;
  }) => (
    <div
      data-testid={`terminal-${sessionId}`}
      tabIndex={0}
      onFocus={onTerminalFocus}
    >
      Terminal {sessionId}
    </div>
  )
}));

vi.mock("../features/terminal/UserTerminalPanel", () => ({
  UserTerminalPanel: ({
    selectedWorkspace,
    onHide,
  }: {
    selectedWorkspace: string | null;
    onHide: () => void;
  }) => (
    <div data-testid="user-terminal-panel">
      <button onClick={onHide}>Hide Terminal</button>
      <span data-testid="selected-terminal-workspace">{selectedWorkspace ?? ""}</span>
    </div>
  ),
}));

vi.mock("./GraphView", () => ({
  GraphView: ({
    filteredAgents,
    onOpenAgent,
    revealAgentRequest,
  }: {
    filteredAgents: unknown[];
    onOpenAgent?: (agentId: string) => void;
    revealAgentRequest?: { agent_id: string } | null;
  }) => {
    graphViewFilteredAgentsSpy(filteredAgents);
    return (
      <div data-testid="graph-view" data-reveal-agent={revealAgentRequest?.agent_id ?? ""}>
        <div data-testid="graph-canvas" />
        <button type="button" onClick={() => onOpenAgent?.("agent-1")}>Open graph agent</button>
      </div>
    );
  },
}));

vi.mock("../features/graph/GraphCanvas", () => ({
  GraphCanvas: () => <div data-testid="graph-canvas" />,
}));

// GardenCanvas pulls in react-konva, whose node build requires the native
// `canvas` package that jsdom can't provide. Stub it like GraphCanvas above;
// real canvas behavior is covered by Playwright E2E.
vi.mock("../features/garden/GardenCanvas", () => ({
  GardenCanvas: () => <div data-testid="garden-canvas" />,
}));

// Cast invoke to mock for test control
const mockInvoke = vi.mocked(invoke);
const mockListen = vi.mocked(listen);
const mockGetCurrentWindow = vi.mocked(getCurrentWindow);

// Helper to set up mock return values for the initial load
let currentAgents: AgentConfig[] = [];
let currentWatchlists: unknown = [];
let currentWatchlistPrefs: WatchlistPrefs | null = null;
let currentInteractions: unknown = {};
let currentQueueItems: unknown = [];
let currentQueuePreferences: unknown = {};

const allProvidersReady: ProviderReadiness[] = [
  { provider: "claude", display_name: "Claude", available: true, executable: "claude", reason: null },
  { provider: "codex", display_name: "Codex", available: true, executable: "codex", reason: null },
  { provider: "gemini", display_name: "Gemini", available: true, executable: "gemini", reason: null },
  { provider: "antigravity", display_name: "Antigravity", available: true, executable: "agy", reason: null },
  { provider: "opencode", display_name: "OpenCode", available: true, executable: "opencode", reason: null },
];

function simulateBackendCloneTeamPlacement(sourceAgentId: string, cloneAgentId: string) {
  const state = normalizeWatchlistState(currentWatchlists);
  const sourceTeam = state.teams.find((team) => team.agentIds.includes(sourceAgentId));
  if (!sourceTeam) return;

  currentWatchlists = {
    ...state,
    teams: state.teams
      .map((team) => {
        const withoutClone = team.agentIds.filter((id) => id !== cloneAgentId);
        if (team.id !== sourceTeam.id) return { ...team, agentIds: withoutClone };

        const sourceIndex = withoutClone.indexOf(sourceAgentId);
        if (sourceIndex === -1) return { ...team, agentIds: withoutClone };

        const agentIds = [...withoutClone];
        agentIds.splice(sourceIndex + 1, 0, cloneAgentId);
        return { ...team, agentIds };
      })
      .filter((team) => team.agentIds.length > 0),
  };
}

function setupDefaultMocks(agents: AgentConfig[] = [], classes: AgentClassDefinition[] = []) {
  currentAgents = [...agents];
  currentWatchlists = [];
  currentWatchlistPrefs = null;
  currentInteractions = {};
  currentQueueItems = [];
  currentQueuePreferences = {};
  mockInvoke.mockImplementation(async (cmd: any, args?: any) => {
    switch (cmd) {
      case "get_workbench_boot_config":
        return { safe_mode: false };
      case "load_workbench_state":
        return {
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("overview-surface", {
              surface_type: "agents-overview",
              state: {
                mode: "grid",
                focused_agent_id: null,
                search_query: "",
                status_filter: [],
              },
            }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        };
      case "save_workbench_state":
        return {
          outcome: "saved",
          durable_revision: args?.document?.revision,
          durable_token: `test-durable-${args?.document?.revision}`,
          request_id: args?.request_id,
        };
      case "list_agents":
        return currentAgents;
      case "list_agent_classes":
        return classes;
      case "load_watchlists":
        return currentWatchlists;
      case "save_watchlists":
        currentWatchlists = args?.watchlists;
        return null;
      case "load_watchlist_prefs":
        return currentWatchlistPrefs;
      case "save_watchlist_prefs":
        currentWatchlistPrefs = args?.prefs;
        return null;
      case "load_agent_interactions":
        return currentInteractions;
      case "save_agent_interactions":
        currentInteractions = args?.interactions;
        return null;
      case "load_queue_items":
        return currentQueueItems;
      case "save_queue_items":
        currentQueueItems = args?.items;
        return null;
      case "load_queue_preferences":
        return currentQueuePreferences;
      case "save_queue_preferences":
        currentQueuePreferences = args?.preferences;
        return null;
      // The automation list commands return pages; only `schedule_list` is a
      // bare collection.
      case "automation_list_blueprints":
        return { blueprints: [], truncated: false, next_offset: null };
      case "automation_list_runs":
        return { runs: [], truncated: false, next_offset: null };
      case "schedule_list":
        return [];
      case "pause_agent":
        if (args?.sessionId) {
          currentAgents = currentAgents.map(a => 
            a.session_id === args.sessionId ? { ...a, is_off: true } : a
          );
        }
        return null;
      case "resume_agent":
        if (args?.sessionId) {
          currentAgents = currentAgents.map(a => 
            a.session_id === args.sessionId ? { ...a, is_off: false } : a
          );
        }
        return null;
      case "kill_agent":
        if (args?.sessionId) {
          currentAgents = currentAgents.filter(a => a.session_id !== args.sessionId);
        }
        return null;
      case "clone_agent":
        if (args?.req?.source_session_id) {
          const sourceIndex = currentAgents.findIndex(a => a.session_id === args.req.source_session_id);
          const source = currentAgents[sourceIndex];
          if (source) {
            const clone = {
              ...source,
              session_id: "agent-clone",
              session_name: `${source.session_name}-copy`,
              resume_session: undefined,
              is_off: false,
            };
            currentAgents = [
              ...currentAgents.slice(0, sourceIndex + 1),
              clone,
              ...currentAgents.slice(sourceIndex + 1),
            ];
            simulateBackendCloneTeamPlacement(source.session_id, clone.session_id);
            return clone;
          }
        }
        return currentAgents[currentAgents.length - 1] ?? null;
      case "get_agent_clone_preview": {
        const source = currentAgents.find(a => a.session_id === args?.sourceSessionId);
        return {
          source_session_id: args?.sourceSessionId,
          source_session_name: source?.session_name ?? "Agent",
          suggested_session_name: `${source?.session_name ?? "Agent"}-copy`,
          provider: source?.provider ?? "claude",
          agent_class: source?.agent_class ?? "Coder",
          folder: source?.folder ?? "C:/project",
          files: { name: source?.session_id ?? "agent", path: "", kind: "directory", children: [] },
          default_selected_files: [],
          skills: [],
          default_selected_skills: [],
        } satisfies AgentClonePreview;
      }
      case "list_provider_readiness":
        return allProvidersReady;
      case "get_generated_agent_name":
        return `${args?.agentClass ?? "Generalist"}-alpha`;
      case "spawn_agent": {
        const agent: AgentConfig = {
          session_id: "spawned-agent",
          session_name: args?.req?.sessionName || "Spawned",
          agent_class: args?.req?.agentClass || "Generalist",
          folder: args?.req?.folder || "",
          is_off: false,
          provider: args?.req?.configOverride?.provider ?? "claude",
        };
        currentAgents = [agent, ...currentAgents];
        return agent;
      }
      case "reorder_agents": {
        const order = Array.isArray(args?.sessionIds) ? args.sessionIds : [];
        const byId = new Map(currentAgents.map((agent) => [agent.session_id, agent]));
        currentAgents = order
          .map((id: string) => byId.get(id))
          .filter((agent: AgentConfig | undefined): agent is AgentConfig => Boolean(agent));
        return null;
      }
      case "get_agent_metrics":
        return [];
      case "attach_agent_pty":
        return null;
      case "resize_agent_terminal":
        return null;
      case "list_automations":
        return [];
      case "list_scheduled_runs":
        return [];
      case "get_library_tree":
        return { type: "Folder", path: "", name: "Root", children: [] };
      case "list_deployed_skills":
        return [];
      case "load_automation_library":
        return { folders: [], rootAutomationIds: [] };
      case "load_app_settings":
        return {
          theme: "system",
          auto_patch_gemini: false,
          terminal_font_size: 14,
          terminal_font_family: null,
          grid_card_display_mode: "terminal",
          watchlist_new_agent_position: "top",
        };
      case "load_shell_settings":
        return {
          shell_id: "auto",
          custom_executable: null,
          custom_args: null,
          agent_session_persistence: "resume",
          default_provider: "auto",
          default_workspace: "C:/projects/wardian",
          codex_runtime_policy: {
            sandbox_mode: "workspace-write",
            approval_policy: "on-request",
            full_auto: false,
            trust_workspaces: false,
          },
        };
      case "list_available_shells":
        return [];
      case "save_shell_settings":
        return args?.settings;
      case "run_gemini_patch":
        return "ok";
      default:
        return null;
    }
  });
  mockListen.mockImplementation(() => Promise.resolve(() => {}));
}

describe("Agents overview scroll ownership", () => {
  const bounds = (top: number, height: number): DOMRect => ({
    x: 0, y: top, top, left: 0, right: 600, bottom: top + height,
    width: 600, height, toJSON: () => ({}),
  });
  const fixture = ({ scrollTop, cardTop, scrollHeight, cardHeight = 80 }: {
    scrollTop: number; cardTop: number; scrollHeight: number; cardHeight?: number;
  }, ownerDocument = document) => {
    const pane = ownerDocument.createElement("div");
    const otherOverview = ownerDocument.createElement("div");
    const overview = ownerDocument.createElement("div");
    const card = ownerDocument.createElement("div");
    otherOverview.dataset.testid = "agents-overview-container";
    overview.dataset.testid = "agents-overview-container";
    card.id = "agent-card-agent-far";
    pane.append(otherOverview, overview);
    overview.append(card);
    ownerDocument.body.append(pane);
    pane.scrollTop = 37;
    pane.scrollTo = vi.fn();
    pane.scrollIntoView = vi.fn();
    card.scrollIntoView = vi.fn();
    otherOverview.scrollTo = vi.fn();
    overview.scrollTop = scrollTop;
    overview.style.scrollBehavior = "smooth";
    Object.defineProperties(overview, {
      clientHeight: { value: 300, configurable: true },
      scrollHeight: { value: scrollHeight, configurable: true },
    });
    overview.getBoundingClientRect = () => bounds(100, 300);
    card.getBoundingClientRect = () => bounds(cardTop, cardHeight);
    overview.scrollTo = vi.fn();
    return { pane, otherOverview, overview, card };
  };

  it.each([
    { selection: "a nearby visible card", scrollTop: 400, cardTop: 240, scrollHeight: 1_200, top: 430 },
    { selection: "an offscreen card", scrollTop: 400, cardTop: 650, scrollHeight: 1_200, top: 840 },
    { selection: "a distant card below", scrollTop: 0, cardTop: 5_000, scrollHeight: 8_000, top: 4_790 },
    { selection: "a distant card above", scrollTop: 5_000, cardTop: -4_300, scrollHeight: 8_000, top: 490 },
    { selection: "a card at the top edge", scrollTop: 0, cardTop: 100, scrollHeight: 1_200, top: 0 },
    { selection: "a card at the bottom edge", scrollTop: 400, cardTop: 800, scrollHeight: 1_200, top: 900 },
    { selection: "a card in a non-overflowing view", scrollTop: 0, cardTop: 150, scrollHeight: 200, top: 0 },
    { selection: "a card taller than the viewport", scrollTop: 400, cardTop: 650, scrollHeight: 1_600, cardHeight: 600, top: 1_100 },
  ])("immediately centers $selection using only its overview viewport", (scenario) => {
    const { pane, otherOverview, overview, card } = fixture(scenario);
    const pageScroll = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
    try {
      expect(scrollAgentCardWithinOverview("agent-far")).toBe(true);
      expect(overview.scrollTo).toHaveBeenCalledExactlyOnceWith({ top: scenario.top, behavior: "instant" });
      expect(overview.style.scrollBehavior).toBe("smooth");
      expect(pane.scrollTop).toBe(37);
      expect(pane.scrollTo).not.toHaveBeenCalled();
      expect(pane.scrollIntoView).not.toHaveBeenCalled();
      expect(card.scrollIntoView).not.toHaveBeenCalled();
      expect(otherOverview.scrollTo).not.toHaveBeenCalled();
      expect(pageScroll).not.toHaveBeenCalled();
    } finally {
      pane.remove();
      pageScroll.mockRestore();
    }
  });

  it("clamps the scrollTop fallback within the supplied owner document", () => {
    const ownerDocument = document.implementation.createHTMLDocument();
    const { pane, otherOverview, overview, card } = fixture({
      scrollTop: 400, cardTop: 800, scrollHeight: 1_200,
    }, ownerDocument);
    Object.defineProperty(overview, "scrollTo", { configurable: true, value: undefined });
    try {
      expect(scrollAgentCardWithinOverview("agent-far", ownerDocument)).toBe(true);
      expect(overview.scrollTop).toBe(900);
      expect(pane.scrollTop).toBe(37);
      expect(pane.scrollTo).not.toHaveBeenCalled();
      expect(card.scrollIntoView).not.toHaveBeenCalled();
      expect(otherOverview.scrollTo).not.toHaveBeenCalled();
    } finally { pane.remove(); }
  });

  it("does nothing for missing cards or cards outside any Agents overview", () => {
    const { pane, overview, card } = fixture({ scrollTop: 400, cardTop: 650, scrollHeight: 1_200 });
    pane.append(card);
    const pageScroll = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
    try {
      expect(scrollAgentCardWithinOverview("missing-agent")).toBe(false);
      expect(scrollAgentCardWithinOverview("agent-far")).toBe(false);
      expect(overview.scrollTo).not.toHaveBeenCalled();
      expect(pane.scrollTo).not.toHaveBeenCalled();
      expect(card.scrollIntoView).not.toHaveBeenCalled();
      expect(pageScroll).not.toHaveBeenCalled();
      expect(pane.scrollTop).toBe(37);
    } finally {
      pane.remove();
      pageScroll.mockRestore();
    }
  });
});

function setupDefaultMocksWithWatchlists(
  agents: AgentConfig[],
  classes: AgentClassDefinition[],
  watchlists: unknown,
) {
  setupDefaultMocks(agents, classes);
  currentWatchlists = watchlists;
}

function setupDefaultMocksWithWatchlistState(
  agents: AgentConfig[],
  classes: AgentClassDefinition[],
  watchlists: unknown,
  prefs: WatchlistPrefs,
) {
  setupDefaultMocksWithWatchlists(agents, classes, watchlists);
  currentWatchlistPrefs = prefs;
}

function setupDefaultMocksWithInteractions(
  agents: AgentConfig[],
  classes: AgentClassDefinition[],
  interactions: unknown,
) {
  setupDefaultMocks(agents, classes);
  currentInteractions = interactions;
}

function captureAgentMetricsListener() {
  let metricsListener: EventCallback<AgentTelemetry[]> | null = null;
  mockListen.mockImplementation((eventName, handler) => {
    if (eventName === "agent-metrics") {
      metricsListener = handler as EventCallback<AgentTelemetry[]>;
    }
    return Promise.resolve(() => {});
  });
  return (payload: AgentTelemetry[]) => {
    metricsListener?.({ event: "agent-metrics", id: 0, payload });
  };
}

function captureLibraryChangedListener() {
  let libraryListener: EventCallback<{ library_type: string }> | null = null;
  mockListen.mockImplementation((eventName, handler) => {
    if (eventName === "library-changed") {
      libraryListener = handler as EventCallback<{ library_type: string }>;
    }
    return Promise.resolve(() => {});
  });
  return (payload: { library_type: string }) => {
    libraryListener?.({ event: "library-changed", id: 0, payload });
  };
}

function captureQueueAgentListeners() {
  let jsonListener: EventCallback<{ session_id: string; data: Record<string, unknown> }> | null = null;
  let statusListener: EventCallback<{ session_id: string; current_status: string }> | null = null;
  type TurnCompletionPayload = {
    session_id: string;
    agent_name?: string;
    inbox_item?: QueueItem;
  };
  let turnCompletionListener: EventCallback<TurnCompletionPayload> | null = null;
  mockListen.mockImplementation((eventName, handler) => {
    if (eventName === "agent-json-event") {
      jsonListener = handler as EventCallback<{ session_id: string; data: Record<string, unknown> }>;
    }
    if (eventName === "agent-status-updated") {
      statusListener = handler as EventCallback<{ session_id: string; current_status: string }>;
    }
    if (eventName === "agent-turn-completed") {
      turnCompletionListener = handler as EventCallback<TurnCompletionPayload>;
    }
    return Promise.resolve(() => {});
  });
  return {
    emitJson(payload: { session_id: string; data: Record<string, unknown> }) {
      jsonListener?.({ event: "agent-json-event", id: 0, payload });
    },
    emitStatus(payload: { session_id: string; current_status: string }) {
      statusListener?.({ event: "agent-status-updated", id: 0, payload });
    },
    emitTurnCompletion(payload: TurnCompletionPayload) {
      turnCompletionListener?.({ event: "agent-turn-completed", id: 0, payload });
    },
  };
}

async function openWorkbenchSurface(surfaceType: string) {
  const dialog = await openWorkbenchLauncher();
  const option = dialog.querySelector<HTMLElement>(
    `[role="option"][data-surface-type="${surfaceType}"]`,
  );
  if (!option) throw new Error(`Workbench launcher option not found: ${surfaceType}`);
  fireEvent.click(option);
}

async function openWorkbenchLauncher() {
  fireEvent.keyDown(screen.getByRole("tab", { selected: true }), {
    key: "p",
    ctrlKey: true,
  });
  return screen.findByRole("dialog", { name: "Open Surface" });
}

const defaultClasses: AgentClassDefinition[] = [
  { name: "Coder", description: "Writes code", is_default: true },
  { name: "Architect", description: "Designs systems", is_default: true },
];

const customClasses: AgentClassDefinition[] = [
  { name: "DevOps", description: "Manages CI/CD", is_default: false },
];

const sampleAgents: AgentConfig[] = [
  { session_id: "agent-1", session_name: "Alpha", agent_class: "Coder", folder: "C:/project", is_off: false },
  { session_id: "agent-2", session_name: "Beta", agent_class: "Architect", folder: "C:/other", is_off: false },
  { session_id: "agent-3", session_name: "Gamma", agent_class: "DevOps", folder: "/tmp", is_off: false },
];

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  useLayoutStore.getState().resetLayout();
  useSettingsStore.setState({
    settingsOpen: false,
    theme: "system",
    autoPatchGemini: false,
    terminalFontSize: 14,
    terminalFontFamily: "",
    titlebarTelemetryVisible: false,
    externalEditor: "system",
    externalEditorCustomExecutable: "",
    fileOpenActions: { text: "wardian", image: "wardian", pdf: "wardian" },
    workbenchNewTabAction: "home",
    app_settings_loaded: false,
  });
  useQueueStore.setState({
    items: [],
    _agentBuffers: {},
    _automationLastOutput: {},
    preferences: normalizeQueuePreferences({}),
  });
  delete (window as { __TAURI__?: unknown; __TAURI_INTERNALS__?: unknown }).__TAURI__;
  delete (window as { __TAURI__?: unknown; __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  document.documentElement.style.removeProperty("--wardian-native-window-width");
  document.documentElement.style.removeProperty("--wardian-native-window-height");
  // Mock window.confirm
  window.confirm = vi.fn(() => true);
});

describe("Workbench persistence boot integration", () => {
  it("renders a restored Files resource through the workbench branch while its launcher stays reserved", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("files-surface", {
              surface_type: "files",
              resource_key: "file:C:/work/report.txt",
              state: {
                resource_kind: "file",
                mode: "preview",
                transient_preview: false,
                review_drawer_open: false,
                selected_version_id: null,
                optional_checkpoint_id: null,
              },
            }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "files-durable-zero",
        });
      }
      if (command === "open_file_resource") {
        return Promise.resolve({
          resource_id: "file:C:/work/report.txt",
          subscription_id: "subscription-files-app",
          revision: 1,
          descriptor: {
            schema: 1,
            canonical_path: "C:/work/report.txt",
            display_name: "report.txt",
            extension: "txt",
            mime_type: "text/plain",
            encoding: "utf-8",
            renderer_kind: "text",
            size_bytes: 12,
            line_count: 1,
            content_hash: "sha256:report",
            modified_at_ms: 1,
            capabilities: {
              preview: true,
              changes: false,
              draft: false,
              stream: false,
            },
            unavailable_reason: null,
          },
        });
      }
      if (command === "read_file_resource_text") {
        return Promise.resolve({
          schema: 1,
          resource_id: "file:C:/work/report.txt",
          revision: 1,
          text: "restored file",
        });
      }
      if (command === "list_file_recoveries") return Promise.resolve([]);
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);

    const filesSurface = await screen.findByTestId("files-surface");
    expect(filesSurface.querySelector(".files-breadcrumb")).toHaveTextContent("report.txt");
    expect(within(filesSurface).queryByRole("tablist", { name: "File mode" })).toBeNull();
    expect(mockInvoke).toHaveBeenCalledWith("open_file_resource", {
      request: {
        path: "C:/work/report.txt",
        agent_id: null,
        user_file_capability_id: null,
      },
    });

    expect(await openWorkbenchLauncher()).toBeInTheDocument();
    expect(document.querySelector('[role="option"][data-surface-type="files"]'))
      .toBeNull();
  });

  it("holds a CLI browser open until the durable workbench document has loaded", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    let completeLoad: (() => void) | null = null;
    const loadGate = new Promise<void>((resolve) => { completeLoad = resolve; });
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return loadGate.then(() => ({
          source: "primary",
          document: makeSingleGroupDocument([]),
          notice: null,
          durable_revision: 0,
          durable_token: "browser-gate-durable-zero",
        }));
      }
      if (command === "pending_browser_surface_opens") {
        return Promise.resolve([{
          browser_id: "b-startup",
          short_ref: "browser:1",
          url: "https://example.com/",
          title: "Example",
          load_state: "complete",
          viewport: { width: 1000, height: 500 },
          engine: "edge",
          console_error_count: 0,
          network_failure_count: 0,
        }]);
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);

    // Surfacing into the provisional document would acknowledge the open and
    // then lose it, because loading replaces the working document outright.
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("load_workbench_state", undefined));
    expect(mockInvoke).not.toHaveBeenCalledWith("pending_browser_surface_opens");

    await act(async () => {
      completeLoad?.();
      await loadGate;
    });

    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("pending_browser_surface_opens"),
    );
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("ack_browser_surface_open", { browserId: "b-startup" }),
    );
  });

  it("pins an existing transient Files preview when Ctrl/Cmd-clicking a Markdown link", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    // Keep this fixture on the current schema so the assertion covers link-driven
    // tab opening, not the independent legacy presentation migration lifecycle.
    const fileState = (transientPreview: boolean) => ({
      resource_kind: "file" as const,
      transient_preview: transientPreview,
      presentation: "rendered" as const,
      comparison_open: false,
      comparison_layout_preference: "auto" as const,
      comparison_baseline: null,
      review_drawer_open: false,
      selected_version_id: null,
      optional_checkpoint_id: null,
    });
    const sourcePath = "C:/work/docs/readme.md";
    const targetPath = "C:/work/linked.md";
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("linked-preview", {
              surface_type: "files",
              resource_key: `file:${targetPath}`,
              state_schema_version: 2,
              state: fileState(true),
            }),
            makeSurface("markdown-source", {
              surface_type: "files",
              resource_key: `file:${sourcePath}`,
              state_schema_version: 2,
              state: fileState(false),
            }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "files-link-durable-zero",
        });
      }
      if (command === "open_file_resource") {
        const path = (args as { request?: { path?: string } } | undefined)?.request?.path ?? sourcePath;
        const markdown = path === sourcePath;
        return Promise.resolve({
          resource_id: `file:${path}`,
          subscription_id: `subscription:${path}`,
          revision: 1,
          descriptor: {
            schema: 1,
            canonical_path: path,
            display_name: path.split("/").pop(),
            extension: markdown ? "md" : "txt",
            mime_type: markdown ? "text/markdown" : "text/plain",
            encoding: "utf-8",
            renderer_kind: markdown ? "markdown" : "text",
            size_bytes: 32,
            line_count: 1,
            content_hash: `sha256:${path}`,
            modified_at_ms: 1,
            capabilities: { preview: true, changes: false, draft: false, stream: false },
            unavailable_reason: null,
          },
        });
      }
      if (command === "read_file_resource_text") {
        const resourceId = (
          args as { request?: { resource_id?: string } } | undefined
        )?.request?.resource_id ?? `file:${sourcePath}`;
        return Promise.resolve({
          schema: 1,
          resource_id: resourceId,
          revision: 1,
          text: resourceId === `file:${sourcePath}`
            ? "[Open linked preview](../linked.md)"
            : "linked file",
        });
      }
      if (command === "list_file_recoveries") return Promise.resolve([]);
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);

    fireEvent.click(await screen.findByRole(
      "link",
      { name: "Open linked preview" },
      { timeout: 10_000 },
    ), { ctrlKey: true });
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter(([command]) => command === "save_workbench_state");
      const latest = saves[saves.length - 1]?.[1] as {
        document?: ReturnType<typeof makeSingleGroupDocument>;
      } | undefined;
      expect(latest?.document?.surfaces["linked-preview"]?.state)
        .toMatchObject({ transient_preview: false });
    }, { timeout: 5_000 });
  }, 20_000);

  it("routes Files Markdown links through the selected family preference", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    // Keep this fixture on the current schema so the assertion covers link-driven
    // tab opening, not the independent legacy presentation migration lifecycle.
    const fileState = (transientPreview: boolean) => ({
      resource_kind: "file" as const,
      transient_preview: transientPreview,
      presentation: "rendered" as const,
      comparison_open: false,
      comparison_layout_preference: "auto" as const,
      comparison_baseline: null,
      review_drawer_open: false,
      selected_version_id: null,
      optional_checkpoint_id: null,
    });
    const sourcePath = "C:/work/docs/readme.md";
    const targetPath = "C:/work/linked.md";
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("linked-preview", {
              surface_type: "files",
              resource_key: `file:${targetPath}`,
              state_schema_version: 2,
              state: fileState(true),
            }),
            makeSurface("markdown-source", {
              surface_type: "files",
              resource_key: `file:${sourcePath}`,
              state_schema_version: 2,
              state: fileState(false),
            }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "files-link-durable-zero",
        });
      }
      if (command === "open_file_resource") {
        const path = (args as { request?: { path?: string } } | undefined)?.request?.path ?? sourcePath;
        const markdown = path === sourcePath;
        return Promise.resolve({
          resource_id: `file:${path}`,
          subscription_id: `subscription:${path}`,
          revision: 1,
          descriptor: {
            schema: 1,
            canonical_path: path,
            display_name: path.split("/").pop(),
            extension: markdown ? "md" : "txt",
            mime_type: markdown ? "text/markdown" : "text/plain",
            encoding: "utf-8",
            renderer_kind: markdown ? "markdown" : "text",
            size_bytes: 32,
            line_count: 1,
            content_hash: `sha256:${path}`,
            modified_at_ms: 1,
            capabilities: { preview: true, changes: false, draft: false, stream: false },
            unavailable_reason: null,
          },
        });
      }
      if (command === "read_file_resource_text") {
        const resourceId = (
          args as { request?: { resource_id?: string } } | undefined
        )?.request?.resource_id ?? `file:${sourcePath}`;
        return Promise.resolve({
          schema: 1,
          resource_id: resourceId,
          revision: 1,
          text: resourceId === `file:${sourcePath}`
            ? "[Open linked preview](../linked.md)"
            : "linked file",
        });
      }
      if (command === "list_file_recoveries") return Promise.resolve([]);
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);

    await waitFor(() => {
      expect(useSettingsStore.getState().app_settings_loaded).toBe(true);
    });
    useSettingsStore.setState({
      fileOpenActions: { text: "external", image: "wardian", pdf: "wardian" },
      externalEditor: "vscode",
      externalEditorCustomExecutable: "",
    });

    fireEvent.click(await screen.findByRole(
      "link",
      { name: "Open linked preview" },
      { timeout: 10_000 },
    ));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_in_external_editor", {
        path: targetPath,
        editor: {
          external_editor: "vscode",
          external_editor_custom_executable: null,
        },
      });
    }, { timeout: 5_000 });
  }, 20_000);

  it("boots the canonical workbench and migrates legacy layout state", async () => {
    setupDefaultMocks([], defaultClasses);
    localStorage.setItem("wardian-layout", "legacy-layout-bytes");
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "default",
          document: makeSingleGroupDocument(),
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByText("No Active Instances");

    expect(mockInvoke).toHaveBeenCalledWith("get_workbench_boot_config", undefined);
    expect(mockInvoke).toHaveBeenCalledWith("load_workbench_state", undefined);
    expect(screen.getByTestId("workbench-host")).toBeInTheDocument();
    expect(screen.queryByTestId("titlebar-center")).not.toBeInTheDocument();
    const topHeaderDragRegion = document.querySelector<HTMLElement>(
      ".dv-void-container[data-tauri-drag-region]",
    );
    expect(topHeaderDragRegion).not.toBeNull();
    expect(topHeaderDragRegion && within(topHeaderDragRegion).queryByRole("button"))
      .not.toBeInTheDocument();
    const cycle = new KeyboardEvent("keydown", {
      key: "Tab",
      ctrlKey: true,
      cancelable: true,
    });
    window.dispatchEvent(cycle);
    expect(cycle.defaultPrevented).toBe(false);
    expect(screen.getByTestId("sidebar-icon-rail")).toBeInTheDocument();
  });

  it("composes stable shell regions around one shared agent subscription path", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);

    render(<App />);
    const shell = await screen.findByTestId("app-shell");

    expect(shell.querySelector("main")).not.toBeNull();
    expect(screen.getByTestId("sidebar-icon-rail")).toBeInTheDocument();
    for (const eventName of [
      "agent-json-event",
      "agents-updated",
      "agent-metrics",
      "app-metrics",
      "agent-status-updated",
    ]) {
      expect(mockListen.mock.calls.filter(([name]) => name === eventName)).toHaveLength(1);
    }
  });

  it("keeps routine save progress internal while ordinary navigation remains usable", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    let finishSave!: (result: WorkbenchSaveResult) => void;
    const pendingSave = new Promise<WorkbenchSaveResult>((resolve) => { finishSave = resolve; });
    mockInvoke.mockImplementation((command, args) => {
      if (command === "save_workbench_state") return pendingSave;
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });
    render(<App />);
    await screen.findByTestId("agents-overview-surface");
    act(() => { useLibraryStore.getState().openLibraryAt("skills"); });
    await screen.findByTestId("library-surface");
    await waitFor(() => expect(mockInvoke.mock.calls.some(([command]) =>
      command === "save_workbench_state")).toBe(true));
    const routineNotice = screen.queryByTestId("workbench-persistence-notice")?.textContent ?? null;
    const request = mockInvoke.mock.calls.find(([command]) => command === "save_workbench_state")?.[1] as WorkbenchSaveRequest;
    try {
      const agentsTab = screen.getByRole("tab", { name: "Agents" });
      fireEvent.pointerDown(agentsTab);
      fireEvent.mouseDown(agentsTab);
      fireEvent.click(agentsTab);
      expect(await screen.findByTestId("agents-overview-surface")).toBeInTheDocument();
      await waitFor(() => expect(agentsTab).toHaveAttribute("aria-selected", "true"));
    } finally {
      // Settle the save even when a preceding navigation assertion fails.
      await act(async () => {
        finishSave({
          outcome: "saved",
          durable_revision: request.document.revision,
          durable_token: "completed-save-token",
          request_id: request.request_id,
        });
        await pendingSave;
      });
    }
    expect(routineNotice).toBeNull();
  });

  it("keeps actionable workbench save errors visible", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "save_workbench_state") return Promise.reject(new Error("Controlled disk write failure"));
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });
    render(<App />);
    await screen.findByTestId("agents-overview-surface");
    act(() => { useLibraryStore.getState().openLibraryAt("skills"); });
    await waitFor(() => expect(screen.getByTestId("workbench-persistence-notice"))
      .toHaveTextContent("Controlled disk write failure"));
  });

  it("shows nonblocking recovery and backend safe-mode state", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "get_workbench_boot_config") return Promise.resolve({ safe_mode: true });
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "backup",
          document: makeSingleGroupDocument([
            makeSurface("overview-surface", {
              surface_type: "agents-overview",
              state: {
                mode: "auto",
                focused_agent_id: null,
                search_query: "",
                status_filter: [],
              },
            }),
          ]),
          notice: "Recovered the workbench from backup.",
          durable_revision: 0,
          durable_token: "opaque-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);

    const notice = await screen.findByTestId("workbench-persistence-notice");
    expect(notice).toHaveTextContent("Recovered the workbench from backup.");
    expect(notice).toHaveTextContent("Workbench safe mode is active");
    expect(notice).toHaveAttribute("role", "status");
    expect(screen.getByTestId("app-shell")).toBeInTheDocument();
    expect(screen.getByTestId("workbench-host")).toBeInTheDocument();
    expect(screen.queryByTestId("titlebar-center")).not.toBeInTheDocument();
    expect(document.querySelector(".wardian-workbench-safe-void"))
      .toHaveAttribute("data-tauri-drag-region");
    const flaggedLegacyCycle = new KeyboardEvent("keydown", {
      key: "Tab",
      ctrlKey: true,
      cancelable: true,
    });
    window.dispatchEvent(flaggedLegacyCycle);
    expect(flaggedLegacyCycle.defaultPrevented).toBe(false);
    expect(document.querySelector('[data-safe-mode="true"]')).not.toBeNull();
    expect(screen.getAllByTestId("workbench-group")).toHaveLength(1);
    expect(screen.getAllByText("Grid").length).toBeGreaterThanOrEqual(1);
    const overviewSurface = await screen.findByTestId("agents-overview-surface");
    const gridMode = within(overviewSurface).getByRole("button", { name: "Grid" });
    fireEvent.click(gridMode);
    await waitFor(() => expect(gridMode).toHaveAttribute("aria-pressed", "true"));

    const overviewTab = screen.getByRole("tab", { name: "Agents" });
    fireEvent.click(screen.getByTestId("sidebar-tab-automations"));
    expect(overviewTab).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByTestId("automations-surface")).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Monitor" }));
    expect(await screen.findByTestId("automations-surface")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("tab", { name: "Automations" }))
      .toHaveAttribute("aria-selected", "true"));

    act(() => {
      useLibraryStore.getState().openLibraryAt("skills");
    });
    expect(await screen.findByTestId("library-surface")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("tab", { name: "Library" }))
      .toHaveAttribute("aria-selected", "true"));

    expect(await openWorkbenchLauncher()).toBeInTheDocument();
    for (const surfaceType of [
      "agents-overview",
      "dashboard",
      "inbox",
      "graph",
      "garden",
      "library",
      "automations",
    ]) {
      expect(document.querySelector(`[role="option"][data-surface-type="${surfaceType}"]`))
        .not.toBeNull();
    }
  });

  it("reveals roster agents in Agents while keeping Open and Open to Side explicit", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "get_workbench_boot_config") return Promise.resolve({ safe_mode: false });
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("overview-surface", {
              surface_type: "agents-overview",
              state: {
                mode: "grid",
                focused_agent_id: null,
                search_query: "",
                status_filter: [],
              },
            }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "opaque-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByTestId("agents-overview-surface");
    const betaRow = await waitFor(() => {
      const row = screen.getAllByText("Beta")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Beta roster row not found");
      return row;
    });

    fireEvent.click(betaRow);
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "true");
      expect(betaRow).toHaveAttribute("data-selected", "true");
    });
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();

    fireEvent.contextMenu(betaRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu"))
      .getByRole("button", { name: "Open" }));
    await screen.findByTestId("agent-session-surface");

    fireEvent.contextMenu(betaRow);
    const activeGroup = screen.getByTestId("workbench-group");
    vi.spyOn(activeGroup, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      width: 800,
      height: 600,
      toJSON: () => ({}),
    });
    fireEvent.click(within(screen.getByTestId("agent-context-menu"))
      .getByRole("button", { name: "Open to Side" }));
    await waitFor(() => {
      expect(screen.getAllByTestId("workbench-group")).toHaveLength(2);
      expect(screen.getAllByTestId("agent-session-surface")).toHaveLength(2);
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("kill_agent", expect.anything());
  });

  it.each(["dashboard", "graph", "garden"] as const)(
    "keeps a watchlist click in the active %s surface even when Agents is open",
    async (surfaceType) => {
      setupDefaultMocks(sampleAgents, defaultClasses);
      const defaultInvoke = mockInvoke.getMockImplementation();
      const registry = createCoreWorkbenchSurfaceRegistry();
      const overview = makeSurface("overview-inactive", {
        surface_type: "agents-overview",
        state: registry.default_state("agents-overview"),
      });
      const activeSurface = makeSurface(`${surfaceType}-active`, {
        surface_type: surfaceType,
        state: registry.default_state(surfaceType),
      });
      mockInvoke.mockImplementation((command, args) => {
        if (command === "load_workbench_state") return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([overview, activeSurface]),
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
        return defaultInvoke?.(command, args) ?? Promise.resolve(null);
      });

      render(<App />);
      const activeTab = await screen.findByRole("tab", {
        name: surfaceType === "dashboard" ? "Dashboard" : surfaceType === "graph" ? "Graph" : "Garden",
      });
      const betaRow = await waitFor(() => {
        const row = screen.getAllByText("Beta")
          .map((node) => node.closest("div.watchlist-row"))
          .find((candidate): candidate is HTMLElement => Boolean(candidate));
        if (!row) throw new Error("Beta roster row not found");
        return row;
      });
      fireEvent.click(betaRow);

      await waitFor(() => {
        expect(activeTab).toHaveAttribute("aria-selected", "true");
        expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "false");
        expect(betaRow).toHaveAttribute("data-selected", "true");
      });
      if (surfaceType === "graph") {
        expect(screen.getByTestId("graph-view")).toHaveAttribute("data-reveal-agent", "agent-2");
      }
      if (surfaceType === "garden") {
        await waitFor(() => expect(screen.getByTestId("garden-selection-summary")).toHaveTextContent("Beta"));
      }
      expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
    },
  );

  it.each(["switch", "switch-and-click", "modifier", "bulk"] as const)("cancels a pending Dashboard reveal after %s intent", async (intent) => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    let resolveFleet!: (fleet: TelemetryFleet) => void;
    const pendingFleet = new Promise<TelemetryFleet>((resolve) => { resolveFleet = resolve; });
    const registry = createCoreWorkbenchSurfaceRegistry();
    const dashboard = makeSurface("dashboard-pending", {
      surface_type: "dashboard", state: registry.default_state("dashboard"),
    });
    const overview = makeSurface("overview-pending", {
      surface_type: "agents-overview", state: registry.default_state("agents-overview"),
    });
    const workbenchDocument = {
      ...makeSingleGroupDocument(),
      root: {
        kind: "split" as const, node_id: "dashboard-agents-split",
        direction: "horizontal" as const, ratio: 0.5,
        first: { kind: "group" as const, group_id: "dashboard-group" },
        second: { kind: "group" as const, group_id: "agents-group" },
      },
      groups: {
        "dashboard-group": { group_id: "dashboard-group", surface_ids: [dashboard.surface_id], active_surface_id: dashboard.surface_id },
        "agents-group": { group_id: "agents-group", surface_ids: [overview.surface_id], active_surface_id: overview.surface_id },
      },
      surfaces: { [dashboard.surface_id]: dashboard, [overview.surface_id]: overview },
      active_group_id: "dashboard-group",
    };
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") return Promise.resolve({
        source: "primary", document: workbenchDocument, notice: null, durable_revision: 0, durable_token: "test-durable-zero",
      });
      if (command === "telemetry_fleet") return pendingFleet;
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByText("Reading the telemetry store…");
    const rosterRow = (name: string) => screen.getAllByText(name)
      .map((node) => node.closest("div.watchlist-row"))
      .find((candidate): candidate is HTMLElement => Boolean(candidate));
    const alphaRow = await waitFor(() => {
      const row = rosterRow("Alpha");
      if (!row) throw new Error("Alpha roster row not found");
      return row;
    });
    fireEvent.click(alphaRow);
    if (intent === "switch" || intent === "switch-and-click") {
      const agentsTab = screen.getByRole("tab", { name: "Agents" });
      fireEvent.pointerDown(agentsTab);
      fireEvent.mouseDown(agentsTab);
      fireEvent.click(agentsTab);
      await waitFor(() => expect(document.querySelector('[data-group-id="agents-group"]'))
        .toHaveAttribute("data-active", "true"));
    }
    const betaRow = await waitFor(() => {
      const row = rosterRow("Beta");
      if (!row) throw new Error("Beta roster row not found");
      return row;
    });
    if (intent === "switch-and-click") fireEvent.click(betaRow);
    if (intent === "modifier") fireEvent.click(betaRow, { ctrlKey: true });
    if (intent === "bulk") fireEvent.click(within(screen.getByTestId("agent-watchlist"))
      .getByRole("button", { name: "Select All" }));

    const zeroes = {
      tokens_per_hour: 0, turns_per_hour: 0, turns: 0, active_ms: 0,
      total_tokens: 0, files_touched: 0, lines: 0, spark: 0,
    };
    await act(async () => resolveFleet({
      window: { from: "2026-09-23T00:00:00Z", to: "2026-09-23T01:00:00Z", from_floored: false },
      window_minutes: 60,
      rows: [{
        key: "agent-1", label: "Alpha", sublabel: "Coder", tokens_per_hour: null,
        turns_per_hour: 0, active_ms: 0, turns: 0, total_tokens: null,
        files_touched: 0, lines_added: 0, lines_removed: 0,
        tokens_reported: false, idle: true, spark: [],
      }],
      maxima: zeroes, buckets: [], trend_measure: "total_tokens", grain: "minute5",
      habitat: {
        provider: "all", roster_agent_count: 1, active_agent_count: 0,
        active_ms: 0, turns: 0, total_tokens: null, files_touched: 0,
        lines_added: 0, lines_removed: 0, tokens_reported: false, spark: [], idle: true,
      },
      providers: [], provider_maxima: zeroes,
    }));

    const dashboardRow = await screen.findByRole("row", { name: "View telemetry details for Alpha" });
    expect(dashboardRow).not.toHaveFocus();
    expect(dashboardRow).toHaveAttribute("aria-selected", "false");
    if (intent !== "switch") expect(betaRow).toHaveAttribute("data-selected", "true");
    if (intent === "switch" || intent === "switch-and-click") {
      const dashboardTab = screen.getByRole("tab", { name: "Dashboard" });
      fireEvent.pointerDown(dashboardTab);
      fireEvent.mouseDown(dashboardTab);
      fireEvent.click(dashboardTab);
      await waitFor(() => expect(document.querySelector('[data-group-id="dashboard-group"]'))
        .toHaveAttribute("data-active", "true"));
      expect(dashboardRow).not.toHaveFocus();
      expect(dashboardRow).toHaveAttribute("aria-selected", "false");
    }
  });

  it("retargets an adjacent Agent Session when Graph opens an agent", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    const graph = makeSurface("graph-session-fallback", {
      surface_type: "graph",
      state: {
        enabled_reasons: [],
        inspected_agent_id: "agent-1",
        inspector_open: true,
        selected_edge_id: null,
        picker_search: "",
      },
    });
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([graph]),
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByTestId("graph-view");

    const betaRow = await waitFor(() => {
      const row = screen.getAllByText("Beta")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Beta roster row not found");
      return row;
    });
    const activeGroup = screen.getByTestId("workbench-group");
    vi.spyOn(activeGroup, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      width: 800,
      height: 600,
      toJSON: () => ({}),
    });
    fireEvent.contextMenu(betaRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu"))
      .getByRole("button", { name: "Open to Side" }));
    await screen.findByRole("heading", { name: "Beta" });

    fireEvent.click(screen.getByRole("button", { name: "Open graph agent" }));

    await screen.findByRole("heading", { name: "Alpha" });
    expect(screen.getAllByTestId("workbench-group")).toHaveLength(2);
    expect(screen.getAllByTestId("agent-session-surface")).toHaveLength(1);
    expect(mockInvoke).not.toHaveBeenCalledWith("kill_agent", expect.anything());
  });

  it("reveals an agent in an adjacent Agents surface when Graph opens an agent", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    const graph = makeSurface("graph-targeting", {
      surface_type: "graph",
      state: {
        enabled_reasons: [],
        inspected_agent_id: "agent-1",
        inspector_open: true,
        selected_edge_id: null,
        picker_search: "",
      },
    });
    const agentsOverview = makeSurface("agents-overview-targeting", {
      surface_type: "agents-overview",
      state: {
        mode: "grid",
        last_multi_agent_mode: "grid",
        focused_agent_id: null,
        search_query: "Beta",
        status_filter: ["Processing"],
      },
    });
    const workbenchDocument = {
      ...makeSingleGroupDocument(),
      root: {
        kind: "split" as const,
        node_id: "graph-agents-split",
        direction: "horizontal" as const,
        ratio: 0.5,
        first: { kind: "group" as const, group_id: "graph-group" },
        second: { kind: "group" as const, group_id: "agents-group" },
      },
      groups: {
        "graph-group": {
          group_id: "graph-group",
          surface_ids: [graph.surface_id],
          active_surface_id: graph.surface_id,
        },
        "agents-group": {
          group_id: "agents-group",
          surface_ids: [agentsOverview.surface_id],
          active_surface_id: agentsOverview.surface_id,
        },
      },
      surfaces: {
        [graph.surface_id]: graph,
        [agentsOverview.surface_id]: agentsOverview,
      },
      active_group_id: "graph-group",
    };
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: workbenchDocument,
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByTestId("graph-view");
    await screen.findByTestId("agent-grid");

    fireEvent.click(screen.getByRole("button", { name: "Open graph agent" }));

    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "true");
      expect(document.getElementById("agent-card-agent-1")?.className).toContain("ring-1");
    });
    expect(screen.getByRole("searchbox", { name: "Filter Agents" })).toHaveValue("");
    expect(screen.getAllByTestId("workbench-group")).toHaveLength(2);
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
    expect(mockInvoke).not.toHaveBeenCalledWith("kill_agent", expect.anything());
  });

  it("reveals an agent in an inactive Agents tab in Graph's own pane", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    const graph = makeSurface("graph-same-pane-targeting", {
      surface_type: "graph",
      state: {
        enabled_reasons: [],
        inspected_agent_id: "agent-1",
        inspector_open: true,
        selected_edge_id: null,
        picker_search: "",
      },
    });
    const agentsOverview = makeSurface("agents-same-pane-targeting", {
      surface_type: "agents-overview",
      state: {
        mode: "grid",
        last_multi_agent_mode: "grid",
        focused_agent_id: null,
        search_query: "",
        status_filter: [],
      },
    });
    const workbenchDocument = {
      ...makeSingleGroupDocument(),
      groups: {
        "group-1": {
          group_id: "group-1",
          surface_ids: [graph.surface_id, agentsOverview.surface_id],
          active_surface_id: graph.surface_id,
        },
      },
      surfaces: {
        [graph.surface_id]: graph,
        [agentsOverview.surface_id]: agentsOverview,
      },
      active_group_id: "group-1",
    };
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: workbenchDocument,
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByTestId("graph-view");
    expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "false");

    fireEvent.click(await screen.findByRole("button", { name: "Open graph agent" }));

    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "true");
      expect(document.getElementById("agent-card-agent-1")?.className).toContain("ring-1");
    });
    expect(screen.getAllByTestId("workbench-group")).toHaveLength(1);
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
    expect(mockInvoke).not.toHaveBeenCalledWith("kill_agent", expect.anything());
  });

  it("reveals an existing cross-pane Agents tab when the source pane is zoomed", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    const graph = makeSurface("graph-zoomed-targeting", {
      surface_type: "graph",
      state: {
        enabled_reasons: [],
        inspected_agent_id: "agent-1",
        inspector_open: true,
        selected_edge_id: null,
        picker_search: "",
      },
    });
    const agentsOverview = makeSurface("agents-zoomed-targeting", {
      surface_type: "agents-overview",
      state: {
        mode: "grid",
        last_multi_agent_mode: "grid",
        focused_agent_id: null,
        search_query: "",
        status_filter: [],
      },
    });
    const workbenchDocument = {
      ...makeSingleGroupDocument(),
      root: {
        kind: "split" as const,
        node_id: "graph-zoomed-split",
        direction: "horizontal" as const,
        ratio: 0.5,
        first: { kind: "group" as const, group_id: "graph-group" },
        second: { kind: "group" as const, group_id: "overview-group" },
      },
      groups: {
        "graph-group": {
          group_id: "graph-group",
          surface_ids: [graph.surface_id],
          active_surface_id: graph.surface_id,
        },
        "overview-group": {
          group_id: "overview-group",
          surface_ids: [agentsOverview.surface_id],
          active_surface_id: agentsOverview.surface_id,
        },
      },
      surfaces: {
        [graph.surface_id]: graph,
        [agentsOverview.surface_id]: agentsOverview,
      },
      active_group_id: "graph-group",
    };
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: workbenchDocument,
          notice: null,
          durable_revision: 0,
          durable_token: "test-durable-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByTestId("graph-view");
    const graphGroup = document.querySelector<HTMLElement>('[data-group-id="graph-group"]');
    if (!graphGroup) throw new Error("expected graph group");
    fireEvent.click(within(graphGroup).getByRole("button", { name: "Pane actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Zoom pane" }));
    await waitFor(() => {
      expect(screen.getByTestId("workbench-host"))
        .toHaveAttribute("data-zoomed-group-id", "graph-group");
    });

    fireEvent.click(screen.getByRole("button", { name: "Open graph agent" }));

    await waitFor(() => {
      expect(screen.getByTestId("workbench-host"))
        .toHaveAttribute("data-zoomed-group-id", "none");
      expect(document.getElementById("agent-card-agent-1")?.className).toContain("ring-1");
    });
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
  });

  it("rejects roster Open to Side when the active pane is measured too narrow", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);
    await screen.findByTestId("agents-overview-surface");
    const betaRow = await waitFor(() => {
      const row = screen.getAllByText("Beta")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Beta roster row not found");
      return row;
    });
    const activeGroup = screen.getByTestId("workbench-group");
    vi.spyOn(activeGroup, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      right: 199,
      bottom: 600,
      x: 0,
      y: 0,
      width: 199,
      height: 600,
      toJSON: () => ({}),
    });

    fireEvent.contextMenu(betaRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu"))
      .getByRole("button", { name: "Open to Side" }));

    await waitFor(() => expect(screen.getAllByTestId("workbench-group")).toHaveLength(1));
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
  });

  it("opens an Off agent's history through the normal roster Open action without starting it", async () => {
    setupDefaultMocks([{ ...sampleAgents[0], is_off: true }], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    chatPageInvokeFixture(mockInvoke).mockImplementation((command, args) => {
      if (command === "load_agent_chat_page") {
        return Promise.resolve([{
          id: "saved-message", session_id: "agent-1", provider: "codex",
          kind: "message", role: "assistant", text: "Saved Off history",
          title: null, status: null, turn_id: null, source: null, command: null,
          exit_code: null, path: null, language: null, created_at: null,
          sequence: 1, metadata: {},
        }]);
      }
      if (command === "list_provider_model_catalog") {
        return Promise.resolve({ provider: "codex", models: [], refresh_error: null });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });
    const agentEvents = captureQueueAgentListeners();

    render(<App />);
    const rosterRow = await screen.findByLabelText("Agent Alpha");
    // Let the existing configuration sidebar finish its own initial discovery;
    // the history entry must add no discovery or lifecycle request.
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("list_provider_model_catalog", expect.anything()));
    const openingCallIndex = mockInvoke.mock.calls.length;
    fireEvent.contextMenu(rosterRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu")).getByRole("button", { name: "Open" }));

    const sessionSurface = await screen.findByTestId("agent-session-surface");
    expect(await within(sessionSurface).findByText("Saved Off history")).toBeInTheDocument();
    expect(within(sessionSurface).queryByTestId("terminal-agent-1")).not.toBeInTheDocument();
    expect(mockInvoke.mock.calls.slice(openingCallIndex).filter(([command]) =>
      /^(spawn_agent|resume_agent|send_input_to_agent|submit_prompt_to_agent|update_agent_model_selection|activate_terminal_presentation|list_provider_model_catalog)$/.test(command),
    )).toEqual([]);
    expect(currentAgents[0].is_off).toBe(true);
    expect(within(sessionSurface).getByText("Off", { exact: true })).toBeInTheDocument();
    act(() => agentEvents.emitStatus({ session_id: "agent-1", current_status: "Headless" }));
    expect(await within(sessionSurface).findByText("Headless", { exact: true })).toBeInTheDocument();
    act(() => agentEvents.emitStatus({ session_id: "agent-1", current_status: "Idle" }));
    expect(await within(sessionSurface).findByText("Off", { exact: true })).toBeInTheDocument();
  });

  it("routes Inbox agent actions to an Agent Session surface", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    currentQueueItems = [{
      id: "queue-agent-2",
      type: "action_needed",
      timestamp: Date.now(),
      read: false,
      agent_session_id: "agent-2",
      agent_name: "Beta",
      summary: "Review the pending change?\n1. Yes\n2. No",
    }];
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "get_workbench_boot_config") return Promise.resolve({ safe_mode: false });
      if (command === "load_workbench_state") {
        return Promise.resolve({
          source: "primary",
          document: makeSingleGroupDocument([
            makeSurface("queue-surface", { surface_type: "inbox", state: {} }),
          ]),
          notice: null,
          durable_revision: 0,
          durable_token: "opaque-zero",
        });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    const inboxSurface = await screen.findByTestId("inbox-surface");
    fireEvent.click(within(inboxSurface).getByRole("button", { name: /open agent terminal/i }));

    const sessionSurface = await screen.findByTestId("agent-session-surface");
    const sessionTab = await screen.findByRole("tab", { name: "Beta" });
    await waitFor(() => expect(sessionTab).toHaveAttribute("aria-selected", "true"));
    expect(within(sessionSurface).getByRole("heading", { name: "Beta" })).toBeInTheDocument();
    expect(sessionTab).toHaveAttribute(
      "data-resource-key",
      "agent-2",
    );
  });
});

afterEach(() => {
  Object.defineProperty(window, "outerWidth", { configurable: true, value: originalOuterWidth });
  Object.defineProperty(window, "outerHeight", { configurable: true, value: originalOuterHeight });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: originalInnerWidth });
});

describe("Titlebar settings", () => {
  it("hides titlebar telemetry until app settings finish loading", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    let resolveAppSettings: ((value: unknown) => void) | undefined;
    mockInvoke.mockImplementation((cmd, args) => {
      if (cmd === "load_app_settings") {
        return new Promise((resolve) => {
          resolveAppSettings = resolve;
        });
      }
      return defaultInvoke?.(cmd, args) ?? Promise.resolve(null);
    });

    render(<App />);

    expect(screen.queryByText("CPU 0.0%")).not.toBeInTheDocument();
    expect(screen.queryByText("MEM 0MB")).not.toBeInTheDocument();

    act(() => {
      resolveAppSettings?.({
        schema_version: 2,
        persisted: false,
        settings: {
          theme: "system",
          auto_patch_gemini: false,
          terminal_font_size: 14,
          terminal_font_family: null,
          grid_card_display_mode: "terminal",
          watchlist_new_agent_position: "top",
          titlebar_telemetry_visible: false,
        },
        overrides: {},
      });
    });

    await waitFor(() => expect(useSettingsStore.getState().app_settings_loaded).toBe(true));
    expect(screen.queryByText("CPU 0.0%")).not.toBeInTheDocument();
    expect(screen.queryByText("MEM 0MB")).not.toBeInTheDocument();
  });
});

describe("Native window layout bridge", () => {
  it("publishes Tauri resize dimensions to the app shell and terminal layout listeners", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const resizeListeners: Array<(event: { payload: { width: number; height: number } }) => void> = [];
    const unlisten = vi.fn();
    const resizeEventSpy = vi.fn();
    const wardianResizeEventSpy = vi.fn();
    window.addEventListener("resize", resizeEventSpy);
    window.addEventListener("wardian-native-window-resized", wardianResizeEventSpy);

    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn((listener) => {
        resizeListeners.push(listener as (event: { payload: { width: number; height: number } }) => void);
        return Promise.resolve(unlisten);
      }),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);

    const shell = await screen.findByTestId("app-shell");
    await waitFor(() => expect(resizeListeners).toHaveLength(1));

    act(() => {
      resizeListeners[0]({ payload: { width: 980, height: 680 } });
    });

    await waitFor(() => {
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
      expect(resizeEventSpy).toHaveBeenCalled();
      expect(wardianResizeEventSpy).toHaveBeenCalled();
    });
    expect(shell).toHaveStyle({
      width: "var(--wardian-native-window-width, 100vw)",
      height: "var(--wardian-native-window-height, 100dvh)",
    });

    window.removeEventListener("resize", resizeEventSpy);
    window.removeEventListener("wardian-native-window-resized", wardianResizeEventSpy);
  });

  it("coalesces native resize notifications that arrive in one layout turn", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    const resizeListeners: Array<(event: { payload: { width: number; height: number } }) => void> = [];
    const wardianResizeEventSpy = vi.fn();
    window.addEventListener("wardian-native-window-resized", wardianResizeEventSpy);

    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn((listener) => {
        resizeListeners.push(listener as (event: { payload: { width: number; height: number } }) => void);
        return Promise.resolve(vi.fn());
      }),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);
    await screen.findByTestId("app-shell");
    await waitFor(() => expect(resizeListeners).toHaveLength(1));

    act(() => {
      resizeListeners[0]({ payload: { width: 980, height: 680 } });
      resizeListeners[0]({ payload: { width: 1200, height: 760 } });
    });

    await waitFor(() => expect(wardianResizeEventSpy).toHaveBeenCalledTimes(1));
    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("1200px");
    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("760px");

    window.removeEventListener("wardian-native-window-resized", wardianResizeEventSpy);
  });

  it("uses Tauri outer dimensions when the WebView inner viewport stays stale", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 980 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 680 });
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn(() => Promise.resolve(vi.fn())),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);

    await screen.findByTestId("app-shell");

    await waitFor(() => {
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
    });
  });

  it("allows the main Grid pane to shrink beside the roster", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);

    render(<App />);

    await screen.findByTestId("agent-grid");
    const main = document.querySelector("main");

    expect(main).not.toBeNull();
    expect(main).toHaveClass("min-w-0");
  });

  it("uses outer dimensions when the Tauri global appears after mount", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 980 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 680 });
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn(() => Promise.resolve(vi.fn())),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);

    await screen.findByTestId("app-shell");
    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("");

    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    await waitFor(() => {
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
    });
  });

  it("does not collapse side panes when the native shell becomes compact", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 800 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 600 });
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn(() => Promise.resolve(vi.fn())),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);

    expect(screen.getByTitle("Hide Left Sidebar")).toBeInTheDocument();
    expect(screen.getByTitle("Hide Agent List")).toBeInTheDocument();
  });

  it("keeps authoritative Tauri resize payload dimensions over stale outer dimensions", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 800 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 600 });
    const resizeListeners: Array<(event: { payload: { width: number; height: number } }) => void> = [];
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn((listener) => {
        resizeListeners.push(listener as (event: { payload: { width: number; height: number } }) => void);
        return Promise.resolve(vi.fn());
      }),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);
    await waitFor(() => expect(resizeListeners).toHaveLength(1));

    act(() => {
      resizeListeners[0]({ payload: { width: 980, height: 680 } });
    });

    await waitFor(() => {
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
      expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
    });
  });

  it("does not let a later outer-window fallback overwrite authoritative Tauri payload dimensions", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 800 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 600 });
    const resizeListeners: Array<(event: { payload: { width: number; height: number } }) => void> = [];
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn((listener) => {
        resizeListeners.push(listener as (event: { payload: { width: number; height: number } }) => void);
        return Promise.resolve(vi.fn());
      }),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);
    await waitFor(() => expect(resizeListeners).toHaveLength(1));

    act(() => {
      resizeListeners[0]({ payload: { width: 980, height: 680 } });
      window.dispatchEvent(new Event("resize"));
    });

    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
  });

  it("ignores transient tiny Tauri resize payloads that would collapse the app shell", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    (window as { __TAURI__?: unknown }).__TAURI__ = {};
    Object.defineProperty(window, "outerWidth", { configurable: true, value: 980 });
    Object.defineProperty(window, "outerHeight", { configurable: true, value: 680 });
    const resizeListeners: Array<(event: { payload: { type?: string; width: number; height: number } }) => void> = [];
    mockGetCurrentWindow.mockReturnValue({
      onResized: vi.fn((listener) => {
        resizeListeners.push(listener as (event: { payload: { type?: string; width: number; height: number } }) => void);
        return Promise.resolve(vi.fn());
      }),
    } as unknown as ReturnType<typeof getCurrentWindow>);

    render(<App />);
    await waitFor(() => expect(resizeListeners).toHaveLength(1));

    act(() => {
      resizeListeners[0]({ payload: { type: "Physical", width: 980, height: 680 } });
      resizeListeners[0]({ payload: { type: "Physical", width: 144, height: 19 } });
    });

    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-width")).toBe("980px");
    expect(document.documentElement.style.getPropertyValue("--wardian-native-window-height")).toBe("680px");
  });
});

// ── List Management Tests ──────────────────────────────────────────────

describe("Agent List Management", () => {
  it("renders empty state when no agents exist", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    expect(await screen.findByText("No Active Instances")).toBeInTheDocument();
  });

  it("renders agent cards when agents exist", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);
    // Verify the invoke call was made with the correct agents data
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("list_agents");
    });
    // The mock returns sampleAgents, verify the component received them
    // by checking the invoke was called (state update triggers rerender)
    const result = await mockInvoke.mock.results.find(
      r => r.type === 'return'
    )?.value;
    expect(result).toBeDefined();
  });

  // NOTE: Telemetry "Active: N" was moved out of the TopBar into DashboardView.
  // A dedicated test should be added in DashboardView.test.tsx when that view is built.

  it("calls list_agents on mount", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    expect(mockInvoke).toHaveBeenCalledWith("list_agents");
  });

  it("calls list_agent_classes on mount", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    expect(mockInvoke).toHaveBeenCalledWith("list_agent_classes");
  });

  it("refetches agent classes when a library-changed event fires", async () => {
    setupDefaultMocks([], defaultClasses);
    const emitLibraryChanged = captureLibraryChangedListener();
    render(<App />);
    await screen.findByText("No Active Instances");

    const callsBeforeEvent = mockInvoke.mock.calls.filter(
      ([cmd]) => cmd === "list_agent_classes"
    ).length;

    act(() => {
      emitLibraryChanged({ library_type: "library" });
    });

    await waitFor(() => {
      const callsAfterEvent = mockInvoke.mock.calls.filter(
        ([cmd]) => cmd === "list_agent_classes"
      ).length;
      expect(callsAfterEvent).toBe(callsBeforeEvent + 1);
    });
  });

  it("syncs provider theme settings with the effective Wardian theme", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("sync_provider_theme_settings", { theme: "dark" });
    });
  });

  it("loads file-backed app settings on startup", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);

    await screen.findByText("No Active Instances");

    expect(mockInvoke).toHaveBeenCalledWith("load_app_settings");
  });

  it("runs the Gemini patch after file-backed app settings enable it", async () => {
    setupDefaultMocks([], defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: any, args?: any) => {
      switch (cmd) {
        case "load_app_settings":
          return {
            schema_version: 2,
            persisted: true,
            settings: {
              theme: "system",
              auto_patch_gemini: true,
              terminal_font_size: 14,
              terminal_font_family: null,
            },
            overrides: {
              auto_patch_gemini: true,
            },
          };
        case "run_gemini_patch":
          return "ok";
        default:
          return defaultInvoke?.(cmd, args) ?? null;
      }
    });

    render(<App />);

    await screen.findByText("No Active Instances");

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_gemini_patch");
    });
  });
});

// ── Agent Class Dropdown Tests ─────────────────────────────────────────

describe("Agent Class Dropdown", () => {
  it("populates dropdown with default classes", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    
    // Wait for the mocked classes to populate asynchronously
    await screen.findByText("Architect");

    const selects = document.querySelectorAll("select");
    const classSelect = Array.from(selects).find(s => {
      const options = Array.from(s.querySelectorAll("option"));
      return options.some(o => o.textContent === "Coder");
    });
    expect(classSelect).toBeDefined();
    const options = Array.from(classSelect!.querySelectorAll("option"));
    const names = options.map(o => o.textContent);
    expect(names).toContain("Coder");
    expect(names).toContain("Architect");
  });

  it("separates default and custom classes into optgroups", async () => {
    setupDefaultMocks([], [...defaultClasses, ...customClasses]);
    render(<App />);
    
    // Wait for the mocked custom class to appear
    await screen.findByText("DevOps");

    const selects = document.querySelectorAll("select");
    const classSelect = Array.from(selects).find(s => {
      const options = Array.from(s.querySelectorAll("option"));
      return options.some(o => o.textContent === "Coder");
    });
    expect(classSelect).toBeDefined();
    const optgroups = classSelect!.querySelectorAll("optgroup");
    expect(optgroups.length).toBe(2);
    expect(optgroups[0].getAttribute("label")).toBe("Default Classes");
    expect(optgroups[1].getAttribute("label")).toBe("Custom Classes");
  });

  it("includes custom classes in dropdown", async () => {
    setupDefaultMocks([], [...defaultClasses, ...customClasses]);
    render(<App />);

    await screen.findByText("DevOps");
    await waitFor(() => {
      const selects = document.querySelectorAll("select");
      const classSelect = Array.from(selects).find(s => {
        const options = Array.from(s.querySelectorAll("option"));
        return options.some(o => o.textContent === "DevOps");
      });
      expect(classSelect).toBeDefined();
    });
  });
});

// ── Right Sidebar (Agent Watchlist) Tests ──────────────────────────────

describe("Agent Watchlist Sidebar", () => {
  it("displays Watchlists header", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    await waitFor(() => {
      expect(screen.getByText(/All Agents/i)).toBeInTheDocument();
    });
  });

  it("renders agent entries for each agent", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    await waitFor(() => {
      const alphaElements = screen.getAllByText("Alpha");
      expect(alphaElements.length).toBeGreaterThanOrEqual(2);
    }, { timeout: 3000 });
  });

  it("moves a newly spawned agent to the bottom of the watchlist when configured", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: any, args?: any) => {
      if (cmd === "load_app_settings") {
        return {
          schema_version: 2,
          persisted: true,
          settings: {
            theme: "system",
            auto_patch_gemini: false,
            terminal_font_size: 14,
            terminal_font_family: null,
            grid_card_display_mode: "terminal",
            watchlist_new_agent_position: "bottom",
          },
          overrides: {
            watchlist_new_agent_position: "bottom",
          },
        };
      }
      return defaultInvoke?.(cmd, args) ?? null;
    });

    render(<App />);
    await waitFor(() => {
      expect(screen.getAllByText("Alpha").length).toBeGreaterThanOrEqual(2);
    });

    fireEvent.click(screen.getByTestId("spawn-submit"));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("reorder_agents", {
        sessionIds: ["agent-1", "agent-2", "agent-3", "spawned-agent"],
      });
    });
  });

  it("does not overwrite persisted last queried timestamps from first metrics after relaunch", async () => {
    setupDefaultMocksWithInteractions(sampleAgents, defaultClasses, {
      "agent-1": "2026-04-29T12:00:00.000Z",
    });
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 0,
          query_count: 3,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_agent_interactions",
      expect.objectContaining({
        interactions: expect.objectContaining({ "agent-1": expect.any(String) }),
      }),
    );
  });

  it("keeps the historical telemetry timestamp when hydrating the roster", async () => {
    setupDefaultMocksWithInteractions(sampleAgents, defaultClasses, {});
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 0,
          query_count: 3,
          init_timestamp: null,
          last_query_timestamp: "2026-04-29T12:00:00.000Z",
          log_path: "C:/Users/example/.claude/projects/workspace/session.jsonl",
        },
      ]);
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "save_agent_interactions",
      expect.objectContaining({
        interactions: expect.objectContaining({
          "agent-1": "2026-04-29T12:00:00.000Z",
        }),
      }),
    );
  });

  it("does not overwrite persisted last queried timestamps when Claude transcript count is rehydrated after an initial zero sample", async () => {
    setupDefaultMocksWithInteractions(sampleAgents, defaultClasses, {
      "agent-1": "2026-04-29T12:00:00.000Z",
    });
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 0,
          query_count: 0,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 1,
          query_count: 3,
          init_timestamp: null,
          log_path: "C:/Users/example/.claude/projects/workspace/session.jsonl",
        },
      ]);
    });

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_agent_interactions",
      expect.objectContaining({
        interactions: expect.objectContaining({ "agent-1": expect.any(String) }),
      }),
    );
  });

  it("persists last queried when query count increases after the first metrics sample", async () => {
    setupDefaultMocksWithInteractions(sampleAgents, defaultClasses, {
      "agent-1": "2026-04-29T12:00:00.000Z",
    });
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 0,
          query_count: 3,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });
    mockInvoke.mockClear();

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Processing...",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 1,
          query_count: 4,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "save_agent_interactions",
      expect.objectContaining({
        interactions: expect.objectContaining({ "agent-1": expect.any(String) }),
      }),
    );
  });

  it("serializes pre-load interaction updates with the persisted snapshot", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const emitAgentMetrics = captureAgentMetricsListener();
    const defaultInvoke = mockInvoke.getMockImplementation();
    let resolveInteractions: ((value: AgentInteractions) => void) | undefined;
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_agent_interactions") {
        return new Promise((resolve) => { resolveInteractions = resolve; });
      }
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });

    render(<App />);
    await screen.findByText("All Agents");

    act(() => emitAgentMetrics([{
      session_id: "agent-1",
      current_status: "Idle",
      cpu_usage: 0,
      memory_mb: 0,
      uptime_seconds: 0,
      query_count: 0,
      init_timestamp: null,
      log_path: null,
    }]));
    act(() => emitAgentMetrics([{
      session_id: "agent-1",
      current_status: "Processing...",
      cpu_usage: 0,
      memory_mb: 0,
      uptime_seconds: 1,
      query_count: 1,
      init_timestamp: null,
      log_path: null,
    }]));

    await act(async () => {
      resolveInteractions?.({ "agent-2": "2026-07-09T12:00:00.000Z" });
      await Promise.resolve();
    });

    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter(([command]) => command === "save_agent_interactions");
      expect(saves[saves.length - 1]?.[1]).toEqual({
        interactions: {
          "agent-1": expect.any(String),
          "agent-2": "2026-07-09T12:00:00.000Z",
        },
      });
    });
  });

  it("never builds an Inbox card from a bare turn boundary", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitTurnCompletion } = captureQueueAgentListeners();

    render(<App />);
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitTurnCompletion({ session_id: "agent-1" });
      emitTurnCompletion({ session_id: "unknown-agent" });
    });

    // The backend persists completion cards; the frontend neither rereads the
    // transcript nor writes a card of its own.
    expect(mockInvoke).not.toHaveBeenCalledWith("load_agent_chat_transcript", expect.anything());
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({ items: expect.any(Array) }),
    );
    expect(useQueueStore.getState().items).toHaveLength(0);
  });

  it("adds an action-needed queue item when an agent transitions into Action Needed", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitStatus } = captureQueueAgentListeners();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Processing..." });
      emitStatus({ session_id: "agent-1", current_status: "Action Needed" });
    });

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "save_queue_items",
        expect.objectContaining({
          items: [
            expect.objectContaining({
              type: "action_needed",
              agent_session_id: "agent-1",
              agent_name: "Alpha",
              summary: "Action required",
              evidence_id: undefined,
              evidence_source: undefined,
              read: false,
            }),
          ],
        }),
      );
    });
  });

  it("projects a structured provider question from agent-json-event while the agent is processing", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitStatus, emitJson } = captureQueueAgentListeners();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Processing..." });
      emitJson({
        session_id: "agent-1",
        data: {
          type: "response_item",
          payload: {
            type: "function_call",
            name: "request_user_input_async",
            call_id: "codex-live-question-1",
            arguments: JSON.stringify({
              questions: [{ title: "Which environment?", options: ["Staging", "Production"] }],
            }),
          },
        },
      });
    });

    await waitFor(() => {
      expect(useQueueStore.getState().items).toEqual([
        expect.objectContaining({
          type: "action_needed",
          agent_session_id: "agent-1",
          agent_name: "Alpha",
          evidence_id: "provider-question:agent-1:codex:codex-live-question-1",
          provider_question: expect.objectContaining({
            provider: "codex",
            call_id: "codex-live-question-1",
          }),
        }),
      ]);
    });
    expect(mockInvoke).toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({
        items: [expect.objectContaining({ type: "action_needed" })],
      }),
    );
  });

  it("adds an action-needed queue item when Action Needed is the first observed status", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitStatus } = captureQueueAgentListeners();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Action Needed" });
    });

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "save_queue_items",
        expect.objectContaining({
          items: [
            expect.objectContaining({
              type: "action_needed",
              agent_session_id: "agent-1",
              agent_name: "Alpha",
              summary: "Action required",
              read: false,
            }),
          ],
        }),
      );
    });
  });

  it("allows later status-derived action-needed cards after the short dedupe window", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitStatus } = captureQueueAgentListeners();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Processing..." });
      emitStatus({ session_id: "agent-1", current_status: "Action Needed" });
    });

    await waitFor(() => {
      expect(useQueueStore.getState().items.filter((item) => item.type === "action_needed")).toHaveLength(1);
    });

    useQueueStore.setState((state) => ({
      items: state.items.map((item) => ({ ...item, timestamp: Date.now() - 10_000 })),
    }));

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Processing..." });
      emitStatus({ session_id: "agent-1", current_status: "Action Needed" });
    });

    await waitFor(() => {
      expect(useQueueStore.getState().items.filter((item) => item.type === "action_needed")).toHaveLength(2);
    });
  });

  it("does not add an agent completion for an ordinary metric transition to Idle", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Processing...",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 1,
          query_count: 1,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });
    mockInvoke.mockClear();

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 2,
          query_count: 1,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({ items: expect.any(Array) }),
    );
  });

  it("does not flush stale agent queue content from the initial Idle metrics snapshot", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    useQueueStore.setState({
      items: [],
      _agentBuffers: { "agent-1": "stale restored output" },
      _automationLastOutput: {},
    });
    const emitAgentMetrics = captureAgentMetricsListener();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitAgentMetrics([
        {
          session_id: "agent-1",
          current_status: "Idle",
          cpu_usage: 0,
          memory_mb: 0,
          uptime_seconds: 1,
          query_count: 1,
          init_timestamp: null,
          log_path: null,
        },
      ]);
    });

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({ items: expect.any(Array) }),
    );
    expect(useQueueStore.getState().items).toHaveLength(0);
  });

  it("does not flush stale queue content from a non-active Idle status event", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    useQueueStore.setState({
      items: [],
      _agentBuffers: { "agent-1": "stale restored output" },
      _automationLastOutput: {},
    });
    const { emitStatus } = captureQueueAgentListeners();

    await act(async () => {
      render(<App />);
    });
    await screen.findByText("All Agents");
    mockInvoke.mockClear();

    await act(async () => {
      emitStatus({ session_id: "agent-1", current_status: "Off" });
      emitStatus({ session_id: "agent-1", current_status: "Idle" });
    });

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({ items: expect.any(Array) }),
    );
    expect(useQueueStore.getState().items).toHaveLength(0);
  });

  it("shows Select All and Clear buttons", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    await waitFor(() => {
      expect(screen.getByText("Select All")).toBeInTheDocument();
    });
    expect(screen.getByText("Clear")).toBeInTheDocument();
  });

  it("shows the All tab by default", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    await waitFor(() => {
      expect(screen.getByText("All")).toBeInTheDocument();
    });
  });

  it("shows the default column headers", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    await waitFor(() => {
      expect(screen.getByText("Agent")).toBeInTheDocument();
      expect(screen.getByText("Last")).toBeInTheDocument();
      expect(screen.queryByText("Status")).not.toBeInTheDocument();
      expect(screen.queryByText("Qry")).not.toBeInTheDocument();
    });
  });

  it("loads versioned team watchlist state into the roster", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    await act(async () => {
      render(<App />);
    });

    expect(await screen.findByText("Core Dev Swarm")).toBeInTheDocument();
  });

  it("restores a collapsed team after relaunch, including an off team member", async () => {
    setupDefaultMocksWithWatchlistState(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    }, {
      columns: [],
      sort: null,
      preserve_team_grouping_when_sorted: false,
      collapsed_team_ids: ["team-1"],
      collapsed_team_ids_by_list: { all: ["team-1"] },
    });

    const firstLaunch = render(<App />);
    expect(await screen.findByRole("button", { name: "Expand Core Dev Swarm" })).toBeInTheDocument();
    expect(within(screen.getByTestId("team-block-team-1")).queryByText("Alpha")).not.toBeInTheDocument();
    firstLaunch.unmount();

    render(<App />);
    expect(await screen.findByRole("button", { name: "Expand Core Dev Swarm" })).toBeInTheDocument();
    expect(within(screen.getByTestId("team-block-team-1")).queryByText("Beta")).not.toBeInTheDocument();
  });

  it("renders team members in the main grid when a watchlist contains a team entry", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [
        {
          id: "today",
          name: "Today",
          entries: [{ type: "team", teamId: "team-1" }],
        },
      ],
    });
    await act(async () => {
      render(<App />);
    });

    fireEvent.click(await screen.findByTitle("Today"));

    await waitFor(() => {
      const cards = screen.getAllByTestId("agent-card");
      expect(cards).toHaveLength(2);
      expect(screen.getAllByText("Alpha").length).toBeGreaterThanOrEqual(2);
      expect(screen.getAllByText("Beta").length).toBeGreaterThanOrEqual(2);
    });
  });

  it("renders team members in the main grid from snake_case persisted team state", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agent_ids: ["agent-1", "agent-2"] }],
      watchlists: [
        {
          id: "today",
          name: "Today",
          entries: [{ type: "team", team_id: "team-1" }],
        },
      ],
    });
    await act(async () => {
      render(<App />);
    });

    fireEvent.click(await screen.findByTitle("Today"));

    await waitFor(() => {
      expect(screen.getAllByTestId("agent-card")).toHaveLength(2);
      expect(screen.getAllByText("Alpha").length).toBeGreaterThanOrEqual(2);
      expect(screen.getAllByText("Beta").length).toBeGreaterThanOrEqual(2);
    });
  });

  it("invokes clone_agent from the single-agent context menu", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);

    const alphaWatchlistRow = await waitFor(() => {
      const row = screen
        .getAllByText("Alpha")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Alpha watchlist row not found");
      return row;
    });

    fireEvent.contextMenu(alphaWatchlistRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu")).getByRole("button", { name: "Clone" }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("clone_agent", {
        req: {
          source_session_id: "agent-1",
          mode: "fresh",
        },
      });
    });
  });

  it("reloads backend-owned team placement after quick clone", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    render(<App />);

    const alphaWatchlistRow = await waitFor(() => {
      const row = screen
        .getAllByText("Alpha")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Alpha watchlist row not found");
      return row;
    });

    fireEvent.contextMenu(alphaWatchlistRow);
    fireEvent.click(within(screen.getByTestId("agent-context-menu")).getByRole("button", { name: "Clone" }));

    await waitFor(() => {
      const state = normalizeWatchlistState(currentWatchlists);
      expect(state.teams[0].agentIds).toEqual(["agent-1", "agent-clone", "agent-2"]);
      expect(mockInvoke).not.toHaveBeenCalledWith("save_watchlists", expect.anything());
    });
  });

  it("reloads backend-owned team placement after custom clone", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    render(<App />);

    const alphaWatchlistRow = await waitFor(() => {
      const row = screen
        .getAllByText("Alpha")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Alpha watchlist row not found");
      return row;
    });

    fireEvent.contextMenu(alphaWatchlistRow);
    fireEvent.mouseEnter(within(screen.getByTestId("agent-context-menu")).getByRole("button", { name: "Clone" }));
    fireEvent.click(await screen.findByRole("button", { name: "Custom Clone" }));
    await screen.findByDisplayValue("Alpha-copy");
    fireEvent.click(screen.getByTestId("custom-clone-submit"));

    await waitFor(() => {
      const state = normalizeWatchlistState(currentWatchlists);
      expect(state.teams[0].agentIds).toEqual(["agent-1", "agent-clone", "agent-2"]);
      expect(mockInvoke).not.toHaveBeenCalledWith("save_watchlists", expect.anything());
    });
  });

  it("opens custom clone modal from the clone submenu", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);

    const alphaWatchlistRow = await waitFor(() => {
      const row = screen
        .getAllByText("Alpha")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Alpha watchlist row not found");
      return row;
    });

    fireEvent.contextMenu(alphaWatchlistRow);
    fireEvent.mouseEnter(within(screen.getByTestId("agent-context-menu")).getByRole("button", { name: "Clone" }));
    fireEvent.click(await screen.findByRole("button", { name: "Custom Clone" }));

    expect(await screen.findByRole("dialog", { name: "Custom Clone" })).toBeInTheDocument();
    expect(mockInvoke).toHaveBeenCalledWith("get_agent_clone_preview", {
      sourceSessionId: "agent-1",
    });
  });

  it("reveals another agent in the existing Agents surface without creating a tab", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);

    await screen.findByTestId("agents-overview-surface");

    const overview = screen.getByTestId("agents-overview-container");
    const targetCard = document.getElementById("agent-card-agent-2");
    if (!targetCard) throw new Error("Beta card not found");
    Object.defineProperties(overview, {
      clientHeight: { configurable: true, value: 300 },
      scrollHeight: { configurable: true, value: 8_000 },
    });
    overview.scrollTop = 0;
    vi.spyOn(overview, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 100, top: 100, left: 0, right: 600, bottom: 400,
      width: 600, height: 300, toJSON: () => ({}),
    });
    vi.spyOn(targetCard, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 5_000, top: 5_000, left: 0, right: 600, bottom: 5_080,
      width: 600, height: 80, toJSON: () => ({}),
    });
    const revealScroll = vi.fn();
    overview.scrollTo = revealScroll;

    const betaWatchlistRow = screen
      .getAllByText("Beta")
      .map((node) => node.closest("div.watchlist-row"))
      .find((row): row is HTMLElement => Boolean(row));
    if (!betaWatchlistRow) throw new Error("Beta watchlist row not found");

    fireEvent.click(betaWatchlistRow);

    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "true");
      expect(betaWatchlistRow).toHaveAttribute("data-selected", "true");
    });
    expect(screen.queryByTestId("agent-session-surface")).not.toBeInTheDocument();
    expect(document.getElementById("agent-card-agent-2")).toBeVisible();
    await waitFor(() => expect(revealScroll).toHaveBeenCalledWith({ top: 4_790, behavior: "instant" }));
  });

  it("keeps command targets unchanged when a terminal receives focus", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);

    const alphaTerminal = await screen.findByTestId("terminal-agent-1");
    const betaTerminal = await screen.findByTestId("terminal-agent-2");
    const alphaCard = alphaTerminal.closest('[data-testid="agent-card"]');
    const betaCard = betaTerminal.closest('[data-testid="agent-card"]');
    if (!alphaCard || !betaCard) throw new Error("Expected terminal cards to render");

    fireEvent.click(alphaCard.querySelector(".border-b") ?? alphaCard);
    expect(alphaCard.className).toContain("ring-1");
    expect(betaCard.className).not.toContain("ring-1");

    fireEvent.focus(betaTerminal);

    expect(alphaCard.className).toContain("ring-1");
    expect(betaCard.className).not.toContain("ring-1");
  });

  it("updates team member order in the watchlist when team members are dragged in the main grid", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    render(<App />);

    const alphaCard = (await screen.findByTestId("terminal-agent-1")).closest('[data-testid="agent-card"]');
    const betaCard = (await screen.findByTestId("terminal-agent-2")).closest('[data-testid="agent-card"]');
    if (!alphaCard || !betaCard) throw new Error("Expected terminal cards to render");
    const alphaHeader = alphaCard.querySelector(".border-b");
    if (!alphaHeader) throw new Error("Expected draggable card header");

    fireEvent.mouseDown(alphaHeader);
    fireEvent.mouseEnter(betaCard);
    fireEvent.mouseUp(betaCard);

    await waitFor(() => {
      const teamRows = within(screen.getByTestId("team-block-team-1")).getAllByText(/Alpha|Beta/);
      expect(teamRows.map((node) => node.textContent)).toEqual(["Beta", "Alpha"]);
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("reorder_agents", expect.anything());
  });

  it("removes a team member from its team when dragged onto a solo agent in the main grid", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    render(<App />);

    const alphaCard = (await screen.findByTestId("terminal-agent-1")).closest('[data-testid="agent-card"]');
    const gammaCard = (await screen.findByTestId("terminal-agent-3")).closest('[data-testid="agent-card"]');
    if (!alphaCard || !gammaCard) throw new Error("Expected terminal cards to render");
    const alphaHeader = alphaCard.querySelector(".border-b");
    if (!alphaHeader) throw new Error("Expected draggable card header");

    fireEvent.mouseDown(alphaHeader);
    fireEvent.mouseEnter(gammaCard);
    fireEvent.mouseUp(gammaCard);

    await waitFor(() => {
      const teamBlock = screen.getByTestId("team-block-team-1");
      expect(within(teamBlock).queryByText("Alpha")).not.toBeInTheDocument();
      expect(within(teamBlock).getByText("Beta")).toBeInTheDocument();
    });
    expect(mockInvoke).toHaveBeenCalledWith("reorder_agents", {
      sessionIds: ["agent-2", "agent-3", "agent-1"],
    });
  });

  it("adds a solo agent to the target team when dragged onto a team member in the main grid", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [],
    });
    render(<App />);

    const gammaCard = (await screen.findByTestId("terminal-agent-3")).closest('[data-testid="agent-card"]');
    const alphaCard = (await screen.findByTestId("terminal-agent-1")).closest('[data-testid="agent-card"]');
    if (!gammaCard || !alphaCard) throw new Error("Expected terminal cards to render");
    const gammaHeader = gammaCard.querySelector(".border-b");
    if (!gammaHeader) throw new Error("Expected draggable card header");

    fireEvent.mouseDown(gammaHeader);
    fireEvent.mouseEnter(alphaCard);
    fireEvent.mouseUp(alphaCard);

    await waitFor(() => {
      const teamRows = within(screen.getByTestId("team-block-team-1")).getAllByText(/Alpha|Beta|Gamma/);
      expect(teamRows.map((node) => node.textContent)).toEqual(["Gamma", "Alpha", "Beta"]);
    });
    expect(mockInvoke).toHaveBeenCalledWith("reorder_agents", {
      sessionIds: ["agent-3", "agent-1", "agent-2"],
    });
  });
});

// ── View Mode Toggle Tests ─────────────────────────────────────────────

describe("Workbench surface navigation", () => {
  it("keeps Agents layout modes inside the surface instead of the titlebar", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    const overview = screen.getByTestId("agents-overview-surface");
    expect(within(overview).getByText("Grid")).toBeInTheDocument();
    const titlebar = document.querySelector<HTMLElement>(".titlebar");
    if (!titlebar) throw new Error("expected stable sidebar and window chrome");
    expect(within(titlebar).queryByRole("button", { name: "Dashboard" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("titlebar-center")).not.toBeInTheDocument();
  });

  it("renders the graph view instead of the graph placeholder", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);
    await screen.findByTestId("agent-grid");

    await openWorkbenchSurface("graph");

    expect(screen.queryByText(/Advanced graph features coming/i)).not.toBeInTheDocument();
    expect(screen.getByTestId("graph-view")).toBeInTheDocument();
    expect(screen.getByTestId("graph-canvas")).toBeInTheDocument();
  });

  it("keeps graph agent-list input stable when only a live thought changes", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitJson } = captureQueueAgentListeners();
    graphViewFilteredAgentsSpy.mockClear();
    render(<App />);
    await screen.findByTestId("agent-grid");

    await openWorkbenchSurface("graph");
    await screen.findByTestId("graph-view");
    const initialFilteredAgents =
      graphViewFilteredAgentsSpy.mock.calls[graphViewFilteredAgentsSpy.mock.calls.length - 1]?.[0];

    await act(async () => {
      emitJson({ session_id: "agent-1", data: { type: "progress", content: "Reading files" } });
    });

    await waitFor(() => expect(graphViewFilteredAgentsSpy.mock.calls.length).toBeGreaterThan(1));
    expect(graphViewFilteredAgentsSpy.mock.calls[graphViewFilteredAgentsSpy.mock.calls.length - 1]?.[0]).toBe(initialFilteredAgents);
  });

  it("keeps heavy surface presentations warm while switching tabs", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);
    await screen.findByTestId("agent-grid");

    expect(screen.queryByTestId("graph-view")).not.toBeInTheDocument();
    expect(screen.queryByTestId("garden-canvas")).not.toBeInTheDocument();

    await openWorkbenchSurface("graph");
    expect(await screen.findByTestId("graph-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Agents" }));
    await screen.findByTestId("agent-grid");
    expect(screen.getByTestId("graph-view")).toBeInTheDocument();

    await openWorkbenchSurface("garden");
    expect(await screen.findByTestId("garden-canvas")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Agents" }));
    await screen.findByTestId("agent-grid");
    expect(screen.getByTestId("graph-view")).toBeInTheDocument();
    expect(screen.getByTestId("garden-canvas")).toBeInTheDocument();
  });
});

describe("Library deep-link navigation", () => {
  it("switches the main view to the library when openLibraryAt fires", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);
    await screen.findByTestId("agent-grid");

    expect(screen.queryByTestId("library-view")).not.toBeInTheDocument();

    act(() => {
      useLibraryStore.getState().openLibraryAt("skills");
    });

    expect(await screen.findByTestId("library-view")).toBeInTheDocument();
  });
});

// ── Spawn Form Tests ───────────────────────────────────────────────────

describe("Spawn Form", () => {
  it("renders session name placeholder", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    expect(await screen.findByPlaceholderText("Coder-alpha")).toBeInTheDocument();
  });

  it("renders workspace path placeholder", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    expect(screen.getByPlaceholderText("Enter workspace path")).toBeInTheDocument();
  });

  it("renders resume ID placeholder", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    expect(screen.getByPlaceholderText("e.g. 1a2b3c...")).toBeInTheDocument();
  });

  it("renders Spawn Agent button", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    // Initial tab is agent-config, which has the Spawn Agent button
    await screen.findByText("No Active Instances");
    expect(screen.getByRole("button", { name: "Spawn Agent" })).toBeInTheDocument();
  });
});

// ── Broadcast Form Tests ───────────────────────────────────────────────

describe("Broadcast", () => {
  it("renders broadcast textarea when Command tab is active", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    
    // Switch to Command tab
    const commandTab = screen.getByTitle("Command");
    fireEvent.click(commandTab);

    expect(await screen.findByPlaceholderText("Select an agent to send a command")).toBeDisabled();
  });

  it("renders Execute Broadcast button when Command tab is active", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");

    // Switch to Command tab
    const commandTab = screen.getByTitle("Command");
    fireEvent.click(commandTab);

    expect(await screen.getByText("Execute Broadcast")).toBeDisabled();
  });
});

// ── Sidebar Navigation Tests ───────────────────────────────────────────

describe("Sidebar Navigation", () => {
  it("renders sidebar nav buttons for primary tabs", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");
    const buttons = within(screen.getByTestId("sidebar-icon-rail")).getAllByRole("button");
    const titles = buttons.map(b => b.getAttribute("title")).filter(Boolean);
    expect(titles).toContain("Agent Configuration");
    expect(titles).toContain("Command");
    expect(titles).toContain("Terminal");
    expect(titles).toContain("Application Settings");
    expect(titles.indexOf("Terminal")).toBeLessThan(titles.indexOf("Application Settings"));
  });

  it("opens the Terminal panel from the sidebar", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");

    expect(screen.getByText("Agent Configuration")).toBeInTheDocument();

    fireEvent.click(screen.getByTitle("Terminal"));

    expect(await screen.findByTestId("user-terminal-panel")).toBeInTheDocument();
    expect(screen.getByText("Agent Configuration")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-panel")).not.toBeInTheDocument();
  });

  it("opens settings as a modal without changing the active sidebar pane", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");

    expect(screen.getByText("Agent Configuration")).toBeInTheDocument();

    fireEvent.click(screen.getByTitle("Application Settings"));

    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByText("Agent Configuration")).toBeInTheDocument();
  });

  it("closes settings from the close button and Escape key", async () => {
    setupDefaultMocks([], defaultClasses);
    render(<App />);
    await screen.findByText("No Active Instances");

    fireEvent.click(screen.getByTitle("Application Settings"));
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Close settings" }));
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByTitle("Application Settings"));
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
  });

  it("passes the single selected agent workspace to the user terminal", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(<App />);

    await screen.findByTestId("terminal-agent-1");
    fireEvent.click(screen.getByTestId("agent-card-header-agent-1"));
    fireEvent.click(screen.getByTitle("Terminal"));

    expect(await screen.findByTestId("selected-terminal-workspace")).toHaveTextContent("C:/project");
  });

  it("refreshes Changes from the real agent turn completion event", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const changeResponse: ChangeReviewLoadResponse = {
      summary: {
        schema: 1,
        baseline: "last_effective_turn",
        baseline_ref: null,
        from_turn_index: 1,
        to_turn_index: 1,
        files: [{
          path: "src/changed.ts",
          change_kind: "modified",
          old_path: null,
          insertions: 2,
          deletions: 1,
          evidence: "inferred",
          agent_ids: [],
          turn_indices: [],
          binary: false,
          truncated: false,
          reviewed: false,
        }],
        computed_at: "2026-08-01T00:00:00Z",
        truncated: false,
        diverged: false,
        turns_since_baseline: 0,
        paths_since_baseline: 1,
      },
      git_available: true,
      head_ref: "head-1",
  workspace_root: null,
      skipped_turn_records: 0,
    };
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((command, args) => {
      if (command === "load_change_review_prefs") {
        return Promise.resolve({ schema: 1, baseline: "last_effective_turn" });
      }
      if (command === "get_explorer_root") return Promise.resolve("C:/project");
      if (command === "load_change_review") return Promise.resolve(changeResponse);
      return defaultInvoke?.(command, args) ?? Promise.resolve(null);
    });
    const { emitTurnCompletion } = captureQueueAgentListeners();

    render(<App />);
    await screen.findByTestId("terminal-agent-1");
    fireEvent.click(screen.getByTestId("agent-card-header-agent-1"));
    fireEvent.click(screen.getByTestId("sidebar-tab-changes"));
    await screen.findByTestId("changes-panel");

    const initialLoads = mockInvoke.mock.calls.filter(([command]) => command === "load_change_review").length;
    await act(async () => {
      emitTurnCompletion({ session_id: "agent-1" });
      await Promise.resolve();
    });

    await waitFor(() => {
      const loads = mockInvoke.mock.calls.filter(([command]) => command === "load_change_review").length;
      expect(loads).toBeGreaterThan(initialLoads);
    });
  });

  it("projects a backend-persisted completion card with the full answer", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const { emitTurnCompletion } = captureQueueAgentListeners();

    render(<App />);
    await screen.findByTestId("terminal-agent-1");
    mockInvoke.mockClear();

    const inbox_item: QueueItem = {
      id: "agent-completed:agent-1:turn-7",
      type: "agent_completed",
      timestamp: 1,
      read: false,
      agent_session_id: "agent-1",
      agent_name: "Alpha",
      summary: "Codex finished this turn.",
      response_text: "Codex finished this turn. Full answer follows.",
      evidence_id: "turn-7",
      evidence_source: "provider_runtime",
    };
    await act(async () => {
      emitTurnCompletion({ session_id: "agent-1", agent_name: "Alpha", inbox_item });
    });

    await waitFor(() => {
      expect(useQueueStore.getState().items).toContainEqual(inbox_item);
    });
    expect(mockInvoke.mock.calls.some(([command]) => command === "load_agent_chat_transcript")).toBe(false);
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "save_queue_items",
      expect.objectContaining({ items: expect.any(Array) }),
    );
  });

  it("shows the selected agent source-control change count on the activity rail", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const defaultInvoke = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation((cmd, args) => {
      if (cmd === "get_explorer_root") return Promise.resolve("C:/project");
      if (cmd === "git_status") {
        return Promise.resolve({
          branch: "main",
          upstream: "origin/main",
          has_upstream: true,
          ahead: 0,
          behind: 0,
          files: [
            { path: "src/app.tsx", status: "M", is_staged: false },
            { path: "README.md", status: "A", is_staged: true },
          ],
        });
      }
      return defaultInvoke?.(cmd, args) ?? Promise.resolve(null);
    });

    render(<App />);

    await screen.findByTestId("terminal-agent-1");
    fireEvent.click(screen.getByTestId("agent-card-header-agent-1"));

    expect(await screen.findByTestId("sidebar-tab-git-badge")).toHaveTextContent("2");
  });

  it("does not show the activity rail source-control progress marker for routine polling", async () => {
    const setIntervalSpy = vi.spyOn(window, "setInterval");
    try {
      setupDefaultMocks(sampleAgents, defaultClasses);
      const defaultInvoke = mockInvoke.getMockImplementation();
      let gitStatusCalls = 0;
      let resolvePolledStatus!: (value: {
        branch: string;
        upstream: string;
        has_upstream: boolean;
        ahead: number;
        behind: number;
        files: { path: string; status: string; is_staged: boolean }[];
      }) => void;
      const polledStatus = new Promise<{
        branch: string;
        upstream: string;
        has_upstream: boolean;
        ahead: number;
        behind: number;
        files: { path: string; status: string; is_staged: boolean }[];
      }>((resolve) => {
        resolvePolledStatus = resolve;
      });

      mockInvoke.mockImplementation((cmd, args) => {
        if (cmd === "get_explorer_root") return Promise.resolve("C:/project");
        if (cmd === "git_status") {
          gitStatusCalls += 1;
          if (gitStatusCalls === 1) {
            return Promise.resolve({
              branch: "main",
              upstream: "origin/main",
              has_upstream: true,
              ahead: 0,
              behind: 0,
              files: [{ path: "src/app.tsx", status: "M", is_staged: false }],
            });
          }
          return polledStatus;
        }
        return defaultInvoke?.(cmd, args) ?? Promise.resolve(null);
      });

      render(<App />);

      await screen.findByTestId("terminal-agent-1");
      fireEvent.click(screen.getByTestId("agent-card-header-agent-1"));
      expect(await screen.findByTestId("sidebar-tab-git-badge")).toHaveTextContent("1");
      expect(screen.queryByTestId("sidebar-tab-git-progress")).not.toBeInTheDocument();

      const pollCall = setIntervalSpy.mock.calls.find(([, timeout]) => timeout === 3000);
      const pollCallback = pollCall?.[0];
      expect(typeof pollCallback).toBe("function");
      await act(async () => {
        if (typeof pollCallback === "function") {
          pollCallback();
        }
      });

      await waitFor(() => expect(gitStatusCalls).toBe(2));
      expect(screen.queryByTestId("sidebar-tab-git-progress")).not.toBeInTheDocument();

      await act(async () => {
        resolvePolledStatus({
          branch: "main",
          upstream: "origin/main",
          has_upstream: true,
          ahead: 0,
          behind: 0,
          files: [{ path: "src/app.tsx", status: "M", is_staged: false }],
        });
        await polledStatus;
      });
    } finally {
      setIntervalSpy.mockRestore();
    }
  });
});

// ── Agent Off State Tests ──────────────────────────────────────────────

describe("Agent Off State Operations", () => {
  it("shows a failed pause without internal owner details and clears it when a retry succeeds", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    const invokeDefault = mockInvoke.getMockImplementation()!;
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    let failing = true;
    mockInvoke.mockImplementation((command: string, args?: any) =>
      command === "pause_agent" && failing
        ? Promise.reject("cannot pause agent Alpha while its saved conversation is in use by agent_lifecycle clear:owner-id (lifecycle_transition)")
        : invokeDefault(command, args));
    await act(async () => {
      render(<App />);
    });
    const pauseAlpha = async () => {
      const row = (await screen.findByText("Alpha", { selector: "p" })).closest("div.watchlist-row")!;
      fireEvent.contextMenu(row);
      await act(async () => {
        fireEvent.click(await screen.findByTestId("context-pause"));
      });
    };

    await pauseAlpha();
    const notice = await screen.findByTestId("agent-power-failure-notice");
    expect(notice).toHaveTextContent("could not confirm that Alpha stopped. It may still be running. Another operation is still using its conversation.");
    expect(notice).not.toHaveTextContent("owner-id");
    expect(currentAgents.find((agent) => agent.session_id === "agent-1")?.is_off).not.toBe(true);

    failing = false;
    await pauseAlpha();
    await waitFor(() => expect(screen.queryByTestId("agent-power-failure-notice")).not.toBeInTheDocument());
    expect(currentAgents.find((agent) => agent.session_id === "agent-1")?.is_off).toBe(true);
    consoleError.mockRestore();
  });

  it("keeps a focused paused agent readable, hides it when unfocused, and requires Start to resume", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    await act(async () => {
      render(<App />);
    });
    // Wait for the agent to render
    await waitFor(() => {
      expect(screen.getAllByText("Alpha").length).toBeGreaterThan(0);
    });
    
    // Find the Watchlist row for Alpha and fire context menu to pause
    const alphaWatchlistText = screen.getByText("Alpha", { selector: "p" });
    const alphaWatchlistRow = alphaWatchlistText.closest("div.watchlist-row");
    expect(alphaWatchlistRow).not.toBeNull();
    fireEvent.click(alphaWatchlistRow!);
    
    await act(async () => {
      fireEvent.contextMenu(alphaWatchlistRow!);
    });

    const pauseButton = screen.getByText("Pause");
    await act(async () => {
      pauseButton.click();
    });

    // Pausing preserves the focused card without restarting its runtime.
    await waitFor(() => {
      expect(currentAgents.find((agent) => agent.session_id === "agent-1")?.is_off).toBe(true);
      expect(screen.getByTestId("terminal-agent-1")).toBeVisible();
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("resume_agent", expect.anything());

    // An unfocused Off card is still excluded from the overview.
    fireEvent.click(screen.getByLabelText("Agent Beta"));
    await waitFor(() => {
      expect(screen.queryByTestId("terminal-agent-1")).not.toBeInTheDocument();
      expect(screen.getAllByText("Alpha").length).toBe(1);
    }, { timeout: 3000 });
    
    // Find the Watchlist row and fire context menu
    const watchlistRowText = screen.getByText("Alpha", { selector: "p" });
    const watchlistRow = watchlistRowText.closest("div.watchlist-row");
    expect(watchlistRow).not.toBeNull();
    
    await act(async () => {
      fireEvent.contextMenu(watchlistRow!);
    });
    
    // The Start Session button should now be visible in the context menu
    await waitFor(() => {
      expect(screen.getAllByText("Start Session").length).toBeGreaterThan(0);
    });

    // Click Start Session
    expect(mockInvoke).not.toHaveBeenCalledWith("resume_agent", expect.anything());
    const startButtons = screen.getAllByText("Start Session");
    await act(async () => {
      startButtons[0].click();
    });
    
    // The agent should reappear in the grid (2 occurrences again)
    await waitFor(() => {
      expect(screen.getAllByText("Alpha").length).toBe(2);
      expect(currentAgents.find((agent) => agent.session_id === "agent-1")?.is_off).toBe(false);
      expect(mockInvoke).toHaveBeenCalledWith("resume_agent", expect.objectContaining({ sessionId: "agent-1" }));
    });
  });

  it("requires confirmation before deleting an agent", async () => {
    setupDefaultMocks(sampleAgents, defaultClasses);
    render(
      <ConfirmProvider>
        <App />
      </ConfirmProvider>,
    );

    await waitFor(() => {
      expect(screen.getAllByText("Alpha").length).toBeGreaterThan(0);
    });

    const alphaWatchlistText = screen.getByText("Alpha", { selector: "p" });
    const alphaWatchlistRow = alphaWatchlistText.closest("div.watchlist-row");
    expect(alphaWatchlistRow).not.toBeNull();

    fireEvent.contextMenu(alphaWatchlistRow!);
    fireEvent.click(screen.getByText("Delete"));
    expect(screen.getByText("Delete this agent?")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(mockInvoke).not.toHaveBeenCalledWith("kill_agent", { sessionId: "agent-1" });

    fireEvent.contextMenu(alphaWatchlistRow!);
    fireEvent.click(screen.getByText("Delete"));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("kill_agent", { sessionId: "agent-1" });
    });
    expect(screen.queryByTestId("terminal-agent-1")).not.toBeInTheDocument();
  });

  it("removes a deleted agent from persisted watchlists and teams", async () => {
    setupDefaultMocksWithWatchlists(sampleAgents, defaultClasses, {
      version: 2,
      teams: [{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-1", "agent-2"] }],
      watchlists: [
        {
          id: "today",
          name: "Today",
          entries: [
            { type: "team", teamId: "team-1" },
            { type: "agent", agentId: "agent-3" },
          ],
        },
      ],
    });
    render(
      <ConfirmProvider>
        <App />
      </ConfirmProvider>,
    );

    const alphaWatchlistRow = await waitFor(() => {
      const row = screen
        .getAllByText("Alpha")
        .map((node) => node.closest("div.watchlist-row"))
        .find((candidate): candidate is HTMLElement => Boolean(candidate));
      if (!row) throw new Error("Alpha watchlist row not found");
      return row;
    });

    fireEvent.contextMenu(alphaWatchlistRow);
    fireEvent.click(screen.getByText("Delete"));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("kill_agent", { sessionId: "agent-1" });
      expect(mockInvoke).toHaveBeenCalledWith("save_watchlists", expect.anything());
    });

    const state = normalizeWatchlistState(currentWatchlists);
    expect(state.teams).toEqual([{ id: "team-1", name: "Core Dev Swarm", agentIds: ["agent-2"] }]);
    expect(state.watchlists[0].entries).toEqual([
      { type: "team", teamId: "team-1" },
      { type: "agent", agentId: "agent-3" },
    ]);
  });
});

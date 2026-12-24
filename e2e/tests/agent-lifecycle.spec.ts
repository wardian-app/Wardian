/**
 * Agent Lifecycle E2E tests.
 *
 * Tests are split into two groups:
 *   1. UI-only (browser E2E): spawn form interaction, validation, empty-state guards.
 *   2. @native-only: tests that require an actually-running mock agent.
 *      These are skipped here and belong in the native E2E harness.
 *      Run via: npm run test:e2e:native
 *
 * Why @native-only? The mock provider is not exposed in the spawn form dropdown,
 * and status indicator transitions require real PTY/IPC events from the backend.
 * See e2e/fixtures/mockAgent.ts for the unlock path.
 */

import { test, expect, type Page } from "@playwright/test";
import * as path from "path";
import { openSurface, surfacePanel } from "../fixtures/workbench";

async function installCustomCloneIpcMock(
  page: Page,
  options: { includeInitialAgent?: boolean; includeRecentSortFixture?: boolean; includeMockedSpawn?: boolean } = {},
) {
  await page.addInitScript(({ includeInitialAgent, includeRecentSortFixture, includeMockedSpawn }) => {
    type Agent = {
      session_id: string;
      session_name: string;
      description: string;
      agent_class: string;
      folder: string;
      provider: string;
      is_off: boolean;
    };

    const agents: Agent[] = [];
    if (includeInitialAgent !== false) {
      agents.push({
        session_id: "mock-session-e2e-001",
        session_name: "E2E Mock Agent",
        description: "Owns release notes and keeps deployment guidance current.",
        agent_class: "TestClass",
        folder: "<workspace>",
        provider: "claude",
        is_off: false,
      });
    }
    if (includeRecentSortFixture) {
      agents.push({
        session_id: "mock-session-e2e-002",
        session_name: "E2E Older Agent",
        description: "Provides an older interaction for Last-column sorting.",
        agent_class: "TestClass",
        folder: "C:/projects/e2e",
        provider: "claude",
        is_off: false,
      });
    }
    const callbacks = new Map<number, unknown>();
    let callbackId = 1;
    const tauriWindow = window as Window & {
      __TAURI_INTERNALS__?: Record<string, unknown>;
      __TAURI_EVENT_PLUGIN_INTERNALS__?: Record<string, unknown>;
      workspaceRequests: { command: string; args?: Record<string, unknown> }[];
    };

    tauriWindow.workspaceRequests = [];
    tauriWindow.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => undefined,
    };

    tauriWindow.__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { label: "main" },
      },
      transformCallback: (callback: unknown) => {
        const id = callbackId++;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback: (id: number) => {
        callbacks.delete(id);
      },
      convertFileSrc: (filePath: string) => filePath,
      invoke: async (command: string, args?: Record<string, unknown>) => {
        if (includeMockedSpawn && (command === "validate_directory_path" || command === "spawn_agent")) {
          tauriWindow.workspaceRequests.push({ command, args });
          if (command === "validate_directory_path") return true;
          const req = args?.req as { folder: string; sessionName: string; agentClass: string };
          return {
            session_id: "portable-workspace-fixture",
            session_name: req.sessionName,
            agent_class: req.agentClass,
            folder: req.folder,
            provider: "claude",
            is_off: false,
          };
        }
        if (command === "get_workbench_boot_config") return { safe_mode: false };
        if (command === "load_workbench_state") {
          return {
            source: "primary",
            document: {
              schema_version: 1,
              revision: 0,
              saved_at: "2026-07-22T00:00:00.000Z",
              root: { kind: "group", group_id: "group-1" },
              groups: {
                "group-1": {
                  group_id: "group-1",
                  surface_ids: ["agents-overview"],
                  active_surface_id: "agents-overview",
                },
              },
              surfaces: {
                "agents-overview": {
                  surface_id: "agents-overview",
                  surface_type: "agents-overview",
                  state_schema_version: 1,
                  state: { mode: "auto", focused_agent_id: null, search_query: "", status_filter: [] },
                },
              },
              active_group_id: "group-1",
              recently_closed: [],
              shell: {
                left_sidebar_collapsed: false,
                left_sidebar_width: 240,
                right_sidebar_collapsed: false,
                right_sidebar_width: 240,
                bottom_terminal_open: false,
                bottom_terminal_height: 360,
              },
            },
            notice: null,
            durable_revision: 0,
            durable_token: "opaque-zero",
          };
        }
        if (command === "save_workbench_state") {
          const request = args as { request_id?: string; document?: { revision?: number } } | undefined;
          return {
            outcome: "saved",
            durable_revision: request?.document?.revision ?? 1,
            durable_token: "opaque-one",
            request_id: request?.request_id ?? "mock-request",
          };
        }
        if (command === "list_agents") return agents;
        if (command === "list_agent_classes") {
          return [
            { name: "Generalist", description: "General-purpose E2E class", is_default: true },
            { name: "TestClass", description: "E2E test class", is_default: true },
          ];
        }
        if (command === "list_provider_readiness") {
          return [
            { provider: "claude", display_name: "Claude", available: true, executable: "C:/tools/claude.cmd", reason: null },
            { provider: "codex", display_name: "Codex", available: true, executable: "C:/tools/codex.cmd", reason: null },
            { provider: "gemini", display_name: "Gemini", available: true, executable: "C:/tools/gemini.cmd", reason: null },
            { provider: "antigravity", display_name: "Antigravity", available: true, executable: "C:/tools/agy.exe", reason: null },
            { provider: "opencode", display_name: "OpenCode", available: true, executable: "C:/tools/opencode.cmd", reason: null },
            { provider: "pi", display_name: "Pi", available: true, executable: "C:/tools/pi.cmd", reason: null },
          ];
        }
        if (command === "list_provider_model_catalog") {
          const provider = typeof args?.provider === "string" ? args.provider : "claude";
          if (provider === "codex") {
            return {
              provider,
              version: "codex-cli 0.146.0",
              source: "live_catalog",
              refresh_error: null,
              models: [{
                id: "gpt-5.6-sol",
                display_name: "GPT-5.6 Sol",
                effort_options: ["low", "medium", "high"],
                default_effort: "medium",
                is_default: true,
              }],
            };
          }
          if (provider === "pi") {
            return {
              provider,
              version: "pi 0.84.2",
              source: "live_catalog",
              refresh_error: null,
              models: [{
                id: "anthropic/claude-sonnet-4-6",
                display_name: "Claude Sonnet 4.6",
                effort_options: ["off", "low", "medium", "high"],
                default_effort: "medium",
                is_default: true,
              }],
            };
          }
          return {
            provider,
            version: "2.1.220",
            source: "provider_aliases",
            refresh_error: null,
            models: [{
              id: "sonnet",
              display_name: "Sonnet",
              effort_options: ["low", "medium", "high"],
              default_effort: null,
              is_default: true,
            }],
          };
        }
        if (command === "load_watchlists") return [];
        if (command === "load_watchlist_prefs") return null;
        if (command === "load_agent_interactions") {
          if (!includeRecentSortFixture) return {};
          const now = Date.now();
          return {
            "mock-session-e2e-001": new Date(now - 60_000).toISOString(),
            "mock-session-e2e-002": new Date(now - 120_000).toISOString(),
          };
        }
        if (command === "load_queue_items") return [];
        if (command === "load_onboarding_hints") {
          return { dismissed_hint_ids: ["spawn-agent-first-run:v1"] };
        }
        if (command === "load_shell_settings") {
          return {
            shell_id: "auto",
            custom_executable: null,
            custom_args: null,
            agent_session_persistence: "resume",
            default_provider: "claude",
            default_workspace: "C:/projects/e2e",
            conversation_logging: "enabled",
          };
        }
        if (command === "get_generated_agent_name") {
          const agentClass = typeof args?.agentClass === "string" ? args.agentClass : "Generalist";
          return `${agentClass}-alpha`;
        }
        if (command === "dismiss_onboarding_hint") {
          return { dismissed_hint_ids: ["spawn-agent-first-run:v1"] };
        }
        if (command === "list_automations") return [];
        if (command === "list_scheduled_runs") return [];
        if (command === "load_automation_library") return { folders: [], rootAutomationIds: [] };
        if (command === "get_library_tree") {
          return { type: "Folder", path: "", name: "Root", children: [] };
        }
        if (command === "list_deployed_skills") return [];
        if (command === "plugin:event|listen") {
          const handler = callbacks.get(Number(args?.handler));
          if (args?.event === "agent-metrics" && typeof handler === "function") {
            window.addEventListener("fixture-model", (event) => {
              handler({ payload: [{
                session_id: agents[0].session_id,
                current_status: "Idle", runtime_generation: 1,
                cpu_usage: 0, memory_mb: 0, uptime_seconds: 90, query_count: 1,
                init_timestamp: null, log_path: null,
                observed_model: {
                  provider: agents[0].provider, generation: 1, provider_session_id: "fixture",
                  model: (event as CustomEvent<string>).detail, source: "last_turn",
                },
              }] });
            });
          }
          return callbackId++;
        }
        if (command === "plugin:event|unlisten") return null;
        if (command === "sync_provider_theme_settings") return null;
        if (command === "get_agent_clone_preview") {
          return {
            source_session_id: "mock-session-e2e-001",
            source_session_name: "E2E Mock Agent",
            suggested_session_name: "E2E Mock Agent-copy",
            provider: "claude",
            agent_class: "TestClass",
            folder: "C:/projects/e2e",
            files: {
              name: "mock-session-e2e-001",
              path: "",
              kind: "directory",
              children: [
                { name: "AGENTS.md", path: "AGENTS.md", kind: "file", children: [] },
                { name: "notes.md", path: "notes.md", kind: "file", children: [] },
              ],
            },
            default_selected_files: ["AGENTS.md", "notes.md"],
            skills: [],
            default_selected_skills: [],
          };
        }
        if (command === "clone_agent") {
          const request = args?.req as { session_name?: string } | undefined;
          agents.push({
            ...agents[0],
            session_id: "mock-session-e2e-clone",
            session_name: request?.session_name ?? "E2E Mock Agent-copy",
          });
          return agents[agents.length - 1];
        }
        return null;
      },
    };
  }, options);
}

test("portable workspace guidance preserves normal entry and mocked submission", async ({ page }) => {
  await installCustomCloneIpcMock(page, { includeInitialAgent: false, includeMockedSpawn: true });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.getByTestId("app-shell").waitFor();
  await page.getByTestId("sidebar-tab-agent-config").click();
  const workspace = page.getByTestId("spawn-workspace-path");
  await expect(workspace).toHaveValue("C:/projects/e2e");
  await workspace.fill("");
  await expect(workspace).toHaveAttribute("placeholder", "Enter workspace path");
  await expect(page.getByTestId("spawn-submit")).toBeDisabled();
  await page.screenshot({
    path: path.join("e2e", "screenshots", "spawn-agent", new Date().toISOString().replace(/[:.]/g, "-"), "empty-workspace.png"),
    animations: "disabled",
  });

  const enteredPath = "/projects/my app";
  await page.getByTestId("spawn-agent-name").fill("portable-workspace");
  await workspace.fill(enteredPath);
  await expect(page.getByTestId("spawn-submit")).toBeEnabled();
  await page.getByTestId("spawn-submit").click();
  await expect(workspace).toHaveValue("");
  const requests = await page.evaluate(() => (window as Window & {
    workspaceRequests: { command: string; args?: Record<string, unknown> }[];
  }).workspaceRequests);
  expect(requests).toContainEqual({ command: "validate_directory_path", args: { path: enteredPath } });
  expect(requests).toContainEqual({ command: "spawn_agent", args: {
    req: expect.objectContaining({ folder: enteredPath, sessionName: "portable-workspace" }),
  } });
});

test.describe("Agent Spawn Form", () => {
  test.describe.configure({ mode: "serial" });

  let page: Page;

  test.beforeAll(async ({ browser }) => {
    page = await browser.newPage();
    await installCustomCloneIpcMock(page, { includeInitialAgent: false });
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });
    await page.locator('[data-testid="sidebar-tab-agent-config"]').click();
    await page.locator('[data-testid="spawn-agent-name"]').waitFor();
  });

  test.afterAll(async () => {
    await page.close();
  });

  test("spawn form renders all required fields", async () => {
    await expect(page.locator('[data-testid="spawn-agent-name"]')).toBeVisible();
    await expect(page.locator('[data-testid="spawn-workspace-path"]')).toBeVisible();
    await expect(page.locator('[data-testid="spawn-provider"]')).toBeVisible();
    await expect(page.locator('[data-testid="spawn-submit"]')).toBeVisible();
  });

  test("shows the default workspace and generated name before submission", async () => {
    await expect(page.locator('[data-testid="spawn-workspace-path"]')).toHaveValue("C:/projects/e2e");
    await expect(page.locator('[data-testid="spawn-agent-name"]')).toHaveAttribute("placeholder", "Generalist-alpha");
    await page.locator('[data-tour-target="spawn-agent-form"]').screenshot({
      path: path.join(
        "e2e",
        "screenshots",
        "spawn-defaults",
        "2026-09-05",
        "spawn-panel-defaults.png",
      ),
      animations: "disabled",
    });
  });

  test("submit button is present when name is filled", async () => {
    await page.locator('[data-testid="spawn-agent-name"]').fill("test-agent");
    await expect(page.locator('[data-testid="spawn-submit"]')).toBeVisible();
  });

  test("provider dropdown has expected options", async () => {
    const select = page.locator('[data-testid="spawn-provider"]');
    await expect(select).toBeVisible();
    const options = await select.locator("option").allTextContents();
    expect(options).toContain("Claude");
    expect(options).toContain("Antigravity");
    expect(options).toContain("Pi");
    expect(options.length).toBeGreaterThanOrEqual(3);
  });

  test("workspace path field accepts input", async () => {
    const input = page.locator('[data-testid="spawn-workspace-path"]');
    await input.fill("C:/projects/test");
    await expect(input).toHaveValue("C:/projects/test");
  });

  test("managed providers bypass first-use workspace permission prompts by default", async () => {
    const provider = page.locator('[data-testid="spawn-provider"]');
    await provider.selectOption("claude");
    await page.getByRole("button", { name: "Advanced Settings" }).click();
    await expect(page.getByLabel("Permission Mode")).toHaveValue("bypassPermissions");

    await provider.selectOption("antigravity");
    await expect(page.getByLabel("Skip Permissions")).toBeChecked();
    await page.getByTestId("advanced-settings-content").screenshot({
      path: path.join(
        "e2e",
        "screenshots",
        "provider-permission-defaults",
        "2026-08-28",
        "antigravity-skip-permissions-default.png",
      ),
      animations: "disabled",
    });

    await page.getByRole("button", { name: "Advanced Settings" }).click();
  });

  test("shows provider-specific advanced configuration", async () => {
    await page.locator('[data-testid="spawn-provider"]').selectOption("codex");
    await page.getByRole("button", { name: "Advanced Settings" }).click();

    await page.getByLabel("Sandbox Mode").selectOption("workspace-write");
    await page.getByLabel("Approval Policy").selectOption("never");
    await page.getByLabel("Profile").fill("review");
    await page.getByLabel("Search").check();
    await page.getByLabel("Ephemeral").check();

    await expect(page.getByText("Headless delivery", { exact: true })).toBeVisible();
    await expect(page.getByLabel("Skip Git check")).toBeChecked();
    await expect(page.getByLabel("Ephemeral")).toBeChecked();

    await page.getByTestId("advanced-settings-content").screenshot({
      path: path.join(
        "e2e",
        "screenshots",
        "provider-advanced-configuration",
        "2026-08-13",
        "codex-advanced-settings.png",
      ),
      animations: "disabled",
    });
  });

  test("grid is empty before any agent is spawned", async () => {
    await openSurface(page, "agents-overview");
    const overview = surfacePanel(page, "agents-overview");
    await overview.getByRole("button", { name: "Grid", exact: true }).click();
    const cards = overview.locator('[data-testid="agent-card"]');
    await expect(cards).toHaveCount(0);
  });

  test("watchlist is empty before any agent is spawned", async () => {
    const watchlist = page.locator('[data-testid="agent-watchlist"]');
    await expect(watchlist).toBeVisible();
    // No agent rows expected in empty state.
    const cards = page.locator('[data-testid="agent-card"]');
    await expect(cards).toHaveCount(0);
  });
});

test("configures Pi-specific launch controls", async ({ page }) => {
  await installCustomCloneIpcMock(page);
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });
  await page.locator('[data-testid="sidebar-tab-agent-config"]').click();
  await page.locator('[data-testid="spawn-provider"]').selectOption("pi");
  await page.getByRole("button", { name: "Advanced Settings" }).click();

  await page.getByLabel("Offline startup").check();
  await page.getByLabel("Project Extensions and Skills").selectOption("approve");

  await expect(page.locator('[data-testid="spawn-provider"]')).toHaveValue("pi");
  await expect(page.getByLabel("Disable tools")).not.toBeChecked();
  await expect(page.getByLabel("Offline startup")).toBeChecked();
  await expect(page.getByLabel("Project Extensions and Skills")).toHaveValue("approve");
  await expect(page.getByText("It does not sandbox shell tools or extensions.", { exact: false })).toBeVisible();

  await page.getByTestId("advanced-settings-content").screenshot({
    path: path.join(
      "e2e",
      "screenshots",
      "pi-provider",
      "2026-08-23",
      "pi-provider-advanced-settings.png",
    ),
    animations: "disabled",
  });
});

test.describe("Custom Agent Clone", () => {
  test("anchors an agent context menu at the pointer in the document overlay", async ({ page }) => {
    await installCustomCloneIpcMock(page);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    const sourceRow = page.locator('[data-testid="agent-watchlist"] .watchlist-row', { hasText: "E2E Mock Agent" });
    await expect(sourceRow).toBeVisible();
    const rowBox = await sourceRow.boundingBox();
    if (!rowBox) throw new Error("Agent row has no bounding box");
    const pointer = { x: rowBox.x + 24, y: rowBox.y + rowBox.height / 2 };

    await page.mouse.click(pointer.x, pointer.y, { button: "right" });

    const menu = page.locator('[data-testid="agent-context-menu"]');
    await expect(menu).toBeVisible();
    const menuBox = await menu.boundingBox();
    if (!menuBox) throw new Error("Agent context menu has no bounding box");
    expect(menuBox.x).toBeGreaterThanOrEqual(pointer.x - 1);
    expect(menuBox.y).toBeGreaterThanOrEqual(pointer.y - 1);
    expect(await menu.evaluate((element) => element.parentElement === document.body)).toBe(true);

    await page.screenshot({
      path: path.join("e2e", "screenshots", "context-menu-positioning", "2026-07-20", "agent-menu-at-cursor.png"),
      animations: "disabled",
    });
  });

  test("single-clicking a watchlist agent reveals it in Agents", async ({ page }) => {
    await installCustomCloneIpcMock(page);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    const sourceRow = page.locator('[data-testid="agent-watchlist"] .watchlist-row', { hasText: "E2E Mock Agent" });
    await sourceRow.click();

    await expect(page.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "true");
    await expect(sourceRow).toHaveAttribute("data-selected", "true");
    await expect(page.locator('[data-testid="agents-overview-surface"]')).toBeVisible();
    await page.screenshot({
      path: path.join("e2e", "screenshots", "watchlist-single-click", "2026-07-22", "single-click-reveals-agent.png"),
      animations: "disabled",
    });
  });

  test("watchlist click inspects an agent without leaving the active Graph", async ({ page }) => {
    await installCustomCloneIpcMock(page, { includeRecentSortFixture: true });
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });
    await openSurface(page, "graph");

    const sourceRow = page.locator('[data-testid="agent-watchlist"] .watchlist-row', { hasText: "E2E Older Agent" });
    await sourceRow.click();

    await expect(page.getByRole("tab", { name: "Graph" })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByRole("tab", { name: "Agents" })).toHaveAttribute("aria-selected", "false");
    await expect(surfacePanel(page, "graph").locator(".graph-inspector h2")).toHaveText("E2E Older Agent");
    await expect(sourceRow).toHaveAttribute("data-selected", "true");
    await expect(page.getByText("Saving workbench changes…")).toHaveCount(0);
    await page.screenshot({
      path: path.join("e2e", "screenshots", "watchlist-active-surface", "2026-09-23", "graph-watchlist-reveal.png"),
      animations: "disabled",
      clip: { x: 285, y: 0, width: 1635, height: 1080 },
    });
  });

  test("first Last sort shows the most recently queried agent first", async ({ page }) => {
    await installCustomCloneIpcMock(page, { includeRecentSortFixture: true });
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    const watchlist = page.locator('[data-testid="agent-watchlist"]');
    await expect(watchlist.locator('.watchlist-row[aria-label="Agent E2E Mock Agent"]')).toBeVisible();
    await watchlist.getByRole("button", { name: "Last", exact: true }).click();

    await expect(watchlist.locator(".watchlist-row").first()).toHaveAttribute("aria-label", "Agent E2E Mock Agent");
    await expect(watchlist.locator(".watchlist-row").nth(1)).toHaveAttribute("aria-label", "Agent E2E Older Agent");
    await page.screenshot({
      path: path.join("e2e", "screenshots", "watchlist-last-sort", "2026-07-31", "last-most-recent-first.png"),
      animations: "disabled",
    });
  });

  test("keeps an agent description out of the roster while showing it in configuration", async ({ page }) => {
    await installCustomCloneIpcMock(page);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    await expect(page.locator('[data-testid="agent-watchlist"]').getByRole("heading", { name: "All Agents" })).toBeVisible();
    const sourceRow = page.locator('[data-testid="agent-watchlist"] .watchlist-row', { hasText: "E2E Mock Agent" });
    await expect(sourceRow).toContainText("TestClass");
    await expect(sourceRow).not.toContainText("Owns release notes and keeps deployment guidance current.");
    await sourceRow.click();
    await page.locator('[data-testid="sidebar-tab-agent-config"]').click();

    const description = page.getByLabel("Description (optional)");
    await expect(description).toHaveValue("Owns release notes and keeps deployment guidance current.");
    await expect(page.getByText("A memo shown in agent lists. It does not change instructions or capabilities.")).not.toBeVisible();

    await page.screenshot({
      path: path.join("e2e", "screenshots", "agent-descriptions", "2026-08-30", "compact-roster-and-agent-config.png"),
      animations: "disabled",
    });
  });

  test("shows compatible provider model and effort controls in agent configuration", async ({ page }) => {
    await installCustomCloneIpcMock(page);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    const sourceRow = page.locator('[data-testid="agent-watchlist"] .watchlist-row', { hasText: "E2E Mock Agent" });
    await sourceRow.click();
    await page.locator('[data-testid="sidebar-tab-agent-config"]').click();

    const changeModel = (model: string) => page.evaluate((detail) => {
      window.dispatchEvent(new CustomEvent("fixture-model", { detail }));
    }, model);
    const form = page.locator("form").filter({ has: page.getByLabel("Provider", { exact: true }) });
    await changeModel("claude-sonnet-4-6");
    await expect(sourceRow.getByText("claude-sonnet-4-6", { exact: true })).toBeVisible();
    await changeModel("claude-opus-4-6");
    const rowModel = sourceRow.getByText("claude-opus-4-6", { exact: true });
    const modelReadout = form.locator("summary").filter({ hasText: /^claude-opus-4-6$/ });
    const detail = "Reported on the last turn. Saved model: Provider default.";
    await expect(rowModel).toBeVisible();
    await expect(rowModel).toHaveAttribute("title", "claude-opus-4-6 · " + detail);
    await expect(sourceRow).toHaveAccessibleDescription("claude-opus-4-6. " + detail);
    await expect(modelReadout).toBeVisible();
    await expect(form.getByText(detail, { exact: true })).not.toBeVisible();
    const screenshots = process.env.WARDIAN_MODEL_READOUT_SCREENSHOTS;
    if (screenshots) {
      await page.getByTestId("agent-watchlist").screenshot({
        path: path.join(screenshots, "desktop-model-roster.png"),
        animations: "disabled",
      });
    }
    await modelReadout.focus();
    await page.keyboard.press("Enter");
    await expect(form.getByText(detail, { exact: true })).toBeVisible();
    if (screenshots) {
      await modelReadout.locator("..").screenshot({
        path: path.join(screenshots, "desktop-model-source.png"),
        animations: "disabled",
      });
    }

    await page.getByLabel("Provider").selectOption("codex");
    const model = page.getByLabel("Model", { exact: true });
    await expect(model).toContainText("GPT-5.6 Sol");
    await model.selectOption("gpt-5.6-sol");

    const effort = page.getByLabel("Effort");
    await expect(effort).toBeVisible();
    await effort.selectOption("high");
    await expect(effort).toHaveValue("high");

    await page.screenshot({
      path: path.join("e2e", "screenshots", "agent-model-selection", "2026-08-02", "provider-model-effort.png"),
      animations: "disabled",
    });
  });

  test("opens the modal, changes file selection, and creates a clone row", async ({ page }) => {
    await installCustomCloneIpcMock(page);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await page.locator('[data-testid="app-shell"]').waitFor({ timeout: 15_000 });

    const watchlist = page.locator('[data-testid="agent-watchlist"]');
    const sourceRow = watchlist.locator(".watchlist-row", { hasText: "E2E Mock Agent" });
    await expect(sourceRow).toBeVisible();

    await sourceRow.click({ button: "right" });
    const menu = page.locator('[data-testid="agent-context-menu"]');
    await menu.getByRole("button", { name: "Clone" }).hover();
    await page.getByRole("button", { name: "Custom Clone" }).click();

    const modal = page.locator('[data-testid="custom-clone-modal"]');
    await expect(modal).toBeVisible();
    await expect(modal.getByLabel("Clone Name")).toHaveValue("E2E Mock Agent-copy");

    await modal.locator('[data-testid="custom-clone-file-notes-md"]').uncheck();
    await modal.locator('[data-testid="custom-clone-submit"]').click();

    await expect(watchlist.locator(".watchlist-row", { hasText: "E2E Mock Agent-copy" })).toBeVisible();
  });
});

// @native-only: the tests below require a running mock agent.
// The mock provider is not selectable via the spawn form dropdown.
// Unlock path: add "mock" to SpawnAgentPanel provider options, then
// use seededHome() fixture from e2e/fixtures/mockAgent.ts.
test.describe("Agent Status Transitions (@native-only)", () => {
  test.skip("spawning agent appears in watchlist with Processing status", async () => {
    // Spawn mock agent (basic scenario).
    // Assert agent card appears in watchlist.
    // Assert status indicator has cyan (Processing) color.
  });

  test.skip("agent transitions to Idle after turn completes", async () => {
    // Spawn mock agent (basic scenario).
    // Wait for turn_completed event.
    // Assert status indicator has emerald (Idle) color.
  });

  test.skip("action_needed scenario shows Amber status indicator", async () => {
    // Spawn mock agent (action_needed scenario).
    // Assert status indicator has amber color.
  });

  test.skip("killing agent removes it from watchlist and grid", async () => {
    // Spawn mock agent.
    // Trigger kill via UI.
    // Assert agent card count drops to 0.
  });
});

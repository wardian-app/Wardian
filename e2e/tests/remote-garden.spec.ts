import { expect, test, type Locator, type Page, type WebSocketRoute } from "@playwright/test";
import path from "node:path";
import type { RemoteAgentSummary } from "../../src/types/remote";

test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

function agent(id: string, label: string, workspace: string, status = "Idle"): RemoteAgentSummary {
  return { session_id: id, session_name: label, workspace, status,
    agent_class: "Coder", provider: "mock", latest_text: null };
}

const sampleAgents = [
  agent("juniper", "Juniper", "/example/seed-library"),
  agent("lark", "Lark", "/example/observatory", "Off"),
  agent("birch", "Birch", "/example/observatory", "Action Needed"),
  agent("mica", "Mica", "/example/orchard", "Processing..."),
  agent("aster", "Aster", "/example/field-notes"),
  agent("atlas", "Atlas", "/example/orchard"),
  agent("fern", "Fern", "/example/field-notes", "Processing..."),
  agent("iris", "Iris", "/example/field-notes", "Off"),
  agent("moss", "Moss", "/example/field-notes"),
  agent("reed", "Reed", "/example/orchard", "Action Needed"),
  agent("oak", "Oak", "/example/orchard"),
  agent("robin", "Robin", "", "Off"),
];
const teams = [
  { id: "fieldwork", name: "Fieldwork", agentIds: ["mica", "aster", "atlas", "fern", "iris", "moss", "reed", "oak", "inaccessible"] },
  { id: "unavailable", name: "Unavailable team", agentIds: ["inaccessible"] },
];

async function showGarden(page: Page, agents: RemoteAgentSummary[]) {
  let socket: WebSocketRoute | undefined;
  await page.route("**/remote/api/**", async (route) => {
    const endpoint = new URL(route.request().url()).pathname;
    const payloads: Record<string, unknown> = {
      "/remote/api/session": { csrf_nonce: "garden-fixture", expires_at: "2099-05-21T08:05:00.000Z" },
      "/remote/api/agents": { agents },
      "/remote/api/watchlists": { watchlists: [], teams },
      "/remote/api/queue": { items: [] },
      "/remote/api/ws-ticket": { ticket: "garden-fixture-ws", expires_at: "2099-05-21T08:05:00.000Z" },
    };
    await route.fulfill({ json: payloads[endpoint] ?? {} });
  });
  await page.routeWebSocket("**/remote/api/status-stream", (ws) => {
    ws.onMessage(() => { socket = ws; });
  });
  await page.routeWebSocket("**/remote/api/agents/*/terminal-stream", () => {});
  await page.goto("/remote", { waitUntil: "domcontentloaded" });
  const tab = page.getByRole("navigation", { name: "Remote sections" }).locator('[data-remote-tab="garden"]');
  await expect(tab).toHaveAccessibleName("Garden");
  await tab.tap();
  const map = page.getByRole("region", { name: "Garden map" });
  await expect(map).toBeVisible();
  return { map, publish: async (next: RemoteAgentSummary[]) => {
    await expect.poll(() => Boolean(socket)).toBe(true);
    socket?.send(JSON.stringify({ type: "agent_status", agents: next }));
  } };
}

async function camera(map: Locator) {
  return map.locator(".remote-garden-world").evaluate((world) => {
    const matrix = new DOMMatrixReadOnly(getComputedStyle(world).transform);
    return { scale: matrix.a, x: matrix.e, y: matrix.f };
  });
}

test("Remote Garden pans, pinches around the gesture and restores the camera after opening an agent", async ({ page }) => {
  const { map, publish } = await showGarden(page, sampleAgents);
  const roster = page.getByTestId("remote-mobile-app");
  const originalAgent = map.getByRole("button", { name: "Juniper, Idle" });
  await expect(originalAgent).toBeVisible();
  const mapBox = await map.boundingBox();
  expect(mapBox?.width).toBe(390);
  expect(mapBox?.height).toBeGreaterThan(730);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
  await expect(map.getByText("Fieldwork", { exact: true })).toBeVisible();
  await expect(map.getByText("Commons", { exact: true })).toBeVisible();
  await expect(map.getByText("Unavailable team")).toHaveCount(0);
  const initial = await camera(map);
  const originalBounds = await originalAgent.boundingBox();
  if (!originalBounds) throw new Error("The fitted Garden must expose Juniper's touch target");
  await publish(sampleAgents.map((item) => item.session_id === "juniper" ? { ...item, status: "Processing..." } : item).reverse());
  const updatedAgent = map.getByRole("button", { name: "Juniper, Processing" });
  await expect(updatedAgent).toBeVisible();
  expect(await updatedAgent.boundingBox()).toEqual(originalBounds);
  expect(await camera(map)).toEqual(initial);

  if (process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS) {
    await roster.screenshot({ path: path.join(process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS, "overview.png") });
  }

  const touch = await page.context().newCDPSession(page);
  const target = { x: originalBounds.x + originalBounds.width / 2, y: originalBounds.y + originalBounds.height / 2, id: 1 };
  await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [target] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ ...target, x: target.x - 58, y: target.y + 40 }] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await expect.poll(async () => (await camera(map)).x).toBeCloseTo(initial.x - 58, 0);
  const panned = await camera(map);
  expect(panned.y).toBeCloseTo(initial.y + 40, 0);
  await expect(page.getByTestId("remote-agent-detail")).toHaveCount(0);

  await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 114, y: 285, id: 1 }, { x: 214, y: 285, id: 2 }] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 99, y: 305, id: 1 }, { x: 249, y: 305, id: 2 }] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await expect.poll(async () => (await camera(map)).scale).toBeCloseTo(panned.scale * 1.5, 4);
  const pinched = await camera(map);
  expect(pinched.x + (164 - panned.x) / panned.scale * pinched.scale).toBeCloseTo(174, 0);
  expect(pinched.y + (285 - panned.y) / panned.scale * pinched.scale).toBeCloseTo(305, 0);

  await page.getByRole("button", { name: "Fit Garden" }).press("Enter");
  await expect.poll(() => camera(map)).toEqual(initial);
  const fieldwork = map.getByRole("button", { name: /Zoom to Fieldwork, 8 agents/ });
  await fieldwork.tap();
  await expect.poll(async () => (await camera(map)).scale).toBeGreaterThan(initial.scale);
  await page.getByRole("button", { name: "Zoom in" }).tap();
  const fieldAgent = map.getByRole("button", { name: "Aster, Idle" });
  await expect(fieldAgent).toBeVisible();
  const detailCamera = await camera(map);
  await page.getByRole("button", { name: "Zoom out" }).tap();
  await expect.poll(async () => (await camera(map)).scale).toBeLessThan(detailCamera.scale);
  await page.getByRole("button", { name: "Zoom in" }).tap();
  await expect.poll(() => camera(map)).toEqual(detailCamera);
  if (process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS) {
    await roster.screenshot({ path: path.join(process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS, "workstream.png") });
  }

  await fieldAgent.tap();
  await expect(page.getByRole("heading", { name: "Aster" })).toBeVisible();
  await page.getByRole("button", { name: "Back to remote agents" }).tap();
  await expect.poll(() => camera(map)).toEqual(detailCamera);
  await fieldAgent.tap();
  await expect(page.getByRole("heading", { name: "Aster" })).toBeVisible();
  await page.goBack();
  await expect.poll(() => camera(map)).toEqual(detailCamera);
});

test("Remote Garden overview preserves pinch focus, exceptions and return from detail", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const agents = [...sampleAgents, ...Array.from({ length: 9988 }, (_, i) =>
    agent(`seed-${i}`, `Seed ${i}`, i < 9100 ? "/example/meadow" : `/example/grove-${i % 120}`,
      i % 3 ? "Idle" : "Processing..."))];
  const { map, publish } = await showGarden(page, agents);
  const read = async () => (await map.getAttribute("data-camera"))!.split(",").map(Number);
  await expect(map).toHaveAttribute("data-camera", /.+/);
  const [x, y, scale] = await read();
  const pins = page.locator(".atlas-landmark");
  await expect.poll(() => pins.count()).toBeGreaterThanOrEqual(3);
  await expect(pins.first()).toHaveAccessibleName(/Zoom to .* · \d+ agents · [1-9]\d* alerts/);
  if (process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS) {
    await page.getByTestId("remote-mobile-app").screenshot({
      path: path.join(process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS, "mobile-landmarks.png"),
    });
  }
  await pins.first().tap();
  await expect.poll(async () => (await read())[2]).toBeGreaterThan(scale);
  await page.getByRole("button", { name: "Back one level" }).tap();
  await expect(map).toHaveAttribute("data-camera", [x, y, scale].join(","));
  const rect = (await map.boundingBox())!;
  const touch = await page.context().newCDPSession(page);
  await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 114, y: 285, id: 1 }, { x: 214, y: 285, id: 2 }] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 99, y: 305, id: 1 }, { x: 249, y: 305, id: 2 }] });
  await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await expect.poll(async () => (await read())[2]).toBeCloseTo(scale * 1.5, 4);
  const [dx, dy, zoom] = await read();
  expect(dx + (164 - rect.x - x) * zoom / scale + rect.x).toBeCloseTo(174, 0);
  expect(dy + (285 - rect.y - y) * zoom / scale + rect.y).toBeCloseTo(305, 0);
  await publish([...agents, agent("new", "Poppy", "/example/orchard", "Error")]);
  await page.getByRole("button", { name: "Show 3 alerts" }).tap();
  expect(await read()).toEqual([dx, dy, zoom]);
  if (process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS) {
    await page.getByTestId("remote-mobile-app").screenshot({ path: path.join(process.env.WARDIAN_REMOTE_GARDEN_SCREENSHOTS, "attention.png") });
  }
  await page.getByRole("button", { name: /Poppy.*Error/ }).tap();
  const close = await read();
  await page.getByRole("button", { name: "Open agent" }).tap();
  await expect(page.getByRole("heading", { name: "Poppy" })).toBeVisible();
  await page.getByRole("button", { name: "Back to remote agents" }).tap();
  await expect(map).toHaveAttribute("data-camera", close.join(","));
  await expect(page.getByRole("region", { name: "Selected agent" })).toContainText("Poppy");
  for (const count of [97, 96, 95, 96, 97]) {
    await publish([...agents.slice(0, count - 1), agent("new", "Poppy", "/example/orchard", "Error")]);
    await expect(page.getByText(`${count} agents`, { exact: true })).toBeVisible();
    await expect(map).toHaveAttribute("data-camera", close.join(","));
    await expect(page.getByRole("region", { name: "Selected agent" })).toContainText("Poppy");
  }
  await page.getByRole("button", { name: "Return to local Garden" }).tap();
  await expect(map.getByRole("button", { name: /Zoom to Fieldwork, 8 agents/ })).toBeVisible();
  await page.getByRole("button", { name: "Overview", exact: true }).tap();
  await expect(map).toHaveAttribute("data-camera", close.join(","));
});

test("Remote Garden fits a crowded roster and shows a usable empty view", async ({ page }) => {
  const crowded = Array.from({ length: 64 }, (_, index) => agent(`crew-${index}`, `Crew ${index + 1}`, "/example/research"));
  const { map, publish } = await showGarden(page, crowded);
  const cluster = map.getByRole("button", { name: /Zoom to research, 64 agents/ });
  await expect(cluster).toBeVisible();
  await cluster.tap();
  const zoomIn = page.getByRole("button", { name: "Zoom in" });
  const fit = page.getByRole("button", { name: "Fit Garden" });
  await expect(fit).toBeEnabled();
  for (let step = 0; step < 10 && await zoomIn.isEnabled(); step++) await zoomIn.tap();
  await expect(zoomIn).toBeDisabled();
  await expect(cluster).toHaveCount(0);
  const targets = await map.getByRole("button", { name: /^Crew \d+, Idle$/ }).evaluateAll((cells) => cells.flatMap((cell) => {
    const rect = cell.getBoundingClientRect();
    const viewport = cell.closest(".remote-garden-viewport")?.getBoundingClientRect();
    if (!viewport || rect.left < viewport.left || rect.right > viewport.right || rect.top < viewport.top || rect.bottom > viewport.bottom) return [];
    const receiver = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)?.closest("button");
    return [{ name: cell.getAttribute("aria-label") ?? "", hit: receiver === cell }];
  }));
  expect(targets.length).toBeGreaterThan(0);
  expect(targets.every((target) => target.hit)).toBe(true);
  await map.getByRole("button", { name: targets[0].name, exact: true }).tap();
  await expect(page.getByRole("heading", { name: targets[0].name.replace(/, Idle$/, "") })).toBeVisible();
  await page.getByRole("button", { name: "Back to remote agents" }).tap();
  await fit.tap();
  await expect(cluster).toBeVisible();
  await zoomIn.tap();
  const focused = await camera(map);
  for (const count of [95, 96, 97, 96, 95]) {
    await publish(Array.from({ length: count }, (_, i) => agent(`crew-${i}`, `Crew ${i + 1}`, "/example/research")));
    await expect(page.getByText(`${count} agents · 1 district`)).toBeVisible();
    expect(await camera(map)).toEqual(focused);
  }
  await publish([]);
  await expect(page.getByRole("status")).toHaveText("No agents in this Garden.");
  await expect(map.getByTestId("remote-garden-district")).toHaveCount(0);
  await expect(fit).toHaveCount(0);
});

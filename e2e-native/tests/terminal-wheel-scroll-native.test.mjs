// @tier nightly — Runs on the nightly schedule; too slow or too broad for every pull request.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { By, until } from "selenium-webdriver";

import {
  createNativeHarness,
  ensureNativeAppBuilt,
  prepareIsolatedHome,
  startNativeSession,
  waitForAppShell,
} from "../lib/harness.mjs";
import {
  readTerminalDebugSnapshot,
  resolveAgentTerminalPresentationId,
} from "../lib/terminal-debug.mjs";
import { openWorkbenchSurface } from "../lib/workbench.mjs";
import { observeNightlyWindowResize, readNightlyViewport } from "../lib/terminal-nightly-probe.mjs";

const skipNativeBuild = process.env.WARDIAN_NATIVE_SKIP_BUILD === "1";
const RUN_ID = `${process.pid}-${Date.now()}`;
const PROVIDER_SESSION_ID = `e2e-terminal-wheel-${RUN_ID}`;
const SESSION_NAME = `E2E-Terminal-Wheel-${RUN_ID}`;
const RESTORE_SCROLLBACK_MARKER = `WARDIAN_RESTORE_SCROLLBACK_${RUN_ID}`;
const START_SCROLLBACK_MARKER = "WARDIAN_START_SCROLLBACK";
// Replicates the stream shape captured live from Claude Code 2.1.173: banner
// rows, then a synchronized-output diff frame that cursor-addresses some rows
// and scrolls the rest in with newlines at the bottom row, hiding the cursor
// throughout and parking it mid-screen afterwards.
const ESC = String.fromCharCode(27);
function claudeLikeFrame(rows) {
  const parts = [];
  for (let line = 1; line <= 9; line += 1) {
    parts.push(`banner-${line}\r\n`);
  }
  parts.push(`${ESC}[?2026h${ESC}[?25l${ESC}[38;2;0;0;0m${ESC}[10;1H●${ESC}[m${ESC}[1C1${ESC}[K`);
  for (let row = 11; row <= rows; row += 1) {
    parts.push(`${ESC}[${row};3H${row - 9}${ESC}[K`);
  }
  for (let value = 16; value <= 70; value += 1) {
    parts.push(`\r\n  wheel-${String(value).padStart(2, "0")}${ESC}[120C`);
  }
  parts.push(`\r\n${ESC}[124C\r\n  status-row${ESC}[K${ESC}[13;3H${ESC}[?25h${ESC}[?2026l`);
  return parts.join("");
}
const TERMINAL_HOST_SELECTOR = '[data-testid="agent-terminal-host"]';

function skipGuidedTour(harness) {
  // The isolated native home starts on the guided tour, whose backdrop blocks
  // the Workbench interaction this terminal regression needs to exercise.
  const onboarding = path.join(harness.isolatedHome, "settings", "onboarding.json");
  fs.mkdirSync(path.dirname(onboarding), { recursive: true });
  fs.writeFileSync(
    onboarding,
    JSON.stringify({
      dismissed_hint_ids: [],
      contextual_tips_enabled: false,
      guided_tour_state: "skipped",
    }),
  );
}

async function invokeTauri(driver, command, args = {}) {
  const result = await driver.executeAsyncScript((cmd, payload, done) => {
    window.__TAURI_INTERNALS__.invoke(cmd, payload).then(
      (value) => done({ ok: true, value }),
      (error) => done({ ok: false, error: String(error) }),
    );
  }, command, args);

  assert.equal(result.ok, true, `${command} failed: ${result.error}`);
  return result.value;
}

async function readBrokerSnapshot(driver, sessionId) {
  return await invokeTauri(driver, "request_terminal_snapshot", {
    request: { session_id: sessionId },
  });
}

function rendererViewport(snapshot) {
  return {
    baseY: snapshot?.renderer?.baseY ?? snapshot?.baseY ?? 0,
    viewportY: snapshot?.renderer?.viewportY ?? snapshot?.viewportY ?? 0,
    parserBaseY: snapshot?.baseY ?? 0,
    parserViewportY: snapshot?.viewportY ?? 0,
  };
}

// Mirrors the wheel dispatch used by the real-provider rendering audit so a
// failure here reproduces the user-visible "mouse wheel does not scroll the
// agent terminal" behavior without spending provider tokens.
async function dispatchTerminalWheel(driver, sessionId, presentationId, deltaY) {
  return await driver.executeScript((sid, pid, wheelDeltaY) => {
    const card = document.getElementById(`agent-card-${sid}`);
    const host = [...(card?.querySelectorAll('[data-testid="agent-terminal-host"]') ?? [])]
      .find((candidate) => candidate.getAttribute("data-terminal-presentation-id") === pid);
    // Dispatch once at Wardian's terminal host. A synthetic event sent to
    // every nested xterm layer is processed multiple times while bubbling and
    // can reverse the state this assertion is trying to observe.
    const target = host;
    if (target) {
      target.dispatchEvent(
        new WheelEvent("wheel", {
          bubbles: true,
          cancelable: true,
          deltaMode: WheelEvent.DOM_DELTA_PIXEL,
          deltaY: wheelDeltaY,
          clientX: target.getBoundingClientRect().left + 10,
          clientY: target.getBoundingClientRect().top + 10,
        }),
      );
    }
    return {
      targetCount: target ? 1 : 0,
      hasCard: Boolean(card),
      hasHost: Boolean(host),
      hasXterm: Boolean(host?.querySelector(".xterm")),
    };
  }, sessionId, presentationId, deltaY);
}

async function focusAgentTerminal(driver, sessionId, presentationId) {
  const focused = await driver.executeScript((sid, pid) => {
    const card = document.getElementById(`agent-card-${sid}`);
    const host = [...(card?.querySelectorAll('[data-testid="agent-terminal-host"]') ?? [])]
      .find((candidate) => candidate.getAttribute("data-terminal-presentation-id") === pid);
    if (!host) return false;
    host.focus();
    host.click();
    return document.activeElement === host || host.contains(document.activeElement);
  }, sessionId, presentationId);
  assert.equal(focused, true, `Expected terminal presentation ${presentationId} to receive focus`);
}

async function sendTerminalPresentationInput(driver, sessionId, presentationId, input) {
  const snapshot = await readTerminalDebugSnapshot(driver, presentationId);
  assert.equal(snapshot?.broker?.ownerPresentationId, presentationId,
    `Expected ${presentationId} to own terminal input`);
  await invokeTauri(driver, "send_terminal_presentation_input", {
    request: {
      session_id: sessionId,
      presentation_id: presentationId,
      runtime_generation: snapshot.broker.runtimeGeneration,
      lease_epoch: snapshot.broker.leaseEpoch,
      input,
    },
  });
}

async function selectGridMode(driver) {
  const gridButton = await driver.wait(async () => {
    for (const button of await driver.findElements(By.css('[aria-label="Agents mode"] button'))) {
      if (await button.isDisplayed() && (await button.getText()).trim() === "Grid") {
        return button;
      }
    }
    return false;
  }, 20_000, "Timed out locating the Agents Grid mode control");
  await gridButton.click();
  await driver.wait(async () => await driver.executeScript(() => (
    document.querySelector('[data-testid="agent-grid"]')?.getAttribute("data-overview-mode") === "grid"
  )), 20_000, "Timed out selecting explicit Agents Grid mode");
}

async function assertWheelScrolls(driver, sessionId, presentationId, label) {
  const before = rendererViewport(await readTerminalDebugSnapshot(driver, presentationId));
  assert.ok(before.baseY > 0, `[${label}] Expected renderer scrollback, got ${JSON.stringify(before)}`);
  assert.equal(
    before.viewportY,
    before.baseY,
    `[${label}] Expected renderer viewport at bottom before wheel, got ${JSON.stringify(before)}`,
  );

  let after = before;
  let lastDispatch = null;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    lastDispatch = await dispatchTerminalWheel(driver, sessionId, presentationId, -480);
    assert.ok(lastDispatch.targetCount > 0, `[${label}] Expected wheel dispatch targets: ${JSON.stringify(lastDispatch)}`);
    await new Promise((resolve) => setTimeout(resolve, 150));
    after = rendererViewport(await readTerminalDebugSnapshot(driver, presentationId));
    if (after.viewportY < before.viewportY) {
      break;
    }
  }
  assert.ok(
    after.viewportY < before.viewportY,
    `[${label}] Expected wheel-up to scroll the renderer viewport: before=${JSON.stringify(before)} after=${JSON.stringify(after)} dispatch=${JSON.stringify(lastDispatch)}`,
  );
  assert.ok(
    after.parserViewportY < before.parserViewportY,
    `[${label}] Expected parser viewport to follow the renderer: before=${JSON.stringify(before)} after=${JSON.stringify(after)}`,
  );

  // Wheel back down must return to the bottom so live output resumes following.
  let settled = after;
  for (let attempt = 0; attempt < 12; attempt += 1) {
    await dispatchTerminalWheel(driver, sessionId, presentationId, 480);
    await new Promise((resolve) => setTimeout(resolve, 150));
    settled = rendererViewport(await readTerminalDebugSnapshot(driver, presentationId));
    if (settled.viewportY >= settled.baseY) {
      break;
    }
  }
  assert.equal(
    settled.viewportY,
    settled.baseY,
    `[${label}] Expected wheel-down to return the viewport to the bottom, got ${JSON.stringify(settled)}`,
  );
}

function createScrollbackMockScript() {
  const scriptPath = path.join(os.tmpdir(), `wardian-wheel-mock-${RUN_ID}.cjs`);
  const script = `
"use strict";
const providerSessionId = process.env.WARDIAN_MOCK_SESSION_ID;
if (!providerSessionId) {
  throw new Error("WARDIAN_MOCK_SESSION_ID is required");
}
const init = JSON.stringify({
  type: "init",
  session_id: providerSessionId,
  timestamp: new Date().toISOString(),
}) + "\\n";
process.stdout.write(init);
const ESC = String.fromCharCode(27);
const claudeLikeFrame = ${claudeLikeFrame.toString()};
// Claude streams diff frames nearly back-to-back while working, which keeps
// Wardian's drain loop almost permanently mid-batch. A user wheel-scroll must
// win against those in-flight output batches instead of being snapped back to
// the bottom (the live-Claude regression this test guards).
const spinnerGlyphs = ["*", "+", "x", "."];
let spin = 0;
let started = false;
let restored = false;
setInterval(() => {
  if (!started) return;
  spin += 1;
  const glyph = spinnerGlyphs[spin % spinnerGlyphs.length];
  const frame =
    ESC + "[?2026h" + ESC + "[?25l" + ESC + "[38;2;215;119;87m" + ESC + "[10;1H" + glyph +
    ESC + "[38;2;102;102;102m" + ESC + "[22C(" + spin + "s)" + ESC + "[K" +
    ESC + "[13;3H" + ESC + "[?25h" + ESC + "[m" + ESC + "[?2026l";
  process.stdout.write(frame.repeat(24));
}, 10);
let pendingInput = "";
process.stdin.on("data", (chunk) => {
  pendingInput += chunk.toString();
  const start = pendingInput.match(/${START_SCROLLBACK_MARKER} (\\d+)[\\r\\n]/u);
  if (!started && start) {
    process.stdout.write(claudeLikeFrame(Number(start[1])));
    started = true;
  }
  if (!restored && pendingInput.includes(${JSON.stringify(RESTORE_SCROLLBACK_MARKER)})) {
    restored = true;
    for (let line = 1; line <= 80; line += 1) {
      process.stdout.write("restored-wheel-" + String(line).padStart(2, "0") + "\\r\\n");
    }
  }
});
process.stdin.resume();
`;
  fs.writeFileSync(scriptPath, script, "utf8");
  return scriptPath;
}

async function waitForBrokerAndRendererScrollback(
  driver,
  sessionId,
  presentationId,
  expectedText,
) {
  const startedAt = Date.now();
  let last = null;
  while (Date.now() - startedAt < 30000) {
    const broker = await readBrokerSnapshot(driver, sessionId);
    const renderer = await readTerminalDebugSnapshot(driver, presentationId);
    const brokerText = [...broker.scrollback, broker.visible_grid].join("\n");
    const viewport = rendererViewport(renderer);
    last = { broker, renderer, brokerText, viewport };
    if (
      broker.scrollback.length > 0
      && brokerText.includes(expectedText)
      && viewport.baseY > 0
    ) {
      return last;
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`Timed out waiting for broker/renderer scrollback: ${JSON.stringify(last)}`);
}

test("desktop terminal preserves broker and renderer scrollback through owner geometry resize", { timeout: 180000 }, async (t) => {
  const harness = await createNativeHarness();
  const previousTerminalDebug = process.env.VITE_WARDIAN_TERMINAL_DEBUG;

  try {
    if (!skipNativeBuild) {
      process.env.VITE_WARDIAN_TERMINAL_DEBUG = "1";
      ensureNativeAppBuilt(harness);
    }
    assert.ok(harness.appPath);
  } catch (error) {
    t.skip(String(error));
    return;
  } finally {
    if (previousTerminalDebug === undefined) {
      delete process.env.VITE_WARDIAN_TERMINAL_DEBUG;
    } else {
      process.env.VITE_WARDIAN_TERMINAL_DEBUG = previousTerminalDebug;
    }
  }

  prepareIsolatedHome(harness);
  skipGuidedTour(harness);

  const mockScript = createScrollbackMockScript();
  const previousMockScript = process.env.WARDIAN_MOCK_SCRIPT;
  process.env.WARDIAN_MOCK_SCRIPT = mockScript;

  let session;
  try {
    session = await startNativeSession(harness);
  } catch (error) {
    t.skip(String(error));
    return;
  } finally {
    if (previousMockScript === undefined) {
      delete process.env.WARDIAN_MOCK_SCRIPT;
    } else {
      process.env.WARDIAN_MOCK_SCRIPT = previousMockScript;
    }
  }

  t.after(async () => {
    await session.close();
    fs.rmSync(mockScript, { force: true });
  });

  const { driver } = session;
  await waitForAppShell(driver, 20000);
  // Mirror the real-provider rendering audit environment: small terminal font,
  // two-column grid with a fixed row height, and a second (filler) agent.
  await driver.executeScript(() => {
    localStorage.setItem(
      "wardian-settings",
      JSON.stringify({
        state: { theme: "dark", terminalFontSize: 10, terminalFontFamily: "", autoPatchGemini: false },
        version: 0,
      }),
    );
    localStorage.setItem(
      "wardian-layout",
      JSON.stringify({
        state: {
          layout: { column_tracks: [0.5, 0.5], row_height: 420 },
          leftSidebarWidth: 260,
          rightSidebarWidth: 240,
          userTerminalOpen: false,
          userTerminalHeight: 360,
          gridStacked: false,
          previousColumnTracks: null,
        },
        version: 0,
      }),
    );
    location.reload();
  });
  await waitForAppShell(driver, 20000);
  await observeNightlyWindowResize(driver, { width: 1920, height: 1080 });

  const filler = await invokeTauri(driver, "spawn_agent", {
    req: {
      sessionName: `${SESSION_NAME}-filler`,
      agentClass: "TestClass",
      folder: harness.repoRoot,
      resumeSession: `${PROVIDER_SESSION_ID}-filler`,
      isOff: false,
      configOverride: { provider: "mock" },
    },
  });
  assert.ok(filler.session_id, "Expected filler agent to spawn");

  const agent = await invokeTauri(driver, "spawn_agent", {
    req: {
      sessionName: SESSION_NAME,
      agentClass: "TestClass",
      folder: harness.repoRoot,
      resumeSession: PROVIDER_SESSION_ID,
      isOff: false,
      configOverride: { provider: "mock" },
    },
  });
  const sessionId = agent.session_id;
  assert.match(
    sessionId,
    /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
  );
  assert.notEqual(sessionId, PROVIDER_SESSION_ID);

  await openWorkbenchSurface(driver, "agents-overview");
  // The test's fixed two-column layout is an explicit Grid contract. Leaving
  // the surface in Auto can intentionally switch to one presentation when the
  // window narrows, which would test responsive selection instead of wheel IO.
  await selectGridMode(driver);
  const card = await driver.wait(
    until.elementLocated(By.id(`agent-card-${sessionId}`)),
    20000,
  );
  await driver.wait(until.elementIsVisible(card), 20000);
  await card.click();
  await driver.wait(until.elementLocated(By.css(TERMINAL_HOST_SELECTOR)), 20000);
  if (!(await driver.executeScript(() => Boolean(window.__wardianTerminalDebug?.snapshot)))) {
    if (skipNativeBuild) {
      t.skip("Built Wardian app does not expose terminal debug snapshots; run without WARDIAN_NATIVE_SKIP_BUILD.");
      return;
    }
    assert.fail("Expected terminal debug snapshots in the native build");
  }
  const presentationId = await resolveAgentTerminalPresentationId(driver, sessionId);
  await focusAgentTerminal(driver, sessionId, presentationId);

  // Seed the cursor-addressed frame once the owned grid has settled. On a
  // startup grid a later height change could crop its final marker before the
  // first wheel event and bypass the geometry transition under test.
  const initialRows = await driver.wait(async () => {
    const snapshot = await readTerminalDebugSnapshot(driver, presentationId);
    if (!snapshot?.renderer?.ready || snapshot.broker?.ownerPresentationId !== presentationId) return false;
    const { geometry } = await readBrokerSnapshot(driver, sessionId);
    return snapshot.lastReportedSize?.cols === geometry.cols
      && snapshot.lastReportedSize?.rows === geometry.rows
      && snapshot.renderer.cols === geometry.cols
      && snapshot.renderer.rows === geometry.rows
      && geometry.rows >= 13 ? geometry.rows : false;
  }, 20_000, "Timed out settling the initial owned terminal geometry");
  await sendTerminalPresentationInput(driver, sessionId, presentationId, `${START_SCROLLBACK_MARKER} ${initialRows}\r`);

  const initialHistory = await waitForBrokerAndRendererScrollback(
    driver,
    sessionId,
    presentationId,
    "wheel-70",
  );
  const beforeSnapshot = initialHistory.renderer;
  assert.equal(
    beforeSnapshot?.broker?.ownerPresentationId,
    presentationId,
    "Expected the visible desktop presentation to own the terminal before resize",
  );
  assert.ok(
    initialHistory.broker.scrollback.length > 0,
    "Expected the broker snapshot to retain history before resize",
  );
  const replayCountBeforeResize = beforeSnapshot?.snapshotReplays?.length ?? 0;
  console.log("renderer diagnostics:", JSON.stringify({
    bufferType: beforeSnapshot?.renderer?.bufferType,
    mouseTrackingMode: beforeSnapshot?.renderer?.mouseTrackingMode,
    scrollableElement: beforeSnapshot?.renderer?.scrollableElement,
    webglActive: beforeSnapshot?.renderer?.webglActive,
  }));
  await assertWheelScrolls(driver, sessionId, presentationId, "initial");

  // The live-Claude audit failed its wheel checks after shrinking the window
  // (content reflow + terminal refit); guard that transition too.
  await observeNightlyWindowResize(driver, { width: 980, height: 980 });
  await driver.wait(async () => await driver.executeScript((sid, pid) => {
    const card = document.getElementById(`agent-card-${sid}`);
    const host = [...(card?.querySelectorAll('[data-testid="agent-terminal-host"]') ?? [])]
      .find((candidate) => candidate.getAttribute("data-terminal-presentation-id") === pid);
    return Boolean(host?.querySelector(".xterm"));
  }, sessionId, presentationId), 20_000,
  "Timed out waiting for the focused terminal presentation after the narrow resize");
  const narrowSnapshot = await readTerminalDebugSnapshot(driver, presentationId);
  console.log("narrow diagnostics:", JSON.stringify({
    cols: narrowSnapshot?.cols,
    rows: narrowSnapshot?.rows,
    rendererBaseY: narrowSnapshot?.renderer?.baseY,
    rendererViewportY: narrowSnapshot?.renderer?.viewportY,
    wheelStats: narrowSnapshot?.wheelStats,
    viewportScrollState: narrowSnapshot?.renderer?.viewportScrollState,
  }));
  // A broker resize returns a formatted vt100 snapshot. Its visible grid does
  // not include early history, so this asserts the client restores the broker
  // scrollback projection before applying that formatted grid.
  const narrowHistory = await waitForBrokerAndRendererScrollback(
    driver,
    sessionId,
    presentationId,
    "wheel-16",
  );
  const latestReplay = narrowHistory.renderer?.snapshotReplays?.at(-1);
  console.log("TERMINAL_NIGHTLY_DIAG wheel", JSON.stringify({
    initialGeometry: initialHistory.broker.geometry, narrowGeometry: narrowHistory.broker.geometry,
    viewport: await readNightlyViewport(driver), replayCountBeforeResize,
    replays: narrowHistory.renderer?.snapshotReplays?.map((entry) => ({ id: entry.snapshotId, geometry: entry.brokerGeometry })),
  }));
  assert.ok(
    (narrowHistory.renderer?.snapshotReplays?.length ?? 0) > replayCountBeforeResize,
    "Expected the owner geometry change to trigger a new broker snapshot replay",
  );
  assert.ok(latestReplay, "Expected a broker snapshot replay after owner geometry changed");
  assert.ok(
    latestReplay.brokerScrollbackRows > 0,
    "Expected the geometry snapshot to retain broker scrollback",
  );
  assert.ok(
    (latestReplay.rendererAfter?.baseY ?? 0) > 0,
    "Expected the renderer to retain scrollback after the geometry snapshot replay",
  );
  await assertWheelScrolls(driver, sessionId, presentationId, "narrow");

  await observeNightlyWindowResize(driver, { width: 1920, height: 1080 });
  await new Promise((resolve) => setTimeout(resolve, 2000));
  await sendTerminalPresentationInput(
    driver,
    sessionId,
    presentationId,
    `${RESTORE_SCROLLBACK_MARKER}\r`,
  );
  await waitForBrokerAndRendererScrollback(
    driver,
    sessionId,
    presentationId,
    "restored-wheel-80",
  );
  await assertWheelScrolls(driver, sessionId, presentationId, "restored");
});

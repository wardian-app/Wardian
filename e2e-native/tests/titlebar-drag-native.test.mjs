// @tier nightly — Runs on the nightly schedule; too slow or too broad for every pull request.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { By, Origin, until } from "selenium-webdriver";

import {
  createNativeHarness,
  ensureNativeAppBuilt,
  invokeTauri,
  prepareIsolatedHome,
  setNativeAppWindowSize,
  startNativeSession,
  waitForAppShell,
} from "../lib/harness.mjs";

const skipNativeBuild = process.env.WARDIAN_NATIVE_SKIP_BUILD === "1";
const execFileAsync = promisify(execFile);

async function dragWindowsTitlebar(appPath, point, signal) {
  signal.throwIfAborted();
  const script = fileURLToPath(new URL("../lib/windows-titlebar-drag.ps1", import.meta.url));
  const args = [
    "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script,
    "-AppPath", appPath,
  ];
  const child = spawn("powershell.exe", [
    ...args, "-ClientX", String(point.x), "-ClientY", String(point.y),
    "-ClientWidth", String(point.width), "-ClientHeight", String(point.height),
    "-Distance", String(point.distance),
  ], { windowsHide: true, stdio: ["pipe", "pipe", "pipe"] });
  let authorized = false;
  let stdout = "";
  let stderr = "";
  child.stdout.setEncoding("utf8").on("data", (chunk) => {
    stdout += chunk;
    if (!authorized && !signal.aborted && /^ready\r?\n/u.test(stdout)) {
      authorized = true;
      child.stdin.write("g");
    }
  });
  child.stderr.setEncoding("utf8").on("data", (chunk) => { stderr += chunk; });
  child.stdin.on("error", (error) => { stderr += String(error); });

  const completed = new Promise((resolve) => {
    child.once("error", (error) => resolve({ error }));
    child.once("close", (code) => resolve({ code }));
  });
  let releasePromise;
  const releaseUnfinishedPress = () => {
    if (/^pressing\r?$/mu.test(stdout) && !/^released\r?$/mu.test(stdout)) {
      releasePromise ??= execFileAsync("powershell.exe", [...args, "-ReleaseHeldButton"], {
        windowsHide: true, timeout: 5000,
      });
    }
    return releasePromise;
  };
  const cancelled = Promise.withResolvers();
  const cancel = async () => {
    try {
      if (authorized) child.stdin.end();
      const stopped = authorized
        && await Promise.race([completed.then(() => true), delay(1500, false)]);
      if (!stopped) {
        child.kill();
        // Drain the input markers if the helper exits. Also bound teardown if
        // a stalled process or an inherited pipe prevents its close event.
        await Promise.race([completed, delay(500)]);
      }
      await releaseUnfinishedPress();
      cancelled.resolve();
    } catch (error) {
      cancelled.reject(error);
    } finally {
      child.stdin.destroy();
      child.stdout.destroy();
      child.stderr.destroy();
      child.unref();
    }
  };
  signal.addEventListener("abort", cancel, { once: true });
  try {
    const result = await Promise.race([completed, cancelled.promise]);
    if (!signal.aborted) await releaseUnfinishedPress();
    if (signal.aborted) await cancelled.promise;
    signal.throwIfAborted();
    if (result.error) throw result.error;
    if (result.code !== 0 || !authorized || !/^released\r?$/mu.test(stdout)) {
      throw new Error(`Windows titlebar drag exited ${result.code}: ${stderr.trim()}`);
    }
  } finally {
    signal.removeEventListener("abort", cancel);
  }
}

test("native titlebar drag regions move the window without consuming controls", { timeout: 180000 }, async (t) => {
  const harness = await createNativeHarness();

  try {
    if (!skipNativeBuild) ensureNativeAppBuilt(harness);
    assert.ok(harness.appPath);
  } catch (error) {
    t.skip(String(error));
    return;
  }

  prepareIsolatedHome(harness);

  let session;
  try {
    session = await startNativeSession(harness);
  } catch (error) {
    t.skip(String(error));
    return;
  }

  let activeDrag;
  t.after(async () => {
    await activeDrag?.catch(() => {});
    await session.close();
  });

  const driver = session.driver;
  await waitForAppShell(driver, 30_000);
  const label = { label: "main" };
  const isMaximized = () => invokeTauri(driver, "plugin:window|is_maximized", label);
  if (await isMaximized()) {
    await invokeTauri(driver, "plugin:window|toggle_maximize", label);
    await driver.wait(async () => !await isMaximized(), 5000);
  }
  await setNativeAppWindowSize(driver, { width: 800, height: 600 });

  const dragRegions = await driver.findElements(By.css(
    '.titlebar-drag-spacer[data-tauri-drag-region]',
  ));
  assert.equal(dragRegions.length, 2);
  for (const region of dragRegions) {
    assert.equal(await region.isDisplayed(), true);
    assert.equal(await region.getCssValue("-webkit-app-region"), "drag");
  }

  const titlebar = await driver.findElement(By.css(".titlebar"));
  for (const side of ["left", "right"]) {
    const toggle = await driver.findElement(By.css(`.titlebar-${side} .titlebar-toggle`));
    await driver.wait(until.elementIsEnabled(toggle), 5000);
    const attribute = `data-${side}-collapsed`;
    const initial = await titlebar.getAttribute(attribute);
    assert.ok(initial === "true" || initial === "false", `invalid ${side} sidebar state: ${initial}`);
    // Exercise both transitions, then leave the spacer in expanded chrome.
    const states = initial === "true" ? ["false", "true", "false"] : ["true", "false"];
    for (const expected of states) {
      await toggle.click();
      await driver.wait(until.elementLocated(By.css(`.titlebar[${attribute}="${expected}"]`)), 5000);
    }
  }

  const window = driver.manage().window();
  const positioned = await window.getRect();
  const dragRegion = dragRegions[1];
  await driver.wait(async () => (await dragRegion.getRect()).width > 1, 5000,
    "right empty chrome must expose a draggable area");

  if (harness.platform === "win32") {
    // EdgeDriver moves a WebView pointer. Tauri starts the system drag using
    // the Windows cursor, so drive that cursor on the isolated window.
    const point = await driver.executeScript((region) => {
      const rect = region.getBoundingClientRect();
      const x = (rect.left + rect.right) / 2;
      const y = (rect.top + rect.bottom) / 2;
      const pixels = (css) => Math.round(css * window.devicePixelRatio);
      return {
        hitsSpacer: document.elementFromPoint(x, y) === region,
        x: pixels(x),
        y: pixels(y),
        width: pixels(innerWidth),
        height: pixels(innerHeight),
        distance: pixels(80),
      };
    }, dragRegion);
    assert.ok(point.hitsSpacer, "the drag must start inside the empty titlebar spacer");
    await invokeTauri(driver, "plugin:window|set_focus", label);
    activeDrag = dragWindowsTitlebar(harness.appPath, point, t.signal);
    await activeDrag;
  } else {
    await driver.actions({ async: true })
      .move({ origin: dragRegion })
      .press()
      .move({ origin: Origin.POINTER, x: 80, duration: 500 })
      .release()
      .perform();
  }

  const after = await window.getRect();
  assert.ok(
    Math.abs(after.x - positioned.x) >= 20 || Math.abs(after.y - positioned.y) >= 20,
    `native window did not move after empty titlebar drag: before=${JSON.stringify(positioned)} after=${JSON.stringify(after)}`,
  );
});

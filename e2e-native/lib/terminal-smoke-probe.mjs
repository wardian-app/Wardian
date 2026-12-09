export async function startTerminalSmokeProbe(driver) {
  await driver.executeScript(() => {
    const trace = [];
    window.__terminalSmokeTrace = (event) => {
      trace.push({ at: Date.now(), ...event });
      if (trace.length > 200) trace.shift();
    };
    window.__terminalSmokeEvidence = () => trace;
    const recordBounds = (type) => window.__terminalSmokeTrace({
      type, innerWidth, innerHeight, outerWidth, outerHeight,
      devicePixelRatio, visibility: document.visibilityState,
    });
    recordBounds("before-window-rect");
    window.addEventListener("resize", () => recordBounds("window-resize"));
    for (const type of ["keydown", "mousedown", "mouseup", "click"]) {
      document.addEventListener(type, (event) => {
        const option = event.target?.closest?.('[role="option"]');
        if (!option && event.key !== "o" && event.key !== "Enter") return;
        window.__terminalSmokeTrace({
          type, option: option?.getAttribute("data-surface-type"), key: event.key,
          ctrl: event.ctrlKey, meta: event.metaKey, shift: event.shiftKey,
        });
      }, { capture: true });
    }
  });
}

export async function setObservedTerminalSmokeRect(driver) {
  const rect = await driver.manage().window().setRect({ width: 1600, height: 900 });
  await driver.executeScript((windowRect) => window.__terminalSmokeTrace({
    type: "set-window-rect-returned", windowRect, innerWidth, innerHeight, outerWidth, outerHeight,
  }), rect);
}

export async function terminalSmokeEvidence(driver, sessionId, isolatedHome) {
  const browser = await driver.executeScript((sid) => {
    const debug = window.__wardianTerminalDebug;
    const hosts = [...document.querySelectorAll('[data-testid="agent-terminal-host"]')]
      .filter((host) => host.dataset.terminalSessionId === sid)
      .map((host) => {
        const id = host.dataset.terminalPresentationId;
        const value = debug?.snapshot(id);
        const renderer = value?.renderer;
        const { width, height } = host.getBoundingClientRect();
        return { id, width, height, visibility: getComputedStyle(host).visibility,
          fitCount: value?.fitCount, resizeCount: value?.resizeCount,
          reported: value?.lastReportedSize, broker: value?.broker,
          renderer: renderer && { cols: renderer.cols, rows: renderer.rows, ready: renderer.ready,
            cellWidth: renderer.cssCellWidth, cellHeight: renderer.cssCellHeight },
        };
      });
    const groupBounds = [...document.querySelectorAll('[data-testid="workbench-group"]')].map((group) => {
      const { width, height } = group.getBoundingClientRect();
      return { id: group.dataset.groupId, width, height };
    });
    return { hosts, groupBounds, innerWidth, innerHeight, outerWidth, outerHeight,
      palette: Boolean(document.querySelector('[role="dialog"][aria-label="Open Surface"]')),
      trace: window.__terminalSmokeEvidence?.() };
  }, sessionId);
  const fs = await import("node:fs");
  const path = await import("node:path");
  const log = path.join(isolatedHome, "wardian_debug.log");
  const native = fs.existsSync(log) ? fs.readFileSync(log, "utf8").split(/\r?\n/)
    .filter((line) => line.includes("TERMINAL_SMOKE_DIAG")).slice(-40) : [];
  return { browser, native };
}

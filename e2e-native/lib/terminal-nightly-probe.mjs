export async function readNightlyViewport(driver) {
  return await driver.executeScript(() => {
    const rect = (selector) => {
      const bounds = document.querySelector(selector)?.getBoundingClientRect();
      return bounds && { width: bounds.width, height: bounds.height, top: bounds.top, bottom: bounds.bottom };
    };
    return { innerWidth, innerHeight, outerWidth, outerHeight, devicePixelRatio,
      visibility: document.visibilityState, focused: document.hasFocus(),
      workbench: rect('[data-testid="workbench-host"]'),
      userTerminal: rect('[data-testid="user-terminal-host"]'),
    };
  });
}

export async function observeNightlyWindowResize(driver, request) {
  const before = await readNightlyViewport(driver);
  const actual = await driver.manage().window().setRect(request);
  console.log("TERMINAL_NIGHTLY_DIAG window", JSON.stringify({ request, before, actual, after: await readNightlyViewport(driver) }));
}

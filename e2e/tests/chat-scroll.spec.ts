import fs from "node:fs";
import path from "node:path";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { AgentChatPage } from "../../src/types";
import { previewIdentityFixture } from "../fixtures/chatPreviewIdentity";
import { committedChatFixture } from "../../src/test/committedChatFixture";
import { installWorkbenchIpcMock, makeWorkbenchDocument, makeWorkbenchSurface } from "../fixtures/workbenchIpcMock";

async function openChat(page: Page, phone: boolean, provider: string,
  read: (detail?: string | null, before?: string | null) => Promise<AgentChatPage>, sessionTab = false) {
  const agent = { session_id: "synthetic-agent", session_name: "Report review", agent_class: "Coder", provider };
  if (phone) {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.addInitScript(() => localStorage.setItem("wardian.remote.agentDefaultViewMode", "chat"));
    const agents = [{ ...agent, workspace: "<agent-workspace>", status: "Idle", latest_text: null }];
    const responses: Record<string, unknown> = {
      session: { csrf_nonce: "fixture", expires_at: "2099-01-01T00:00:00Z", absolute_expires_at: "2099-01-01T00:00:00Z" },
      agents: { agents }, watchlists: { watchlists: [], teams: [], prefs: null }, queue: { items: [] },
      automations: { automations: [] }, "ws-ticket": { ticket: "fixture", expires_at: "2099-01-01T00:00:00Z" },
    };
    await page.route("**/remote/api/**", async (route) => {
      const url = new URL(route.request().url());
      const key = url.pathname.split("/").pop()!;
      await route.fulfill({ json: key === "chat" ? await read(url.searchParams.get("detail"), url.searchParams.get("before")) : responses[key] ?? {} });
    });
    await page.routeWebSocket("**/remote/api/status-stream", (socket) => {
      socket.onMessage(() => socket.send(JSON.stringify({ type: "agent_status", agents })));
    });
    await page.goto("/remote", { waitUntil: "domcontentloaded" });
    await page.getByRole("button", { name: "Open Report review details" }).click();
  } else {
    await page.setViewportSize({ width: 1280, height: 820 });
    await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
    const document = makeWorkbenchDocument({ surfaces: [sessionTab
      ? makeWorkbenchSurface("session", "agent-session", { resource_key: agent.session_id })
      : makeWorkbenchSurface("overview", "agents-overview"), makeWorkbenchSurface("metrics", "dashboard")],
      shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
    await installWorkbenchIpcMock(page, { agents: [{ ...agent, folder: "/workspace/sample", is_off: sessionTab }],
      responses: { load_agent_chat_page: await read(), list_provider_model_catalog: { provider, models: [], default_effort: null, refresh_error: null } },
      load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" } });
    await page.exposeFunction("syntheticRead", read);
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await expect(page.getByTestId("chat-composer")).toBeInViewport({ timeout: 20_000 });
    await page.evaluate(() => {
      const { __TAURI_INTERNALS__: ipc, syntheticRead } = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, string>) => Promise<unknown> };
        syntheticRead: (detail?: string, before?: string) => Promise<unknown>;
      };
      const invoke = ipc.invoke;
      ipc.invoke = (command, args) => command === "load_agent_chat_page" ? syntheticRead(args?.detailRef, args?.cursor) : invoke(command, args);
    });
  }
  return page.locator(".chat-transcript-scroll");
}

test("Desktop restores the paged reading position after a suspended tab remounts", async ({ page }) => {
  const fixture = committedChatFixture();
  const rows = (group: string) => Array.from({ length: 40 }, (_, i) => ({
    ...fixture.events[4], id: group + i, provider: "mock", text: group + " paragraph " + i, metadata: {},
  }));
  const recent = { ...fixture.page, presentation: null, events: rows("Recent"), next_before: "saved-history" };
  const older = { ...recent, events: rows("Older"), next_before: "earliest", older_page: true };
  const earliest = { ...older, events: rows("Earliest"), next_before: null };
  const scroll = await openChat(page, false, "mock", async (_, before) =>
    before === "saved-history" ? older : before === "earliest" ? earliest : recent, true);
  const pageBack = () => scroll.evaluate((node) => { node.scrollTop = 0; });
  await expect(scroll.getByText("Recent paragraph 39")).toBeInViewport();
  await pageBack();
  await expect(scroll.getByText("Older paragraph 20", { exact: true })).toBeAttached();
  await expect.poll(() => scroll.evaluate((node) => node.scrollTop)).toBeGreaterThan(160);
  await pageBack();
  const reading = scroll.getByText("Earliest paragraph 20", { exact: true });
  await reading.scrollIntoViewIfNeeded();
  await expect(reading).toBeInViewport();
  const top = () => reading.evaluate((node) => node.getBoundingClientRect().top);
  const before = await top();
  await page.getByRole("tab", { name: "Dashboard", exact: true }).click();
  await expect(scroll).toHaveCount(0);
  await page.getByRole("tab").first().click();
  await expect(reading).toBeInViewport();
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(2);
  await scroll.getByText("Jump to latest").click();
  await expect(scroll.getByText("Recent paragraph 39")).toBeInViewport();
  await expect(reading).toHaveCount(0);
});

test("Desktop restores a qualified answer after its original renderer unmounts", async ({ page }) => {
  const { canonical, prefix, closed } = previewIdentityFixture();
  const initial: AgentChatPage = { ...canonical, presentation: { version: 1, payload: { ...prefix, preview_bridge: null } } };
  const answer = Array.from({ length: 60 }, (_, i) => "Review paragraph " + i).join("\n\n");
  const qualified = { ...closed, events: closed.events.map((event) =>
    event.id === "source:answer" || event.id === "source:prompt"
      ? { ...event, text: event.role === "user" ? "Prompt preview." : "Review preview.",
        metadata: { ...event.metadata, chat_detail_ref: event.id } } : event) };
  let current = initial;
  let release!: () => void;
  let defer = false;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  const scroll = await openChat(page, false, "codex", async (detail) => {
    if (!detail) return current;
    if (defer) await pending;
    return { ...current, events: [], detail: { event_id: detail,
      text: detail === "source:answer" ? answer : "Review the full sample.", complete: true, next: null } };
  }, true);
  await expect(scroll.getByTestId("chat-committed-turn")).toBeVisible();
  current = qualified;
  const reading = scroll.getByText("Review paragraph 36", { exact: true });
  await expect(reading).toBeAttached({ timeout: 15_000 });
  await reading.evaluate((node) => node.scrollIntoView({ block: "center" }));
  await expect(reading).toBeInViewport();
  const top = () => reading.evaluate((node) => node.getBoundingClientRect().top);
  const before = await top();
  defer = true;
  await page.getByRole("tab", { name: "Dashboard", exact: true }).click();
  await expect(scroll).toHaveCount(0);
  await page.getByRole("tab").first().click();
  await expect(scroll.getByText("Prompt preview.")).toBeVisible();
  await expect(scroll.getByText("Review preview.")).toBeVisible();
  release();
  await expect(scroll.getByText("Review the full sample.")).toBeAttached();
  await expect(reading).toBeInViewport();
  await scroll.evaluate(async () => {
    const start = performance.now();
    while (performance.now() - start < 550) await new Promise(requestAnimationFrame);
  });
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(2);
});

// Include the first paint of the update, independently of the polling interval.
async function measure(scroll: Locator, trigger: () => Promise<void>, marker: string) {
  const trace = await scroll.evaluateHandle((node) => {
    const state = { frames: [node.scrollTop], height: node.scrollHeight, stop: false };
    const record = () => {
      state.frames.push(node.scrollTop);
      if (!state.stop) requestAnimationFrame(record);
    };
    requestAnimationFrame(record);
    return state;
  });
  await trigger();
  await expect(scroll.getByText(marker, { exact: true })).toBeAttached({ timeout: 15_000 });
  const sample = await scroll.evaluate(async (node, state) => {
    const start = performance.now();
    while (performance.now() - start < 550) await new Promise(requestAnimationFrame);
    state.stop = true;
    const steps = state.frames.slice(1).map((top, i) => top - state.frames[i]);
    return { growth: node.scrollHeight - state.height, peak: Math.max(...steps), reverse: Math.min(...steps),
      moves: steps.filter((step) => step > 0).length, gap: node.scrollHeight - node.clientHeight - node.scrollTop };
  }, trace);
  await trace.dispose();
  return sample;
}

for (const [surface, provider] of [["Desktop", "codex"], ["Remote", "claude"]] as const) {
  test(surface + " follows live Chat growth and leaves a reader in place", async ({ page }) => {
    const phone = surface === "Remote";
    await page.emulateMedia({ reducedMotion: "no-preference" });
    const fixture = committedChatFixture();
    const message = (id: string, text: string) => ({ ...fixture.events[4], provider, id, text, metadata: {} });
    const paragraphs = (count: number) => Array.from({ length: count }, (_, i) => "Section " + (i + 1) + " checked.").join("\n\n");
    const history = Array.from({ length: 6 }, (_, i) => message("history-" + i, "Report " + i + "\n\n" + paragraphs(7)));
    let model: AgentChatPage = { ...fixture.page, events: history, presentation: null };
    let release!: () => void;
    const body = new Promise<void>((resolve) => { release = resolve; });
    const scroll = await openChat(page, phone, provider, async (detail) => {
      if (!detail) return model;
      await body;
      return { ...model, events: [], detail: { event_id: "saved", text: paragraphs(35) + "\n\nFull report.", complete: true, next: null } };
    });
    const refresh = async () => {
      if (phone) await page.getByRole("button", { name: "Refresh chat", exact: true }).click();
    };
    await expect(scroll.getByText("Report 5", { exact: true })).toBeAttached();
    const bottom = () => scroll.evaluate(async (node) => {
      node.scrollTop = node.scrollHeight;
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
    });
    await bottom();
    const append = await measure(scroll, async () => {
      model = { ...model, revision: "append", events: [...history, message("answer", paragraphs(14) + "\n\n**First pass.**")] };
      await refresh();
    }, "First pass.");
    await bottom();
    const growth = await measure(scroll, async () => {
      model = { ...model, revision: "growth", events: [...history, message("answer", paragraphs(26) + "\n\n**Second pass.**")] };
      await refresh();
    }, "Second pass.");
    await bottom();
    model = { ...model, revision: "detail", events: [...model.events, { ...message("saved", "Saved report."), metadata: { chat_detail_ref: "report" } }] };
    await refresh();
    await expect(scroll.getByText("Saved report.")).toBeAttached({ timeout: 15_000 });
    await bottom();
    const delayed = await measure(scroll, async () => release(), "Full report.");
    console.log("Chat frames", surface, JSON.stringify({ append, growth, delayed }));
    // Interrupt an in-flight scroll before the next frame, as with a scrollbar drag.
    const interrupt = await scroll.evaluateHandle((node) => {
      const start = node.scrollTop;
      const result = { top: -1 };
      const interruptNextMove = () => {
        if (node.scrollTop <= start) requestAnimationFrame(interruptNextMove);
        else {
          node.scrollTop -= 120;
          result.top = node.scrollTop;
        }
      };
      requestAnimationFrame(interruptNextMove);
      return result;
    });
    const interrupted = await measure(scroll, async () => {
      model = { ...model, revision: "interrupt", events: [...model.events, message("extra", paragraphs(24) + "\n\nMore checks.")] };
      await refresh();
    }, "More checks.");
    expect(interrupted.gap).toBeGreaterThan(100);
    expect(await scroll.evaluate((node, result) => Math.abs(node.scrollTop - result.top), interrupt)).toBeLessThanOrEqual(1);
    await interrupt.dispose();
    const reading = scroll.getByText("Report 3", { exact: true });
    await reading.scrollIntoViewIfNeeded();
    const offset = () => reading.evaluate((element) => element.getBoundingClientRect().top
      - element.closest(".chat-transcript-scroll")!.getBoundingClientRect().top);
    await expect(reading).toBeInViewport();
    const before = await offset();
    model = { ...model, revision: "reading", events: [...model.events,
      { ...fixture.events[0], provider }, { ...fixture.events[3], provider }, message("finished", "Review finished.")] };
    await refresh();
    await expect(scroll.getByText("Review finished.")).toBeAttached({ timeout: 15_000 });
    await expect(reading).toBeInViewport();
    expect(Math.abs(await offset() - before)).toBeLessThanOrEqual(2);
    if (phone) {
      await page.getByRole("button", { name: "Terminal", exact: true }).click();
      await page.getByRole("button", { name: "Chat", exact: true }).click();
    } else {
      await page.getByRole("tab", { name: "Dashboard", exact: true }).click();
      await page.getByRole("tab", { name: "Agents", exact: true }).click();
    }
    await expect(reading).toBeInViewport();
    const drift = Math.abs(await offset() - before);
    expect(drift).toBeLessThanOrEqual(2);

    await page.emulateMedia({ reducedMotion: "reduce" });
    await bottom();
    const reduced = await measure(scroll, async () => {
      model = { ...model, revision: "reduced", events: [...model.events,
        message("details", paragraphs(18) + "\n\n### Review summary\n\n**All 18 sections passed.**\n\n"
          + "- Links resolve correctly.\n- Tables match the source data.\n- The appendix is up to date.\n\nChecks complete.")] };
      await refresh();
    }, "Checks complete.");
    console.log("Chat reading", surface, JSON.stringify({ interruptedGap: interrupted.gap, drift, reduced }));
    expect(reduced.moves).toBeLessThanOrEqual(1);
    const directory = process.env.WARDIAN_SCROLL_SCREENSHOTS;
    if (directory) {
      fs.mkdirSync(directory, { recursive: true });
      await page.screenshot({ path: path.join(directory, surface + "-tail-2040.png") });
    }
    expect(Math.abs(reduced.gap)).toBeLessThanOrEqual(1);
    if (phone) {
      const notice = "<task-notification>\n<summary>Review notes</summary>\n" + paragraphs(40) + "\n</task-notification>";
      model = { ...model, revision: "manual", events: [...model.events,
        { ...message("notice", notice), role: "user" }] };
      await refresh();
      const toggle = scroll.locator("summary").filter({ hasText: "Review notes" });
      await expect(toggle).toBeInViewport();
      const top = await scroll.evaluate((node) => node.scrollTop);
      await toggle.click();
      await expect(scroll.locator("pre").filter({ hasText: "Section 40 checked." })).toBeVisible();
      await scroll.evaluate(async () => { await new Promise(requestAnimationFrame); await new Promise(requestAnimationFrame); });
      expect(await scroll.evaluate((node) => node.scrollTop)).toBe(top);
    }
    for (const sample of [append, growth, delayed]) {
      expect.soft(sample.growth).toBeGreaterThan(200);
      expect.soft(Math.abs(sample.gap)).toBeLessThanOrEqual(1);
      expect.soft(sample.moves).toBeGreaterThan(2);
      expect.soft(sample.reverse).toBeGreaterThanOrEqual(-1);
    }
  });
}

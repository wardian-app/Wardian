import { expect, test } from "@playwright/test";
import { splitCodexFinalFixture } from "../../src/test/committedChatFixture";
import type { AgentChatPage } from "../../src/types";
import { installWorkbenchIpcMock, makeWorkbenchDocument, makeWorkbenchSurface } from "../fixtures/workbenchIpcMock";

for (const surface of ["desktop", "remote"] as const) {
  test(`${surface} keeps one Codex answer when Older joins a split final`, async ({ page }) => {
    const { page: older, response, events } = splitCodexFinalFixture();
    older.generation = "a".repeat(64);
    older.revision = `archive1:${older.generation}:${"b".repeat(64)}`;
    older.archive_read_ready = true;
    older.older_page = true;
    for (const event of events) event.metadata.chat_archive_positioned = true;
    const agent = { session_id: older.session_id, session_name: "Configuration check", agent_class: "Coder",
      provider: "codex", workspace: "Sample", status: "Idle", latest_text: null };
    const later = Array.from({ length: 87 }, (_, index) => ({ ...events[0], id: `request-${index}`,
      text: `Check sample ${index + 1}.`, sequence: 12 + index }));
    const recent: AgentChatPage = { ...older, older_page: false,
      presentation: { version: 1, payload: { turns: [], items: [], state_event_refs: [], legacy_turns: [], detail: null } },
      events: [response, ...later.slice(0, 79)], next_before: "answer" };
    if (surface === "desktop") {
      await page.setViewportSize({ width: 1280, height: 800 });
      await page.addInitScript(() => localStorage.setItem("wardian-settings",
        JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
      const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
        shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
      await installWorkbenchIpcMock(page, { agents: [{ ...agent, folder: "/workspace/sample", is_off: false }],
        responses: { load_agent_chat_page: recent,
          list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null } },
        load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "sample" } });
      await page.goto("/", { waitUntil: "domcontentloaded" });
      await page.evaluate((older) => {
        const ipc = (window as unknown as { __TAURI_INTERNALS__: {
          invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__;
        const original = ipc.invoke;
        ipc.invoke = (command, args) => command === "load_agent_chat_page" && args?.cursor === "answer"
          ? Promise.resolve(older) : original(command, args);
      }, older);
    } else {
      // Remote opens eight rows, then requests full Older pages.
      await page.setViewportSize({ width: 390, height: 844 });
      await page.addInitScript(() => localStorage.setItem("wardian.remote.agentDefaultViewMode", "chat"));
      const initial = { ...recent, events: later.slice(79), next_before: "recent" };
      await page.route("**/remote/api/**", async (route) => {
        const url = new URL(route.request().url());
        const cursor = url.searchParams.get("before");
        const responses: Record<string, unknown> = {
          "/remote/api/session": { csrf_nonce: "sample", expires_at: "2099-01-01T00:00:00Z", absolute_expires_at: "2099-01-01T00:00:00Z" },
          "/remote/api/agents": { agents: [agent] }, "/remote/api/watchlists": { watchlists: [], teams: [], prefs: null },
          "/remote/api/queue": { items: [] }, "/remote/api/automations": { automations: [] },
          "/remote/api/ws-ticket": { ticket: "sample", expires_at: "2099-01-01T00:00:00Z" },
          [`/remote/api/agents/${agent.session_id}/chat`]: cursor === "answer" ? older
            : cursor === "recent" ? { ...recent, older_page: true } : initial,
        };
        await route.fulfill({ json: responses[url.pathname] ?? {} });
      });
      await page.routeWebSocket("**/remote/api/status-stream", (socket) =>
        socket.onMessage(() => socket.send(JSON.stringify({ type: "agent_status", agents: [agent] }))));
      await page.goto("/remote", { waitUntil: "domcontentloaded" });
      await page.getByRole("button", { name: "Open Configuration check details" }).click();
    }
    const more = page.getByRole("button", { name: "Load older transcript" });
    const answer = page.getByText(response.text!, { exact: true });
    const turn = page.getByTestId("chat-committed-turn");
    if (surface === "remote") {
      await expect(more).toBeEnabled({ timeout: 30_000 });
      await more.evaluate((button) => (button as HTMLButtonElement).click());
    }
    await expect(answer).toHaveCount(1, { timeout: 30_000 });
    await expect(turn).toHaveCount(0);
    // The standalone answer is the first visible row when scrolling triggers Older.
    const before = await answer.evaluate((element) => {
      element.scrollIntoView({ block: "start", behavior: "instant" });
      return element.getBoundingClientRect().top;
    });
    await expect(turn.getByText(response.text!, { exact: true })).toBeVisible();
    expect(await answer.count()).toBe(1);
    await expect(turn).toBeVisible();
    await expect(more).toHaveCount(0);
    await expect.poll(async () => Math.abs(await answer.evaluate((element) => element.getBoundingClientRect().top) - before))
      .toBeLessThan(4);
    const jump = page.getByRole("button", { name: "Jump to latest" });
    await jump.scrollIntoViewIfNeeded();
    await expect(answer).toBeInViewport();
    if (process.env.WARDIAN_FINAL_SCREENSHOTS) {
      await page.screenshot({ path: `${process.env.WARDIAN_FINAL_SCREENSHOTS}/older-final-${surface}.png`, animations: "disabled" });
    }
    await jump.click();
    await expect(turn).toHaveCount(0);
    await expect(more).toBeEnabled();
    await expect(answer).toHaveCount(surface === "desktop" ? 1 : 0);
  });
}

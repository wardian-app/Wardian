import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";
import { committedChatFixture } from "../../src/test/committedChatFixture";
import { installWorkbenchIpcMock, makeWorkbenchDocument, makeWorkbenchSurface } from "../fixtures/workbenchIpcMock";

test("Desktop Chat renders a committed reply between ordinary polls", async ({ page }) => {
  const fixture = committedChatFixture();
  const initial = { ...fixture.page, presentation: null, events: fixture.events.slice(0, 1) };
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(page, { agents: [{ session_id: initial.session_id, session_name: "Synthetic report review",
    agent_class: "Coder", provider: "codex", folder: "/workspace/sample", is_off: false }], responses: {
      load_agent_chat_page: initial,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null },
    },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" } });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const scroll = page.getByTestId("agent-chat-scroll-region");
  await expect(scroll.getByText(initial.events[0].text!, { exact: true })).toBeVisible({ timeout: 20_000 });
  const answer = scroll.getByText("All 42 tests passed.", { exact: true });
  await expect(answer).toHaveCount(0);
  const started = Date.now();
  await page.evaluate((reply) => {
    const { __TAURI_INTERNALS__: ipc, __WARDIAN_WORKBENCH_IPC_MOCK__: runtime } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
      __WARDIAN_WORKBENCH_IPC_MOCK__: { emit: (event: string, payload: unknown) => void };
    };
    const invoke = ipc.invoke;
    ipc.invoke = (command, args) => command === "load_agent_chat_page" ? Promise.resolve(reply) : invoke(command, args);
    runtime.emit("chat-archive-changed", reply.session_id);
  }, { ...initial, revision: "reply", events: fixture.events });
  await answer.waitFor({ state: "visible", timeout: 2000 });
  console.log("Desktop append to visible", Date.now() - started);
  const directory = process.env.WARDIAN_ARRIVAL_SCREENSHOT_DIR;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await page.getByTestId("agent-chat-transcript").screenshot({ path: path.join(directory, "desktop-arrival.png"), animations: "disabled" });
  }
});

test("Desktop Chat shows the completed answer across a long work tail", async ({ page }) => {
  const fixture = committedChatFixture();
  const positioned = { chat_archive_positioned: true };
  const answer = { ...fixture.events[4], metadata: { ...positioned, provider_phase: "final_answer" } };
  const tail = Array.from({ length: 283 }, (_, index) => index % 5 === 1
    ? { ...fixture.events[2], id: "note-" + index, metadata: { ...positioned, provider_phase: "commentary" } }
    : { ...fixture.events[3], id: "tool-" + index, metadata: positioned });
  const generation = "a".repeat(64);
  const initial = { ...fixture.page, presentation: null, generation, revision: `archive1:${generation}:${"b".repeat(64)}`,
    progress: "archive_history_unverified" as const, events: tail.slice(-80), next_before: "older", latest_answer: answer };
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(page, { agents: [{ session_id: initial.session_id, session_name: "Synthetic report review",
    agent_class: "Coder", provider: "codex", folder: "/workspace/sample", is_off: false }], responses: {
      load_agent_chat_page: initial,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null },
    },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" } });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const scroll = page.getByTestId("agent-chat-scroll-region");
  await expect(scroll.getByText("Earlier work", { exact: true })).toBeVisible();
  await expect(scroll.getByText("Load older transcript")).toBeVisible();
  const response = scroll.getByText("All 42 tests passed.", { exact: true });
  await expect(response).toBeInViewport();
  const directory = process.env.WARDIAN_ANSWER_SCREENSHOT_DIR;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await page.getByTestId("agent-chat-transcript").screenshot({ path: path.join(directory, "desktop-tail-2036.png"), animations: "disabled" });
  }
  await page.evaluate(({ initial, tail, answer }) => {
    const { __TAURI_INTERNALS__: ipc } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    };
    const invoke = ipc.invoke;
    ipc.invoke = (command, args) => {
      if (command !== "load_agent_chat_page" || !args?.cursor) return invoke(command, args);
      const end = args.cursor === "older" ? tail.length - 80 : Number(args.cursor);
      const start = Math.max(0, end - 80);
      return Promise.resolve({ ...initial, latest_answer: null, older_page: true,
        events: start ? tail.slice(start, end) : [answer, ...tail.slice(0, end)], next_before: start ? String(start) : null });
    };
  }, { initial, tail, answer });
  const older = scroll.getByRole("button", { name: "Load older transcript" });
  await older.click();
  await expect(scroll.getByText("Jump to latest")).toBeVisible();
  await expect(response).toHaveCount(0);
  await older.click();
  await older.click();
  await expect(older).toHaveCount(0);
  await expect(response).toHaveCount(1);
  await expect(scroll.getByText("Latest answer")).toHaveCount(0);
  await scroll.getByText("Jump to latest").click();
  await expect(scroll.getByText("Latest answer")).toBeVisible();
  await expect(response).toBeInViewport();
});

test("Desktop pending Chat keeps its answer in view when earlier history arrives", async ({ page }) => {
  const fixture = committedChatFixture();
  const answer = fixture.events[fixture.events.length - 1];
  const message = (id: string, text: string) => ({ ...answer, id, text, metadata: {} });
  // Keep the initial transcript scrollable even with compact message rows.
  const recent = Array.from({ length: 36 }, (_, index) =>
    message(`recent-${index}`, `Recent report note ${index + 1}.`));
  const initial = { ...fixture.page, presentation: null, progress: "provisional" as const, events: [
    ...recent, { ...message("prompt", "Review the synthetic report."), role: "user" as const },
    message("answer", "The synthetic report is ready."),
  ] };
  const history = Array.from({ length: 28 }, (_, index) =>
    message(`history-${index}`, `Earlier history entry ${index + 1}.`));
  const refresh = { ...initial, revision: "captured-earlier-history", progress: "indexing" as const, events: [...history, ...initial.events] };
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(page, { agents: [{ session_id: initial.session_id, session_name: "Synthetic report review",
    agent_class: "Coder", provider: "codex", folder: "/workspace/sample", is_off: false }], responses: {
      load_agent_chat_page: initial,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null },
    },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" } });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const scroll = page.getByTestId("agent-chat-scroll-region");
  const target = scroll.getByText("The synthetic report is ready.", { exact: true });
  await expect(target).toBeAttached({ timeout: 20_000 });
  // The initial card layout can put the composer partly below the viewport.
  // Wait for it to fit before setting the scroll position we will preserve.
  await expect(page.getByTestId("chat-composer")).toBeInViewport({ ratio: 1 });
  await scroll.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect(target).toBeInViewport({ ratio: 0.95 });
  expect(await scroll.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
  const before = await target.evaluate((element) => element.getBoundingClientRect().top);
  await page.evaluate((reply) => {
    const { __TAURI_INTERNALS__: ipc } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    };
    const invoke = ipc.invoke;
    ipc.invoke = (command, args) => command === "load_agent_chat_page" ? Promise.resolve(reply) : invoke(command, args);
  }, refresh);
  await expect(scroll).toHaveAttribute("data-chat-page-scope", /captured-earlier-history/);
  await expect(scroll.locator("[data-chat-row-key]").last()).toHaveAttribute("data-chat-row-key", "answer");
  await expect(target).toBeInViewport({ ratio: 0.95 });
  const after = await target.evaluate((element) => element.getBoundingClientRect().top);
  expect(Math.abs(after - before)).toBeLessThanOrEqual(2);
  const directory = process.env.WARDIAN_PENDING_REFRESH_SCREENSHOT_DIR;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await page.getByTestId("agent-chat-view").screenshot({ path: path.join(directory, "desktop-pending-refresh.png"), animations: "disabled" });
  }
});


test("Desktop Chat keeps the viewport anchored while inline messages load", async ({ page }) => {
  const fixture = committedChatFixture();
  const answer = { ...fixture.events[fixture.events.length - 1], metadata: {} };
  const messages = Array.from({ length: 36 }, (_, index) => ({
    ...answer, id: "note-" + index, text: "Synthetic note " + (index + 1),
    metadata: index === 31 || index === 34 ? { chat_detail_ref: "body-" + index } : {},
  }));
  const initial = { ...fixture.page, presentation: null, events: [...messages, answer].map((event) => ({ ...event, metadata: {} })) };
  const withDetails = { ...initial, revision: "inline-details-admitted", events: [...messages, answer] };
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(page, { agents: [{ session_id: initial.session_id, session_name: "Synthetic report review",
    agent_class: "Coder", provider: "codex", folder: "/workspace/sample", is_off: false }], responses: {
      load_agent_chat_page: initial,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null },
    },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" } });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const scroll = page.getByTestId("agent-chat-scroll-region");
  const answerText = scroll.getByText("All 42 tests passed.", { exact: true });
  await expect(page.getByTestId("chat-composer")).toBeInViewport({ ratio: 1 });
  await expect(answerText).toBeInViewport();
  await page.evaluate((fixturePage) => {
    const { __TAURI_INTERNALS__: ipc } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    };
    const invoke = ipc.invoke;
    ipc.invoke = (command, args) => {
      if (command !== "load_agent_chat_page") return invoke(command, args);
      if (typeof args?.detailRef !== "string") return Promise.resolve(fixturePage);
      const index = args.detailRef === "body-31" ? 31 : 34;
      window.document.documentElement.setAttribute("data-synthetic-detail", String(index));
      return new Promise((resolve) => window.document.addEventListener("release-synthetic-detail-" + index, () => resolve({
        ...fixturePage, events: [], detail: {
          event_id: "note-" + index, complete: true, next: null,
          text: Array.from({ length: 70 }, (_, paragraph) => "Paragraph " + (paragraph + 1) + " of saved note " + index + ".").join("\n\n"),
        },
      }), { once: true }));
    };
  }, withDetails);
  const documentRoot = page.locator("html");
  await expect(documentRoot).toHaveAttribute("data-synthetic-detail", "31");
  await scroll.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect(scroll.getByText("Synthetic note 32", { exact: true })).toBeInViewport();
  await expect(answerText).toBeInViewport();
  await page.evaluate(() => window.document.dispatchEvent(new Event("release-synthetic-detail-31")));
  await expect(scroll.getByText("Paragraph 70 of saved note 31.", { exact: true })).toBeAttached();
  await expect(answerText).toBeInViewport();

  const directory = process.env.WARDIAN_PENDING_REFRESH_SCREENSHOT_DIR;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await page.getByTestId("agent-chat-view").screenshot({ path: path.join(directory, "desktop-inline-body-position.png"), animations: "disabled" });
  }

  const reading = scroll.getByText("Paragraph 35 of saved note 31.", { exact: true });
  await reading.scrollIntoViewIfNeeded();
  await expect(reading).toBeInViewport();
  const before = await reading.evaluate((element) => element.getBoundingClientRect().top);
  await expect(documentRoot).toHaveAttribute("data-synthetic-detail", "34");
  await page.evaluate(() => window.document.dispatchEvent(new Event("release-synthetic-detail-34")));
  await expect(scroll.getByText("Paragraph 70 of saved note 34.", { exact: true })).toBeAttached();
  expect(Math.abs(await reading.evaluate((element) => element.getBoundingClientRect().top) - before)).toBeLessThanOrEqual(2);
});

test("Desktop Chat keeps the prompt in the composer while sending", async ({ page }) => {
  const { page: initial } = committedChatFixture();
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const workbench = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(page, { agents: [{ session_id: initial.session_id, session_name: "Sample report review",
    agent_class: "Coder", provider: "codex", folder: "/workspace/sample", is_off: false }], responses: {
      load_agent_chat_page: initial,
      update_chat_draft_presence: null,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null },
    },
    load_result: { source: "primary", document: workbench, notice: null, durable_revision: workbench.revision, durable_token: "synthetic-state" } });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const chat = page.getByTestId("agent-chat-view");
  const input = chat.getByLabel("Message agent");
  await expect(chat).toBeVisible();
  await page.evaluate((sessionId) => {
    const runtime = (window as unknown as {
      __WARDIAN_WORKBENCH_IPC_MOCK__: { emit: (name: string, payload: unknown) => void };
    }).__WARDIAN_WORKBENCH_IPC_MOCK__;
    runtime.emit("agent-metrics", [{
      session_id: sessionId, runtime_generation: 7, current_status: "Idle", cpu_usage: 0,
      memory_mb: 0, uptime_seconds: 0, query_count: 0, init_timestamp: null, log_path: null,
    }]);
  }, initial.session_id);
  await expect(input).toBeEditable();
  await page.evaluate(() => {
    const { __TAURI_INTERNALS__: ipc } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    };
    const invoke = ipc.invoke;
    ipc.invoke = (command, args) => command === "submit_prompt_to_agent" ? new Promise((resolve) => {
      document.addEventListener("accept-synthetic-send", () => resolve({ delivery_state: "provider_accepted" }), { once: true });
    }) : invoke(command, args);
  });
  const setStatus = (status: string) => page.evaluate(({ id, status }) => {
    const runtime = (window as unknown as {
      __WARDIAN_WORKBENCH_IPC_MOCK__: { emit: (name: string, payload: unknown) => void };
    }).__WARDIAN_WORKBENCH_IPC_MOCK__;
    runtime.emit("agent-status-updated", { session_id: id, current_status: status });
  }, { id: initial.session_id, status });
  await setStatus("Processing...");
  const prompt = "Summarize the sample report in three bullets.";
  await input.fill(prompt);
  await chat.getByRole("button", { name: "Queue message" }).click();
  await expect(input).toBeFocused();
  await expect(chat.getByText(/Queued until idle/)).toBeVisible();
  const evidence = process.env.WARDIAN_COMPOSER_EVIDENCE;
  if (evidence) await chat.getByTestId("chat-composer").screenshot({ path: path.join(evidence, "desktop-queue.png") });
  await setStatus("Idle");
  await expect(chat.getByRole("button", { name: "Sending message" })).toBeVisible();
  await expect(input).toHaveValue(prompt);
  await expect(input).toBeFocused();
  await expect(input).toBeEditable();
  await expect(chat.getByTestId("agent-chat-scroll-region").getByText(prompt, { exact: true })).toHaveCount(0);
  const directory = process.env.WARDIAN_PENDING_REFRESH_SCREENSHOT_DIR;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await chat.screenshot({ path: path.join(directory, "desktop-prompt-sending.png"), animations: "disabled" });
  }
  for (const shortcut of ["Control+a", "Meta+a"]) {
    await input.press("End");
    await input.press(shortcut);
    expect(await input.evaluate((node: HTMLTextAreaElement) => [node.selectionStart, node.selectionEnd])).toEqual([0, prompt.length]);
  }
  await page.keyboard.type("New draft");
  await page.evaluate(() => document.dispatchEvent(new Event("accept-synthetic-send")));
  await expect(chat.getByRole("button", { name: "Sending message" })).toHaveCount(0);
  await expect(input).toHaveValue("New draft");
  await expect(input).toBeFocused();
});

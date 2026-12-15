import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { expect, test } from "@playwright/test";
import { committedChatFixture } from "../../src/test/committedChatFixture";
import { installWorkbenchIpcMock, makeWorkbenchDocument, makeWorkbenchSurface } from "../fixtures/workbenchIpcMock";

test("Desktop Chat opens the original HTML page while changed files still open as source", async ({ page, browser }, testInfo) => {
  const folder = testInfo.outputPath("Generated pages");
  const prototype = path.join(folder, "Sample report.HTML");
  const source = '<link rel="stylesheet" href="theme.css"><main><small>FIELD NOTES</small><h1>Spring report</h1><p>All observations are ready for review.</p></main>';
  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(prototype, source);
  fs.writeFileSync(path.join(folder, "theme.css"), "body { font: 18px system-ui; background: #eef6f4; color: #15443e; margin: 3em } small { letter-spacing: .2em }");
  const fixture = committedChatFixture();
  const report = pathToFileURL(prototype).href;
  const answer = "The report is ready. [Open the spring report](" + report + ") or [view the summary](<Summary page.htm>).";
  const events = [fixture.events[0], { ...fixture.events[1], title: "Edit", status: "running" as const,
    metadata: { tool_name: "Edit", tool_input: { file_path: "index.html", old_string: "old", new_string: "new" } } },
    { ...fixture.events[4], text: answer }];
  await page.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({
    state: { gridCardDisplayMode: "chat", externalEditor: "vscode" }, version: 2,
  })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  const ipc = await installWorkbenchIpcMock(page, {
    agents: [{ session_id: fixture.page.session_id, session_name: "Report review", agent_class: "Coder",
      provider: "codex", folder: "/workspace/sample", is_off: false }],
    files: [prototype, "/workspace/sample/Summary page.htm", "/workspace/sample/index.html"].map((file) =>
      ({ path: file, renderer_kind: "text", content: source })),
    responses: { load_agent_chat_page: { ...fixture.page, events, presentation: null },
      terminal_link_target_exists: true, open_in_external_editor: null,
      list_provider_model_catalog: { provider: "codex", models: [], default_effort: null, refresh_error: null } },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "synthetic-state" },
  });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const chat = page.getByTestId("agent-chat-scroll-region");
  const link = chat.getByRole("link", { name: "Open the spring report" });
  await expect(link).toBeVisible({ timeout: 20_000 });
  const directory = process.env.WARDIAN_HTML_SCREENSHOTS;
  if (directory) {
    fs.mkdirSync(directory, { recursive: true });
    await chat.getByTestId("agent-chat-transcript").screenshot({ path: path.join(directory, "chat-link-2049.png") });
  }
  await link.click();
  await expect.poll(() => ipc.calls("open_in_external_editor")).toHaveLength(1);
  await chat.getByRole("link", { name: "view the summary" }).click();
  await expect.poll(() => ipc.calls("open_in_external_editor")).toHaveLength(2);
  const expected = [prototype.replaceAll("\\", "/"), "/workspace/sample/Summary page.htm"];
  const editor = { external_editor: "system", external_editor_custom_executable: null };
  const calls = (await ipc.calls()).filter(({ command }) =>
    ["terminal_link_target_exists", "open_in_external_editor", "open_file_resource"].includes(command));
  expect(calls).toEqual(expected.flatMap((path) => [
    { command: "terminal_link_target_exists", args: { path } },
    { command: "open_in_external_editor", args: { path, editor } },
  ]));

  // A separate, unprivileged browser context substitutes for the OS handler.
  const rendered = await browser.newPage({ viewport: { width: 580, height: 260 } });
  await rendered.goto(pathToFileURL(String(calls[1].args?.path)).href);
  await expect(rendered.getByRole("heading", { name: "Spring report" })).toHaveCSS("color", "rgb(21, 68, 62)");
  if (directory) await rendered.screenshot({ path: path.join(directory, "rendered-page-2049.png") });
  await rendered.close();

  await chat.getByRole("button", { name: /index\.html/ }).click();
  await expect.poll(() => ipc.calls("read_file_resource_text")).not.toHaveLength(0);
  expect(await ipc.calls("open_in_external_editor")).toHaveLength(2);
});

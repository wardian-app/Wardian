import fs from "node:fs";
import path from "node:path";
import { expect, test, type Locator } from "@playwright/test";
import type { AgentChatEvent, AgentChatPage } from "../../src/types";

// Sanitized Claude event shapes from the reported conversation. Browser routes
// exercise the shared reader; copied-log acquisition is verified in Rust.
const agent = {
  session_id: "render-fixture", session_name: "Rendering Fixture", agent_class: "Coder",
  provider: "claude", workspace: "<agent-workspace>", status: "Idle", latest_text: null,
};
const prompt = "Check the sections against last year.";
const event = (id: string, values: Partial<AgentChatEvent>): AgentChatEvent => ({
  id, session_id: agent.session_id, provider: "claude", kind: "message", role: "assistant",
  text: null, title: null, status: null, turn_id: null, source: "stream_json", command: null,
  exit_code: null, path: null, language: null, created_at: null, sequence: null, metadata: {}, ...values,
});
const retainedResult = Array.from({ length: 50 }, (_, index) => `availableTabs result line ${index + 1}`).join("\n");
const savedResult = Array.from({ length: 35 }, (_, index) => `Saved result line ${index + 1}`).join("\n");

async function outputPosition(viewport: Locator) {
  return viewport.evaluate(async (element) => {
    await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    return {
      top: element.scrollTop, height: element.scrollHeight,
      remaining: element.scrollHeight - element.clientHeight - element.scrollTop,
      transcriptTop: element.closest(".chat-transcript-scroll")!.scrollTop,
    };
  });
}

async function expectOutputTail(viewport: Locator, lastLine: string) {
  const body = viewport.locator("pre").filter({ hasText: lastLine });
  const tail = await body.evaluate((element) => {
    const bounds = element.closest(".chat-work-output")!.getBoundingClientRect();
    return {
      bottom: element.getBoundingClientRect().bottom, viewportTop: bounds.top, viewportBottom: bounds.bottom,
      clippedInsideBody: element.scrollHeight - element.clientHeight - element.scrollTop,
    };
  });
  expect(tail.clippedInsideBody).toBeLessThanOrEqual(1);
  expect(tail.bottom).toBeGreaterThan(tail.viewportTop);
  expect(tail.bottom).toBeLessThanOrEqual(tail.viewportBottom + 1);
}

const work = Array.from({ length: 4 }, (_, index) => [
  event(`call-${index}`, { kind: "tool_call", role: "tool", title: "mcp__browser__get_tabs",
    turn_id: `tool-${index}`, sequence: 3 + index * 2,
    metadata: { tool_name: "mcp__browser__get_tabs", tool_input: { description: "Inspecting browser tabs" },
      chat_detail_ref: `call-${index}:0`, chat_body_binding: `call-body-${index}` } }),
  event(`result-${index}`, { kind: "tool_result", role: "tool", status: "succeeded",
    turn_id: `tool-${index}`, text: index === 0 ? retainedResult : '{"availableTabs":[{"tabId":"example","title":"Reference table"}]}',
    sequence: 4 + index * 2, metadata: { raw_type: "tool_result", chat_detail_ref: `result-${index}:0`,
      chat_body_binding: `result-body-${index}` } }),
]).flat();

for (const viewport of [{ name: "desktop", width: 1280, height: 900 }, { name: "mobile", width: 390, height: 844 }]) {
  test(`${viewport.name} Chat owns work details and renders each projected prompt once`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.addInitScript(() => localStorage.setItem("wardian.remote.agentDefaultViewMode", "chat"));
    let sends = 0;
    let deliverResult!: () => void;
    const pendingResult = new Promise<void>((resolve) => { deliverResult = resolve; });
    const details: string[] = [];
    const dto = (): AgentChatPage => ({
      session_id: agent.session_id, conversation_id: "conversation", generation: "generation", source_epoch: null,
      revision: `revision-${sends}`, unchanged: false, reset: false, progress: "ready", aliases: [], removed_ids: [],
      next_before: null, detail: null, bytes_read: 0, records_decoded: 0,
      events: [event("earlier-answer", { text: Array.from({ length: 40 }, (_, i) => `Earlier finding ${i + 1}.`).join("\n\n"), sequence: 0 }),
        event("old-prompt", { role: "user", text: prompt, sequence: 1 }),
        event("before-work", { text: "I will compare the reference table.", sequence: 2 }), ...work,
        event("after-work", { text: "The comparison is complete.", sequence: 11 }),
        ...Array.from({ length: sends }, (_, index) => event(`sent-prompt-${index}`, {
          role: "user", text: prompt, sequence: 12 + index,
        })),
      ],
    });
    await page.route("**/remote/api/**", async (route) => {
      const url = new URL(route.request().url());
      if (url.pathname.endsWith("/chat")) {
        const reference = url.searchParams.get("detail");
        if (reference) {
          details.push(reference);
          if (reference === "result-0:0") await pendingResult;
          await route.fulfill({ json: { ...dto(), events: [], detail: {
            event_id: reference.split(":")[0], text: reference === "result-0:0" ? savedResult : `Full browser tool evidence for ${reference}`, complete: true, next: null,
          } } });
        } else await route.fulfill({ json: dto() });
        return;
      }
      if (url.pathname.endsWith("/agents/action")) {
        expect(route.request().postDataJSON()).toMatchObject({ action: "send_prompt", target: agent.session_id, prompt });
        sends += 1;
        await route.fulfill({ json: { ok: true } }); // Accepted delivery without a generated-row receipt.
        return;
      }
      const responses: Record<string, unknown> = {
        "/remote/api/session": { csrf_nonce: "fixture-csrf", expires_at: "2099-01-01T00:00:00Z", absolute_expires_at: "2099-01-01T00:00:00Z" },
        "/remote/api/agents": { agents: [agent] }, "/remote/api/watchlists": { watchlists: [], teams: [], prefs: null },
        "/remote/api/queue": { items: [] }, "/remote/api/automations": { automations: [] },
        "/remote/api/ws-ticket": { ticket: "fixture-ticket", expires_at: "2099-01-01T00:00:00Z" },
      };
      await route.fulfill({ json: responses[url.pathname] ?? {} });
    });
    await page.routeWebSocket("**/remote/api/status-stream", (socket) => {
      socket.onMessage(() => socket.send(JSON.stringify({ type: "agent_status", agents: [agent] })));
    });
    await page.goto("/remote", { waitUntil: "domcontentloaded" });
    await page.getByRole("button", { name: "Open Rendering Fixture details" }).click();
    await expect(page.getByText(prompt, { exact: true })).toHaveCount(1);
    // A turn's work starts collapsed into one summary; its step rows render when opened.
    const group = page.getByTestId("chat-turn-work-summary");
    const header = group.getByRole("button", { name: "Worked", exact: true });
    const screenshotDir = process.env.WARDIAN_CHAT_RENDER_SCREENSHOT_DIR;
    const capture = async (state: string) => {
      if (!screenshotDir) return;
      fs.mkdirSync(screenshotDir, { recursive: true });
      await page.screenshot({ path: path.join(screenshotDir, `${viewport.name}-${state}.png`), animations: "disabled" });
    };
    await capture("collapsed");
    await expect(page.getByRole("button", { name: "Show full details" })).toHaveCount(0);
    await expect(group).not.toContainText("availableTabs");
    expect(details).toEqual([]);
    await header.click();
    await expect(group.getByTestId("chat-work-group")).toHaveCount(0);
    const row = group.locator('[data-step-key="call-0"]');
    const output = row.getByRole("button", { name: /^Output for / });
    await expect(output).toHaveAttribute("aria-expanded", "false");
    expect(details).toEqual([]);
    await output.click();
    await expect(row.getByText("Full browser tool evidence for call-0:0")).toBeVisible();
    const outputViewport = row.locator(".chat-work-output");
    const jump = row.getByRole("button", { name: "Jump to latest output" });
    const retained = await outputPosition(outputViewport);
    try {
      expect(retained.top).toBeGreaterThan(32);
      expect(retained.remaining).toBeLessThanOrEqual(1);
      await expectOutputTail(outputViewport, "availableTabs result line 50");
      await outputViewport.evaluate((element) => { element.scrollTop = 16; });
      await expect(jump).toBeVisible();
    } finally {
      deliverResult();
    }
    await expect(outputViewport.getByText(savedResult)).toBeVisible();
    const grown = await outputPosition(outputViewport);
    expect(grown.height).toBeGreaterThan(retained.height);
    expect(grown.top).toBe(16);
    expect(retained.transcriptTop).toBeGreaterThan(0);
    expect(grown.transcriptTop).toBe(retained.transcriptTop);
    await jump.click();
    await expect.poll(async () => (await outputPosition(outputViewport)).remaining).toBeLessThanOrEqual(1);
    await expectOutputTail(outputViewport, "Saved result line 35");
    await expect(jump).toHaveCount(0);
    await capture("details");
    expect(details.slice().sort()).toEqual(["call-0:0", "result-0:0"]);
    await output.click();
    await expect(row.getByText("Full browser tool evidence for call-0:0")).toBeHidden();
    await output.click();
    await expect(row.getByText("Full browser tool evidence for call-0:0")).toBeVisible();
    await expect(row.getByText(savedResult)).toBeVisible();
    expect(details.slice().sort()).toEqual(["call-0:0", "result-0:0"]);
    await output.click();
    const before = await page.getByText("I will compare the reference table.", { exact: true }).boundingBox();
    const after = await page.getByText("The comparison is complete.", { exact: true }).boundingBox();
    expect(before?.x).toBe(after?.x);
    await page.getByRole("textbox").fill(prompt);
    await page.getByRole("button", { name: "Send prompt", exact: true }).click();
    await expect.poll(() => sends).toBe(1);
    await expect(page.getByText(prompt, { exact: true })).toHaveCount(2);
    await capture("sent-once");
  });
}

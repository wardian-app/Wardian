import path from "node:path";
import { expect, test } from "@playwright/test";

test("Remote Chat restores separate drafts when switching agents in the same tab", async ({ page }) => {
  const agents = ["Alpha", "Beta"].map((name) => ({
    session_id: name.toLowerCase(), session_name: name, agent_class: "Coder",
    provider: "codex", workspace: "<agent-workspace>", status: "Idle", latest_text: null,
    draft_presence: true,
  }));
  const submitted: string[] = [];
  const releasedDrafts: string[] = [];
  const lastDraft = new Map<string, string>();
  let publishAgents = () => {};
  let alphaConversation = "alpha-conversation";
  let betaConversation = "beta-conversation";
  let csrfNonce = "fixture-csrf";
  let denyBeta = false;
  let clearStarted = false;
  let acknowledgeClear!: () => void;
  const clearResponse = new Promise<void>((resolve) => { acknowledgeClear = resolve; });
  let finish!: (status: number) => void;
  let held = new Promise<number>((resolve) => { finish = resolve; });
  await page.addInitScript(() => localStorage.setItem("wardian.remote.agentDefaultViewMode", "chat"));
  await page.setViewportSize({ width: 430, height: 860 });
  await page.route("**/remote/api/**", async (route) => {
    const endpoint = new URL(route.request().url()).pathname;
    const draft = endpoint.match(/^\/remote\/api\/agents\/(alpha|beta)\/draft-presence$/);
    if (draft) {
      const body = route.request().postDataJSON();
      if (body.release_generation == null) lastDraft.set(draft[1], body.presentation_id);
      else releasedDrafts.push(body.presentation_id);
      await route.fulfill({ json: { runtime_generation: 7 } });
      return;
    }
    const chat = endpoint.match(/^\/remote\/api\/agents\/(alpha|beta)\/chat$/);
    if (chat) {
      const session_id = chat[1];
      if (session_id === "beta" && denyBeta) {
        await route.fulfill({ status: 403, json: { code: "forbidden" } });
        return;
      }
      await route.fulfill({ json: {
        session_id, conversation_id: session_id === "alpha" ? alphaConversation : betaConversation, source_epoch: null,
        generation: `${session_id}-source`, revision: `${session_id}-revision`,
        events: [], progress: "ready", unchanged: false, reset: false,
        aliases: [], removed_ids: [], detail: null, next_before: null,
        bytes_read: 0, records_decoded: 0,
      } });
      return;
    }
    if (endpoint === "/remote/api/agents/action" && route.request().postDataJSON()?.action === "send_prompt") {
      submitted.push(route.request().postDataJSON().target);
      const status = await held;
      await route.fulfill({ status, json: { ok: status === 200 } });
      return;
    }
    if (endpoint === "/remote/api/agents/action") {
      const { action, target } = route.request().postDataJSON();
      if (action === "pause" || action === "resume") {
        expect(target).toBe("alpha");
        agents[0].status = action === "pause" ? "Paused" : "Idle";
        await route.fulfill({ json: { ok: true } });
        publishAgents();
        return;
      }
    }
    if (endpoint === "/remote/api/agents/action" && route.request().postDataJSON()?.action === "clear") {
      expect(route.request().postDataJSON().target).toBe("beta");
      betaConversation = "beta-successor-conversation";
      clearStarted = true;
      await clearResponse;
      await route.fulfill({ json: { ok: true } });
      return;
    }
    const responses: Record<string, unknown> = {
      "/remote/api/session": { csrf_nonce: csrfNonce, expires_at: "2099-01-01T00:00:00Z", absolute_expires_at: "2099-01-01T00:00:00Z" },
      "/remote/api/agents": { agents },
      "/remote/api/watchlists": { watchlists: [], teams: [], prefs: null },
      "/remote/api/queue": { items: [] },
      "/remote/api/automations": { automations: [] },
      "/remote/api/ws-ticket": { ticket: "fixture-ticket", expires_at: "2099-01-01T00:00:00Z" },
    };
    await route.fulfill({ json: responses[endpoint] ?? {} });
  });
  await page.routeWebSocket("**/remote/api/status-stream", (socket) => {
    publishAgents = () => socket.send(JSON.stringify({ type: "agent_status", agents }));
    socket.onMessage(publishAgents);
  });
  await page.goto("/remote", { waitUntil: "domcontentloaded" });

  const open = async (name: string) => {
    await page.getByRole("button", { name: `Open ${name} details` }).click();
    await expect(page.getByRole("region", { name: `${name} chat` })).toHaveAttribute("data-chat-page-scope", /conversation/);
    return page.getByRole("textbox", { name: `Prompt ${name}` });
  };
  const back = () => page.getByRole("button", { name: "Back to remote agents" }).click();
  const alphaDraft = "Check the cache before deploying the sample.";
  const betaDraft = "Summarize the validation results.";
  const originalAlpha = await open("Alpha");
  await originalAlpha.fill(alphaDraft);
  const alphaClaim = lastDraft.get("alpha");
  expect(alphaClaim).toBeTruthy();
  await page.getByRole("button", { name: "Pause", exact: true }).click();
  await expect(page.getByRole("button", { name: "Resume", exact: true })).toBeVisible();
  await expect(originalAlpha).toBeDisabled();
  await expect(originalAlpha).toHaveValue(alphaDraft);
  const pausedScreenshot = process.env.WARDIAN_DURABLE_PAUSE_SCREENSHOT;
  if (pausedScreenshot) await page.screenshot({ path: pausedScreenshot, animations: "disabled" });
  await back();
  const beta = await open("Beta");
  await expect(beta).toHaveValue("");
  await beta.fill(betaDraft);
  await back();
  await expect(await open("Alpha")).toHaveValue(alphaDraft);
  await expect(originalAlpha).toBeDisabled();
  expect(lastDraft.get("alpha")).toBe(alphaClaim);
  expect(releasedDrafts).not.toContain(alphaClaim);
  await page.getByRole("button", { name: "Resume", exact: true }).click();
  await expect(originalAlpha).toBeEnabled();
  await expect(originalAlpha).toHaveValue(alphaDraft);
  const screenshots = process.env.WARDIAN_REMOTE_DRAFT_SCREENSHOT_DIR;
  if (screenshots) await page.screenshot({ path: path.join(screenshots, "restored-draft.png"), animations: "disabled" });
  await back();
  await expect(await open("Beta")).toHaveValue(betaDraft);
  expect(submitted).toEqual([]);

  await back();
  const alpha = await open("Alpha");
  await page.getByRole("button", { name: "Send prompt" }).click();
  await expect.poll(() => submitted).toEqual(["alpha"]);
  await alpha.fill("Keep this next draft after the delayed response.");
  await back();
  await expect(await open("Beta")).toHaveValue(betaDraft);
  const settled = page.waitForResponse((response) => response.url().endsWith("/remote/api/agents/action"));
  finish(200);
  await settled;
  await expect(beta).toHaveValue(betaDraft);
  await back();
  await expect(await open("Alpha")).toHaveValue("Keep this next draft after the delayed response.");
  expect(submitted).toEqual(["alpha"]);

  await back();
  alphaConversation = "alpha-replacement-conversation";
  await expect(await open("Alpha")).toHaveValue("");
  await back();
  await expect(await open("Beta")).toHaveValue(betaDraft);

  held = new Promise<number>((resolve) => { finish = resolve; });
  await page.getByRole("button", { name: "Send prompt" }).click();
  await expect.poll(() => submitted).toEqual(["alpha", "beta"]);
  csrfNonce = "fixture-new-session";
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(beta).toHaveValue("");
  await beta.fill("Draft for the new authorized session.");
  const oldResponse = page.waitForResponse((response) => response.url().endsWith("/remote/api/agents/action"));
  finish(401);
  await oldResponse;
  await expect(beta).toHaveValue("Draft for the new authorized session.");

  denyBeta = true;
  await page.getByRole("button", { name: "Refresh chat", exact: true }).click();
  await expect(beta).toBeDisabled();
  await expect(beta).toHaveValue("");
  expect(submitted).toEqual(["alpha", "beta"]);
  denyBeta = false;
  await page.getByRole("button", { name: "Retry Chat", exact: true }).click();
  await expect(beta).toBeEnabled();

  await beta.fill("Before New Session");
  page.once("dialog", (dialog) => dialog.accept());
  await page.getByRole("button", { name: "New Session" }).click();
  await expect.poll(() => clearStarted).toBe(true);
  await page.getByRole("button", { name: "Refresh chat", exact: true }).click();
  await expect(page.getByRole("region", { name: "Beta chat" })).toHaveAttribute("data-chat-page-scope", /beta-successor-conversation/);
  await expect(beta).toHaveValue("");
  await beta.fill("Keep the replacement draft when New Session returns.");
  await expect(page.getByRole("button", { name: "Send prompt" })).toBeDisabled();
  acknowledgeClear();
  await expect(page.getByRole("button", { name: "Send prompt" })).toBeEnabled();
  await expect(beta).toHaveValue("Keep the replacement draft when New Session returns.");
  expect(submitted).toEqual(["alpha", "beta"]);
});

test("a first-open Terminal clear verifies a draft entered in Chat before acknowledgement", async ({ page }) => {
  const agent = { session_id: "delta", session_name: "Delta", agent_class: "Coder",
    provider: "codex", workspace: "<agent-workspace>", status: "Idle", latest_text: null };
  let acknowledge!: () => void;
  const clearResponse = new Promise<void>((resolve) => { acknowledge = resolve; });
  let finishVerification!: () => void;
  const verified = new Promise<void>((resolve) => { finishVerification = resolve; });
  let clearStarted = false;
  let released = false;
  let verificationReads = 0;
  let chatReads = 0;
  await page.addInitScript(() => localStorage.setItem("wardian.remote.agentDefaultViewMode", "terminal"));
  await page.route("**/remote/api/**", async (route) => {
    const endpoint = new URL(route.request().url()).pathname;
    if (endpoint === "/remote/api/agents/action") {
      expect(route.request().postDataJSON()).toMatchObject({ action: "clear", target: "delta" });
      clearStarted = true;
      await clearResponse;
      await route.fulfill({ json: { ok: true } });
      return;
    }
    if (endpoint === "/remote/api/agents/delta/chat") {
      chatReads++;
      if (released) {
        verificationReads++;
        await verified;
      }
      await route.fulfill({ json: {
        session_id: "delta", conversation_id: "delta-replacement", source_epoch: null,
        generation: "delta-source", revision: "delta-revision", events: [], progress: "ready",
        unchanged: false, reset: false, aliases: [], removed_ids: [], detail: null,
        next_before: null, bytes_read: 0, records_decoded: 0,
      } });
      return;
    }
    const responses: Record<string, unknown> = {
      "/remote/api/session": { csrf_nonce: "fixture-csrf", expires_at: "2099-01-01T00:00:00Z", absolute_expires_at: "2099-01-01T00:00:00Z" },
      "/remote/api/agents": { agents: [agent] },
      "/remote/api/watchlists": { watchlists: [], teams: [], prefs: null },
      "/remote/api/queue": { items: [] },
      "/remote/api/automations": { automations: [] },
      "/remote/api/ws-ticket": { ticket: "fixture-ticket", expires_at: "2099-01-01T00:00:00Z" },
    };
    await route.fulfill({ json: responses[endpoint] ?? {} });
  });
  await page.routeWebSocket("**/remote/api/**", (socket) => {
    socket.onMessage(() => socket.send(JSON.stringify({ type: "agent_status", agents: [agent] })));
  });
  await page.goto("/remote", { waitUntil: "domcontentloaded" });
  await page.getByRole("button", { name: "Open Delta details" }).click();
  await expect(page.getByRole("button", { name: "Terminal", exact: true })).toHaveAttribute("aria-pressed", "true");
  expect(chatReads).toBe(0);
  page.once("dialog", (dialog) => dialog.accept());
  await page.getByRole("button", { name: "New Session" }).click();
  await expect.poll(() => clearStarted).toBe(true);
  await page.getByRole("button", { name: "Chat", exact: true }).click();
  await expect(page.getByRole("region", { name: "Delta chat" })).toHaveAttribute("data-chat-page-scope", /delta-replacement/);
  const draft = page.getByRole("textbox", { name: "Prompt Delta" });
  await draft.fill("Draft for the conversation first opened after New Session.");
  const send = page.getByRole("button", { name: "Send prompt" });
  await expect(send).toBeDisabled();

  released = true;
  acknowledge();
  await expect.poll(() => verificationReads).toBeGreaterThan(0);
  await expect(send).toBeDisabled();
  await expect(draft).toHaveValue("Draft for the conversation first opened after New Session.");
  finishVerification();
  await expect(send).toBeEnabled();
  await expect(draft).toHaveValue("Draft for the conversation first opened after New Session.");
});

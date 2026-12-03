import { expect, test } from "@playwright/test";
import type { AgentChatEvent, AgentChatPage } from "../../src/types";
import { installWorkbenchIpcMock, makeWorkbenchDocument, makeWorkbenchSurface } from "../fixtures/workbenchIpcMock";

// Synthetic fixture: actual desktop components, not native/provider acquisition.
const event = (id: string, sequence: number, fields: Partial<AgentChatEvent>): AgentChatEvent => ({ id, session_id: "turn-agent", provider: "claude",
  kind: "message", role: "assistant", text: null, title: null, status: null, turn_id: null, source: "provider_log", command: null, exit_code: null,
  path: null, language: null, created_at: null, sequence, metadata: {}, ...fields });
const page: AgentChatPage = { session_id: "turn-agent", conversation_id: "conversation", generation: "generation", source_epoch: null,
  revision: "revision", unchanged: false, reset: false, progress: "ready", aliases: [], removed_ids: [], next_before: null, detail: null,
  bytes_read: 0, records_decoded: 0, events: [
    event("prompt", 1, { role: "user", text: "Check the settings page" }),
    event("narration", 2, { text: "I'll run the settings tests." }),
    event("run", 3, { kind: "tool_call", role: null, title: "Bash", command: "npm run test -- settings", status: "succeeded", exit_code: 0, text: "42 passed", language: "shell" }),
    event("answer", 4, { text: "The settings tests pass." }),
  ] };

test("opens the action menu on narration inside expanded turn work", async ({ page: browser }) => {
  await browser.setViewportSize({ width: 1280, height: 900 });
  await browser.addInitScript(() => localStorage.setItem("wardian-settings", JSON.stringify({ state: { gridCardDisplayMode: "chat" }, version: 2 })));
  const document = makeWorkbenchDocument({ surfaces: [makeWorkbenchSurface("overview", "agents-overview")],
    shell: { left_sidebar_collapsed: true, right_sidebar_collapsed: true } });
  await installWorkbenchIpcMock(browser, { agents: [{ session_id: "turn-agent", session_name: "Turn Fixture", agent_class: "Coder",
    provider: "claude", folder: "/workspace/sample", is_off: false }], responses: { load_agent_chat_page: page },
    load_result: { source: "primary", document, notice: null, durable_revision: document.revision, durable_token: "turn-fixture" } });
  await browser.goto("/", { waitUntil: "domcontentloaded" });
  const summary = browser.getByTestId("chat-turn-work-summary");
  await summary.getByRole("button", { name: "Worked", exact: true }).click();
  const narration = summary.locator("[data-chat-action-anchor]").filter({ hasText: "I'll run the settings tests." });
  await narration.hover();
  await expect(browser.getByRole("menu")).toHaveCount(0);
  await narration.press("Shift+F10");
  await expect(browser.getByRole("menuitem", { name: "Copy message" })).toBeFocused();
  await browser.keyboard.press("Escape");
  await expect(narration).toBeFocused();
});

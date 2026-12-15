# Grid

Grid is a display mode inside the [Agents](./agents-overview.md) Workbench surface. It is no longer a global page or a title-bar destination.

This compatibility guide preserves the familiar Grid automations and points older instructions to their current location.

![Agents in Grid mode showing active agent cards](../assets/screenshots/grid/app-shell.png)

## Open Grid Mode

1. Press `Ctrl+P` / `Cmd+P`, or select a pane's **+** button.
2. Open **Agents**.
3. Select **Grid** in the surface header.

Use **Auto** when Wardian should switch between a multi-card grid and a focused single card based on available space. Use **Single** when one focused agent should fill the surface.

## What Grid Mode Keeps

- Live terminal cards side by side.
- Normalized Chat cards with per-agent prompt drafts.
- Drag-to-reorder card headers.
- Manual row and column resizing.
- Per-card **Terminal** / **Chat** switches.
- **Maximize** to focus one agent in Single mode.
- **Reset Grid Layout** in the background context menu.

The default card display comes from **Settings > Agents > Agent card display**. Per-agent overrides remain temporary to the Agents surface.

## What Changed

- To open another app area, open a Workbench surface instead of switching a global view.
- The right roster separates targeting from navigation. Selecting an agent targets auxiliary tools; **Open** or **Open to Side** opens its session.
- Closing the Agents tab closes only the presentation. It does not stop any agent.
- Workbench **Zoom pane** expands one pane. Card **Maximize** changes Agents to Single mode. Neither action maximizes the native application window.

## Terminal and Chat Behavior

Terminal mode uses the provider's real PTY, including raw keys, approvals, TUIs, scrollback, and clickable supported links. In the normal screen, the wheel scrolls terminal history; in an alternate-screen TUI with mouse tracking, the TUI receives wheel input. Click inside a terminal to explicitly activate that presentation before typing. A mirrored presentation stays read-only until activated.

Chat mode shows normalized user, assistant, status, tool, approval, and terminal-output events. In desktop Chat and Remote, press and hold a message bubble or right-click it to open its copy actions. On the keyboard, focus the bubble and press the Menu key or Shift+F10. Use the arrow keys to move between actions and Escape to close the menu and return to the bubble. Remote loads clipped assistant answers as they come into view. Choose Copy preview while a message is clipped or Copy message once it finishes loading. For prompts and work narration, select Load full message first to copy the entire text. Command-only tool calls with provider lifecycle labels use a compact one-line command summary by default, including labels such as `exec_command_begin`, `exec starting`, `exec running`, and `exec`; command-less lifecycle keepalives are hidden, while named tool titles remain available when they add useful context. Provider boilerplate such as `output` and `Script completed` is merged into its command or hidden when unpaired, even when success metadata is absent, without discarding meaningful output. Expand the surrounding work log or activity details when you need output, diffs, or structured evidence. Use `Enter` to send and `Shift+Enter` for a newline. The composer accepts file-picker selections, native file drops, and filesystem-backed file pastes. Changing its model persists the selection. For a live Codex agent, Wardian applies both model and effort through the interactive `/model` pickers step by step. Other providers and off agents use the saved choice after their next start or restart. Model and effort controls remain unavailable until the operation finishes, so each change is applied in order. Terminal keystrokes received during the Codex picker wait until that transaction finishes instead of changing a picker choice. Switch back to Terminal when you need provider-specific keys or a raw approval screen.

In Desktop Chat, click a local `.html` or `.htm` link to open the original page
in your system’s default application for HTML, usually a browser. This also
works for generated pages outside the workspace. To review or edit the source,
use **Files** or the changed-file list in Chat. Remote Chat keeps local file
links inactive.

While an agent works, use **Queue message** or press Enter to hold one follow-up in the open Chat. The queue captures the text and attachments at that moment. You can type the next draft while you wait. **Ctrl+A** or **Cmd+A** selects the text in the editor.

Keep Chat open until the agent goes idle. Wardian then submits the follow-up once through normal provider checks. **Cancel queue** drops the pending send. Closing Chat or changing conversations also drops it. An empty composer offers **Interrupt agent**, which cancels a waiting follow-up. If delivery fails, check the error and your draft before sending again.

Messages that Wardian delivers to an agent from another agent appear as **Message from** or **Reply from** that agent, showing only the message body, rather than as your own prompt. Claude Code background-task notices and continued-session summaries appear as one muted line that expands to the full notice.

Each turn shows your message, one collapsed work line, and the agent's
answer. Long messages load inline. Open **Worked** to read the steps and
muted narration in order. The work line shows the elapsed time when known
and a small cross with the number of failed steps. While a turn is running,
**Working** shows its current action. Select a step with a chevron to inspect
its input or output. The work list and long output scroll independently.

Accepted prompts appear once their conversation row is available. When delivery
does not provide a saved-row receipt, Chat waits for the history refresh instead
of adding a separate local copy. Repeating the same prompt still creates a new
message for each submission.

Open Desktop and Remote Chat views refresh when Wardian saves new conversation
rows, even if the agent stays idle. Several updates can appear together. If a
notification is missed, the next scheduled history check picks up the change.
Provider discovery and capture can still take time.

Wardian preserves terminal state across tab changes, pane moves, Agents layout changes, and remote handoff. Reclaimed renderers restore and fit automatically when their presentation becomes visible.

Restoring a live terminal keeps the broker's retained scrollback above the current
screen, including short histories that fit within one viewport. This history is
bounded runtime state; restarting the provider does not restore a terminated
terminal's screen.

Desktop and Remote Chat follow new replies as text, formatting and saved
message bodies load. Scroll up to read at your own pace. Scroll to the bottom
to resume following, or use **Jump to latest** while browsing older pages.
Chat follows the system’s reduced motion setting.

If tool activity pushes a completed answer beyond the recent page, Desktop Chat
shows the latest verified answer from the agent’s current archive above **Load
older transcript**. Use that button to browse the intervening work in order.
**Jump to latest** returns to the recent view. This leaves the archive unchanged.

Codex can record the same final answer twice. When **Load older transcript**
joins the two records across a page boundary, Desktop and Remote show the
answer once with its original turn if the source and full text match.
Identical answers in different turns remain separate.

Chat keeps loaded messages visible if a history read fails. Use **Retry** to
repeat the failed read; retrying older history keeps your current scroll position.
If the first read takes longer, the waiting message stays visible until it settles.

## Related Links

- [Agents](./agents-overview.md)
- [Workbench](./workbench.md)
- [Watchlists](./watchlists.md)
- [Command Panel](./command-panel.md)

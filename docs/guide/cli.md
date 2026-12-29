# Wardian CLI

Wardian includes a standalone `wardian` command for agents and automation to inspect, coordinate, and control known agent sessions. Wardian remains GUI/app-first for humans; the CLI is the textual control surface agents use when they need to discover themselves, coordinate peers, or ask the running app to perform live actions for the same `WARDIAN_HOME`.

Use it when an agent, script, or terminal automation needs repeatable access to Wardian state without clicking through the desktop UI.

The CLI is also Wardian's composability layer. It lets agents, scripts, and
future tools operate against the same app-owned state as the desktop UI without
screen scraping or duplicating private state. Prefer CLI/backend commands when
building repeatable automation around Wardian.

MCP-capable managed agents can use `wardian mcp serve` for structured
information delivery, follow-up tasks, receiving, and correlated replies.
These tools use the same running app and canonical interaction store. See
[Agent Messaging Tools](../developer/agent-messaging-tools.md) for the tool
contract, Codex configuration, and current limitations.

## When to Use It

- Let a managed agent identify itself with `wardian agent`.
- Send prompts or structured asks from one agent to another.
- Send an important user-facing update or an exceptional approval request to Inbox.
- Wait for an agent to reach a status or emit a marker.
- Start, stop, or inspect automations from automation.
- Read persisted teams, watchlists, and agent state when the app is not running.

## Basic Automation

1. Launch Wardian once so the CLI is installed into the Wardian bin directory.
2. Restart your terminal if `wardian` is not on `PATH`.
3. Set the same `WARDIAN_HOME` in both the app and terminal when using an isolated test home.
4. Run `wardian agent list` to confirm the CLI sees your neighbors, or `wardian agent list --scope all` to see all agents.
5. Use live-control commands only while the desktop app is running for that same home.

## Paired Client Offers

Create an origin-bound pairing offer for an independently hosted HUD:

```bash
wardian remote client-pairing-offer --client-origin 'https://hud.example:9443'
```

The same command works in PowerShell. `--client-origin` is required and is the
exact client origin (scheme, host, and optional port), not a page URL or wildcard.
The running app for the same `WARDIAN_HOME` must have remote access enabled and
the origin in its `client_origin_allowlist`. The app validates the origin and
allowlist, applies offer expiry and rate limits, and owns the pairing state.
This command does not modify configuration or approve a device.

Stdout is the app's opaque pairing payload as compact JSON, including the
offer ID, nonce, expiry, gateway identity, client origin, and read grants.
Pass the complete payload to the HUD's pairing flow. Treat it as a short-lived
secret. Backend rejection remains a structured CLI error; an unavailable app
returns `app_not_running` without an offline fallback. See
[Remote Control](./remote-control.md) for gateway setup and pairing.

## Agent Discovery And Efficient Output

Discover one command at a time:

```bash
wardian schema
wardian schema agent spawn
wardian schema browser '<target>' snapshot
wardian automation node-types task --json
```

The same commands work in PowerShell. Quote the literal `<target>` placeholder
when discovering browser syntax; use an actual session such as `browser:1`
when executing an action. `schema` describes arguments, defaults, enumerated
choices, conflicts, usage, and immediate subcommands from the CLI parser. It
does not describe response DTOs or every conditional/runtime requirement.
Schema discovery, node-type discovery, and help require no app or state
migration. Unknown command paths passed to `schema`, or unknown node IDs passed
to `automation node-types`, return a structured error and exit 2. Ordinary CLI
syntax errors, including unknown commands, return `invalid_arguments` and exit 1.

`automation node-types` lists the registry; an optional node ID selects its
complete contract. `--json` still returns the builder-compatible schema, with
unsupported nodes explicitly marked. `automation gen-schema` retains the
formatted generated file used by the Builder.

Generated JSON responses are compact. Parse JSON fields, not indentation.
Existing `--pretty` modes produce human-readable text. Browser output defaults
to text and accepts `--json`; `library read` returns raw content. For agent
identity commands, prefer `--fields name,status,status_source` or `--field status`
when you need less output. These flags apply to show/list/spawn/clone, not every
agent command; incompatible flags and unknown fields fail before control work.

Agent show/list, conversation list/show, and Inbox reads use persisted data
only when the live endpoint is unavailable. Live rejections, malformed
responses, and timeouts remain errors. Conversation and Inbox responses include
`status_source`; agent identity exposes it through `--fields` or `--field`.
An empty persisted response is not evidence of current live state.

On Windows, a busy control pipe is retried only while opening the connection.
The retry uses the command's existing timeout. Once connected, a request is sent
once; a failed exchange is reported without reconnecting or replaying it. The
desktop listener retains its claimed endpoint during a busy replenishment retry
and prepares the next pipe instance before dispatching an accepted connection.

`agent wait --timeout` bounds the whole wait, including IPC and polling;
`--next` charges its initial cursor read to the same budget. A zero timeout
expires without contacting the endpoint. A response received after the
deadline is not reported as a timely match.

Offline commands are not uniformly free of writes. Compatibility readers can
migrate the state database or automation directories; memory can initialize or
recover its store; Library reads can initialize default classes. Library,
memory, team/watchlist, and schedule mutations also work offline. Use isolated
fixtures for read-only-effect testing; use schema/help for static discovery.

## JSON Arguments Across Shells

Automation `--input` and `--assignments` accept an inline JSON object,
`@<path-to-json-file>`, or `-` for piped UTF-8 JSON. Files avoid native shell
quoting differences and support UTF-8 with or without a BOM. For example:

```bash
wardian automation exec ./automation.md --input @./input.json
printf '%s' '{"target":"HEAD"}' | wardian automation exec ./automation.md --input -
```

PowerShell:

```powershell
wardian automation exec .\automation.md --input '@.\input.json'
'{"target":"HEAD"}' | wardian automation exec .\automation.md --input -
```

Use a UTF-8 file for non-ASCII input when the shell's pipe encoding is not
UTF-8. When a command accepts both input and assignments, use files for one or
both; standard input can supply only one document. Invalid documents return
`invalid_json` with a recovery hint before execution or configuration changes.

## Telemetry Read and Recovery Paths

Read telemetry without changing the app-owned source cursors:

```bash
wardian telemetry summary --horizon week --dimension provider
```

The ranked breakdown returns at most `row_limit` (24) rows. `truncated: true`
means additional groups exist; summary totals still cover the entire window.

Telemetry retention is an application-owned operation, not a CLI command.
Wardian's existing ingest coordinator considers the documented 90-day detail
policy after a source pass, no more than once per day, while providers continue
running. Ordinary passes add only an in-memory deadline comparison; backup,
retention, and checkpoint work happens only when that deadline and the age-based
due check both pass. Codex, Claude, and Pi callback facts are coalesced at
five-minute interface grain as they arrive; timestamp-cursor
sources retain event identities for safe overlap rereads. Wardian creates and
verifies a backup under `<wardian-home>/backups/telemetry`, keeps the two newest
automatic backups, recomputes affected hourly rollups, removes expired detail
facts in bounded batches, and checkpoints the WAL. Rate-limit gauges are kept
to one current observation per provider during ingest. Summary remains
read-only; attribution recovery is the explicit mutating exception described
below. The application associates a verified recovery baseline with each
attempt before preparing the destructive phase. Retries before that phase use
one stable pending backup path; retries after it starts reuse the pinned
baseline, resume even if no expired raw row remains, and clean abandoned
temporary files. A pending baseline is promoted into the two-file rotation
only after successful completion.

Cross-agent attribution repair is an explicit operator command. First inspect
the selected database without writing or migrating it:

```bash
wardian telemetry repair --db <wardian-home>/state.db
```

PowerShell:

```powershell
wardian telemetry repair --db '<wardian-home>\state.db'
```

If the dry run reports foreign facts, stop Wardian, older Wardian binaries,
and other writers for that home. Then apply the repair with an explicit backup:

```bash
wardian telemetry repair \
  --db <wardian-home>/state.db \
  --backup <wardian-home>/backups/telemetry/attribution-repair.db \
  --apply
```

PowerShell:

```powershell
wardian telemetry repair `
  --db '<wardian-home>\state.db' `
  --backup '<wardian-home>\backups\telemetry\attribution-repair.db' `
  --apply
```

The command creates the backup with SQLite `VACUUM INTO`, verifies its
integrity, and atomically renames it into place before changing telemetry
schema or facts. An existing backup is verified and reused, never overwritten;
an interrupted temporary file has a `.tmp` suffix and is removed before a
retry. The repair reattributes only facts whose source owner disagrees with
the stored session, removes colliding duplicate activity spans, rebuilds
affected dashboard rollups, and verifies that no foreign or source-less facts
remain. A second invocation is a no-op for already repaired facts.

The operator must keep the app and all older/offline state writers stopped until
the command reports success, then restart Wardian so its ingest coordinator
observes the repaired source ownership.

On startup, a v4-to-v5 schema migration first switches a file-backed database
from WAL to SQLite's rollback journal and then holds exclusive locking mode
across its resumable copy batches. This is why all older app/CLI binaries and
offline writers must be stopped before the first upgraded startup: exclusive
locking mode alone does not fence writers in WAL mode. Once the migration
completes or is interrupted, the connection restores its prior journal and
locking modes, and the next run resumes from its last committed marker. The
database keeps `schema_version=4` as the legacy write-ABI marker and records
`normalized_schema_version=5` separately. This forward-only marker prevents an
older v4 client from entering its destructive reset path; its legacy index
setup fails closed against the compatibility views, so upgrade older clients
before using this database again.

## Inbox Read and Write Paths

Agents can read the same Inbox projection that the desktop and remote surfaces
use:

```bash
wardian inbox list
wardian inbox list --unread --type action_needed,approval_request \
  --source provider_runtime,interaction_store
wardian inbox list --limit 100 --offset 100
```

PowerShell:

```powershell
wardian inbox list
wardian inbox list --unread --type action_needed,approval_request `
  --source provider_runtime,interaction_store
wardian inbox list --limit 100 --offset 100
```

`inbox list` returns schema-versioned JSON, newest first. `--type` accepts
`action_needed`, `agent_update`, `agent_completed`, `workflow_completed`,
`workflow_failed`, and `approval_request`; `--source` accepts values such as
`provider_runtime`, `interaction_store`, and `live_runtime`. Filters are
comma-separated and combine with `--unread`. A live app for the same
`WARDIAN_HOME` supplies the assembled projection; when it is unavailable, the
CLI reads persisted queue items, durable Inbox notifications, and workflow-run
checkpoints for awaiting approvals and terminal outcomes. The command is
read-only: it does not acknowledge, dismiss, or resolve an item. A live Inbox
read has a ten-second response deadline; a timeout remains an error instead of
returning persisted items. `--limit` is bounded to 200 items; `--offset` pages
the bounded read projection. A partial
source sets `truncated: true` and provides `next_offset`. Legacy queue items
older than seven days are excluded, matching desktop Inbox hydration.

Use the write path when an event changes the user's understanding or requires a
decision:

```bash
wardian notify update "The migration passed; one compatibility risk remains" \
  --title "Migration result"
wardian notify approval "Deploy the release" \
  --title "Deploy production" \
  --action "Run the production deployment" \
  --risk "This changes live traffic and may require rollback" \
  --choice "Deploy" \
  --choice "Do not deploy" \
  --wait
```

PowerShell:

```powershell
wardian notify update "The migration passed; one compatibility risk remains" --title "Migration result"
wardian notify approval "Deploy the release" --title "Deploy production" --action "Run the production deployment" --risk "This changes live traffic and may require rollback" --choice "Deploy" --choice "Do not deploy" --wait
```

Prefer `notify update` for a concise material result, limitation, or next-step
change; prefer `notify approval` only for irreversible, external,
security-sensitive, or materially costly actions. Keep routine progress in the
agent transcript. Both writes require a managed agent session and the running
app for the same `WARDIAN_HOME`.

## Installation

The desktop app copies the bundled CLI on startup:

- macOS/Linux command: `$HOME/.wardian/bin/wardian`
- macOS/Linux implementation binary: `$HOME/.wardian/bin/wardian-cli`
- Windows command: `%USERPROFILE%\.wardian\bin\wardian.cmd`
- Windows bash command: `%USERPROFILE%\.wardian\bin\wardian`
- Windows implementation binary: `%USERPROFILE%\.wardian\bin\wardian-cli.exe`

Wardian also attempts to add that `bin` directory to the user PATH. On Windows, Wardian installs both a `.cmd` launcher for PowerShell/cmd and an extensionless launcher for bash-family shells such as Git Bash, MSYS2, or provider shell tools that execute `bash`. Wardian-managed agent processes receive the active Wardian `bin` directory at the front of `PATH`, so shell tools inside managed sessions can resolve `wardian` without depending on the user's global shell startup files. Restart ordinary terminals after first launch if `wardian` is not found.

Set `WARDIAN_HOME` to redirect state, the CLI install location, and the live app control endpoint for tests or isolated runs.

For development, `npm run dev` uses the app debug home by default and ignores an inherited default production home from a managed agent shell. Set the same non-production `WARDIAN_HOME` before starting the dev desktop app and before running CLI commands when you want the CLI to inspect that dev app's live state.

When the desktop app is running for the same `WARDIAN_HOME`, the CLI asks the app for live agent snapshots before falling back to `state.db`. Request `status_source` when you need to know which path answered:

- `live` means the status came from the running desktop app.
- `persisted` means the CLI fell back to durable `state.db` state.

## Agent Identity

Wardian injects `WARDIAN_SESSION_ID` into managed agent processes. Inside an agent terminal, `wardian agent` resolves that session automatically.

Outside a managed agent process, pass a name or UUID:

```bash
wardian agent coder-a1
wardian agent show uuid-1
```

When capture finds an unmarked narrative sequence gap, it stops automatic
attempts for that provider source and preserves the conversation archive.
Default `wardian agent show <agent>` output includes an `archive_capture`
diagnostic with `status: "blocked"`, the conversation ID, missing sequence and
operator guidance. The diagnostic survives restart and also appears through
Chat's existing error surface. Explicit `--field` and `--fields` identity
projections retain their existing output.

Request operator review before resuming the damaged archive. Use the
[vacancy repair procedure](#repair-an-archive-sequence-vacancy) only when the
missing slot qualifies. A retired adoption may require a new `adopt-archive` authorization.
Do not delete archive files, renumber records or repeatedly re-grant an
unrepaired adoption. Capture status is inspectable in
`<wardian-home>/agents/<agent-id>/archive-capture-stop.json`; adoption job status
and its terminal reason remain under the agent's `archive-adoptions/` directory.

### Repair an archive sequence vacancy

Use a rebuilt desktop and CLI that support `archive-vacancy`. Preserve the
archive. Replace the placeholders with the target, saved conversation ID and
missing narrative sequence from the terminal diagnostic.

1. Run the read-only evidence report:

   ```bash
   wardian agent archive-vacancy <agent> --conversation-id <conversation-id> --sequence <N> --dry-run
   ```

   PowerShell:

   ```powershell
   wardian agent archive-vacancy <agent> --conversation-id <conversation-id> --sequence <N> --dry-run
   ```

2. Check `eligible` and every named rule. Stop if any rule fails. The initial
   command accepts only an interior never-written slot with intact physical
   neighbours on both sides and no record, body, artifact or explicit sequence
   reference at that slot. A turn range spanning the slot alone does not reject
   it. The report grants no repair authority and writes no files.

3. Obtain recorded approval for the exact agent, conversation and sequence.
   With the desktop running, submit that approval:

   ```bash
   wardian agent archive-vacancy <agent> \
     --conversation-id <conversation-id> --sequence <N> \
     --authorization-id <authorization-uuid> \
     --approval-reference '<recorded-approval-reference>' \
     --approval-text '<recorded-approval-text>'
   ```

   PowerShell:

   ```powershell
   wardian agent archive-vacancy <agent> `
     --conversation-id <conversation-id> --sequence <N> `
     --authorization-id <authorization-uuid> `
     --approval-reference '<recorded-approval-reference>' `
     --approval-text '<recorded-approval-text>'
   ```

4. Check the response. If `adoption_regrant_required` is true, use the normal
   `adopt-archive` procedure with recorded approval for the provider interval.
   Otherwise the existing adoption can resume through normal capture. After a
   timeout, retry the identical vacancy authorization; do not create another
   approval or edit the ledger to guess whether the write succeeded.

The authorization is inspectable in
`<wardian-home>/agents/<agent-id>/conversations/<conversation-id>/vacancies.jsonl`.
It contributes no displayed content or count. A later record at the slot or a
changed neighbour produces a fail-closed conflict. Preserve the files and run
the dry run for operator review. Never truncate, renumber or repair a malformed
ledger by hand.

#### When adoption stops after a vacancy was recorded

Use the updated CLI and desktop. Preserve the original approval, archive and
job evidence. Repeat step 1 for the same conversation and sequence.

- If `committed_head` fails, stop. The highest physical narrative sequence
  must still reach the head recorded by every approval. A retired mirror
  sequence cannot supply that proof. Older CLI builds reported zero on any
  failed scan. The updated report shows the observed head when the ledger
  check fails on a stable, readable snapshot. Zero can still mean unavailable.
  Preserve the files for operator review against a known intact backup.
  There is no supported command to lower the recorded head or recreate a
  missing physical row. Do not append filler or repeat the import.
- If `neighbour_hashes_match` fails, stop and preserve both neighbours and
  their referenced events, sources and bodies. A rejected proposed rewrite
  can also leave a stop even though the files on disk remain intact.
- If the new dry run is eligible and every rule passes, repeat step 3 with
  the **original vacancy authorization UUID, approval reference and exact
  wording**. For either of these stops the desktop checks the original
  ledger and source again under the archive lock. An exact retry returns
  `created: false`. Verify the stop has cleared before proceeding. If any
  check still fails, preserve the evidence and stop.

A retired import stays retired. When `adoption_regrant_required` is true,
obtain recorded approval for the same fixed provider interval and use a
**new adoption authorization UUID** with `wardian agent adopt-archive`.
Keep the destination, session, locator, native identity and offsets unchanged.
Check the new job for completion. An empty pending queue can also mean retirement.

## Communication Topology & Scope

Wardian maintains a communication topology that shapes which agents you see and interact with by default. Your **neighbors** are determined by the graph topology: manual edges (including team-seeded edges) or your workspace-mates (if you have no manual edges).

**Why it matters:**
- `wardian agent list` shows your neighbors by default — the agents you're connected to — so you work within your context.
- `wardian message list` discovers peers visible to the managed sender.
- Messaging targets are one exact name or UUID; broadcasts and ambiguous names are rejected.

**Scope modes for `wardian agent list`:**
- `--scope auto` (default): neighbors when `WARDIAN_SESSION_ID` is set (inside a Wardian agent terminal), else workspace.
- `--scope neighbors`: self + direct topology neighbors (manual edges, workspace fallback when you have no manual edges).
- `--scope workspace`: all agents in the managed caller's assigned workspace, or the current working directory outside a managed session. A missing managed assignment is an error.
- `--scope all`: all known agents across all workspaces.

**When to use each scope:**
- Default (`auto`): Normal agent work within your context (neighbors inside a session, workspace outside).
- `--scope neighbors`: Explicit neighbors-only listing (same as auto inside a session).
- `--scope workspace`: When you need to see all agents in your workspace regardless of edges.
- `--scope all`: Only for orchestration tasks that genuinely span multiple neighbor sets or workspaces.

When you create a team or add a team member, Wardian automatically wires up edges between all team members in the topology. These connections shape your default visibility and are completely editable through the Graph view; deleted team-seeded pairs are recorded so later seed passes do not recreate them unless you draw the connection again. See the [Graph](./graph.md) view for the visual control surface: create and delete connections, view your neighbors, and inspect the topology source at `<WARDIAN_HOME>/topology.json`.

## Graph

`wardian graph` is the CLI control surface for the communication topology — the same graph the app's Graph view edits. Agents can inspect their neighborhood without the app running; mutating the graph (`link`/`unlink`/`ignore`/`unignore`) requires it, because the running app is topology.json's sole writer (see below).

Observe:

```bash
wardian graph show                 # whole graph: agents, edges, unmapped pairs, ignored pairs
wardian graph neighbors            # my resolved neighbors with reasons (requires a session)
wardian graph neighbors coder-a1   # any agent's neighbors
wardian graph activity             # per-pair last message, open asks, unmapped flag
```

Mutate:

```bash
wardian graph link architect-a1    # inside a session: me <-> architect-a1
wardian graph unlink architect-a1
wardian graph ignore fork-coder    # durably dismiss an unmapped suggestion
wardian graph unignore fork-coder
```

- **Self-serve rule**: inside a Wardian agent terminal (`WARDIAN_SESSION_ID` set), edits must involve the calling agent — `link <other>` connects you to `<other>`; `link <a> <b>` works only if one endpoint is you. Outside a session you are the operator: `link <a> <b>` connects any pair.
- **Unmapped (ghost) pairs**: recent communication between unconnected agents. There is no separate approval verb — `link` formalizes, `ignore` dismisses.
- Mutations are idempotent: re-running reports `"changed": false` and exits 0. Errors use the standard JSON error envelope (unknown agent → exit 2, no session where one is required → exit 3, ambiguous name → exit 5, permission/self-link → exit 1, app not running → exit 6).
- Targets accept agent names or UUIDs; duplicated names require a UUID.
- Add `--pretty` to any subcommand for human-readable output instead of JSON.

Mutations are routed through the running app's control endpoint — the same
single writer the app's own Graph view uses — rather than written to
`topology.json` directly, so the app must be running for `link`/`unlink`/
`ignore`/`unignore` (reads still work without it). An open Graph view refreshes
live because the app updates its own state directly; the filesystem watcher on
`topology.json` remains as a fallback for a hand edit or any other writer. See
the [Graph](./graph.md) guide for the visual surface.

## Commands

```bash
wardian agent
wardian agent <name-or-uuid>
wardian agent show [name-or-uuid]
wardian agent list
wardian agent list --scope all
wardian agent restart <name-or-uuid>
wardian agent new-session <name-or-uuid>
wardian agent release-hold <name-or-uuid> --acquisition-id <exact-acquisition-id> --operator-verified-exit
wardian agent rename <name-or-uuid> <new-name>
wardian agent delete <name-or-uuid> --confirm <current-agent-name>
wardian agent delete <name-or-uuid> --confirm <current-agent-name> --force
wardian agent pause <name-or-uuid>
wardian agent resume <name-or-uuid>
wardian agent models --provider codex --refresh
wardian agent spawn --provider codex --class Reviewer --name reviewer-a1 --workspace <absolute-workspace-path>
wardian agent spawn --provider codex --class Reviewer --name reviewer-a1 --workspace <absolute-workspace-path> --model <model-id> --reasoning-effort <effort>
wardian agent spawn --provider codex --class Reviewer --workspace <absolute-workspace-path> --async
wardian agent spawn --provider codex --class Reviewer --workspace <absolute-workspace-path> --wait-timeout 30s
wardian agent spawn-status <operation-id>
wardian agent spawn-wait <operation-id> --timeout 30s
wardian agent update <name-or-uuid> --class Reviewer
wardian agent update <name-or-uuid> --workspace <absolute-workspace-path>
wardian agent update <name-or-uuid> --description "Owns frontend release follow-up"
wardian agent update <name-or-uuid> --description= # clear the memo
wardian agent update <name-or-uuid> --model <model-id> --reasoning-effort <effort>
wardian agent clone <name-or-uuid> --name coder-a2
wardian agent worktree list
wardian agent worktree enable <name-or-uuid> --name review-fixes
wardian agent worktree join <name-or-uuid> --worktree <absolute-worktree-path-or-id>
wardian agent worktree disable <name-or-uuid>
wardian agent wait reviewer-a1 --until idle --timeout 10m
wardian agent wait reviewer-a1 --until idle --next --timeout 10m
wardian agent watch reviewer-a1 --until output:REVIEW_DONE --include transcript,output,delivery --timeout 10m
wardian agent watch reviewer-a1 --include raw_output --raw
wardian team list
wardian team show <team-name-or-id>
wardian team create <name> --agent <name-or-uuid> [--agent <name-or-uuid>...]
wardian team rename <team-name-or-id> <new-name>
wardian team add <team-name-or-id> <agent-name-or-uuid> [...]
wardian team remove <team-name-or-id> <agent-name-or-uuid> [...]
wardian team split <team-name-or-id> --name <new-team-name> --agent <name-or-uuid> [...]
wardian team delete <team-name-or-id>
wardian watchlist list
wardian watchlist show <watchlist-name-or-id>
wardian watchlist create <name>
wardian watchlist rename <watchlist-name-or-id> <new-name>
wardian watchlist add-team <watchlist-name-or-id> <team-name-or-id>
wardian watchlist remove-team <watchlist-name-or-id> <team-name-or-id>
wardian watchlist add-agent <watchlist-name-or-id> <agent-name-or-uuid>
wardian watchlist remove-agent <watchlist-name-or-id> <agent-name-or-uuid>
wardian watchlist delete <watchlist-name-or-id>
wardian inbox list [--type <type,...>] [--source <source,...>] [--unread] [--limit <n>] [--offset <n>]
wardian automation node-types
wardian automation list
wardian automation validate <path-to-automation.md>
wardian automation exec <path-to-library-automation.md> --provider codex --workspace <absolute-workspace-path>
wardian automation runs
wardian automation run-show <blueprint-id> <run-id>
wardian automation replay <blueprint-id> <run-id>
wardian automation schedule add --blueprint <id> --name <name> \
wardian automation schedule add --blueprint <id> --name <name> \
  --workspace <absolute-workspace-path> --every 60
wardian automation schedule update <schedule-id> \
  --workspace <absolute-workspace-path> --daily 09:30
wardian automation schedule add --blueprint <id> --name <name> \
  --workspace <absolute-workspace-path> \
  --weekly Mon,Wed,Fri@09:30 --repeat-every 2
wardian automation schedule list
wardian library list [skills|prompts|classes|automations|mcps] [--flat]
wardian library show <section/path> [--content]
wardian library read <section/path>
wardian library create <section/path> --stdin
wardian library write <section/path> --file <path>
wardian library move <section/path> <section/new-path>
wardian library delete <section/path>
wardian library star <section/path>
wardian library unstar <section/path>
wardian library tags <section/path> --set <tag> [--set <tag>...]
wardian library deploy <skills/path> --targets user:global,class:Reviewer
wardian library deploy <skills/path> --clear
wardian library deployments <skills/path>
wardian library orphans
wardian library orphan delete --target class:Reviewer --skill old-planner
wardian library restore-default classes/Reviewer
wardian telemetry summary
wardian telemetry summary --horizon month --dimension model
wardian conversation list
wardian conversation list --agent <agent-id-or-name>
wardian conversation list --scope all
wardian conversation show <conversation-id>
wardian message list
wardian message followup reviewer-a1 --stdin
wardian message reply req_0123456789abcdef --status done --stdin
wardian message send coder-a1 "The review evidence is available"
wardian notify update "The migration is ready for review" --title "Inbox refactor"
wardian notify approval "Production deployment is prepared" --title "Deploy production" --action "Run the production deployment" --risk "This changes live traffic" --choice "Deploy" --choice "Do not deploy" --wait
```

Agent creation validates `--class` against the classes in the active Wardian
home and validates `--provider` against the supported provider IDs before
starting a provider or reserving an agent name. Both values are
case-insensitive and are stored canonically (`Reviewer`, `codex`). Unknown
classes and providers fail without creating agent state. Names and workspace
paths are also validated by the creation command.

`agent spawn` requires a non-empty workspace and uses the same Rust name rules
as the GUI: names are 1–64 characters, start with a letter or number, and use
only letters, numbers, underscores, or hyphens. `all`, leading-hyphen names,
and UUID-shaped names are reserved. Omit `--name` to receive a class-based
phonetic name such as `Coder-alpha`.

Every CLI spawn uses a durable operation key. The default command waits up to
60 seconds for registration and preserves the normal agent JSON output. Use
`--wait-timeout <duration>` to choose a shorter observation window. If the wait
ends first, the error includes the operation key and a `spawn-status` command.
`spawn-status` reads the current operation. `spawn-wait` observes it for up to
60 seconds. Both include `operation.attempt_id` once an attempt exists.
`--async` returns the operation receipt immediately.

The first start of a new Codex agent indexes your whole Codex history and can
take several minutes when that history is large. The operation stays `launching`
during that time, and Wardian does not stop it for being slow. To stop it
yourself, cancel the exact attempt shown by `spawn-status`:

```bash
wardian agent spawn-cancel <operation-id> --expected-attempt <attempt-id>
```

Once accepted, that attempt can no longer become an agent, even if the command
is interrupted. `operation.startup_cancellation` in the reply and in
`spawn-status` shows how far the stop has got:

| Value | Meaning |
| --- | --- |
| `requested` | Accepted. Processes may still be running, so check again. On macOS and Linux this is final if the terminal had already started. |
| `no_start` | The attempt ended before it reached its first process. |
| `processes_joined` | Every process the attempt reached was seen to exit. |

The command returns `spawn_already_published` if the agent already exists. Pause
the agent instead. It returns `spawn_attempt_changed` for a different attempt,
`spawn_not_starting` when nothing is launching, and `spawn_cancel_unsupported`
for providers other than Codex. A cancelled operation ends as `outcome_unknown`
and keeps its name reserved, like any other unconfirmed launch.

Reuse `--operation-id <uuid>` with the same provider, class, name, workspace,
model, and reasoning effort when retrying an uncertain submission. The key is
bound to that typed request; changing the request with the same key is an
error. Generated keys are written to a minimal private receipt under
`<wardian-home>/spawn-submissions/` before Wardian sends the request. If the
CLI exits before showing its key, recover it from that receipt and query the
operation before submitting again. Wardian never retries an older app's
rejection through the legacy spawn request; update the desktop app, then retry
with the same key.

Operation states are `queued`, `preparing`, `launching`, `registered`,
`failed`, and `outcome_unknown`. `registered` records completed roster publication
and required Codex attachment. Status and wait also report current roster
`availability`: `current`, `missing`, `incompatible`, `unavailable`, or
`not_registered`. Normal spawn success requires a compatible saved and live
identity in `current_agent`. Historical registration survives removal or a
roster discrepancy; it does not promise provider input readiness.
`outcome_unknown` means Wardian could not prove whether launch completed. Check
the roster and operation status before taking further action; a new key would
create a separate spawn.

If an uncertain Codex launch left no provider effect, use `spawn-status` to
read its exact `attempt_id` and `provider_session_id`. Verify that neither a
running Codex session nor a saved rollout or indexed thread exists for that
provider session, then ask the local desktop owner to abandon that attempt.

```bash
wardian agent spawn-abandon <operation-id> --expected-attempt <attempt-id> --expected-provider-session <provider-session-id> --confirm-no-provider-effect
```

Wardian checks the managed and upstream Codex stores, and refuses when it
finds evidence or cannot complete the check. If `spawn-status` has no provider
session ID, omit `--expected-provider-session`. Wardian then requires an exact
startup record proving the attempt stopped before launching. After abandonment, the original
operation remains visible as `failed` with `spawn_abandoned_by_operator`.
The reserved name is available for a new spawn and the unregistered roster
entry is removed. Provider files and interaction history are preserved. An
identical request returns the original audit receipt.

List and show can display a saved agent that the current desktop has not
loaded. Lifecycle mutations report `spawn_outcome_unknown` for a
quarantined spawn and identify the operation to inspect. Other unloaded
saved agents report `agent_not_loaded`.

For a Codex attempt that reached registration, the local desktop owner can
finalize the durable metadata. Supply the exact operation, attempt, and
configured model from the original operation evidence.

```bash
wardian agent spawn-recover <operation-id> --expected-attempt <attempt-id> --expected-model <model> --action finalize-registered
```

A live finalization verifies the exact idle native runtime. For an ordinary
Codex spawn left `outcome_unknown` after registration, the desktop can also
finalize while the agent is off. This requires the unique saved roster entry,
matching SQLite summary and name claim, a durable attachment recorded during
that attempt, and the exact rollout in the original Codex projection. If shutdown
withdrew the attachment, Wardian requires a completed turn near the end of that
same rollout, after the unconfirmed result and before withdrawal. Bootstrap evidence alone leaves
quarantine intact. The command leaves the provider stopped and makes the
recovered agent available to `wardian agent restart`. Startup checks eligible
saved registrations before
normal roster restoration and retains quarantine when the proof is incomplete.

An exact retry of a completed finalization returns its audit receipt,
including the confirmed model. The original request, attempt and provider
history are preserved.

For a fully prepared Codex attempt interrupted before launch authorization,
exclusive startup can record the pre-effect evidence required by
`launch-if-absent`. Use the same operation ID and the interrupted attempt ID.
Supply the exact model for the new attempt.

```bash
wardian agent spawn-recover <operation-id> --expected-attempt <attempt-id> --expected-model <model> --action launch-if-absent
```

A successful response reports an `accepted_attempt_id` and `effective_model`.
Use `spawn-status` to check registration. If the acceptance reply was lost,
repeat the original action, attempt ID, and model to retrieve the same receipt.
A witnessed operation can launch once, and startup never replays an interrupted
recovery attempt. Legacy uncertain attempts and occupied identities stay blocked.

Legacy spawn, clone, or rename can report `[agent-name-ownership-pending]`
after publication. The error includes the stable agent and attempt IDs. Keep
those IDs for metadata repair. The published agent and its reserved name stay
bound. At startup, Wardian repairs ownership when the saved roster, database,
and completion evidence agree. Incomplete evidence keeps automatic restore
excluded. A bound removal first records its intent. If it reports that roster
removal committed with durable ownership pending, the saved entry is absent and
the database records and profile remain for repair. Retry the existing
`wardian agent delete <agent-uuid> --confirm <exact-name>` using the same
UUID and name. Once process closure is durably proved, this finishes metadata
without launching a provider. Startup applies the same repair. Unproved closure,
a republished roster entry, or changed ownership requires reconciliation and
remains pending. An ordinary removal whose SQL write fails keeps a stopped agent
available for retry and restores its saved entry from current live state.

Executable Codex session bootstrap currently requires retained Windows process
containment. On other platforms, the local Codex rollout path remains available;
an unavailable executable fallback fails before starting a provider process.

Do not downgrade the desktop app while durable spawn operations remain
unresolved. Older app versions do not honor operation-owned name claims or
restore exclusions, so an unresolved launch could be restored or duplicated.
Resolve or manually reconcile queued, preparing, launching, and outcome-unknown
operations with a version that supports durable spawn before downgrading.

Model IDs and reasoning efforts are provider-discovered; use
`wardian agent models --provider <provider>` to inspect the currently exposed
catalog rather than relying on a fixed CLI list. Provider-specific live
selection may reject a model/effort pair that is not present in that catalog.

`agent new-session` runs the desktop **New Session** operation. It archives the
current conversation and starts a fresh provider session, preserving the Wardian
agent identity, provider, model, workspace, habitat, and archived history. An Off
agent starts immediately; no separate `resume` command is required. The operation
uses the same lifecycle leases and error handling as the desktop UI. It requires
a desktop app that supports this control command. An older app's rejection or an
unavailable endpoint remains an error; Wardian does not retry with `resume` or
silently replace another operation with a fresh session.

If closing archive staging fails after Codex shutdown, the previous session and
its history remain configured. For new Windows Codex runtimes with prelaunch
containment, verified tree exit releases only the hold acquired for that stop.
Retry `agent resume` to retain that session, or `agent new-session` to finish the
fresh-session transition after the archive error is resolved. These commands
also retry a retained exact stop or a failed hold-release write online.

On Unix and for uncontained runtimes, successful shutdown still lets an
in-progress fresh-session rotation finish. The exact old-session hold remains
in place and blocks resuming that old session until verified recovery. Failed
shutdown retains the stop fence and blocks rotation.

Legacy stranded holds without retained launch/exit evidence remain blocked by
default. Off status, an absent PID, restart, and an empty provider-candidate scan
do not prove old-provider exit. Once an operator has independently verified
that the selected hold's exact old provider and every descendant writer exited,
`agent release-hold` provides an explicit online fallback:

```bash
wardian agent release-hold <name-or-uuid> --acquisition-id <exact-acquisition-id> --operator-verified-exit
```

The same command works in PowerShell. The exact acquisition ID and the
attestation flag are mandatory. Select an inspected `prior_provider_hold` /
`uncertain_previous_provider` record from
`<wardian-home>/runtime/conversation-leases.json`, or the startup diagnostic.
Selection uses the target agent ID and acquisition ID. It supports historical
holds whose provider/session differ from the agent's current configuration;
the stored hold determines the provider/session being released. A foreign
agent's hold cannot be selected. No other hold, conversation, workspace, or
current configuration changes, and release does not finish a pending close.

The desktop must support this command and be running. An older app rejection,
unavailable endpoint, or timeout never triggers disk fallback or automatic
replay. The command serializes with the agent's lifecycle and refuses an owned
runtime, a retained stop entry, an active conversation owner, or any tied
provider candidate for the held or current provider/session. The scan only
vetoes release; **the operator's explicit attestation is the authority**.

Before exact lease release, the desktop appends and syncs an authorization to
`<wardian-home>/agents/<agent-id>/lifecycle-history.jsonl`. It records the OS
principal (Windows domain/account or Unix effective UID), optional managed actor, UTC time, exact
hold, and authorization ID. Audit failure prevents release. Before appending,
the desktop checks at most 64 KiB plus one boundary byte to validate the final
JSON record and terminating newline. Each new record is limited to 64 KiB.
Accumulated history has no size ceiling; prior bytes are preserved without a
full-history scan. A malformed, partial, or oversized final record requires
inspection and is never repaired or truncated by this command.
Its `authorization_only` records do not claim successful release if the
subsequent lease write fails. A successful response identifies the released
acquisition and authorization ID. After an error or timeout, inspect the exact
lease and audit before deciding whether to retry. See
[PTY lifecycle recovery](../developer/pty-lifecycle.md) for the conservative
verification boundary.

For a **Stop unconfirmed** Codex agent stranded across a Desktop restart with
no bound Pause hold, inspect the exact target without changing it:

```bash
wardian agent pause-recovery-status <agent-uuid>
```

The old Pause row identifies the host and runtime generation. It does not
record the original Codex thread. First obtain evidence linking that exact
agent, revision, host and generation to the original Codex thread, and verify
exit of its writer and every descendant writer. The saved conversation is
only a conflict check. A Desktop restart, expired lease, absent PID or empty
process scan is insufficient. If the historical identity or exit cannot be
established independently, keep the agent in **Stop unconfirmed**.

Use the exact tuple, the independently identified thread, and an opaque
reference to that evidence:

```bash
wardian agent recover-pause <agent-uuid> \
  --revision <revision> --old-host <old-host-uuid> --runtime-generation <generation> \
  --original-provider-session <original-thread-id> --exit-evidence-ref <evidence-record-id> \
  --operator-verified-exit
```

In PowerShell, pass the same arguments on one line. These local commands require
the running Desktop and the same OS account. Recovery refuses an active owner, uncertain
process observation, registered stop, or prior-provider hold for the agent or
its saved conversation. For a bound hold use the exact hold procedure above.
An unbound hold release cannot confirm the Pause on its own.

The Desktop syncs an authorization-only record to the agent's lifecycle
history before it confirms the existing Pause. Confirmation does not start
Codex. If the result reports `pause_projection_pending`, read the status again
and use **Retry Pause** to refresh the confirmed state. After a transport error
inspect the exact durable status before considering another attempt. There is
no offline fallback.

For an explicitly approved interval of a replaced Codex log, `agent adopt-archive`
records an operator authorization and schedules a fixed archive import. It
requires the target agent, authorization UUID, saved conversation, provider
session, source locator, numeric start/end, native identity, and user approval
reference and wording. `wardian agent adopt-archive --help` lists the required
flags. Reuse the same authorization UUID when retrying the same request.

The start must match the old committed boundary and continuity anchor. Logging
and the destination must be enabled and open. Ambiguous time/identity exclusions
and restrictions after the start refuse adoption. The importer excludes a partial
final record, ignores later appends, and retires pending work if source or policy
changes. Re-enabling logging does not revive a retired grant. The command requires
a supporting desktop app and has no offline fallback.

The synced authorization lives in the agent's `archive-adoption-history.jsonl`.
Each record can hold up to 512 KiB, including the digest and position of each
source chunk and the final newline. The limit applies to the authorization
record, so the supported source size varies with chunk boundaries.
The independent job and completion/retirement result live under
`archive-adoptions/`. Authorization is distinct from completion. Imported bodies
belong to the saved archive and support ordinary history/detail reads. Native
capture retains its replacement reason, original cursor and privacy boundaries.
Other sources and future native history require their own authority.

Importing uses bounded checkpoints and yields between them. After the selected
interval is durable, Wardian continues indexing the saved archive for Chat.
Newly imported rows can wait for that indexing even when the import job is
complete.

`agent restart` restarts the provider while preserving the Wardian agent, its
habitat, and saved session history. Use it after `agent update` when the update
reports `restart_required`, including class changes. `agent delete` is
permanent: it removes the agent, its habitat, and its session history, while
leaving the project workspace files untouched. It always requires the exact
current agent name as `--confirm <current-agent-name>`. Without `--force`, it
refuses to delete while the provider process is running; with `--force`, it
explicitly terminates that provider first. Rename is live and does not restart
the provider. Agent-owned Wardian history is cascaded with deletion; project
workspace files are never removed.

Deletion also accepts persisted identities returned by `agent list` or `agent
show` when they have no loaded runtime or saved restore configuration. It uses
their actual persisted identity and the same confirmation and cleanup path;
it does not restore or start a provider. Unresolved spawn ownership, retained
provider holds, or an unverified runtime still block removal, including with
`--force`.

`wardian message send <target> <message>` admits and automatically delivers an
informational message, waking an idle recipient when its original provider
conversation is available. It does not create a task or reply obligation.
Messages admitted before wake eligibility was recorded remain context-only and
are not replayed as startup wakeups. `wardian message followup <target> <message>`
admits a task and returns its canonical request ID without waiting
for completion; use `--idempotency-key` to preserve one logical admission across
a caller retry. When the recipient replies, Wardian resumes the requester's
original provider conversation when a safe route is available. `message reply`
completes a request by its exact request ID, and
`message interrupt` requests interruption only where the provider bridge
supports it. Agent-facing `message receive` and `message wait` commands are
retired; backend mailbox records remain available for diagnostics.

Use `wardian message why interaction <interaction-id>` from a participating
managed agent, or `wardian message why worker <worker-id>` from the retained
worker's root agent. These commands query the running app and return versioned
JSON with recorded origin, authority, status, and independently accessible
evidence links. The output omits message bodies. For interaction attempts, pass
`--attempt-limit` to choose a page size from 1 to 25 and `--after-attempt` with
the prior report's `next_attempt` to continue. The managed MCP tool is
`query_causality`.

For tasks dispatched through Wardian's native Codex owner, the bound provider
turn's final answer completes the request only with its exact accepted-input
receipt for the current generation and root thread. An explicit `message
reply` that completed the request takes precedence. Multiple tasks admitted
into the same turn receive that turn's shared final answer. The resulting
canonical reply resumes the requester's original provider conversation when a
safe route is available; an uncertain submission is never replayed. New
informational messages wake an idle recipient when a safe provider route is
available, while remaining distinct from task work and reply obligations.
Active task steering requires stable Codex 0.159.2 or
newer. Older supported versions retain idle task delivery and information
delivery.

When a task is queued because the target is busy or an eligible native owner is
still handshaking, Wardian retains the canonical task for a later authoritative
opportunity. An owner that fails before submission leaves the task pending and
does not reopen the PTY composer. Native provider acceptance is recorded only
after the provider acknowledges the submitted turn; a terminal or transport
state that becomes ambiguous after bytes may have crossed is marked uncertain
and is never replayed through another route. Admission, provider acceptance,
turn start, and completion remain separate outcomes.

An ordinary desktop send to an Off Codex agent can return `queued` while the
private app server starts. The delivery ID names the pending operation. Use
`wardian delivery show <interaction-id>` to inspect it or
`wardian delivery cancel <interaction-id>` to cancel before submission. Closing the sending surface leaves
the queued delivery in Wardian's care. A reply or positive turn receipt supplies
provider evidence.

### Provider-start capacity

From a local owner terminal, inspect the host's provider-start queue and policy.
Use the request key reported by the queue to inspect a single start or request
its cancellation.

```sh
wardian delivery admission status
wardian delivery admission status '<request-key>'
wardian delivery admission cancel '<request-key>'
wardian delivery admission set-policy '<policy-json-file>'
```

**PowerShell**

```powershell
wardian delivery admission status
wardian delivery admission status '<request-key>'
wardian delivery admission cancel '<request-key>'
wardian delivery admission set-policy '<policy-json-file>'
```

`set-policy` replaces the policy. Omitted fields use their defaults. Start with
the `policy` object from `status` when changing an existing policy. The default
allows eight concurrent starts, with one slot reserved for interactive work,
and 128 waiting or reserved entries in the shared queue. Interactive requests
can use additional waiting room when the shared queue is full. Responses to
approvals on an active provider connection use that existing connection.

Limits include concurrent starts per owner, project, or provider. Host limits
use available memory and workspace disk space in bytes and a machine process
count. Provider start windows use seconds and a count of starts. Declared cost
windows use seconds and operator-supplied microunit estimates. The queue reports
actual provider charges as unavailable. Requests are refused if a required
measurement or estimate is unavailable.

The versioned output includes waiting reasons, retained age, dispatch order,
and each request's `reservation_attempt` ordinal. Submitted records also include
the canonical `dispatch_attempt_id`. `unknown` retains capacity until Wardian
records exact closure.
Cancelling a waiting request prevents it from starting. Cancellation of
submitted work is a request whose outcome depends on verified provider closure.

## Common Automations

Inspect your neighbors (default):

```bash
wardian agent list --fields name,class,provider,workspace,status
```

Inspect the full roster when coordinating across multiple neighbor sets:

```bash
wardian agent list --scope all --fields name,class,provider,workspace,status,status_source
```

Admit a bounded review task to a peer and retain the returned request ID:

```bash
wardian message followup reviewer-a1 --file review-prompt.md
```

The original requester conversation resumes automatically when a correlated
reply commits. Use the returned request ID for diagnostics and explicit replies;
do not poll or replay an admitted task when its result is not immediately visible.

Answer a task from inside its authorized recipient session:

```bash
cat <<'EOF' | wardian message reply ask_0123456789abcdef --status done --stdin
Reviewed the patch. No blocking findings.
EOF
```

Send an informational message:

```bash
wardian message send coder-a1 --file status-note.md
```

Watch retained readable output for a deterministic marker:

```bash
wardian agent watch coder-a1 --until output:READY_FOR_REVIEW --include transcript,output,delivery --timeout 10m
```

A conditional `agent watch --until ...` starts at the cursor observed when the
command begins, so retained status history cannot satisfy a new wait. Omit
`--until` to inspect retained history, or pass `--since <cursor>` when a
historical condition is intentional.

Send a human-facing update only when it changes the user's understanding or next decision:

```bash
wardian notify update "The release build passed; one migration risk remains" \
  --title "Release readiness"
```

Request approval only for an irreversible, external, security-sensitive, or materially costly action (or when the user explicitly requested it):

```bash
wardian notify approval "Deployment is ready" \
  --title "Deploy production" \
  --action "Run the production deployment" \
  --risk "This changes live traffic and may require rollback" \
  --choice "Deploy" \
  --choice "Do not deploy" \
  --expires-in 30m \
  --wait
```

`notify` requires a managed agent session. Updates create a durable Inbox record. Approval requires an action, risk, two to five explicit choices, and an expiry; only one unresolved manual approval may exist per agent. `--wait` returns the structured decision or `expired`; expiry never permits the action automatically. Provider-native permission prompts remain separate provider action-needed events.

Inspect provider-adapted transcript text, sanitized terminal fallback, or raw PTY evidence:

```bash
wardian agent watch Librarian --include transcript
wardian agent watch Librarian --include output
wardian agent watch Librarian --include raw_output --raw
```

PowerShell:

```powershell
wardian agent watch Librarian --include transcript
wardian agent watch Librarian --include output
wardian agent watch Librarian --include raw_output --raw
```

Run a saved automation through the app-owned backend:

```bash
wardian automation list
wardian automation validate <absolute-workspace-path>/library/automations/autoreview.md
wardian automation exec <absolute-workspace-path>/library/automations/autoreview.md \
  --provider codex \
  --workspace <absolute-workspace-path> \
  --input '{"target":"HEAD"}' \
  --bind reviewer=codex
wardian automation runs
wardian automation run-show autoreview <run-id>
```

PowerShell:

```powershell
wardian automation list
wardian automation validate <absolute-workspace-path>\library\automations\autoreview.md
wardian automation exec <absolute-workspace-path>\library\automations\autoreview.md `
  --provider codex `
  --workspace <absolute-workspace-path> `
  --input '{"target":"HEAD"}' `
  --bind reviewer=codex
wardian automation runs
wardian automation run-show autoreview <run-id>
```

By default, `automation exec` is a live-control command: it requires the desktop app to be running for the same `WARDIAN_HOME`, routes execution through app-owned runtime state, and accepts automation files under `<wardian-home>/library/automations`. The `mock` executor is reserved for automation-engine fixture tests and should not be used as a normal CLI launch path.

Use `automation list` to discover Library blueprints before running them. Its JSON
rows include the parsed `blueprint_id`, display `name`, `entry_ref`, and absolute
`automation_path`; the id comes from blueprint frontmatter rather than the
filename. Use `automation list --pretty` for one human-readable row per entry.
Malformed blueprints remain in the listing with an `error` field. Use
`automation runs`, `automation run-show <blueprint-id> <run-id>`, and
`automation replay <blueprint-id> <run-id>` to inspect durable run artifacts under
`<wardian-home>/logs/automations`.

Author and deploy Library assets from an agent terminal:

```bash
cat <<'EOF' | wardian library create prompts/review.md --stdin
# Review

Review the current patch and return findings first.
EOF
wardian library star prompts/review.md
wardian library tags prompts/review.md --set review --set daily
wardian library list --flat
wardian library deploy skills/review/planner --targets user:global,class:Reviewer
wardian library deployments skills/review/planner
wardian library deploy skills/review/planner --clear
wardian library read classes/Reviewer
```

PowerShell:

```powershell
@"
# Review

Review the current patch and return findings first.
"@ | wardian library create prompts/review.md --stdin
wardian library star prompts/review.md
wardian library tags prompts/review.md --set review --set daily
wardian library list --flat
wardian library deploy skills/review/planner --targets user:global,class:Reviewer
wardian library deployments skills/review/planner
wardian library deploy skills/review/planner --clear
wardian library read classes/Reviewer
```

`wardian library` is a disk-backed authoring surface for reusable assets. It can list, show, read, create, edit, move, delete, tag, star, and deploy Library entries without the desktop app running. `list --flat` emits entry rows only, including when no section is supplied. Prompt and automation refs must end in `.md`, and skills cannot contain other skills. `deploy --targets` requires existing targets and deduplicates repeated refs; use explicit `deploy --clear` to remove the final target safely. Class definitions and instruction files initialize on first class access. Automation entries under `library/automations` are blueprint files only: use `wardian automation list` for discovery and the other `wardian automation` verbs for automation-specific behavior.

Use `conversation list` and `conversation show <conversation-id>` to inspect durable agent-owned conversation archives. Inside a Wardian-managed agent terminal, `conversation list` defaults to that agent through `WARDIAN_SESSION_ID`. Outside a managed agent terminal, pass `--agent <agent-id-or-name>` or `--scope all`. `show` returns the manifest and agent-readable `conversation.jsonl` narrative, not provider-private raw logs. Wardian refreshes `turns.jsonl` whenever it refreshes the normalized archive, including open conversations, so readers can use `manifest.json` plus `turns.jsonl` as the cheap per-request index and fall back to `conversation.jsonl` only for full detail. A `turns.jsonl` row means one user-originated request plus following assistant, tool, and lifecycle records until the next user-originated request or boundary; provider tool-call IDs do not create separate turn rows. Context rows such as AGENTS.md injections, goal continuations, and lifecycle-only records are typed in `request.kind` so agents can skip them when building summaries. Agents and external tools should use this CLI surface or bounded reads of `agents/<agent-id>/conversations/index.jsonl`; do not recursively crawl under `agents/*`, because agent directories can contain worktrees, provider caches, screenshots, and dependencies. Direct readers must treat `index.jsonl` as append-only upsert history and keep the latest row per `conversation_id`.

Mutating commands use Wardian's local control endpoint and require the desktop app to be running for the same `WARDIAN_HOME`. This includes agent lifecycle commands, agent worktree commands, live `automation exec`, and `message send`.

`automation list`, `automation validate`, `automation parse`, `automation normalize`, `automation node-types`, `automation runs`, `automation run-show`, `automation replay`, `library`, `conversation list`, `conversation show`, `inbox list`, `team`, and `watchlist` can run from disk without the desktop app.

`agent spawn` requires both `--provider` and `--class` so the created agent's runtime and role are explicit.

`agent models --provider <provider>` returns the installed provider's current
model catalogue and compatible effort levels. Use `--refresh` after a provider
or account change. Keep the provider default for routine bounded tasks; for
complex, ambiguous, multi-step work, choose only a listed model/effort pair.
Do not guess provider IDs or use high effort solely because an agent's class
sounds senior.

`agent update <target>` changes an existing agent through the running app. Use
`--class <ClassName>` to assign an existing class and regenerate the agent's
instruction include directories. Use `--workspace <absolute-path>` when an
ordinary agent's workspace folder was moved or renamed; the destination must
already exist. Both flags can be supplied together and are committed to live
and persisted state as one update. The JSON response reports `updated_fields`
and `restart_required`. Wardian does not interrupt a running provider process,
so restart the agent when `restart_required` is true before relying on the new
class instructions, working directory, model, or reasoning effort. Pass
`--model=` or `--reasoning-effort=` to return to the provider default.

Model and reasoning-effort updates report a `settings` object in the JSON
response. Each setting reports its `intent`, `desired_value`, `live_status`,
and `reason`; `effective_value` is included when a live runtime reports the
concrete value it is using. The intents are:

- `unchanged`: the saved value was not changed.
- `set`: use the requested provider value.
- `default`: clear the saved override and use the provider default.

Omitting a CLI flag leaves that setting unchanged. An empty flag such as
`--model=` or an explicit JSON `null` selects the provider default. Wardian
validates the complete model and effort pair against the current provider
catalog before saving it. If a provider default is unavailable, Wardian saves
the default state and reports a deferred live update instead of guessing a
model or effort.

The aggregate `live_application` describes the current runtime update:

- `applied`: persistence succeeded and the shared runtime reported the matching
  future-turn setting.
- `deferred`: the setting was saved but cannot be applied now, such as when the
  agent is off, the provider runtime is unavailable or mismatched, or the
  provider default could not be resolved. A no-op update also reports deferred
  with reason `no_live_change`.
- `failed`: the provider explicitly rejected the settings update.
- `unknown`: the update crossed the provider boundary, but Wardian could not
  prove the matching acknowledgement or the runtime identity changed.

These states describe settings persistence and future-turn runtime state. They
do not claim that a completed provider turn used the setting. `restart_required`
remains true when a provider replacement or another launch-only change is still
needed; the update never restarts or interrupts the running provider itself.

Managed worktree agents must use
`agent worktree join` or `agent worktree disable` instead.

`agent worktree list` returns the worktrees currently managed by Wardian with source folder, worktree folder, display name, and member agent IDs. `agent worktree enable`, `join`, and `disable` are live-control commands. They reuse the same backend logic as the Source Control panel and force a fresh agent session after changing the runtime workspace. `disable` removes the assignment only; it does not delete the physical worktree folder.

`team` and `watchlist` read and write `<wardian-home>/watchlists/index.json`. Read commands accept the current v2 shape with global teams and legacy flat watchlist arrays, then return `schema: 1` JSON for automation. Mutation commands write canonical v2 JSON with camelCase storage keys, resolve agent names or UUIDs through the same roster state as `agent list`, and update `topology.json` when team creation, add, or split operations seed new team clique edges. If the desktop app is running for the same `WARDIAN_HOME`, the CLI sends a best-effort reload notification so the roster picks up the change. `message send team:<name> <message>` is still not implemented.

Team mutation validation rejects duplicate team names, unknown agents, ambiguous names, and operations that would leave a team empty. Deleting a team removes dangling team entries from watchlists. Removing or splitting team members does not remove existing topology edges; the communication graph remains user-owned after a team has seeded edges.

`agent wait <target> --until <status>` blocks inside the CLI process until a single agent name or UUID reaches a normalized status such as `idle`, `processing`, `action_required`, `off`, or `error`. Plain `wait` returns immediately when the target is already in the requested status. Add `--next` to wait for a newer matching observation. Use `--timeout` with `ms`, `s`, or `m` units.

`agent watch <target>` returns a live snapshot with agent status, a provider-adapted `transcript`, sanitized retained terminal `output`, delivery details, and a cursor. Raw PTY text is not returned by default. Add `--raw` or `--include raw_output` only when debugging terminal rendering, ANSI/control sequences, or PTY transport behavior. `raw_output.text` may contain escape sequences and prompt repaint fragments.

`transcript` is extracted from structured provider lines when Wardian has a provider adapter. This slice covers Codex, Claude, Gemini, Antigravity, OpenCode, Pi, and the mock provider. Gemini can backfill completed assistant text from Gemini chat logs, Antigravity can backfill completed assistant text from its conversation transcript, OpenCode can backfill assistant text from its session database, and Pi can backfill completed assistant text from its session JSONL when the live TUI does not expose a clean structured line. Ambiguous provider lines fall back to sanitized terminal `output` until provider-specific transcript adapters are added. `output` is the compatibility surface for `--until output:<substring>` and is cleaned of common ANSI, OSC, cursor, and clear-line controls. Internally, marker matching also checks transcript text and the raw PTY tap so existing token-based automation keeps working without returning raw text by default.

Sanitized `output` preserves spacing that a terminal app draws by moving the cursor forward. Absolute cursor moves are stripped because the retained output may start partway through a screen repaint.

Add `--until` to block until `status:<status>`, `output:<substring>`, `event:<kind>`, or `delivery:<state>` is observed. `watch` accepts only one name or UUID in this slice. `--follow` is reserved and returns `not_supported`.

`message` exposes the same canonical peer protocol as Wardian MCP. It requires
a managed sender and the matching running application; it does not let a caller
impersonate another agent. Targets are one exact agent name or UUID.

- `message send` admits information and wakes an idle recipient when its original conversation is available; it creates no task or reply obligation.
- `message followup` admits a task and returns its canonical `request_id` without
  waiting for completion. Use `--idempotency-key` to identify one logical admission.
- `message reply <request-id> --status done|blocked|failed` completes that request
  as its authorized recipient. Native Codex task turns also publish their bound
  final result automatically; Wardian resumes the requester's original provider
  conversation when a safe route is available.
- `message interrupt <target>` explicitly requests interruption when supported.

Send, follow-up and reply bodies accept literal text, `--stdin`, or `--file`.
Replies retain their canonical `parent_interaction_id` task correlation.

Codex CLI calls include the current `CODEX_THREAD_ID` as optional
`provider_thread_id` in their managed origin. A present thread must match the
task's assigned root in the current generation to complete it explicitly.
Forked or foreign callers receive an actionable rejection; their output is
retained as labelled progress for the owning parent instead of completing the
parent's task. Older clients, manual calls, and scripts can omit provenance;
those replies retain legacy behavior with a `thread_provenance_unavailable`
diagnostic. Other providers retain their existing behavior. This protects
cooperating processes from accidental attribution mistakes, not deliberate
environment forgery. The equivalent MCP caller evidence is described in the
[messaging tool contract](../developer/agent-messaging-tools.md).

Automatic dispatch uses durable task claims. Codex delivery prefers the
negotiated native connection. An idle surface fallback is used only when no
native owner is selected and the runtime can confirm a provider turn receipt;
an uncertain native submission never falls back to the terminal composer.
Information context delivery and task completion remain separate recorded
outcomes.

The old top-level send/ask/reply commands, terminal queue policies, broadcast
selectors, output-marker asks and messaging slash-command injection are removed.
Historical legacy mailbox records are preserved but never drained or converted
into new tasks. Use the human terminal directly for interactive provider commands.

List filters:

- `--status <status>` filters by normalized status, such as `idle`, `processing`, or `action_required`.
- `--class <class>` filters by agent class.
- `--workspace <absolute-path>` filters by workspace and implies `--scope all`.

Output options:

- `--fields name,status,uuid` returns compact JSON with only those fields.
- `--field status` returns one bare value plus a newline.
- `--field status_source` returns `live` or `persisted`.
- `--verbose` adds `pid`, `started_at`, `last_status_at`, and `visibility` (why each neighbor is visible: `manual` or `rule:workspace-fallback`).
- `--pretty` returns aligned text for interactive inspection instead of JSON.

Default JSON is compact. It includes `schema: 1` and an `agent` or `agents` payload with `name`, `uuid`, `description`, `class`, `provider`, `workspace`, and `status` (optional values may be absent).

## Presenting artifacts

Agents running inside a Wardian-managed terminal can present any file under
their primary workspace or additional granted directories:

```bash
wardian artifact present ./report.md --title "Report for review"
```

PowerShell:

```powershell
wardian artifact present .\report.md --title "Report for review"
```

The desktop app must be running, and `WARDIAN_SESSION_ID` identifies the origin
agent. Re-presenting the same canonical path normally appends a version to the
active thread; use `--new` for a distinct thread or `--artifact <id>` to require
an exact existing thread. `--address <comment-id>` can be repeated. The command
returns the durable artifact, version, and presentation IDs as JSON only after
the Workbench accepts the background tab transaction. A UI delivery failure
reports the already-persisted artifact details and does not delete the version.

Use `wardian artifact show <artifact-id> [--version <version-id>]` to inspect
durable metadata. Show can fall back to the on-disk artifact store when the app
is not running; present never does, because authorization and UI delivery are
live runtime contracts.

## Important Limits

- The desktop app must be running for live-control commands such as `message send`, `agent spawn`, `agent pause`, `agent resume`, `agent delete`, and default `automation exec`.
- `WARDIAN_HOME` must match between the app and CLI when you expect shared live state.
- Team and watchlist mutation commands write disk state directly and best-effort notify the running app. `message send team:<name> <message>` is not implemented yet.
- Raw terminal output can include escape sequences; prefer transcript or sanitized output unless debugging PTY behavior.

## Exit Codes

| Code | Meaning |
|---:|---|
| 0 | Success |
| 1 | Invalid arguments, validation failure, or another command error |
| 2 | Requested entity, schema command path, or node type not found |
| 3 | `WARDIAN_SESSION_ID` is not set for self lookup |
| 4 | Wardian state database is unavailable |
| 5 | Lookup matched multiple agents |
| 6 | Desktop app is not running for a live control command |
| 7 | Live control endpoint timed out |

Errors are written to stderr as JSON:

Argument errors use `invalid_arguments` and suggest syntax discovery. Backend
error codes and details are preserved, including newly introduced codes, so
callers can distinguish stale generations, idempotency conflicts, and uncertain
submission from retryable failures. A timeout does not establish whether a
mutation ran: inspect delivery evidence before deciding to retry.

`automation validate` exits 1 on semantic failure and returns `validation_failed`
with the original `ok: false` and diagnostics under `error.details`. Valid
blueprints still return `ok: true` on stdout and exit 0.

```json
{
  "schema": 1,
  "error": {
    "code": "not_in_session",
    "message": "WARDIAN_SESSION_ID environment variable is not set",
    "hint": "Pass a name or uuid to look up a specific agent from outside a Wardian-managed agent process: `wardian agent <name>`.",
    "details": {
      "command": "agent",
      "requested": "self"
    }
  }
}
```

## Related Links

- [Getting Started](./getting-started.md)
- [Watchlists](./watchlists.md)
- [Command Panel](./command-panel.md)
- [Automations](../automations/index.md)
- [Native E2E Harness](../developer/native-e2e.md)

## External controller grants

External assistants can use a distinct named controller identity with selected agent UUIDs and explicit scopes. Owner commands are `wardian controller create`, `list` and `revoke`; token verification is `controller verify --resource <https-resource>`. Controller stdio mode is `mcp serve --controller`, with environment-only credentials and resource binding. Grant management runs outside managed agent sessions.

See the [optional controller bridge setup](https://github.com/wardian-app/Wardian/blob/main/extensions/selected-agent-bridge/CONTROLLERS.md) for exact capability names, credential handling and remote HTTP integration. A cloud client needs an approved HTTPS route; localhost and stdio alone provide no cloud connectivity.

### Owner roster proof

A local owner can issue a dedicated, expiring roster-proof credential from an
owner terminal. Keep the returned credential in the consuming process's
`WARDIAN_CONTROLLER_TOKEN` environment. The local OS account owns grant issuance
and the desktop process owns the live observation.

```sh
wardian controller create-owner-roster-proof --name '<local-consumer-name>' --expires-at '<future-rfc3339>'
wardian agent roster-proof --include '<agent-uuid>'
```

**PowerShell**

```powershell
wardian controller create-owner-roster-proof --name '<local-consumer-name>' --expires-at '<future-rfc3339>'
wardian agent roster-proof --include '<agent-uuid>'
```

Repeat `--include` to receive explicit `unknown` entries for requested UUIDs
that are absent. The batch reports a
database authority ID, observation time, monotonic revision, and complete
disposition union. A `current` entry includes a durable incarnation and an
`off` flag. `off: false` describes registration state. Provider readiness is
a separate operation. The other dispositions are `provisional`, `uncertain`,
`retired`, `hold`, and `unknown`.

The desktop returns an error if it cannot account for a source or the observed
roster exceeds 4,096 UUIDs. At most 256 explicit UUIDs may be requested. Use the
revision and incarnation as inputs to fresh owner-side activation reservation.
The credential permits a batch read through local control only. Revoke it with
`wardian controller revoke <controller-id>`.

### Controller automation launch and receipt lookup

The desktop owner can issue an expiring credential scoped to one registered
agent UUID, one immutable workflow version, and one execution node. The
`automation:launch` scope admits a request. The separate `automation:lookup`
scope permits reading the same controller's original receipt. A controller
that needs to launch and recover a lost reply must be explicitly granted both.
The audience is `https://wardian.local/authority/automation-reservation/v1`
on the local owner transport. Keep the credential in the consuming process's
`WARDIAN_CONTROLLER_TOKEN` environment.

```sh
wardian controller create-automation-grant --name '<local-consumer-name>' \
  --agent '<agent-uuid>' --workflow '<workflow-id>' \
  --version '<workflow-file-sha256>' --node '<task-node-id>' \
  --workspace '<absolute-agent-workspace>' --registration-file '<owner-registration-json>' \
  --scope automation:launch --scope automation:lookup \
  --expires-at '<future-rfc3339>'
wardian controller automation-launch '<launch-request-json-file>'
wardian controller automation-lookup '<lookup-request-json-file>'
```

**PowerShell**

```powershell
wardian controller create-automation-grant --name '<local-consumer-name>' `
  --agent '<agent-uuid>' --workflow '<workflow-id>' `
  --version '<workflow-file-sha256>' --node '<task-node-id>' `
  --workspace '<absolute-agent-workspace>' --registration-file '<owner-registration-json>' `
  --scope automation:launch --scope automation:lookup `
  --expires-at '<future-rfc3339>'
wardian controller automation-launch '<launch-request-json-file>'
wardian controller automation-lookup '<lookup-request-json-file>'
```

Use lowercase SHA-256 of the exact workflow file in the owner's automation
library at `<workflow-id>.md`, including front matter and body. At issuance, provide the owner-observed
registration object for the selected agent. Replacement of that incarnation
requires a new explicit grant. For launch permission, the owner also reads
the agent's durable Active lifecycle and returns the grant's immutable
`active_lifecycle` object, for example `{"revision": 12}`. A missing,
Off, paused, or dormant lifecycle cannot authorize a controller launch.
This route accepts a manual trigger
connected to one task with a static role and prompt. The owner binds that role
to the selected agent in its configured workspace. The request cannot alter
the workflow file, workspace, role binding, prompt, command, or executable.
The task uses a fresh registered background conversation and the ordinary
one-shot Fail policy if capacity or the agent is busy.

Both request files have `invocation` and `registration` objects. The
`invocation` contains `workflow_id`, `workflow_version`, `node_id` and an
`exact` object with `request_id`, `attempt_id`, and `recipient_id` as canonical
UUIDs. Populate `registration` with `authority`, `revision`, `agent_id`, and
`incarnation` from current owner roster evidence for the target. In the
launch request, include the exact `active_lifecycle` from provisioning and
retain it before sending. A lifecycle transition invalidates new work under
that grant even if the same agent becomes Active again. A fresh launch
requires explicit owner reauthorization with a new grant. Launch also accepts
an optional `input` object, bounded to 16 KiB after normalization.
Owner roster evidence alone grants neither automation operation.

Retain the original invocation and registration after sending a launch. Use
exact lookup when the response is lost. Identical launches recover the original
receipt under current lookup authorization. Changed reuse is rejected.
Lookup uses the original authority and incarnation, so another agent's
registration change does not prevent recovery. The original lookup grant can
read a committed receipt across lifecycle changes. Legacy grants without the
Active revision can read their original receipts with lookup permission.
A missing receipt or a timeout
leaves the prior outcome unknown. Controller runs cannot be restarted through
the ordinary Resume or approval controls.

The receipt binds the planned `run_id` before the host begins. `host_started`
reports the owner's durable engine handoff. `host_start_refused` records a
definite refusal before that handoff. Both fields are false while the handoff
remains unresolved. `provider` reports independent
coupled-journal evidence as `unknown`, `no_effect`, or `accepted`.
`pre_submit_rejection` is `conversation_busy` only when the admission ledger
records a terminal lease-contention refusal before submission and the exact
dispatch attempt is closed and fenced against provider effect. This value
remains readable after restart. It is `null` when the proof is missing,
contradictory, or indicates another outcome. Generic `no_effect` does not
establish this refusal.
`workflow_completion` reports a terminal state from the original
engine's bound event log, including after restart. A startup interruption does
not supply a workflow completion. These observations confer no authority to
send again and carry no Inbox consumption claim.

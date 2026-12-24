# IPC and Event Governance

Wardian uses a **Bidirectional Event System** over Tauri's IPC bridge. This document defines the "Contract" between the Rust backend (Source of Truth) and the React frontend (Observer).

## 📡 Commands (Frontend to Backend)

The UI invokes these functions via `invoke("command_name", { args })`.

### Agent Lifecycle

- **`list_agents`**: Returns a list of all active/hibernating agent configurations.
- **`spawn_agent`**: Spawns a new PTY session from an `AgentConfig`.
- **`kill_agent`**: Internal compatibility alias that force-deletes the owning
  agent after the UI has confirmed the destructive action.
- **`pause_agent`** records a durable operator pause and quiesces the captured
  terminal before provider teardown. An error after the intent commits can
  leave `Stop unconfirmed` until exact closure is verified.
- **`resume_agent`** starts an agent on explicit operator request. A paused
  agent requires verified closure of the previous runtime before a new one starts.
- **`send_input_to_agent`**: Routes raw keystrokes to an agent's `stdin`.
- **`send_binary_input_to_agent`**: Routes raw byte sequences from xterm to an agent's `stdin` without UTF-8 re-encoding.

### Automation Governance

- **`automation_run`**: Initiates an automation blueprint run.
- **`automation_resume`**: Resumes an interrupted durable run.
- **`automation_approve`**: Grants or rejects a paused approval node.
- **`automation_cancel`**: Requests cancellation for a live run.
- **`schedule_*`**: Manages persisted schedule invokers for automation blueprints.
- **`listener_*`**: Manages persisted listener invokers - file watch, inbound webhook, and web poll.

Old automation system commands such as `run_automation`, `stop_all_triggers`,
`pause_all_triggers`, and `resume_all_triggers` are compatibility history only.

### Inbox and Readiness

- **`load_queue_items` / `save_queue_items`**: Load or persist the legacy completion projection for the active Wardian home. Inbox item identity should be derived from canonical evidence IDs rather than frontend timestamps.
- **`dismiss_agent_completions`**: Writes durable dismissal tombstones for backend-owned provider completion items.
- **`load_queue_preferences` / `save_queue_preferences`**: Load or persist per-event-type Inbox visibility, desktop alert, and sound alert preferences.
- **`list_inbox_notifications` / `resolve_inbox_notification`**: Read and resolve durable agent-created updates and manual approval requests from the interaction store.
  The first interactive Inbox page includes open manual approvals that fall outside the chronological history window. Continuation offsets still count chronological history rows. The managed Inbox list keeps its chronological paging contract.
- **`list_automation_inbox_approvals`**: Project native automation Approval nodes for Inbox while leaving automation state authoritative.
- **`list_provider_readiness`**: Returns install/auth readiness for provider commands before spawn. This is separate from live provider input readiness, which is tracked per agent runtime generation.

### Files Resources

The Files IPC contract uses snake-case DTOs nested under `request`:

- `open_file_resource` returns a canonical descriptor, subscription, and
  monotonic revision after backend authorization.
- `read_file_resource_text` requires that resource, subscription, and revision.
- `issue_file_resource_ticket` requires those fields plus a non-empty
  `renderer_lease_id` and returns a short-lived, WebView-bound image/PDF URL.
- `close_file_renderer_lease` revokes the matching renderer lease and its
  tickets without closing the subscription.
- `close_file_resource` releases one subscription.

For complete request and response JSON, see
[Tauri Command Reference](./tauri-command-reference.md#files-resources-commandsfilesrs).
Do not persist picker capability IDs, subscriptions, revisions, tickets, or
leases in Workbench state. Restoration sends its saved path with both
authorization IDs set to `null`; the backend resolves current authority again
from agent roots or its bounded exact-path grant registry and the Workbench
converges the tab to the returned canonical `resource_id`.

## 🔔 Events (Backend to Frontend)

The UI listens for these events using `listen("event-name", (event) => { ... })`.

### `agent-metrics`

Pushed every 5 seconds. Provides aggregate resource usage and optional
runtime evidence. An `observed_model` belongs only to the matching
`runtime_generation`, provider and provider session. Its source is
`selected` or `last_turn`. A null observation clears the indicator.
Keep it separate from `AgentConfig.model`. Remote roster summaries expose
only the model and source when the live binding can be verified.
See [provider evidence and timing](../guide/agents-overview.md#check-the-model-after-a-terminal-switch).

```json
[
  {
    "session_id": "uuid-1",
    "runtime_generation": 3,
    "observed_model": {
      "generation": 3,
      "provider": "codex",
      "provider_session_id": "native-session",
      "source": "last_turn",
      "model": "example-model"
    },
    "cpu_usage": 12.5,
    "memory_mb": 450,
    "query_count": 5
  }
]
```

### `agent-json-event`

Pushed whenever an agent's PTY output contains valid JSON (e.g., from Gemini CLI).

- **`type: "progress"`**: Used for the "Thought Stream" bubbles.
- **`type: "alert"`**: Triggers floating UI notifications.
- **`type: "info" | "model"`**: Signals the agent has finished a turn (Idle state).

### `agent-pty-output-ready`

Pushed when the PTY reader appends new plain terminal output into an agent's buffered `output_buffer`.

```json
{
  "session_id": "uuid-1"
}
```

The event does not carry terminal text directly. The UI should treat it as a readiness signal and immediately drain the buffer via `read_agent_pty` until that command returns `null`.

### `agent-status-updated`

Pushed when the backend accepts a provider runtime status transition for an agent.

```json
{
  "session_id": "uuid-1",
  "current_status": "action_required"
}
```

Provider runtime status is authoritative for provider-internal states such as `idle`, `processing`, `action_required`, `off`, and `error`. Wardian interaction status must not replace provider status. For example, a Codex permission prompt is provider runtime evidence; a queued Wardian ask waiting for delivery remains an interaction delivery state.

### `file-resource://revision`

Subscribe before invoking `open_file_resource` so the watcher cannot publish a
revision between the open and listener setup. The event has no frontend request
payload. It is emitted once after 150 ms of stable changed content and carries
the complete next descriptor:

```json
{
  "schema": 1,
  "resource_id": "file:<canonical-path>",
  "revision": 2,
  "descriptor": {
    "schema": 1,
    "canonical_path": "<absolute-workspace-path>/README.md",
    "display_name": "README.md",
    "extension": "md",
    "mime_type": "text/markdown",
    "encoding": "utf-8",
    "renderer_kind": "markdown",
    "size_bytes": 2112,
    "line_count": 44,
    "content_hash": "sha256:<content-hash>",
    "modified_at_ms": 1784242800150,
    "capabilities": {
      "preview": true,
      "changes": true,
      "draft": true,
      "stream": false
    },
    "unavailable_reason": null
  }
}
```

An unchanged content hash emits no event. Consumers ignore unrelated resource
IDs and revisions not newer than their snapshot, then reopen through
`open_file_resource`; they do not read a new revision through an old
subscription snapshot. A stale `read_file_resource_text` or stream ticket
request fails with `stale_revision`.

Listener readiness alone does not close the response-publication race. While
the initial open is pending, the controller coalesces the highest event per
resource. When that event is newer than the returned snapshot, the controller
closes the just-opened subscription and opens the resource again instead of
grafting event fields onto a snapshot owned by another subscription. The
bounded reopen publishes only an authoritative backend snapshot. Its event
signal is consumed before a retry, so an old-incarnation revision cannot keep a
new revision-one resource in a reopen loop.
If every bounded candidate is already behind an observed revision, the
controller closes the final candidate and reports a retryable resource-local
error instead of publishing known-stale content. A refresh keeps its previous
live subscription until a later manual retry publishes an authoritative
replacement.

The backend owns one watcher per canonical file, shared by every subscription.
Closing a renderer lease revokes only its stream tickets. Closing the last file
subscription removes the watcher and any remaining ticket/lease state for that
subscription.

### Interaction and Delivery Watch Events

The CLI live-control `agent_watch`, `ask`, `send_message`, `submit_reply`, `notify_create`, and `notify_wait` paths expose ordered control evidence. These records are not raw terminal output.

```json
{
  "cursor": "uuid-1:0000000000000042",
  "kind": "delivery",
  "payload": {
    "uuid": "uuid-1",
    "provider": "codex",
    "runtime_state": "live_pty_available",
    "delivery_state": "provider_accepted",
    "input_mode": "message",
    "delivery_phase": "turn_started"
  }
}
```

Delivery events describe the transport attempt. Interaction records describe the Wardian-owned communication lifecycle:

```json
{
  "id": "ask_0123456789abcdef",
  "kind": "task",
  "sender_session_id": "source-uuid",
  "target_session_ids": ["target-uuid"],
  "status": "awaiting_reply",
  "trigger_policy": "reply_required",
  "body_ref": {
    "storage": "file",
    "path": "<wardian-home>/agents/target-uuid/mailbox/ask_0123456789abcdef.md"
  },
  "created_at": "2026-05-25T16:00:00.000Z",
  "updated_at": "2026-05-25T16:00:00.000Z"
}
```

Valid interaction kinds are `message`, `task`, `reply`, and `notification`. Valid interaction statuses are `created`, `queued`, `delivering`, `delivered`, `awaiting_reply`, `completed`, `failed`, and `expired`.

Managed control requests use the existing `MessageOrigin::WardianAgent` shape
with `session_id` and an optional `provider_thread_id`. Older clients omit the
optional field. For Codex, MCP supplies validated per-call thread metadata and
the CLI supplies `CODEX_THREAD_ID`. A present thread must match the assigned
native task root in the current generation before explicit settlement.
Foreign or stale callers produce labelled progress for the parent and an
actionable error, without a terminal reply. Missing provenance preserves
legacy replies with a `thread_provenance_unavailable` delivery diagnostic.
Other providers retain their existing behavior. See
[agent messaging tools](./agent-messaging-tools.md) for attribution and the
cooperating-process trust model.

Structured replies attach to the parent task interaction and carry the reply status separately:

```json
{
  "request_id": "ask_0123456789abcdef",
  "status": "done",
  "body": "Reviewed the patch. No blocking findings.",
  "target_session_id": "target-uuid",
  "source_session_id": "target-uuid",
  "replied_at": "2026-05-25T16:03:00.000Z"
}
```

### Chat transcript provenance

`AgentChatEvent.role` is the normalized presentation and turn-segmentation
role, not a copy of a provider's native message role. Provider adapters must
classify provenance before emitting chat events:

- genuine operator or agent prompts are `kind: "message"`, `role: "user"`,
  with `metadata.input_origin` set to `human_input` or `agent_input`;
- provider-supplied context and provider-internal messages are `kind:
  "message"`, `role: "system"`, with an explicit `input_origin` such as
  `context_injection` or `provider_internal`;
- tool results are `kind: "tool_result"`, `role: "tool"`, and retain their
  provider tool identity in `turn_id` or metadata.

Some providers, including Claude, encode all three cases in native `user`
records. Consumers must use the normalized role and provenance metadata rather
than the raw provider role or text to identify prompts and turn boundaries.
Desktop and remote Chat use the shared bounded `load_agent_chat_page` reader;
full archive replay remains an explicit inspection operation. Provider
provenance is corrected by the backend owner before display publication. The
replay boundary also canonicalizes legacy archived roles from their persisted
`input_origin` metadata; historical archive files do not need a destructive
rewrite to display the corrected classification.

After a successful archive append, Desktop receives `chat-archive-changed`
with the session ID. Remote clients opt in with `chat_changes: true` on the
status socket ticket frame. The server checks the session again and sends
`{"type":"chat_changed","session_ids":[...]}` for IDs in the current roster.
Older clients continue receiving roster frames alone. No message text, cursor
or access grant travels with a hint. Visible readers coalesce hints for their
own session and request a normal bounded page. Polling covers missed hints.

### Chat row revalidation

`load_agent_chat_page` also supports bounded source-row renewal through its
existing IPC and HTTP surfaces. The request selects only backend-issued source
observation IDs already present in the loaded window. It carries the current
opaque revision and omits cursor and detail arguments. A successful page
explicitly acknowledges the complete request in `revalidated_ids`; a missing
acknowledgement leaves the existing window and older frontier unconfirmed.

`reset` means the page was invalidated; it does not identify direction. The
optional `older_page` response field defaults to false. The backend sets it
true only when an admitted source, canonical, or bounded fallback read honored
the requested older frontier. Recent fallback rows, rejected or unknown
frontiers, detail reads, and renewal responses leave it false. A client may
admit an older-demand reset as history only with `older_page=true` and after
the ordinary scope, size, alias, removal, and full renewal checks pass. Missing
or false preserves the loaded rows and saved older cursor.

#### Ordinary canonical reads and first-page bootstrap

Canonical archive pages may have `source_epoch: null`. Keep them on the
ordinary paging and refresh path only when session, conversation, and generation
identity matches and neither the incoming page nor loaded rows contain native
source IDs, admission evidence, aliases, removals, or renewal acknowledgements.
No native renewal is inferred from a canonical page.

The first complete page has a separate initialization path. It may replace an
empty `indexing` or `projection_pending` state only when the previous page and
actual loaded window have no committed or source-backed rows and no older
cursor/frontier. The first page must have complete canonical identity or a
complete native scope. Canonical generated archive rows may coexist when their
generated ID matches the page conversation and they carry no native source
evidence. Each native row still needs matching source IDs, admission, epoch, and
session. This cannot discard a loaded native cohort or older position. If
native evidence exists but its incoming scope is incomplete, preserve the
current coherent window and frontier and use the existing Retry path.

The frontend stages every required loaded member under one coherent scope and
head before committing a compatible reset or revision change. Renewal pages
are metadata-only and do not advance pagination. A pair retraction restores
each physical observation with its own source reference and body binding while
keeping the loaded public display slot. See the [command reference](./tauri-command-reference.md),
the [remote gateway contract](./remote-gateway.md#chat-row-revalidation), and
the [internal design specification](https://github.com/wardian-app/Wardian/blob/main/docs/specs/2026-10-26-chat-row-revalidation.md).

Normal Chat publications and cold archive checkpoints stage intermediate AVL
nodes in a bounded, private checkpoint buffer. Only nodes reachable from the
final schema-defined roots
are persisted; user text and metadata never determine object reachability.
Every final node completes the existing write, sync, and rename sequence before
the head pointer is published. Rows and body payloads retain immediate durable
writes. Cold selection checkpoints flush their seen tree before publishing a
selection pointer, and queued body jobs retain explicit chunk-root dependencies.
A failed flush or pointer write preserves the previous published and in-memory
heads so the
owner can retry the unpublished work.

Page headers retain bounded semantic tool inputs and write evidence. Large
arguments, patches and artifact output are published through scoped lazy detail
references, with each detail response limited to 16 KiB. Structured edit totals
describe the original input; clipped patch totals remain explicitly partial.

#### Recent preview identity hints

Ordinary initial/latest reads may pass optional `preview_backing_ids` alongside
`recent_preview=true`. Desktop IPC accepts a string array; both authenticated
Remote Chat routes accept one URL-encoded JSON array query value. The cap is
eight IDs, each at most 512 UTF-8 bytes and containing non-whitespace text. An
initial empty array is valid. The parameter cannot accompany an Older cursor,
detail reference or revalidation request, even an empty revalidation array.
Malformed arrays or any invalid member reject the whole request through the
existing bad-request path. Omission retains the previous behavior.

Clients forward the literal backing IDs from the selected agent's preview.
For a larger admitted window, they select its latest eight IDs in source order
after validating the whole window. This selector subset proves no membership.
The producer owns resolution within the authenticated agent, current source,
admission and publication scope. Hints grant no new read authority and carry no
Older cursor, detail capability or row-revalidation ACK. Valid unknown,
out-of-scope or stale hints reveal no lookup or differentiated error oracle.
Only exact aliases issued with the current returned revision establish a
preview-to-canonical correspondence; hints, text equality and aliases from an
earlier revision cannot establish or renew that correspondence. See the
[Remote reader contract](./remote-gateway.md#recent-header-windows).

An unbound aware opening with an empty hint array returns the ordinary legacy
source window before attempting turn qualification. It does not wait for
capture or indexing. A subsequent ordinary read can qualify the same recent
admission and issue one atomic handoff with exact aliases. Already certified
admissions retain their shared state when another reader opens them. Initial
legacy output and later qualified output are separate producer revisions;
clients never combine their sources.

The recent admission owns one shared certification state. Desktop, Remote and
fresh opens under that admission retain the same unresolved extension gaps and
sticky overflow state. Re-evaluation requires admission turnover. Display
limits and backing hints remain reader-specific and grant no extra authority.

A bound reader keeps its current window through same-conversation, same-source-epoch
indexing or pending responses without an admission. The pending response cannot
replace the displayed revision or grant new capabilities. When an ordinary
read proves the replacement window under the new archive generation, its
`preview_bridge.replaces` names the prior admission and generation. Exact
aliases accompany that revision. Readers apply the replacement in producer
order through the same presentation lifetime and preserve the visible anchor.
Source, privacy and ownership retirement still retract the binding.

#### Versioned canonical turn presentation

`AgentChatPage.presentation` is an optional version envelope for producer-owned
turns. Version 1 defines bounded turn, item, step, admitted preview and output-tail
records in `wardian-core` and matching snake_case TypeScript DTOs. Scope,
revision, aliases, removals and cursors remain on the existing page. The payload
stays opaque until its version is recognized, so a future payload shape cannot
break legacy event decoding.

The existing archive capture owner derives canonical metadata in its bounded
checkpoints. Source-scoped accepted request roots establish membership; owned
call identities pair invocation and result records. Stable keys and incremental
turn counters live in additive AVL roots in the same immutable Store and Head.
An empty index is omitted when serialized, preserving legacy packed-head
bindings. An edited legacy prompt cannot activate incomplete turn metadata.
Source adapters currently cover Codex's explicit matching turn brackets and
Claude's UUID ancestry to an actual request. Claude sidechains need an explicit
parent tool link. Adapter state persists with the existing source cursor; it
retains bounded identities rather than transcript text. Open or broken proof
keeps membership and counts partial, even after a projection checkpoint settles.
Only a complete closing proof can publish full totals. Other providers retain
the legacy view until they have a proven adapter.
The accepted native capture owner retains a typed closure receipt on the
existing canonical request when the closing provider record is status-only.
The receipt binds the exact source, epoch, request, provider turn and closing
source coordinates. It does not create a narrative row or change prompt order.
Only an opaque, continuity-verified native acquisition can issue it; ordinary
provider or Watch metadata cannot. Status-only capture may enrich an existing
owned request after restart, but cannot create a conversation. Privacy gaps
withhold the receipt. Initial history without a verified capture receipt stays
partial until closing evidence is admitted.
Claude rows containing several invocations or results remain partial while the
legacy normalizer emits one event per native row.
Unqualified or unmigrated turns retain the corrected Work log through
producer-owned legacy groups in the same canonical view. A turn selects one
representation; unsupported history does not disable other proven turns.

Settled recent metadata is packed with canonical headers and bound to the same
Head. Reads select one committed representation; recent previews keep their
existing fast path. The canonical Row owner certifies every member of an admitted
archive window; raw-source headers cannot issue that certificate. An unavailable
live source does not demote committed archive rows. Provisional or uncertified
source rows normally keep the window on the legacy path. When the bounded Claude
preview skips a large frame, a complete native index for the same source interval
can prove the returned rows against the same archive Head. A captured closed turn
can then render while a trailing native duration row stays provisional in Earlier
activity. A collapsed Watch mirror keeps its display alias. The captured native
row owns turn membership. This presentation issues no Older, detail or renewal
authority.
Optional metadata seeks share the existing read allowance,
including failed attempts. They never scan a turn, enter the archive gate or
open raw logs. Provider state evidence updates turn status through
`state_event_refs`; it does not become assistant narration. Unknown assistant
phase stays narration, and agent idle state does not imply completion.

Step-tail references retain the existing generation, current-row and body-binding
checks, then resolve the latest backing through the committed step owner. Reads
fetch at most the final two existing body chunks and return a UTF-8-aligned
16 KiB output tail. Input is separate, bounded to 1 KiB and marked when clipped.
There is no continuation to concatenate. Earlier output remains in the archive.

The final page publication guard validates a supplied version 1 payload before
returning it. Duplicate keys, dangling ownership/references, invalid provenance,
more than 80 items/turns, and malformed output-tail metadata reject the entire
capability. Detail text is limited to 16 KiB; JSON requires a complete, valid,
untruncated value. Detail revision must match the enclosing page. Unknown
versions, malformed capabilities and combined responses exceeding the existing
256 KiB IPC budget drop the entire capability with a diagnostic, retaining the
legacy event view and its existing budget enforcement. No representation is
partially trimmed into another one.

The shared renderer consumes producer-owned turn presentation and bounded recent
previews. Preview identity uses the scoped producer proof and exact current-revision
aliases described above. Exact pending-prompt bridges remain separate work under
the spec's identity amendment; other submissions stay pending in the composer.
Source and submission identities are distinct; neither text equality nor
admission alone establishes canonical correspondence. Native and PWA
open-to-usable timing remains separate acceptance evidence for activation.

Readers of a qualified preview bridge forward its current opaque `revision`
on Older and detail requests to retain that admission's representation.
They omit `preview_backing_ids` on those requests. The cursor or detail
reference remains the read authority; the revision alone grants none.
An empty continuity envelope on a passive latest read preserves the validated
admission while carrying no rows, cursor, detail or ACK. A reader with a bound
provisional window keeps its displayed revision, rows, and renderer when that
envelope names the same admission and source scope. Loaded canonical history
continues to apply the existing revalidation rules when its Head changes.

Archive replay retains canonical IDs and can enrich provenance from a current,
source-bound native observation. Capture-enabled repair persists verified
aliases and metadata in the existing archive format; capture-disabled repair
changes only the active view. A reconciled broker input retains its broker
provenance while exposing the observed native source (`provider_log`, source,
and log path). Equal prompt text alone does not establish identity. See the
internal design record at
`docs/specs/2026-09-07-provider-archive-provenance-repair.md` for the publication
and compatibility contract.
For the verified Antigravity SQLite GENERIC tool result, an identity-bound
running-to-DONE observation also refreshes text and native step status in place.
The original event ID and narrative sequence remain; DONE does not assert
success and a stale running capture cannot replace completed output. Durable
repair still requires enabled capture; disabled replay changes only the view.

### Provider Input State

Live delivery readiness is tracked per provider runtime generation. The generation increments when a provider process is spawned, resumed, cleared, or reattached. Delivery may drain queued work only after readiness evidence for the current generation.

```json
{
  "session_id": "uuid-1",
  "generation": 7,
  "state": "ready",
  "ready_evidence": "prompt_detected",
  "observed_at": "2026-05-25T16:00:00.000Z"
}
```

Valid states are `unknown`, `booting`, `ready`, `busy`, `action_required`, and `unavailable`. Valid readiness evidence values are `provider_event`, `prompt_detected`, `title_detected`, and `manual_status`. Stale readiness from an older generation must be ignored.

### Inbox Evidence

Inbox items project canonical live evidence instead of replayed terminal text. The backend owns every agent completion card: it writes the card to the queue before any client sees it, so a card does not depend on a mounted desktop window. `agent-turn-completed` has two forms:

- Without `inbox_item`, it marks a provider turn boundary. The frontend refreshes turn-scoped views such as change review and never builds a card from it.
- With `inbox_item`, it projects a completion card the backend has already persisted. The item carries its stable ID, backend timestamp, `timestamp_source`, bounded `summary`, and full `response_text`. The frontend applies it as-is and does not reread the transcript or invent queue identity.

A card is keyed by provider evidence for its turn, `agent-completed:<agent-session>:<evidence_id>`:

| Provider | Completion source | `evidence_id` |
| --- | --- | --- |
| Claude | Session-scoped mod `turn.complete`, bound to a uniquely matched composer/bridge submission and main-loop `turn.start` | `<launch-id>:<provider-session-id>:<turn-id>` |
| Codex | Owned app-server `turn/completed` with its `final_answer`, and the rollout `task_complete` record (`last_agent_message`) | Codex turn ID, shared by both sources |
| Other providers | The final assistant message of the transcript at the turn boundary | `answer:` plus a digest of the request and its answer |

Two observers of the same turn converge on one card, and a dismissed card stays dismissed. A turn without non-empty final answer text produces no card: interrupted and failed turns, Claude `StopFailure`, provider control commands such as `/login`, and turns whose transcript does not end in an assistant answer to a user request. Rollout records written before the current runtime launched are history and are ignored. A failed queue write is retried while the same agent runtime remains current. Antigravity's transcript marks intermediate planner and script steps as `DONE`, so Wardian reports its turn boundary only when that provider returns to its visible ready prompt, once per active turn.

Claude completions carry `timestamp_source: claude_mod_turn_complete`. A live committed answer publishes the standard `turn_completed` watch event and bare `agent-turn-completed` boundary, including the usual change snapshot. The persisted `agent_completed` item uses the standard completion notification preferences. Startup can restore a backend-admitted receipt without publishing a new live boundary. Earlier `agent_turn_ended` records and acknowledgements remain valid, including their read state and dismissal tombstones. See [native Claude turn completions](https://github.com/wardian-app/Wardian/blob/main/docs/specs/claude-native-turn-ended-inbox.md).

Dismissal marks a durable tombstone. Whole-queue snapshots cannot delete or revive backend-owned completion records.

Other queue records, such as action-needed cards, have this shape:

```json
{
  "id": "queue_0123456789abcdef",
  "type": "action_needed",
  "timestamp": 1779724800000,
  "read": false,
  "evidence_id": "provider-event-uuid-1-7-permission-1",
  "evidence_source": "provider_runtime",
  "agent_session_id": "uuid-1",
  "agent_name": "reviewer-a1",
  "summary": "Codex is asking for command approval."
}
```

`evidence_source` is one of `provider_runtime`, `interaction_store`, or `live_runtime`. Hydration may restore existing completion items, but it must not emit new evidence. Replay of provider logs or terminal buffers must not create duplicate Inbox cards. Agent-originated updates and approvals use durable notification interactions rather than this frontend projection.

### `automation-telemetry`

Pushed in real-time as the Automation Engine executes nodes.

```json
{
  "automation_id": "uuid-a",
  "node_id": "node-1",
  "status": "processing | success | error",
  "output": { "text": "..." },
  "error": "..."
}
```

### `listeners-updated`

Emitted whenever a listener's configuration or runtime state changes: a fire, a
run completing, an arming result, or a refused delivery. Signals the UI to
refresh via `listener_list`.

Payload is empty; the UI re-reads rather than trusting a pushed delta.

Note that the supervisor does **not** re-arm on this event. Arming is gated on a
fingerprint of the listener *configuration* only, so the runtime write-back that
follows every fire is invisible to it. Without that split, a listener would tear
down and rebuild its own watcher each time it fired.

### `agents-updated`

Emitted whenever the global agent roster changes (spawned, renamed, killed). Signals the UI to refresh its list via `list_agents`. Also emitted once when startup restoration finishes and `agent_roster_restored` becomes `true`, so every window takes one refresh that the backend vouches for as complete.

## AgentConfig Provider Config

Provider-specific launch settings are nested under `provider_config` instead of
being authored as new top-level `AgentConfig` fields. The wire shape is an
internally tagged object whose `type` matches the selected top-level
`provider`:

```json
{
  "provider": "codex",
  "provider_config": {
    "type": "codex",
    "sandbox_mode": "workspace-write",
    "approval_policy": "never"
  }
}
```

Shared launch settings such as `model`, `include_directories`,
`system_include_directories`, `custom_args`, `debug`, and
`session_persistence` remain top-level. Legacy flat provider fields may still be
returned while reading older persisted state, but new spawn, clone, and explicit
config update requests should send the nested `provider_config` shape.

## 🛠️ Global Governance Contract

- **Stop All (Safety-First)**: Invokes `stop_all_triggers`. This affects background automation only.
- **Pause/Resume All**: Globally freezes or thaws the evaluation of cron and file-system triggers in the Heartbeat thread without aborting the background tasks themselves.

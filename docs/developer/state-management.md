# State Management in Wardian

Wardian uses a **Centralized, Thread-Safe Registry** model in the Rust backend to manage the complex lifecycles of multiple autonomous agents.

## 🏛️ AppState (The Global Registry)
Located in `src-tauri/src/state/app_state.rs`, the `AppState` is managed as a Tauri State (`tauri::State<AppState>`).

### Key Fields:
- **`agents: Mutex<HashMap<String, ActiveAgent>>`**: The core map of all active agent sessions. Protected by a `tokio::sync::Mutex` for safe async access.
- **`agent_order: Mutex<Vec<String>>`**: Maintains the visual order of agents in the UI roster and grid.
- **`input_senders: RwLock<HashMap<String, Sender<Vec<u8>>>>`**: A specialized, lightweight map for routing terminal input. Uses `std::sync::RwLock` to allow low-contention reads for direct text and binary PTY input commands.
- **`automation_triggers: Mutex<HashMap<String, Vec<JoinHandle<()>>>>`**: Tracks active background tasks (like Cron jobs) for each automation, allowing for surgical termination (Muting).
- **`terminal_sessions: Arc<TerminalSessionBroker>`**: Shares the broker handle
  that owns one actor per PTY runtime, including canonical geometry, runtime
  generation, lease epoch, ordered stream sequence, bounded parser/replay state,
  presentations, and feed consumers.
- **`workbench_io_lock: Arc<tokio::sync::Mutex<()>>`**: Serializes validated,
  compare-and-swap workbench load/save/reset operations against the two durable
  JSON files. Its owned guard stays with the blocking I/O worker until the
  operation finishes, including when the awaiting command is cancelled.
- **`conversation_archive: ConversationArchiveState`**: Owns per-agent archive
  serialization and durable provider-log acquisition cursors. The adjacent
  **`conversation_capture_policy_lock`** serializes global and per-agent logging
  boundaries before callers enter an archive's per-agent gate. A lifecycle
  boundary (New Session, fresh resume) registers with that gate and passes ahead
  of best-effort syncs, which poll and stand aside instead of queueing. The internal
  design record `docs/specs/2026-09-09-provider-log-forward-acquisition.md`
  defines the bounded cursor, continuity, and privacy contract.

### Process telemetry

Creating app state starts with an empty sampler. The first telemetry tick
discovers process relationships, then samples memory and CPU counters for the
application and tracked trees. The application total excludes agent trees.
The inventory refreshes after 30 seconds or a roster, PID or generation
change. Windows session marker discovery has a separate 60-second interval
and invalidates on session membership changes.

When a cached tree loses its last sampled process, one structural refresh
checks all such trees for surviving children before publishing Off. It shares
the original time budget and leaves Windows marker discovery on its own
schedule. On Windows a separate Tool Help snapshot must reach normal
exhaustion. Discovery must cover its PIDs and parent edges for current
trees and previously tracked processes, including reparented descendants.
Only confirmed exits outside these trees may be missing, since an unobserved
process could carry a session marker. An interrupted walk or unresolved
disagreement leaves liveness unknown and preserves
the previous inventory, status and last PID. A previously empty tree cannot
repeat a negative from cache.
The managed child must confirm the root PID before its first observed start
time can establish ownership. Unconfirmed or incomplete samples cannot
establish inactivity.

If a parent exits and the OS reparents a known descendant, the sampler keeps
the descendant with the same runtime while its PID and nonzero start time
still match. A child that starts and is reparented between scans can leave
no observed relationship to its original parent.

CPU is a delta between spaced samples of the same process, normalized across
logical processors. Windows reads cumulative process times directly to avoid
a system-wide CPU query per process. Memory and liveness can be available
before the first CPU interval. A display zero during warm-up or a cached
value during a gap cannot establish inactivity or authorize sleep.

The status pass waits up to three seconds. A slow collector retains its
permit until completion. Overlapping passes skip sampling, keep liveness
unknown and can reuse display values for the same runtime.

## 🤖 ActiveAgent (The Session Handle)
Located in `src-tauri/src/state/active_agent.rs`, this struct represents a single live or hibernating agent session.

### Physical Components:
- **`child_process`**: The actual PTY child process.
- **`pty_master`**: The master handle used for resizing and reading/writing to the terminal.
- **`job_object` (Windows only)**: Ensures that if Wardian crashes, all child processes are immediately cleaned up by the OS.

### Logical Components:
- **`output_buffer`**: A thread-safe string buffer that collects PTY output until the UI drains it.
- **`current_status`**: Real-time status indicator (e.g., "Off", "Idle", "Processing...", "Action Needed"). Live status changes should go through the backend status setter so duplicate observations do not emit duplicate UI events, watch events, or `last_status_at` updates.
- **`query_count`**: Tracks how many prompts have been sent to the agent in the current session.

## 📡 Data Flow
1. **Push**: Agent telemetry (CPU, Memory) is gathered in a background thread and pushed to the UI via the `agent-metrics` event every 5 seconds.
2. **Broker Ingest**: The PTY reader forwards bytes into the terminal-session
   actor. The actor updates its canonical parser and emits monotonically
   sequenced output alongside ordered geometry, ownership, and lifecycle events.
3. **Bounded Fan-Out**: One desktop consumer and independent authenticated
   remote consumers pull bounded event batches. Cursor gaps or generation
   changes return a recovery snapshot instead of accumulating per-view queues.
4. **Independent Presentations**: Each surface/card owns an xterm renderer and
   presentation state. Mirrors fit the owner's canonical grid locally; only the
   explicit lease owner may resize the PTY or send terminal input.
5. **Events**: JSON logs emitted by agents (e.g., via the Gemini CLI's `--output-format stream-json`) are intercepted in the PTY reader thread and emitted as `agent-json-event` for the UI to process.
6. **Startup Replay Boundary**: During app startup, provider log parsing may recover metadata such as query count, log path, resume session, and timestamps, but initial log replay must not create fresh status transitions. Inbox completions come only from live explicit provider turn-completed events with a canonical final assistant response; CLI `watch --until status:*` evidence comes from live transitions after hydration.

### Conversation archive recovery

Conversation archive publication is layered across raw provider observations,
`events.jsonl`, `sources.jsonl`, `conversation.jsonl`, and derived projections.
Recovery first replays durable raw observations in their stored order, restores
their exact artifact references and excerpts, and then admits new observations.
An exact provider observation can be retried idempotently; an ordinary
generated archive call has no stable request ID in the current API, so each
call is a new invocation after any recoverable older observation is restored.
The archive never binds an orphan to a later call by sequence number or matching
text.

If legacy data has ambiguous ownership, a missing generated identity or body,
or a truncated reconstruction payload, recovery fails closed for that archive
with a recoverable error. The failure must not consume unrelated future input.
Recovery repairs durable archive observations and their artifacts; it does not
repair historical user data or invent missing source identity.

The shared JSONL append helper opens the destination before encoding one record
and its newline into a byte buffer, then writes and explicitly flushes that row.
Serialization failure leaves existing rows intact. Memory grows with one encoded
record, including oversized records; it does not grow with the archive. Atomic
JSONL rewrites stream through an 8 KiB buffer, explicitly flush before the existing
file fsync, close the temporary file, and then replace the destination. A failed
encoding, write or flush must not be acknowledged as successful publication.

These helpers preserve serialization, row order and newline framing. They add no
append fsync, cursor transaction or archive ownership rule. Provider acquisition
still compares its expected cursor before archive publication and commits the
next cursor only after publication succeeds. Retries repair durable observations
and deduplicate them under the existing provenance rules.

During an append, the writer indexes the saved event IDs and aliases once for
that batch. A matching ID narrows the candidate rows. The existing session,
provider, event kind and source checks still establish ownership, and distinct
eligible rows for one event still fail closed. Only native-log and adopted
observations are eligible to refresh archived rows. Other observations still
follow ordinary admission and deduplication.

### Archive-backed Chat reads

Desktop and Remote Chat read the conversation archive directly. The per-agent
catalog and owned manifests bind the eligible conversation scope. An in-memory
index retains byte positions, row identity proofs and turn ranges. Recent,
Older and preview seek the framed event and narrative records they return.
Detail reads use the same ownership proof and an inline or owned artifact byte
position. The first read after restart rebuilds the index. An unfinished JSONL
frame stays unread until its newline commits it.

Cold reads keep SHA-256 proofs in binary and encode the original hexadecimal
pair when producing or checking a cursor or detail reference. On multicore
hosts a cold conversation with at least 256 records can scan its event and
narrative journals concurrently. One helper is available across the process.
Other readers continue serially without waiting for that helper. Both scans
must finish before matching identities, checking references and returning a page.
Remote loads the agent detail module on selection alongside the first request.
The current selection determines which transcript can render when the code arrives.

The archive writer records a reference-only receipt when it coalesces a
provider observation into an already archived delivered input. A narrative
reference without its own frame requires that exact same-record receipt.
Complete page readiness includes a bounded probe of declared artifacts.
Larger cohorts can return verified rows while reporting unverified history.
An exact archived tool invocation and result can provide a typed step with
separate bounded input and output. The ordinary body reference can page through
both fields.

Live incremental JSONL readers can wake ordinary background capture between
telemetry passes. Sources requiring full database scans keep their normal
cadence. A capacity-one channel per runtime coalesces bursts and keeps a pending
observation during capture. The worker verifies the same runtime, provider,
conversation, source and logging policy before publication. Telemetry still
owns periodic discovery and retry, including saved agents without live readers.

Chat reads do not capture, repair or write. Logging disabled preserves access
to previously authorized archived records within the same scope. Missing or
ambiguous proof is reported by the reader. Archive cursors rebind only when the
selected ownership scope and anchor record still match. A legacy projection
cursor or detail reference requires a fresh archive page.

### Offline legacy Chat verification

Legacy object data remains in place for inspection. Normal Chat does not
require the legacy object directory. This build exposes no app migration,
collection, quarantine or restore commands for this legacy store.

The offline `wardian-chat-cache-admin` binary verifies an explicitly supplied
copy without launching Tauri or constructing `AppState`. It requires an
existing absolute `--home` and a safe `--agent-id`. It is a separate workspace
crate because Tauri bundles every binary of the app package into releases. Build
it with the Rust cache launcher, then invoke it directly:

```bash
npm run rust:cache -- cargo build -p wardian-chat-cache-admin
<rust-cache-root>/launcher-targets/<repo-key>/<worktree-key>/debug/wardian-chat-cache-admin verify-archive --home <absolute-offline-copy> --agent-id <agent-id> --dry-run
```

PowerShell:

```powershell
$env:WARDIAN_RUST_CACHE_ROOT = '<absolute-rust-cache-root>'
npm run rust:cache -- cargo build -p wardian-chat-cache-admin
& '<rust-cache-root>\launcher-targets\<repo-key>\<worktree-key>\debug\wardian-chat-cache-admin.exe' verify-archive --home '<absolute-offline-copy>' --agent-id '<agent-id>' --dry-run
```

Verification compares measured legacy objects and owned archive payloads.
Its report keeps deletion blocked even when the measured subset matches.
The CLI rejects `--apply`.

## Startup restoration and configuration ownership

Rename, reorder, and worktree enable/assign/disable acquire the cross-process
agent roster barrier before locking the in-memory agent map and display order.
Admission attempts run on the blocking pool and retry asynchronously, so a
contended file lock cannot occupy the worker needed by the admitted writer.
Reorder, worktree updates, pause snapshots, and background Codex identity
publication capture current configuration after admission, release global
roster locks, and perform disk I/O on the blocking pool. The physical operation
owns the barrier and its caller's lifecycle context until completion, including
when the awaiting caller is cancelled. Background identity publication commits
the saved resume identity before updating memory under that same exclusion.
Pause preserves best-effort write errors; background publication returns a
write error without publishing the identity in memory.

These paths use the already-held barrier. Other roster paths can use a nonblocking
try/retry, releasing global locks before a contested wait. No roster path may
wait for the barrier while holding the agent map or order: that can deadlock
against a concurrent rename.

Runtime identity watchers also use admitted live-roster persistence. Delete
acquires the barrier before capturing its deletion snapshot and retains it
through strict filesystem publication, SQLite deletion and cache/map publication.
An owned continuation retains the per-agent lifecycle guard, exact persisted
lease acquisition and heartbeat after caller cancellation. The target's config
`Arc` identifies its incarnation; a stopped runtime generation is insufficient.
SQLite work runs on the blocking pool while its owned mutation gate remains
held through cache invalidation. A filesystem or database failure recaptures the
current live roster under the same barrier and verifies the same incarnation and
lease before compensation. Map/order/config locks are released before physical
I/O. Compensation never reuses a pre-admission or pre-delete snapshot.
This sequencing does not establish crash atomicity
between the filesystem and SQLite.

The conversation lease store comes before SQLite in the lock order: Pause
confirmation, hold release and Codex recovery write rows while they hold it.
A deletion transaction needs the opposite order, because it must check its lease
after it has waited for the SQLite writer. It therefore only tries the lease
store, renews its exact acquisition there, and keeps the store until the
transaction ends. If the store is busy, the transaction rolls back and releases
SQLite before the deletion repeats that transaction with all its checks. Never
wait for the lease store inside a SQLite transaction or a `get_db_conn` callback.

After both durable stores commit, local publication completes under the retained
lifecycle guard; a later heartbeat failure cannot leave a deleted incarnation
advertised in the live roster.

Startup restoration uses the same per-agent lifecycle gate as configuration
updates, pause, and resume. It claims the gate before selecting a saved config
for an unregistered agent or publishing its `Restoring` placeholder, and keeps
the claim through the final runtime or error publication. A current registered
agent takes precedence over an older startup snapshot.

An update submitted during restoration waits for that agent's publication, then
validates and persists its changes against the final agent. Success therefore
means the configuration remains current in memory and in
`<wardian-home>/settings/state.json`; a subsequent resume reads those settings.
Paused agents use the same boundary even though their restoration opens no PTY.
Provider startup never holds the global agents, order, or durable roster locks.

### Provider restore ownership across processes

Persisted `last_status = Headless` and `WARDIAN_SESSION_ID` by themselves do
not prove that a provider still owns a conversation. Startup derives headless
status from an unexpired `background_resume` or `background_fresh` conversation
lease. Lease reads used for recovery distinguish a missing lease file from an
unreadable or malformed file; ownership uncertainty withholds provider startup.

Immediately before an interactive provider process is created, Wardian
acquires a cross-process transition lease from the shared conversation lease
store. This rereads lease state under the lease-file lock, so a renewed or newly
acquired background lease blocks the spawn. The transition lease remains held
until provider readiness or a terminal startup status (`Error` or `Off`), and
renews while startup remains pending.

Wardian also scans current process metadata for the configured provider
invocation associated with the exact Wardian session marker or command-line
session identity. This scan is available on Windows, macOS, and Linux when the
OS exposes process arguments and environment. A positive match is only a
**possible provider candidate**: a tool process can inherit the marker and
launch the same provider CLI. It is not proof that Wardian launched or owns the
PID. Candidates withhold restore and are never automatically terminated;
lease expiry is never permission to kill a live process. An unrelated marked
descendant such as `python -m http.server`, or a shell/Node process that merely
mentions the provider name in an argument, does not qualify as a candidate.

If startup reports an existing provider candidate, inspect the reported PID,
executable, command line, and parent process. Stop it through its owning Wardian
instance or normal OS process controls only after confirming its role, then
restart Wardian to retry restoration. Process metadata visibility varies by
OS and permissions, so this scan is a conservative safeguard rather than a
complete cross-OS process identity mechanism. The shared lease store is the
cross-process exclusion mechanism for cooperating Wardian instances.

The deterministic regression in `src-tauri/src/startup_restore/tests.rs` holds
startup completion at a barrier while polling the real configuration command.
It covers paused and live publications without a provider process or timing
delay. Real provider acceptance remains a separate native check.

## Workbench State

The frontend Zustand workbench store is the single in-process writer for the
current `WorkbenchDocumentV1`. It does not use Zustand persistence middleware.
The pure command model validates the complete document before and after every
mutation; the navigation service adds registry resolution and transactional
close guards.

Rust owns durable persistence at
`<wardian-home>/settings/workbench.json` with a validated last-known-good
backup. The frontend proposes the next revision and sends the last acknowledged
revision plus an opaque token. Rust alone serializes and hashes the exact bytes.
Conflicts freeze saving without overwriting the local draft.

The document contains split/group/tab placement, bounded surface presentation
state, recently closed entries, and shell dimensions. It excludes agents,
automations, Inbox/library data, PTY contents, terminal leases, runtime geometry,
DOM focus, drag state, group zoom, credentials, and other recomputable or live
truth. See [Workbench Surfaces](./workbench-surfaces.md) for migration and
versioning rules.

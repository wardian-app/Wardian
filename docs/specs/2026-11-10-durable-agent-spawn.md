# Durable Agent Spawn

- **Status:** Source handoff; verification pending
- **Date:** 2026-11-10
- **Issue:** #1710
- **Scope:** Durable CLI spawn admission, operation observation, launch ownership, and recovery.

## Problem

The CLI's previous spawn request waited for the provider registration call to
finish. If the control exchange timed out after the app accepted the request,
the caller could not distinguish a lost reply from a rejected spawn. Retrying
could create a second agent. Startup recovery also had no durable record to
separate an interrupted launch from a saved agent that was safe to restore.

## Decision

Keep the existing `AgentSpawn` wire request for compatibility and add
`AgentSpawnAsync`, operation lookup, and bounded operation wait requests. The
CLI uses the new protocol for both synchronous and `--async` spawn. The normal
command still renders the registered agent using its existing field-selection
options. An older app's rejection is reported as `unsupported_version`; the
CLI never falls back to the old request after an uncertain exchange.

The CLI generates or validates a UUID operation key before sending. A generated
key is durably written to a private, minimal receipt before the request reaches
the app. The canonical typed spawn request is hashed and bound to that key.
Exact retries return the original operation and planned Wardian UUID; changing
the request under the same key conflicts. Observer settings such as `--async`
and wait timeout do not affect the request hash.

A queued exact retry schedules the same fenced operation after a transient
claim failure. One observer deadline covers the database lookup and current
identity evidence, including lifecycle and roster contention. Expiration leaves
the worker running and returns a timeout or unavailable observation.

## Durable ledger and admission

`state.db` owns the operation ledger and name claims. Admission uses one short
immediate transaction to write the canonical request, payload hash, planned
Wardian identity, any manual provider identity, resolved name claim, timestamps,
and `queued` state. It checks exact-key deduplication before enforcing capacity.
The initial bounds are two active workers and 64 queued operations.

OpenCode and Antigravity may discover their first native session after
registration. A separate immutable receipt records that first binding after
the watcher proves its current config and runtime generation. An exact saved
restore can admit the pending first discovery; a fresh-session replacement
cannot inherit the original operation's unassigned identity.

Queued intent is not a saved roster entry and does not appear as a fake live
agent. A worker claims the operation with an attempt UUID, prepares the config,
then changes the state to `launching` immediately before entering bootstrap or
registration. Preparation and provider work run outside database and roster
locks. Provider-derived identity is recorded before subsequent launch steps.

The operation states are:

- `queued`: admitted, not yet claimed by a worker;
- `preparing`: a worker owns the attempt, with no provider start authorized;
- `launching`: the provider bootstrap or registration boundary may have begun;
- `registered`: the exact planned incarnation was published and any required
  Codex attachment completed;
- `failed`: pre-launch validation failed, or an operator abandoned the exact
  attempt after verifying there was no provider effect;
- `outcome_unknown`: launch or cleanup could not be proven; replay is disabled.

`registered` records historical success. Restore creates a new runtime from the
normal saved roster and never reconstructs one from the operation ledger. It
does not assert prompt, authentication, model, or provider-input readiness.

## Name ownership and startup recovery

Name arbitration uses owner-checked durable claims across async admission,
legacy spawn, rename, clone, final registration, and removal. Claims remain held
through uncertain launch outcomes. Exact operation retries do not allocate a
second name or identity.

Legacy spawn, clone, and rename also retain an exact attempt-to-agent
association with purpose, previous/new name, and a pre-effect phase. The adapter
reserves the name and inserts that association in one transaction, before effects.
records completed publication only after the actual JSON roster and required
completion agree under the current-incarnation guard. Ownership finalization
is an idempotent transaction. Rename promotion and previous owned-name release
commit together. A post-publication storage failure returns an agent/attempt
correlated ownership-pending disposition and preserves the published agent.

The exclusive-owner startup hook reconciles completed attempts against both
the actual saved roster and SQLite. This repair changes ownership metadata.
Provider readiness and uncertain operation outcomes retain their existing
evidence requirements. Missing/mixed publication or completion evidence keeps
the attempt bound and excludes restore. Definitely unstarted attempts can
release only their own reservation after checking the durable stores.

Removal selects ordinary compensation or a pending legacy attempt once, before
changing JSON. Ordinary removal keeps the exact stopped live incarnation through
the SQL result. On failure, fresh lifecycle ownership and Arc/generation checks
precede compensation from the current live roster. A changed owner prevents
compensation and deletion.

Only the absolute latest eligible pending legacy association selects bound
removal. Its existing attempt ID, sequence, and agent ID form the deletion ticket.
Private nullable `removal_state` and typed `removal_binding_json` bind the actual
database and saved-config identity, runtime generation, filesystem profile
identity, covered claims, and joined closure receipt. No new public protocol or
deletion worker is introduced. A CAS intent precedes JSON removal. Once absent,
the roster is never reconstructed for that ticket.

After owned process closure, a separate short transaction seals `closure_proved`.
The final transaction checks the latest ticket (including terminal attempts),
actual JSON absence, database/profile identity, fresh ownership, and covered
claims before deleting the agent and marking the ticket `done`. Foreign claims,
uncertain operation claims, and attempts outside the closure coverage retain
their owner links. A DELETE abort retains the sealed proof, row, claims, and
profile. Intent without sealed closure remains pending, even if the config says
Off or an old PID is absent.

The existing delete entry accepts the exact agent UUID after live removal.
A new lifecycle owner can finish only sealed metadata, with the same checks and
no replacement owner. A done receipt makes a lost reply idempotent. Exclusive-home
startup runs this repair before ordinary name finalization and restore. Present
or mixed JSON, changed profile/database ownership, unsealed closure, or uncovered
uncertainty permits no automatic deletion, provider launch, or roster replay.

After the app wins exclusive home and endpoint ownership, it converts
interrupted `preparing` and `launching` operations to `outcome_unknown`, then
queues never-started work before control service startup and saved-roster
restore. Both the initial restore publication and the actual restore spawn
check the ledger. Queued, preparing, launching, and unknown planned Wardian
IDs are excluded. A registered ledger row does not create a roster entry if the
saved roster is absent or incompatible.

Before checking restore exclusion, exclusive startup can finalize an ordinary
Codex `launch_outcome_unconfirmed` attempt from durable attachment evidence.
The unique saved identity and SQLite summary must match the prepared attempt,
which must still own its name claim. The matching native binding must have been
recorded during that attempt, and the exact rollout must exist in its captured
projection. An orderly shutdown can overwrite the binding with a later
withdrawal. That case requires a completed turn on the exact rollout between
the unconfirmed result and withdrawal. A replacement journal or conflicting
conversation lease retains quarantine. The same proof is accepted by
`finalize-registered` for an off
agent. It commits metadata and a distinct historical-attachment audit without
claiming a current runtime generation. Manual finalization makes a skipped
agent addressable while leaving it off. Startup proceeds through ordinary
restore after finalization. Guarded launches retain their separate lease and
live-activation requirements.

An explicit Codex abandonment can resolve an unknown attempt without launching
another one. It binds the operator confirmation and the provider-store check to
the operation, current attempt and exact native session. If the session ID was
never allocated, abandonment requires an existing exclusive-startup witness of
the pre-launch boundary. The desktop owns the
lifecycle and roster boundaries while it checks for live owners and positive
provider evidence. A successful abandonment records an audit receipt, marks the
operation failed, hides the matching unregistered summaries and releases only
the operation's name claim. The saved roster is written before the SQLite
commit. If that commit fails, the claim stays reserved and an identical request
can finish with the saved entry already absent. The provider and conversation
files are preserved.

The worker marks a fully prepared Codex attempt when it persists its launch
descriptor. Exclusive startup can seal an exact preparation witness while
that attempt is still `preparing`. Startup writes the witness and quarantines
the operation in the same transaction. The witness establishes the old
attempt's pre-effect boundary. Launch still requires separate vacancy and
ownership evidence spanning bootstrap and registration. Explicit recovery
claims one new unqueued attempt and records the effective model and original
attempt in the same transaction. Status and wait expose the current attempt ID.
An identical request for a committed acceptance returns its audit receipt before
worker admission. The same lifecycle acquisition covers local
rollout materialization and is retargeted by provisional registration. Recovery
renews the exact acquisition through detached owner preparation and verifies it
at rollout materialization and provider start. The readiness watcher renews the
acquisition before acknowledging handoff. Recovery bootstrap uses local
materialization only. Startup never queues work from a witness or replays an
interrupted recovery attempt.

After handoff the watcher signals lease loss to provisional attachment. The
broker checks the exact acquisition for the attachment writes and when it
publishes the verified native binding and capabilities. The ledger checks the
same acquisition and native identity through the registration and name-claim
commit. The watcher renews the acquisition until activation qualifies the exact
current runtime and input owner. Only that activation publishes input readiness,
Idle status, and the captured PID. Activation also disarms captured cleanup and
permits the watcher to release. A failed registration leaves the accepted attempt
consumed and quarantined. Failed activation after commit preserves the registered
operation and saved identity. Cleanup starts the retained TUI stop before waiting
for the lifecycle lock and disposes the exact daemon after the TUI joins. A failed
join retains both for explicit retry. Failure retains the acquisition until expiry.

## First Codex registration

A new agent's private Codex home indexes the entire shared history before Codex
opens its socket. The time this takes depends on the user's history, so a fixed
limit can end a healthy launch and leave an operation that cannot be replayed.

An operation in `launching` therefore has no socket deadline. Elapsed time, index
checkpoints, CPU and I/O are diagnostics. None of them proves readiness, a stall,
or that a retry is safe. Resume, restart, restore and clone keep their bounded
limits. The worker renews the exact provider lease while it waits, and losing
that acquisition cancels the start.

`spawn-cancel` names the operation and its current attempt. Each attempt has at
most one durable startup decision:

- Cancellation writes its decision before it signals any process.
- Publication claims its decision before the runtime first enters the roster.
  That precedes provisional persistence, the native thread binding and the final
  registration commit.

Whichever is written first wins. If publication won, the command reports it and
the user pauses the agent. A cancelled attempt cannot begin another process,
publish its native owner or enter the roster.

Closure needs positive evidence. An attempt records each process tree before
creating it. The code that joins the app-server Job Object and the terminal Job
Object records their exit. The operation reports `processes_joined` only when the
launch has ended and every recorded tree was joined, or `no_start` when none was
recorded. A missing broker slot, a dropped future or a closed observer is not
evidence, and the decision then stays `requested`. An app exit in that state
leaves it `requested` permanently. Platforms without Job Objects join the
app-server's process group, but cannot prove that the terminal's tree exited. An
attempt that reached its terminal therefore stays `requested` there.

A cancelled operation still ends in `outcome_unknown` and keeps its name claim.
Cancellation does not authorize replay or release.

## Codex launch authority

The worker selects current Codex policy and provider source during `preparing`,
so changes made while work waits in the queue apply to that launch. It captures
the Wardian home, effective sandbox/approval/trust policy, canonical upstream
home and explicit/unset selection, plus non-secret fingerprints for shell
policy, upstream `config.toml`, `auth.json`, `cap_sid`, and selected API-key
environment values. Only hashes and source descriptors are stored in the
private operation row; credential contents are not persisted.

The ephemeral launch context retains the bounded config and credential bytes
from the same reads that produced those fingerprints. Projection uses those
bytes. Descriptor serialization and debug output omit their contents. Malformed
config or auth documents fail during preparation. Each external start still
revalidates the current source and policy before proceeding.

The selected policy and upstream path flow through bootstrap arguments,
projection, shared Codex owner startup, and TUI launch. Each external start
revalidates the selected policy and source fingerprints immediately before the
OS start. A changed, malformed, or unreadable source fails closed. Projection
reads the selected source directly and cannot reload a different `CODEX_HOME`
or replace a read error with permissive defaults.

The authorization boundary is the final successful revalidation before the OS
starts the process. Wardian locks do not control external writers, so a change
after that boundary applies to future launches rather than revoking a process
that has already started.

## Bootstrap process ownership

An ordinary durable Codex launch uses the selected upstream's shared active and
archived session projection. Wardian holds the profile preparation gate from
projection through its draft rollout write. The junctions or links keep later
upstream additions visible to the same profile. A failed draft write in that
attempt leaves its outcome for reconciliation and starts no executable fallback.

After bootstrap may have run, a metadata-only rollout or a private directory
created later supplies no recovery authority. Shared history can grow even when
the upstream was empty at preparation. These attempts remain held unless an
existing recovery route can prove the required registration. `launch-if-absent`
still requires the durable pre-effect witness.

Codex session bootstrap retains the owned child and drains stdout and stderr
concurrently with bounded retained output. One monotonic 60-second work budget
covers parsing, stream EOF, and child completion. A completion marker alone
does not complete bootstrap. Cleanup has a separate bounded budget and records
the observed child PID, exit status, stream EOF, and containment result in the
private operation ledger. Observer disconnect does not cancel the worker.

Each executable Codex fallback has an exclusively created attempt home. Its
configuration and credential leaves come from that attempt's selected context;
workers never share a workspace bootstrap projection.
After verified process closure, each attempt's config and credential leaves are
retired; uncertain cleanup retains them for inspection. Windows retains a
kill-on-close Job Object through stream closure and child exit. Executable
bootstrap fails before process start on platforms without retained containment.
The local Codex rollout path remains available on those platforms.

Bootstrap tests use controlled local fixtures and do not launch a provider or
use account credentials.

## Downgrade and operational limits

The additive schema is not downgrade-safe while unresolved operation-owned
claims or planned identities remain. An older app does not honor those claims
or restore exclusions and may collide with or restore an interrupted launch.
Resolve or manually reconcile queued, launching, and outcome-unknown operations
before downgrading. No automatic replay or roster reconstruction is permitted.

This work does not change Chat, Serve, trust authorization, introduce a daemon
or HTTP endpoint, or deploy/replace a live application. Full build and test
verification, independent local review, issue-linked publication, and hosted
CI remain later delivery gates.

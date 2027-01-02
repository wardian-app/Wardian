# Native orchestration delivery

Wardian peer messaging uses the canonical information, task and reply
operations described in [agent messaging tools](./agent-messaging-tools.md).
Native provider connections are delivery mechanisms behind that service.

An attached Codex session uses its generation-bound app-server connection.
Previously stored informational messages enter through `thread/inject_items`
as context only. A newly admitted informational message starts an idle turn
with a `wardian_inbox_delivery` item; it creates no task or reply obligation.
Tasks use `turn/start` with structured host context. None of these operations
uses the terminal composer. Candidate adapter capabilities alone do not
establish that a given session has a negotiated native delivery connection.

Start an accountable request with a caller-owned idempotency key:

```sh
wardian message followup <agent-name-or-uuid> "Review the change" \
  --idempotency-key <stable-request-key>
```

PowerShell:

```powershell
wardian message followup <agent-name-or-uuid> "Review the change" `
  --idempotency-key <stable-request-key>
```

Use `wardian message send` to admit an informational message. New messages
automatically wake an idle recipient when its original conversation and a
provider receipt route are available. They create no task or reply obligation.
Messages stored before wake eligibility was recorded remain context-only and
are never replayed as startup wakes. The agent-facing receive and wait commands are retired; actionable
replies resume the requester's original provider conversation automatically. Use
`wardian message reply` to complete a canonical task. Interruption is explicit
through `wardian message interrupt`; a correction message does not imply it.

Inspect session capabilities and retained native-delivery evidence:

```sh
wardian delivery show <interaction-id>
wardian delivery capabilities <agent-name-or-uuid>
```

When an Off agent's native transport is unavailable before submission (an
OpenCode HTTP owner and a Pi TUI bridge both need a live agent), the message is
delivered by a headless provider process and the native record ends as
`failed_before_submit`, with a detail naming that fallback.

Historical native-delivery evidence is distinct from a canonical task receipt.
Never automatically retry uncertain submission. A task is complete only when
its authorized recipient records a correlated reply; native acceptance and
terminal status do not establish completion.

Provider and provider-session identifiers in capability or evidence output are
diagnostics. Address all operations with Wardian agent UUIDs or names and
Wardian interaction IDs.

Cold Codex owner startup prepares the complete private home before launching the
daemon. Home preparation runs on a bounded blocking worker and shares the
original preparation deadline with the wait for the previous owner. Stop can
cancel startup while filesystem work is in progress. That work retains its
preparation turn and worker slot until it returns. Replacement startup waits
for the turn before reusing the home.

The owner checks cancellation and the preparation deadline again at process
creation. For queued background Codex delivery, the admission journal and
original delivery deadline own the pre-bind wait. Checkpoint age, a missing
sample, and an in-flight read describe the wait. The owned child may still bind
after a gap in observed progress. Proxy negotiation and post-bind initialization
have separate budgets within the original delivery deadline. Exact private-home
initialization and thread binding precede provider input.

The native delivery ledger records the interaction as queued before the owned
desktop worker begins startup. The worker owns the execution guard and the
conversation lease through retirement, including after a caller disconnects.
Before spawning, the worker binds a standalone attempt to the same acquisition.
That attempt records possible process creation and verified closure separately
from native queue admission and provider submission. A suspension setup failure
keeps the child and Job under the worker's ownership until the exact join.
Only one queued record can enter dispatch for its generation. Explicit receipt
observers can keep waiting for provider evidence. Stop, withdrawal, expiry, and
failure before submission settle the same operation. The registered owner's
native binding and saved conversation publication both check the captured
lifecycle revision at commit. A durable Pause wins those checks even before
the local cancellation signal arrives. On Windows, the captured Job and child
must be verified closed before lease release or replacement.
Delayed startup cannot select a fallback. Cold catalog latency is tracked
separately in [#1214](https://github.com/wardian-app/Wardian/issues/1214).

## Host provider-start admission

The desktop host owns provider-start capacity for its Wardian home. The durable
admission ledger belongs to that home. The local owner CLI reads the ledger,
replaces policy, and records cancellation requests. Provider implementations
keep authority over process ownership, acceptance, and closure.

Reserve capacity before taking a conversation lease. Once selected, try the
lease and lifecycle gate without waiting. On contention, return capacity and
park with the same request key and arrival age. Keep the shared headless
execution guard around actual work to exclude destructive workspace mutations.
Automation Skip and Fail settle immediately when their start cannot be admitted.
Waiting policies keep the original pre-effect deadline across reattachment.
Check transport, identity, intent, workspace, authority, and cancellation at
the actual start boundary. A native-to-headless fallback can proceed only on
proof that the abandoned route could have no effect.

The ledger distinguishes pending, reserved, submitted, and unknown attempts.
Persist submission intent before a provider effect. On host restart, reattach
a pre-effect request under its original key and deadline. When the caller
omits a deadline, the ledger bounds recovery to five minutes from the original
enrolment. Owner rotation spans projects, and project rotation orders requests
within an owner. If a required workspace measurement is unavailable, the host
refuses that start and leaves healthy candidates eligible.

A registered invocation has an exact dispatch attempt before capacity can claim
its conversation. Direct messages use the interaction and recipient. Queued
tasks must still be the same pending task when the host claims their delivery.
After acquiring the conversation, the host commits the reservation ordinal
against that dispatch attempt. The provider effect has its own conditional
journal transition under the capacity cancellation gate.

The exact headless child or native owner keeps the submitted capacity and lease
through verified process closure and publication of any retained conversation
identity. Pause and owner cancellation address that attempt. Restart can finish
accounting for recorded exact closure. It can also fence a prepared start when
the journals and exact lease establish its pre-effect state. A start that never
received a reservation can reattach under a new attempt. Expiry, cancellation
requests, and generic delivery failures provide
no closure proof. Closure releases the capacity once. The estimate remains in
the provider budget window, and terminal keys remain available for duplicate
detection.

An automation run keys each provider start to the node, its durable enclosing
loop iteration, and the prompt phase. Resuming the same visit keeps its
admission record. An interrupted visit with no admission record remains held.
A later loop visit or decision repair prompt has its own record. A temporary
worker uses the same process
containment for closure as a registered one-shot worker. Its provider outcome
can still be uncertain after the process closes.

Automatic dispatch uses durable claim ownership. If a native connection is
unavailable, an existing idle surface route is used only with a provider turn
receipt. An uncertain submission is never replayed through another route.
Background execution uses the canonical task's recorded ownership and provider
lifecycle. Older non-Codex information is carried only into a later
Wardian-managed prompt; this does not wrap direct TUI user-started input.

Validation uses an isolated Wardian home, browser profile, and matching packaged
runtime. Record the actual provider/session binding, task claim, native
acceptance and correlated reply. For Codex, require successful information/task
delivery with terminal writes disabled in the test. Preserve failed or uncertain
attempts; do not replace their evidence with a later run's result.

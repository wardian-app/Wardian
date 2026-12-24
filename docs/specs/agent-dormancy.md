# Durable agent pause and policy dormancy

The lifecycle record stores the latest operator intent and a monotonic revision.
Runtime observations and the roster's existing `is_off` field can lag the record.
Registered admission checks the durable revision when work queues, when it
dispatches, and before a provider write or process start. Legacy agents keep
their existing activation policy. A deliberate Pause excludes automatic starts.

An explicit Pause records stop requests for the exact registered attempts that
could still have a provider effect, in the same transaction as the intent.
Headless and native Codex owners observe those requests even if the Pause
caller disconnects. An attempt stays unresolved until its own closure is
verified. A refused write before I/O and an unconfirmed write after crossing
the boundary retain distinct receipts.

Automatic policy sleep is disconnected during the admission rollout. Agent
Configuration can save the idle threshold. The future opt-in policy needs continuous positive
idle observations, no unsettled input or decision, and an exact restorable native
owner. The initial qualification requires the private Codex owner and a
launch-contained terminal with verified whole-tree stop support on Windows.
Ordinary provider or platform combinations without that evidence continue to
run. Agent Configuration reports the current eligibility evidence.

The terminal actor admits an editable Chat presentation before input can begin.
A clean detach releases the exact presentation claim. Remote claims survive
desktop restart and are scoped to the authenticated device, editor, agent, and
terminal generation. A disconnected or stale dirty editor retains its claim.
The durable policy stop cannot commit with an unresolved remote draft or
interaction. A lost terminal write receipt also blocks automatic retirement.

The policy stop retains explicit Active intent and records the captured host,
terminal generation, and exact restore binding. Once the terminal actor commits
the record and seals admission, the retained lifecycle worker owns retirement
through caller cancellation. Verified exit is persisted before releasing the
bound previous-owner hold. Startup restores the Dormant or Stop unconfirmed
projection from that revision. Resuming a dormant agent requires the captured
conversation and saved settings to match. A pending or uncertain prior delivery
retains its own identity and is never implicitly replayed by restoration.

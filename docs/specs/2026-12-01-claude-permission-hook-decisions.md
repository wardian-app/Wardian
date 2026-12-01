# Request-bound decisions for interactive Claude approvals

Status: proposed for [#1906](https://github.com/wardian-app/Wardian/issues/1906).
Related work: [#1905 exact request display](https://github.com/wardian-app/Wardian/issues/1905)
and [#1752 Chat turn presentation](./2026-11-19-chat-turn-presentation.md).

## Decision

Use Claude Code’s `PermissionRequest` command hook to answer supported
interactive tool requests from Desktop Chat and authenticated Remote Chat. The
desktop runtime owns a single-use response slot for each waiting hook invocation.
The slot accepts **Allow once**, **Deny** with optional feedback, or **Continue in
terminal**. Claude owns policy evaluation and tool execution. The terminal
remains the place for persistent permissions and unsupported prompts.

Start with an opt-in on supported Claude versions and operating systems, covering
ordinary `Bash` requests whose effective mode is `default`. Widen coverage only
after validating each additional request family and mode. This spec leaves
background/headless approval policy, workspace trust, plan approval, and
elicitation with their existing owners.

## Evidence and alternatives

Wardian already installs the interactive hook from
[`manager/spawn.rs`](../../src-tauri/src/manager/spawn.rs) using
[`ensure_claude_permission_hook`](../../src-tauri/src/utils/fs.rs). The helper
appends to `<agent-home>/claude/permission-requests.jsonl`. The launch watcher
reads the log and updates permission-wait status. The current Chat row presents
parsed terminal choices and submits a string to the terminal input path.
[`AgentChatView`](../../src/features/grid/AgentChatView.tsx) and
[`RemoteAgentDetailView`](../../src/features/remote/RemoteAgentDetailView.tsx)
send that string through their ordinary prompt path.
#1905 improves request display. A captured event can outlive the decision and
cannot prove a hook is waiting. Headless Claude has a separate `can_use_tool`
request and `control_response` path in [`native_broker.rs`](../../src-tauri/src/delivery/native_broker.rs).

Claude’s hook exposes the tool input, native session and effective permission
mode. It omits `tool_use_id`. Its `permission_suggestions` describe possible
policy changes, which can differ from the actual menu. The command hook can
return allow or deny as structured output. Exit zero with empty stdout leaves
the request to Claude’s normal permission flow. A timeout or failed launch can
behave differently from a clean abstention, especially on Windows. See the
[Claude Code hook contract](https://code.claude.com/docs/en/hooks#permissionrequest)
and [permission precedence](https://code.claude.com/docs/en/permissions#precedence-among-rules-hooks-and-mods).

t3code’s [Claude adapter](https://github.com/pingdotgg/t3code/blob/abf106f196a3d3ef1d244a9f9f0e52ff95e17c2e/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts)
uses `canUseTool`, a native tool-use ID and callback cancellation. Its
[approval row](https://github.com/pingdotgg/t3code/blob/d5d5c17ecb1c7289dc50a6ac602197560e8668bf/apps/web/src/components/chat/TimelinePendingApprovalRow.tsx)
receives the request’s options and live response capability. Adopt the
request-scoped capability and terminal-state behavior. The command hook needs
its own invocation identity and cannot inherit the SDK’s cancellation signal.

Screen checks can reduce the chances of sending a stale key. They leave the
check and write on opposite sides of a terminal race. A decision file would
require polling, identity fencing and cleanup to handle crashes and stale
answers. A local connection gives the waiting invocation a return channel with
disconnect notification and keeps approval authority in memory. Migrating the
interactive runtime to the Agent SDK would also solve request binding, at the
cost of replacing the existing Claude terminal integration. Choose the local
hook connection for this scope.

## Rendezvous and ownership

1. At interactive launch, Wardian provisions a generation-bound registration
   credential for the managed hook and records the owning provider process.
   Reuse the local transport conventions in [`control.rs`](../../src-tauri/src/control.rs)
   for a named pipe on Windows and a private Unix socket elsewhere. Give this
   protocol a bounded, cancellation-aware wait independently of ordinary control
   RPCs. It must never listen on the network or through the Remote gateway.
2. The command hook reads the complete input from stdin, preserves #1905’s
   observation record, and registers a single invocation over a fresh local
   connection. The server verifies the current agent, runtime incarnation,
   provider process identity and native session binding. Bind registration to the
   launched hook and verify local peer provenance with supported OS evidence.
   Credentials belong in the launch channel, outside the workspace, argv, logs
   and client DTOs. A provider-supplied PID, session ID or path alone is
   insufficient. Use an app-owned helper and the provider’s supported direct
   process invocation. Keep tool input out of shell command strings. This
   protects against stale and cross-runtime replies within Wardian’s trust
   model. A compromised same-user runtime is outside that isolation boundary.
3. The server allocates an opaque `request_id` for the invocation and holds the
   exact displayed request, its allowed actions and its connection in a bounded
   live registry. Two identical tool inputs have separate slots. Native
   thread/session identity is context for the binding. The private connection
   provides the only route back to the invocation. Keep any display record
   usable independently when the connection ends. Show the effective working
   directory when it affects what the request will do.
4. Admit a wait only when the request is eligible and a compatible Chat client
   with current decision authority is actively subscribed to the exact owning
   conversation. Without such a responder, return to Claude immediately. Start
   with at most 1 second for local
   registration, a 30-second maximum from helper entry for Wardian’s decision
   window, and a Claude hook timeout of 40 seconds. Registration consumes the
   window. Use monotonic deadlines on both sides with a conservative remaining
   budget and time reserved for reply and exit. Reconnects and additional viewers
   never extend the deadline. Reevaluate eligibility on disconnect, subscription
   expiry and grant change. Release the wait when the last eligible responder
   leaves or loses authority, even if read-only observers remain. Closing one
   view still leaves a request available to any other eligible responder.
5. Keep the connection open only for this invocation and its reply. Do not hold
   lifecycle, roster or PTY locks while waiting. Cap registered waiters per
   runtime and globally, frame sizes, feedback size and retained receipts.
   Unknown bindings, overload, malformed input or broker failure abstain and
   preserve the normal provider flow. Use a short connection/read budget for
   missing or wedged brokers. Treat an oversize request that cannot be faithfully
   presented as terminal-only.

## Response and liveness contract

Desktop and Remote submit the same logical operation
`resolve_approval(agent_id, request_id, action, feedback?, submission_id)`.
The desktop owner authenticates the actor, checks control permission for the
target, and verifies the live request and allowed action. `request_id` is an
identifier. It grants no permission. The caller cannot supply tool input,
permission rules, a hook destination or a terminal response string.

The broker’s validated claim is the decision commit point. Serialize it with
expiry, loss of the last eligible responder, disconnect and lifecycle
invalidation under the exact runtime and conversation. Recheck those conditions
and actor authority at commit. Only the original connection can receive the
committed decision. If invalidation or terminal release wins first, retire the
slot without issuing decision bytes. If the claim wins, the old invocation owns
the decision. Connection closure cannot revoke a reply already in flight.

Lifecycle retirement must account for a committed response before declaring the
handoff complete. Close admission for that retiring runtime and release its
uncommitted slots. Treat any committed response as an already-authorized
old-runtime action. Pause or
replacement can use verified termination of the exact runtime and its hook
process. An operation that leaves the old runtime alive, such as a staged Clear,
must await proof that the hook abstained or that the resulting provider action
settled before committing the conversation boundary. Use a bounded, cancelable
wait outside lifecycle locks. If proof is unavailable, report the pending or
unknown decision and defer that boundary. Never report terminal release or
revocation for a committed decision based on closure alone. There is no replay
or transfer to a successor.

Exceeding the deadline, hook or provider exit, cancellation, pause/replacement,
or conversation switch or clear ends the ability to choose a new decision. The
helper must abstain if its own deadline expires before it emits output. Provider
interrupt behavior, exact hook-process cancellation and lifecycle settlement
are release gates. A helper reporting a successful stdout write establishes
delivery to the provider channel. Provider evidence establishes tool outcome.

| State | UI and server behavior |
| --- | --- |
| Waiting | Show the supported actions and the decision deadline. Authority comes from the broker’s live slot. |
| Reply committed | Disable buttons immediately. A concurrent conflicting submission receives an already-resolved result. The server cannot promise delivery or revocation. |
| Reply sent | The helper reports successful output for this invocation. Show the submitted decision. Tool execution still depends on Claude’s policy and subsequent events. |
| Released to terminal | Expiry or explicit release wins before decision commit. Retire the slot before the helper exits zero without a decision. Tell the user to check Claude’s terminal. This state does not assert that a terminal prompt rendered. |
| Unavailable | Hook or runtime ended or binding was lost. The historical row stays inert. If delivery is uncertain, show an unknown outcome and never retry the decision against a different invocation. |

Allow once emits the documented `PermissionRequest` decision with
`behavior: "allow"`. Deny emits `behavior: "deny"` and the bounded optional
`message`. The helper writes exactly one JSON value and exits zero for a
decision. It leaves `updatedInput`, `updatedPermissions` and `interrupt`
unset. Clean abstention emits no decision. Diagnostics stay out of stdout.
There is no durable decision command, filesystem reply, or fallback keystroke
from either Chat client. For the same authorized actor and request, a retry
with the same submission ID and payload can read an existing bounded receipt.
It may never perform the effect again. Reusing a submission ID with different
content conflicts. After a desktop restart or receipt expiry, answers to old
IDs return unavailable.

For providers or launch modes with no decision hook, #1905 can still supply
display data. Terminal-only Claude approvals display instructions to answer in
the terminal. An eventual answer there cannot reopen the retired hook slot.
Attribute a terminal disposition only when provider evidence binds it to the
exact request. Otherwise keep the display at released or unavailable.

Old Chat clients send approval choices through ordinary prompt submission, so
the server cannot identify an old approval by inspecting the submitted text.
Before enabling the bridge for an agent, require the versioned Chat input
contract on Desktop and Remote. Reject old, untyped Chat sends to that agent
with a refresh-required response. Keep the gate through hook release, runtime
replacement and bridge disablement so stale clients cannot regain the key path.
Route versioned Chat prompts through normal prompt-readiness
admission so a composer send cannot become a permission response. Preserve
explicit terminal operation on a clearly separate route. If a legacy endpoint
shares both uses, separate them before enabling the bridge. Client-side hiding
alone cannot enforce this boundary.

## Policy, turn presentation and Remote

- Preserve Claude’s normal rules, managed settings, sandbox behavior and other
  installed hooks. Validate coexistence before enabling the feature. If a
  conflicting hook, policy, unsupported version or ambiguous origin prevents
  correct routing, abstain. Do not install a broader hook to manufacture requests
  when permission mode bypasses the prompt. `plan`, `auto`, `acceptEdits`,
  `dontAsk`, bypass and unknown modes stay terminal-owned when they prompt.
  Exclude `ExitPlanMode`, `AskUserQuestion`, sandbox network prompts, agent-only
  requests and other dialogs requiring altered input or a separate answer
  protocol. Preserve headless stream-JSON behavior even when it emits a hook log.
- Leave **Always allow**, session rules and mode switching to Claude’s terminal.
  `updatedPermissions` could change settings or session mode. Revisit delegation
  only with a provider-backed choice that proves the rule, destination, scope and
  managed-policy constraints at decision time. Suggestions alone cannot qualify.
- #1905 owns exact request rendering and its truncation disclosure. The live
  projection attaches the broker-issued ID and state to that presentation.
  #1752 owns placement beneath the collapsed turn summary. Use one stable row
  per request, associate the owning step only when evidence proves the link,
  and use a turn-level approval row when the step is unknown. A weak PTY or
  transcript match must never bind authority to another tool call. Transition
  the same row in place and preserve focus. Retire controls on a broker terminal
  state or an absent live capability on reconnect or history. Apply the same
  view on Desktop and Remote without tying Chat rendering or archive paging to
  the hook wait. Publish structured
  permission-wait status with the slot. Retiring it clears only that request’s
  contribution to Action Needed and preserves other current actions.
- Remote uses its existing authenticated, authorized boundary plus an explicit
  typed approval operation. Recheck agent control permission and origin/session
  authority at response admission. Read-only clients can see status within
  their existing Chat scope and cannot answer. Honor existing logging and
  visibility policy when projecting request content. Subscription updates or
  a fresh read report the authoritative state after reconnect. Offline or older
  clients never queue decisions, use the raw terminal-input API as a fallback,
  or reconnect to a hook pipe. The hook releases promptly when no supported
  viewer exists. History and telemetry may retain permitted redacted metadata,
  never credentials, decision authority or unconditional raw input copies.

## Acceptance and rollout

Keep the existing observation-only path for incompatible deployments. Disable
new registrations and drain pending slots to abstention on rollback. Prove the
normal operating paths below with the real approved Claude versions before
enabling the feature by default. Fixtures can verify the broker and UI without
establishing Claude’s interpretation of hook output.

| Surface | Required evidence |
| --- | --- |
| Broker and helper | Equal payloads with distinct IDs, wrong agent/session/generation, simultaneous Desktop and Remote answers, deadline and cancellation races, helper or app crash, and lost response plus retry. Park the helper after reply receipt and before stdout. Exercise both orders of claim versus Pause, Clear and terminal release, including bounded deferral when settlement is unknown. In each case, at most one decision for the exact invocation and zero PTY writes. Prove caps and that Stop remains responsive while a hook waits. |
| Real interactive Claude | Allow once runs the exact harmless test tool, denial with feedback prevents it, clean release reaches Claude’s own prompt, and that terminal answer leaves the old row inert. With no viewer, unavailable broker or timeout, measure the bound and observe the native flow. Include Windows without Git Bash and Unix, Escape, provider exit, repeat/restart, conflicting hooks and policy precedence. A platform that cannot preserve these boundaries stays observation-only. |
| Modes and settings | Plan, bypass, other unsupported modes and special prompts retain their native flow. Check that approvals and declines never edit permission rules or change modes, and that headless requests still get only their own structured response. |
| Desktop and Remote | Exact #1905 detail, one #1752 row while collapsed, per-viewer authorization, stale card after fallback or reconnect, duplicate and concurrent submissions, and older clients. A read-only view alone does not hold a hook, and revoking the last grant releases an uncommitted hook while the view is still open. Both legacy prompt sends and new composer sends must stay out of Claude’s approval prompt during and after fallback. Explicit terminal operation remains available. A visible card must agree with the broker’s current request capability. |

The load-bearing assumption is that a supported interactive Claude version
keeps the command hook tied to one pending tool request, consumes at most that
invocation’s output and preserves its own prompt after clean abstention. The
provider documentation supports the design. Runtime cancellation, timeout and
coexistence still need the acceptance evidence above. The response bridge stays
disabled wherever that evidence fails.

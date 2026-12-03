# Chat turn presentation

Status: approved for implementation in [#1754](https://github.com/wardian-app/Wardian/pull/1754).
Issue: [#1752](https://github.com/wardian-app/Wardian/issues/1752).
Depends on [#1751](https://github.com/wardian-app/Wardian/issues/1751).
Implementation proceeds in additive, versioned slices.

## Decision and evidence

Present each turn as one prompt, one collapsible work summary, and an answer.
The answer has the strongest visual emphasis. Expanding work reveals ordered
steps and intervening narration; output belongs inside its step.

Current source evidence:

- `AgentChatView.tsx` consumes `useChatPages`, then calls
  `derivePresentedChatRows` and `withTurnChangeSummaries`.
- `workLogPresentation.ts` groups adjacent work events. Assistant prose breaks
  those groups; a work group is therefore not a turn.
- `chatTurns.ts` splits on user messages because provider `turn_id` is optional
  and inconsistent. Its file counts are agent-reported, not Git verification.
- `ChatTranscriptRows.tsx` has separate work-group, activity, and detail
  expanders. Work entries expose titles and summaries; detail continuations
  can appear outside the owning step.
- The Rust `conversation_archive` projection already owns bounded reads,
  canonical identities, aliases, revisions, and detail references. See
  [bounded Chat](2026-10-05-bounded-chat-projection.md),
  [recent publication](2026-11-07-chat-recent-publication.md), and
  [packed pages](2026-11-12-packed-chat-recent-pages.md).

The supplied reference survey motivates a turn summary like Claude/ChatGPT,
and T3 Code's per-item, lazily mounted, bounded output. This is design input,
not a claim of independently tested behavior in those products.

Prefer producer-owned turn membership over extending adjacency grouping:
pagination and narration must not change which turn owns a step. Keep the
existing projection and reader; do not introduce a second transcript store.
Provider execution, permission policy, and archive evidence retention are out
of scope. This supersedes the default command-first row presentation in
[the one-line tool spec](2026-08-24-chat-tool-call-one-line.md); exact commands
remain available in step details and Copy command.

## Turn anatomy

1. **Prompt:** render the user's message in place immediately on submission
   admission, including attachments. The producer publishes a provisional
   prompt item keyed by its scoped submission or delivery receipt identity,
   visibly marked `Pending` while queued. Do not wait for delivery or capture.
   Canonical publication replaces it through a verified alias exactly once,
   retaining its visible key and position; no receiptless client echo.
2. **Work.** A turn with work starts collapsed. A flat, muted header shows a
   kind icon and `Worked for 2m 14s`. While running it shows `Working for 34s`
   and the current short action. Omit the duration when timing is unknown.
   Only a header with loaded work is expandable.
3. **Steps and narration:** expanding the summary reveals one chronological
   list, with output initially closed for every step.
4. **Answer:** render provider-designated final text outside work using the
   existing Markdown renderer, normal assistant alignment, and primary text.
   Stream it in the same stable answer slot when its phase is known. Keep
   existing copy, links, attachments, and change-summary actions.

The answer remains the prominent text. The existing change card below it owns
the reported file count and the action to inspect changes.

## Steps, narration, and state

Show each step on a roughly 24px row with a read, edit, command, search, web,
agent, or generic tool icon and one short description. Examples include
`Read src/app.ts`, `Ran npm test`, and `Edited chatCopy.tsx`. The entire
description remains accessible when it is truncated to one line. Use bounded
invocation labels and known fields. Raw output and serialized arguments belong
in detail. Narration stays in chronological order between steps, in muted
prose, with its inline body and message actions intact.

Use theme tokens for text and icons. A small error-colored cross marks a
failed row. The completed header adds a cross and the failure count only
when at least one step failed. The running header shows only its icon,
elapsed time when known, and current action. Animate only when the reader
allows motion.

Keep the approval control visible below collapsed work. Retain the user's
expansion choices through compatible refreshes. Clear them when the
conversation scope changes. A turn known to have ended without an answer
shows a single muted line: `Stopped before an answer`, `Turn failed`, or
`No final answer recorded`. Partial pages and provisional capture do not
establish a missing answer.

## Output and long turns

- A trailing chevron identifies a step with readable detail. Activating the
  row mounts an indented, bounded monospace view of the retained input and
  output. A load failure offers an inline retry. A step without readable
  detail remains plain text.
- Output viewport: at most 20rem (`max-h-80`) and the available viewport height;
  vertical scrolling, wrapped text, and contained horizontal scrolling for
  code/JSON. Opening begins at the retained output's bottom. Live output follows
  bottom only while the reader remains there; scrolling up pauses following
  and offers `Jump to latest`. Do not move the outer transcript scroll.
- Producer returns at most the last 16 KiB of output per open step request,
  on a UTF-8 boundary, plus truncation/completeness metadata. Display
  `Earlier output not shown` above a truncated tail. Never concatenate detail
  continuations into unbounded browser state. An explicit `Open full output`
  action uses the existing inspection surface/artifact when available; it is
  not another in-transcript expansion. Preserve archive data and privacy rules.
- Known JSON results show an allowlisted key-field summary, e.g. `3 tabs`.
  Pretty-print only inside opened detail, only for a complete bounded JSON
  value. A truncated or invalid value stays escaped text with its marker;
  never parse a clipped tail as if complete. Copy output copies the displayed
  retained output and identifies truncation; full export is a separate action.
- Diffs remain closed initially. Up to 200 changed lines across at most three
  files use the same bounded detail viewport; larger diffs offer `Open changes`
  in the existing Changes surface. No automatic large diff panel.
- The collapsed summary remains constant height regardless of step count.
  The list scrolls within `min(18rem, 50dvh)`. Virtualize large committed
  turns and use the transcript's existing paging control for older history.
  Opening the list leaves every step's output closed.
- Preserve the transcript anchor across updates. Follow appended steps inside
  an open list only while the reader is at the bottom.

Desktop, grid Chat and narrow Remote Chat share the header and step layout.
Keep keyboard-operable controls with accessible labels and expansion state.
Descriptions truncate before the output control. Long output wraps or scrolls
inside its own viewport.

## Projection contract

The Rust projection producer is authoritative for membership, pairing,
deduplication, ordering, labels, aggregates, and phases. Both clients render
one committed projection; refresh/delta application is revision reconciliation
within that source. The producer admits recent previews and pending submissions
as provisional items inside that same projection, with the same `turn_key` and
`item_key` as their canonical replacements. Queued prompt delivery can show `Pending`.
Provisional work stays visually quiet. Each item has exactly one current representation; clients
never union provider logs, delivery records, local echoes, preview cohorts,
and persisted rows.

Here, committed means an atomically published producer view. Provisional
publication must not wait for durable archive capture or canonical indexing,
and does not itself make the evidence canonical. Retain the recent-admission
ownership, privacy, scope, lifetime and byte limits of the recent-publication
contract. Provisional items confer no canonical Older, detail or ACK authority;
show bounded inline content and pending detail until qualified references exist.

Add a versioned presentation contract to existing bounded page/detail APIs
and matching snake_case Rust/TypeScript DTOs. Required logical fields follow;
these are semantics, not a prescribed storage layout or a new public API.

| Record | Required information |
| --- | --- |
| Page | presentation version; existing session/conversation/generation/source epoch, revision, reset, aliases, removals, bounded cursors/progress |
| Turn | stable `turn_key`, prompt reference(s), status, ordered answer references, duration and reported-change evidence, step count and completeness |
| Item | stable `item_key`, owning `turn_key`, immutable order key, kind (`prompt`, `step`, `narration`, `answer`), provisional/canonical provenance, admission/submission identity and evidence references |
| Step | tool identity/category, human description, status, optional summary, invocation/result references, detail availability/reference |
| Detail | owning step, bound revision/scope, retained text/format, pending/unavailable/complete flags, truncated-before flag, total size when known |

Invariants:

1. Keys survive refresh, restart, result arrival, and Older paging. Scope keys
   include conversation identity; never derive identity from display text,
   timestamps, array positions, or the currently loaded page boundary. Producer
   aliases migrate provisional backing identities to proven canonical records
   while retaining the visible turn/item keys, position and expansion state.
   Replacement is atomic, never an extra row or text-based deduplication.
   Changed or retired admission retracts its provisional items immediately,
   including after clear/privacy changes; stale publications cannot restore them.
   Canonical replacement requires matching owned source identity and version.
   Publish queued prompts at admission using a submission/delivery identity
   even when the optional canonical `chat_event_id` receipt is absent. This
   admission identity proves the pending item, not canonical correspondence.
   Repeated observations of that identity update one item; uncertain delivery
   must not trigger a prompt resend. Preserve failed/cancelled delivery status.
2. Resolve request/turn membership and call/result links in the producer using
   proven source identities. Provider `turn_id` alone is insufficient. For
   legacy data, use the archive's accepted request boundary; if attribution is
   unproven, emit one stable `Earlier activity` group with partial membership,
   not an invented prompt or a merge into the next turn. Concurrent calls keep
   distinct keys; an unpaired result is an honest standalone step.
3. A call and its results occupy one step. Replayed evidence is idempotent;
   identical text from genuinely separate requests stays separate. Turn totals
   and order come from the producer, not the loaded subset. Older pages may
   extend one existing turn without emitting another summary or prompt.
4. Use provider final/commentary markers where available. Without a reliable
   phase, preserve `Assistant message` in work; after proven termination the
   producer may designate the last assistant message as the answer only when
   source ordering establishes it. Unknown phase stays unknown. No client
   heuristic promotes narration into an answer because the agent went idle.
5. Publish dependent presentation headers and references atomically with their
   view revision; canonical heads retain their existing durability rules and
   provisional views remain independent of slow capture. Preserve existing
   80-header, 256 KiB IPC and reader budgets;
   a large turn spans pages. Build summaries incrementally, never by scanning
   a whole turn on a normal read. `partial`/pending data remains visibly partial.
6. Reset, alias and retraction semantics remain those of `useChatPages` and
   the row-revalidation contract. Detail must pass existing scope/revision and
   privacy checks. A stale reference is renewed through the committed owner;
   unavailable output gets an inline retry, never a raw-source fallback.
   Failed refresh retains the last admitted view with a stale indicator.

The load-bearing implementation work is durable turn membership and bounded
turn aggregates, which current `AgentChatEvent` pages do not expose as this
contract. Styling the existing adjacency groups alone cannot satisfy it.

## Transition and acceptance

1. Land #1751's immediate defect fixes independently. Ship a first visible slice:
   the versioned producer contract, provisional preview/prompt identity path,
   and shared renderer for new turns together. Preserve legacy reader DTOs;
   earlier history stays on the corrected Work log rendering while derived
   metadata rebuilds incrementally through the existing projection owner.
   Leave source evidence untouched; checkpoints resume after interruption and
   never block recent reads on complete history or delay the first visible slice.
2. Enable the new renderer only for supported turn capabilities. Older clients
   retain their existing reader; unsupported or unmigrated turns use corrected
   Work log rendering. Every turn selects exactly one presentation from the same
   producer view; never render both. Unknown versions fall back with a diagnostic.
3. Cut over after conformance tests below and desktop/mobile screenshots. On
   failure, disable the new renderer and retain additive projection metadata.
   Remove the legacy grouping path only after shipped client compatibility and
   saved-history migration are verified; do not delete archive evidence.

Implementation acceptance (not claims made by this spec-only PR):

| Lowest useful layer | Required evidence |
| --- | --- |
| Producer/unit | Preview-to-canonical replacement and queued/delivered/failed/cancelled prompts keep one item and stable keys, including absent canonical receipts, repeated admission observations and restart. Privacy/admission retirement retracts provisional items and fences late publication. Replayed prompts, parallel calls, result-before-call, real retries, missing IDs, legacy partial history, multiple answers and phase ambiguity preserve ownership and order. Refresh/Older keep totals, aliases and removals. |
| Reader/unit | Bounded tail and JSON behavior; truncation marker; privacy, stale detail renewal, pending/unavailable detail; large turn never exceeds existing budgets or forces an archive scan. |
| Shared React/unit | Pending prompt is visible while delivery is queued, replaces once in place, and never duplicates on capture or reconnect. Canonical replacement keeps the same visible position and enables only authorized detail. One summary per turn despite narration; no raw JSON titles or orphan expanders; lazy detail mounting; final answer emphasis; approval reachable collapsed; cancelled/incomplete states stop spinning; expansion survives refresh. |
| Browser | Normal desktop and narrow Remote Chat flows; 100+ steps, huge output, failed/retried tool, live final answer, scrolling up during output, Older across a turn, reconnect, keyboard/touch, light/dark/reduced motion. Capture changed states for implementation PRs. |
| Native/remote integration | Same committed projection through Tauri and authenticated remote reader; Chat usable within one second on cold and warm open, including large agents with capture/indexing still pending. Usable means admitted prompt/recent narrative and composer painted and interactive, not merely a spinner; an empty conversation shows its interactive empty state. Measure open-to-usable with native/PWA UI timing, report fixture size and cold/warm conditions, and separately prove bounded reads. Queued prompts remain visible before delivery drains. Capture/restart and permission actions preserve real lifecycle behavior; mock UI alone cannot prove this. |

Coder handoff after spec approval: deliver the producer contract and shared
presentation for new turns together, including immediate provisional previews,
pending prompts and bounded detail. Migrate legacy history incrementally and
remove compatibility last. Measure native incremental-publication cost and
remote scroll behavior in implementation; the size thresholds above are product
defaults, not measured performance claims. Public Chat guides and screenshots
change with implementation.

## Implementation amendment: identity boundaries

Architect decision, 2026-11-19:

- Committed turn presentation applies to every delivery path wherever canonical,
  source-scoped request membership and other source identities are proven.
  Unproven membership stays legacy or Earlier activity. Delivery identity does
  not gate canonical turn presentation.
- A provisional pending prompt is a transcript row only when an exact bridge
  exists: a native broker acknowledgement tied to its provider turn and source
  records, or a Claude mod transcript token carrying the exact interaction ID.
  Other submissions, including terminal composer and live PTY input, keep their
  pending state in the composer until the canonical prompt is committed once.
  This is a known limitation; text and timing never establish correspondence.
- Recent previews without canonical conversation identity retain the current
  fast display and the one-second opening target. Once canonical data is
  admitted, switch the view once while retaining the scroll anchor. Never mix
  preview and canonical representations in one render. The preview-identity
  bridge uses exact published-head source-scope proof. It never reserves a
  canonical conversation before capture or derives its UUID from provider IDs.
  Cold or unproven sources retain the current fast preview path.
  The one-second target measures first usable output: owned recent narrative
  and an interactive composer. Aware unbound openings return the honest legacy
  preview before qualification, capture or indexing. A later ordinary read may
  qualify under the same admission, without a new reservation, worker or
  per-view state. Measure open-to-qualified handoff separately; it has no PR3
  latency target, but must be bounded and preserve the anchor through one atomic
  representation switch. Compare open-to-usable against current main with the
  same fixture and reviewed ruler; report main's misses separately and retain
  failures under earlier ruler versions.
- Propose a separate issue to route Claude Chat-composer submissions through
  the Wardian mod with `asUser: true`, providing the same exact identity bridge.

Canonical membership adapter decision, 2026-11-19:

- This producer stage supports Codex and Claude. Codex membership requires an
  explicit same-source `turn_context` and `task_started` bracket, closed by
  `task_complete` with the same turn ID. Claude membership requires an explicit
  `parentUuid` chain to the real user prompt in that source. Sidechain records
  require an explicit link to their parent tool call.
- These adapters stamp canonical request and provider-turn identity before
  clipping. Neighbouring records, text and timing never establish membership.
  Open brackets, broken chains and missing links remain partial. Counts cover
  rooted items and read as "at least N" until the adapter proves closed,
  complete membership. Unrooted work remains Earlier activity or legacy.
- Pi, OpenCode, Antigravity and other providers retain the legacy view until
  they have an independently proven source adapter.

Preview identity decision, 2026-11-20:

- The recent owner publishes backing aliases and final turn/item keys in one
  revision. One admission retains the view's anchor and expansion state across
  the switch. Subsequent attributed source items keep those keys while capture
  replaces their provisional backing. Clients never union independent sources.
- A separate `prefix_attributed` certificate admits running turns only when
  the opening and every admitted member are proven. It does not change the
  canonical index's closure semantics or set `membership_complete`. A missing,
  broken or unattributable member keeps the turn legacy.
- Running prefixes have incomplete counts and references, no answer emphasis,
  and no Older, detail or ACK authority. Proven termination closes the same
  keys in place; interruption without terminal evidence shows Incomplete.
- Admission retirement, privacy boundaries and failed source-scope proof
  retract the view and fence late publication. Existing ownership, lifetime
  and byte limits apply to the binding as well as its preview headers.
- Once per view governs the source switch. A bound producer snapshot may
  contain qualified turns and legacy unqualified turns from that same source.
  A later unqualified turn does not retire the view. It can qualify once in
  place, preserving source order and the reading anchor. Qualified turns never
  regress while their admission remains valid.
- A turn owns lifecycle records with its exact provider turn ID, including a
  Codex `task_started` before its prompt. An unlinked lifecycle record remains
  Earlier activity. An unproven middle member cannot be skipped to qualify the
  turn. Early or unpaired results, parallel calls and replays remain honest
  work steps. A closed turn is immutable; later records belong to later turns.
- A contradiction of a running turn's certified chain is source-proof loss.
  Retract the admission, log only its turn key and contradiction kind, and
  show available partial output through legacy. The same admission cannot bind
  again; a new admission may qualify normally. Missing context alone is not a
  contradiction, and withholding an unproven extension is not a fallback.
- Missing context after an already-certified prefix preserves that prefix and
  displays every uncertified extension row as Earlier activity from the same
  snapshot. Totals remain in progress and no answer is designated. Terminal
  evidence inside that gap stops Working and shows Incomplete. Once every
  member is proven, one atomic revision absorbs the extension in place while
  retaining the reading anchor and work expansion state.
- An unresolved extension gap survives moving outside the recent header window.
  Retain its physical IDs as bounded admission metadata and resolve them only
  through the same published Head or a current source snapshot with exact
  membership proof. Overflow replaces the IDs with a sticky per-turn
  `gap_unresolvable` marker. It keeps later rows in Earlier activity for the
  admission's lifetime without retracting the source view.
- Certification is shared by all readers of the existing admission, including
  fresh opens and desktop/Remote readers with different display windows. Its
  unresolved IDs, sticky overflow and retraction state clear only when the
  admission is retired or replaced. A new admission evaluates the source
  again. This supersedes the earlier fresh-open re-evaluation clause; there is
  no per-reader certificate namespace or additional admission lifetime.

## Mockups

```text
Completed, collapsed (desktop and Remote)
You     Fix the settings layout.
Agent   [command] Worked for 2m 14s  ×1
        Fixed the layout. The controls now wrap at narrow widths.
        [View changes]

Running, expanded
You     Fix the settings layout.
Agent   [command] Working for 34s  Running npm test
          [read] Read package.json                  ›
          I will check the responsive rules next.
          [edit] Edited settings.css                ›
          [command] Run npm test                    ⌄
                    42 passed
```

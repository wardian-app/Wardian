# Inbox workflow triage persistence

## Status

Accepted for issue #978.

## Problem

Workflow completion cards are projections of durable workflow-run checkpoints.
The Inbox also stores local read state in `queue/items.json`. Removing a read
workflow card from that file is not sufficient: the next Inbox refresh sees the
terminal workflow run and projects a new unread card. A refresh already in
flight can also replace a local read mutation with an older unread snapshot.

## Decision

- Keep workflow completion read state in the existing queue item.
- When a workflow completion is cleared or individually dismissed, persist a
  hidden triage marker containing its workflow and run identities.
- Treat the marker as evidence that the terminal run has already been
  projected, but exclude the marker from desktop and remote Inbox projections.
- Invalidate an Inbox load that started before a local queue mutation, and wait
  for queued local persistence before starting a new load.

## Invariants

1. Marking a workflow completion read survives polling and application reload.
2. Clearing a read workflow completion hides its card without deleting the
   workflow run, checkpoint, or event history.
3. A repeated terminal workflow event cannot recreate a dismissed card.
4. Pending approvals and unresolved provider-choice recovery remain protected
   from bulk triage.
5. Remote Inbox projection ignores local workflow triage markers.

## Restart recovery evidence

One startup recovery pass can commit a versioned decision for two or more
failures it just wrote. Each member must be a validated Running run with its
immutable snapshot and a settled node boundary. Unresolved message deliveries,
worker attempts and unavailable worker evidence leave the failure individual.
Startup keeps its existing recovery outcomes and never enrolls a terminal event
it replayed. The decision records which failures the recovery pass wrote. The
underlying reason for each interruption remains unknown.

Each candidate terminal log event carries a provisional link with a unique event
ID. The writer commits the decision only after its member events and checkpoints
are written. The Inbox reader checks the version, decision ID, blueprint ID,
run ID, sequence and event ID against the committed decision. Missing evidence
leaves the individual failure intact. Saved read and dismiss state remains tied to
each item and cannot establish group membership.

Desktop and Remote group only the members in their current filtered window.
Clients receive individual verified membership records. The global roster and
count stay on disk. Each member retains its own evidence and controls.

## Verification

The store regression tests cover read persistence, clear-and-reload behavior,
and a stale refresh racing a local read mutation. Remote projection coverage
keeps dismissed workflow markers out of the shared Inbox and preserves them
through Clear read.

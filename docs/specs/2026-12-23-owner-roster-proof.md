# Privileged owner roster evidence

Issue [#2090](https://github.com/wardian-app/Wardian/issues/2090).

## Owner and authority

The desktop process holding the local home ownership lock is the registry
observer. It answers the v1 batch operation through the local control listener
after checking an expiring, revocable, dedicated roster-proof credential. The
existing controller store supplies the credential and binds it to the local
roster audience. Grant issuance is an explicit local OS owner action. Agent,
remote, and MCP operations retain their existing scopes.

The result contains a database authority UUID, a UTC observation time, a
monotonic database revision, and a sorted list of agent UUID dispositions.
The proof omits names, native session IDs, and filesystem paths. On a fresh
home, startup establishes an explicit empty saved roster while holding the
owner fence. A missing or unreadable source or a bound overflow fails the
whole observation.

## Current, excluded, and retired

Positive registration requires one matching row each in the persisted roster,
the restored owner's live registry, and the database, plus the committed name
claim for that exact UUID. Confirmed Off registrations have the same evidence
requirements. The union includes durable admissions, legacy attempts, retained
incarnations, physical replacement journals, and persisted conversation holds.

The database clock advances with relevant admission, membership and ownership
writes. The owner reconciles the current projection with that clock in a
single SQLite writer transaction. Each positively qualified identity has a
durable incarnation. Deletion, reinsertion and replacement invalidate the old
qualification even when a later row repeats the earlier UUID and metadata.
A pending replacement defers positive observation until the owner reconciles
its journal. Changes to a saved provider identity invalidate its previous
qualification before the file is published. A persistent native-session hold
also excludes any other UUID that points to that native session.

The exact bound removal transaction can retain a retired disposition when its
bound identity matches the previously qualified incarnation. An ordinary
removal invalidates the previous qualification before the saved omission,
including when the database deletion rolls back and compensation restores the
roster. A plain DB deletion retains a hold. Historical removals without a
matching incarnation provide no retirement assertion. Explicit query misses
return unknown. A completed historical spawn has no independent
current-identity authority.

## Activation reservation

Acquire the target lifecycle fence before the roster fence. Capture the saved
and live sources under that owner barrier, then hold the persisted lease
inspection fence while opening the SQLite writer transaction. The transaction
rebuilds the proof and compares the expected authority, revision, UUID, current
disposition, and incarnation. It executes the caller's durable reservation in
that same transaction. The reservation callback is synchronous and uses the
supplied transaction. Provider effects follow the commit.

The desktop helper is `control::owner_roster_proof::with_owner_roster`.
Its `ExpectedCurrent` argument supplies both the lifecycle lock UUID and the
comparison coordinates. The helper invokes the reservation callback with
the writer transaction and that same expected identity.
A queued spawn admission uses its own immediate SQLite transaction. Whichever
writer wins establishes the ordering. The caller obtains external approvals
before entering these local fences.

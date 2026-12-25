# 0022. Restamp a store's own ops with the account's person when it joins an account

- Status: accepted (owner, 2026-12-25)
- Date: 2026-12-25
- Deciders: Tracker owner and implementation agent
- Supersedes: [0005](0005-account-identity-and-inbox.md)

## Context

Every op names an actor, the person it is attributed to. A store uses its
local account ID as the actor until it has an account's person ID.
[ADR 0005](0005-account-identity-and-inbox.md) gives an account one person
ID: the first device's local ID becomes it, and a device that joins adopts
it. ADR 0005 also says that existing ops are never rewritten, so the ops a
joining device made before it joined keep its former local ID as their
actor. Only that store knows the former ID was the same person. On every
other device, and for every other member of a project shared later, those
ops name an actor nobody can resolve.

This was harmless while an account's log held one person. With sharing, the
actor is what says who made a change, and Tracker is to show who created a
task. The owner's history is also not allowed to hold a member's person ID
as an actor, a check that exists because of these former IDs.

Before a store joins, none of its ops has left the device, so no other
device can hold a different copy of them. Tracker is before its first public
release and its one user will start their data again, so stores that joined
under the old rule need no migration.

## Decision

This record carries the decision of ADR 0005 forward and changes its last
sentence, "Existing ops are never rewritten".

Carried forward unchanged: each account has exactly one person ID and one
Inbox, stored as an encrypted keyring record written by the first device. A
joining device adopts both. If its own Inbox has never held a task, it is
archived; otherwise it is renamed and kept as an ordinary project. The Inbox
is then identified by ID, not by name, and cannot be archived while sync is
enabled.

Changed: when a store joins an account, it replaces its former local person ID with
the account's person ID as the actor of every op it holds, before its first
push. An op that has been pushed is never rewritten, and nothing else in an
op changes: not its ID, clock, device or body. Where the body of an op names
the former ID as a person, such as a project's owner or an assignee, the
joining device goes on correcting that with ordinary ops, as it did under
ADR 0005.

A store that creates an account is not affected: its local ID becomes the
person ID, so its ops already name it.

## Considered options

### Option A — Restamp the actor at the join (chosen) — pros / cons

Every op another device ever sees names a real person, so who created a task
is the actor of its first `task.create`, with no fallback. One update of one
column, before anything is sent. Stores that joined earlier keep their old
actors; the one such store is reset.

### Option B — Keep ADR 0005 and fall back to the signer — pros / cons

No rewrite. Where the actor cannot be resolved, use the person whose device
signed the op. That is right for an op from before sharing, but it is a
second rule in every place that names a person, and a store does not record
the signer of every op it applied.

### Option C — Publish a record that maps a former ID to its person — pros / cons

Complete, and it would also cover stores that joined earlier. It is a new
signed record and a format change, kept for ever, to describe data that
exists only because of the old rule.

### Option D — Also rewrite the bodies of ops that name the former ID — pros / cons

No correcting ops after a join. A body is the content of an op, and
rewriting it means decoding and encoding every kind and version that can
name a person. The correcting ops exist, are tested, and show in the
activity log as what they are.

## Consequences

The join must restamp before it queues anything for upload, in the
transaction that adopts the person ID. A join that stops and starts again
must find nothing left to restamp or finish it.

The encryption specification changes where it says that existing ops are not
rewritten ([account identity and Inbox](../sync-encryption.md#account-identity-and-inbox)).
Its rule that an uploader never rewrites an op to match the envelope stands:
that rule is about history uploaded for someone else, such as an imported
log, whose actors still are what the log says.

A log import can still bring actors that are nobody's person ID. The owner's
check against adding a member whose person ID is an actor in the project's
history stays for that reason.

## Links

- [ADR 0005](0005-account-identity-and-inbox.md)
- [Encryption specification](../sync-encryption.md#account-identity-and-inbox)

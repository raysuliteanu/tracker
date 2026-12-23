# 0019. Close a key epoch with a signed cut that lists its envelopes

- Status: accepted (owner, 2026-12-23)
- Date: 2026-12-22
- Deciders: Tracker owner and implementation agent

## Context

Removing a member of a shared project
([design](../2026-12-21-sharing-phase-2-design.md), approved 2026-12-22) raises
the project's key epoch. The removed person still holds the old epoch's key,
the project's op-ID key and a certified device, so with a relay's help they
could go on writing envelopes at the old epoch. Devices must be able to tell
those from the envelopes written before the removal, and all devices must
reach the same verdict. A relay sequence number proves no order against the
roster, so the relay alone cannot be the judge.

The approved design closes an epoch with a second roster record, the **cut**,
holding the last stream sequence of the old epoch and a digest of the
envelopes up to it. Writing the specifications showed that this does not
survive a relay restore:

- After a relay loses data, repair pushes the kept envelopes again and the
  relay gives them **new sequence numbers**, in whatever order the people
  involved run repair
  ([wire protocol](../sync-wire-protocol.md#relay-restore-and-repair)). The
  signed `last_seq` then points at the wrong place, for ever.
- The design also has the relay refuse every envelope below the roster epoch.
  Repair must return exactly such envelopes.

So the cut must not depend on sequence numbers, and the relay must be able to
tell an old envelope that belongs to history from one that does not.

## Decision

1. **The cut names the old epoch's envelopes themselves.** The owner's device
   builds a **cut manifest**: the digests of all envelopes of the closed epoch
   in the stream, sorted. Roster record `04` holds the epoch, the number of
   digests and a hash of the manifest. The manifest is a public object on the
   relay beside the roster, and proves itself against the record.
2. **A device accepts an envelope of a closed epoch only if its digest is in
   that epoch's manifest,** and the signer was a member during that epoch. The
   verdict is per envelope and the same on every device, whatever order or
   sequence the envelopes arrive in.
3. **The relay applies the same test.** It refuses an envelope below the
   roster epoch unless a cut for its epoch exists and lists it. So after a
   restore, history can be returned and nothing else can be added.
4. Between the removal record and the cut, the old epoch accepts nothing new,
   and devices hold old-epoch envelopes they have not applied yet until the
   cut arrives.
5. A device that applied an old-epoch envelope before it learned of the
   removal checks it again when the cut arrives. One that the manifest lacks
   becomes a rejected record and the view is rebuilt. An honest relay never
   causes this.

The exact frames and routes are in the
[encryption specification](../sync-encryption.md#removing-a-member) and the
[wire protocol](../sync-wire-protocol.md#removing-a-member).

## Considered options

### Option A — A manifest of envelope digests (chosen)

- Pros: independent of sequence numbers, so it survives restore and repair in
  any order; each envelope gets its own verdict; the relay can enforce it
  exactly; reuses the roster chain and adds no cryptography.
- Cons: 32 bytes per envelope of the closed epoch, stored on the relay and
  fetched by every device, at each removal: about 320 KB for 10,000 changes.
  The first removal covers the whole history, later ones only what was written
  since. One new object and two routes on the relay. A relay limits the size
  of a manifest, which bounds how large a project can be when a member is
  removed.

### Option B — Last sequence number and a digest (the approved design)

- Pros: a constant-size record; no new object.
- Cons: wrong after any relay restore, as above. A device behind the cut
  cannot judge one envelope until it has all of them.

### Option C — A count and a digest, with no list

- Pros: constant size and independent of sequence.
- Cons: a device can only compare the whole set. One extra envelope makes the
  digest differ, and nobody can tell which envelope is the extra one, so the
  project stops for good. A member's device that was offline through the
  removal can cause this by accident during a repair, because the relay cannot
  tell its late envelope from history.

### Option D — No cut; the relay alone enforces the epoch

- Cons: rejected in the design (approach B there): a relay that cooperates
  with the removed person can extend the old epoch unseen.

## Consequences

- The store needs no "sequence received at" column, which the design had
  added. A kept envelope's digest is computed from the envelope.
- The owner's device makes one pass over the stream at each removal, as the
  design already said, to collect digests for envelopes it does not keep, such
  as history uploaded before the project was shared.
- A relay reports the largest manifest it takes. A project with more
  envelopes in one epoch than that cannot remove a member on that relay; the
  command says so before changing anything.
- Decision 2 of the design ("include the digest in the cut") stands, in a
  stronger form: the digest covers the manifest, and the manifest decides.
- The design document is updated in its sections 4, 5 and 6 to match.
- Until the cut is written, a removal is not complete: devices hold old-epoch
  envelopes. Any device of the owner can finish it.

## Links

- TRK-270; ADR [0016](0016-owner-signed-roster-and-envelope-authorship.md).

# 0021. The owner of a stream cuts a removed device's envelopes, and a retirement makes no cut

- Status: accepted (owner, 2026-12-23)
- Date: 2026-12-23
- Deciders: Tracker owner and implementation agent
- Amends: decision 3 of [0020](0020-account-signed-device-list-and-rekey.md)

## Context

[ADR 0020](0020-account-signed-device-list-and-rekey.md) decides that
removing a device "carries a cut for each stream", so that every device
accepts the same set of the removed device's envelopes. The
[device removal design](../2026-12-22-device-removal-design.md) gives each
record, a removal and a retirement alike, one cut per stream that the account
can write. Writing the specification (TRK-291) showed three cases where that
does not hold.

1. **A project that someone else owns.** The cut would be made by a member.
   A cut decides which envelopes count, so a member could leave out what
   their device really wrote. Every device would then drop those changes,
   including a task the member created and everything other people did to
   it. Today a member can change tasks, and cannot make history disappear.
2. **A project the person was removed from.** Their devices can no longer
   read its stream, so they cannot list what the device wrote there. A cut
   that leaves it out drops honest history from a project they have left.
3. **A retirement.** It is signed by the device alone. If that cut counted, a
   stolen device, with the relay's help, could retire itself with an empty
   cut and drop everything it had written from the person's other devices.

The cut is in the manifest form of
[ADR 0019](0019-signed-cut-with-a-manifest-of-envelope-digests.md), as ADR
0020 and the owner's decision 5 require.

## Decision

1. **A removal carries one manifest, for the streams the account owns:** its
   keyring and its own projects. The account's devices and the relay apply it
   there at once.
2. **In a shared project, the roster decides.** The project's owner appends a
   roster record, the device cut, with a manifest of what the removed device
   signed in that project. Every device in the project, the owner's
   included, goes by that record. A removal in a member's own device list
   changes no verdict there until the owner's device has written it.
3. **A retirement makes no cut.** The relay refuses the device from then on,
   and other devices keep accepting what it signed. A person who doubts that
   the device was wiped removes it too, with the phrase.

## Considered options

### Option A — One cut per stream in the removal record, as ADR 0020 says

- Pros: one record and one authority; it takes effect everywhere at once,
  without waiting for another person's device.
- Cons: the three cases above. It also puts a list of the person's streams,
  or their number, in front of everyone they share with.

### Option B — The stream's owner makes the cut (chosen)

- Pros: nobody can drop history from a project they do not own; it works for
  a project the person has left; a stolen device gains nothing by retiring
  itself; members see only what concerns their project. It matches the
  owner's decision 6, where a new key in someone else's project also waits
  for that owner's device.
- Cons: two mechanisms, one in the device list and one in the roster. In a
  project that someone else owns, the removed device still signs until the
  owner's device has synced, if the relay or a current member helps it. An
  honest relay refuses it from the moment of removal.

### Option C — Raise the key epoch and use the cut of member removal

- Pros: no new manifest; it reuses what removing a member built.
- Cons: epochs from before a project was shared have no cut, so a device
  removed before sharing would not be covered. Every removal and retirement
  would also cost a new key and a short stall for all members.

## Consequences

- The specification adds roster record `05` and a device cut manifest beside
  the device list's own manifest.
- An owner's device reads the device lists of its members at each sync.
- After a removal, a person's devices list the projects that still wait for
  their owner's device, as they do for the new key.
- Retiring is cheap and promises less than removing: it stops the device at
  the relay and nothing more.
- If this is not accepted, the specification's sections on device cuts and
  retiring must be written again for Option A, with an answer to the three
  cases.

## Links

- TRK-291, TRK-271.
- [Encryption specification, removing a device](../sync-encryption.md#removing-a-device).
- ADRs [0016](0016-owner-signed-roster-and-envelope-authorship.md), [0019](0019-signed-cut-with-a-manifest-of-envelope-digests.md), [0020](0020-account-signed-device-list-and-rekey.md).

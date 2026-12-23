# 0020. Remove a device with an account-signed device list, then new keys for the remaining devices

- Status: accepted (owner, 2026-12-23)
- Date: 2026-12-22
- Deciders: Tracker owner and implementation agent
- Amended by: [0021](0021-the-stream-owner-cuts-a-removed-device.md) (proposed), for decision 3

## Context

A person cannot remove one of their devices. Every device holds the keyring
key and the op-ID key, both derived from the recovery phrase, and through the
keyring every content key and the account encryption seed. A lost device
therefore means a new account today: a new phrase, a new share code and a new
entry on every roster.

The Phase 2 design first placed device removal beside member removal. It is a
different problem (its section 9): a removed member never held the next key,
while a removed device holds the keys from which the account's secrets are
read. The owner split it out on 2026-12-22 (TRK-271).

Two more facts shape the decision. Devices do not keep the account key, so
anything signed by the account needs the phrase. And the relay can omit a
device certificate, which Phase 1 accepted as a limit (TRK-247).

The design is in the
[device removal design](../2026-12-22-device-removal-design.md).

## Decision

1. **Each account has a signed, chained device list on the relay.** A device
   counts only while the list holds it. Adding and revoking are signed by the
   account key; a device may also sign its own retirement.
2. **Removing another device needs the recovery phrase.** A stolen device
   cannot remove the others.
3. **A revocation carries a cut for each stream,** so every device accepts the
   same set of the removed device's envelopes.
4. **It is built in two stages.** Stage 1 is the list, the revocation and the
   relay's refusal. Stage 2 changes the keys for a lost device: a new random
   keyring key per generation, sealed to each remaining device's own
   encryption key and once under a phrase-derived recovery key; new content
   key epochs; and a new account encryption key.
5. **The account ID, the share code and the op-ID key do not change.**

## Considered options

### Option A — Account-signed device list, then keys delivered per device (chosen)

- Pros: the account and every roster stay as they are; remaining devices carry
  on without the phrase; a withheld certificate no longer counts; per-device
  encryption keys are what pairing will need.
- Cons: the most new parts: a list, a device encryption key, key deliveries, a
  replaceable key bundle. Shared projects owned by other people get their new
  key only when the owner's device syncs.

### Option A′ — As A, with each keyring key derived from the phrase and a counter

- Pros: no deliveries and no device encryption keys.
- Cons: the phrase is typed on every remaining device after each removal, and
  sync stops there until it is. Kept as the fallback for Stage 2.

### Option B — A new account secret

- Pros: nothing to design beyond tooling for today's "start over".
- Cons: a new account ID and share code; every owner must add the person
  again; all history is uploaded again.

### Option C — The relay alone revokes the device

- Pros: a small relay change.
- Cons: clients can verify nothing; a cooperating relay or a restored backup
  undoes it; the device keeps every key.

## Consequences

- Stage 1 alone stops a lost device from syncing. It does not stop a thief who
  also has the relay's help or a copy of its database from reading later
  changes. The documents must say so until Stage 2 exists.
- Enrolment writes a list entry, so it gains a step, and an existing account
  needs the phrase once to create its list.
- A person who has lost the phrase can retire a device and cannot remove
  another one.
- The key bundle rule "a bundle only grows" (ADR 0017) gains one exception,
  signed by the account key.
- Authorship rule 1 reads device lists, and a device key certified by two
  accounts of one roster can be refused until one revokes it, which makes the
  Phase 1 tie-break limit recoverable.
- Nothing protects against a thief who has the recovery phrase.
- Pairing is not designed. It gets a way to deliver keys to a device, and
  still needs its own decision on who may certify one.

## Links

- TRK-271, TRK-247, TRK-114.
- [Phase 2 design](../2026-12-21-sharing-phase-2-design.md), section 9.
- ADRs [0004](0004-sync-identities.md), [0016](0016-owner-signed-roster-and-envelope-authorship.md), [0017](0017-one-hybrid-encryption-key-per-account.md).

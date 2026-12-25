# Sharing, Phase 2b: removing one of your own devices

**Status:** the owner accepted [ADR 0020](adr/0020-account-signed-device-list-and-rekey.md) on 2026-12-23, which settles decisions 1, 2, 4 and 5 of section 10. The owner decided 3, 7, 8 and 9 on the same day. Decision 6 was decided on the same day too, so none is open. Stage 1 is built (TRK-306 to TRK-312, TRK-314, TRK-318 to TRK-320 and TRK-322): the device list, removing and retiring, device manifests, device cuts and the rewritten authorship rule 1, and `tracker sync devices remove` and `retire`. Stage 2, changing the keys, is not built. Tracked as TRK-271.

**Specification:** accepted by the owner on 2026-12-24 (TRK-291), Stage 1 built, in the [encryption specification](sync-encryption.md#removing-a-device) and the [wire protocol](sync-wire-protocol.md#removing-a-device). Where it and this design differ, the specification is the later text. It differs in four places: the cut (section 5.3) and the retirement record, by [ADR 0021](adr/0021-the-stream-owner-cuts-a-removed-device.md); the key change, which is its own list record and not part of the removal record, so that a device removed with Stage 1 alone can have its keys changed later; key deliveries and device encryption keys, which are keyring records and not relay objects (sections 5.1, 5.4 and 5.7); and the device label, which is left out of the list, with the name kept in the keyring (decision 7). The owner accepted all four on 2026-12-23, and the specification's rule for a device key on two lists (decision 8).

**Inputs:** the [Phase 2 design](2026-12-21-sharing-phase-2-design.md) (section 9 split this out; its decisions stand), the [encryption specification](sync-encryption.md), the [wire protocol](sync-wire-protocol.md), ADRs 0004, 0005, 0016 and 0017, the tie-break limit of TRK-247, and device pairing in the [simple sync proposal](simple-sync-proposal.md) (Part 4) and the [guided setup proposal](2026-12-22-guided-setup-design.md) (B.6).

## 1. Intent

A person can list their devices and cannot take one out. If a laptop is lost or stolen, the only answer today is to start a new account with a new recovery phrase on every device. This design gives a smaller answer: remove the one device, and keep the account, the share code and every project.

The promise is forward-looking only, as for removing a member. The removed device keeps everything it already had. If the thief also has the recovery phrase, nothing here helps: the phrase is the account, and the answer is still to start over.

## 2. Goals, non-goals and anti-goals

**Goals**

1. A person removes one of their devices. It can no longer sign in, pull or push.
2. Every other device, the person's own and those of people they share with, stops accepting what the removed device signs after the removal, and reaches the same verdict about what it signed before.
3. After a removal for a lost device, nothing written later is readable with the keys that device holds.
4. Retiring a device the person still holds is cheap: one command on that device, no phrase.
5. A device that is not on the account's device list does not count, so a relay cannot hide one certificate and show another (TRK-247).
6. The account ID, the share code, the person ID and every roster stay as they are.

**Non-goals**

- Making old data secret again.
- Protecting against a thief who has the recovery phrase.
- Adding a device by pairing. Section 9 says what this design leaves ready for it.
- Removing another person's device. Only the account removes its own devices; an owner removes a member.

**Anti-goals**

- A stolen device that can remove the person's other devices.
- A removal that leaves the person's own devices disagreeing about which of the removed device's changes count.
- A removal that strands a remaining device, or a later recovery from the phrase, without the new keys.

## 3. What exists already

- Each device has its own random signing key and a certificate signed by the account key. The account key comes from the recovery phrase, and devices do not keep it.
- Every device holds the keyring key and the op-ID key, both derived from the phrase, and through the keyring every content key and the account encryption seed (keyring type `03`).
- The relay lists an account's devices and cannot invent one. It can omit one, so the list proves nothing by its absence.
- Phase 2a adds, for shared projects: a roster record that raises the key epoch, key updates sealed to each member, the cut, and re-sealing a device's own unsent changes.
- Keyring envelopes carry a key epoch field that is always 0 today.

## 4. Approaches

### A. An account-signed device list, then new keys delivered to each remaining device (recommended, in two stages)

The account keeps a signed, chained list of its devices. Removing a device appends a revocation. For a lost device the account then changes its keys: a new random keyring key, delivered to each remaining device under that device's own encryption key and once under a key derived from the phrase, for recovery.

- For: the account and share code do not change. Remaining devices carry on without the phrase. It closes the withheld-certificate gap. Per-device encryption keys are also what pairing needs.
- Against: the most new parts: a device list, a device encryption key, key deliveries, and a new account encryption key.

### A′. As A, but each new keyring key is derived from the phrase and a counter

No deliveries: the removed device never held the phrase, so it cannot derive the next key.

- For: much less to build than A's second stage.
- Against: after every removal the person types the phrase on each remaining device, and sync stops on a device until they do. It gives pairing nothing.

### B. A new account secret

- For: nothing new to design; it is today's "start over" with tooling.
- Against: a new account ID, so a new share code, a new entry on every roster the person is on, and every owner involved. All history is uploaded again.

### C. The relay alone revokes the certificate and the sessions

- For: a small relay change.
- Against: nothing the clients can verify. A relay that cooperates with the thief, or simply restores a backup, undoes it. The device still holds every key.

**Recommendation: A, in two stages.** Stage 1 is the device list and revocation, signed by the account and enforced by the relay and by every client. Stage 2 is the key change. Stage 1 alone is an honest, useful step: section 6 says what it does and does not promise. If Stage 2 proves too large, A′ is the fallback for the keyring key only.

## 5. How it works

### 5.1 The device list (Stage 1)

A per-account chain of public signed frames on the relay, built like the roster: an index from 1, the hash of the previous entry, and a signature. Entries:

| Type | Signed by | Body | Meaning |
| --- | --- | --- | --- |
| `01` add | the account key | device ID, device key, device encryption public key, a label | The device belongs to the account. Written at enrolment, while the phrase is in memory |
| `02` revoke | the account key | device ID, new keyring generation or 0, then one cut per stream | The device is removed. Section 5.3 describes the cuts |
| `03` retire | the device itself | device ID, then one cut per stream | The device removed itself |

- A device certificate counts only if the account's device list holds its `01` entry and no later `02` or `03`. Clients reject a list head below the one they verified, as for streams and rosters.
- Co-members read each other's lists, as they read each other's device records today. Authorship rule 1 asks the list, not the relay's device table.
- The label is the device's name (TRK-114). It is public to the relay and to co-members, so the default is the platform and a number, not the host name.
- An existing account has no list. The first upgraded device that is given the phrase writes one from the certificates it can verify. Until then the account behaves as today and cannot remove a device.

### 5.2 Who may remove

- **Another device is removed with the recovery phrase.** The revocation is signed by the account key, which only the phrase gives. So a stolen device cannot remove the others. The command asks for the phrase with a hidden prompt, or reads it with `--phrase-stdin`.
- **A device retires itself without the phrase.** It signs its own `03`. This can only harm the device that signs it.
- **When no device is left,** the person joins a new device with the phrase, as today, and removes the lost one from there.

### 5.3 Removing, and the cuts

`tracker sync devices remove <device>`, in this order, each step saved before it is sent:

1. Sync the keyring, the device list, every stream the account can write, and their rosters.
2. For a lost device, prepare the new keys and post their deliveries (5.4), so no remaining device sees the revocation without its keys waiting.
3. Append the revocation. For each stream it holds a cut: the stream's head sequence at that moment, and a digest of the removed device's envelopes up to it, as in Phase 2a.
4. The relay ends the device's sessions and refuses it from then on.

Every device accepts an envelope signed by the removed device only at or below the cut for that stream, and checks the digest. A stream that the revocation does not name has cut 0. This is what keeps the person's devices alike: without it, each would have to decide by what happened to arrive first.

Changes that the removed device had not sent are lost. For a retiring device, step 1 sends them first.

### 5.4 The key change (Stage 2)

Run for a lost or stolen device; skipped for a retired one.

| Key | What happens |
| --- | --- |
| Keyring key | A new random key, with the next **keyring generation**. Records written from now on use it; the envelope's epoch field carries the generation. Earlier records keep their key, so history stays readable |
| Delivery | The new key is sealed to each remaining device's encryption key, and once under a recovery key derived from the phrase. A device that joins later with the phrase opens the recovery copies of every generation |
| Content keys of own projects | A new epoch for each, written to the keyring at the new generation |
| Own projects that are shared | The owner's side of Phase 2a without a removal: a roster record that only raises the epoch, key updates to the members, and the cut |
| Projects owned by others | Their owners' devices see the revocation in this member's device list and raise the epoch at their next sync, in the same way. Until then, new changes there are sealed with a key the removed device holds |
| Account encryption key | A new seed in the keyring, and a new key bundle that replaces the old key. Replacing is signed by the account key, since today a bundle may only grow. Old seeds are kept to open what was sealed before |
| Op-ID key | Not changed. Changing it would change the wire ID of every op. The removed device learns nothing from it about new ops: their raw IDs are random |
| Device signing keys | Not changed. Each device has its own |

An interrupted removal is finished by the same command, or by any device that is later given the phrase, from the step it reached.

### 5.5 The removed device

- It reads the device list, which the relay keeps serving to it, verifies the signed revocation, and says so: `warning: this device was removed from your account on <date>; its tasks stay here and no longer sync`.
- It keeps its store. `tracker sync enable --join` with the phrase enrols it again as a new device.

### 5.6 Two accounts that certify one device key (TRK-247)

With device lists, a device key listed by two accounts of one roster signs for neither, on every device that has read both lists, until one of the accounts revokes it. The stall this causes is now recoverable, which it was not in Phase 1. A relay can still withhold the end of a list from one device, so devices can differ for as long as it does. That is the same class of limit as a withheld roster entry.

### 5.7 The relay

- Stores and serves device lists, and verifies each entry with a shared verifier.
- Refuses sessions, pushes and pulls for a revoked or retired device, and keeps serving it its own account's device list.
- Stores key deliveries for an account's devices and the recovery copies, and lets a device of the account fetch them.
- Accepts a key bundle that replaces a key when it comes with the account's signature.
- Reports all of this in `Info`, so a client refuses to remove a device on a relay that would not enforce it.

### 5.8 Old clients

Every device of the account must be upgraded before a removal, and the command says so. An old device does not read device lists. It stops at the first keyring record of a new generation; whether it reports "upgrade needed" there, as it should, must be checked in the code. An old device of a co-member keeps accepting the removed device's envelopes if a relay serves them, which a correct relay does not.

## 6. Threat model changes

| Threat | Stage 1 only | With Stage 2 |
| --- | --- | --- |
| The thief syncs with the lost device | Prevented: the relay refuses it | Same |
| The thief, with a relay that cooperates or a leaked relay database, reads changes written after removal | **Not prevented:** the device holds the keys | Prevented for the person's own projects at once, and for others' projects once their owner's device has raised the epoch |
| The thief, with the relay's help, writes as the removed device | Rejected above the cut on every device that has the list; detected by the digest below it | Same |
| The thief opens an invitation or key update sent later | Possible with the relay's help | Prevented: it is sealed to the new account encryption key |
| The relay hides the revocation from one of the person's devices | That device keeps accepting the removed device. Not detected until it sees the list | Same, and that device also stalls, having no key for the new generation |
| The stolen device removes the person's other devices | Prevented: it has no account key | Same |
| The thief has the recovery phrase | Not covered. Start a new account | Same |
| The person loses the phrase and keeps a device | The device works, and can retire itself. It cannot remove another device or recover a new one | Same |
| A retired device was not really wiped | It holds every key up to its retirement. Remove it as lost if in doubt | Same |

## 7. What changes for people

```text
tracker sync devices
#   Mac mini (this device)   added 2026-12-12
#   Linux desktop            added 2026-12-14
#   MacBook                  added 2026-12-18
tracker sync devices remove MacBook
#   Recovery phrase: ********
#   Removed MacBook. It can no longer sync, and nothing written from now on
#   can be read with its keys.
#   3 of your projects and 1 project you own that is shared got new keys.
#   Garden plan, owned by Dana, gets a new key when one of Dana's devices next syncs.
tracker sync devices retire          # on the device itself; no phrase
#   Sent 2 waiting changes. This device no longer syncs; its tasks stay here.
```

`remove --keep-keys` does Stage 1 only, for a device the person trusts was wiped. `tracker doctor` reports an account without a device list, and a removal that is not finished.

## 8. Verification

- In-process tests for each row of the threat table, and the "honest devices end alike" test with a revocation, a cut and a hostile removed device.
- Interruption of a removal at each request, then completion from another device.
- Recovery from the phrase alone after one and after several generations.
- A member's device removed while the owner is offline; the owner's device raising the epoch when it returns.
- Relay tests on both databases for each refusal, and the no-plaintext test extended with a removal.
- An old device of the account, and of a co-member, in each scenario.

## 9. What this leaves ready for pairing

Pairing needs two things: a way to give a new device the account's keys without the phrase, and a way to certify it without the account key. Stage 2 provides the first, since every device has an encryption key that keys can be sealed to. It does not provide the second: list entries that add or revoke are signed by the account key on purpose. A later design could let an `01` entry be signed by an enrolled device. A stolen device could then add an attacker's device before it is removed, so removal would have to cover the devices it added. That is a decision for the pairing design, not this one.

## 10. Decisions for the owner

1. Approach A in two stages, over a new account (B) or relay-only revocation (C)? **Decided 2026-12-23: A, by ADR 0020.**
2. Removing another device needs the recovery phrase. Accept that, or let any enrolled device remove another, which also lets a stolen device do it? Recommended: the phrase. **Decided 2026-12-23: the phrase, by ADR 0020.**
3. Build Stage 1 first and ship it alone, with the limits in section 6 stated, or only together with Stage 2? Recommended: Stage 1 first. **Decided 2026-12-23: Stage 1 first. It may be built, merged and released before Stage 2.**
4. For Stage 2: keys delivered to each device (A), or derived from the phrase with a counter and typed again on each device (A′)? Recommended: A. **Decided 2026-12-23: A, by ADR 0020.**
5. The digest in each cut, as chosen for member removal? Recommended: yes, for the same reason. **Decided 2026-12-23: yes, by ADR 0020. Section 5 still describes the cut by a stream sequence, which a relay restore changes (ADR 0019); the specification must give it the manifest form instead.**
6. For a project owned by someone else, is it acceptable that the new key waits for the owner's device? The alternative, a member raising the epoch of a project they do not own, breaks the single authority of the roster. **Decided 2026-12-23: wait for the owner. After a removal, the command and `tracker sync status` list the projects that still wait for their owner's device.**
7. The device label is visible to the relay and to co-members. A neutral default, with the person's own name for it kept local? Recommended: yes. **Decided 2026-12-23: yes.**
8. The rule of section 5.6 for a key certified by two accounts: adopt it now that it is recoverable? **Decided 2026-12-23: yes.**
9. Should removing a lost device be offered when the person has no other device, by joining a new one first, in one guided flow of `tracker setup`? **Decided 2026-12-23: yes.**

## 11. Documents that change

The encryption specification (threat model, key hierarchy, keyring generations, device list, key deliveries, bundle replacement, authorship rule 1), the wire protocol (device list routes, refusals, `Info`), the glossary (device list, keyring generation, retire), `SECURITY.md`, `PRIVACY.md` (device labels), the user guide (replacing "start over" for a lost device), the plan, [ADR 0020](adr/0020-account-signed-device-list-and-rekey.md), and a note in ADR 0017 that the account encryption key can now be replaced.

# Sharing, Phase 2: removing a member

**Status:** approved by the owner on 2026-12-22, with the decisions in section 10. Built as Phase 2a (TRK-276 to TRK-284; tests and documents in TRK-285, TRK-286 and TRK-288); removing a device (section 9) is a separate design, not built. Tracked as TRK-228.

**As built.** The specifications are authoritative: [encryption](sync-encryption.md#removing-a-member), [wire protocol](sync-wire-protocol.md#removing-a-member). Where the built behaviour differs from the text below:

- **Keyring record `08`, "removal begun".** Before making the new epoch's key, the owner's device appends a keyring record naming the account the key is withheld from. Step 2 below does not have it. Without it, a removal interrupted after the key updates could be continued by another device of the owner as a removal of someone else at the same epoch; the key may already have reached every member, so that person would hold the key of the epoch after their own removal. The first `08` for an epoch decides, and a key for the next epoch with no `08` before it is never used.
- **The cut lists a manifest** of the closed epoch's envelopes, not a sequence number (the change of 2026-12-22 noted below, [ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md)).
- **Until the cut, envelopes of the closed epoch wait;** they are not accepted as section 5.2 says. The stream stalls at the first one, reported as a removal in progress.
- **Key updates have their own routes** on the relay, apart from the mailbox, as section 5.8 says and section 5.3 does not.
- **Steps 6 and 7 are one step,** written in one local transaction after the stream is pulled again, by any device of the owner. Two devices may write it at once, which is harmless.
- **Repair's order follows what the relay accepts.** Roster entries go back in order, the owner's device putting each cut's manifest just before its cut. A removal record with no cut goes back only after the kept envelopes of the epoch it closes, and the owner's repair then finishes the removal. A member may return such a record and then waits for the owner. A removed member's repair restores nothing and does not fail.
- **No container scenarios with a removal yet** (section 8); they are TRK-285.

**Changed on 2026-12-22 while writing the specifications, and accepted by the owner on 2026-12-23 (TRK-270):** the cut no longer names a stream sequence number. It lists the old epoch's envelopes in a manifest, because sequence numbers change when a relay is restored and repaired ([ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md)). Sections 4, 5.1, 5.2, 5.4, 5.5, 5.7, 5.8 and 6 below are updated to match. The specifications' sections on removing a member are authoritative for the details: [encryption](sync-encryption.md#removing-a-member), [wire protocol](sync-wire-protocol.md#removing-a-member).

**Inputs:** the [sharing design](2026-12-21-sharing-design.md) (§12 outlines this phase), the [encryption specification](sync-encryption.md#sharing), the [wire protocol](sync-wire-protocol.md#sharing), [PRD §10](prd.md#10-sharing-designed-in-v1-shipped-in-m4), ADRs 0014 to 0017, and what building Phase 1 taught.

## 1. Intent

Phase 1 lets an owner add people to a project and gives no way to take anyone out. The owner's only answer to a member who should no longer read a project is to move its tasks to a new project. Phase 2 gives the owner a real answer: remove the member, and from that moment the member can read nothing new and write nothing.

The promise is forward-looking only. A removed member keeps every change they already received. No design can take that back, and the documents must keep saying so.

## 2. Goals, non-goals and anti-goals

**Goals**

1. The owner removes a member of a project. The removed account can no longer pull, push or be invited again by accident.
2. Changes written after the removal are sealed with a key the removed member never had.
3. Every remaining device reaches the same verdict about every envelope, as in Phase 1, including envelopes the removed member wrote shortly before and after the removal.
4. The owner withdraws an invitation that has not been accepted.
5. A removed member's device says clearly what happened and keeps its local copy.
6. A relay that cooperates with the removed member gains nothing beyond what that member already had.

**Non-goals**

- Removing one of a person's own devices. Section 9 explains why this is a separate design.
- Making old changes secret again.
- A member removing another member, or removing the owner. Only the owner removes.
- Hiding that a removal happened. The relay sees it, and the remaining members see it.

**Anti-goals**

- A removal that leaves some devices accepting the removed member's later writes and others rejecting them.
- A removal that can strand a remaining member with no way to get the new key.
- A removal that the relay can undo by serving an older roster.

## 3. What Phase 1 already provides

- Roster records are typed, and a device stops a project's stream on a record type it does not know, with a report that an upgrade is needed. So a Phase 1 device cannot misread a roster that holds a removal: it stalls until upgraded. That is the designed behaviour.
- Membership is tied to key epochs: authorship rule 2 already checks an envelope's epoch against the signer's first epoch.
- Keyring record type `05` (a later content key of a shared project) is specified and parsed, and written by no one.
- Own-project keyrings already support a new content key at epoch + 1.
- Devices keep the signed envelopes of shared projects, and repair returns them unchanged.
- A device refuses a roster whose head is below the one it verified, so the relay cannot roll a removal back for a device that has seen it.

## 4. Approaches

### A. Owner-signed removal with a signed cut (recommended)

The owner appends a roster record that removes the account and raises the roster epoch. The relay then refuses the removed account and refuses any new envelope below the new epoch. The owner's device pulls the stream to its head and appends a second record, the **cut**, which commits to a manifest: the list of the old epoch's envelopes. Devices accept an old-epoch envelope that the manifest lists and reject any other.

- For: one authority, as in Phase 1. Every device decides from signed data, so a relay that cooperates with the removed member cannot extend the old epoch. It reuses the roster chain, the mailbox, record `05` and the authorship rules.
- Against: two roster records per removal, and the owner must be online to finish it. A removal is not complete until the cut is written.

### B. Removal without a cut; the relay alone enforces the epoch

Only the removal record. Devices accept an old-epoch envelope from a remaining member wherever it appears, and reject every envelope of the removed account at or after the new epoch.

- For: simpler, one record.
- Against: the removed member still holds the old key. With a cooperating relay they can keep writing at the old epoch and have those envelopes served to devices as if they predated the removal. Devices cannot tell, because a relay sequence number proves no order against the roster. This breaks goal 6.

### C. A group key agreement protocol (MLS)

- Against, as in ADR 0014: it replaces the keyring and the envelope format, needs an ordering service the relay would have to be trusted for, and solves a problem (large, churning groups) that Tracker does not have.

**Decided: A** (owner, 2026-12-22). The second record is the price of not trusting the relay with order.

## 5. How it works

### 5.1 Roster records

Two new record types, both signed by an owner's device like records `01` and `02`:

| Type | Body | Meaning |
| --- | --- | --- |
| `03` remove | `account[32] \|\| new_epoch_be[4]` | The account's membership ends. The roster epoch becomes `new_epoch`, which must be the roster epoch + 1. Refused for the owner's own account and for an account not currently a member. |
| `04` cut | `epoch_be[4] \|\| count_be[8] \|\| manifest_hash[32]` | Epoch `epoch` holds exactly the `count` envelopes whose digests are in the manifest with that hash (5.4). `epoch` must be the closed epoch, not yet cut. |

A member's membership becomes a list of intervals, since a removed person can be invited again: each `02` opens one at the roster epoch of that moment, and each `03` closes it.

### 5.2 Removing

`tracker share remove <project> <person>`, by the owner, in this order, each step saved before it is sent, as inviting does:

1. Sync the project stream and the roster.
2. Make a new content key for epoch N + 1 and write it to the owner's keyring with the conditional append, so the owner's other devices have it.
3. Seal the new key to every remaining member's key bundle and post it to each mailbox as a **key update** (5.3).
4. Append record `03`. From here the relay refuses the removed account on this stream and refuses envelopes below epoch N + 1.
5. Pull the stream to its head, build the manifest of the old epoch's envelopes, upload it, and append record `04` for it.
6. Emit `member.remove` in the project log at the new epoch, so the activity log shows who was removed, by whom and when.
7. Unassign the removed person's open tasks (pending, active and waiting), with ordinary unassign ops at the new epoch (decision 6). They then appear in everyone's next list as unassigned work. Done and cancelled tasks keep the person as their assignee, as history.

Posting key updates before the removal record means a remaining member can never see the removal without a key update waiting for it. An interrupted removal is finished by the owner's next sync from the step it reached. Until step 5 completes, devices accept old-epoch envelopes that arrive, and report the project as "removal in progress".

### 5.3 Key updates

A key update is an invitation of a second kind: the same sealing (X-Wing, HKDF, XChaCha20-Poly1305), the same signature and mailbox, and a header byte that says it carries one epoch key for a project the recipient has already joined. The recipient's device checks that the sender's device is certified by the roster's owner, that the roster it has verified holds the `03` that opens that epoch, and that the epoch is the next one it lacks. It then writes keyring record `05` with the conditional append and deletes the update. It needs no confirmation from the person: they are already a member, and the owner is the only account that can post one.

A member who was offline for several removals receives one update per epoch and applies them in order. The owner's repair posts every key update a member has not yet used, as it does invitations.

### 5.4 The cut, and what devices accept

The **cut manifest** of an epoch is the sorted list of the digests of every envelope of that epoch that the stream held when the owner's device made the cut. Record `04` holds its count and hash, so the manifest proves itself. It is a public object on the relay, of 32 bytes per envelope.

For each envelope pulled from the stream at key epoch `e`, with the signer chosen by rule 1 as today:

- If `e` is the current roster epoch: rule 2 as today, against the signer's intervals.
- If `e` is a closed epoch with a cut: accepted only if the envelope's digest is in the manifest and the signer was a member during `e`. Otherwise rejected, with the same class on every device.
- If `e` is a closed epoch with no cut yet: the envelope waits for the cut. The stream stalls at that envelope and no further.

The verdict does not depend on the order or the sequence numbers in which envelopes arrive, so it survives a relay restore and repair in any order. The relay applies the same test to a push, so history can be returned after a restore and nothing else can be added to a closed epoch.

A device that applied an envelope of the old epoch before it learned of the removal checks it again when the cut arrives. One that the manifest lacks becomes a rejected record, and the view is rebuilt. An honest relay never causes this.

The cost is one pass over the stream by the owner at each removal, and a manifest that every device fetches: about 320 KB for 10,000 changes at the first removal, and only what was written since at later ones. The store needs no new column: a kept envelope's digest is computed from it.

### 5.5 A device's own unsent changes

A remaining member's device may hold changes sealed at the old epoch that it had not pushed when the removal happened. The relay refuses them. Once the device has the new key it seals its own unsent changes again at the new epoch and pushes those.

This is the one case where a device seals an op twice. It is allowed only for an op that the device itself wrote and sealed, whose envelope the cut's manifest does not list. The device waits for the cut before deciding. The "send the exact envelope again" rule gains this exception, and the kept envelope is replaced. An op whose envelope the manifest lists is never sealed again.

### 5.6 The removed member

- The relay keeps serving the roster to any account the roster has ever listed, so the removed device can read and verify the signed `03`. Without this it could not tell a removal from a relay fault.
- The device marks the project **removed**, stops syncing it, keeps its tasks, and prints one line on the next command. `tracker share leave` remains the member's own choice and is a different state.
- Changes it had not pushed stay local and are reported. They can never be sent.
- The person's earlier changes stay in the project and in everyone's activity log. Their open tasks become unassigned as part of the removal (5.2, step 7); the removed device keeps showing its own copy as it last synced it.
- A removed person cannot be assigned a task: `assign` refuses them, as it refuses a name that is not among the project's people. A device that had not yet seen the removal may still assign one. That task stays assigned to the removed person, `share members` counts it, and the owner unassigns it; nothing clears it automatically.
- If they are invited again, a new `02` opens a new interval at the current epoch, and the invitation carries every epoch key, as today.

### 5.7 Withdrawing an invitation

An invited account is on the roster from the moment the invitation is sent, and the owner cannot know whether the invitation was fetched. So withdrawing is a removal with a new epoch. The relay deletes what its mailbox holds for that account and project when it stores the removal record, so no new route is needed. `tracker share remove` does it; there is no separate command.

### 5.8 The relay

- Verifies records `03` and `04` with the shared roster verifier.
- After a `03`: answers the removed account as it answers a non-member for the stream and for mailbox posts to it about that stream, except for reading the roster.
- Refuses an envelope whose epoch is below the roster epoch, unless that epoch's cut is stored and its manifest lists the envelope.
- Stores the cut manifest, and checks it against the record and against the envelopes it holds.
- Deletes the removed account's invitations and key updates for the project with the removal record.
- Keeps key updates apart from invitations, with their own routes, so an earlier client never receives one.
- Reports the new routes and records through a new field or version in `Info`, so a client refuses to remove a member on a relay that would not enforce it.

### 5.9 Old clients

A Phase 1 device stops the project's stream at record `03` and reports that an upgrade is needed. Everyone must upgrade before an owner removes anyone, and `share remove` says so, as `share invite` does today. The system tests gain a Phase 1 device in a project where a removal happens.

## 6. Threat model changes

| Threat | Result |
| --- | --- |
| The removed member reads changes written after removal | Prevented: they are sealed with a key delivered only to remaining members, and the relay refuses the account |
| The removed member, with the relay's help, writes at the old epoch after removal | Rejected on every device once the cut is made: the envelope is not in the manifest. Between the removal record and the cut, a cooperating relay can still let them write; the owner's device closes that window when it finishes the removal |
| The relay hides a removal from a member | That member keeps sealing at the old epoch and the relay, if honest, refuses it; a dishonest relay can keep the member on the old epoch, readable by the removed person. Not detected by that member until it sees the roster. Same class as the Phase 1 limit on withheld roster entries |
| The relay serves an older roster to undo a removal | Refused by every device that has verified the removal |
| The owner's device is lost between the removal and the cut | The removal stands; old-epoch envelopes wait. Another device of the owner finishes the cut. With no owner device, the project stalls at the first old-epoch envelope after the removal: a limit, since only the owner can sign roster records |
| A remaining member never receives a key update | Their device reports that it waits for a key; the owner's sync and repair post it again |
| The removed member keeps the op-ID key | They can recognise, with the relay's help, the wire IDs of changes they already knew. They learn nothing new. The op-ID key is not changed, because changing it would change the wire ID of every existing op |

## 7. What changes for people

```text
tracker share remove <project> <person>
#   Removed Dana from YouTube channel (YT).
#   Dana keeps what they already received, and can read nothing written from now on.
#   2 open tasks that were assigned to Dana are now unassigned.
tracker share members YT
#   Ray (me, owner)   ...   owner
#   Dana              ...   removed
```

On Dana's device: `warning: you were removed from YouTube channel by Ray; its tasks stay on this device and no longer sync`.

The activity log gains "removed Dana from the project". The TUI and the Neovim plugin show removed people as they show people who left, and leave removing to the CLI.

## 8. Verification

- In-process tests for each row of the threat table and each rule of 5.4, with the same "honest devices end alike" test as Phase 1, now including a removal, a cut and a hostile removed member.
- Interruption of a removal at each request, then completion by another device of the owner.
- Property test of the interval rule against random sequences of add, remove and re-add.
- Relay tests on both databases for every new refusal, and the no-plaintext test extended with a removal.
- Container scenarios: remove while the member is offline; remove with a remaining member offline through two removals; a Phase 1 device in the project; repair after relay loss with a removal in the roster.

## 9. Removing a device is a separate design

The outline in the sharing design put device removal in this phase "by the same mechanism". It is not the same mechanism. Every device of an account holds the keyring key and the op-ID key, and both are derived from the recovery phrase. A removed device still holds them, and nothing can be re-derived to exclude it. Removing a device therefore needs one of:

- keyring keys that are random and delivered to each remaining device under a per-device key, with the phrase kept only for recovery; or
- a new account secret, which changes the account ID and so the share code and every roster the person is on.

Both reach into the account model of the personal-sync release, not only into sharing. It deserves its own design, threat model and ADR. Decided (owner, 2026-12-22): member removal is built first as Phase 2a, and device removal is designed separately as Phase 2b.

## 10. Decisions

The owner decided these on 2026-12-22.

| # | Question | Decision |
| --- | --- | --- |
| 1 | Approach A, with two roster records, or the simpler B that trusts the relay with order? | A |
| 2 | Include the digest in the cut? | Yes. Since ADR 0019 the digest covers a manifest that lists the epoch's envelopes |
| 3 | Split device removal into its own design (section 9)? | Yes: Phase 2a is member removal, Phase 2b is device removal |
| 4 | Is the removed member's device told? | Yes, by the signed record it can verify (5.6) |
| 5 | Does withdrawing an invitation always change the key, or may it only delete the mailbox item? | It always changes the key (5.7) |
| 6 | What happens to the removed person's open tasks? | They become unassigned as part of the removal, and are not reassigned to the owner (5.2, step 7). Done and cancelled tasks keep the person as assignee, for accurate history. A task assigned to them later, by a device that had not seen the removal, is not cleared automatically (5.6) |

## 11. Documents that change

The encryption specification (roster records, authorship rule 2, key updates, the re-sealing exception, the threat table), the wire protocol (routes, refusals, `Info`), the glossary (removed, cut, key update), `SECURITY.md`, `PRIVACY.md`, the user guide, the plan, and a new ADR for the cut.

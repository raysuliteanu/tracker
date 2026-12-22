# Sharing design

**Status:** Approved by the owner 2026-12-21. Tracked by TRK-60; tasks are in Tracker under the `m4` label. Decisions are recorded in ADRs [0014](adr/0014-sharing-before-web-ui.md) to [0017](adr/0017-one-hybrid-encryption-key-per-account.md).
**Inputs:** [PRD §10](prd.md#10-sharing-designed-in-v1-shipped-in-m4), [architecture §9.5](architecture.md#95-sharing-m4), the [encryption specification](sync-encryption.md), the [wire protocol](sync-wire-protocol.md), ADRs [0004](adr/0004-sync-identities.md) and [0005](adr/0005-account-identity-and-inbox.md).
**Scope:** the design of sharing as a whole, and Phase 1 in enough detail to plan. Phases 2 and 3 are outlined so that Phase 1 does not block them. Exact byte frames and routes are written into the two specifications as the first tasks of the milestone, as M2 did.

## 1. Intent

A person who uses Tracker alone can let another person read and edit one of their projects, without moving to another tool and without exposing their other projects. The owner decided on 2026-12-21 that this is worth more than a web UI, because the CLI and TUI already cover personal use. Sharing therefore becomes milestone M4 (release v3), and the web UI becomes M5 (v4).

Sharing may ship in several releases. The PRD may be revised where building it teaches something.

## 2. Goals, non-goals and anti-goals

**Goals of Phase 1**

- An owner invites a person to one project. Both read and edit its tasks, on all of their devices, offline first.
- The relay still sees only ciphertext and routing data. It cannot read the project, add a member, or make one member's change look like another's.
- Every member can check who wrote each change. The activity log names people.
- Tasks can be assigned to a member, and the next list shows a person their own work.
- Nothing changes for a user who never shares: no new prompt, no new network request, no new secret.

**Non-goals of Phase 1** (later phases, §12)

- Removing a member, withdrawing an invitation, removing a device, key rotation.
- A client that talks to more than one relay. The owner and the member must have accounts on the same relay.
- Standing grants, private projects, owner transfer, the export window, account deletion.
- Email addresses, invite links, or any identity other than the share code.
- Comments, notifications, read-only members, more roles than owner and member.
- TUI screens for inviting and accepting. The TUI shows shared projects, people's names and who a task is assigned to, can assign, and gains a Mine view (§6.8); the `tracker share` commands stay in the CLI.
- Views that a person defines themselves, in the TUI or the CLI. They are a separate enhancement (TRK-230) and would probably be local to a store.

**Anti-goals** (the design has failed if any of these is true)

- A person's unshared projects become visible, or even countable more precisely than today, to a member or to the relay because they shared one project.
- The relay or its operator can read a shared project by substituting a key during an invitation.
- A local command waits for the network or for a secret because a project is shared.
- Stores, exports or relay data written by 0.2.x stop working.

## 3. Constraints

- The architecture's principles stand: the log is the truth, the core is pure, the relay cannot read content (`tracker-server` depends on `tracker-proto` only), and there is no custom cryptography.
- PRD S-8: key establishment between people must be hybrid classical and post-quantum.
- Historical ops are never rewritten (ADR 0004). An enrolled device does not hold the recovery phrase, the account root or the account signing seed; it holds its device seed, the keyring key and the op-ID key.
- `tracker-core` and `tracker-crypto` must keep building for `wasm32-unknown-unknown`.
- Sharing is behind a `sharing` Cargo feature that implies `sync`. It is in the default features of `tracker-cli`.
- Sharing ships in alpha releases without the independent review. The review ([TRK-113](implementation-plan.md)) is required before general availability and now covers the sharing key model too.

## 4. Decisions made with the owner

| # | Decision |
| --- | --- |
| 1 | Sharing is M4 (v3); the web UI is M5 (v4). |
| 2 | Three phases. Phase 1: invite, read and edit, assign, authorship. Phase 2: removal, rotation, device removal. Phase 3: several relays, private projects, standing grants, owner transfer, the export window. |
| 3 | Phase 1 needs both people on the same relay. |
| 4 | A person is named by a **share code** that the invitee gives the owner over any channel. No email. It is presented as the security-forward choice. Email lookup or invite links may be added later from feedback, possibly with the web UI. This closes OPEN-18: a verified email is not required. |
| 5 | The next list shows tasks assigned to me and unassigned tasks. `--everyone` shows all. |
| 6 | Commands are `tracker assign <task> <person>`, `tracker unassign <task>`, and `--for <person>` on `add`, `list` and `next`. `me` is accepted as a person. Output says "Assigned to". The JSON field stays `assignee`. |
| 7 | A person has a display name, visible to the members of projects they are in. |
| 8 | A shared project whose key collides with one of the invitee's projects gets a local alias on the invitee's device. |
| 9 | Approach A of §5. |

## 5. Approaches

**A. An owner-signed roster beside each shared project (chosen).** Membership is a small signed list on the relay, written only by the owner. The envelope signature that every uploaded op already has becomes the proof of authorship, checked against the roster. Project keys are wrapped to one hybrid key per account and reach a person's other devices through their own keyring.

- For: membership has one authority, so it never needs merging. It reuses three mechanisms that exist and are tested: envelope signatures, the keyring's conditional append, and keyring delivery to a person's devices. All history uploaded before sharing already satisfies the authorship rule. Removal in Phase 2 becomes "a new key epoch and a roster entry".
- Against: a device must keep the original envelopes of a shared project, because nobody else may sign another person's op again. The relay sees which accounts are members, which [PRD §11](prd.md#11-privacy-data-and-the-server) already allows.

**B. Everything inside the encrypted stream.** Membership as encrypted `member.*` ops, a signature on every op, and a plain access list on the relay.

- For: authorship travels with the op through export and re-encryption.
- Against: membership has to be merged like task data, which is hard to get right when an owner's two devices add and remove concurrently. A new member needs the key before they can check that they are a member. The relay's access list is a second, unauthenticated copy. Signing needs the device secret on every local write, or history ends up in two formats. It hides nothing more, since the relay still sees the access list.

**C. A standard group protocol (MLS, RFC 9420).** Reviewed, with efficient rotation and forward secrecy.

- Against: it assumes ordered delivery and devices that come online often. A new member cannot read earlier history by design, and the PRD gives members the project's whole activity log. Its post-quantum suites are not settled.

The owner chose A on 2026-12-21.

## 6. How Phase 1 works

### 6.1 Terms

| Term | Meaning |
| --- | --- |
| Person | The human. Identified in ops by the person ID of their account (ADR 0005). |
| Account | A sync account on a relay. Its ID is the SHA-256 of its account public key. |
| Owner | The person whose account owns the project's stream. One per project. |
| Member | A person on the project's roster who is not the owner. "Members" in user-facing text includes the owner. |
| Share code | A person's account ID, encoded for copying. Public, not secret. |
| Key bundle | A person's public encryption keys (one in Phase 1) and person ID, signed as a whole by one of their devices, held by the relay. |
| Roster | The owner-signed list of a project's members, in its own stream on the relay. |
| Mailbox | A per-account queue on the relay where an owner leaves a wrapped invitation. |

### 6.2 What people do

```sh
# Dana, once:
tracker config set name "Dana"
tracker share id
#   Your share code (public; send it to the person inviting you):
#   tracker-share-1-4k2m9-...-x7q

# Ray:
tracker share invite youtube tracker-share-1-4k2m9-...-x7q
#   Invited 4k2m… to YouTube channel (YT).
#   They will be able to read the whole project, including its history.
#   An invitation cannot be withdrawn in this version.

# Dana:
tracker share invites
#   1  YouTube channel   from Ray (tracker-share-1-9d0c…)
tracker share accept 1 --from tracker-share-1-9d0c…
#   Joined YouTube channel as YT. 143 tasks.

# Either:
tracker share members youtube
tracker assign YT-12 dana
tracker add "Cut the trailer" --project youtube --for dana
tracker next                 # mine and unassigned
tracker next --everyone
tracker list --for dana
tracker unassign YT-12
tracker share leave youtube  # Dana only: stops syncing it on her devices
tracker share rejoin youtube
```

- `share id` enables nothing by itself beyond publishing the key bundle. It fails with a usage error if sync is not enabled or no name is set, and says what to run.
- `share invite` checks that the code names an account on this relay, and otherwise says that the person must sync with this relay first.
- `share invite` prints the two warnings above. With `--json` they are fields.
- `share accept` needs the inviter's share code: `tracker share accept 1 --from <code>`. Without it the command refuses, unless the inviter already owns a project this person has joined or `--unverified` is given. Otherwise the relay, which sees that an owner added someone, could send its own invitation in the owner's name and read what the invitee writes. So two people who share exchange codes both ways.
- `share decline <n>` deletes the invitation from the mailbox. The owner still sees it as pending.
- Running `share invite` again for a person already on the roster sends the invitation again and adds no roster entry. This covers a declined or lost invitation.
- `share leave` stops syncing the project on all of the person's devices; its tasks stay in the store, marked as left, and local changes wait until `share rejoin` (§6.7). It revokes nothing: the person stays on the roster until Phase 2. `tracker share rejoin <project>` undoes it and needs no new invitation.
- Only the owner can invite. Members cannot rename, archive, re-key or change the ranking mode of the project; the command fails with the conflict exit code and names the owner.
- Every command has `--json`, and none prompts.

### 6.3 Identity: the key bundle

Each account that shares or is shared with has one hybrid encryption keypair: X25519 with ML-KEM-768, combined by the X-Wing construction (crates in §11).

- The first sharing command on any of a person's devices generates a random 32-byte seed for it and appends it to the person's keyring as a new record type, with the usual conditional append. Every device of that person then derives the same keypair. A second, different seed record is a keyring error, as for the person record.
- The device then publishes the **key bundle** to the relay: the encryption public key, the person ID, the device ID, and a signature by that device. Anyone verifying a key bundle checks three things in order: the account public key hashes to the account ID they were given; the device certificate is signed by that account key; the card is signed by that device. The relay therefore cannot substitute a key for a share code.
- No recovery phrase is needed, because any enrolled device already acts for its owner (the M2 trust model). A compromised device could publish a key bundle first. That is inside the existing limit: such a device already reads everything.
- A key bundle only grows. It holds one key per algorithm, and Phase 1 defines one algorithm, so one key. A later algorithm is added beside it; no key is changed or removed. The relay refuses a bundle that does not extend the stored one, and a client that has verified a bundle treats one that does not extend it as a relay fault. A sender uses the strongest algorithm it supports in the bundle. Because the list is signed as a whole and never shrinks, the relay cannot make a sender fall back to a weaker algorithm.
- The share code is `tracker-share-1-` followed by the account ID and a short checksum in base32, in groups joined by `-` so that it is one word in a shell. The version leaves room for a code that also carries a relay address in Phase 3.
- The display name is not in the key bundle, since the relay would see it. It travels inside the project (§6.7) and inside invitations.

The static key gives no forward secrecy: someone who later obtains a person's keyring key and has recorded the relay's data can open old invitations. The keyring key already has that property for everything else.

### 6.4 Membership: the roster

A shared project has a **roster** on the relay, addressed by the owning account and the project stream. It is created by the owner's first invitation. A project without one is not shared and behaves exactly as today.

- Entries are public signed frames, not ciphertext, so that the relay can use them. Their encoders live in `tracker-proto` with known-answer vectors, like the existing frames.
- Each entry carries: the owner account ID, the project stream ID, its index, the hash of the previous entry, a record, the signing device ID and a signature. The first entry names the owner's account key and person ID.
- The Phase 1 record is **add**: the member's account ID, account public key, person ID, and the project's key epoch at that moment. Phase 2 adds **remove** with the new epoch. Unknown record types stop the stream for that client with an "upgrade needed" report; they are never skipped, because skipping a removal would be unsafe.
- The relay accepts an entry only from a device of the owning account, with a valid signature, the next index, and an `if_head` that matches, exactly as for the keyring. So two of the owner's devices cannot fork the roster: the loser refreshes and retries.
- Clients verify every entry against the owner's account key, the index sequence and the hash chain, and keep the verified roster locally. The relay cannot add a member or reorder entries. It can withhold the newest entries, which is the existing limit that a relay can withhold records.
- Person IDs must be unique in a roster, and the owner's client refuses to add a key bundle whose person ID is already there. Otherwise a member could claim the owner's person ID and sign changes that display as the owner's. One consequence: a member who starts over with a new account after a leaked phrase keeps their person ID through the import, so they cannot be invited again until Phase 2 can remove the old account.
- The relay derives its access rule from the roster: the accounts on it may read the project stream and the roster, write to the project stream, and fetch the device records of the other accounts on it. A stream outside a caller's access stays indistinguishable from one that does not exist.
- The owner's other devices learn that a project is shared from a keyring record that the inviting device writes first, so the keyring stays the authority on what a device syncs. An envelope signed by an unknown device triggers a roster refresh before it is treated as a relay fault.

Routes gain a way to name the owning account of a stream, since the relay currently looks streams up under the caller's own account. The envelope header already carries the owning account's ID, as the encryption specification anticipated.

### 6.5 Key delivery: invitation and acceptance

To invite, the owner's device:

1. Fetches and verifies the invitee's key bundle from the share code.
2. Appends the **add** entry to the roster.
3. Encapsulates to the invitee's encryption key, derives an AEAD key from the shared secret with HKDF, and seals an invitation: the project ID, the project stream ID, every epoch's content key, the project's op-ID key, the project's name, and the owner's display name. The associated data binds the sender account, the recipient account and the stream.
4. Signs it with the device key and posts it to the invitee's mailbox.

The relay accepts a mailbox item only if the sender owns a roster that lists the recipient, so strangers cannot fill a mailbox. Each step is persisted before it is sent and can be repeated safely; an invitation interrupted after step 2 is finished by the next sync.

To accept, the invitee's device:

1. Verifies the sender's device against the roster's owner account, verifies the roster, and checks that it lists the invitee's own account and person ID.
2. Opens the invitation with the encryption key derived from the keyring seed.
3. Refuses, before writing anything, an invitation whose project ID the store or the keyring already holds, whether as the person's own project or as another shared one. The keyring treats a second stream for a project as an error that stops all sync, so this check is what keeps a hostile or mistaken invitation from causing one. The message says that the owner can move the tasks to a new project and share that.
4. Appends new keyring record types that hold the shared project's mapping (project, stream, owning account and its public key, op-ID key) and its epoch keys. New types are used, not the existing wrapped-key type, so that a 0.2.x client on the same account skips them with its "upgrade may be needed" notice and does not try to sync a stream it cannot address.
5. Deletes the mailbox item once the keyring records are confirmed, then pulls the project stream from the start.

The person's other devices pick the project up from the keyring on their next sync. The keyring's rule holds: the verified keyring, not relay discovery, decides which project streams a device applies.

An attacker who knows a person's share code and has an account on the same relay can invite them to a project of the attacker's own under any display name. The harm is a misleading invitation, not disclosure. The mitigations are the visible sender code, `--from`, and the relay's invite codes.

### 6.6 Authorship and what a member may write

Today the sync engine checks that an envelope's signer is a certified device of the account. For a shared project the rule becomes, in the engine's decode step and before the fold:

1. **Signer.** The signing device must be certified by an account on the verified roster. The device ID alone does not identify the account, so the signer is the roster account whose certified device with that ID verifies the signature.
2. **Epoch.** The envelope's key epoch must lie within that account's membership: from the epoch recorded when it was added, until the epoch of its removal (Phase 2). The owner's membership starts at epoch 1. This depends only on the envelope and the roster, not on arrival order or clocks, so every device decides the same way.
3. **Actor.** For a member's envelope, the op's actor must be that member's person ID. For the owner's envelope, any actor is allowed: the owner's history holds actors from before their devices adopted one person ID, and from imports, and the owner vouches for what they upload (ADR 0004). Every device stores who signed each op, and the activity log names the signer when it is not the actor ("Dana, uploaded by Ray"), so the owner cannot pass a change off as a member's unseen. An earlier draft refused an owner's op that named a member; the specification review showed that devices would then disagree as the roster grew.
4. **Kind.** A member's envelope may carry task, label and dependency ops, and a `member.set` op for their own person (§6.7). Project ops, `member.invite`, and a `member.set` for someone else, are refused.

An envelope that fails rule 1 is "not authentic" and stops the stream after a roster refresh. One that fails rules 2 to 4 is "authentic, not applicable": it is stored as rejected, the cursor advances, and `sync status` reports it. These are the existing classes in the encryption specification, and every device reaches the same verdict.

The engine applies the same rules to an op kind it does not know yet, so it stores the signer's account with a skipped op and decides when a later version understands the kind.

The relay enforces only write access. It cannot check rules 3 and 4, because it cannot read ops. So a member with a modified client can do no more than a member may do, but the following stays possible and is accepted as a limit: a member can set a clock up to 24 hours ahead and win conflicts until then, and can write any task field. Members are people the owner chose to trust with the project.

One existing rule must be settled on the way. The encryption specification rejects an op whose HLC device differs from the envelope's signer, and also says a device may upload imported history. The engine does not make that comparison today (`decode_entry` in `tracker-sync`); only the core checks that an op's device matches its own clock. The first specification task makes the text say one thing: the signer need not be the op's device, because rule 3 is what binds an op to a person, and imported history must stay uploadable. It is recorded as a bug in Tracker.

**Keeping envelopes.** Because the envelope signature is the proof, a device keeps the envelope of every op in a shared project: those it pulls and those it pushes. A member's device never seals another person's op. An owner's device may seal again only ops of the owner's account whose envelope it does not hold, which covers history from before the project was shared. Storage for a shared project roughly doubles; a personal project is unaffected.

**Repair.** `tracker sync repair` changes in four ways:

- It works stream by stream. A shared project that cannot be repaired yet is reported and skipped, and the person's own projects are still repaired. Today one fault stops the whole repair.
- For a shared stream the relay accepts a push from any account on the roster, of an envelope signed by a certified device of any account on the roster within its membership epochs. This replaces "the signer is the bearer's device" for shared streams only, and lets one person return another's envelopes unchanged.
- A device certificate proves itself, since the account key signed it. So a repair may register again any device of the caller's own account, or of an account on a roster the caller shares, from the stored record. This grants nothing: a session still needs proof of the device key.
- The owner's repair restores the account, the keyring, and the roster from its stored signed entries, then the envelopes. A member's repair restores their own account and returns the envelopes they hold once the owner's stream and roster exist again; until then it reports that the project waits for its owner. An op of another person whose envelope a device does not hold is reported and never sealed again.

Every step stays idempotent, so several people can run repair in any order and again.

**Moving to another relay.** `tracker sync repair --relay` is refused while the store holds a shared project, as owner or member, because Phase 1 has one relay per store and the other people would be left behind. The message names the projects. Phase 3 lifts this.

### 6.7 People, names and assignment

- A new op kind, `member.set`, carries a person ID and a display name. A display name is 1 to 50 characters with no control characters. The fold keeps one name per person per project, last writer wins. A person's device emits it when it joins a project and when the configured name changes. The owner's device emits its own when it first shares the project.
- A second new kind, `member.invite`, is emitted by the owner with each roster entry and carries the invited person ID and account ID. It has no authority, which stays with the roster. It exists so that the activity log records who was invited, by whom and when, as PRD §10.2 requires; the first `member.set` of a person records that they accepted.
- Leaving is a keyring record of the person who leaves, so that all of their devices stop syncing the project; rejoining is a later record, and the latest one decides. The keys stay in the keyring. Before it stops, the device emits a `member.set` with a "left" flag, and a rejoining device clears it. The flag is information for the other members and has no effect on access.
- `tracker share members` joins the roster (who has access) with these ops (names and dates), and marks the owner, people who have not accepted yet (on the roster, no `member.set`), and people who left.
- A person is named in commands by display name, ignoring case, by `me`, or by a prefix of their share code. A name that matches two people is refused as ambiguous with exit code 4, like an ambiguous task name.
- `assign` writes the existing `assignee` field with a person ID. The command refuses a person who is not on the project's roster. The fold does not validate it, like status transitions, so a stale value shows as an unknown person, never as an error.
- The activity log shows each op's actor by display name.
- A recurring task's next occurrence still does not copy the assignee (PRD §6.4).

### 6.8 The next list

`rank` gains the current person and a flag. A task assigned to someone else is not eligible unless the flag is set; the CLI sets it for `--everyone`. `--for <person>` shows that person's eligible tasks. A task with no assignee is eligible for everyone. A blocker names its assignee: `blocked by YT-9 (Dana)`.

The TUI has two views today, Next and All. Next follows the rule above. A third view, **Mine**, lists every open task assigned to me, including waiting ones, in the order of `tracker list --for me`; it is the answer to "what have I taken on", where Next answers "what should I do now" and still includes unassigned work. It is shown in every store, and without a shared project it is simply empty until the person assigns something to themselves.

Without sync, "me" is the store's local account ID, which is what ops already use as the actor. In a store with no shared project nothing changes, and the golden ranking fixtures keep their results. This revises PRD §7.1.

### 6.9 Project keys and task numbers

- The owner's project key arrives with the project. If it is free on the invitee's device, it is used. If one of the invitee's own projects has it, the device derives a free alias from the project name with the existing key derivation and prints it at `share accept`. The alias is local to a store, is never sent, and can be changed. The owner's key still resolves the project wherever it is unambiguous.
- Two people can take the same task number while offline. ADR 0007 already covers that: both keep the number and are shown with a suffix.

### 6.10 The relay

- New stored data: key bundles, roster streams and a derived membership table, and mailbox items. No new plaintext about tasks or projects. The AC-27 database test is extended with a shared scenario that also seeds display names.
- Stored bytes of a shared stream count against the owner's quota. The rate of new ops counts against the account that pushes. A full owner quota returns the existing `quota_exceeded` to a member, and the member's ops wait in the outbox.
- `GET /v1/info` gains a field saying that the relay supports sharing. A client talking to an older relay fails `share` commands with a clear message and makes no other request.
- New routes are additions to `/v1`. Existing routes and frames do not change meaning, so a 0.2.x client that shares nothing keeps working against a newer relay.
- **Upgrade every device before sharing.** A 0.2.x device of the owner that meets a member's envelope cannot find the signer, reports a relay fault and stops pulling that project until it is upgraded; its cursor is kept, so it resumes afterwards. It gets an "upgrade may be needed" notice earlier, from the new keyring record that the first sharing command writes. `share id` and `share invite` say this, the user guide says it, and no 0.2.x patch release is planned: these are alpha releases with few users.
- Logs record decisions, not relationships ([relay issues](relay-issues.md)): an access refusal is logged with shortened IDs, and no log line pairs an owner with a member.
- `tracker-server` still depends only on `tracker-proto`. It verifies roster, key bundle and mailbox signatures with `ed25519-dalek` and never sees the encryption key's private half or any shared secret.

### 6.11 Local store and crates

- `tracker-store`: tables for the verified roster, the shared-project mapping, kept envelopes, the signer account of each op in a shared project, mailbox state, and the local project alias; a `people` view table filled by the fold. One forward-only schema version. All of them are sync tables or droppable view tables; the log format does not change.
- `tracker-core`: the `member.set` kind and its fold, the eligibility rule, and the ranking explanation. No clock, no I/O.
- `tracker-crypto`: the hybrid KEM behind a small interface, invitation sealing and opening, with known-answer and negative tests. No I/O.
- `tracker-proto`: roster, key bundle and mailbox frames and wire types, with vectors.
- `tracker-sync`: the engine rules of §6.6, roster and mailbox sync, and the invite and accept flows, each resumable.
- `tracker-app`: person lookup, assignment, and the calls the CLI and TUI share.
- `tracker-cli`: the `share`, `assign` and `unassign` commands and the new options. `skills/tracker/SKILL.md`, `USER_GUIDE.md` and the JSON schemas change in the same tasks.
- `tracker-tui`: shows shared projects, names and assignment; assign from the task form; the Mine view.

Sync state stays keyed so that a second relay can be added in Phase 3 without rewriting it: new tables carry the owning account of a stream, and nothing new assumes that every stream belongs to the enrolled account.

Export: a state or log export of a store includes the shared projects it holds, as today, since they are ordinary ops. Importing one into a new account creates projects that the importer owns and that are not shared. Envelopes are not exported.

## 7. Threat model changes

Added to the encryption specification's threat model:

| Threat | Result |
| --- | --- |
| The relay substitutes a key during an invitation | Detected: the key bundle must chain to the share code |
| The relay adds an account to a roster, or reorders it | Detected: owner signatures, indexes and the hash chain |
| The relay withholds roster entries or invitations | Possible, as for any record; the effect is delay or denial, not disclosure |
| A member forges another member's change | Rejected by every honest client (§6.6) |
| A member changes project settings or the roster | Rejected by every honest client and, for the roster, by the relay |
| A member reads the owner's other projects | Not possible: they hold one project's content keys and its op-ID key only |
| A member's clock or client misbehaves within their rights | Accepted limit; visible in the activity log |
| A member or their device is compromised | They read the project, including everything written until they are removed (Phase 2). Phase 1 has no removal: the way out is to move the tasks to a new project with `tracker move --all-from` |
| A stranger with a share code sends a misleading invitation | Possible on the same relay; mitigated by the shown sender code and `--from` |
| A quantum attacker records relay data now | Invitations are protected by the hybrid KEM; signatures and TLS remain classical, as in M2 |

The relay now also sees, for a shared project, which accounts are members and when they are added. It still does not see names, project names or content.

## 8. Verification

- Core: table tests for eligibility and `member.set`; the convergence proptest extended with `member.set` and assignment.
- Crypto: X-Wing known-answer vectors; invitation tests for tampering, a wrong recipient, a wrong stream and a wrong sender.
- Proto: vectors for every new frame, shared by client and relay.
- Relay: access tests for every new route from the owner, a member, a non-member and an unauthenticated caller; roster compare-and-append races; mailbox spam refusal; quota charging.
- Sync, in process with simulated clients: invite and accept with several devices on each side; an interrupted invitation and an interrupted acceptance; each rule of §6.6 with a hostile member client; a roster that the relay truncates or reorders; repair of a shared project by the owner and by a member in either order, with a lost account, a lost roster and a missing envelope; a relay move refused; leave and rejoin across two devices; an invitation for a project ID already held; an invitation sent twice; a 0.2.x-format keyring and a client that meets the new record types.
- CLI: snapshots and schema validation for every new command and option; the exit-code table.
- AC-27 with a shared scenario.
- System tests in containers (§8.1).
- Dogfood: the owner shares the `tracker` project between two accounts on the hosted or home relay before the release.

### 8.1 System tests in containers

M2 was validated by a person on two machines with the [runbook](m2-runbook.md). Sharing doubles the parties, so the same checks are automated with Docker Compose, and the runbook shrinks to what needs real hardware or a person.

- **Topology.** A test compose file starts the relay behind Caddy with its internal certificate authority, so clients use real HTTPS and the real certificate path, and one container per device: two for the owner, two for a member, one for a person who is not a member. Each has its own `TRACKER_HOME` volume, runs the real `tracker` binary and daemon, and trusts Caddy's root. A further device container runs the released 0.2.x binary, for the upgrade case of §6.10.
- **Driver.** One script runs scenarios with `docker compose exec`, using only the public CLI with `--json`, `--phrase-stdin` and exit codes, so it also tests that the CLI is automatable. It compares stores with the existing `scripts/compare-state.py`.
- **Scenarios.** The M2 runbook's parts 1 to 4 (enroll, join, offline edits on two devices, merge) and then sharing: share code, invite, accept on one device and arrival on the other, concurrent edits by two people, assignment and the next list, leave and rejoin, a hostile duplicate invitation, the old client stalling and resuming after upgrade.
- **Faults.** Disconnect a container from the network for offline and partition cases. Stop the relay and restore its volume from an earlier snapshot for repair, by the owner and by the member in both orders. Run a device with a shifted clock (`libfaketime`) for the quarantine rule.
- **Where it runs.** `just system-test` locally and a separate GitHub Actions job. It is not part of `just ci`, which stays fast and needs no Docker.
- **Still manual.** macOS-only behaviour (the Keychain choice, `daemon install` under launchd surviving a reboot), systemd units on a real Linux login, and a second person following the guides unaided. The runbook keeps only these.

The M2 scenarios are automated first, as a task that does not depend on any sharing code, so the harness is proven against behaviour that is already known to work.

New acceptance criteria are added to the PRD with the revision in §10.

## 9. Left to the builder

- Exact frames, record type numbers, route names, table layouts and the base32 alphabet, within the rules above. They are fixed in the specifications before code.
- How the engine caches other accounts' device records, and how a roster refresh is scheduled.
- The wording of command output, within the examples.
- How much of the TUI work fits Phase 1 beyond display and assignment.

## 10. Documents that change

| Document | Change |
| --- | --- |
| [PRD](prd.md) | §4, §12, §15: sharing before the web UI. §7.1: eligibility. §10: phases, share codes in place of email, invitations that cannot be withdrawn in Phase 1. §11: what the relay sees. S-1 stays. New acceptance criteria for Phase 1. |
| [Architecture](architecture.md) | §4 diagram and crate list, §5.2 op kinds, §8 (roster streams, mailbox, access), §9.2, §9.3 and §9.5, §12, §15. OPEN-18 resolved. |
| [ARCHITECTURE.md](../ARCHITECTURE.md), [README](../README.md) | Milestone order; the overview's sharing paragraph. |
| [Encryption specification](sync-encryption.md) | Threat model, the key bundle, the roster, invitations, new keyring types, the authorship rules, kept envelopes. |
| [Wire protocol](sync-wire-protocol.md) | New objects and routes, access rules, quotas, `Info`. |
| [Implementation plan](implementation-plan.md) | §2 table and the outlines of M4 and M5. Task detail lives in Tracker. |
| ADRs | New: milestone order; share codes as identity; the roster and envelope authorship; one hybrid encryption key per account. Each updates the index. |
| [User guide](../USER_GUIDE.md), the agent skill, JSON schemas | With the commands. |

## 11. Hybrid KEM crates

A throwaway spike (Opus 5.5, 2026-12-21) compared implementations of X-Wing (X25519 with ML-KEM-768) against a copy of this workspace.

**Selection: RustCrypto `x-wing` 0.1.1**, with the `zeroize` feature and without `getrandom`, on `ml-kem` 0.3.8 and `x25519-dalek` 3.0.0.

| Check | Result |
| --- | --- |
| Known-answer tests | The three vectors of the X-Wing draft pass, natively and on `wasm32` |
| WebAssembly | `just wasm-check` builds; `no_std`, no `getrandom` in the tree |
| Workspace checks | `cargo deny check`, `scripts/check-crate-deps` and the existing `tracker-crypto` tests pass |
| Dependencies | Nine new crates, all RustCrypto or dalek; none conflicts with a locked version. `sha3` is new to the tree |
| Randomness | The keypair is built from a 32-byte seed and encapsulation takes 64 supplied bytes, so `tracker-crypto` keeps drawing from its own fallible source |
| Sizes | Public key 1216 bytes, seed 32, ciphertext 1120, shared secret 32 |
| Speed | Tens of microseconds for each operation |
| Secrets | The decapsulation key is wiped on drop; the returned shared secret is not, so wrap it in `Zeroizing` |

`libcrux-kem` 0.0.12 gives identical bytes but was not chosen: its dependency tree fails `cargo deny` on an unmaintained crate (RUSTSEC-2026-0173), it adds 31 lock entries, its X-Wing wrapper is marked "pre-verification" and does not wipe its seed, and only parts of its ML-KEM are formally proven.

Limits to record in the encryption specification and to put before the reviewer:

- **No independent audit** of `x-wing` or `ml-kem` exists, by their own READMEs. This is review evidence of the same kind as the M2 table's weaker rows, and it is the largest item the independent review must cover.
- **X-Wing is an Internet-Draft** (`draft-connolly-cfrg-xwing-kem`, revision 11, an independent submission, not a CFRG document). The crate implements revision 06; the test vectors of 06 and 11 are byte-identical. Algorithm `01` is therefore pinned to revision 06, and the key bundle and the invitation carry an algorithm tag, so a changed final version can be added beside this one without replacing any key.
- **Deterministic encapsulation is a hidden API** in 0.1.1 (`encapsulate_deterministic`). Pin the version, and prefer `encapsulate_with_rng` with an adapter that serves exactly 64 bytes drawn beforehand, which uses only public API.
- **Low-order X25519 input.** The default key type accepts a non-contributory X25519 share, as the draft permits, because the ML-KEM part still protects the secret. Use the default; say so in the specification.
- NIST's ML-KEM-768 vectors were not run in the spike, only the X-Wing vectors. Add them to the known-answer tests.

The spike is at `/private/tmp/claude-501/s/916222238063/scratchpad/kem-spike/` and is not kept.

## 12. Later phases

**Phase 2: removal.** The owner removes a member with a roster **remove** entry and a new key epoch, delivered to the remaining members through their mailboxes. The relay then refuses the removed account, and refuses new envelopes at an old epoch; a device with unsent ops at an old epoch seals its own ops again at the new one, which needs the "resend the exact envelope" rule to allow it for this case. The same mechanism removes one of a person's own devices, which also needs the keyring key to change, and withdraws an invitation. The removed person keeps what they received.

**Phase 3: more than one relay, and the rest of PRD §10.2.** The client syncs with several relays, so a member keeps their own relay for private projects; the share code carries a relay address. Then standing grants, private projects, owner transfer, the export window, and account deletion on the hosted relay (TRK-89).

Phase 1 leaves room for these: roster records are typed, membership is tied to epochs, share codes and frames are versioned, and new sync state records which account owns a stream.

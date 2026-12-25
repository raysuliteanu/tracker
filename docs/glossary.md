# Glossary and bibliography

The words Tracker uses, each with one meaning. It serves three readers: people
learning the project, reviewers checking a claim against its source, and coding
agents, which should use these terms in code, documents, commit messages and
task titles.

- **Project terms** say what a word means here and where it is specified.
  "In code" names a type or table when there is one.
- **Technical terms** say what the thing is and why Tracker uses it, and link
  to the primary source.
- "Not" lists words to avoid for that meaning.
- Entries marked *(sharing)* came with sharing, milestone M4. Sharing and
  removing a member (`tracker share remove`) are built.
- Entries marked *(device removal)* came with removing a device. Its Stage 1
  is built: the device list, device names, the device manifest and the device
  cut, with removing a device (`tracker sync devices remove`) and retiring
  one (`tracker sync devices retire`). Its Stage 2, which changes the keys,
  is specified and not built: the keyring generation.

The [bibliography](#bibliography) collects the sources.

## Project terms

**Account.** One person's sync identity on a relay, created from a recovery
phrase. Identified by the sync account ID. A store that never enables sync has
a local account ID only. Not: user, login. See
[ADR 0004](adr/0004-sync-identities.md).

**Account encryption key** *(sharing)*. An account's long-lived hybrid
encryption key pair, X-Wing, derived on every device from a seed in the
keyring (record type `03`). Its public half is in the key bundle; owners seal
invitations to it. See
[ADR 0017](adr/0017-one-hybrid-encryption-key-per-account.md).

**Activity log.** The history of a project: a query over its ops and the
superseded values in `field_meta`, not a separate table. See
[architecture §5.4](architecture.md#54-activity-log).

**Actor.** The person an op is attributed to; a field of every op. With sync it
is the account's person ID. In code: `ActorId` in `tracker-core`.

**Assign.** To set the person responsible for a task. The stored field and the
JSON field are `assignee`; commands say `assign`, `unassign` and `--for`, and
output says "Assigned to". Not: owner (a project has an owner; a task does
not).

**Blocked.** A task with at least one dependency that is pending, active or
waiting. It is derived, not a status. See [PRD §6.2](prd.md#62-statuses-and-transitions).

**Core.** The crate `tracker-core`: task rules with no I/O and no clock. Every
front end and the sync client call it.

**Creator.** The person who created a task: the actor of its first
`task.create` op in fold order. Derived; no op names it. The JSON fields are
`created_by`, `created_by_name` and `created_by_me`; output says "Created
by", in a project with other people only. In code: `View::creators` in
`tracker-core`, column `creator` of table `tasks`. Not: author, owner (a
project has an owner; a task does not).

**Cursor.** The sequence number of the last entry a device has committed from a
stream. In code: table `sync_streams`.

**Cut** *(sharing)*. The roster record (type `04`) that closes a key epoch
after a removal: it signs the hash of the epoch's **cut manifest**, the sorted
digests of every envelope the project stream held at that epoch, so devices
reject any envelope of the epoch that it does not list. In code: `RosterCut`,
`CutManifest` in `tracker-proto`; tables `sync_roster_cuts` and
`sync_cut_digests`. See
[ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md) and the
[encryption specification](sync-encryption.md#the-cut-manifest).

**Daemon.** The per-user background process, `tracker daemon`, that syncs.
Local commands never need it. See [architecture §8.5](architecture.md#85-automatic-sync-the-daemon).

**Dependency.** "Task A waits for task B", within one project. B is A's
**blocker**. In code: op kinds `dep.add` and `dep.remove`.

**Device.** One installation of Tracker with its own store and, with sync, its
own signing key. In code: `DeviceId`; table `device`.

**Device certificate.** The account key's signature over a device's ID and
public key. It proves that the device belongs to the account. See
[encryption specification](sync-encryption.md#recovery-and-key-hierarchy).

**Device cut** *(device removal)*. The roster record (type `05`) in which a
project's owner lists the envelopes that one removed device signed in that
project, so that every device rejects any other envelope it signed. An
owner's device writes it at its next sync after it reads the removal; no
phrase is needed. In code: `RosterDeviceCut` and `DeviceCutManifest` in
`tracker-proto`; tables `sync_roster_device_cuts` and
`sync_device_cut_digests`. See
[encryption specification](sync-encryption.md#device-cuts-in-shared-projects)
and [ADR 0021](adr/0021-the-stream-owner-cuts-a-removed-device.md).

**Device list** *(device removal)*. An account's signed, chained list of its
devices on the relay. A device is **live** from the record that adds it
until it is retired or removed; a device that is enrolled and has no record
is **not on the device list**. The account **removes** a device, which
needs the recovery phrase; a device **retires** itself, which does not.
`tracker sync devices` shows each device's state. Not the relay's table of
enrolled devices, which a relay can shorten. Not: revoke. In code:
`DeviceListEntry` and `DeviceListChain` in `tracker-proto`; table
`sync_device_list_entries`. See
[encryption specification](sync-encryption.md#the-device-list) and
[ADR 0020](adr/0020-account-signed-device-list-and-rekey.md).

**Device manifest** *(device removal)*. The sorted digests of every envelope
that a removed device signed in the streams its account owns, whose hash the
removal record signs. In code: `DeviceManifest` in `tracker-proto`; table
`sync_device_manifest_digests`. See
[encryption specification](sync-encryption.md#the-device-manifest).

**Device name** *(device removal)*. The person's name for a device, the host
name by default, kept in the keyring (record type `09`) so that the relay
never learns it. `tracker sync devices` shows it. In code:
`DeviceNameRecord` in `tracker-crypto`; table `sync_device_names`. See
[encryption specification](sync-encryption.md#device-names).

**Display name** *(sharing)*. The name the people of a shared project see for
a person: the `name` setting, said in each shared project with a `member.set`
op and carried in invitations. One per person per project. Names that another
account chose are escaped in text output. Not: username, nickname. See
[sharing design §6.7](2026-12-21-sharing-design.md#67-people-names-and-assignment).

**Enroll / join.** To enroll is to register a device with an account. The first
device **creates** the account; a later one **joins** it with the recovery
phrase. Not: log in, sign up.

**Envelope.** The unit a device uploads: one encrypted op, or one keyring
record, with its stream, opaque ID, key epoch, signing device and signature. In
code: `Envelope` in `tracker-proto`. See
[encryption specification](sync-encryption.md#envelope-and-record-types).

**Fold.** The pure function that turns a set of ops into the view. The same
ops in any order give the same view. In code: `fold.rs` in `tracker-core`.

**Inbox.** The project a task goes to when none is named. An account has
exactly one. See [ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md).

**Invitation** *(sharing)*. The sealed message in which an owner gives an
invitee a project's keys. Not: invite code.

**Invite code.** A single-use code that a relay may require to **create an
account**. It has nothing to do with sharing a project. See
[self-hosting](self-hosting.md#invite-codes).

**Key bundle** *(sharing)*. A person's public encryption keys, one for each
algorithm, with their person ID, signed as a whole by one of their devices and
held by the relay. An owner verifies it against a share code before inviting.
Unlike the prekey bundles of the Signal protocol, it holds a long-lived key and
no one-time keys, so it gives no forward secrecy. In code: `KeyBundle`. Not:
account card, certificate. Tables `sync_key_bundles` and `sync_key_bundle_keys`
keep the bundles a device verified. See
[encryption specification](sync-encryption.md#account-encryption-key-and-key-bundle).

**Key epoch.** The number of a project's content key, from 1. A new epoch means
a new key; old epochs stay readable. In a shared project, the **roster epoch**
is the latest, and an epoch is **closed** once a removal has raised the
roster epoch above it. In code: `key_epoch` in `Envelope`.

**Key update** *(sharing)*. The sealed message in which an owner gives a
current member the content key of a new key epoch, after a removal. Built like
an invitation, with its own labels, and left on the relay apart from the
mailbox. In code: `KeyUpdate` in `tracker-proto`, `SealedKeyUpdate` in
`tracker-crypto`; table
`sync_outgoing_key_updates` on the owner's devices. Not: invitation. See
[encryption specification](sync-encryption.md#key-updates).

**Keyring.** An account's encrypted stream of records that its devices share:
project keys, the person and Inbox, and with sharing the account's encryption
key seed, the projects shared with it, and the removals it has begun. In
code: `KeyringRecord` and `SharingRecord` in `tracker-crypto`; table
`sync_keyring`.

**Keyring generation** *(device removal)*. A number that names one keyring
key. Generation 0 is the key from the recovery phrase. With Stage 2 of
device removal, after a lost device is removed, the account starts the next generation with a random key, which
reaches each live device in a **key delivery** and a later device with the
phrase through a **recovery copy**. See
[encryption specification](sync-encryption.md#keyring-generations).

**Kept envelope** *(sharing)*. The exact envelope of an op in a shared
project, which a device keeps after pulling or pushing it, since its signature
is the only proof of who wrote the op. Repair uploads it unchanged. In code:
table `sync_kept_envelopes`. See
[encryption specification](sync-encryption.md#kept-envelopes-and-repair).

**Leave / rejoin** *(sharing)*. A member stops, or starts again, syncing a
project shared with them, on all of their devices. It revokes nothing: the
member stays on the roster and keeps the keys. In code: keyring record type
`06`; `SyncEngine::leave` and `SyncEngine::rejoin`. See
[sharing design §6.7](2026-12-21-sharing-design.md#67-people-names-and-assignment).
Not: remove (by the owner).

**Mailbox** *(sharing)*. A per-account queue on the relay where owners leave
invitations. In code: tables `sync_outgoing_invitations` and
`sync_incoming_invitations`.

**Member** *(sharing)*. A person on a project's roster other than its owner.
User-facing text that says "members" includes the owner. An account's
**membership** is a list of **membership ranges** of key epochs: each roster
entry that adds it opens one at its epoch, and a removal closes the open one.
The owner's single range starts at epoch 1 and never closes. A **current
member** has an open range. In code: `MembershipRange` in `tracker-proto`.

**Mine view** *(sharing)*. The TUI view of every open task assigned to me,
waiting ones included, in the order of `tracker list --for me`. It answers
"what have I taken on", where the next list answers "what should I do now".
See [sharing design §6.8](2026-12-21-sharing-design.md#68-the-next-list).
Not: my tasks, assigned view.

**Next list.** The default view: the tasks I can act on now, ranked, with the
reasons available. See [PRD §7](prd.md#7-the-next-list). In code: `rank` in
`tracker-core`.

**Op (operation).** An immutable record of one change, such as "set the title
of task X". The log of ops is the source of truth. In code: `Op`, `OpKind` in
`tracker-core`; table `ops`. Not: event, command, transaction.

**Opaque op ID.** The ID an op has on the relay: a keyed hash of its real ID,
so the relay cannot read the creation time. See
[ADR 0004](adr/0004-sync-identities.md).

**Outbox.** The ops a device has not yet had acknowledged by the relay. In
code: table `outbox`.

**Owner.** The person who owns a project. One per project. With sharing, the
only person who can invite, and the account whose stream holds the project.

**Person.** A human, identified in ops by a person ID, one per account. Several
devices, one person. In code: `AccountId` in `tracker-core` (the name predates
the split from the sync account ID). Not: user.

**Project.** A group of tasks, and the unit of ownership, encryption and
sharing. Each task belongs to exactly one.

**Project alias** *(sharing)*. A project key that one store uses for a shared
project whose owner's key is already taken there. Local, never synced. Its
tasks are named by it; the **owner's key** still finds them wherever no key
shown in that store does. In code: table `project_aliases`. See [sharing design §6.9](2026-12-21-sharing-design.md#69-project-keys-and-task-numbers).

**Project key.** The short name of a project, such as `TRK`, used in task
names: ASCII letters and digits, starting with a letter. Derived from the
project's name unless chosen; a name that gives none, such as one with no ASCII
letters, gets `PRJ`, `PRJ2` and so on. Not a cryptographic key; that is a
project's **content key**. See [ADR 0007](adr/0007-task-names.md) and
[ADR 0018](adr/0018-text-accepted-in-names-titles-and-labels.md).

**Quarantine.** Where a device keeps an op whose clock is more than 24 hours
ahead, until time catches up or the user accepts it. In code: table
`sync_quarantine`.

**Recovery phrase.** The 24 words, prefixed `tracker-v1`, that carry an
account's root secret. Shown once. Not: password, seed phrase.

**Rejected record.** An authentic record that a device cannot apply. It is
kept and reported, and sync continues. In code: table `sync_rejected`. See
[encryption specification](sync-encryption.md#records-that-cannot-be-applied).

**Relay.** The server that stores and forwards envelopes: the `tracker-server`
binary, hosted or self-hosted. It never holds keys. Not: server, sync server,
backend, in prose.

**Remove** *(sharing)*. The owner takes a member off a project's roster with a
roster record of type `03`, which starts a new key epoch that only current
members receive, by key update, then cuts the closed epoch. Withdrawing an
invitation is the same. The owner's `member.remove` op then shows the person
**removed** in the project, and its open tasks are unassigned; inviting them
again ends it. The removed member's own devices mark the project removed,
stop syncing it and keep its data. A change that a device sealed at the
closed epoch, and that the cut does not list, is **sealed again** at the new
epoch under the same opaque op ID. The command is `tracker share remove`. In
code: `SyncEngine::remove_member`, op kind `member.remove`, tables
`sync_outgoing_removals` and `sync_roster_removals`. Not: leave, revoke, kick.
See [encryption specification](sync-encryption.md#removing-a-member).
*(device removal)* An account also removes one of its own devices, with the
recovery phrase and the device list's record of type `02`: the relay then
refuses the device, and the account's devices accept only the envelopes its
device manifest lists. The command is `tracker sync devices remove`. In
code: `SyncEngine::remove_device`. See
[encryption specification](sync-encryption.md#the-removal-command). Not:
retire (by the device itself).

**Removal begun** *(sharing)*. The owner's keyring record (type `08`) that
says whom the content key of a project's next key epoch is withheld from,
written before that key is made. The first one for an epoch decides: until
that removal is finished, no device of the owner removes anyone else at that
epoch, since the key may already have reached every other member. In code:
`SharingRecord::RemovalBegun` in `tracker-crypto`. See
[encryption specification](sync-encryption.md#removing).

**Repair.** `tracker sync repair`: restore a relay's data from a device's local
history, or move to another relay. See
[wire protocol](sync-wire-protocol.md#relay-restore-and-repair).

**Retire** *(device removal)*. A device takes itself out of its account with
the device list's record of type `03`, signed with its own key, so no phrase
is needed. It first sends what it had not sent; the relay then refuses it, it
turns sync off and keeps its store. Unlike a removal it makes no cut, so the
other devices go on accepting what it signed. The command is
`tracker sync devices retire`. In code: `SyncEngine::retire_device`. See
[encryption specification](sync-encryption.md#retiring-a-device). Not:
remove (by the account), leave.

**Roster** *(sharing)*. The owner-signed list of a project's member accounts,
held by the relay in clear. The authority on membership. In code: tables
`sync_roster_entries` and `sync_roster_members`, with `sync_roster_removals`,
`sync_roster_added_again` and `sync_roster_cuts`. See
[ADR 0016](adr/0016-owner-signed-roster-and-envelope-authorship.md).

**Share code** *(sharing)*. A person's sync account ID, encoded for copying,
starting `tracker-share-1-`. Public. The invitee gives it to the owner. Not:
invite code, invitation. See
[ADR 0015](adr/0015-share-codes-identify-people.md).

**Signer** *(sharing)*. The account and device whose signature an envelope
carries: who uploaded an op, which need not be its actor. In code: table
`sync_signers`. See [encryption specification](sync-encryption.md#authorship).

**Store.** A device's local SQLite database. In code: `Store` in
`tracker-store`. Not: database, in user-facing text.

**Stream.** An ordered, append-only sequence of envelopes on the relay: one per
project, and one keyring per account. In code: `StreamId`; table
`sync_streams`.

**Sync account ID.** The SHA-256 of an account's public key; how the relay
names an account. Different from the person ID inside ops. In code:
`SyncAccountId` in `tracker-proto`.

**Task name.** A project key and a number, such as `TRK-12`. A task's identity
is its ID; the name is what people type. See [ADR 0007](adr/0007-task-names.md).

**View.** The tables of projects and tasks derived from the log. They can be
dropped and rebuilt. In code: `View` in `tracker-core`; tables `projects`,
`tasks`, `task_labels`, `task_deps`, `field_meta`, `people`, `person_meta`.

## Technical terms

**AEAD (authenticated encryption with associated data).** Encryption that also
detects any change to the ciphertext, and to extra data that is authenticated
but not encrypted. Tracker's envelope header is such data, so an envelope
cannot be moved to another stream or account. Source:
[RFC 5116](https://www.rfc-editor.org/rfc/rfc5116).

**Base32, base64url.** Ways to write bytes as text. Wire fields use unpadded
base64url; share codes use base32, which has no easily confused letter case.
Source: [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648).

**BIP-39.** A published list of 2048 words and a checksum for writing random
bytes as words. Tracker uses the encoding for the recovery phrase and not its
wallet key derivation. Source:
[BIP-39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki).

**CBOR.** A compact binary data format, like JSON in shape. Ops are stored and
encrypted as CBOR. Source: [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949).

**Compare-and-append.** A write that succeeds only if the stream's head is
still the one the writer saw (`if_head`). It keeps two devices from forking the
keyring or a roster. See [wire protocol](sync-wire-protocol.md#streams-and-sequences).

**CRDT (conflict-free replicated data type).** A data structure that replicas
can change independently and that always merges to the same result. Tracker's
fold is one, built from registers and sets. Source:
[Shapiro et al., 2011](https://inria.hal.science/inria-00555588).

**Domain separation.** Starting every signed or hashed input with a distinct
label, such as `tracker/v1/envelope-sig`, so a value made for one purpose is
never valid for another.

**Ed25519.** A digital signature scheme with 32-byte keys. Devices sign
envelopes with it and accounts sign device certificates. Not post-quantum.
Source: [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032).

**End-to-end encryption.** Only the endpoints, here a person's devices and the
members they chose, hold the keys. The relay in between stores ciphertext.

**Forward secrecy.** The property that stealing a long-term key later does not
expose earlier messages. Tracker does not have it: the keyring key and the
account encryption key are long-lived.

**Fractional index.** A sort key that can always be placed between two others,
so a reorder changes one task. Used for explicit ranking. Source:
[Figma, 2017](https://www.figma.com/blog/realtime-editing-of-ordered-sequences/).

**HKDF.** A standard way to derive several independent keys from one secret,
each under its own label. Every key that comes from the recovery phrase is
derived with it. Source: [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869).

**HMAC.** A keyed hash. It produces the opaque op ID, which is stable for those
who hold the key and meaningless to the relay. Source:
[RFC 2104](https://www.rfc-editor.org/rfc/rfc2104).

**Hybrid KEM.** Two key encapsulation mechanisms, one classical and one
post-quantum, combined so that the result is secure if either is. Required by
PRD S-8 for exchanges between people.

**Hybrid logical clock (HLC).** A timestamp that follows wall time but never
goes backward and also counts, so ops have one total order on every device.
In code: `Hlc` in `tracker-core`. Source:
[Kulkarni et al., 2014](https://cse.buffalo.edu/tech-reports/2014-04.pdf).

**KEM (key encapsulation mechanism).** Public-key cryptography for one job:
from a recipient's public key, produce a fresh shared secret and a ciphertext
that only the recipient can turn back into that secret.

**Known-answer test.** A test that feeds a published input to an algorithm and
compares the output with the published result. The byte frames have such
vectors in `crates/tracker-proto/vectors/frames.json`.

**Last-writer-wins register.** A value where, of two concurrent writes, the one
with the later clock is kept. Each task field is one. Tracker keeps the losing
value in the activity log.

**Local-first.** Software that keeps the working copy of the data on the
user's device, works offline, and treats the network as optional. Source:
[Kleppmann et al., 2019](https://www.inkandswitch.com/local-first/).

**ML-KEM.** The post-quantum KEM standardised by NIST in 2024, formerly
Kyber. Tracker uses the 768 parameter set inside X-Wing. Source:
[FIPS 203](https://csrc.nist.gov/pubs/fips/203/final).

**MLS (Messaging Layer Security).** A standard protocol for group keys.
Considered for sharing and not used. Source:
[RFC 9420](https://www.rfc-editor.org/rfc/rfc9420); see
[ADR 0016](adr/0016-owner-signed-roster-and-envelope-authorship.md).

**Nonce.** A value used once per encryption. Tracker draws 24 random bytes for
each, which is safe for devices that cannot share a counter.

**Post-quantum.** Believed secure against an attacker with a large quantum
computer. It matters now because encrypted data can be recorded today and
decrypted later.

**SHA-256, SHA-3.** Cryptographic hash functions. SHA-256 makes account IDs and
the roster's hash chain; SHA-3 is used inside X-Wing.

**UUIDv7.** A 128-bit ID that starts with a timestamp. Op IDs use it; task and
project IDs are fully random, so that short prefixes differ. Source:
[RFC 9562](https://www.rfc-editor.org/rfc/rfc9562).

**WAL (write-ahead log).** The SQLite mode that lets the CLI, the TUI and the
daemon use one store at once. Source: [SQLite](https://www.sqlite.org/wal.html).

**X25519.** Elliptic-curve key agreement; the classical half of X-Wing.
Source: [RFC 7748](https://www.rfc-editor.org/rfc/rfc7748).

**XChaCha20-Poly1305.** The AEAD Tracker uses. Its 192-bit nonce can be chosen
at random without a realistic chance of repeating. Sources:
[RFC 8439](https://www.rfc-editor.org/rfc/rfc8439) for ChaCha20-Poly1305 and the
[XChaCha draft](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-xchacha-03).

**X-Wing.** A published way to combine X25519 and ML-KEM-768 into one hybrid
KEM, with a security proof and test vectors. Tracker uses it to deliver project
keys in an invitation. It is an Internet-Draft, not yet a standard. Sources:
[the draft](https://datatracker.ietf.org/doc/draft-connolly-cfrg-xwing-kem/),
[the paper](https://eprint.iacr.org/2024/039); see
[ADR 0017](adr/0017-one-hybrid-encryption-key-per-account.md).

## Bibliography

Standards and drafts:

- [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104), HMAC.
- [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648), base16, base32 and base64 encodings.
- [RFC 5116](https://www.rfc-editor.org/rfc/rfc5116), an interface for authenticated encryption.
- [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869), HKDF.
- [RFC 7748](https://www.rfc-editor.org/rfc/rfc7748), X25519.
- [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032), Ed25519.
- [RFC 8439](https://www.rfc-editor.org/rfc/rfc8439), ChaCha20 and Poly1305.
- [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949), CBOR.
- [RFC 9420](https://www.rfc-editor.org/rfc/rfc9420), Messaging Layer Security.
- [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562), UUIDs, including version 7.
- [FIPS 203](https://csrc.nist.gov/pubs/fips/203/final), ML-KEM.
- [draft-irtf-cfrg-xchacha-03](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-xchacha-03), XChaCha20-Poly1305 (expired draft).
- [draft-connolly-cfrg-xwing-kem](https://datatracker.ietf.org/doc/draft-connolly-cfrg-xwing-kem/), X-Wing.
- [BIP-39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki), mnemonic encoding.

Papers and essays:

- Barbosa et al., [X-Wing: The Hybrid KEM You've Been Looking For](https://eprint.iacr.org/2024/039), 2024.
- Kleppmann et al., [Local-first software](https://www.inkandswitch.com/local-first/), 2019.
- Kulkarni et al., [Logical Physical Clocks and Consistent Snapshots in Globally Distributed Databases](https://cse.buffalo.edu/tech-reports/2014-04.pdf), 2014.
- Shapiro et al., [A comprehensive study of Convergent and Commutative Replicated Data Types](https://inria.hal.science/inria-00555588), 2011.
- Wallace, [Realtime editing of ordered sequences](https://www.figma.com/blog/realtime-editing-of-ordered-sequences/), 2017.

Reviews of the libraries Tracker uses are cited, with their limits, in the
[encryption specification](sync-encryption.md#primitives-and-review-evidence).

Projects studied:

- [Atuin](https://atuin.sh): opt-in encrypted sync and its daemon. See the [source review](atuin-sync-encryption-review.md).
- [Taskwarrior](https://taskwarrior.org): the benchmark for personal task sync. See the [comparison](taskwarrior-sync-comparison.md).

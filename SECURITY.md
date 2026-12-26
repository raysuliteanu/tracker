# Security

How Tracker protects your tasks, what it does not protect, and where each claim
is specified, implemented and tested.

- [Part 1](#part-1-in-plain-terms) is for anyone who uses Tracker and knows
  software, but not cryptography.
- [Part 2](#part-2-for-reviewers) is for people who want to check the design
  and the code.
- [PRIVACY.md](PRIVACY.md) covers who can see what, including the people you
  share a project with.
- Terms are defined in the [glossary](docs/glossary.md), which also links to
  the standards behind them.

**Status.** Tracker is in limited alpha. Its sync and sharing have **not had an
independent security review**. One is required before general availability. Until
then, treat the claims below as the design's intent, checked by the tests
listed, and not as an audited guarantee.

## Reporting a vulnerability

Please report privately, not in a public issue: use **Report a vulnerability**
on the repository's Security tab on GitHub. Say what you found, how to reproduce
it, and which version you used. You will get an answer, and credit if you want
it, once a fix is released.

Problems that need no secrecy, such as a confusing message, belong in the
[issues](https://github.com/raysuliteanu/tracker/issues).

---

## Part 1: In plain terms

### Without sync, nothing leaves your machine

Tracker keeps your tasks in a file on your device. Unless you run
`tracker sync enable`, it never opens a network connection; a test checks that.
A build made without the `sync` feature contains no network or encryption code
at all.

That file is **not encrypted**. Anyone who can read your files can read your
tasks, so rely on your disk encryption (FileVault, LUKS) and your login.

### With sync, the relay stores what it cannot read

Sync sends your changes to a **relay**, which stores them and hands them to your
other devices. The relay may be one you run, or a hosted one. Either way it is
treated as untrusted: every change is encrypted and signed on your device before
it leaves, and the relay never holds a key.

```mermaid
flowchart LR
  subgraph yours["Your devices: trusted"]
    a["Laptop<br/>store, keys"]
    b["Desktop<br/>store, keys"]
  end
  subgraph theirs["Relay, its operator, backups, the network: not trusted"]
    r["Relay<br/>ciphertext and routing data"]
  end
  a -- "encrypted, signed envelopes over HTTPS" --> r
  r -- "the same envelopes" --> b
  a -. "recovery phrase, typed by you" .-> b
```

| The relay cannot | The relay can |
| --- | --- |
| Read task titles, notes, labels, dates, project names or any other content | See that your account exists and which devices it has |
| Change, swap or replay a change without your devices rejecting it | See how changes are grouped (one stream per project, without names), how many there are, how large and when |
| Add a device to your account | See the network addresses it is reached from |
| Decrypt anything from a backup or a database dump | Refuse to serve you, delay data, or lose it |

### The recovery phrase is the account

When you enable sync, Tracker shows 24 words once. They are the only way to add
a device.

- **Anyone with the phrase can read everything** synced to the account,
  including its history. Keep it in a password manager.
- **If you lose the phrase and every device, the data is gone.** Nobody can
  recover it, including whoever runs the relay.
- A device keeps the keys it needs, but not the phrase.

### Removing a lost or stolen device

You can remove a device from another device of the account, with the phrase
([user guide](USER_GUIDE.md#removing-or-retiring-a-device)). A device you
still have can instead **retire** itself, without the phrase.

What a removal does:

- The relay refuses the removed device from then on: it can no longer sync.
- Every device of the account agrees on which of its changes count: those it
  had sent before the removal. A device that has seen the removal rejects
  anything else it signs, even if a relay passes it on, and one that accepted
  such a change before seeing the removal drops it once it does. In a project you share with other people, every
  member's device agrees on the same once the project owner's device has
  synced after the removal.
- Changes it had not sent are lost.
- A stolen device cannot remove your other devices, since removing needs the
  phrase. It can only retire itself, and that does not drop what it wrote.

What it does not do:

- **It does not change the keys.** The removed device keeps everything it
  already had, and the keys to read it. Whoever holds it can still read
  changes written after the removal, if they also obtain them from the relay,
  with the relay's help or from a copy of its data. A later version will
  change the keys when a device is removed. Until then, to protect what you
  write from now on, [start over](USER_GUIDE.md#starting-over) with a new
  account.
- **Nothing protects against someone who has the phrase.** The phrase is the
  account; start over.
- **A retired device that was not wiped still holds the keys.** If you are not
  sure it was wiped, remove it as well.

Every device of the account must run a version with device removal before
you remove one: an older version keeps accepting the removed device's changes
if a relay serves them.

### What Tracker does not protect against

- **A compromised device.** Malware or a person with access to an unlocked
  device reads what you can read.
- **A leaked phrase or stolen device, after the fact.** Tracker does not yet
  change the account's keys. Removing a stolen device stops it syncing, but
  what it holds stays readable to whoever has it, and so do later changes
  they obtain from the relay
  ([above](#removing-a-lost-or-stolen-device)). After a leaked phrase, the
  remedy is to [start over](USER_GUIDE.md#starting-over) with a new account;
  what was already synced stays readable to whoever has the old phrase or
  device.
- **Traffic analysis.** The relay and the network see when you sync and how
  much.
- **A relay that withholds data.** Your devices notice a relay that lost data
  and can repair it, but they cannot prove that a relay is showing everything.
- **Future quantum computers, for signatures and HTTPS.** Your content is
  encrypted with keys that come from the phrase, with no public-key exchange, so
  recorded data stays safe. The one public-key exchange, which gives a shared
  project's keys to a member, is hybrid post-quantum. Signatures and the HTTPS
  connection are classical.

### Sharing a project with another person

You can share one of your projects with another person
([user guide](USER_GUIDE.md#10-sharing-a-project)). You are its **owner**; the
people you invite are its **members**. [PRIVACY.md](PRIVACY.md#people-you-share-a-project-with)
lists what each of them can see.

**What a member can read.** Everything in that project, including its whole
history from before they joined, and the names and share codes of its people.
Nothing else of yours: a member holds the keys of that one project, not of
your other projects or your Inbox.

**What a member can do.** Add and edit tasks, labels and dependencies, assign
tasks, and set their own name. They cannot rename, archive or re-key the
project, change its ranking mode, invite or remove anyone, or write a change
in another person's name. Every device checks who signed each change and refuses one that
breaks these rules, so a member with a modified Tracker gains nothing. Within
their rights a member can still write any task field, and a member's clock can
be up to a day ahead and win conflicts until then. Share a project only with
people you trust with it.

**Who wrote what.** The activity log names the person who made each change.
The owner may upload a change that names a member as its author, for example
from imported history. It is shown as uploaded by the owner, such as "Dana,
uploaded by Ray", so the owner cannot pass a change off as a member's unseen.

**What the relay sees.** Still no content: no task, no project name, and no
person's name. For a shared project it also sees which accounts are its
members, their public keys, and when each was added or removed. It cannot add a member,
read a project by swapping keys during an invitation, or change a member's
work without every device noticing. It can still delay or withhold data.

**Check who invited you.** A share code is public. Anyone with an account on
the same relay who has your code, and the relay itself, can send you an
invitation under any project or person name: the names an invitation shows
are claims, not facts. Get the inviter's own share code from them over a
channel you trust, such as a call, and accept with
`tracker share accept <n> --from <their code>`. Tracker then refuses an
invitation from anyone else. Without that check, whatever you write in the
project goes to whoever sent it.

**Removing someone.** The owner can remove a member, or withdraw an
invitation, with `tracker share remove`
([user guide](USER_GUIDE.md#removing-a-person)). The project gets a new key,
which the owner's device sends to everyone who stays; the removed person never
receives it. What a removal promises looks forward only:

- The removed person keeps everything their devices already received, history
  included. Nothing can take that back.
- Nothing written after the removal can be read with their keys, once the
  devices of the people who stay have the new key.
- They can no longer write to the project. The relay refuses them, and every
  device rejects a change of theirs that the removal did not already include.

What it does not promise:

- Anything about old data: see the first point.
- A complete stop at the instant of the removal. The owner's device records
  the removal, then finishes it with a list of the changes made before it.
  In between, a relay that helps the removed person can let them add changes
  under the old key, and those changes are kept. This lasts only until the
  owner's device finishes, normally within the same command.
- Removal without the owner's device. Only the owner's devices can remove
  someone. If the relay could not be reached partway, the removal waits for
  the owner's next sync, and until it gets far enough the person can still
  read the project; `share remove` says so. A member's device that waits for
  the new key, or for the owner's device to finish, says so in
  `tracker doctor`.

Removing one of your own devices is a different command, for a different
purpose; see [Removing a lost or stolen device](#removing-a-lost-or-stolen-device).
When you remove a device, a device of the owner of each project you share in
records it in that project at its next sync, so that every member's device
agrees on which of its changes count there. Until then, members' devices
still accept changes that the removed device signs there, in your name, if
the relay or a current member passes them on. An honest relay does not.

**Upgrade every device first,** yours and the other person's, and the relay
before them. An older version of Tracker stops syncing a shared project until
it is upgraded, and one from before removal stops syncing a project once
someone is removed from it.

Invitations carry the project's keys encrypted with a hybrid of a classical and
a post-quantum algorithm, so recorded invitations stay safe from a future
quantum computer. Signatures and HTTPS remain classical, as for sync.

---

## Part 2: For reviewers

The normative documents are the
[encryption specification](docs/sync-encryption.md) and the
[wire protocol](docs/sync-wire-protocol.md). This part is a map: it states each
property, and says where it is specified, enforced and tested. Where this page
and a specification disagree, the specification is right and this page has a
bug.

### Scope and trust boundaries

| Party | Trusted for | Not trusted for |
| --- | --- | --- |
| An enrolled device, its OS and user | Everything: it acts for the account | — |
| Anyone holding the recovery phrase | Everything, including enrolling devices | — |
| The relay, its operator, database and backups | Availability, on a best-effort basis | Confidentiality, integrity, authenticity, freshness, completeness |
| The network and TLS termination | Nothing | — |

Out of scope: a compromised device or OS, malicious client code, terminal or
clipboard capture, forensic protection of the local store, and traffic analysis.
See the [threat model](docs/sync-encryption.md#threat-model) for the exact
statement, including what a relay can still do (withhold, fork views, replay to
a client from before its first sync).

### Properties, and where to check them

| Property | Specified | Enforced in | Tested in |
| --- | --- | --- | --- |
| No network use unless sync is enabled | PRD AC-24, AC-31 | `tracker-cli` (the `sync` feature; no network code in `tracker-app`, `tracker-store`, `tracker-core`) | `crates/tracker-cli/tests/sync_commands.rs` (a disabled store contacts nothing), `without_sync.rs` (the build without the feature) |
| The relay stores no content plaintext | PRD AC-27; [envelope](docs/sync-encryption.md#envelope-and-record-types) | `tracker-sync` seals before upload | `crates/tracker-sync/tests/relay_blindness.rs` dumps the relay database after a seeded scenario; for sharing, see [below](#sharing) |
| The relay cannot read content even by mistake | [Architecture §4.1](docs/architecture.md#41-crates) | `tracker-server` depends only on `tracker-proto`; `scripts/check-crate-deps` fails CI otherwise | CI (`just ci`) |
| An envelope cannot be altered, or moved to another account, stream, op ID, epoch or device | [Envelope](docs/sync-encryption.md#envelope-and-record-types) | AEAD associated data and the signature cover the header: `tracker-proto/src/frame.rs`, `tracker-crypto/src/aead.rs` | `crates/tracker-crypto/tests/aead.rs`, `envelopes.rs`; `crates/tracker-proto/tests/frames.rs` with `vectors/frames.json` |
| Only a device certified by the account key can add records | [Key hierarchy](docs/sync-encryption.md#recovery-and-key-hierarchy) | Relay: `tracker-server/src/api.rs` on push. Client, independently: `verify_envelope` and `device_key` in `tracker-sync/src/engine.rs` | `crates/tracker-server/tests/streams.rs`, `registration.rs`; `crates/tracker-sync/tests/enrollment.rs` (forged certificates), `pull.rs` and `keyring.rs` (tampered entries) |
| A session proof cannot be replayed, or used on another relay, device or action | [Sessions](docs/sync-wire-protocol.md#enrollment-and-sessions) | The proof binds action, origin, account, device, key and a single-use challenge: `tracker-server/src/api.rs` | `crates/tracker-server/tests/registration.rs` |
| A bad record does not stop sync, and every device classifies it alike | [Records that cannot be applied](docs/sync-encryption.md#records-that-cannot-be-applied) | `decode_entry` in `tracker-sync/src/engine.rs` | `crates/tracker-sync/tests/rejected.rs` |
| A wrong clock cannot win every conflict | [Architecture §6.1](docs/architecture.md#61-clock) | 24-hour skew limit and quarantine in `tracker-sync` | `crates/tracker-sync/tests/quarantine.rs` |
| The keyring cannot be forked by two devices, and a conflicting mapping stops sync | [Project keys and epochs](docs/sync-encryption.md#project-keys-and-epochs) | Compare-and-append on the relay; `tracker-sync/src/keyring.rs` | `crates/tracker-sync/tests/keyring.rs`, `crates/tracker-crypto/tests/keyring.rs` |
| A relay restored from an old backup is noticed, and repair loses nothing | [Repair](docs/sync-wire-protocol.md#relay-restore-and-repair) | Head and `after_op` checks in `tracker-sync/src/engine.rs` | `crates/tracker-sync/tests/repair.rs`, `recovery.rs`; system scenario `relay-restore` |
| Any merge order gives the same result | [Architecture §6.7](docs/architecture.md#67-convergence-property) | The fold in `tracker-core/src/fold.rs` | `crates/tracker-core/tests/convergence.rs` (property test), `crates/tracker-sync/tests/merge.rs` |
| Tracker's own code has no `unsafe` | | `unsafe_code = "forbid"` in the workspace lints (`Cargo.toml`), which every crate inherits; dependencies such as SQLite and `ring` do contain unsafe or C code | CI (`just ci`): the build fails otherwise |
| Secrets are not logged, and logs carry no content | [Local secret handling](docs/sync-encryption.md#local-secret-handling-and-recovery); [relay issues](docs/relay-issues.md) | Secret types with redacted `Debug`; relay logging in `tracker-server/src/logging.rs` | `crates/tracker-server/tests/logging.rs`, `crates/tracker-cli/tests/logging.rs` |

Input parsing is fuzzed (`fuzz/fuzz_targets/`): envelopes, keyring records,
phrases, relay requests and responses, ops from other devices and members, the
fold of any set of such ops, and typed dates, names and keys. CI runs each
target for 30 seconds, and a weekly run for longer. The whole path runs against real binaries, a real relay
and real HTTPS in containers with `just system-test` (`tests/system/`).

### Keys

```mermaid
flowchart TD
  e["E: 32 random bytes<br/>shown as tracker-v1 + 24 BIP-39 words"]
  e -- "HKDF-Extract, salt tracker/v1/account-root" --> root["root"]
  root -- "HKDF-Expand account-signing" --> aseed["account seed (Ed25519)"]
  root -- "HKDF-Expand keyring-aead" --> kk["keyring key"]
  root -- "HKDF-Expand op-id-hmac" --> oid["op-ID key"]
  aseed --> apub["account public key"]
  apub -- "SHA-256" --> acct["sync account ID"]
  acct -- "SHA-256 with label" --> kstream["keyring stream ID"]
  oid -- "HKDF-Expand per stream" --> poid["project op-ID key"]
  aseed -- "signs" --> cert["device certificate"]
  dseed["device seed (Ed25519)<br/>random, per device"] --> cert
  kk -- "encrypts" --> krec["keyring records:<br/>project keys, person and Inbox"]
  pkey["project content key<br/>random, per project and epoch"] --> krec
  pkey -- "encrypts" --> ops["ops"]
  poid -- "HMAC of the op ID" --> wid["opaque op ID"]
  dseed -- "signs" --> env["envelopes"]
```

| Secret | Lifetime | Where it lives |
| --- | --- | --- |
| Phrase, `E`, root, account seed | In memory during `sync enable` only; then wiped | Nowhere on the device; with the user |
| Device seed, keyring key, op-ID key | While the device is enrolled | The OS credential store on Linux; an owner-only file by default on macOS ([ADR 0008](docs/adr/0008-macos-secret-file-default.md)) |
| Project content keys | Forever; one per epoch | Encrypted in the keyring stream and the local `sync_keyring` table |
| Account encryption seed, and the keys of projects shared with the account (sharing) | Forever | The same; see [Sharing](#keys-added-by-sharing) |
| Session token | 15 minutes | Memory; the relay stores only its digest |

The exact derivations, with a test vector, are in the
[specification](docs/sync-encryption.md#recovery-and-key-hierarchy); the code is
`crates/tracker-crypto/src/keys.rs` and `phrase.rs`.

### Enrolling and joining

```mermaid
sequenceDiagram
  participant U as You
  participant D as Device
  participant R as Relay

  U->>D: tracker sync enable (first device) or --join with the phrase
  D->>D: derive account keys from the phrase, create a device seed
  D->>D: sign the device certificate with the account seed, then wipe the seed
  D->>D: persist the enrollment intent, certificate and device secrets
  D->>R: POST /v1/challenges (action, account, device, key)
  R-->>D: challenge, valid 60 s
  D->>D: sign the proof over action, origin, account, device, key, challenge
  D->>R: POST /v1/accounts (create) or /v1/devices (join), with proof and certificate
  R->>R: verify proof and certificate, consume the challenge and any invite code
  R-->>D: account ID and keyring stream ID
  D->>D: check both against the values derived from the phrase
  D->>R: pull the keyring, verify it, then sync projects
```

The relay never sees the phrase or anything derived from it except public keys
and signatures. The proof names the origin the **client** is configured with, so
a proof made for one relay is useless at another.

### Sealing and uploading an op

```mermaid
sequenceDiagram
  participant S as Store
  participant D as Daemon (tracker-sync)
  participant R as Relay

  S->>D: an op in the outbox (CBOR)
  D->>D: opaque ID = HMAC(project op-ID key, op ID)
  D->>D: header = account, stream, opaque ID, epoch, device
  D->>D: nonce = 24 random bytes
  D->>D: ciphertext = XChaCha20-Poly1305(project key, nonce, op, aad = label + header)
  D->>D: sig = Ed25519(device seed, label + header + ciphertext)
  D->>S: persist the sealed envelope
  D->>R: POST /v1/streams/{stream}/ops
  R->>R: verify the device and signature, check stream and epoch rules
  R->>R: append with the next sequence number, or return the entry already stored
  R-->>D: sequence numbers and the stored envelopes
  D->>D: verify what came back, decrypt and compare if it differs
  D->>S: clear the outbox entry
```

A retry sends the persisted bytes again; it never encrypts twice. Nonces are
always random and never derived.

### Verifying on pull

```mermaid
flowchart TD
  start["An entry from the relay"] --> seq{"Next sequence number,<br/>right stream, valid lengths?"}
  seq -- no --> fault["Relay fault:<br/>stop the stream, keep the cursor"]
  seq -- yes --> dev{"Signer has a certificate<br/>under the pinned account key?"}
  dev -- no --> fault
  dev -- yes --> sig{"Envelope signature valid?"}
  sig -- no --> fault
  sig -- yes --> key{"Key for this epoch confirmed<br/>in the verified keyring?"}
  key -- "no, after a keyring refresh" --> wait["Stall this stream only, report"]
  key -- yes --> open{"Decrypts, decodes, and matches<br/>its stream, project and opaque ID?"}
  open -- no --> rej["Authentic, not applicable:<br/>store as rejected, advance the cursor, report"]
  open -- yes --> kind{"Known op kind and version?"}
  kind -- no --> skip["Store the op, skip it in the fold,<br/>report that an upgrade may be needed"]
  kind -- yes --> skew{"Clock within 24 h of local time?"}
  skew -- no --> quar["Quarantine: advance the cursor,<br/>do not apply until time or the user allows"]
  skew -- yes --> apply["Apply through the fold and advance the cursor,<br/>in one local transaction"]
```

Verification comes before decryption, and all checks before any change to local
state. The client verifies independently of the relay: a relay that skipped its
own checks gains nothing.

### Primitives and their evidence

| Purpose | Algorithm | Crate |
| --- | --- | --- |
| Authenticated encryption | XChaCha20-Poly1305 | `chacha20poly1305` (RustCrypto) |
| Signatures | Ed25519, strict verification | `ed25519-dalek` 3 |
| Key encapsulation between people (sharing) | X-Wing: X25519 with ML-KEM-768, draft revision 06 | `x-wing` 0.1.1 on `ml-kem` and `x25519-dalek` (RustCrypto, dalek) |
| Key derivation, IDs | HKDF-SHA-256, HMAC-SHA-256, SHA-256 | `hkdf`, `hmac`, `sha2` |
| Phrase encoding | BIP-39 English, as an encoding only | `bip39` |
| Randomness, wiping | OS generator; explicit zeroing | `getrandom`, `zeroize` |
| Transport | TLS, system trust store | `rustls` (ring provider), `rustls-platform-verifier`, `ureq` |

Exact versions are in `Cargo.lock`. `cargo deny` and `cargo audit` check
licences, sources and advisories; the advisory checks run daily.

The review evidence for each library, **and its limits**, is in the
[specification's table](docs/sync-encryption.md#primitives-and-review-evidence).
In short: the published audits are old, cover earlier releases, and none covers
this integration. Nothing here was built from primitives by hand: there is no
custom construction, and `tracker-crypto` has no I/O and no dependency on other
workspace crates.

### Known limits

Stated in the specifications, collected here:

- **No independent review yet.**
- **No key rotation in personal sync.** A leaked phrase or a removed device
  keeps its access to what was synced, and a removed device can still read
  later changes that it obtains from the relay. Removing a device stops it
  syncing without changing keys; changing them is specified as Stage 2 of
  [removing a device](docs/sync-encryption.md#removing-a-device) and is not
  built. Only removing a member from a shared project starts a new key epoch.
  See [Removing a device](#removing-a-device) below.
- **No forward secrecy.** The keyring key is long-lived.
- **No freshness or completeness proof.** A relay can withhold records, show
  devices different views, or replay valid data to a device from before its
  first sync. Sequence checks detect an honest relay's data loss, not a lying
  one.
- **Metadata.** Stream grouping, counts, sizes, timing and device IDs are
  visible to the relay. There is no padding.
- **The local store is plaintext SQLite**, and secrets on macOS are in an
  owner-only file by default.
- **Signatures and TLS are classical.** Content confidentiality rests on the
  pre-shared 256-bit secret, and for sharing on the hybrid key encapsulation.
- **Every device of an account can write anything.** There are no roles within
  an account.

Sharing adds its own [limits](#known-limits-of-sharing).

### Sharing

Sharing adds people to this model: an owner shares one project with members on
the same relay. The normative text is the "Sharing" section of each
specification ([encryption](docs/sync-encryption.md#sharing),
[wire protocol](docs/sync-wire-protocol.md#sharing)); the
[sharing design](docs/2026-12-21-sharing-design.md) explains the choices, and
ADRs [0015](docs/adr/0015-share-codes-identify-people.md),
[0016](docs/adr/0016-owner-signed-roster-and-envelope-authorship.md) and
[0017](docs/adr/0017-one-hybrid-encryption-key-per-account.md) record them.
Everything above still holds for a project that is not shared. The sharing
code is behind the `sharing` Cargo feature of `tracker-cli`, which is on by
default and implies `sync`.

In short: a person is named by a **share code**, which is their sync account
ID. Their **key bundle**, signed by one of their devices, publishes one hybrid
encryption key. Membership is an owner-signed, hash-chained **roster** that the
relay stores in clear and derives access from. The owner gives a member the
project's keys in an **invitation**, sealed to that key and left in the
member's **mailbox** on the relay. The **envelope signature** that every op
already carries is the proof of who wrote it, and every device checks it
against the roster.

To **remove** a member, the owner's device first records in its own keyring
whom the next key epoch's key is withheld from (keyring type `08`, a
**removal begun**), makes that key, and sends it to every member who stays as
a **key update**. It then appends a roster record that removes the account
and starts the new epoch, and finally a **cut**: a roster record that signs
the list of every envelope of the closed epoch, its **cut manifest**. Devices
accept an envelope of a closed epoch only if its cut lists it. The removal
begun record exists because the key may reach the other members before the
removal record does: no device of the owner may then use that epoch to remove
someone else, who would otherwise hold the key of the epoch after their own
removal. [ADR 0019](docs/adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md)
and the [removal design](docs/2026-12-21-sharing-phase-2-design.md) explain
the cut.

#### Trust boundaries added by sharing

| Party | Trusted for | Not trusted for |
| --- | --- | --- |
| The owner and the owner's devices | The project: its settings, its membership, and every op they upload, which may name any actor | Ops that look as if a member wrote them: the signer is shown |
| A member and their devices | The project's content: reading all of it and writing task, label and dependency ops in their own name | The owner's other projects; project settings; membership; other people's names and ops |
| Someone with a person's share code, on the same relay | Nothing | Who they say they are in an invitation |
| The relay | Availability, as before, and access control as a first line | Membership, key bundles, invitations, authorship: clients verify each |

The specification's [threat model additions](docs/sync-encryption.md#threat-model-additions)
list each threat and its result.

#### Sharing properties, and where to check them

| Property | Specified | Enforced in | Tested in |
| --- | --- | --- | --- |
| The relay cannot substitute a key for a share code | [Key bundle](docs/sync-encryption.md#account-encryption-key-and-key-bundle) | The chain from share code to account key to device to bundle: `crates/tracker-sync/src/engine/sharing.rs`, with frames in `crates/tracker-proto/src/bundle.rs` and `share_code.rs`. The relay checks the same chain on publication: `put_key_bundle` in `crates/tracker-server/src/api.rs` | `crates/tracker-sync/tests/key_bundle.rs` (`each_broken_link_of_the_chain_is_refused_and_nothing_is_stored`, `a_share_code_fetches_verifies_and_stores_the_bundle_and_its_device`); `crates/tracker-server/tests/sharing.rs` (`each_broken_link_of_the_chain_is_refused`); `crates/tracker-proto/tests/sharing.rs` (`a_share_code_rejects_each_kind_of_error`) |
| The relay cannot make a sender use a weaker algorithm, or roll a bundle back | [Key bundle](docs/sync-encryption.md#account-encryption-key-and-key-bundle) | A bundle is signed as a whole and must extend the one a client stored: `crates/tracker-proto/src/bundle.rs`, `crates/tracker-sync/src/engine/sharing.rs`; no fallback in `crates/tracker-crypto/src/kem.rs` | `crates/tracker-sync/tests/key_bundle.rs` (`a_bundle_that_drops_or_changes_a_verified_key_is_a_relay_fault`); `crates/tracker-proto/tests/sharing.rs` (`a_bundle_does_not_extend_one_with_another_key_person_or_account`); `crates/tracker-server/tests/sharing.rs` (`a_key_bundle_put_again_extended_shortened_and_in_conflict`); `crates/tracker-crypto/tests/kem.rs` (`an_unknown_algorithm_is_an_error_not_a_fallback`) |
| Only the owner's devices write the roster; the relay cannot add, alter or reorder entries | [Roster](docs/sync-encryption.md#roster); [wire](docs/sync-wire-protocol.md#roster) | One verifier for client and relay, `crates/tracker-proto/src/roster_chain.rs`; the client's use in `crates/tracker-sync/src/engine/roster.rs`; the relay's in `crates/tracker-server/src/api.rs` | `crates/tracker-proto/tests/roster_chain.rs`; `crates/tracker-sync/tests/roster_invite.rs` (`a_tampered_roster_entry_is_a_relay_fault_and_is_not_stored`, `a_truncated_roster_or_a_head_below_the_verified_one_is_a_fault`, `an_entry_of_an_unknown_type_needs_an_upgrade`, `two_owner_devices_racing_to_append_both_land`); `crates/tracker-server/tests/rosters.rs` (`each_broken_rule_is_refused_and_nothing_is_stored`, `a_stale_head_is_told_to_refresh`) |
| Only the invitee can open an invitation, and it cannot be moved to another recipient, sender or stream | [Invitation](docs/sync-encryption.md#invitation); [key encapsulation](docs/sync-encryption.md#key-encapsulation) | `crates/tracker-crypto/src/invitation.rs` and `kem.rs` | `crates/tracker-crypto/tests/invitation.rs` (`each_header_field_is_bound`, `another_recipients_seed_does_not_open`, `an_altered_kem_ciphertext_nonce_ciphertext_or_tag_does_not_open`, `the_invitation_matches_the_known_answer_vectors`); `crates/tracker-crypto/tests/kem.rs` (`x_wing_matches_the_draft_06_vectors`, `a_public_key_that_fails_the_modulus_check_is_refused`); `crates/tracker-crypto/tests/ml_kem.rs` (NIST vectors) |
| An invitation is accepted only from the sender the invitee named, and only if the roster lists the invitee | [Invitation](docs/sync-encryption.md#invitation), steps 1 to 6 | `crates/tracker-sync/src/engine/membership.rs` | `crates/tracker-sync/tests/membership.rs` (`step_1_…` to `step_6_…`, `another_share_code_than_the_senders_is_refused`, `accepting_an_unverified_sender_needs_the_explicit_choice`); `crates/tracker-cli/tests/share.rs` (`accepting_needs_the_senders_code_or_an_explicit_unverified_sender`) |
| No invitation can cause a keyring error | [Invitation](docs/sync-encryption.md#invitation); [keyring types](docs/sync-encryption.md#keyring-record-types-for-sharing) | `crates/tracker-sync/src/engine/membership.rs`; records in `crates/tracker-crypto/src/sharing_records.rs` | `crates/tracker-sync/tests/membership.rs` (`step_6_refuses_the_keyring_stream_and_a_project_or_stream_already_held`, `a_second_invitation_for_a_joined_project_with_other_keys_is_refused_without_a_keyring_error`, `two_devices_of_a_person_accepting_at_once_write_one_record`) |
| Every device decides alike who signed an op of a shared project and whether that account may write it | [Authorship](docs/sync-encryption.md#authorship) | `crates/tracker-sync/src/engine/authorship.rs`, with the signer search in `roster_signer` in `crates/tracker-sync/src/engine/roster.rs`; a device refuses to upload what others would reject: `may_upload` | `crates/tracker-sync/tests/authorship.rs` (a test for each rule, `honest_devices_given_the_same_hostile_stream_end_alike`, `one_device_key_under_two_accounts_signs_for_neither`, `the_owners_op_with_a_members_actor_applies_and_is_shown_as_uploaded_by_the_owner`, `a_member_device_refuses_to_upload_what_it_may_not_write`); `crates/tracker-app/tests/sharing.rs` |
| A member cannot read the owner's other projects | [Threat model additions](docs/sync-encryption.md#threat-model-additions) | An invitation carries one project's content keys and op-ID key: `crates/tracker-crypto/src/invitation.rs` | `crates/tracker-sync/tests/authorship.rs` (`a_member_cannot_read_another_project_of_the_owner`) |
| A non-member cannot fetch a shared project, or tell that it exists | [Access](docs/sync-wire-protocol.md#access) | `crates/tracker-server/src/api.rs` | `crates/tracker-server/tests/shared_push.rs` (`to_a_non_member_a_shared_stream_looks_like_one_that_does_not_exist`); `rosters.rs` (`to_a_non_member_a_roster_looks_like_one_that_does_not_exist`); `sharing.rs` (`a_co_member_reads_and_registers_devices_and_a_stranger_cannot`) |
| Nobody can upload to a shared stream an envelope that no member's device signed, or one outside the signer's epochs | [Shared project streams](docs/sync-wire-protocol.md#shared-project-streams) | `crates/tracker-server/src/api.rs` | `crates/tracker-server/tests/shared_push.rs` (`an_envelope_that_no_member_device_signed_is_refused`, `key_epochs_must_lie_in_the_signers_membership`) |
| Only an owner whose roster lists a person can post to that person's mailbox | [Mailbox](docs/sync-wire-protocol.md#mailbox) | `crates/tracker-server/src/api.rs` | `crates/tracker-server/tests/mailbox.rs` (`only_the_owner_of_a_roster_that_lists_the_recipient_may_post`, `mailbox_posts_are_limited_in_rate_and_number`) |
| The relay stores no plaintext of a shared project, display names included, and only the columns it is meant to see | PRD AC-48; [threat model additions](docs/sync-encryption.md#threat-model-additions) | Sealing in `tracker-sync`; names travel only inside ops and invitations | `crates/tracker-server/tests/relay_blindness.rs` (`the_sqlite_relay_holds_no_plaintext_or_secret_identifier`, `the_postgres_relay_holds_no_plaintext_or_secret_identifier`, with an allowlist of every table's columns; the scenario includes a removal with its key update, cut and manifest); `crates/tracker-sync/tests/relay_blindness.rs` (`the_relay_database_holds_no_plaintext_of_a_shared_project`) |
| Sharing secrets are never stored in clear on a device | [Keyring types](docs/sync-encryption.md#keyring-record-types-for-sharing) | Encrypted keyring records: `crates/tracker-crypto/src/sharing_records.rs` | `crates/tracker-sync/tests/key_bundle.rs` (`the_seed_is_not_in_any_plaintext_table`); `roster_invite.rs` (`no_content_key_or_op_id_key_is_stored_in_clear`); `membership.rs` (`no_content_key_or_op_id_key_of_a_joined_project_is_stored_in_clear`) |
| A member cannot use up the owner's storage for other projects | [Shared project streams](docs/sync-wire-protocol.md#shared-project-streams) | A per-project byte limit below the owner's quota: `crates/tracker-server/src/api.rs`, `limits.rs` | `crates/tracker-server/tests/shared_push.rs` (`a_shared_project_has_its_own_byte_limit`, `stored_bytes_are_charged_to_the_owner`, `new_ops_are_charged_to_the_pusher`) |
| No relay log line pairs an owner with a member | [Logs and limits](docs/sync-wire-protocol.md#logs-and-limits); [relay issues](docs/relay-issues.md) | `crates/tracker-server/src/logging.rs` | `crates/tracker-server/tests/logging.rs` (`no_line_of_a_whole_shared_scenario_names_both_an_owner_and_a_member`, `sharing_refusals_name_the_bearer_and_never_the_other_account`) |
| Repair restores a shared project, and no device ever signs another account's op | [Kept envelopes and repair](docs/sync-encryption.md#kept-envelopes-and-repair); [repair with shared projects](docs/sync-wire-protocol.md#repair-with-shared-projects) | `crates/tracker-sync/src/engine/repair.rs` | `crates/tracker-sync/tests/shared_repair.rs` (`a_total_loss_repaired_by_the_owner_then_by_the_members_converges`, `after_a_total_loss_a_member_waits_for_the_owner_and_uploads_nothing`, `an_op_of_a_member_who_never_comes_back_is_restored_with_its_original_signature`, `ops_another_account_signed_leave_the_outbox_unsealed`, `a_displaced_op_is_reported_with_its_signer_and_the_relay_keeps_the_first`) |
| A store with a shared project cannot be moved to another relay | [Repair with shared projects](docs/sync-wire-protocol.md#repair-with-shared-projects) | `crates/tracker-sync/src/engine/repair.rs` | `crates/tracker-sync/tests/shared_repair.rs` (`repair_with_another_relay_is_refused_before_any_request_while_a_project_is_shared`); `crates/tracker-cli/tests/share.rs` (`moving_to_another_relay_is_refused_while_a_project_is_shared`) |
| Names that another account chose cannot inject terminal control sequences | [Invitation](docs/sync-encryption.md#invitation) | Escaping in `crates/tracker-app/src/text.rs` | `crates/tracker-cli/tests/share.rs` (`names_from_another_account_are_escaped`, `names_in_the_activity_log_from_another_account_are_escaped`) |

Removing a member adds these:

| Property | Specified | Enforced in | Tested in |
| --- | --- | --- | --- |
| Only the owner removes, never the owner itself, one removal at a time, and the relay cannot add or alter a removal | [Roster records](docs/sync-encryption.md#roster-records); [roster checks](docs/sync-wire-protocol.md#roster-checks-for-removal) | The shared verifier, `crates/tracker-proto/src/roster_chain.rs` | `crates/tracker-proto/tests/roster_chain.rs` (`the_owner_is_never_removed`, `only_a_current_member_is_removed`, `a_cut_follows_a_removal_once`, `a_removed_account_comes_back_only_as_the_same_person`, `a_removal_entry_is_checked_for_its_signature_first`); `crates/tracker-server/tests/removal.rs` (`each_broken_rule_of_removal_is_refused`, `a_removal_is_followed_only_by_its_cut`) |
| A removed member cannot read what is written after the removal, or fetch anything new | [Removing](docs/sync-encryption.md#removing); [access after a removal](docs/sync-wire-protocol.md#access-after-a-removal) | The new key goes only to current members: `crates/tracker-sync/src/engine/remove.rs`. The relay answers the removed account as a non-member: `crates/tracker-server/src/api.rs` | `crates/tracker-sync/tests/removal.rs` (`a_removal_is_seen_by_the_owners_other_device_the_remaining_member_and_the_removed_one`, `withdrawing_an_invitation_is_a_removal`); `crates/tracker-server/tests/removal.rs` (`a_removed_account_reads_the_roster_and_nothing_else`, `key_updates_reach_current_members_only`, `a_removal_deletes_the_invitations_waiting_for_the_removed_account`) |
| Only the intended member can open a key update, and only one from the owner's device is applied | [Key updates](docs/sync-encryption.md#key-updates) | `crates/tracker-crypto/src/key_update.rs`; the recipient's checks in `crates/tracker-sync/src/engine/removal.rs` | `crates/tracker-crypto/tests/key_update.rs` (`each_header_field_is_bound`, `another_recipients_seed_does_not_open`, `the_key_update_matches_the_known_answer_vectors`); `crates/tracker-sync/tests/removal.rs` (`an_altered_key_update_is_refused_or_waits`, `a_key_update_to_another_recipient_or_from_a_device_the_owner_did_not_certify_is_refused`, `a_key_update_from_a_member_rather_than_the_owner_waits_unreported`, `a_key_update_for_a_held_epoch_is_deleted_if_the_same_and_reported_if_not`) |
| After the cut, nothing can be added to the closed epoch, and every device judges its envelopes alike | [What devices accept](docs/sync-encryption.md#what-devices-accept); [epoch checks on a push](docs/sync-wire-protocol.md#epoch-checks-on-a-push); [ADR 0019](docs/adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md) | Manifests in `crates/tracker-proto/src/cut.rs`; the client's verdicts in `crates/tracker-sync/src/engine/removal.rs` and `authorship.rs`; the relay's push and cut checks in `crates/tracker-server/src/api.rs` and its storage | `crates/tracker-sync/tests/removal.rs` (`an_envelope_of_a_closed_epoch_applies_only_if_its_cut_lists_it`, `an_envelope_of_a_closed_epoch_waits_for_its_cut_then_applies`, `a_cut_rejects_an_applied_envelope_it_does_not_list_and_the_view_is_rebuilt`, `a_manifest_that_fails_its_checks_is_a_relay_fault`, `an_envelope_at_the_roster_epoch_applies_only_within_its_signers_membership`); `crates/tracker-server/tests/removal.rs` (`a_closed_epoch_takes_only_what_its_cut_lists`, `a_cut_needs_a_manifest_that_lists_every_envelope_of_its_epoch`, `a_manifest_is_replaced_before_its_cut_and_refused_after_it`) |
| The new key of a begun removal never goes to anyone but the members who stay | [Removing](docs/sync-encryption.md#removing), keyring type `08` | `claim_epoch` in `crates/tracker-sync/src/engine/remove.rs`; the record in `crates/tracker-crypto/src/sharing_records.rs`, read in `crates/tracker-sync/src/keyring.rs` | `crates/tracker-sync/tests/removal.rs` (`a_removal_begun_for_one_member_is_finished_before_another_member_is_removed`, `of_two_devices_beginning_removals_of_two_members_at_once_the_first_in_the_keyring_wins`, `a_key_for_the_next_epoch_that_no_removal_begun_withholds_is_never_used`); `crates/tracker-crypto/tests/sharing_records.rs` (`a_removal_begun_record_has_the_specified_layout_and_round_trips`) |
| An interrupted removal is finished by any device of the owner, and two devices removing at once double nothing | [Removing](docs/sync-encryption.md#removing) | `crates/tracker-sync/src/engine/remove.rs` | `crates/tracker-sync/tests/removal.rs` (`an_interrupted_removal_is_finished_by_any_device_of_the_owner`, `two_devices_removing_one_member_at_once_both_proceed_and_nothing_is_doubled`); `crates/tracker-cli/tests/share_remove.rs` (`an_interrupted_removal_is_reported_and_finished_by_the_next_sync`) |
| Repair restores a project with removals, and a removed member restores nothing | [Repair with removals](docs/sync-wire-protocol.md#repair-with-removals) | `crates/tracker-sync/src/engine/repair.rs` | `crates/tracker-sync/tests/removal_repair.rs` (`a_total_loss_after_a_removal_is_repaired_by_the_owner_a_member_and_the_removed_member`, `a_member_repairing_first_waits_for_the_owner_then_finishes`, `a_restore_taken_between_the_removal_and_its_cut_is_repaired`, `an_interrupted_removal_the_relay_lost_is_finished_after_the_closed_epoch_returns`, `a_removed_member_cannot_put_back_a_manifest`); `crates/tracker-cli/tests/share_repair.rs` (`a_removed_members_repair_says_so_restores_nothing_and_succeeds`) |

Invitations, key updates, keyring records, rosters, device lists and the
other sharing frames are fuzzed too (`fuzz/fuzz_targets/`). The container system tests run sharing scenarios, but
none with a removal yet; the tests above run the client against an in-process
relay.

#### Keys added by sharing

```mermaid
flowchart TD
  kk["keyring key<br/>(from the phrase)"] -- "encrypts" --> r03["keyring type 03:<br/>account encryption seed, 32 random bytes"]
  r03 --> kem["X-Wing key pair<br/>(X25519 + ML-KEM-768)"]
  kem -- "public key" --> bundle["key bundle on the relay<br/>signed by a device"]
  bundle -- "fetched and verified<br/>against the share code" --> owner["the owner's device"]
  owner -- "encapsulates to it;<br/>HKDF; XChaCha20-Poly1305;<br/>Ed25519 by the device" --> inv["invitation:<br/>every epoch's content key,<br/>the project's op-ID key, names"]
  kem -- "decapsulates" --> inv
  inv -- "accepted" --> r04["keyring type 04 of the member:<br/>the shared project's mapping and keys"]
  kk -- "encrypts" --> r04
```

| Secret | Lifetime | Where it lives |
| --- | --- | --- |
| Account encryption seed (keyring type `03`) | Forever; one for each algorithm | Encrypted in the keyring, like project keys. Every device of the account derives the same X-Wing key pair from it |
| A shared project's content keys and op-ID key, on a member's devices (type `04`) | Forever; one key per epoch | Encrypted in the member's keyring |
| An invitation's or key update's shared secret and derived key | While sealing or opening | Memory, wiped after use |
| A later content key of a shared project, on a member's devices (type `05`) | Forever | Encrypted in the member's keyring, from a key update |
| A key update the owner's device sealed | Until the member is seen using its epoch, or is no longer a current member | The owner's device, in its sealed form, to post again |

An invitation carries the key of every epoch from 1 to the roster epoch, so a
member can read the whole history. Its sealed bytes stay on the relay until
the invitee accepts or declines it, or is removed. A key update carries one
later epoch's key, sealed the same way, and stays on the relay until the
member's device applies it, or the member is removed.

#### Inviting and accepting

```mermaid
sequenceDiagram
  participant M as Member's device
  participant R as Relay
  participant O as Owner's device
  participant M2 as Member's other device

  M->>M: share id: create the encryption seed (keyring type 03)
  M->>R: PUT /v1/keys (key bundle, signed by M)
  M-->>O: the share code, by any channel
  O->>R: GET /v1/accounts/{member}/keys
  O->>O: verify: SHA-256(account key) = code, certificate, bundle signature
  O->>O: refuse a person ID already on the roster or an actor in the log
  O->>R: the first time: keyring type 07, then roster entry 1 (the owner)
  O->>R: roster entry "add member at epoch e" (compare-and-append)
  R->>R: verify the owner's device, index, prev hash and signature
  O->>O: member.invite op; seal the invitation to the member's key
  O->>R: POST /v1/accounts/{member}/mailbox
  R->>R: the sender owns a roster for this stream that lists the member
  O-->>M: their own share code, by a channel the member trusts
  M->>R: GET /v1/mailbox
  M->>M: share accept --from code: checks 1 to 6 of the specification
  M->>R: keyring type 04 (compare-and-append)
  M->>R: DELETE /v1/mailbox/{id}, then pull the project stream from 0
  M->>R: push member.set (name), signed by M
  R-->>M2: the keyring, with type 04, at its next sync
```

Each step is persisted before what it sends, so an interrupted invitation or
acceptance is finished by the next sync, and a sealed invitation is posted
again unchanged, never sealed twice. A check that fails leaves the invitation
in the mailbox and writes nothing to the keyring.

#### Verifying a pulled envelope in a shared project

This replaces the signer check of [Verifying on pull](#verifying-on-pull) for
a shared project; the sequence, key, decoding, version and clock checks there
still apply.

```mermaid
flowchart TD
  start["An entry of a shared stream"] --> signers{"Roster accounts with a device of this ID<br/>(on its device list, or certified if it has none)<br/>whose key verifies the signature?"}
  signers -- "none, after one roster refresh" --> fault["Not authentic:<br/>stop the stream, keep the cursor, report"]
  signers -- "one or more" --> top{"Key epoch at most<br/>the roster epoch, after a refresh?"}
  top -- no --> rej["Authentic, not applicable:<br/>store as rejected, advance the cursor, report"]
  top -- yes --> open["Decrypt and decode"]
  open --> pick{"Exactly one of them qualifies?<br/>A device cut that lacks the envelope<br/>disqualifies its account"}
  pick -- "a device cut not yet verified" --> stall
  pick -- "none, or several" --> rej
  pick -- selected --> first{"Epoch in one of the signer's ranges?<br/>A closed epoch: listed by its verified cut?"}
  first -- "closed, no verified cut yet" --> stall["Wait for the cut:<br/>stall the stream, report a removal in progress"]
  first -- no --> rej
  first -- yes --> actor{"A member's op has that member as actor?<br/>The owner may use any actor"}
  actor -- no --> rej
  actor -- yes --> kind{"A kind this account may write?<br/>Members: tasks, labels, dependencies,<br/>their own member.set"}
  kind -- no --> rej
  kind -- "yes, or a kind not known yet" --> apply["Store the signer and the exact envelope,<br/>then continue as for any op"]
```

Each verdict depends only on the envelope, the confirmed keys, the roster with
its manifests, and the records of the device lists that add devices, so every
device reaches the same one. The relay checks only that some member's device
signed the envelope within that account's epochs, that a closed epoch's cut
lists it, and that a device cut for that device, if there is one, lists it; it
cannot read the op, so the actor and kind rules are
the clients' alone.

#### Repairing a shared project

```mermaid
flowchart TD
  start["tracker sync repair: the device's own account,<br/>and its key bundle if the relay has none"] --> each["For each shared project"]
  each --> owner{"Owning account and roster<br/>on the relay, or may this<br/>device restore them?"}
  owner -- "no (a member, after the owner's data was lost)" --> wait["Report that it waits for its owner's repair;<br/>skip it; exit non-zero"]
  owner -- yes --> roster["Append the verified roster entries the relay lacks,<br/>unchanged, after registering their signers' devices"]
  roster --> devices["Register the other people's devices the relay forgot,<br/>from their stored certificates"]
  devices --> pull["Pull the stream from 0"]
  pull --> push["Push every kept envelope the relay lacks, unchanged"]
  push --> own{"Owner's device?"}
  own -- yes --> seal["Seal its own account's ops that have no kept envelope;<br/>post again the invitations it sealed that are not accepted"]
  own -- no --> done["Report ops it cannot restore"]
  seal --> done
```

Every step is idempotent, so the owner and the members can run repair in any
order and again. A different envelope that the relay already holds for an op
ID wins, and repair reports the op as displaced, naming its signer.

With removals, the owner's device puts back each cut manifest before its cut,
finishes a removal that has no cut yet, and posts its saved key updates
again; a current member puts back a manifest the relay lost; a removed member
restores nothing. The [wire protocol](docs/sync-wire-protocol.md#repair-with-removals)
gives the order.

#### Known limits of sharing

Stated in the specifications, collected here:

- **No independent review yet**, and none of `x-wing` or `ml-kem` exists: by
  their own READMEs they are unaudited. X-Wing is an Internet-Draft, pinned to
  revision 06. This is the largest item for the review.
- **Removal looks forward only.** A removed member keeps every key and change
  they received. Nothing written after the removal reaches them once the
  remaining devices have the new key.
- **Between the removal record and the cut, a relay can help the removed
  member write.** The cut lists whatever the relay showed the owner's device,
  so such changes are kept. The window lasts until the owner's device
  finishes the removal.
- **A removal needs the owner's device.** If all of the owner's devices are
  lost between the removal record and the cut, the project stalls for
  everyone at the first envelope of the closed epoch they have not applied,
  until the owner joins a new device with the recovery phrase. A member who
  never receives a key update waits, and its device says so, until the
  owner's device posts it again.
- **A relay can hide a removal from a member.** That member keeps writing at
  the old epoch, readable by the removed person, until it sees the roster.
  It is the same limit as a withheld roster entry.
- **A removed member keeps the project's op-ID key.** With the relay's help
  they can recognise the wire IDs of changes they already knew, and learn
  nothing new.
- **A member can forge a removal on a device too old to know the kind.** A
  `member.remove` written by a member is let through by a device whose
  version does not know that op kind, and that device applies it after
  upgrading. It changes how the person is shown and whether they can be
  assigned there; membership comes from the roster and is unaffected.
- **A removed device of a member signs in a project until its owner's device
  syncs.** Until the owner's device writes the device cut, members' devices
  accept what the removed device signs there, if the relay or a current
  member passes it on. A removal does not change the project's key: see
  [Removing a device](#removing-a-device).
- **A member reads all history,** from epoch 1, including values later changed.
- **A relay can show different members different rosters** built from the
  owner's own conflicting proposals, and can withhold the newest roster
  entries or an invitation. Members cannot detect this. It gains the relay no
  more than withholding: delay or denial, not disclosure.
- **The owner can upload an op that names a member as its actor.** It is
  applied, and shown as uploaded by the owner on every device.
- **A device key that two people list signs for neither.** If a member
  certifies another person's device key as their own, with the relay's help,
  every device finds that envelopes signed with that key have no signer, and
  rejects them. It needs both people and the relay to act together, and lets
  neither of them write anything with that key.
- **A declined invitation can come back.** The owner's `sync repair` posts
  every invitation not yet accepted again, because the owner cannot read the
  invitee's mailbox. The device that declined it deletes it again; the
  invitee's other devices list it again.
- **Names in an invitation are unverified claims.** The project name and the
  owner's display name come from the sender. Only the sender's share code,
  checked with `--from`, is verified. Display names inside a project are
  whatever each person set.
- **Members are trusted within their rights.** A member can write any task
  field and set their clock up to 24 hours ahead to win conflicts until then;
  the relay cannot check what it cannot read.
- **After the relay loses data, a member can upload a different op under the
  ID of another person's lost op** before it is returned. The relay keeps the
  first; repair reports the held op as displaced.
- **No forward secrecy for invitations.** The account encryption key is
  long-lived: whoever later gets a person's keyring key and has recorded the
  relay's data can open that person's invitations.
- **Metadata.** The relay sees which accounts share each project, their person
  IDs and public keys, when each was added or removed, who pushed what and
  when, and for each key update its sender, recipient, project stream, epoch
  and size.
- **One relay.** Both people must use the same relay, and a store with a
  shared project cannot move to another.

### Removing a device

The normative text is the "Removing a device" section of each specification
([encryption](docs/sync-encryption.md#removing-a-device),
[wire protocol](docs/sync-wire-protocol.md#removing-a-device)); the
[device removal design](docs/2026-12-22-device-removal-design.md) explains the
choices, and ADRs [0020](docs/adr/0020-account-signed-device-list-and-rekey.md)
and [0021](docs/adr/0021-the-stream-owner-cuts-a-removed-device.md) record
them. It has two stages. Stage 1, which is built, removes a device: it can no
longer sync, and every device agrees on which of its changes count. Stage 2,
which changes the keys so that a removed device cannot read what is written
later, is specified and not built.

In short: an account has a **device list** on the relay, public and
hash-chained like a roster. The account key signs the entries that add a
device and remove one, so removing needs the recovery phrase; a device signs
the entry that retires itself. For an account with a list, the list, not a
device certificate, says which devices sign, and the signer check of
[Verifying on pull](#verifying-on-pull) takes the device's key from it. Before
it removes a device, the removing device uploads a **device manifest**, the
digests of every envelope the removed device signed in the streams the account
owns, and the removal entry signs its hash. The account's devices then accept
an envelope of the removed device only if the manifest lists it, and judge
again what they applied earlier. In a shared project, a device of the
project's owner appends a **device cut** to the roster, with its own manifest,
for that project's envelopes. A retirement makes no cut. Device names are in
the encrypted keyring, not on the list. An account that has no list yet keeps
every earlier rule, until a device that holds the phrase creates one.

| Threat | Stage 1, built |
| --- | --- |
| The removed device syncs | Prevented: the relay refuses it |
| Its holder reads changes written after the removal, with the relay's help or a copy of its data | **Not prevented:** it holds the keys |
| Its holder writes as the device in the account's own streams, with the relay's help | Rejected on every device of the account that has seen the removal |
| The same, in a shared project | Accepted until the owner's device writes the device cut, then rejected on every device |
| A stolen device removes or retires the person's other devices | Prevented: removing needs the account key, and a device retires only itself |
| A stolen device retires itself to drop what it wrote | Prevented: a retirement makes no cut |
| Someone has the recovery phrase | Not covered: start a new account |

The specification's
[threat model additions for device removal](docs/sync-encryption.md#threat-model-additions-for-device-removal)
list every threat, for both stages.

| Property | Specified | Enforced in | Tested in |
| --- | --- | --- | --- |
| Only the account key adds or removes a device, a device retires only itself, and the relay cannot add, alter or reorder list entries | [The device list](docs/sync-encryption.md#the-device-list); [device list checks](docs/sync-wire-protocol.md#device-list-checks) | One verifier for client and relay, `crates/tracker-proto/src/device_list_chain.rs`; the client's use in `crates/tracker-sync/src/engine/device_list.rs`; the relay's in `crates/tracker-server/src/api.rs` | `crates/tracker-proto/tests/device_list_chain.rs` (`each_record_is_signed_by_the_key_its_type_names`, `a_wrong_prev_is_refused`, `a_retirement_names_a_live_device`); `crates/tracker-sync/tests/device_list.rs` (`an_entry_that_does_not_verify_stops_sync_as_a_relay_fault`, `a_list_behind_the_verified_head_or_reported_missing_is_a_relay_fault`); `crates/tracker-sync/tests/device_removal.rs` (`a_stolen_device_cannot_remove_another_device_and_can_only_retire_itself`); `crates/tracker-server/tests/device_lists.rs` (`each_broken_rule_is_refused_and_nothing_is_stored`, `who_may_append_to_the_list`) |
| The relay refuses a removed, retired or unlisted device, and a removal needs a manifest of every envelope the device signed | [What the relay refuses a device](docs/sync-wire-protocol.md#what-the-relay-refuses-a-device); [device list checks](docs/sync-wire-protocol.md#device-list-checks) | `crates/tracker-server/src/api.rs` and its storage | `crates/tracker-server/tests/device_lists.rs` (`every_other_route_serves_only_a_live_device`); `crates/tracker-server/tests/device_removal.rs` (`every_other_route_refuses_a_removed_device`, `a_removal_needs_a_device_manifest_that_lists_every_envelope_of_the_device`, `pushes_of_a_removed_devices_envelopes_into_each_kind_of_stream`) |
| The account's devices accept a removed device's envelope only if its manifest lists it, including what they applied before they saw the removal | [What the account's own devices accept](docs/sync-encryption.md#what-the-accounts-own-devices-accept) | `crates/tracker-sync/src/engine/device_list.rs`; the store's rejection in `crates/tracker-store/src/envelope_digests.rs` | `crates/tracker-sync/tests/device_list.rs` (`a_removed_devices_envelope_counts_only_if_its_manifest_lists_it`, `a_removed_devices_envelope_waits_until_its_manifest_is_verified`, `an_op_applied_before_the_removal_and_missing_from_the_manifest_stops_counting`, `a_keyring_record_applied_before_the_removal_is_judged_again`, `a_device_manifest_that_does_not_match_its_removal_is_a_relay_fault`) |
| In a shared project, every device agrees on a removed device's envelopes once the owner's device has written the device cut | [Device cuts in shared projects](docs/sync-encryption.md#device-cuts-in-shared-projects) | The rules for record `05` in `crates/tracker-proto/src/roster_chain.rs`; `crates/tracker-sync/src/engine/device_cuts.rs` and `authorship.rs` | `crates/tracker-proto/tests/roster_chain.rs` (`a_device_cut_for_an_account_never_listed_is_refused`, `a_device_cut_manifest_is_verified_against_its_cut`); `crates/tracker-sync/tests/device_cuts.rs` (`the_owner_writes_a_device_cut_for_a_members_removed_device`, `an_envelope_the_device_cut_lacks_is_rejected_whichever_is_learnt_first`, `a_member_learning_the_device_cut_before_the_removal_judges_alike`, `a_device_key_on_two_lists_signs_for_neither_and_is_judged_again`); `crates/tracker-server/tests/device_removal.rs` (`a_device_cut_in_the_owners_project_and_in_another_accounts`) |
| A retirement drops nothing, and a retired device's changes stay accepted | [Retiring a device](docs/sync-encryption.md#retiring-a-device) | `crates/tracker-sync/src/engine/remove_device.rs` | `crates/tracker-sync/tests/device_list.rs` (`a_retired_device_stops_and_others_go_on_accepting_what_it_signed`); `crates/tracker-sync/tests/device_cuts.rs` (`a_retired_device_needs_no_device_cut_and_still_signs`) |
| An interrupted removal or retirement is finished or started again, and nothing takes effect before the removal entry | [The removal command](docs/sync-encryption.md#the-removal-command) | `crates/tracker-sync/src/engine/remove_device.rs` | `crates/tracker-sync/tests/device_removal.rs` (`a_removal_stopped_before_its_manifest_is_put_waits_for_the_phrase`, `a_removal_stopped_before_its_entry_is_sent_is_finished_by_a_sync`, `a_removal_stopped_on_one_device_is_finished_on_another`, `a_retirement_stopped_before_its_entry_is_finished_by_the_next_sync`); `crates/tracker-cli/tests/sync_devices.rs` (`an_interrupted_removal_is_listed_and_the_next_sync_finishes_it`) |
| A store upgraded from a version before device removal verifies every envelope it reads again to learn which envelope each change came in | [The device manifest](docs/sync-encryption.md#the-device-manifest) | `crates/tracker-sync/src/engine/envelope_digests.rs` | `crates/tracker-sync/tests/envelope_digests.rs` (`the_read_of_an_upgraded_store_records_nothing_from_a_forged_keyring_envelope`, `the_read_of_an_upgraded_store_records_nothing_from_a_forged_project_envelope`); `crates/tracker-sync/tests/device_list.rs` (`the_read_of_an_upgraded_store_records_nothing_from_a_forged_envelope`) |
| The relay stores no device name and no plaintext of a removal | [Device names](docs/sync-encryption.md#device-names) | Names in the encrypted keyring: `crates/tracker-crypto/src/device_records.rs`, read in `crates/tracker-sync/src/keyring.rs` | `crates/tracker-server/tests/relay_blindness.rs` (the scenario includes a device list with a removal, its device manifest and a device cut, with an allowlist of every table's columns) |

Device list entries and manifests are checked against known-answer vectors
in `crates/tracker-proto/tests/device_frames.rs`. No container system test
removes a device yet; the tests above run the client against an in-process
relay.

#### Known limits of device removal

Stated in the specification, collected here:

- **Stage 1 does not change keys.** A removed device keeps every key and
  change it had. With the relay's help or a copy of the relay's data, whoever
  holds it can read changes written after the removal, and open invitations
  and key updates sent to the account later.
- **Nothing protects against someone who has the recovery phrase.**
- **A retired device that was not wiped** still holds the keys, and with the
  relay's help still signs changes that other devices accept. Remove it as
  well.
- **In a shared project, a removed device still signs until the owner's
  device writes the device cut,** if the relay or a current member passes its
  envelopes on.
- **The relay can hide a removal from one of the person's devices.** That
  device keeps accepting the removed device until it sees the list, then
  judges again.
- **The relay can leave a device out when an account's list is first
  created.** That device is then not on the list, and the other devices treat
  what it signed as a relay fault until it joins again with the phrase.
- **A relay restored from a backup that lacks the removal serves the removed
  device again** until a device of the account repairs; devices go on
  refusing what it signs. What the removed device pushed in that time stays
  on the relay, and every device rejects it.
- **The one-time read of an upgraded store can be misled by the relay acting
  with whoever holds a removed device's key.** A store upgraded from a version
  before device removal reads its older streams once, in the account's own
  projects that are not shared, to learn which envelope each change came in.
  It verifies each signature, so the relay alone can make it record nothing
  false. But the relay, together with the holder of the removed device's key,
  can serve a copy of a change freshly signed with that key, whose digest the
  manifest lacks. The read takes an envelope for a change only if it was
  signed by the device the store recorded when it applied the change, so this
  works only for a change that the removed device itself signed before its
  removal; the upgraded device then rejects that change.
- **Every device of the account must be upgraded before a removal.** An older
  client keeps accepting a removed device's envelopes if a relay serves them.

### How to review

- Start with the two specifications, then `crates/tracker-crypto` (small, no
  I/O) and `crates/tracker-proto/src/frame.rs` with its vectors.
- The client's checks are in `crates/tracker-sync/src/engine.rs`; the relay's in
  `crates/tracker-server/src/api.rs`.
- For sharing, read `crates/tracker-crypto/src/kem.rs` and `invitation.rs`,
  `crates/tracker-proto/src/roster_chain.rs` (the roster verifier that the
  client and the relay share), then the modules of
  `crates/tracker-sync/src/engine/`: `sharing.rs` (key bundles), `roster.rs`,
  `invite.rs`, `membership.rs` (accepting), `authorship.rs` and `repair.rs`.
- For removal, read `crates/tracker-proto/src/cut.rs`, the removal and cut
  rules in `roster_chain.rs`, `crates/tracker-crypto/src/key_update.rs`, then
  `crates/tracker-sync/src/engine/remove.rs` (the owner's steps) and
  `removal.rs` (what every device does).
- For removing a device, read `crates/tracker-proto/src/device_list_chain.rs`
  (the device list verifier that the client and the relay share), the device
  cut rules in `roster_chain.rs`, then the modules of
  `crates/tracker-sync/src/engine/`: `device_list.rs` (the list and what the
  account's devices accept), `remove_device.rs` (removing and retiring),
  `device_cuts.rs` (shared projects) and `envelope_digests.rs` (what a device
  records to build a manifest).
- `just ci` runs every test, the dependency rules and the WebAssembly build;
  `just system-test` runs the container scenarios.
- The in-house [architecture review](docs/m2-architecture-review.md) lists what
  was found and changed before M2 was built.

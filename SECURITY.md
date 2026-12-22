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

**Status.** Tracker is in limited alpha. Its sync has **not had an independent
security review**. One is required before general availability. Until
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

### What Tracker does not protect against

- **A compromised device.** Malware or a person with access to an unlocked
  device reads what you can read.
- **A lost phrase or stolen device, after the fact.** Tracker cannot yet remove
  a device or change the account's keys. The remedy is to
  [start over](USER_GUIDE.md#starting-over) with a new account; what was already
  synced stays readable to whoever has the old phrase or device.
- **Traffic analysis.** The relay and the network see when you sync and how
  much.
- **A relay that withholds data.** Your devices notice a relay that lost data
  and can repair it, but they cannot prove that a relay is showing everything.
- **Future quantum computers, for signatures and HTTPS.** Your content is
  encrypted with keys that come from the phrase, with no public-key exchange, so
  recorded data stays safe. Signatures and the HTTPS connection are classical.

### Sharing a project with another person

Not built yet. It is the next milestone, and its
[design](docs/2026-12-21-sharing-design.md) keeps the same stance: the relay
learns who the members of a project are, and nothing about its content.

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
| The relay stores no content plaintext | PRD AC-27; [envelope](docs/sync-encryption.md#envelope-and-record-types) | `tracker-sync` seals before upload | `crates/tracker-sync/tests/relay_blindness.rs` dumps the relay database after a seeded scenario |
| The relay cannot read content even by mistake | [Architecture §4.1](docs/architecture.md#41-crates) | `tracker-server` depends only on `tracker-proto`; `scripts/check-crate-deps` fails CI otherwise | CI (`just ci`) |
| An envelope cannot be altered, or moved to another account, stream, op ID, epoch or device | [Envelope](docs/sync-encryption.md#envelope-and-record-types) | AEAD associated data and the signature cover the header: `tracker-proto/src/frame.rs`, `tracker-crypto/src/aead.rs` | `crates/tracker-crypto/tests/aead.rs`, `envelopes.rs`; `crates/tracker-proto/tests/frames.rs` with `vectors/frames.json` |
| Only a device certified by the account key can add records | [Key hierarchy](docs/sync-encryption.md#recovery-and-key-hierarchy) | Relay: `tracker-server/src/api.rs` on push. Client, independently: `verify_envelope` and `device_key` in `tracker-sync/src/engine.rs` | `crates/tracker-server/tests/streams.rs`, `registration.rs`; `crates/tracker-sync/tests/enrollment.rs` (forged certificates), `pull.rs` and `keyring.rs` (tampered entries) |
| A session proof cannot be replayed, or used on another relay, device or action | [Sessions](docs/sync-wire-protocol.md#enrollment-and-sessions) | The proof binds action, origin, account, device, key and a single-use challenge: `tracker-server/src/api.rs` | `crates/tracker-server/tests/registration.rs` |
| A bad record does not stop sync, and every device classifies it alike | [Records that cannot be applied](docs/sync-encryption.md#records-that-cannot-be-applied) | `decode_entry` in `tracker-sync/src/engine.rs` | `crates/tracker-sync/tests/rejected.rs` |
| A wrong clock cannot win every conflict | [Architecture §6.1](docs/architecture.md#61-clock) | 24-hour skew limit and quarantine in `tracker-sync` | `crates/tracker-sync/tests/quarantine.rs` |
| The keyring cannot be forked by two devices, and a conflicting mapping stops sync | [Project keys and epochs](docs/sync-encryption.md#project-keys-and-epochs) | Compare-and-append on the relay; `tracker-sync/src/keyring.rs` | `crates/tracker-sync/tests/keyring.rs`, `crates/tracker-crypto/tests/keyring.rs` |
| A relay restored from an old backup is noticed, and repair loses nothing | [Repair](docs/sync-wire-protocol.md#relay-restore-and-repair) | Head and `after_op` checks in `tracker-sync/src/engine.rs` | `crates/tracker-sync/tests/repair.rs`, `recovery.rs`; system scenario `relay-restore` |
| Any merge order gives the same result | [Architecture §6.7](docs/architecture.md#67-convergence-property) | The fold in `tracker-core/src/fold.rs` | `crates/tracker-core/tests/convergence.rs` (property test), `crates/tracker-sync/tests/merge.rs` |
| Secrets are not logged, and logs carry no content | [Local secret handling](docs/sync-encryption.md#local-secret-handling-and-recovery); [relay issues](docs/relay-issues.md) | Secret types with redacted `Debug`; relay logging in `tracker-server/src/logging.rs` | `crates/tracker-server/tests/logging.rs`, `crates/tracker-cli/tests/logging.rs` |

Input parsing of envelopes, keyring records and phrases is fuzzed
(`fuzz/fuzz_targets/`). The whole path runs against real binaries, a real relay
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
- **No device removal and no key rotation.** A leaked phrase or stolen device
  keeps its access to what was synced. The format supports epochs; no command
  uses them.
- **No forward secrecy.** The keyring key is long-lived.
- **No freshness or completeness proof.** A relay can withhold records, show
  devices different views, or replay valid data to a device from before its
  first sync. Sequence checks detect an honest relay's data loss, not a lying
  one.
- **Metadata.** Stream grouping, counts, sizes, timing and device IDs are
  visible to the relay. There is no padding.
- **The local store is plaintext SQLite**, and secrets on macOS are in an
  owner-only file by default.
- **Signatures and TLS are classical.** Only content confidentiality rests on
  the pre-shared 256-bit secret.
- **Every device of an account can write anything.** There are no roles within
  an account.

### Sharing (designed, not built)

The [sharing design](docs/2026-12-21-sharing-design.md) and the accepted
[specification sections](docs/sync-encryption.md#sharing) add people to this
model: share codes, an owner-signed roster, invitations sealed with a hybrid
post-quantum key encapsulation (X-Wing), and authorship rules that the client
checks for every op. ADRs [0015](docs/adr/0015-share-codes-identify-people.md)
to [0017](docs/adr/0017-one-hybrid-encryption-key-per-account.md) record the
decisions. This page will cover it when it is built.

### How to review

- Start with the two specifications, then `crates/tracker-crypto` (small, no
  I/O) and `crates/tracker-proto/src/frame.rs` with its vectors.
- The client's checks are in `crates/tracker-sync/src/engine.rs`; the relay's in
  `crates/tracker-server/src/api.rs`.
- `just ci` runs every test, the dependency rules and the WebAssembly build;
  `just system-test` runs the container scenarios.
- The in-house [architecture review](docs/m2-architecture-review.md) lists what
  was found and changed before M2 was built.

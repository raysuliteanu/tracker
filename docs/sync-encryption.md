# Tracker personal sync encryption, v1

Status: **accepted by the owner 2026-12-15**, as amended after the [architecture review](m2-architecture-review.md). This
specification and the [wire protocol](sync-wire-protocol.md) instantiate
[architecture §§8–9](architecture.md#8-sync). Neither is an independent
security review or authorization to release sync. See the
[Atuin source review](atuin-sync-encryption-review.md) for implementation
lessons on enrollment, recovery, and secret storage.

[Sharing](#sharing) was **accepted by the owner 2026-12-21**. It adds to
personal sync and changes one existing rule, marked where
it appears.

## Threat model

The relay, its operator and backups, and attackers on the network must not be
able to read task content, project names, op bodies, or usable content keys.
Clients authenticate devices and records independently of the relay. Modified
records, wrong keys or epochs, cross-account/stream substitution, and replays
must not apply a new change. Delayed records that have not yet been seen are
valid, including records encrypted at a historical epoch.

The relay can withhold records, fork views, deny service, or replay valid data
to a client from before its first sync. A client with a retained cursor rejects a
reported head below that cursor and requires a contiguous page, but relay
sequence numbers do not prove freshness, completeness, or global agreement.
No transparency log or fork detection across devices is promised in M2.

An enrolled device is trusted to act for the owner. A device or OS compromise,
malicious client code, clipboard/terminal capture, and forensic protection of the
unencrypted local database are not covered. A device that has its keys, or anyone
with the recovery phrase, can read its historical data. M2 does not implement
device removal. Rotating a project key alone would not remove a device that
still has the keyring key or phrase. Removal needs a future design for excluding
that device from new key distribution; it cannot make previously disclosed data
secret again. [Removing a device](#removing-a-device) is that design. Its
Stage 1, which stops a removed device from syncing and makes every device
agree on which of its changes count, is built. Its Stage 2, which changes the
keys so that the removed device cannot read what is written later, is
specified and not built.

The relay sees the sync account and its devices, stream grouping, opaque op
identifiers, epochs, envelope sizes, sequence numbers and arrival/access times.
HTTPS termination also sees network and request metadata. Padding, traffic
analysis protection, and hiding account linkage across relays that use the same
phrase are not M2 guarantees. No email or telemetry is needed for this protocol.

## Primitives and review evidence

| Purpose | Selection and rationale | Review evidence and limits |
| --- | --- | --- |
| Authenticated encryption | XChaCha20-Poly1305 (`chacha20poly1305`, RustCrypto). The 192-bit nonce permits independently generated random nonces across offline writers without a shared counter. Portable Rust, including WASM. The [XChaCha document](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-xchacha-03) is an expired Internet-Draft, not an RFC; use its AEAD construction and vectors, not a custom variant. | [NCC Group's 2019 review](https://www.nccgroup.com/research/public-report-rustcrypto-aesgcm-and-chacha20pluspoly1305-implementation-review/) is historical evidence for the RustCrypto ChaCha20/Poly1305 implementation, not sign-off on the selected release, all XChaCha-specific code, or this integration. |
| Signatures | Ed25519 ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032), `ed25519-dalek` 3.x). Established 32-byte public keys, strict verification, and deterministic signing. | [Quarkslab's 2019 review](https://blog.quarkslab.com/security-audit-of-dalek-libraries.html) did substantial curve library work but only a limited review of `ed25519-dalek`. It predates 2.x and 3.x. Use 3.x: it avoids the API affected by [RUSTSEC-2022-0093](https://rustsec.org/advisories/RUSTSEC-2022-0093), and its `curve25519-dalek` 5.1 fixes [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620). |
| Derivation, hashing, opaque IDs | HKDF-SHA-256 ([RFC 5869](https://www.rfc-editor.org/rfc/rfc5869), `hkdf`), HMAC-SHA-256 ([RFC 2104](https://www.rfc-editor.org/rfc/rfc2104), `hmac`), SHA-256 (`sha2`). Extract from random phrase entropy, keep uses separate with explicit labels, and use a stable keyed identifier rather than exposing UUIDv7 timestamps. | No applicable public implementation audit for these selected crates was established in this review. Check the locked dependency graph and use standard and Tracker-specific known-answer vectors. |
| Phrase encoding | [BIP-39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki) English 24-word entropy encoding (`bip39`). A published wordlist, checksum, and [vectors](https://github.com/trezor/python-mnemonic/blob/master/vectors.json) avoid designing a new codec. | No applicable public audit of the crate was established. Encoding and checksum only: do not use its wallet seed derivation. |
| Randomness and secret handling | `getrandom` at platform boundaries delegates to the [OS CSPRNG](https://docs.rs/getrandom/latest/getrandom/) (or browser Web Crypto when a browser client exists). `zeroize` provides [explicit memory wiping](https://docs.rs/zeroize/latest/zeroize/) for owned secret buffers. | No applicable independent audit of these integrations was established. Zeroizing a buffer is not a guarantee about all copies, swap, or crash dumps. |

`tracker-crypto` has no I/O or workspace dependencies. Callers supply a
fallible secure random-byte provider; fail closed on entropy errors. Production
never uses the deterministic source used by tests. Verify the exact locked
releases, features, platforms and audit coverage before release; this table
does not satisfy the independent review gate in [PRD §14](prd.md#14-open-items).

Personal enrollment transfers a pre-shared 256-bit symmetric secret by the
phrase, not an in-band public-key exchange. This avoids classical public-key
key establishment for content confidentiality. It does **not** make Ed25519,
relay authentication, or deployment TLS post-quantum secure. Hybrid KEM for
sharing or enrollment without a phrase is outside M2 and not selected here.

## Recovery and key hierarchy

Generate 32 uniform random bytes `E`. The v1 recovery phrase is `tracker-v1`
followed by the 24 English BIP-39 words for `E` (256 entropy bits and an
8-bit SHA-256 checksum). Display with single ASCII spaces. Accept leading,
trailing, and repeated ASCII whitespace; require the exact lowercase prefix
and lowercase words. Reject an unsupported prefix, wrong word count, unknown
word (report its position only), or wrong checksum. Do not accept arbitrary
user-chosen phrases or BIP-39 passphrases. Use the **decoded entropy**, not
BIP-39 PBKDF2 output.

Notation: quoted strings are literal ASCII with no NUL terminator, `||` is
concatenation, lengths are byte counts, and integers in binary frames are
unsigned big endian. No signature is computed over JSON text.

```
root             = HKDF-Extract(salt = "tracker/v1/account-root", IKM = E)
account_seed     = HKDF-Expand(root, "tracker/v1/account-signing", 32)
keyring_key      = HKDF-Expand(root, "tracker/v1/keyring-aead", 32)
op_id_key        = HKDF-Expand(root, "tracker/v1/op-id-hmac", 32)
project_op_id_key(stream)
                 = HKDF-Expand(op_id_key, "tracker/v1/project-op-id" || stream[32], 32)
account_public   = Ed25519-PublicKey(account_seed)
sync_account_id  = SHA256(account_public)
keyring_stream   = SHA256("tracker/v1/keyring-stream" || sync_account_id)
```

Op-ID keys are per project stream. A future member can then be given the key for
one project without learning a secret that covers the owner's other projects.
`op_id_key` itself never leaves the owner's devices.

The account seed and device seed are RFC 8032 32-byte private seeds. Generate a
separate random device seed per enrollment. Use the store's 16-byte `DeviceId`
as the signing device ID; a different key must not silently replace an enrolled
key for that ID. An imported, copied or restored store without its enrolled key
needs a fresh signing device ID; all historical ops remain intact.

An account-signed certificate binds a device key to the account. Use strict
verification for every signature (reject weak keys and invalid/noncanonical
encodings), an account key pinned by phrase-based enrollment, and this exact
frame:

```
Ed25519(account_seed, "tracker/v1/device-cert" || sync_account_id[32]
                      || device_id[16] || device_public[32])
```

Clients must not use a relay-supplied device key without verifying its
certificate for the expected account and device ID. The separate device-signed
[challenge frame](sync-wire-protocol.md#enrollment-and-sessions) proves
possession of the certified key; a certificate alone does not authorize a
session. The sync account ID is not the existing core `AccountId` or `ActorId`.
See [ADR 0004](adr/0004-sync-identities.md).

## Envelope and record types

Every v1 envelope has `v = 1`, `stream[32]`, `op_id[32]`, `key_epoch` (`u32`),
`device[16]`, `ciphertext`, and `sig[64]`. `device` is the **upload signer**,
not necessarily the historical creator of the CBOR op. `sync_account_id` in the
header is the account that **owns the stream**. In a project that is not shared it is
also the signer's account; for a shared project see [Authorship](#authorship). A certified device can
upload history from an imported log. Never rewrite the op's creator, actor,
clock, or identifiers to match the envelope.

```
header     = sync_account_id[32] || stream[32] || op_id[32]
             || key_epoch_be[4] || device[16]
aad        = "tracker/v1/envelope-aad" || header
ciphertext = nonce[24] || XChaCha20Poly1305.Seal(key, nonce, plaintext, aad)
sig        = Ed25519(device_seed, "tracker/v1/envelope-sig" || header || ciphertext)
```

`Seal` emits ciphertext followed by the 16-byte tag. Sample a fresh 24-byte
nonce for every encryption, including wrapping. Never derive a nonce from an
op ID, epoch, time or sequence. Uploading the exact persisted ciphertext again
is allowed; it is not another encryption. Domain labels include the version.
Do not try another version or key after a validation failure.

- **Project envelope:** `stream` is the random project stream from the keyring.
  Start epochs at 1. The key is the random 32-byte project key for that exact
  `(project, epoch)`. The plaintext is the existing CBOR `Op` representation,
  with exactly one top-level value and no trailing data. Unsupported op kinds
  or kind versions still replicate and are skipped by the existing fold.
  The wire `op_id` is
  `HMAC-SHA256(project_op_id_key(stream), raw_op_id[16])` (full output). It is stable across epochs and devices, but does not reveal
  the UUIDv7 timestamp. After decrypting, verify that the op belongs to the
  project mapped by `stream` and recompute the opaque ID before accepting it.
- **Keyring envelope:** use the account's `keyring_stream`, epoch 0, the
  `keyring_key`, and a random 32-byte record ID as `op_id`. The plaintext is
  `record_type[1] || body`. No names or raw project IDs are exposed to the
  relay. The v1 types are:

  | Type | Body | Meaning |
  | --- | --- | --- |
  | `01` | `project_id[16] \|\| project_stream[32] \|\| project_epoch_be[4] \|\| content_key[32]` | Wrapped project key. Do not separately upload a plaintext key or encrypt a content key using a project key. |
  | `02` | `person_id[16] \|\| inbox_project_id[16]` | The account's person and Inbox ([below](#account-identity-and-inbox)). |

  A known type with the wrong body length is an error. Keep an authentic record
  of an unknown type, skip it, advance the cursor, and report that an upgrade
  may be needed. Never change the meaning of an existing type.

Verify bounded lengths, account membership certificate, and envelope signature
before decrypting; check type, epoch and plaintext bindings before mutating
local state. Missing keys require a keyring refresh, never a trial with another
epoch. If the key is still missing, stall that stream only and report it.
Duplicate project ops are no-ops only when their decoded immutable op matches
the existing op.

[Removing a device](#removing-a-device) changes this section. Its Stage 1,
which is built, changes two things: for an account with a device list, a
certificate alone no longer makes a device a signer
([Which devices sign](#which-devices-sign)), and the keyring gains type `09`,
[device names](#device-names). Its Stage 2, specified and not built, changes
two more: the keyring envelope's epoch becomes the
[keyring generation](#keyring-generations), and the keyring gains types `0A`
to `0D`.

### Byte frames

The header, AAD, certificate, authentication-proof and envelope-signature
frames contain no secrets. Their encoders live in `tracker-proto`, so the client
and relay share one implementation and one set of known-answer vectors.
The vectors are in
[`frames.json`](../crates/tracker-proto/vectors/frames.json).
`tracker-crypto` signs, verifies and seals the bytes it is given. The relay
verifies signatures with `ed25519-dalek` directly and contains no AEAD,
key-derivation or phrase code.

### Records that cannot be applied

One bad record must not stop sync for every device and every future recovery.
Classify each received project record:

| Class | Examples | Action |
| --- | --- | --- |
| Not authentic | Invalid certificate or signature, wrong stream or account, sequence gap | Stop the stream, keep the cursor, report a relay fault |
| Authentic, not applicable | AEAD failure under the confirmed key for that epoch, trailing or undecodable CBOR, invalid body for a supported kind and version, op ID or project mismatch | Store the envelope as rejected, advance the cursor, report it in `sync status` |
| Authentic, newer | Unknown op kind or kind version | Store the op, skip it in the fold, report that an upgrade may be needed |

The envelope's `device` is the upload signer and need not be the device in the
op's clock: a certified device may upload imported history, and `sync repair`
uploads ops that other devices of the account created. An earlier version of
this table rejected that case; the client never did. What binds an op
to a person in a shared project is the [actor rule](#authorship).

Rejection depends only on the record's content and confirmed keys, so every
device rejects the same records. Keep rejected envelopes so that a later client
version can evaluate them again. An op body may gain a new field or enum value
only with a new `kind_ver`; otherwise older clients would reject valid ops.

A received op that differs from a local op with the same ID is also rejected and
reported, and the local op is no longer retried. That device's view then differs
from the others until it is rebuilt from the relay. Report this as a conflict
that needs attention, not as an ordinary warning.

This tolerance does not apply to the keyring. An invalid known record or a
conflicting mapping stops sync, because continuing could encrypt under the
wrong key.

## Derivation vector

For tests only: 32 zero bytes encode as `tracker-v1`, 23 copies of `abandon`,
then `art`. All values below are hex. The project op vector uses a stream of
32 `01` bytes and a raw op ID of 16 `02` bytes; `project_op_id_key` is for that
stream.

```text
root            ffa9de990aebede359dc1ef421e13fb9007dd41477f07c7806aefba3bc2b1286
account_seed    02cbe04f0349c8341c2871c04ab23d602bdc1bd3c3b6145259988b20fd71d09a
keyring_key     e8b4e770544607e756b34510092d89212b9f47d609a5c90beed894a806ab46cd
op_id_key       0b3da5932b0fdd731ffba3258d1307aaae1d995b628b0870b2840bde1ffab166
account_public  6303dfdf8e073f7c5bd72cf5b948944ce4767df6db3f16059ffcaa0252ae79ca
sync_account_id 91340b506d6a03ea23a727799734d5bafeb067af404bef036d5711aa36cee027
keyring_stream  b63eacafd3e8ab16fa4f1ac4e9a761a5114ac72a2974c0989d764665df26da02
project_op_id_key f94c145cd43eb7d2a2a94d7bb74ca9c0315f935904fd52ad2b706882fa44cf68
op_id           99a0fb9308cac001f6cde23d9c106cb80b0abf472d17fbdaf0c5d162c2cdddf3
```

## Project keys and epochs

Pull and verify the keyring before creating any mapping. An unmapped local
project gets a fresh random 32-byte stream ID and content key, and an epoch 1
record. The [keyring append condition](sync-wire-protocol.md#streams-and-sequences)
compares the verified keyring cursor with the relay head. Persist the proposed
wrapped record before send. If a concurrent append wins, refresh the keyring;
use the installed mapping if it now exists, or retry after rechecking the
latest head. Never publish project ops with an unconfirmed mapping.

Keyring readers accept one immutable key per `(project, epoch)` and one stream
per project, with no stream shared by two projects and no project using the
keyring stream. Verify a strictly consecutive epoch on a new record; conflicting
keys, stream changes, and gaps are errors. A byte-identical logical record is
harmless. The format supports rotation by appending a fresh random content key
under the same stream and epoch + 1, never by overwriting a key; overflow is an
error. New writes use the latest confirmed epoch. Retain all historical keys
and accept historical ops under their recorded epoch. Personal sync has no
user-facing rotation command. Removing a member from a shared project appends
the next epoch's key this way ([Removing](#removing)).

## Account identity and Inbox

Each account has one person ID and one Inbox, recorded in a single type `02`
record. See [ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md),
which carries [ADR 0005](adr/0005-account-identity-and-inbox.md) forward.

- The first device appends the record using its existing local account ID and its
  default Inbox. It must be confirmed in the keyring before any project upload.
- A joining device pulls the keyring before it creates or uploads anything. If
  the record exists, it adopts both IDs. If the keyring has no such record yet,
  it appends its own with the normal keyring append condition.
- A second type `02` record with the same values is harmless. One with different
  values is a keyring error.

After adoption, new ops use the person ID as `ActorId`, and new projects use it
as owner. A joining device also replaces its former local ID with the person
ID as the actor of every op it already holds, in the transaction that adopts
the ID and before its first push; none of those ops has left the device.
Nothing else in an op changes, and an op that has been pushed is never
rewritten ([ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md)).
The joining device emits ordinary `project.set` ops to set the owner of its
existing projects. So every actor in what an account's devices wrote is the
account's person; a log import can still bring others.

Joining then resolves each other local project named Inbox. One that has never
held a task is archived. Otherwise it is renamed `Inbox (xxxx)`, where `xxxx`
is the start of its project ID, gets a new free project key, and stays an
ordinary project. Both are normal
`project.set` ops, and joining moves no tasks. The command names the renamed
project and shows how to empty it with `tracker move`
([ADR 0006](adr/0006-move-tasks-by-copy.md)). The Inbox is found by ID from then
on, never by name.

## Local secret handling and recovery

Supply the phrase through protected input, not argv, environment, logs, or
config. In a terminal, joining asks for it with a hidden prompt. With
`--phrase-stdin` it reads one line from standard input, so a script or a password
manager can supply it. Without a terminal and without that option, fail with a
usage error and do not wait for input. Display a generated phrase only at creation, with the loss warning,
before attempting remote registration. Never store phrase text, entropy or the
root. Store only required derived secrets (device seed, keyring key and op-ID
key); sign the device certificate while the account seed is in memory, then
zeroize it. Persist recovery-safe enrollment intent, certificate and keys
before sending requests. An interrupted enrollment must reuse that intent for a
committed or possibly committed registration, not create another account. A
local draft for which phrase display did not finish must not register remotely.
Use secret types with redacted debug output and no general-purpose serialization;
expose raw bytes only at the crypto and credential-storage boundaries.

Reach key storage through one small interface, so other secret managers can be
added without changing enrollment or sync. A backend must work without a person
present, because the daemon reads keys unattended. This is why an interactive
password manager suits the recovery phrase better than device keys. V1 has the
operating system's store and the file below. Record the backend at enrollment and
keep using it; let the user choose the file explicitly.

Use Linux Secret Service by default. On macOS the default is the secret file, because the
Keychain prompts each rebuilt binary before it can read an item that an earlier build saved
([ADR 0008](adr/0008-macos-secret-file-default.md)); the Keychain remains a choice there. On
headless systems without the credential service, use a secret file in an owner-only directory (`0700`),
owner-only regular files (`0600`), atomic writes, and checks against symlinks or
wrong ownership. Concurrent enrollment attempts for the same store must not
clobber credentials or diverge on enrollment intent. Serialize initialization
or resume the intent that was persisted first. A locked or failing credential
store is an error, not a reason to silently downgrade. Persist only wrapped
project keys outside the credential store. Do not include secrets, decrypted ops, raw responses or
credential-store payloads in diagnostics. Disable stops network use and retains
local data and pending work; re-enabling the same account resumes it.

If the phrase leaks, v1 cannot revoke access. The answer is to start over:

1. Sync every device you still trust, then run `tracker sync disable` on each.
2. On one of them, export the log, import it into a new store, and enroll that
   store as a new account with a new phrase.
3. On each other device, start a new store and join with the new phrase.
4. Delete the old account if you run the relay yourself.

History is kept. Whoever holds the old phrase or device can still read everything
that was synced to the old account.

A lost or stolen device is removed instead, from another device of the account
with the phrase ([the removal command](#the-removal-command)). The relay then
refuses it, and every device of the account agrees on which of its changes
count. Stage 1, which is what is built, does not change the keys: the device
keeps those it had, and whoever holds it can still read changes written after
the removal if they obtain them from the relay or from a copy of its data.
Starting over also protects those changes; Stage 2, specified and not built,
does so by changing the keys. For a leaked phrase, starting over stays the
only answer.

[Removing a device](#removing-a-device) also changes enrollment and the
stored secrets. With Stage 1,
which is built, enrollment appends the device's entry to the account's device
list ([Enrollment with a device list](#enrollment-with-a-device-list)). With
Stage 2, specified and not built, the stored secrets gain `device_kem_seed`
([Device encryption key](#device-encryption-key)).

A fresh device with the phrase and relay address can re-enroll and decrypt the
uploaded keyring and history. Before enabling project uploads, check the returned
account and keyring identities against the phrase-derived values and verify the
keyring through the reported head. A confirmed empty keyring is valid for an
account with no keyring records, but is not evidence of recoverable history.
Distinguish that case from an unreachable relay or an identity or keyring
validation failure; never silently replace credentials or reset a cursor to
recover from those errors.

The Inbox must not be created on a fresh store before a join completes.

Tests must cover joining with no Inbox, an empty Inbox and a used Inbox;
two devices racing to write the type `02` record; unknown keyring types;
each class of record that cannot be applied; concurrent first enrollment, restarting after a committed
registration whose response was lost, and recovery with an empty keyring,
network failure, a mismatched identity, or an invalid keyring record. Unsynced
local changes cannot be restored from the relay. Losing both the phrase and all
usable device credentials means there is no server-side way to decrypt recovery
data.

## Sharing

Status: **accepted by the owner 2026-12-21**. It
specifies Phase 1 of the [sharing design](2026-12-21-sharing-design.md) under
ADRs [0015](adr/0015-share-codes-identify-people.md),
[0016](adr/0016-owner-signed-roster-and-envelope-authorship.md) and
[0017](adr/0017-one-hybrid-encryption-key-per-account.md). The
[wire protocol](sync-wire-protocol.md#sharing) has the objects and routes.
Everything above stays in force for a project that is not shared. Notation is
as above. Known-answer vectors for every frame in this section are added to
[`frames.json`](../crates/tracker-proto/vectors/frames.json) with the code.
Those for the key encapsulation are with the tests of `tracker-crypto`.

### Threat model additions

An **owner** shares a project with **members**. Members are trusted with that
project's content and with nothing else of the owner's.

| Threat | Result |
| --- | --- |
| The relay substitutes a key during an invitation | Detected: the key bundle must chain to the share code |
| The relay removes a key from a key bundle, or serves an older bundle, to make a sender use a weaker algorithm | Detected: a bundle is signed as a whole, and a client that has verified one accepts only a bundle that extends it. A client that sees an account for the first time cannot tell an older bundle from the latest |
| The relay adds an account to a roster, alters or reorders entries | Detected: owner signatures, indexes and the hash chain |
| The relay shows different members different rosters built from the owner's own conflicting proposals | Not detected by members. In this version it gains the relay no more than withholding; removal must close it |
| The relay withholds roster entries or invitations | Possible, as for any record: delay or denial, not disclosure |
| A member writes an op in another person's name | Rejected by every honest client |
| The owner uploads an op that names a member as actor | Applied, and shown as uploaded by the owner: every client stores who signed each op |
| A member changes project settings or membership | Rejected by every honest client; the relay also refuses roster writes |
| A member reads another project of the owner | Not possible: a member holds one project's content keys and op-ID key |
| A member sets a clock ahead within the 24 h limit, or writes any task field | Accepted limit: roles are enforced by honest clients, and the relay cannot read ops |
| A member's device or keyring key is compromised | That person's shared projects are readable, including recorded invitations. The owner can [remove](#removing-a-member) the person; what was readable before stays readable |
| A stranger, or the relay itself, sends an invitation that claims to be from someone else | Refused unless the invitee names the sender's share code or explicitly accepts an unverified sender. It discloses nothing the real owner holds; whatever the invitee then writes into the false project is disclosed to its sender |
| After the relay loses data, a member uploads a different op under the ID of a lost op of another person | Accepted limit: the relay keeps the first, and repair reports that a held op was displaced |
| A member fills the owner's storage | Bounded by a per-project limit below the account quota |
| An attacker records relay data for a later quantum computer | Invitations use a hybrid key encapsulation. Signatures and TLS stay classical, as above |

The relay additionally sees, for a shared project, the account IDs, account
public keys and person IDs of its members, when each was added, and each
account's public encryption key. Person IDs are random and appear nowhere else
in clear. The relay sees no display name, project name or content.

There is no forward secrecy: the account encryption key is long-lived, so
whoever later obtains a person's keyring key can open that person's recorded
invitations. The keyring key already has this property for the keyring.

### Key encapsulation

| Purpose | Selection and rationale | Review evidence and limits |
| --- | --- | --- |
| Key establishment between people | X-Wing: X25519 with ML-KEM-768 ([FIPS 203](https://csrc.nist.gov/pubs/fips/203/final)), combined as [revision 06 of draft-connolly-cfrg-xwing-kem](https://datatracker.ietf.org/doc/html/draft-connolly-cfrg-xwing-kem-06) specifies (`x-wing` 0.1.1, RustCrypto, on `ml-kem` and `x25519-dalek`; pinned). A published combiner with a security proof and vectors, so nothing is composed here. Portable Rust, including WASM. | **No independent audit** of `x-wing` or `ml-kem`, by their own READMEs. The construction is an Internet-Draft on the independent stream, not an RFC; the crate implements revision 06, whose vectors equal revision 11's. Test with the draft's vectors and NIST's ML-KEM-768 vectors. The independent review must cover this row. |

`alg` is one byte naming the algorithm. `01` is X-Wing exactly as revision 06
of the draft specifies, whatever a later revision or an RFC says: a version
whose output differs in any case gets a new value. Algorithms exist side by
side. An account may hold one key for each, and values are assigned in order of
preference, a higher value being preferred. This version defines and writes
only `01`. Never use an algorithm that is not supported, and never fall back to
anything that is not in this list.

Sizes for `01`: public key 1216 bytes, ciphertext 1120, shared secret 32, seed
32. Use the default decapsulation key, which accepts a low-order X25519 share as
the draft permits; the ML-KEM half still protects the secret. Before
encapsulating, require the public key to be exactly 1216 bytes and its ML-KEM
part to pass the encapsulation-key check of FIPS 203 §7.2 (the modulus check);
test this with a negative vector and do not assume the library does it. Draw the 32-byte seed and the 64 bytes of
encapsulation randomness from the caller's secure source, and wipe seeds,
shared secrets and derived keys after use.

### Account encryption key and key bundle

The first sharing command on any device of an account generates a random
`kem_seed[32]` and appends it to the keyring as type `03` (below), with the
normal append condition. `kem_public` is the X-Wing public key of that seed.
A second type `03` record with the same bytes is harmless; one with the same
`alg` that differs is a keyring error. A device that loses the append race
therefore discards its own seed and adopts the installed one, as for the type
`02` record.

The device then publishes the account's **key bundle**: the account's
encryption public keys, one for each algorithm, signed as a whole.

```
bundle     = "tracker/v1/key-bundle" || sync_account_id[32] || person_id[16]
             || key_count[1]
             || key_count * (alg[1] || kem_public_len_be[2] || kem_public)
             || device_id[16]
bundle_sig = Ed25519(device_seed, bundle)
```

`person_id` is the account's person ID from the type `02` record. `key_count`
is 1 to 8, and the keys are in ascending order of `alg`, with each `alg` at
most once. A bundle holds a key for every type `03` record of the account. This
version publishes exactly one key, of `alg` `01`.

To accept a bundle for an expected account ID, verify in this order, and stop
at the first failure:

1. `SHA256(account_key) == sync_account_id`, where `account_key` comes with the
   bundle.
2. The device certificate verifies under `account_key` for that account and
   `device_id`.
3. `bundle_sig` verifies under the certified device key.
4. The key list has the form above, with no other bytes. A key of a supported
   `alg` has its length and is accepted. A key of an unknown `alg` is at most
   4096 bytes; it is stored and never used.
5. At least one key has a supported `alg`.

A sender seals to the key with the highest `alg` it supports.

A bundle only grows. One bundle **extends** another when their account,
account key and `person_id` are equal and every key of the other is in it, with the same `alg`
and the same bytes. Two bundles with the same keys are **the same bundle**; the
device and signature may differ, because any device of the account may publish.
No key is changed or removed in this version.
[The key bundle after a key change](#the-key-bundle-after-a-key-change),
Stage 2 of device removal, specified and not built, lets an account replace its key: one seed per `alg` then
holds for each keyring generation, and a bundle of a higher generation
replaces the stored one.

The relay answers a publication with the bundle it then holds. Accept it if it
is the same as, or extends, the one sent. On a conflict, fetch the stored
bundle and verify it; if it does not extend the one sent, report the conflict
and stop sharing commands, since two devices of the account then disagree about
a key. A client that has verified a bundle for an account stores it, and treats
a later bundle that does not extend the stored one as a relay fault. This, with
the signature over the whole list, is what prevents a downgrade: the relay
cannot remove a key from a bundle, and cannot return a client to a shorter
bundle it has already moved past.

The **share code** is the text `tracker-share-1-` followed by the lowercase,
unpadded [RFC 4648 base32](https://www.rfc-editor.org/rfc/rfc4648#section-6) of
`sync_account_id[32] || check[2]`, in groups of five characters joined by `-`,
where `check` is the first two bytes of
`SHA256("tracker/v1/share-code" || sync_account_id)`. The prefix is matched
exactly, in lower case; a front end trims surrounding whitespace first. After
the prefix, accept upper case, and `-` or ASCII whitespace anywhere. Reject, in
this order, an unknown prefix, a non-alphabet character, a wrong length,
nonzero pad bits or a wrong check.
The code is public. The check catches typing errors only.

### Roster

A shared project has a roster on the relay, addressed by the owning account and
the project stream. Its entries are public signed frames with indexes from 1:

```
entry = "tracker/v1/roster-entry" || owner_account[32] || project_stream[32]
        || index_be[8] || prev[32] || device[16] || record_len_be[2] || record
sig   = Ed25519(device_seed, entry)
prev  = SHA256(previous entry || previous sig), or 32 zero bytes at index 1
```

`record` is `type[1] || body`, at most 256 bytes:

| Type | Body | Meaning and conditions |
| --- | --- | --- |
| `01` | `account_key[32] \|\| person_id[16] \|\| epoch_be[4]` | The owner. Exactly at index 1 and nowhere else. `SHA256(account_key) == owner_account`. `epoch` is the project's latest key epoch, at least 1. |
| `02` | `account_id[32] \|\| account_key[32] \|\| person_id[16] \|\| epoch_be[4]` | Add a member from this key epoch. `SHA256(account_key) == account_id`. The account is not a current member, and is not the owner. A person ID belongs to one account for the life of the roster: the person ID is not that of any other account the roster has listed, the owner and removed accounts included. An account that was removed may be added again, with the same account key and person ID as before. `epoch` equals the roster epoch. |
| `03` | `account_id[32] \|\| new_epoch_be[4]` | Remove a member ([Roster records](#roster-records)). |
| `04` | `epoch_be[4] \|\| count_be[8] \|\| manifest_hash[32]` | The cut of a closed epoch ([Roster records](#roster-records)). |

Every record's epoch, a removal's `new_epoch` included, is at least 1.

Device removal adds two types. `05`, the
[device cut](#device-cuts-in-shared-projects), belongs to its Stage 1 and is
built. `06`, which
[raises the epoch](#raising-the-epoch-of-a-shared-project) and closes the one
below it as a `03` does, belongs to Stage 2 and is specified and not built.

The **roster epoch** is the highest epoch named by a verified `01`, `02` or
`03`. The roster is the public authority for it: a shared project uses a key
epoch only after a roster entry names it. Since a `02` names the roster epoch,
only a `03` raises it after entry 1.

Before the first entry, an owner's device appends keyring type `07` for the
project and waits for it to be confirmed, so the owner's other devices know to
read the roster. A device that holds `07` and has verified no entry treats the
project as not yet shared and may create entry 1. A roster that a device has
verified entries of and that the relay reports missing is a relay fault. The
roster's project stream is never a keyring stream.

The owner's device refuses to add a key bundle whose person ID is the actor of any op
in the project's log or outbox, after syncing the stream. The owner's history
can hold actors from imports, and from devices that joined the account with a
version that did not yet restamp their ops, and a member must not be able to claim that history by presenting its ID.

A client accepts an entry only if all of these hold: the frame fields match the
roster being read; the index is the next one; `prev` matches; `device` is a
device certified by the owner's account key (the pinned key on the owner's
devices; the key of record `01`, which a member checks against the invitation's
sender, elsewhere); the signature verifies; and the record meets its conditions.
A failure stops the project's stream and is reported as a relay fault. An
**unknown record type also stops it**, with a report that an upgrade is needed:
it is never skipped, because a record of a later version can change who may
read and write, as `03` does for a device from before removal.

A client stores the verified entries with their signatures, and the device
record and certificate of each entry's signer. It rejects a head below the one
it has verified, as for streams. An unconfirmed local proposal is not a verified
entry. The owner appends with the
[compare-and-append condition](sync-wire-protocol.md#roster), persists the
proposed entry before sending, and on a lost race refreshes and proposes again.

An account's **membership** of a project is a list of ranges of key epochs:
each `02` opens one at its epoch, and a `03` closes it. The owner's single
range starts at epoch 1 and never closes. [Roster records](#roster-records)
defines these exactly.

### Invitation

The owner's device verifies the invitee's key bundle, takes from it the key
with the highest `alg` it supports, appends the roster entry, emits
`member.invite`, and then seals the invitation:

```
(kem_ct, ss) = XWing.Encaps(kem_public)
header     = sender_account[32] || recipient_account[32] || project_stream[32]
             || invite_id[32] || alg[1] || device[16]
prk        = HKDF-Extract(salt = "tracker/v1/invite", IKM = ss)
invite_key = HKDF-Expand(prk, "tracker/v1/invite-aead" || header, 32)
aad        = "tracker/v1/invite-aad" || header || kem_ct
ciphertext = nonce[24] || XChaCha20Poly1305.Seal(invite_key, nonce, plaintext, aad)
sig        = Ed25519(device_seed, "tracker/v1/invite-sig" || header
                     || kem_ct_len_be[2] || kem_ct || ciphertext)
```

`invite_id` is 32 random bytes. The plaintext is:

```
01 || project_id[16] || project_op_id_key[32]
   || epoch_count_be[2] || epoch_count * (epoch_be[4] || content_key[32])
   || project_name_len_be[2] || project_name || owner_name_len_be[2] || owner_name
```

with every epoch from 1 to the roster epoch, in order, and no trailing bytes.
Names are valid UTF-8 of at most 200 and 50 Unicode scalar values with no
control characters. `01` is the plaintext version. A front end escapes these
names when it prints them, since a stranger chose them.

The intent is recorded after the invitee's key bundle is verified and the
refusals above pass, since it names the person ID; a refused invitation writes
nothing. Persist each step before sending it: the intent to invite, the roster entry,
the `member.invite` op, and the sealed invitation. An interrupted invitation is
finished by the next sync. Posting a sealed invitation again is not a new
encryption. Inviting a person who is a current member seals a new invitation
with a new `invite_id` and adds no roster entry. Inviting an account that was
removed appends a new `02` for the same account and person ID. While a closed
epoch has no cut, inviting is refused before anything is written: the roster
takes no entry but the cut, and the next sync of an owner's device finishes
the removal.

The invitee's device accepts an invitation only if, in this order:

1. Lengths are valid, `alg` is one this account holds a type `03` seed for,
   `recipient_account` is its own account, and
   `sender_account` is not.
2. If the person named the sender's share code, `sender_account` equals it.
   Without one, the device refuses unless the person explicitly accepts an
   unverified sender, or the sender already owns a project this account has
   joined. The full sender code is always shown.
3. The roster for `(sender_account, project_stream)` verifies, and lists its own
   account with its own account key and person ID.
4. The sender's device is certified by the owner key of that roster, and `sig`
   verifies.
5. Decapsulation and opening succeed and the plaintext is well formed: at least
   one epoch, epochs exactly 1 to some epoch that is not above the roster
   epoch, with no gap or repeat, and valid names. The later epochs arrive as
   [key updates](#key-updates).
6. `project_stream` is not its own keyring stream, and neither `project_id` nor
   `project_stream` is in its store or keyring as its own project or as a
   different shared one.

A failure of any step is reported, leaves the invitation in the mailbox, and
writes nothing to the keyring.

It then appends one keyring record of type `04`, which holds the mapping and
every epoch key, and deletes the invitation from the mailbox once the record is
confirmed. Step 6 is evaluated against the verified keyring at the head used as
`if_head`, and again after every `head_changed`. If the keyring already holds a
`04` for the project that is byte-identical to the one this invitation yields,
the device writes nothing and deletes the invitation. If it holds a `04` for
the project or stream that differs, it refuses, except for a person invited
again after a removal ([Key updates](#key-updates)). So two devices of a person that
accept at once cannot write conflicting records, and a second invitation for the
same project with other keys cannot cause a keyring error.

### Keyring record types for sharing

| Type | Body | Meaning |
| --- | --- | --- |
| `03` | `alg[1] \|\| kem_seed` | The seed of the account's encryption key for `alg`; 32 bytes for `01`. One per `alg`. A record with an unknown `alg` is kept, skipped and reported, and is not an error. |
| `04` | `project_id[16] \|\| project_stream[32] \|\| owner_account[32] \|\| owner_account_key[32] \|\| project_op_id_key[32] \|\| epoch_count_be[2] \|\| epoch_count * (epoch_be[4] \|\| content_key[32])` | A project shared with this account, with every content key known at acceptance: epochs 1 to `epoch_count`, in order, at least one. One per project; the project and stream must not appear in any other `01` or `04` record, and the stream is not a keyring stream. |
| `05` | `project_id[16] \|\| project_epoch_be[4] \|\| content_key[32]` | A later content key of a shared project. The next epoch after those its `04` and earlier `05` records hold; one immutable key per epoch. Written when a [key update](#key-updates) is applied, or when a person invited again after a removal accepts. |
| `06` | `project_id[16] \|\| state[1]` | `01` left, `02` rejoined. The latest in keyring order decides; with none, the project is joined. A record with another `state` is kept, skipped and reported, like an unknown type. |
| `07` | `project_id[16]` | This account's own project has a roster. Needs its `01`. Repeats are harmless. |
| `08` | `project_id[16] \|\| new_epoch_be[4] \|\| account_id[32]` | A removal the owner has begun in this account's own project: the content key of `new_epoch` is withheld from `account_id` ([Removing](#removing)). The first record in keyring order for a project and epoch decides; later ones for the same project and epoch are ignored. Not written by a version without removal. |

The rules for known and unknown types above apply. A `05` or `06` without its
`04`, a `07` without its `01`, a gap or repeat in epochs, and a second `04` that
differs are keyring errors, like a gap in type `01`. A 0.2 client keeps and
skips types `03` to `08` as unknown, so it never tries to sync a stream it
cannot address. A client with sharing and without removal keeps and skips
`08` the same way; neither reports these records. A device applies a shared project only when it
holds a key for every epoch up to the roster epoch, and syncs it only while its
state is joined.

### Authorship

A project is **shared** on a device when its keyring has a `04` or `07` record
for it. For a shared project, `sync_account_id` in the envelope header is the
owning account, the op-ID key is the project's (from `04`, or derived by the
owner), and the check of the signer in
[Envelope and record types](#envelope-and-record-types) is replaced by these
rules, applied in order before the fold:

1. **Signer.** Collect every roster account that has a certified device with
   the envelope's `device` ID whose key verifies the envelope signature. Ask
   for that device ID under each roster account, verify each certificate under
   the account key in the roster, and cache results by account and device ID,
   never by device ID alone. If no account qualifies, refresh the roster once,
   ask again for the devices that were missing, and try again. If exactly one
   qualifies, it is the signer. If several do, which needs a member to have
   certified another person's device key as their own, the signer is decided
   after decrypting: the member among them whose person ID is the op's actor;
   failing that, the owner if it is among them; failing that, the envelope is
   authentic and not applicable.
2. **Epoch.** `key_epoch` lies within one of the signer's membership ranges
   and is not above the roster epoch, after one roster refresh. An epoch that
   a removal closed also needs its cut to list the envelope
   ([What devices accept](#what-devices-accept)).
3. **Actor.** After decrypting: if the signer is a member, the op's actor is
   that member's person ID. If the signer is the owner, any actor is allowed:
   the owner's history holds actors that no roster lists, and the owner vouches
   for what it uploads ([ADR 0004](adr/0004-sync-identities.md)).
4. **Kind.** A member may write `task.create`, `task.set`, `task.label`,
   `dep.add` and `dep.remove`, and a `member.set` whose person is the signer's.
   The owner may also write `project.create`, `project.set`, `member.invite`
   and `member.remove`, and its `member.set` must likewise be for its own
   person.

| Failure | Class |
| --- | --- |
| Rule 1 with no qualifying account after the refresh; an invalid device certificate | Not authentic: stop the stream, keep the cursor, report a relay fault |
| Rule 1 with several accounts and none selected; rule 2, 3 or 4 | Authentic, not applicable: store the envelope as rejected, advance the cursor, report it |

A device stores the signer's account with every op of a shared project. The
activity log attributes an op to its actor and, when the signer's person is not
the actor, also names the signer: "Dana, uploaded by Ray". So an owner cannot
pass an op off as a member's without every member seeing who signed it.

Every verdict depends only on the envelope, the confirmed keys and the roster.
Rules 1, 2 and 4 can only move from "wait" to a final verdict as a roster grows,
with one exception after a removal ([What devices accept](#what-devices-accept)),
and rule 3 does not depend on roster growth, so every device reaches the same
verdict. A member who certifies another person's device key changes no verdict
on an op whose actor is the key holder's own person: the tie-break selects by
the op's actor on every device, whether or not it has seen the extra
certificate. One case can differ between devices. If the key holder writes an
op with another roster person's actor, a device that has seen that person's
certificate of the key selects that person and applies the op, and a device the
relay withheld the certificate from rejects it by rule 3. This needs the two
people to act together and the relay to withhold a certificate, and what it
yields is an op that one of them could have written alone; it is a known limit
of this version.

[Device cuts in shared projects](#device-cuts-in-shared-projects), part of
Stage 1 of device removal and built, rewrites rule 1 and removes this limit:
the tie-break by actor is withdrawn, and a device key on the lists of two
accounts signs for neither. Rule 1 as written above, and this limit, hold for
clients from before device removal.

For an op of an unknown kind or version, rules 1 to 3 apply at once, and rule 4
when a later version understands the kind. A known limit of this version: an
op stored before the upgrade is not judged by rule 4 again, so a device that
received a member's `member.remove` while its version did not know the kind
applies it after upgrading ([threat model additions for removal](#threat-model-additions-for-removal)).

When writing, every device uses its person ID as actor, seals at the roster
epoch, and signs with its own device key.

### Kept envelopes and repair

The envelope signature is the only proof of who wrote an op in a shared
project. A device therefore keeps, for every op of a shared project, the exact
envelope it pulled or pushed, and the device record and certificate of its
signer. It uploads another account's op only as that envelope, unchanged. It
never seals another account's op.

A device of the owner may seal an op of its own account whose envelope it does
not hold, which covers history uploaded before the project was shared. If a
device holds neither a right to seal an op nor its envelope, the op cannot be
uploaded; `sync repair` reports it and continues.

`sync repair` for a shared project follows the
[wire protocol](sync-wire-protocol.md#repair-with-shared-projects). It restores
the roster from the stored signed entries, unchanged, so the hash chain that
other members verified still holds. Repair also publishes the key bundle
again and posts again any invitation that is persisted and not yet accepted.
For a project with removals, the wire protocol's
[repair with removals](sync-wire-protocol.md#repair-with-removals) gives the
order.

If the relay returns a different envelope for the ID of an op the device holds,
the existing conflict rule applies. For a shared project the report says that a
held op was displaced by another account's envelope, and names the signer.

### Removing a member

Status: **accepted 2026-12-23, and built.**
It specifies Phase 2a of sharing: the
[removal design](2026-12-21-sharing-phase-2-design.md), approved 2026-12-22,
with the cut of [ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md).
Removing one of a person's own devices is [specified](#removing-a-device);
its Stage 1 is built and its Stage 2 is not.
The earlier sections point here where removal changes them.

The promise is forward-looking only: a removed member keeps every change they
received.

#### Roster records

Two record types are added, signed by an owner's device like `01` and `02`:

| Type | Body | Meaning and conditions |
| --- | --- | --- |
| `03` | `account_id[32] \|\| new_epoch_be[4]` | Remove a member. The account is a current member and not the owner. `new_epoch` is the roster epoch + 1 and becomes the roster epoch. |
| `04` | `epoch_be[4] \|\| count_be[8] \|\| manifest_hash[32]` | The **cut** of an epoch: it lists the envelopes that epoch holds. `epoch` is the roster epoch − 1, was closed by a `03`, and has no cut yet. |

An epoch is **closed** when a `03` raised the roster epoch above it; epochs
below that of record `01` are from before sharing and need no cut. While a
closed epoch has no cut, the only record accepted next is its `04`: any other
record, a `02` or `03` included, is refused. A `04` is also refused for an
epoch that no `03` closed, and for one that already has a cut. So removals
happen one at a time, and each is finished before the roster changes again.

Record `02` lets an account that was removed be added again
([Roster](#roster)). Since a `02` names the roster epoch, it never closes an
epoch.

An account's **membership** is a list of ranges of key epochs. Each `02`
opens a range at its epoch. A `03` closes the open range at `new_epoch − 1`.
The owner's single range starts at 1 and never closes. A **current member** is
an account with an open range. A **removed** account is one the roster has
listed and whose last range is closed.

#### The cut manifest

```
envelope_digest = SHA256("tracker/v1/envelope-digest" || header
                         || ciphertext_len_be[4] || ciphertext || sig)
manifest        = count * envelope_digest, in ascending byte order, no repeats
manifest_hash   = SHA256("tracker/v1/cut-manifest" || owner_account[32]
                         || project_stream[32] || epoch_be[4] || count_be[8]
                         || manifest)
```

`header`, `ciphertext` and `sig` are those of the
[envelope](#envelope-and-record-types). `ciphertext_len_be` is four bytes, so
a ciphertext must be shorter than 4 GiB; the relay's limits keep it far
shorter. The manifest of an epoch holds the
digest of every envelope with that `key_epoch` that the project stream held
when the owner's device made the cut. `count` may be 0. The manifest is a
public object on the relay ([wire protocol](sync-wire-protocol.md#removing-a-member));
it holds nothing the relay does not already have.

A device that verifies a `04` fetches the manifest and checks its length,
order, absence of repeats and `manifest_hash`. A manifest that fails is a relay
fault, as a roster entry that fails is. The device stores a verified manifest
with the roster. While the relay serves no manifest for a cut, as to a removed
account, the envelopes of that epoch wait.

#### Removing

`tracker share remove`, on a device of the owner. The relay must report that
it enforces removal, and a manifest of the needed size must be within its
limit; otherwise the command changes nothing. Each step is persisted before it
is sent, as for an invitation, and an interrupted removal is finished by the
next sync of any device of the owner, from the step the roster and keyring
show it reached: an `08` whose epoch is the roster epoch + 1 is a removal that
has not reached step 4, and is continued from step 2 for the account it names,
if that account is still a current member. With Stage 2 of device removal,
specified and not built, the first `08` or `0D` for an epoch decides what that epoch is for
([Raising the epoch of a shared project](#raising-the-epoch-of-a-shared-project)).

1. Sync the project stream, the roster and the keyring. Record the intent.
2. Append keyring type `08` for the roster epoch + 1 and the account, with
   the conditional append, unless the keyring already holds one for that
   epoch. If the first `08` for that epoch names **another account**, stop
   and change nothing: a removal of that account was begun, its key may
   already have reached every other member, including the one now to be
   removed, and it must be finished first. Then, if the keyring has no
   content key for that epoch, make a random one and append it as keyring
   type `01` with the conditional append. A content key for that epoch with
   no `08` before it is not used: the command refuses before it appends
   anything.
3. Seal that key to every account that stays a current member, as a
   [key update](#key-updates), and post each.
4. Append record `03`.
5. Pull the stream to its head. Build the manifest for the closed epoch from
   every envelope of that epoch in the stream, reading from sequence 0 for
   envelopes the device does not keep. Upload the manifest, then append record
   `04`. If the relay answers that the stream holds an envelope the manifest
   lacks, pull and build again.
6. Pull the stream again, so that assignments written before the removal are
   seen. Then, in one local transaction, at the new epoch, emit
   `member.remove` for the person, and a `task.set` that clears the assignee
   of each of that person's pending, active and waiting tasks.

Key updates are posted before the removal record, so a remaining member never
sees a removal without a key update waiting. Between steps 4 and 5 the old
epoch takes no new envelope, and devices hold what they have not applied.

Any device of the owner does step 6, at its next sync, for each account that
its verified roster removed after a cut and whose person its log does not show
as removed. Two devices of the owner may therefore write step 6 at the same
time. That is harmless: a second `member.remove` for the same person, and a
second `task.set` that clears an assignee already cleared, change nothing in
the fold.

A device of the owner saves each key update it seals, and posts its saved
ones again, unchanged, at each sync and repair, for every recipient that is
still a current member and whose epoch the roster has reached. It forgets a
saved key update when it verifies an envelope signed by the recipient's
account at that epoch or a later one, which shows that the recipient holds the
key, or when its verified roster shows the recipient is no longer a current
member, as after the recipient's own removal. A relay that answers that the
recipient is not a member does not make the device forget it: the verified
roster still lists the recipient, so the relay has lost their account or
roster entry, and the key update waits for their repair.

Withdrawing an invitation is the same removal: the invited account is on the
roster, and the owner cannot know whether the invitation was fetched. The
relay deletes what its mailbox holds for that account and project when it
stores the `03`.

#### Key updates

A key update carries one epoch's content key to an account that is already a
member. It uses the construction of the [invitation](#invitation) with its own
labels:

```
(kem_ct, ss) = XWing.Encaps(kem_public)
header     = sender_account[32] || recipient_account[32] || project_stream[32]
             || update_id[32] || alg[1] || kem_key[32] || device[16]
             || epoch_be[4]
prk        = HKDF-Extract(salt = "tracker/v1/key-update", IKM = ss)
update_key = HKDF-Expand(prk, "tracker/v1/key-update-aead" || header, 32)
aad        = "tracker/v1/key-update-aad" || header || kem_ct
ciphertext = nonce[24] || XChaCha20Poly1305.Seal(update_key, nonce, plaintext, aad)
sig        = Ed25519(device_seed, "tracker/v1/key-update-sig" || header
                     || kem_ct_len_be[2] || kem_ct || ciphertext)
plaintext  = 01 || project_id[16] || epoch_be[4] || content_key[32]
```

`update_id` is 32 random bytes, and `kem_key` is `SHA256(kem_public)` of the
bundle key it was sealed to, so that a later version can replace an account's
encryption key without changing this format. `01` is the plaintext version,
and `epoch` is at least 1. The sender seals only under a header whose `alg`
and `kem_key` are those of the key it seals to and whose `epoch` is the
plaintext's. A recipient's device applies a
key update only if, in this order:

1. Lengths are valid, `alg` is one this account holds a type `03` seed for,
   `kem_key` is the hash of its public key for that `alg`, and
   `recipient_account` is its own account.
2. Its keyring holds a `04` record for `project_stream` whose owner is
   `sender_account`. With none, the update stays in place and nothing is
   reported: the invitation may not be accepted yet.
3. The sender's device is certified by that owner's key, and `sig` verifies.
4. The roster it has verified holds a `03` whose `new_epoch` is `epoch`. Until
   it does, the update stays in place. (With Stage 2 of device removal,
   specified and not built, a [`06`](#raising-the-epoch-of-a-shared-project) counts as well.)
5. `epoch` is the next epoch after those its keyring holds for the project. A
   higher one stays in place until the earlier ones are applied. For one it
   already holds, the key must be identical, and the update is deleted; a
   different key is reported as a fault of the sender.
6. Decapsulation and opening succeed, there are no trailing bytes, and
   `project_id` and `epoch` match the `04` record and the header. A
   `project_id` or `epoch` that does not match is reported as a fault of the
   sender, as in step 5.

It then appends keyring type `05` with the conditional append and deletes the
update once the record is confirmed. The person is not asked: they are already
a member, and only the owner can post one. A failure at step 1, 3, 5 or 6 is
reported and leaves the update on the relay. The device keeps no copy of a key
update it fetched; it reads them from the relay at each sync.

An invitation may hold fewer epochs than the roster epoch
([step 5](#invitation)), as when the owner sealed it before a removal; the
later epochs arrive as key updates. An invitation sealed after a removal holds
every epoch to the roster epoch.

A device that already holds a `04` for the project, as after being removed and
invited again, writes no second `04`. If the invitation's mapping and the keys
of the epochs it holds are identical, it appends a `05` for each epoch it
lacks; otherwise it refuses.

#### What devices accept

[Authorship](#authorship) rule 2 in full, for an envelope with key epoch `e`:

| Case | Verdict |
| --- | --- |
| `e` is the roster epoch | Accepted by rule 2 if `e` lies in one of the signer's ranges |
| `e` is closed, and its cut and manifest are verified | Accepted by rule 2 if the envelope's digest is in the manifest and `e` lies in one of the signer's ranges. Otherwise authentic and not applicable |
| `e` is closed, and the device has no verified cut for it | Wait. After one refresh of the roster and manifest, the stream stalls at this envelope and is reported as a removal in progress |
| `e` is below the epoch of record `01` | As before sharing: the owner's ranges start at 1 |
| `e` is above the roster epoch after one refresh | Authentic and not applicable, as today |

When a device verifies a cut, it checks again every envelope of that epoch that
it applied earlier. One whose digest the manifest lacks becomes a rejected
record, and the device rebuilds the view. An honest relay never causes this,
since it stores no envelope of a closed epoch that the cut does not list.

So the statement that a verdict only moves from "wait" to final has one
exception: an envelope of an epoch that is later closed is final once the cut
is verified, and every device that has verified the cut holds the same verdict.

#### A device's own unsent changes

A device may hold changes of its own that it sealed at an epoch which has
since been closed. Once it has verified that epoch's cut and holds the key of
the roster epoch, it seals again, at the roster epoch, each such op whose
envelope digest the manifest lacks, replaces the kept envelope, and pushes the
new one. The wire op ID does not change. This is the one exception to "send
the exact envelope again". It applies only to an op of the device's own
account that the device itself sealed. An envelope the manifest lists is never
sealed again, and before the cut is verified the device pushes nothing of the
closed epoch.

#### The removed member's device

A device that verifies a `03` naming its own account marks the project
**removed** on that device. Every device of the person reaches this from the
roster, from which the state is derived; no keyring record is needed. It stops syncing the
project, keeps its tasks, and reports the removal once. Changes it had not
pushed stay local, are reported, and can never be sent. This is a different
state from having left (keyring type `06`), which is the member's own choice.
A `02` that adds the account again ends it. `sync repair` on such a device
restores nothing of the project, reports it as removed, and does not count it
as a project that failed.

#### Threat model additions for removal

| Threat | Result |
| --- | --- |
| The removed member reads changes written after the removal | Prevented: they are sealed with a key delivered only to current members, and the relay refuses the account |
| A removal is begun for one member and its key sent out, then another member is removed instead | Prevented: keyring type `08` records whom the key of an epoch was withheld from, and a removal of anyone else at that epoch is refused until the first is finished. Otherwise the second member would hold the key of the epoch that follows their own removal |
| The removed member, with the relay's help, writes at the old epoch after the cut | Rejected on every device: the envelope is not in the manifest |
| The same, after the removal record and before the cut | The owner's cut includes whatever the relay showed the owner. A relay that cooperates can let the removed member write until the cut is made. Bounded by how soon the owner's device finishes the removal |
| The relay serves a manifest that differs from the one the owner made | Detected: `manifest_hash` is in a signed roster record |
| The relay hides a removal from a member | That member keeps sealing at the old epoch. An honest relay refuses it; a dishonest one can keep the member on the old epoch, readable by the removed person, until the member sees the roster. Same class as a withheld roster entry |
| The relay serves an older roster to undo a removal | Refused by every device that has verified the removal |
| The owner's devices are all lost between the removal record and the cut | The project stalls at the first old-epoch envelope a device has not applied, until the owner joins a new device with the recovery phrase; that device finishes the removal. If the phrase is lost too, the stall is permanent. A limit: only the owner signs roster records |
| A remaining member never receives a key update | Its device reports that it waits for a key; the owner's sync and repair post it again |
| The removed member keeps the project's op-ID key | With the relay's help they can recognise the wire IDs of changes they already knew. They learn nothing new. The key is not changed, since that would change the wire ID of every op |
| A relay restored from a backup lacks envelopes of a closed epoch | Members return their kept envelopes; the relay takes those the manifest lists and no others |
| A relay restored from a backup forgets a removal, and the removed member writes before a device repairs | The restored relay takes the member for a current one and accepts what they push. Repair puts the removal and its cut back; what was pushed in between stays on the relay and is rejected on every device, since the manifest lacks it |
| A member writes a `member.remove`, and a device whose version does not know that kind receives it | Accepted limit. Rule 4 lets a kind the version does not know through, and the upgraded device applies the stored op without judging it by rule 4 again. The effect is how that person is shown, and whether they can be assigned, on that device. Membership comes from the roster and is not affected |

#### Tests for removal

- **Roster:** `03` for the owner, for an account that is not a current member,
  with a wrong `new_epoch`, and while a cut is missing; `04` for a wrong epoch,
  twice, and with no `03`; a `02` at an epoch other than the roster epoch, for
  a current member, for a removed account with another key or person ID, and
  with a removed person's ID under another account; a Phase 1 device meeting
  `03`.
- **Manifest:** wrong length, order, a repeat, a wrong hash, zero entries.
- **Key update:** each field altered; a wrong recipient; a sender that is not
  the project's owner; no `04` yet; no `03` yet; an epoch too high, and one
  already held with the same and with another key; two devices of a member
  applying at once; several removals while a member is offline; an invitation
  that holds fewer epochs than the roster epoch; a removed member invited
  again.
- **Verdicts:** each row of the table; an envelope of a closed epoch applied
  before the cut and then missing from the manifest; the property that honest
  devices end alike over random sequences of add, remove, add again and
  writes, with a hostile removed member and a relay that reorders.
- **Unsent changes:** an op sealed at the closed epoch that the relay stored
  and the device did not learn of; one the relay never stored; a push before
  the cut.
- **Interruption:** a removal stopped after each request and finished by
  another device of the owner.
- **Repair:** a relay that lost the roster, the manifest, and envelopes of a
  closed epoch, repaired by the owner and a member in either order; a late
  envelope of a closed epoch offered during repair.

### Tests

Add to the tests above:

- **Key encapsulation:** the X-Wing vectors of revision 06 and NIST's
  ML-KEM-768 vectors; a public key of the
  wrong length and one that fails the modulus check.
- **Key bundle and code:** a bundle with each link of its chain broken; keys out
  of order, repeated, none supported, and one of an unknown `alg` beside `01`;
  a verified bundle followed by one that drops or changes a key; share codes
  with each kind of error; two devices racing to write type `03`; a bundle
  published by a second device after the first.
- **Roster:** a wrong index, `prev`, signer, duplicate account, duplicate person
  ID, an epoch other than the roster epoch, a second `01`, and an unknown type; two owner devices
  racing to append; a truncated roster, a head below the verified one, and two
  rosters forked from conflicting proposals; `07` with no roster; a person ID
  that is already an actor in the log.
- **Invitation:** each field altered; a wrong recipient; the invitee's own
  account as sender; a sender who is not the roster's owner; a sender that does
  not match the expected code, and none given; zero epochs, a gap, a repeat;
  the invitee's keyring stream as project stream; a project ID already held;
  acceptance on two devices at once; resuming after the `04` was written; a
  second invitation for the same project with other keys; an invitation
  replayed after acceptance; names with control characters.
- **Keyring:** a 0.2 reader meeting types `03` to `08`, and a reader without
  removal meeting `08`; `05`, `06` and `07` without their parent; an unknown
  `06` state; leave and rejoin; two `08` records for one epoch.
- **Authorship:** each rule broken by a member's device; an envelope above the
  roster epoch; a device key certified under two roster accounts, and a device
  ID reused with another key; an owner-signed op whose actor is a member, shown
  with its signer; an owner `member.set` for another person; an unknown op kind
  from a member, evaluated after an upgrade; two ops with the same clock and
  device ID from different signers.
- **Repair:** a shared project repaired by the owner and by a member in either
  order; a displaced op.

## Removing a device

Status: **accepted 2026-12-24. Stage 1 is built; Stage 2 is not.** It specifies
the [device removal design](2026-12-22-device-removal-design.md) under
[ADR 0020](adr/0020-account-signed-device-list-and-rekey.md), with the
manifest of [ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md)
and [ADR 0021](adr/0021-the-stream-owner-cuts-a-removed-device.md), which
the owner accepted on 2026-12-23. The [wire protocol](sync-wire-protocol.md#removing-a-device) has the
objects and routes. The earlier sections describe sync and sharing as they
were before device removal, and point here where this section changes them,
saying which stage each change belongs to;
[changes to earlier sections](#changes-to-earlier-sections) lists those
places.

It has two stages, which can be built and released apart:

- **Stage 1** removes a device: it can no longer sync, and every device agrees
  on which of its changes count. The device still holds the keys it had.
- **Stage 2** changes those keys, so nothing written later can be read with
  them.

The promise is forward-looking only, as for removing a member: a removed
device keeps what it had. Nothing here protects against someone who has the
recovery phrase.

Two words are used exactly. An account **removes** one of its devices, which
needs the recovery phrase. A device **retires** itself, which does not.

### The device list

An account has one device list on the relay. Its entries are public signed
frames with indexes from 1, chained like a [roster](#roster):

```
entry = "tracker/v1/device-list-entry" || sync_account_id[32] || index_be[8]
        || prev[32] || record_len_be[2] || record
sig   = Ed25519(key of the record's type, entry)
prev  = SHA256(previous entry || previous sig), or 32 zero bytes at index 1
```

`record` is `type[1] || body`, at most 256 bytes:

| Type | Signed by | Body | Meaning and conditions |
| --- | --- | --- | --- |
| `01` | The account key | `device_id[16] \|\| device_key[32] \|\| time_be[8]` | Add a device. Neither the ID nor the key is in an earlier record. Entry 1 is an `01`. |
| `02` | The account key | `device_id[16] \|\| time_be[8] \|\| count_be[8] \|\| manifest_hash[32]` | Remove a device ([the device manifest](#the-device-manifest)). The list holds its `01` and no earlier `02` for it. A `03` for it may come before. |
| `03` | The device, with the key of its `01` | `device_id[16] \|\| time_be[8]` | The device retires itself. The list holds its `01` and no earlier `02` or `03` for it. |
| `04` | The account key | `generation_be[4] \|\| key_check[32] \|\| time_be[8]` | Stage 2: a new [keyring generation](#keyring-generations). `generation` is the last one + 1, and the first is 1. |

`time` is the signer's clock in seconds since 1970, shown to the person. No
rule depends on it. The list holds no name: [device names](#device-names) are
in the keyring.

A device on the list is in one of three states. It is **live** from its `01`
until a `02` or `03` names it, then **retired** or **removed**; a `02` after a
`03` makes it removed.

A client accepts an entry only if all of these hold: the frame's account is
the one being read; the index is the next one; `prev` matches; the signature
verifies under the key the type names; and the record meets its conditions.
The account key is the pinned one on the account's own devices, and for
another account the key that the roster gives. A failure is a relay fault: on
the account's own list it stops sync, and on another account's list it stops
the reading of that list. A client stores the verified entries with their
signatures and rejects a head below the one it has verified. A list that a
client has verified entries of and that the relay reports missing is a relay
fault.

An unknown record type is never skipped. On the account's own list it stops
sync with a report that an upgrade is needed. On another account's list it
stops the reading of that list, with the same report. The type names the
key that signs, so an unknown type is reported without checking its
signature. A Stage 1 client
verifies a `04` and reads on; on its own account's list it then stops with
that report, since it cannot read the next generation.

Only an account with a list can remove a device. **For an account with no
list, every rule before this section holds unchanged.**

### Which devices sign

For an account that has a device list, a device certificate alone no longer
counts:

| The device | What it signs |
| --- | --- |
| Is live | Everything, as before |
| Is retired | Everything it signed, as before: no cut is made ([retiring](#retiring-a-device)). The relay takes nothing new from it |
| Is removed | In the account's own streams, the envelopes its [device manifest](#the-device-manifest) lists. In a shared project, as the roster says ([device cuts](#device-cuts-in-shared-projects)) |
| Is not on the list | Nothing |

### Enrollment with a device list

- **Creating an account** appends entry 1 for the first device, while the
  account seed is in memory.
- **Joining** registers the device as before. Then, still holding the seed, it
  reads the list, appends its own `01` with the compare-and-append condition,
  and on a lost race reads and signs again. It saves the intent first. If it
  stops before the `01` is stored, the device is enrolled and not on the list:
  the relay serves it the device list and nothing else, the device says so,
  and joining again with the phrase finishes it under the same device ID.
- **An account with no list** gets one from the first device that holds the
  seed with this version: a device that joins, or one that runs the removal
  command. It appends an `01` for every device the relay lists whose
  certificate verifies, in ascending order of device ID, itself among them. A
  device that the relay left out is then not on the list. It finds itself
  refused, reports it, and is added by joining again with the phrase.

Devices that do not hold the seed never write an `01`. So an account that
only ever uses old devices keeps working, with no list.

### Device names

The relay must not learn a device's name. Names are in the keyring:

| Type | Body | Meaning |
| --- | --- | --- |
| `09` | `device_id[16] \|\| name_len[1] \|\| name` | The person's name for a device: valid UTF-8 of 1 to 64 bytes with no control characters. The latest in keyring order decides. |

A device writes one for itself when it enrolls, the host name by default, and
any device of the account may write one for another. A device with no name is
shown by the start of its ID. A front end escapes names when it prints them.

### The device manifest

```
manifest      = count * envelope_digest, in ascending byte order, no repeats
manifest_hash = SHA256("tracker/v1/device-manifest" || sync_account_id[32]
                       || device_id[16] || count_be[8] || manifest)
```

`envelope_digest` is that of [the cut manifest](#the-cut-manifest). The
manifest holds the digest of every envelope whose `device` is the removed
device, in the streams the account owns: its keyring stream and every project
stream under its account, shared or not. `count` may be 0. It holds nothing
about projects that other people own. The manifest is an object on the relay
that only the account's devices read.

So that a manifest can be built without reading every stream again, a device
records the signing device and the digest of each entry it commits or pushes.
For entries from an earlier version it reads the stream once from sequence 0.

A device that verifies a `02` fetches the manifest and checks its length,
order, absence of repeats and `manifest_hash`, and stores it with the list. A
manifest that fails is a relay fault.

### The removal command

`tracker sync devices remove <device>`, on a live device of the account, with
the recovery phrase from a hidden prompt or `--phrase-stdin`. The relay must
report that it keeps device lists, and a manifest of the needed size must be
within its limit; otherwise the command changes nothing. A device does not
remove itself this way; it [retires](#retiring-a-device).

1. Sync the device list, the keyring, every stream the account owns and the
   rosters. If the account has no list, create it
   ([enrollment](#enrollment-with-a-device-list)).
2. Build the device manifest from what the device recorded and keeps, and
   upload it.
3. Append record `02`. If the relay answers that a stream holds an envelope
   the manifest lacks, pull and build again.
4. Unless `--keep-keys` was given, [change the keys](#changing-the-keys)
   (Stage 2).

Nothing takes effect before step 3, so a removal that stops earlier is
started again. The relay ends the device's sessions when it stores the `02`.
What follows in shared projects needs no phrase, and any live device does it
at its next sync ([device cuts](#device-cuts-in-shared-projects)).

Changes that the removed device had not sent are lost.

Running the command for a device that is already removed changes the keys, if
they were kept. This is also how an account that removed a device with
Stage 1 alone changes its keys once Stage 2 exists.

When the person has no other device, they first join a new one with the
phrase and then remove the lost one from it. `tracker setup` offers the two
steps as one flow.

### Retiring a device

`tracker sync devices retire`, on the device itself, with no phrase. It syncs,
which sends what it had not sent, and appends record `03`, signed with its own
key. The relay ends its sessions and refuses it from then on. The device
turns sync off and keeps its store. If the account has no device list yet,
the command changes nothing and says that a list must be created first, which
needs the phrase once.

A retirement makes no cut. A cut signed only by the device would let a stolen
device, with the relay's help, drop what it had written from every other
device. So other devices go on accepting what a retired device signed. The
person who is not sure that it was wiped removes it as well, which the list
allows.

### What the account's own devices accept

For the keyring and for a project stream the account owns, an envelope signed
by a device of the account:

| The signing device | Verdict |
| --- | --- |
| Is live or retired | As before |
| Is removed, and its manifest is verified | Accepted if the envelope's digest is in the manifest. Otherwise authentic and not applicable |
| Is removed, and the device has no verified manifest for it | Wait. After one refresh the stream stalls at this envelope and the removal is reported as not yet readable |
| Is not on the list, after one refresh of the list | Not authentic: a relay fault |

For a shared project that the account owns, the next section's rule applies
as well.

A keyring envelope that fails this way is kept as a rejected record, its
record is not applied, and the cursor advances. It is not a keyring error.

When a device verifies a `02`, it checks again every envelope of that device
that it applied earlier. One whose digest the manifest lacks becomes a
rejected record, its op leaves the log as a cut-rejected op does, and the
device rebuilds the view. An honest relay never causes this.

### Device cuts in shared projects

In a shared project the roster decides, for every device of every account on
it. One roster record is added, signed by an owner's device like the others:

| Type | Body | Meaning and conditions |
| --- | --- | --- |
| `05` | `account_id[32] \|\| device_id[16] \|\| count_be[8] \|\| manifest_hash[32]` | The **device cut**: it lists the envelopes that one removed device signed in this project. The account is the owner or one the roster has listed, and the roster holds no earlier `05` for that account and device. The roster epoch does not change. Like every record but a `04`, it is refused while a closed epoch has no cut. |

```
manifest_hash = SHA256("tracker/v1/device-cut-manifest" || owner_account[32]
                       || project_stream[32] || account_id[32]
                       || device_id[16] || count_be[8] || manifest)
```

The manifest holds the digest of every envelope in the project stream, of any
key epoch, whose `device` is that device and whose signature verifies under
the key that the account's list gives it. It is a public object on the relay,
like a cut manifest, and is checked and stored the same way.

**Who writes it.** At each sync, and right after it creates a roster or adds
a member, an owner's device reads the device lists of the owner and of every
current member. For each removed device that the roster holds no `05` for, it
pulls the stream to its head, builds the manifest from the envelopes it keeps
and the stream, uploads it, and appends the `05`. If the relay answers that
the stream holds an envelope the manifest lacks, it pulls and builds again.
For a device of the owner's own account, the manifest lists only envelopes
that the account's device manifest lists. No phrase is needed, and two
devices that do it at once are settled by the compare-and-append condition.

**[Authorship](#authorship) rule 1 becomes:**

1. **Signer.** A roster account with a device list *has* a device when its
   list holds an `01` for it; one with no list has the devices that it
   certifies, as before. Collect every roster account that has a device with
   the envelope's `device` ID whose key verifies the signature. Read the
   account's list, or ask for the certificate, and cache by account and
   device ID. If no account has such a device, refresh the roster and those
   lists once and try again; if there is still none, the envelope is not
   authentic.

   An account **qualifies** unless the roster holds a `05` for it and that
   device and the cut's manifest lacks the envelope. While the device has no
   verified manifest for that `05`, the envelope waits.

   If exactly one account qualifies, it is the signer. If none does, or
   several do, the envelope has no signer: it is authentic and not
   applicable.

So until the owner's device has written the `05`, a removed device of a
member still signs in that project, if the relay or a current member helps
it. An honest relay does not: it refuses the removed device everything. This
is the same wait as for a new key in a project that someone else owns.

**A device key on two lists.** The tie-break by the op's actor is withdrawn.
A device key that two roster accounts list signs for neither of them. This
needs the two people to act together and the relay to accept one key under
two accounts, which it refuses. It ends for later envelopes when one of the
two removes the device and the owner's device writes the `05`. Envelopes that
the cut lists stay without a signer for as long as the other account lists
the key.

**Judging again.** A device judges again the envelopes of one signing device
that it has applied or rejected when it verifies a `05` for that device, or a
list entry that gives a second roster account that device key. A verdict that
changes is applied as after a [cut](#what-devices-accept): the record is
rejected or applied, and the view rebuilt.

For a member's device, every verdict still depends only on the envelope, the
confirmed keys, the roster with its manifests, and the lists' `01` records. A
list's `02` or `03` changes no verdict there; only the roster does. The
owner's own devices also apply their account's device manifest to the
owner's projects. An honest relay enforces that manifest for those streams,
so members are served nothing that the owner's devices reject, and the `05`
makes the two agree whatever the relay does.

### The removed device

A device that verifies a `02` naming itself marks itself **removed**: it stops
syncing, keeps its store, and warns once, `this device was removed from your
account on <date>; its tasks stay here and no longer sync`. The relay keeps
serving it its own account's device list, so it can verify this. Joining
again with the phrase enrolls it as a new device, with a new device ID and
key.

In a project that someone else owns, the person's other devices show that the
project waits for its owner's device until the roster holds the `05`.

### Stage 2: changing the keys

Everything from here to [changes to earlier sections](#changes-to-earlier-sections)
is Stage 2.

A device holds the keyring key, and through the keyring every content key and
the account encryption seed. Changing the keys replaces each of those for
what is written from then on:

| Key | What happens |
| --- | --- |
| Keyring key | A new random key for the next [generation](#keyring-generations) |
| Account encryption key | A new seed, and a key bundle of a new [generation](#the-key-bundle-after-a-key-change) |
| Content keys of the account's own projects that are not shared | The next epoch for each |
| Content keys of shared projects, the account's own and other people's | The project's owner [raises the epoch](#raising-the-epoch-of-a-shared-project) |
| Op-ID key | Not changed: that would change the wire ID of every op. New ops have random raw IDs, so the key tells a removed device nothing about them |
| Device signing keys | Not changed: each device has its own |

#### Device encryption key

Each device has an encryption key pair of its own, so that a key can be
sealed to one device. It generates a random `device_kem_seed[32]`, keeps it
with its device seed in the secret store, and never writes it to the keyring
or sends it anywhere. It publishes the public key in the keyring at its first
sync with this version:

| Type | Body | Meaning |
| --- | --- | --- |
| `0A` | `device_id[16] \|\| alg[1] \|\| kem_public \|\| sig[64]` | A device's encryption key; `kem_public` is 1216 bytes for `alg` `01`. `sig` is `Ed25519(device_seed, "tracker/v1/device-kem" \|\| sync_account_id[32] \|\| device_id[16] \|\| alg[1] \|\| kem_public)`, and must verify under the key of the device's `01`. The first valid record for a device and `alg` decides; a later one that differs is ignored and reported. |

The signature is inside the record because repair seals keyring records again
under another device's envelope signature.

#### Keyring generations

```
generation 0   keyring_key, from the phrase, as above
generation g   keyring_key_g = 32 random bytes, for g >= 1
key_check    = SHA256("tracker/v1/keyring-key-check" || sync_account_id[32]
                      || generation_be[4] || keyring_key_g[32])
recovery_key = HKDF-Expand(root, "tracker/v1/keyring-recovery", 32)
```

A keyring envelope's `key_epoch` is its generation, and its key is that
generation's key. The **account's generation** is the highest that a verified
`04` of its device list names, and 0 with none.

- A device writes keyring records at the account's generation, and only with
  a key that matches that `04`'s `key_check`.
- Generations never decrease in keyring order. An envelope whose generation
  is below that of an earlier envelope is kept as a rejected record, and its
  record is not applied. The keyring's conditional append makes this safe for
  honest devices: a device that has not yet seen the new generation loses the
  append, pulls, and finds it.
- An envelope of a generation above the account's, after one refresh of the
  list, waits: the keyring stalls there and it is reported.
- A device keeps the key of every generation, so history stays readable.

`recovery_key` comes from the phrase and is never stored. Devices do not hold
it, so a removed device does not either. For the test phrase of the
[derivation vector](#derivation-vector) it is
`5206bd43808ed474f77693c195c1a1d12e3c234e324252c1ecfcf01c3ffd72f4`.

A new generation's key reaches devices in two keyring records, written at the
generation before it:

```
(kem_ct, ss) = XWing.Encaps(kem_public of the device's 0A)
header   = sync_account_id[32] || device_id[16] || generation_be[4]
           || alg[1] || kem_key[32]
prk      = HKDF-Extract(salt = "tracker/v1/keyring-delivery", IKM = ss)
key      = HKDF-Expand(prk, "tracker/v1/keyring-delivery-aead" || header, 32)
aad      = "tracker/v1/keyring-delivery-aad" || header || kem_ct
sealed   = nonce[24] || XChaCha20Poly1305.Seal(key, nonce, plaintext, aad)

recovery = nonce[24] || XChaCha20Poly1305.Seal(recovery_key, nonce, plaintext,
             "tracker/v1/keyring-recovery-aad" || sync_account_id[32]
             || generation_be[4])

plaintext = 01 || generation_be[4] || keyring_key_g[32]
```

| Type | Body | Meaning |
| --- | --- | --- |
| `0B` | `generation_be[4] \|\| device_id[16] \|\| alg[1] \|\| kem_key[32] \|\| kem_ct_len_be[2] \|\| kem_ct \|\| sealed` | A **key delivery**: the key of `generation`, sealed to one device. `kem_key` is `SHA256(kem_public)`. |
| `0C` | `generation_be[4] \|\| recovery` | The **recovery copy**: the key of `generation`, sealed under `recovery_key`. |

Neither is signed. A key counts only if it matches the `key_check` of the
`04` for its generation, which the account key signed. A delivery or copy
that opens to another key, as one left by an attempt that stopped, is
ignored. Both are written at the earlier generation so that a device which
lacks the new key can read them; the removed device can read them too, and
can open neither.

A device that reaches the first envelope of a generation without a delivery
that opens to the right key stops syncing and reports that it needs the
recovery phrase. `tracker sync repair` then asks for the phrase and opens the
recovery copies.

#### Changing the keys

Step 4 of [the removal command](#the-removal-command). The account seed and
`recovery_key` are in memory, from the phrase. The relay must report that it
accepts keyring generations.

1. Every live device on the list must have a valid `0A` in the keyring. If
   one has none, stop before anything is written and name it: it must be
   upgraded, or removed too.
2. Make a random key for the next generation. Append, with the conditional
   append, a `0C` for it and a `0B` for every live device, this one included.
3. Append list record `04` with the generation and the key's `key_check`.
4. At the new generation, append a new account encryption seed (type `03`),
   and publish the key bundle of that generation.

Deliveries come before the `04`, so no device sees a new generation without
its key waiting. An attempt that stops before step 3 leaves records that are
ignored, and the next attempt makes a new key. One that stops after step 3 is
finished by running the command again, which needs the phrase for step 4.

The rest needs no phrase, and any live device does it at its next sync:

- **The account's own projects that are not shared.** For each one whose
  latest content key is in a keyring envelope of a generation below the
  account's, append the next epoch's key
  ([project keys and epochs](#project-keys-and-epochs)).
- **Shared projects.** As the next section says.

Both rules go by the generation of the envelope that holds a key, not by
time. So a key that a device wrote at the old generation just before it saw
the new one is replaced as well.

#### The key bundle after a key change

Keyring type `03` changes: an account may hold one seed for each `alg` in
each keyring generation. The seed in the highest generation is current, and
earlier ones are kept to open what was sealed to them. A second `03` of the
same `alg` in the same generation that differs is still a keyring error.

A bundle has a **generation**, 0 when it carries none. A bundle of generation
1 or more carries that number and the account key's signature over its keys:

```
replace     = "tracker/v1/key-bundle-generation" || sync_account_id[32]
              || person_id[16] || generation_be[4] || key_count[1]
              || key_count * (alg[1] || kem_key[32])
replace_sig = Ed25519(account_seed, replace)
```

with `kem_key = SHA256(kem_public)` for each key, in the bundle's order. The
generation is the keyring generation in which its seeds were written.

- To accept such a bundle, also verify `replace_sig` under `account_key`.
- "A bundle only grows" holds within one generation. A bundle of a higher
  generation **replaces** the stored one, whatever its keys. A client that
  has verified a bundle treats one of a lower generation as a relay fault.
- A sender seals to the bundle of the highest generation it has verified.
- A recipient opens a key update with the seed that its `kem_key` names. An
  invitation names no key, so it tries its seeds for that `alg`, newest
  first.

This is the one exception to "no key is changed or removed", and only the
account key can make it.

#### Raising the epoch of a shared project

A roster record is added that raises the key epoch and removes nobody:

| Type | Body | Meaning and conditions |
| --- | --- | --- |
| `06` | `new_epoch_be[4] \|\| account_id[32] \|\| generation_be[4]` | **Raise** the epoch because an account changed its keys. `new_epoch` is the roster epoch + 1 and becomes the roster epoch. The account is the owner or a current member. `generation` is at least 1 and above that of any earlier `06` for the account. |

A `06` closes the epoch below `new_epoch` exactly as a `03` does: the only
record accepted next is that epoch's `04`, and
[what devices accept](#what-devices-accept) applies unchanged. No membership
range changes.

At each sync, an owner's device looks at the owner and at every current
member. It raises the epoch for an account when all of these hold:

- the account's verified list names a generation above that of the roster's
  last `06` for it, or above 0 with none;
- for a member, the member's verified key bundle has that generation or a
  higher one, so the new key is not sealed to the key that changed. Until the
  bundle is there, the owner's device waits;
- no removal or raise is in progress.

It then follows steps 1 to 5 of [removing](#removing) with three
differences. It appends keyring type `0D`, not `08`. It seals the key to
every current member. It appends record `06`, not `03`. There is no step 6.
One raise answers one account; with several waiting it does them one after
another.

| Type | Body | Meaning |
| --- | --- | --- |
| `0D` | `project_id[16] \|\| new_epoch_be[4]` | A raise the owner has begun in this account's own project: the content key of `new_epoch` goes to every current member. |

The first `08` or `0D` in keyring order for a project and epoch decides what
that epoch's key is for. A removal is refused while the first record is a
`0D`, and a raise waits while it is an `08`, until the one that began is
finished. Otherwise a key sent to every member could be used for a removal.

A [key update](#key-updates) is applied when the roster holds a `03` or a
`06` whose `new_epoch` is its epoch.

For a project that someone else owns, the new key therefore waits for one of
the owner's devices to sync. Until then changes there are sealed with a key
the removed device holds. The removal command and `tracker sync status` list
those projects.

#### A device that joins after a key change

It derives the generation 0 key and `recovery_key` from the phrase, and
verifies the device list. Reading the keyring in order, before the first
envelope of each generation it opens the recovery copies for that generation
and takes the key that matches the `key_check`. If none matches, the keyring
cannot be read past that point, and it reports that. It then forgets
`recovery_key`, as it forgets the root, and publishes its own `0A`.

### Changes to earlier sections

These earlier statements change when the stage that changes them is built.
Each has a pointer here:

- [Threat model](#threat-model): "M2 does not implement device removal".
- [Envelope and record types](#envelope-and-record-types): the check of the
  signing device; "epoch 0" for the keyring; the keyring type table.
- [Local secret handling and recovery](#local-secret-handling-and-recovery):
  "v1 cannot revoke access" stays true for a leaked phrase only; the stored
  secrets gain `device_kem_seed`; enrollment gains the list entry.
- [Account encryption key and key bundle](#account-encryption-key-and-key-bundle):
  one seed per `alg`; "a bundle only grows"; "no key is changed or removed".
- [Roster](#roster): record types `05` and `06`; what closes an epoch.
- [Authorship](#authorship): rule 1 and its tie-break; the known limit about
  a device key certified by two accounts.
- [Key updates](#key-updates): step 4 names `03` or `06`.
- [Removing](#removing): the `08` rule also counts `0D`.

### Threat model additions for device removal

| Threat | Stage 1 | With Stage 2 |
| --- | --- | --- |
| The removed device syncs | Prevented: the relay refuses it | Same |
| Its holder, with the relay's help or a copy of the relay's data, reads changes written after the removal | **Not prevented:** it holds the keys | Prevented in the account's own projects that are not shared once a device has synced; in a shared project once its owner's device has raised the epoch |
| Its holder opens an invitation or key update sent later | Possible with the relay's help | Prevented once the sender has the new key bundle |
| Its holder, with the relay's help, writes as the device in the account's own streams | Rejected on every device of the account that has the list: the manifest lacks it | Same |
| The same, in a shared project | Accepted until the owner's device writes the device cut, then rejected on every device | Same, and after the raise it cannot seal at the new epoch |
| A current member pushes envelopes that the removed device signs | As the row above. It is no more than that member could write, but it carries the other person's name | Same |
| The relay hides the removal from one of the person's devices | That device keeps accepting the removed device until it sees the list, then judges again | Same; and it cannot read the next keyring generation until it sees the list |
| The relay leaves a device out when an account's list is first created | The device is not on the list, so the other devices treat what it signed as a relay fault until it joins again with the phrase | Same |
| A relay restored from a backup forgets a removal | It serves the removed device again until a device of the account repairs. Clients go on refusing what it signs. What the device pushed meanwhile stays on the relay and is rejected by every device, since the manifest lacks it | Same; it serves nothing the device can read |
| A relay restored from a backup lacks envelopes that the removed device signed | Devices return the ones a manifest lists, and the relay takes no others. One that was already missing when the manifest was made, and that the device making it did not keep, is lost | Same |
| The relay, with whoever holds the removed device's key, alters the one-time read of a store upgraded from a version before device removal | Such a store reads its older streams once to learn which envelope each applied change came in, and verifies each envelope's signature, so the relay acting alone can make it record nothing false. Acting with the key's holder, the relay can serve, in place of the envelope that a change came in, a copy of the same change freshly signed with the removed device's key, whose digest the manifest lacks. The read ties an envelope to a change only if the envelope's signing device is the one the store recorded as the change's signer when it applied it, and reports any other as a relay fault for that stream, so this holds only for a change that the removed device itself signed before its removal: the upgraded device then rejects that change. Only that one read is affected, and only in the account's own projects that are not shared | Same |
| A stolen device removes or retires the person's other devices | Prevented: removing needs the account key, and a device retires only itself | Same |
| A stolen device retires itself to drop what it wrote | Prevented: a retirement makes no cut | Same |
| A retired device was not wiped | It still signs, with the relay's help, and holds the keys. Remove it | Removing it changes the keys |
| A member removes a device to drop what they wrote in someone else's project | Prevented: the project's owner makes the cut, from what the stream holds | Same |
| Two accounts list one device key | It signs for neither | Same |
| A device delivers a wrong keyring key | Not applicable | Detected: `key_check` is in a record that the account key signed |
| The relay serves an older key bundle after a key change | Not applicable | Refused by a client that has verified the newer one. A client that sees the account for the first time cannot tell, as before |
| The person loses the phrase and keeps a device | The device works and can retire itself. It cannot remove another device | Same |
| Someone has the recovery phrase | Not covered: start a new account | Same |

The relay additionally sees when each device was added, removed or retired,
how many envelopes a removed device had signed, and how many times an account
changed its keys. A member of a shared project sees the same about the
devices of the people in it. Nobody but the account's own devices sees a
device name.

### Older clients

Every device of the account must be upgraded before a removal, and the
command says so. A device that joins an account with a device list must use
a version that knows it: the relay serves an unlisted device nothing else.

- **A client without device lists** ignores them. It keeps accepting a
  removed device's envelopes if a relay serves them. In a shared project it
  stops at roster record `05`, with the report that an upgrade is needed.
- **A Stage 1 client** stops at roster record `06` the same way. On its own
  account it stops at list record `04`. It keeps and skips keyring types `0A`
  to `0D` as unknown.
- **Any earlier client** rejects a key bundle that carries a generation, so it
  cannot invite that person until it is upgraded.

### Tests for device removal

- **Device list:** a wrong index, `prev`, signer or account; each record with
  each condition broken; a `02` after a `03`; an unknown type on the account's
  own list and on another account's; a head below the verified one; two
  devices joining at once; a join stopped before its `01`; a list created for
  an account with several certified devices, and with one the relay left out.
- **Manifest and verdicts:** a wrong length, order, repeat and hash; each row
  of both verdict tables; an envelope applied before the removal and missing
  from the manifest, in a project stream and in the keyring; the property
  that honest devices end alike over random sequences of writes, joins,
  removals and retirements, with a hostile removed device and a relay that
  reorders.
- **Device cuts:** a `05` for an account that was never listed, twice, and
  while a cut is missing; an owner's device that learns of a member's removal
  late; a project shared after the removal; a member added after their own
  removal of a device; an envelope of the removed device pushed by a current
  member before and after the `05`; a device key on two lists, before and
  after one of them removes it.
- **Retirement:** by the device itself; attempted for another device; then a
  removal of the retired device.
- **Generations:** a delivery and a recovery copy with each field altered; a
  key that does not match its `key_check`; an attempt abandoned before the
  `04`; an envelope of a lower generation after a higher one; a device that
  writes at the old generation while the `04` is appended; recovery from the
  phrase alone after one and after several generations; a device with no
  delivery.
- **Key bundle:** a generation with a wrong or missing signature; a lower
  generation after a higher one; an invitation sealed to the old key and
  opened after the change.
- **Raises:** `06` with each condition broken; a raise waiting for the
  member's new bundle; a raise begun and then a removal attempted, and the
  reverse; a member whose owner is offline; two accounts changing keys at
  once.
- **Interruption:** a removal and a key change stopped after each request,
  then finished on the same device and on another.
- **Repair:** a relay that lost the device list, a manifest, a device cut and
  keyring records of several generations, repaired by the account's devices
  and by a co-member in either order.

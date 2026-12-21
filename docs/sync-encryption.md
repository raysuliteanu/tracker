# Tracker personal sync encryption, v1

Status: **accepted by the owner 2026-12-15**, as amended after the [architecture review](m2-architecture-review.md). This
specification and the [wire protocol](sync-wire-protocol.md) instantiate
[architecture §§8–9](architecture.md#8-sync). Neither is an independent
security review or authorization to release sync. See the
[Atuin source review](atuin-sync-encryption-review.md) for implementation
lessons on enrollment, recovery, and secret storage.

[Sharing](#sharing) is a **proposed** amendment (2026-12-21, TRK-202), not yet
accepted. It adds to personal sync and changes one existing rule, marked where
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
secret again.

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
header is the account that **owns the stream**; in v1 it is also the signer's
account. A certified device can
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
this table rejected that case; the client never did (TRK-201). What binds an op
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
and accept historical ops under their recorded epoch. V1 has no user-facing
rotation or removal command.

## Account identity and Inbox

Each account has one person ID and one Inbox, recorded in a single type `02`
record. See [ADR 0005](adr/0005-account-identity-and-inbox.md).

- The first device appends the record using its existing local account ID and its
  default Inbox. It must be confirmed in the keyring before any project upload.
- A joining device pulls the keyring before it creates or uploads anything. If
  the record exists, it adopts both IDs. If the keyring has no such record yet,
  it appends its own with the normal keyring append condition.
- A second type `02` record with the same values is harmless. One with different
  values is a keyring error.

After adoption, new ops use the person ID as `ActorId`, and new projects use it
as owner. Existing ops are not rewritten. The joining device emits ordinary
`project.set` ops to set the owner of its existing projects. Until sharing
exists, every historical actor in the account's log is the same person.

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

If the phrase leaks or a device is stolen, v1 cannot revoke access. The answer is
to start over:

1. Sync every device you still trust, then run `tracker sync disable` on each.
2. On one of them, export the log, import it into a new store, and enroll that
   store as a new account with a new phrase.
3. On each other device, start a new store and join with the new phrase.
4. Delete the old account if you run the relay yourself.

History is kept. Whoever holds the old phrase or device can still read everything
that was synced to the old account.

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

Status: **proposed 2026-12-21** (TRK-202), for the owner's acceptance. It
specifies Phase 1 of the [sharing design](2026-12-21-sharing-design.md) under
ADRs [0015](adr/0015-share-codes-identify-people.md),
[0016](adr/0016-owner-signed-roster-and-envelope-authorship.md) and
[0017](adr/0017-one-hybrid-encryption-key-per-account.md). The
[wire protocol](sync-wire-protocol.md#sharing) has the objects and routes.
Everything above stays in force for a project that is not shared. Notation is
as above. Known-answer vectors for every frame in this section are added to
[`frames.json`](../crates/tracker-proto/vectors/frames.json) with the code
(TRK-206), and for the key encapsulation with TRK-204.

### Threat model additions

An **owner** shares a project with **members**. Members are trusted with that
project's content and with nothing else of the owner's.

| Threat | Result |
| --- | --- |
| The relay substitutes a key during an invitation | Detected: the account card must chain to the share code |
| The relay adds an account to a roster, alters or reorders entries | Detected: owner signatures, indexes and the hash chain |
| The relay withholds roster entries or invitations | Possible, as for any record: delay or denial, not disclosure |
| A member writes an op in another person's name | Rejected by every honest client |
| A member changes project settings or membership | Rejected by every honest client; the relay also refuses roster writes |
| A member reads another project of the owner | Not possible: a member holds one project's content keys and op-ID key |
| A member sets a clock ahead within the 24 h limit, or writes any task field | Accepted limit: roles are enforced by honest clients, and the relay cannot read ops |
| A member's device or keyring key is compromised | That person's shared projects are readable, including recorded invitations. Phase 1 has no removal |
| A stranger with a share code and an account on the relay sends a misleading invitation | Possible; discloses nothing. The invitation shows the sender's share code |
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
| Key establishment between people | X-Wing: X25519 with ML-KEM-768 ([FIPS 203](https://csrc.nist.gov/pubs/fips/203/final)), combined as [draft-connolly-cfrg-xwing-kem](https://datatracker.ietf.org/doc/draft-connolly-cfrg-xwing-kem/) specifies (`x-wing` 0.1.1, RustCrypto, on `ml-kem` and `x25519-dalek`; pinned). A published combiner with a security proof and vectors, so nothing is composed here. Portable Rust, including WASM. | **No independent audit** of `x-wing` or `ml-kem`, by their own READMEs. The construction is an Internet-Draft on the independent stream, not an RFC; the crate implements revision 06, whose vectors equal revision 11's. Test with the draft's vectors and NIST's ML-KEM-768 vectors. The independent review must cover this row. |

`alg` is one byte naming the algorithm: `01` is X-Wing as above. Reject any
other value; never fall back. A later algorithm gets a new value and exists
beside this one.

Sizes for `01`: public key 1216 bytes, ciphertext 1120, shared secret 32, seed
32. Use the default decapsulation key, which accepts a low-order X25519 share as
the draft permits; the ML-KEM half still protects the secret. Reject a public
key that the library rejects. Draw the 32-byte seed and the 64 bytes of
encapsulation randomness from the caller's secure source, and wipe seeds,
shared secrets and derived keys after use.

### Account encryption key and card

The first sharing command on any device of an account generates a random
`kem_seed[32]` and appends it to the keyring as type `03` (below), with the
normal append condition. `kem_public` is the X-Wing public key of that seed.
A second type `03` record with the same bytes is harmless; one that differs is
a keyring error.

The device then publishes the **account card**:

```
card     = "tracker/v1/account-card" || sync_account_id[32] || person_id[16]
           || alg[1] || kem_public_len_be[2] || kem_public || device_id[16]
card_sig = Ed25519(device_seed, card)
```

`person_id` is the account's person ID from the type `02` record. To accept a
card for an expected account ID, verify in this order, and stop at the first
failure:

1. `SHA256(account_key) == sync_account_id`, where `account_key` comes with the
   card.
2. The device certificate verifies under `account_key` for that account and
   `device_id`.
3. `card_sig` verifies under the certified device key.
4. `alg` is supported and `kem_public` has its length and is accepted.

A card is immutable in this version. A client that has verified a card for an
account treats a different one as a relay fault.

The **share code** is the text `tracker-share-1-` followed by the lowercase,
unpadded [RFC 4648 base32](https://www.rfc-editor.org/rfc/rfc4648#section-6) of
`sync_account_id[32] || check[2]`, in groups of five characters joined by `-`,
where `check` is the first two bytes of
`SHA256("tracker/v1/share-code" || sync_account_id)`. Accept upper case, and
`-` or ASCII whitespace anywhere after the prefix. Reject an unknown prefix,
a wrong length, a non-alphabet character, nonzero pad bits or a wrong check.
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
| `01` | `account_key[32] \|\| person_id[16]` | The owner. Exactly at index 1 and nowhere else. `SHA256(account_key) == owner_account`. |
| `02` | `account_id[32] \|\| account_key[32] \|\| person_id[16] \|\| epoch_be[4]` | Add a member from this key epoch. `SHA256(account_key) == account_id`. Neither the account nor the person ID is already on the roster, the owner included. `epoch` is the project's latest epoch, at least 1 and not below any earlier entry's. |

Before the first entry, an owner's device appends keyring type `07` for the
project and waits for it to be confirmed, so the owner's other devices know to
read the roster.

A client accepts an entry only if all of these hold: the frame fields match the
roster being read; the index is the next one; `prev` matches; `device` is a
device certified by the owner's account key (the pinned key on the owner's
devices; the key of record `01`, which a member checks against the invitation's
sender, elsewhere); the signature verifies; and the record meets its conditions.
A failure stops the project's stream and is reported as a relay fault. An
**unknown record type also stops it**, with a report that an upgrade is needed:
it is never skipped, because a later version uses a record to remove a member.

A client stores the verified entries with their signatures. It rejects a head
below the one it has verified, as for streams. The owner appends with the
[compare-and-append condition](sync-wire-protocol.md#roster), persists the
proposed entry before sending, and on a lost race refreshes and proposes again.

An account's **membership** of a project is the range of key epochs from its
`02` entry's epoch onward; the owner's starts at epoch 1. Removal, which ends a
range, is not in this version.

### Invitation

The owner's device verifies the invitee's card, appends the roster entry, emits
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

with every epoch from 1 to the latest, in order, names in UTF-8 of at most 200
and 50 characters, and no trailing bytes. `01` is the plaintext version.

Persist the sealed invitation before posting it. Posting it again is not a new
encryption. Inviting a person who is already on the roster seals a new
invitation with a new `invite_id` and adds no roster entry.

The invitee's device accepts an invitation only if, in this order:

1. Lengths and `alg` are valid, and `recipient_account` is its own account.
2. The roster for `(sender_account, project_stream)` verifies, and lists its own
   account with its own account key and person ID.
3. The sender's device is certified by the owner key of that roster, and `sig`
   verifies.
4. Decapsulation and opening succeed and the plaintext is well formed.
5. The last epoch is not below the epoch of its own roster entry.
6. Neither `project_id` nor `project_stream` is already in its keyring or store,
   as its own project or another shared one. This check precedes any keyring
   write, because a second stream for a project is a keyring error that stops
   all sync.

It then appends keyring type `04`, then one type `05` per epoch in order, each
confirmed before the next, and deletes the invitation from the mailbox once all
are confirmed. An interrupted acceptance resumes from the invitation, which is
still in the mailbox. Any failure of steps 1 to 5 is reported and the invitation
is left in place; it never touches the keyring.

### Keyring record types for sharing

| Type | Body | Meaning |
| --- | --- | --- |
| `03` | `alg[1] \|\| kem_seed[32]` | The account's encryption key seed. One per account. |
| `04` | `project_id[16] \|\| project_stream[32] \|\| owner_account[32] \|\| owner_account_key[32] \|\| project_op_id_key[32]` | A project shared with this account. One per project; the project and stream must not appear in any other `01` or `04` record. |
| `05` | `project_id[16] \|\| project_epoch_be[4] \|\| content_key[32]` | A content key of a shared project. Needs its `04`. Epochs are consecutive from 1; one immutable key per epoch. |
| `06` | `project_id[16] \|\| state[1]` | `01` left, `02` rejoined. Needs its `04`. The latest in keyring order decides; with none, the project is joined. |
| `07` | `project_id[16]` | This account's own project has a roster. Needs its `01`. Repeats are harmless. |

The rules for known and unknown types above apply. A 0.2 client skips all five
as unknown and reports that an upgrade may be needed, so it never tries to sync
a stream it cannot address. A device applies a shared project only when its
`04` and every epoch up to the latest it has seen are confirmed, and syncs it
only while its state is joined.

### Authorship

A project is **shared** on a device when its keyring has a `04` or `07` record
for it. For a shared project, `sync_account_id` in the envelope header is the
owning account, the op-ID key is the project's (from `04`, or derived by the
owner), and the check of the signer in
[Envelope and record types](#envelope-and-record-types) is replaced by these
rules, applied in order before the fold:

1. **Signer.** Find the roster account that has a certified device with the
   envelope's `device` ID whose key verifies the envelope signature. Verify
   that device's certificate under the account key in the roster. If there is
   none, refresh the roster once and try again.
2. **Epoch.** `key_epoch` lies within that account's membership.
3. **Actor.** After decrypting: if the signer is a member, the op's actor is
   that member's person ID. If the signer is the owner, the actor is not the
   person ID of any member.
4. **Kind.** If the signer is a member, the op is a task, label or dependency
   op, or a `member.set` whose person is the signer's. The owner may write any
   kind. `member.invite` and project ops are the owner's only.

| Failure | Class |
| --- | --- |
| Rule 1 after a roster refresh; an invalid device certificate | Not authentic: stop the stream, keep the cursor, report a relay fault |
| Rule 2, 3 or 4 | Authentic, not applicable: store the envelope as rejected, advance the cursor, report it |

Each verdict depends only on the envelope, the confirmed keys and the roster,
and a roster only grows in this version, so every device reaches the same one.
For an op of an unknown kind or version, store the signer's account with the op
and apply rule 4 when a later version understands the kind.

When writing, a member's device uses its person ID as actor, seals at the latest
confirmed epoch, and signs with its own device key.

### Kept envelopes and repair

The envelope signature is the only proof of who wrote an op in a shared
project. A device therefore keeps, for every op of a shared project, the exact
envelope it pulled or pushed. It uploads another account's op only as that
envelope, unchanged. It never seals another account's op.

A device of the owner may seal an op of its own account whose envelope it does
not hold, which covers history uploaded before the project was shared. If a
device holds neither a right to seal an op nor its envelope, the op cannot be
uploaded; `sync repair` reports it and continues.

`sync repair` for a shared project follows the
[wire protocol](sync-wire-protocol.md#repair-with-shared-projects). It restores
the roster from the stored signed entries, unchanged, so the hash chain that
other members verified still holds.

### Tests

Add to the tests above: the X-Wing and ML-KEM-768 vectors; a card with each
link of its chain broken; share codes with each kind of error; roster entries
with a wrong index, `prev`, signer, duplicate account, duplicate person ID,
decreasing epoch, a second `01`, and an unknown type; two owner devices racing
to append; an invitation with each field altered, a wrong recipient, a sender
who is not the roster's owner, a project ID already held, and an interrupted
acceptance; a 0.2 keyring reader meeting types `03` to `07`; each authorship
rule broken by a member's device; an unknown op kind from a member, evaluated
after an upgrade; and repair of a shared project by the owner and by a member
in either order.

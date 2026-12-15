# Tracker personal sync encryption, v1

Status: **proposed; owner acceptance required before implementation**. This
specification and the [wire protocol](sync-wire-protocol.md) instantiate
[architecture §§8–9](architecture.md#8-sync). Neither is an independent
security review or authorization to release sync. See the
[Atuin source review](atuin-sync-encryption-review.md) for implementation
lessons on enrollment, recovery, and secret storage.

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
| Signatures | Ed25519 ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032), `ed25519-dalek` 2.x). Established 32-byte public keys, strict verification, and deterministic signing. | [Quarkslab's 2019 review](https://blog.quarkslab.com/security-audit-of-dalek-libraries.html) did substantial curve library work but only a limited review of `ed25519-dalek`. It predates 2.x. Use 2.x rather than the API affected by [RUSTSEC-2022-0093](https://rustsec.org/advisories/RUSTSEC-2022-0093). |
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
account_public   = Ed25519-PublicKey(account_seed)
sync_account_id  = SHA256(account_public)
keyring_stream   = SHA256("tracker/v1/keyring-stream" || sync_account_id)
```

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
not necessarily the historical creator of the CBOR op. A certified device can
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
  The wire `op_id` is `HMAC-SHA256(op_id_key, stream[32] || raw_op_id[16])`
  (full output). It is stable across epochs and devices, but does not reveal
  the UUIDv7 timestamp. After decrypting, verify that the op belongs to the
  project mapped by `stream` and recompute the opaque ID before accepting it.
- **Keyring envelope:** use the account's `keyring_stream`, epoch 0, the
  `keyring_key`, and a random 32-byte record ID as `op_id`. The plaintext is
  exactly `project_id[16] || project_stream[32] || project_epoch_be[4] ||
  content_key[32]`. No names or raw project IDs are exposed to the relay. This
  envelope is the wrapped-key record; do not separately upload a plaintext key
  or encrypt a content key using a project key.

Verify bounded lengths, account membership certificate, and envelope signature
before decrypting; check type, epoch and plaintext bindings before mutating
local state. Missing keys require a keyring refresh, never a trial with another
epoch. Duplicate project ops are no-ops only when their decoded immutable op
matches the existing op; a different op under the same ID is a sync error.

## Derivation vector

For tests only: 32 zero bytes encode as `tracker-v1`, 23 copies of `abandon`,
then `art`. All values below are hex. The project op vector uses a stream of
32 `01` bytes and a raw op ID of 16 `02` bytes.

```text
root            ffa9de990aebede359dc1ef421e13fb9007dd41477f07c7806aefba3bc2b1286
account_seed    02cbe04f0349c8341c2871c04ab23d602bdc1bd3c3b6145259988b20fd71d09a
keyring_key     e8b4e770544607e756b34510092d89212b9f47d609a5c90beed894a806ab46cd
op_id_key       0b3da5932b0fdd731ffba3258d1307aaae1d995b628b0870b2840bde1ffab166
account_public  6303dfdf8e073f7c5bd72cf5b948944ce4767df6db3f16059ffcaa0252ae79ca
sync_account_id 91340b506d6a03ea23a727799734d5bafeb067af404bef036d5711aa36cee027
keyring_stream  b63eacafd3e8ab16fa4f1ac4e9a761a5114ac72a2974c0989d764665df26da02
op_id           58b6047925cccd788ba697b5340bac11f82082e5e34be2de4df31a8380b0b8a1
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

## Local secret handling and recovery

Supply the phrase through protected input, not argv, environment, logs, or
config. Display a generated phrase only at creation, with the loss warning,
before attempting remote registration. Never store phrase text, entropy or the
root. Store only required derived secrets (device seed, keyring key and op-ID
key); sign the device certificate while the account seed is in memory, then
zeroize it. Persist recovery-safe enrollment intent, certificate and keys
before sending requests. An interrupted enrollment must reuse that intent for a
committed or possibly committed registration, not create another account. A
local draft for which phrase display did not finish must not register remotely.
Use secret types with redacted debug output and no general-purpose serialization;
expose raw bytes only at the crypto and credential-storage boundaries.

Use macOS Keychain or Linux Secret Service. On headless systems without the
credential service, use a secret file in an owner-only directory (`0700`),
owner-only regular files (`0600`), atomic writes, and checks against symlinks or
wrong ownership. Concurrent enrollment attempts for the same store must not
clobber credentials or diverge on enrollment intent. Serialize initialization
or resume the intent that was persisted first. A locked or failing credential
store is an error, not a reason to silently downgrade. Persist only wrapped
project keys outside the credential store. Do not include secrets, decrypted ops, raw responses or
credential-store payloads in diagnostics. Disable stops network use and retains
local data and pending work; re-enabling the same account resumes it.

A fresh device with the phrase and relay address can re-enroll and decrypt the
uploaded keyring and history. Before enabling project uploads, check the returned
account and keyring identities against the phrase-derived values and verify the
keyring through the reported head. A confirmed empty keyring is valid for an
account with no keyring records, but is not evidence of recoverable history.
Distinguish that case from an unreachable relay or an identity or keyring
validation failure; never silently replace credentials or reset a cursor to
recover from those errors.

Tests must cover concurrent first enrollment, restarting after a committed
registration whose response was lost, and recovery with an empty keyring,
network failure, a mismatched identity, or an invalid keyring record. Unsynced
local changes cannot be restored from the relay. Losing both the phrase and all
usable device credentials means there is no server-side way to decrypt recovery
data.

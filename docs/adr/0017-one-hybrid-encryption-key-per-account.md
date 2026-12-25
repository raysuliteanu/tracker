# 0017. Give each account one hybrid encryption key, using X-Wing

- Status: accepted
- Date: 2026-12-21
- Deciders: Tracker owner
- See also: [ADR 0020](0020-account-signed-device-list-and-rekey.md) and the
  encryption specification's
  [key bundle after a key change](../sync-encryption.md#the-key-bundle-after-a-key-change),
  which let an account replace this key when it removes a device

## Context

An owner must deliver project keys to a person with whom no secret is shared.
PRD S-8 requires that exchange to be hybrid classical and post-quantum, with no
custom cryptography. [Architecture §9.2](../architecture.md#92-key-hierarchy)
planned to wrap keys to each member **device**. An enrolled device does not
hold the recovery phrase or the account signing seed, and a person's devices
already share secrets through their keyring.

## Decision

Each account has one X-Wing keypair (X25519 with ML-KEM-768). Its 32-byte seed
is random, created by the first sharing command, and stored as a record in the
account's keyring, so all of the person's devices hold it. The public key is
published in an account card signed by a device
([ADR 0015](0015-share-codes-identify-people.md)). An owner encapsulates to it,
derives an AEAD key with HKDF-SHA-256, and seals the invitation with
XChaCha20-Poly1305. The invitee writes the project keys into their own keyring.

The implementation is RustCrypto `x-wing` 0.1.1 on `ml-kem` and `x25519-dalek`,
pinned. Cards and invitations carry an algorithm tag.

## Considered options

### Option A — One key per account, in the keyring — pros / cons

An owner wraps once per person and need not know their devices. A new device
of a member gets shared projects with no action by any owner. Needs no phrase.
One device's compromise exposes the key, which is already true of the keyring
key. No forward secrecy.

### Option B — One key per device — pros / cons

A removed device can be excluded from later deliveries. Every owner must track
every member's devices and wrap again when one is added, and a new device
waits for each owner to come online.

### Option C — Derive the key from the recovery phrase — pros / cons

Nothing to store. Enrolled devices do not keep the root, so enabling sharing
would ask for the phrase again.

### Implementations considered

`libcrux-kem` gives identical bytes but fails `cargo deny` on an unmaintained
dependency, adds 31 lock entries, and its X-Wing wrapper is unverified. Composing
`ml-kem` and `x25519-dalek` by hand would be custom construction.

## Consequences

Nine new crates in `tracker-crypto`, all RustCrypto or dalek; they build for
WebAssembly. Neither `x-wing` nor `ml-kem` has an independent audit, and X-Wing
is an Internet-Draft, so both are items for the independent review (TRK-113).
Device removal in Phase 2 must replace this key along with the keyring key.

## Links

- [Sharing design §6.3, §6.5 and §11](../2026-12-21-sharing-design.md#11-hybrid-kem-crates)
- Since 2026-12-21 the "card" named above is called the **key bundle**. It
  lists one key for each algorithm, so that a changed final version of X-Wing
  can be added beside algorithm `01` without replacing a key. There is still
  one key per account for each algorithm, and this version has one algorithm.
  See the [encryption specification](../sync-encryption.md#account-encryption-key-and-key-bundle).

# 0004. Keep relay identifiers separate from the local op log

- Status: accepted
- Date: 2026-12-14
- Deciders: Tracker owner

## Context

[Architecture §5.1](../architecture.md#51-identities) originally described a
single account identity derived from a recovery phrase and a public envelope
op ID. M0/M1 already store randomly assigned local account and actor IDs, and
journal ops with UUIDv7 IDs. Those ops are immutable, can reference one another,
and must still replay when sync is turned on. A UUIDv7 also reveals when an
offline op was created, not just when its envelope arrived at the relay.

## Decision

Use a separate sync account ID derived from the phrase's account public key.
Authenticate the upload signer with an account-signed device certificate;
keep the historical actor and creator as encrypted data. Use a stable, keyed
opaque op ID scoped to the project stream for relay idempotency. Derive its key
per stream, so one project can later be shared without a key that covers others.
Discover random project stream IDs via the encrypted keyring, not by exposing
local project IDs. No historical op is rewritten. See the
[encryption specification](../sync-encryption.md).

## Considered options

### Option A — Reuse core IDs on the wire

Simpler indexing and debugging. Reusing the local account ID would require
sending an extra identity during recovery or migrating all existing actor and
owner references to the phrase-derived account ID. Exposing the raw op ID
would make the local creation time observable and correlate identical imports
across relay accounts.

### Option B — Separate relay identity and opaque operation IDs

Preserves local history and lets the phrase identify the relay account without
the original store. The relay only sees grouping and arrival metadata. This
adds an op-ID derivation and a keyring mapping, and clients must check that a
decrypted op agrees with its envelope. The upload key vouches for what was
uploaded, not for who authored past local or imported history.

## Consequences

M0/M1 replay and export formats stay unchanged. Client tests need to prove
that two devices derive the same opaque ID, independent uploads deduplicate,
and imported actors and creator IDs survive replication unchanged. Relay
account IDs cannot be used as core actors or owners. Any future transition to
sharing must explicitly map local history to authenticated participants.
[ADR 0005](0005-account-identity-and-inbox.md) defines the shared person ID and
Inbox that joining devices adopt.

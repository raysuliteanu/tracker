# 0016. Keep membership in an owner-signed roster and prove authorship with the envelope signature

- Status: accepted
- Date: 2026-12-21
- Deciders: Tracker owner

## Context

A shared project needs an authority for who its members are, a way for the
relay to grant access without reading content, and a way for every member to
check who wrote each op. Today an op carries an actor that nothing
authenticates, and the envelope signature proves only that a device of the
account uploaded it. [Architecture §9.5](../architecture.md#95-sharing-fit-not-built-in-v1)
sketched membership as reserved op kinds inside the encrypted stream.

## Decision

Each shared project has a **roster stream** on the relay: public, hash-chained
entries signed by the owner's devices and appended with the keyring's
compare-and-append rule. The relay derives access from it. Clients verify it
against the owner's account key.

Authorship is the existing envelope signature. A client applies an op from a
shared project only if the signer is a certified device of a roster account,
the key epoch lies within that account's membership, the op's actor is that
account's person, and the op kind is one that account may write. A device keeps
the envelopes of shared projects, and never signs another person's op again.

## Considered options

### Option A — Roster stream and envelope authorship — pros / cons

One authority, so membership never merges. Reuses envelope signatures,
conditional append and the frame encoders in `tracker-proto`. History uploaded
before sharing already passes. The verdict depends only on the envelope and the
roster, so devices agree. Devices store envelopes of shared projects, repair
must return them unchanged, and the relay sees member account IDs.

### Option B — Membership ops and a signature on every op — pros / cons

Authorship survives export and re-encryption. Membership must be merged like
task data, a new member needs the key to learn they are a member, the relay's
access list is a second unauthenticated copy, and signing needs the device
secret on every local write or leaves history in two formats.

### Option C — MLS (RFC 9420) — pros / cons

Reviewed, with forward secrecy. Assumes ordered delivery and frequently online
devices, hides earlier history from new members, and has no settled
post-quantum suite.

## Consequences

Roles are enforced by honest clients; the relay enforces only access. A member
can still set a clock ahead within the 24-hour limit. Removal becomes a roster
entry and a new epoch. `sync repair` works per stream, and the relay accepts a
roster member's envelope from another member. The `member.set` and
`member.invite` op kinds carry names and history, not authority. The
specification's rule about the signer and an op's clock device is corrected
(TRK-201).

## Links

- [Sharing design §6.4 to §6.6](../2026-12-21-sharing-design.md#64-membership-the-roster)

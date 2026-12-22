# 0015. Identify people by share code, not by email

- Status: accepted
- Date: 2026-12-21
- Deciders: Tracker owner

## Context

To share a project, an owner must name a person and obtain a public key that
really is theirs. The relay is not trusted with content
([threat model](../sync-encryption.md#threat-model)), so a key that the relay
looks up could be the relay's own. [PRD §10.2](../prd.md#102-decided-behavior-for-the-later-release)
said invitations identify the invitee by email, and architecture OPEN-18 asked
whether hosted accounts need a verified email, against PRD S-1 (no email to
enable sync). Self-hosted relays have no mail setup.

## Decision

A person is identified by a **share code**: their sync account ID, which is the
SHA-256 of their account public key ([ADR 0004](0004-sync-identities.md)),
encoded for copying with a version and a checksum. The invitee sends it to the
owner over any channel. The owner's client fetches the invitee's account card
from the relay and accepts it only if it chains to that code: account key, then
device certificate, then card signature. No email address is collected, and
OPEN-18 is resolved as "not required". Email lookup or invite links may be added
later as conveniences on top of this check.

## Considered options

### Option A — Email verified by the relay — pros / cons

Familiar. Needs outbound mail on every relay, gives the relay a link between a
person and their data, contradicts S-1, and still needs a fingerprint check to
stop key substitution.

### Option B — Share code from the invitee — pros / cons

The relay cannot substitute a key, and the channel only has to deliver the code
unmodified, not keep it secret. Works without mail. Reuses the existing account
ID. The invitee acts first, which is less familiar, and must already sync with
the relay.

### Option C — Secret invite link from the owner — pros / cons

No public-key step. Anyone who reads the message, together with the relay
operator, can read the project, and later key deliveries would depend on that
one secret.

## Consequences

Sharing needs a hybrid key exchange to the invitee's key
([ADR 0017](0017-one-hybrid-encryption-key-per-account.md)). A share code is
public, so a stranger on the same relay can send a misleading invitation;
`share accept` shows the sender's code. Display names are chosen by each person
and travel encrypted. PRD §10.2, §10.3 and architecture §8.3 change.

## Links

- [Sharing design §6.3](../2026-12-21-sharing-design.md#63-identity-the-key-bundle)
- Since 2026-12-21 the "account card" named above is called the **key bundle**;
  see the [glossary](../glossary.md).

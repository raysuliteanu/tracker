# Sharing, Phase 3: outline

**Status:** proposed on 2026-12-21, not yet reviewed by the owner. This is an outline to plan from, not a design: each part below needs its own design pass before it is built. Nothing here is built. Tracked as TRK-229.

**Inputs:** [PRD §10.2](prd.md#102-decided-behavior-for-the-later-release), the [sharing design](2026-12-21-sharing-design.md) (§12), the [Phase 2 proposal](2026-12-21-sharing-phase-2-design.md), and what building Phase 1 taught.

## 1. What is left of the PRD

Phase 1 delivered inviting, editing together, assignment and checked authorship, on one relay. Phase 2 proposes removal. The PRD's decided behaviour that remains:

| Part | PRD behaviour |
| --- | --- |
| A. Several relays | A member's own projects stay on the member's own relay or device, never on the owner's |
| B. Private projects | A member can own projects the sharer knows nothing about, and share those in turn |
| C. Standing grants | An owner gives a person access to every project the owner owns, now and later |
| D. Owner transfer | When an owner deletes their account, each shared project passes to a designated member |
| E. Export window | A member who loses access to the owner's relay has a set time to export |
| F. Account deletion on a hosted relay | A hosted user deletes their relay account |

## 2. The order matters, and A comes first

Phase 1 already gives B in the one-relay case: every person owns their own projects, and nothing about one account's projects is visible to another account. What Phase 1 does not give is the two accounts being on different relays. Today both people must use the same relay, because a share code names an account and not a place, and a client talks to one relay.

So A unlocks the rest:

- B in the PRD's sense ("stored on the member's own server") is A.
- D and E are about what happens when the owner's relay stops serving a member, which only becomes a common case once people are on different relays.
- C is independent of relays and could be built at any time after Phase 2, since revoking a grant uses removal.

Recommended order: **A, then C, then D with E, then F.** F is a relay feature with little client design and can move earlier if the hosted service needs it.

## 3. Part A: several relays

**What changes**

- A share code carries where the account's key bundle and mailbox live. The code format has a version prefix for this reason. A new version, `tracker-share-2-`, adds a relay origin; version 1 codes keep meaning "the same relay as mine".
- The client holds a session with each relay that owns a project it has joined, in addition to its own. Enrollment, device certificates and rate limits are per relay; the account key is the same everywhere.
- A joined project's keyring record (type `04`) records the relay that holds the stream. A later record type moves it.
- The store's sync state is already keyed by the owning account; it gains the relay.
- `tracker sync repair --relay` is refused today while a project is shared. With relays recorded per project it can be allowed again for the account's own projects.

**Main questions**

1. Does a member need an account on the owner's relay, or does the owner's relay accept a signed request from an account it has never enrolled? The first reuses everything and needs an invitation to carry a relay invite code where the relay is closed. The second is new relay surface for strangers.
2. Whose relay holds the mailbox: the recipient's (the sender must reach a relay it has no account on) or the sender's (the recipient must be told to look there, which the share code cannot say)? The recipient's is the natural reading of "the share code says where I am".
3. What a relay learns: the owner's relay learns the network address of each member, and the member's relay learns nothing about the shared project. This goes into the privacy page.
4. Trust: a member's client now talks to a relay its owner chose. The threat model already treats every relay as untrusted for content; availability and metadata are what change.

## 4. Part C: standing grants

A standing grant is the owner's instruction to their own devices: "when I create a project, add this person". It needs no new cryptography if it is done by the owner's client, since adding a person is an ordinary invitation.

- The grant is a record in the owner's keyring, so all of the owner's devices act on it.
- Creating a project then writes the roster and posts the invitation without a question. The grantee still accepts, unless a grant acceptance is recorded once on their side; the PRD says "automatically include", so a one-time acceptance of the grant, stored in the grantee's keyring, is the proposal.
- Revoking deletes the grant. Existing memberships stay and are removed one by one, as the PRD says, with Phase 2's removal.
- The PRD's allowance for a member to create private projects needs no mechanism once Part A exists: a person's own projects are their own. The allowance only matters on a relay whose operator limits what accounts may store, which is quota, not sharing.

**Main question:** whether silent acceptance is acceptable when the sender verification rule of Phase 1 exists to stop strangers' invitations. A grant acceptance verified once by share code seems to satisfy it.

## 5. Parts D and E: owner transfer and the export window

Today the roster is signed only by devices of the owner's account, and the owner's account ID is part of every envelope header. Transfer therefore needs:

- a roster record, signed by the old owner, that names the new owner's account and key, after which the new owner's devices sign the roster;
- a decision about the stream: keep it on the old owner's relay account (which is being deleted) or start a new stream under the new owner and carry the history over in kept envelopes. Kept envelopes and repair, built in Phase 1, make the second practical: every member already holds the signed history and can return it unchanged.
- a designated successor, recorded in the roster while the owner is still present, since a deleted account can sign nothing.

The export window is relay policy plus a client notice: the relay keeps serving reads to a member for a set time after access ends, and the client says how long is left. Local copies are never touched, which Phase 1 already guarantees.

**Main questions**

1. Is transfer only on account deletion, or also a command an owner can run at any time? The mechanism is the same.
2. What happens to a project whose owner disappears with no successor named. Today nothing can be added or removed, and everyone keeps reading and writing. Is that acceptable as the permanent answer? The case that matters is an owner who lost the recovery phrase and every device: no transfer signed by the owner can help. One possible way out is for a member to start a new project from their copy of the history and invite the others again (owner, 2026-12-23: raised while reviewing ADR 0019).

## 6. Part F: account deletion on a hosted relay

A signed request from the account deletes its streams, key bundle, mailbox and devices after a delay. For shared projects it is refused or deferred until transfer (Part D) has happened or the owner confirms that members lose the relay copy. Tracked separately as TRK-89.

## 7. What Phase 1 left ready

- Versioned share codes and frames.
- Typed roster and keyring records, with an unknown type stopping the stream and asking for an upgrade.
- Sync state keyed by the owning account.
- Kept envelopes on every member's device, and a repair that returns them unchanged.
- A relay that reports its capabilities in `Info`.

## 8. Decisions for the owner

1. The order in section 2.
2. For several relays: must a member have an account on the owner's relay (section 3, question 1)?
3. For standing grants: a one-time acceptance of the grant, then silent joining of later projects?
4. For transfer: a new stream under the new owner, rebuilt from kept envelopes, or the old stream kept?
5. Whether any part should be dropped or deferred beyond this milestone. Parts D and E carry the most design risk for the least everyday use.

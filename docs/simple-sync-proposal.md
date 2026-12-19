# Tracker — Simple Sync for One Person: Proposal

**Date:** 2026-12-18  
**Status:** Proposal with options, for discussion. Not a decision: an ADR, and changes to the sync specifications, follow once options are chosen.  
**Context:** the M2 manual validation ([`m2-runbook.md`](m2-runbook.md)), [sync guide](sync.md), [self-hosting guide](self-hosting.md), [encryption](sync-encryption.md) and [wire protocol](sync-wire-protocol.md) specifications.

## Why

Setting up sync between two of the owner's own machines for the M2 test took
an evening, mostly on the relay: Docker, Caddy, a private certificate
authority, `/etc/hosts`, and a Docker Desktop setting. The commands on the
devices were simpler but still several steps (`sync enable` with relay and
invite, saving the phrase, `--join` on the next device, `daemon install`
plus the command it prints).

The goal is that one person, at home or travelling over their tailnet, gets
their devices syncing with almost no thought, and can come back later to
change how it is set up. Sharing with other people comes later
([plan](implementation-plan.md), §6) and is out of scope here.

## Goals, non-goals, anti-goals

- **Goals:** a single user needs no setup at all, as today. Syncing a second
  device is a short guided flow, without reading documents. Running the flow
  again shows and changes the current settings. A home network or tailnet
  needs no certificates, reverse proxy or Docker.
- **Non-goals:** sharing between people; a hosted service; Windows (it follows
  M2).
- **Anti-goals:** anything that weakens what the relay or the internet can see
  for relays reached over the public internet; prompts in ordinary commands
  (agents and scripts must never be stopped by one, AC-22); a setup flow that
  hides what it did, so that nothing can be changed or repeated without it.

## Part 1: `tracker setup`

An interactive command, using the `inquire` crate, that walks through the
choices and then runs the same code as the existing commands. It is the one
command that prompts. Without a terminal it prints the equivalent commands
instead of asking, and every choice it offers stays available as a plain
command or flag.

A first run might look like this:

```text
$ tracker setup
Default project for new tasks: Inbox
Sync with your other devices? › Yes
  › Start syncing from this device (first device)
    Add this device to my sync (I have the recovery phrase)
Relay: › http://mac-mini:8080   (found on your tailnet)
Recovery phrase:
  tracker-v1 entire mass spring ...
  Saved it? Store it in a password manager now. › Yes
Keep syncing in the background, also after a restart? › Yes
Done. On your next device, run: tracker setup
```

Running it again shows each current setting as the default answer, so
pressing Enter keeps it. Decisions to make:

- whether it offers things that are not about sync, such as the pager, beyond
  the default project;
- how it finds a relay: typed, picked from tailnet machines (from
  `tailscale status --json`, when Tailscale is installed), or found on the
  home network;
- whether it can also set up the relay (Part 3).

## Part 2: No HTTPS on a private network

### What HTTPS adds

Content is already end-to-end encrypted and signed on the devices, so
neither the relay nor the network can read or change tasks, or add a change
in a device's name. Over a tailnet, WireGuard also encrypts and
authenticates every connection between the machines, so HTTPS adds nothing.

On a home network without a tailnet, HTTPS still hides the relay's session
tokens and traffic metadata (sizes and times) from others on the network. A
stolen token lets its holder download ciphertext and use the account's
quota. It cannot be used to read tasks or add changes, because each change
must carry an enrolled device's signature. Enrollment proofs are bound to
the relay's origin and a one-time challenge, so they cannot be replayed.

### Proposal

Allow `http://` relay origins only for private destinations, keep requiring
HTTPS for everything else, and say what plain HTTP exposes when it is not a
tailnet. Private destinations would be:

| Kind | Examples |
| --- | --- |
| Loopback | `127.0.0.1`, `::1`, `localhost` (already allowed for the connection address) |
| Home networks | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, IPv6 `fc00::/7`, link-local |
| Tailscale | `100.64.0.0/10`, MagicDNS names (`*.ts.net`, and bare machine names) |
| Private names | `*.local`, `*.internal`, `*.home.arpa` |

A bare name like `mac-mini` resolves to whatever the local resolver says, so
the client checks the resolved address, not only the name, before sending
anything over plain HTTP.

Changes needed: the relay origin type accepts these `http://` origins (proofs
already bind the origin, so `http://` and `https://` origins differ); the
HTTPS transport stops treating plain HTTP as loopback-only; the encryption and
wire protocol specifications, and the threat model, say what plain HTTP on a
private network exposes; an ADR records it; the independent review
(M2-G.6) covers it.

A tailnet exit node does not change this: it carries traffic to the
internet, and the relay is a tailnet address that Tailscale reaches directly.

## Part 3: Where the relay runs

The owner wants to decide this later. The options:

| Option | What it buys | What it costs |
| --- | --- | --- |
| **A. A standalone relay** on an always-on machine (a home server, a Mac mini), running `tracker-server` directly as a launchd or systemd service, no Docker | Devices sync whenever the relay machine is up, even if no other device is; it is the existing design, minus the certificate setup | One more thing to install and keep running; still a "server" to think about |
| **B. The relay inside one device's daemon** ("this device keeps the sync data"), chosen in `tracker setup` | Nothing separate to install or run; the simplest to set up | Devices sync only while that device is awake and reachable; the CLI would need the relay code, which the crate rules forbid today (the CLI may depend only on core, store and sync), so the relay's storage would move into a shared crate or the rules change |
| C. Peer to peer: each daemon exchanges ops directly with the others, with no relay | Nothing in the middle at all | A different sync protocol: the current one is built on relay sequence numbers and cursors. Two devices sync only when both are online at once, and a device that is off for a long time catches up only from a peer that is on. Discovery, and keeping several peers consistent, are new work |

Ops already merge in any order (the fold is commutative per field), so C is
possible in principle, but it replaces the M2 protocol rather than extending
it. B is the closest to "peer to peer" that keeps the current protocol: one
peer simply also stores what the others send.

A and B can coexist: B for "just my two machines", with
`tracker sync repair --relay` to move to a standalone relay later.

## Part 4: Adding a device

Today a new device needs the recovery phrase typed or piped in. Two ways to
make that simpler:

- **Keep the phrase, guide it better.** `tracker setup` asks for it with a
  hidden prompt, or reads it from a password manager command it offers to
  remember for that device's setup only. No protocol change.
- **Pair from an existing device.** The new device shows a short code; the
  owner confirms it on a device that is already enrolled; the keys move
  across, encrypted to the new device. Simpler for the owner, but not possible
  with the current design: a device certificate is signed with the account
  key, which comes from the phrase and which enrolled devices deliberately do
  not keep. Pairing needs a new certificate model (for example, devices that
  can certify other devices), which is a security design and review question.
  The phrase stays the way to recover with no device left.

## Suggested order

1. `tracker setup` over the existing commands (Part 1), with the phrase as
   today (Part 4, first way). No protocol change.
2. Plain HTTP on private networks (Part 2): an ADR and specification change,
   then code.
3. Where the relay runs (Part 3), once decided; B would need the crate rule
   question settled first.
4. Pairing (Part 4, second way), with the sharing design, since both change
   who can certify a device.

## Open questions for the owner

- Part 3: standalone relay, relay in a daemon, or both.
- Part 2: whether plain HTTP on a home network without a tailnet should be
  allowed at all, or only over a tailnet.
- Part 1: how much beyond sync belongs in `tracker setup`.
- Part 4: whether pairing is worth a new certificate model before sharing.

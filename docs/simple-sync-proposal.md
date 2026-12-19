# Tracker — Simple Sync for One Person: Proposal

**Date:** 2026-12-18  
**Status:** Proposal with options, for discussion. Not a decision: an ADR, and changes to the sync specifications, follow once options are chosen. Owner's direction so far (2026-12-18): plain HTTP is the user's choice on any private network, not only a tailnet; a standalone `tracker-server` relay is fine; growing from one person to a shared setup must stay as simple and guided as possible (Part 6); prebuilt release binaries are wanted regardless (Part 5).  
**Context:** the M2 manual validation ([`m2-runbook.md`](m2-runbook.md)), [sync guide](../USER_GUIDE.md#9-syncing-your-devices), [self-hosting guide](self-hosting.md), [encryption](sync-encryption.md) and [wire protocol](sync-wire-protocol.md) specifications.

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
  needs no certificates, reverse proxy or Docker. Setting up the relay on
  another machine is one guided command. A setup that starts as one person in
  a home lab can grow into one shared with others without starting over.
- **Non-goals:** designing sharing itself, which is M5 (plan §6); a hosted
  service; Windows (it follows M2).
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

It also asks how to show dates (`date_format`: `YYYY-MM-DD`, `DD-MM-YYYY` or
`MM-DD-YYYY`; owner's request, 2026-12-19). It asks where to keep the configuration and the data, defaulting to the
platform directories in the [user guide](../USER_GUIDE.md#where-files-live). Someone using Linux and
macOS with a dotfile manager can choose `~/.config/tracker` for the
configuration and `~/.local/share/tracker` for the data on both; setup then
writes `data_dir`, and moves an existing store (stopping and restarting the
daemon) if the data directory changes (owner's request, 2026-12-19; ADR 0010).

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
tailnet. On a home network without a tailnet it is the user's choice
(owner's direction): `tracker setup` says once what it leaves exposed and
goes on. Private destinations would be:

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

The owner is fine with a standalone `tracker-server` relay (A), and has not
ruled out the others. The options:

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

## Part 5: Setting up the relay

The hard part of the M2 test was the relay, not the devices. A guided command
on the device, modelled on Rex's `rex server install ssh://USER@HOST`, would
set it up on another machine through the user's own SSH:

```text
$ tracker relay install ssh://ray@mac-mini
Relay address for your devices: http://mac-mini:8080   (tailnet name)
Will run on mac-mini:
  curl -fsSL <release URL> -o ~/.local/bin/tracker-server   [y/N] y
  write ~/Library/LaunchAgents/dev.tracker.server.plist      [y/N] y
  launchctl bootstrap gui/501 ~/Library/LaunchAgents/...     [y/N] y
Checking http://mac-mini:8080/v1/info ... ok
Relay ready. Run `tracker setup` to start syncing with it.
```

Like Rex: it uses the system `ssh`, so the user's keys and config; it shows
each remote command and asks before running it, or runs them all with
`--yes`; running it again is safe and updates the relay; it ends by checking
the relay answers. `tracker setup` can offer it when no relay is configured,
and `tracker relay uninstall` undoes it.

What it needs:

- **A way to get `tracker-server` onto the machine.** Today the only way is
  building from source with Cargo. Decided: prebuilt release binaries of both
  `tracker` and `tracker-server` for macOS and Linux (later Windows), as
  tarballs on each release and installable with `cargo binstall`, whatever
  else is chosen here. The relay install then downloads the server; building
  over SSH (slow, needs Rust there) and the Docker image are not needed for
  it.
- **Service files for the relay**, as `tracker daemon install` writes for the
  daemon: a systemd user unit with lingering, or a launchd agent.
- **The relay's address,** which proofs bind: the tailnet name or private
  address the devices will use, chosen once. Changing it later is a move
  (`tracker sync repair --relay`).
- **A public relay** stays the documented Docker and Caddy path, or a hosted
  service; the guided install is for private networks first.

## Part 6: Growing into sharing

A project that starts as one person's home lab may later be shared with
other people. That cannot be fully automatic, since other people need to
reach the relay and be trusted, but each step should be one guided command
rather than starting over. What this proposal should keep possible:

1. **Same relay, more people.** The relay already supports invite codes;
   turning them on and handing one to a person is a `tracker relay` or
   `tracker setup` step. Who may read which project is the sharing design
   (M5).
2. **Reaching the relay.** People outside the home network need to reach it.
   Two ways that keep the relay private: share the relay machine with their
   tailnet (Tailscale's machine sharing), so plain HTTP stays enough; or move
   to a public HTTPS relay. Moving is `tracker sync repair --relay` on each
   device today. A guided `tracker setup` step could do it, and a signed
   keyring record announcing the new relay could let the other devices follow
   on their own, as long as they can still reach the old relay once.
3. **No dead ends.** Nothing chosen for the home-lab case may need a new
   account or phrase to grow: the relay address can change (repair), plain
   HTTP can become HTTPS (a move), and a relay set up by
   `tracker relay install` is the same `tracker-server` that a shared setup
   uses.

## Suggested order

1. `tracker setup` over the existing commands (Part 1), with the phrase as
   today (Part 4, first way). No protocol change.
2. Plain HTTP on private networks (Part 2): an ADR and specification change,
   then code.
3. Prebuilt `tracker-server` releases, then `tracker relay install` over SSH
   (Part 5), which makes the standalone relay (Part 3, A) the easy path.
4. Moving relays and inviting people as guided steps (Part 6), before or with
   sharing (M5).
5. Pairing (Part 4, second way), with the sharing design, since both change
   who can certify a device.

## Open questions for the owner

- Part 3: whether a relay inside a daemon (B) is wanted at all, now that the
  standalone relay (A) is fine and Part 5 makes it easy to set up.
- Part 1: how much beyond sync belongs in `tracker setup`.
- Part 4: whether pairing is worth a new certificate model before sharing.

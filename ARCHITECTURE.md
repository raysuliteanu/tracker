# Tracker architecture

A short tour of how Tracker is built: the pieces, how a command changes your
tasks, and how your devices sync through a relay without it reading anything.
[docs/architecture.md](docs/architecture.md) is the full technical design, and
the [ADRs](docs/adr/README.md) record the decisions behind it.

## The system at a glance

Each device has the `tracker` command, a local SQLite store and, when sync is
on, a background daemon. Devices never talk to each other directly: they send
encrypted changes to a relay, which stores and forwards them.

```mermaid
flowchart LR
  subgraph mac["Your Mac"]
    cli1["tracker<br/>(commands)"] --> store1[("SQLite store")]
    daemon1["tracker daemon"] --> store1
    cli1 -. "wake" .-> daemon1
  end
  subgraph linux["Your Linux laptop"]
    cli2["tracker<br/>(commands)"] --> store2[("SQLite store")]
    daemon2["tracker daemon"] --> store2
    cli2 -. "wake" .-> daemon2
  end
  subgraph relay["Relay (self-hosted or hosted)"]
    server["tracker-server"] --> db[("SQLite or Postgres:<br/>encrypted changes only")]
  end
  daemon1 <-- "HTTPS: encrypted changes" --> server
  daemon2 <-- "HTTPS: encrypted changes" --> server
```

- **Everything works offline.** Commands read and write the local store only;
  they never wait for the network. Without sync, nothing but the command and
  the store exists.
- **The store is the source of truth on each device.** The daemon is optional:
  it moves changes between the store and the relay.
- **The relay never has keys.** It stores ciphertext grouped into streams, and
  checks only who may write and read them.

## Crates

The workspace is split where a rule needs enforcing, not one crate per concern.

```mermaid
flowchart TD
  cli["tracker-cli<br/>the tracker binary"]
  sync["tracker-sync<br/>sync engine and daemon loop"]
  store["tracker-store<br/>SQLite: log, views, outbox"]
  core["tracker-core<br/>tasks, ops, merge, ranking<br/>no I/O, compiles to WebAssembly"]
  crypto["tracker-crypto<br/>keys, encryption, signatures<br/>no I/O, compiles to WebAssembly"]
  proto["tracker-proto<br/>wire types"]
  server["tracker-server<br/>the relay"]

  cli --> sync
  cli --> store
  cli --> core
  sync --> store
  sync --> core
  sync --> crypto
  sync --> proto
  store --> core
  server --> proto
```

`scripts/check-crate-deps` fails CI if any other workspace dependency appears.
Three rules matter most:

- **`tracker-server` depends only on `tracker-proto`.** It cannot depend on the
  crates that understand tasks or hold keys, so it cannot read your data even
  by mistake.
- **`tracker-core` and `tracker-crypto` do no I/O** and build for
  `wasm32-unknown-unknown`, so the planned web client can share the same task
  rules and cryptography.
- **`tracker-cli` never reaches the network itself.** Sync code lives in
  `tracker-sync` behind the `sync` Cargo feature; a build without it has no
  network or encryption code at all.

## How a command changes your tasks

Every change is an **operation** (an op): an immutable record such as "set the
title of task X", stamped with a hybrid logical clock. The store keeps the log
of ops as the truth, and derives tables of projects and tasks from it.

```mermaid
sequenceDiagram
  participant You
  participant CLI as tracker (CLI)
  participant Core as tracker-core
  participant Store as SQLite store
  participant Daemon as tracker daemon

  You->>CLI: tracker done WRK-3
  CLI->>Store: begin a write transaction
  CLI->>Core: check the change against the current view
  Core-->>CLI: a task.set op
  CLI->>Store: append the op to the log
  CLI->>Store: update the views from the log
  CLI->>Store: queue the op in the outbox
  CLI->>Store: commit (all of it, or none)
  CLI-->>You: done WRK-3
  CLI--)Daemon: wake (if sync is on)
```

- **One transaction.** The op, the updated views and the outbox entry commit
  together, so a crash never leaves a change half-recorded or unsent.
- **One set of merge rules.** The views are always a fold of the log, whether
  an op was made here or arrived from another device, in any order. When two
  devices change the same field, the later change wins and the earlier value
  stays in the history. `tracker admin rebuild` rebuilds the views from the log.

## How devices sync through the relay

The daemon runs per user and per store. A command that changes something wakes
it through a local socket; it also notices changes within a second without one,
and syncs every `sync_poll` (five minutes by default).

```mermaid
sequenceDiagram
  participant CLI as tracker (CLI)
  participant Daemon as tracker daemon
  participant Store as SQLite store
  participant Relay as tracker-server

  CLI->>Daemon: wake <version>
  Daemon-->>CLI: ok (or replace, after an upgrade)
  Daemon->>Relay: POST /v1/challenges, then /v1/sessions (signed)
  Relay-->>Daemon: session token
  Daemon->>Store: read the outbox
  Daemon->>Daemon: encrypt and sign each op (an envelope)
  Daemon->>Relay: POST /v1/streams/{stream}/ops
  Relay-->>Daemon: sequence numbers
  Daemon->>Store: clear the outbox entries
  Daemon->>Relay: GET /v1/streams/{stream}?after={cursor}
  Relay-->>Daemon: envelopes from other devices
  Daemon->>Daemon: verify the signatures, decrypt
  Daemon->>Store: apply the ops through the same fold, advance the cursor
  Daemon->>Store: record the time, or the error
  Note over CLI,Store: Every command reads that record, and prints one warning line while sync fails
```

- **Streams.** Each project is one stream on the relay, and the account has one
  more, the keyring, holding the project keys encrypted. The relay numbers each
  stream's entries; each device keeps a cursor per stream.
- **Idempotent.** A push whose response is lost is sent again with the same
  bytes, and the relay returns the original result. A pull commits a whole page
  or nothing.
- **Repair.** A pull names the last entry the device holds, so a relay restored
  from an old backup is noticed; `tracker sync repair` uploads everything the
  device has.
- **Fallbacks.** `tracker sync now` syncs in the foreground, and waits for a
  sync the daemon is already running. Without a usable socket, a short-lived
  worker syncs after each change.

## What the relay sees

Encryption and signing happen on the device, before anything leaves it.

```mermaid
flowchart LR
  subgraph device["On your device: readable"]
    op["op<br/>task, fields, titles, notes,<br/>labels, project names, clock"]
  end
  subgraph envelope["In transit and on the relay"]
    meta["visible: account, stream ID,<br/>opaque op ID, key epoch,<br/>signing device, size, time"]
    ct["ciphertext: everything else"]
  end
  op -- "encrypt with the project key,<br/>sign with the device key" --> ct
  op -.-> meta
```

The relay can refuse or delay data, and it sees the metadata above. It cannot
read, change, reorder or replay a change without your devices rejecting it.
The [encryption specification](docs/sync-encryption.md#threat-model) and the
[wire protocol](docs/sync-wire-protocol.md) give the exact formats.

## Keys

All keys come from the recovery phrase or are created on a device; none is ever
sent to the relay in readable form.

```mermaid
flowchart TD
  phrase["Recovery phrase<br/>tracker-v1 + 24 words, 256 bits"] -- HKDF --> root["Account root key"]
  root --> signing["Account signing key<br/>(the sync account ID)"]
  root --> keyring["Keyring key<br/>(encrypts the keyring stream)"]
  root --> opid["Op-ID key<br/>(opaque op IDs per stream)"]
  signing -- certifies --> device["Device signing key<br/>(one per device, kept on it)"]
  keyring -- encrypts --> project["Project keys<br/>(random, one per project and epoch)"]
  project -- encrypts --> ops["Ops in that project's stream"]
  device -- signs --> envelopes["Envelopes it uploads"]
```

- **Joining a device** means entering the phrase: the device derives the same
  account keys, enrolls its own signing key with a certificate, then pulls the
  keyring and every project.
- **A device keeps** its signing key, the keyring key and the op-ID key, in the
  operating system's credential store or an owner-only file. It does not keep
  the phrase or the account signing key.
- **The phrase is symmetric:** a 256-bit secret shared only between your own
  devices, which makes enrolling them safe against future quantum computers
  without a key exchange.

## Where things live

| Path | What |
| --- | --- |
| `crates/tracker-core` | Domain types, ops, the fold and merge rules, status transitions, dependencies, recurrence, ranking, dates |
| `crates/tracker-store` | SQLite schema and migrations, the op log, views, outbox, sync state, paths |
| `crates/tracker-crypto` | Recovery phrase, key derivation, encryption, signatures, keyring records |
| `crates/tracker-proto` | Wire types shared by the client and the relay |
| `crates/tracker-sync` | Enrollment, push and pull, repair, the daemon loop, secret storage, the HTTPS transport |
| `crates/tracker-server` | The relay: HTTP API, SQLite and Postgres storage, limits |
| `crates/tracker-cli` | Commands, output, JSON schemas, config, the daemon process and its service files |
| `fuzz/` | Fuzz targets for the envelope, keyring record and phrase decoders |
| `docs/` | The [user guide](USER_GUIDE.md), the technical design, specifications, ADRs and plans |

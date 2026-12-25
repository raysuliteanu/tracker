# Tracker architecture

A short tour of how Tracker is built: the pieces, how a command changes your
tasks, and how your devices sync through a relay without it reading anything.
[docs/architecture.md](docs/architecture.md) is the full technical design, and
the [ADRs](docs/adr/README.md) record the decisions behind it.

## The system at a glance

Each device has the `tracker` command, its terminal UI (`tracker tui`, also
installed as `tracker-tui`), a local SQLite store and, when sync is on, a
background daemon. Devices never talk to each other directly: they send
encrypted changes to a relay, which stores and forwards them.

```mermaid
flowchart LR
  subgraph mac["Your Mac"]
    cli1["tracker<br/>(commands)"] --> store1[("SQLite store")]
    tui1["tracker tui<br/>(terminal UI)"] --> store1
    daemon1["tracker daemon"] --> store1
    cli1 -. "wake" .-> daemon1
    tui1 -. "wake" .-> daemon1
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

- **Everything works offline.** Commands and the TUI read and write the local
  store only; they never wait for the network. Without sync, nothing but the
  command, the TUI and the store exists.
- **The store is the source of truth on each device.** The daemon is optional:
  it moves changes between the store and the relay.
- **The relay never has keys.** It stores ciphertext grouped into streams, and
  checks only who may write and read them.

## Crates

The workspace is split where a rule needs enforcing, not one crate per concern.

```mermaid
flowchart TD
  cli["tracker-cli<br/>the tracker and tracker-tui binaries"]
  tui["tracker-tui<br/>the terminal UI (tui feature)"]
  app["tracker-app<br/>write path, lookup, parsing,<br/>commands shared by front ends"]
  sync["tracker-sync<br/>sync engine and daemon loop"]
  store["tracker-store<br/>SQLite: log, views, outbox"]
  core["tracker-core<br/>tasks, ops, merge, ranking<br/>no I/O, compiles to WebAssembly"]
  crypto["tracker-crypto<br/>keys, encryption, signatures<br/>no I/O, compiles to WebAssembly"]
  proto["tracker-proto<br/>wire types"]
  server["tracker-server<br/>the relay"]

  cli --> tui
  cli --> app
  cli --> sync
  cli --> store
  cli --> core
  tui --> app
  tui --> store
  tui --> core
  app --> store
  app --> core
  sync --> store
  sync --> core
  sync --> crypto
  sync --> proto
  store --> core
  server --> proto
```

`scripts/check-crate-deps` fails CI if any other workspace dependency appears.
These rules matter most:

- **`tracker-server` depends only on `tracker-proto`.** It cannot depend on the
  crates that understand tasks or hold keys, so it cannot read your data even
  by mistake.
- **`tracker-core` and `tracker-crypto` do no I/O** and build for
  `wasm32-unknown-unknown`, so the web client planned for after sharing can share the same task
  rules and cryptography.
- **`tracker-cli` never reaches the network itself.** Sync code lives in
  `tracker-sync` behind the `sync` Cargo feature; a build without it has no
  network or encryption code at all.
- **Front ends share one application layer.** `tracker-app` holds what the CLI
  and the TUI both need: the write path, task and project lookup, date and
  recurrence parsing, and each command's logic, returning data and warnings
  instead of printing. Neither front end has rules of its own.
- **The TUI never depends on the CLI.** The `tracker` binary hosts it behind
  the `tui` feature ([ADR 0012](docs/adr/0012-shared-app-crate-and-hosted-tui.md));
  a build without the feature has no ratatui or crossterm.

## How a command changes your tasks

Every change is an **operation** (an op): an immutable record such as "set the
title of task X", stamped with a hybrid logical clock. The store keeps the log
of ops as the truth, and derives tables of projects and tasks from it.

The CLI and the TUI make changes the same way, through `tracker-app`: `d` on
a task in the TUI makes the same call as `tracker done`.

```mermaid
sequenceDiagram
  participant You
  participant CLI as tracker (CLI or TUI)
  participant App as tracker-app
  participant Core as tracker-core
  participant Store as SQLite store
  participant Daemon as tracker daemon

  You->>CLI: tracker done WRK-3
  CLI->>App: set_status(WRK-3, done)
  App->>Store: begin a write transaction
  App->>Core: check the change against the current view
  Core-->>App: a task.set op
  App->>Store: append the op to the log
  App->>Store: update the views from the log
  App->>Store: queue the op in the outbox
  App->>Store: commit (all of it, or none)
  App--)Daemon: wake, through the binary's after-write hook (if sync is on)
  App-->>CLI: the task, and any warnings
  CLI-->>You: done WRK-3
```

- **One transaction.** The op, the updated views and the outbox entry commit
  together, so a crash never leaves a change half-recorded or unsent.
- **One set of merge rules.** The views are always a fold of the log, whether
  an op was made here or arrived from another device, in any order. When two
  devices change the same field, the later change wins and the earlier value
  stays in the history. `tracker admin rebuild` rebuilds the views from the log.

## How the TUI stays current

The TUI keeps no state of its own beyond what is on screen. It reads the store
when it starts and after each of its own changes. While you are not typing it
asks SQLite every half second whether another connection has committed
(`PRAGMA data_version`); when the CLI, another TUI or the daemon has, it
reloads and keeps the selected task selected.

```mermaid
sequenceDiagram
  participant TUI as tracker tui
  participant Store as SQLite store
  participant Other as tracker (CLI) or daemon

  TUI->>Store: read projects and tasks, remember data_version
  Other->>Store: commit a change
  loop every 500 ms without input
    TUI->>Store: PRAGMA data_version
  end
  Store-->>TUI: changed
  TUI->>Store: read again, keep the selection
```

Forms, prompts and the notes editor collect input before any transaction
starts, so the TUI never holds the store's write lock while you type.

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
  keyring and every project. It also adds itself to the account's device
  list on the relay, signed with the account key.
- **Removing a device** appends an entry to that list, signed with the account
  key, so it needs the phrase; a device can also retire itself. The relay
  then refuses the device, and the other devices accept only the changes it
  had sent. Its keys are not changed: it keeps what it had.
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
| `crates/tracker-app` | The layer front ends share: the write path, lookup, parsing, config, task and project commands, import and export |
| `crates/tracker-tui` | The terminal UI: state and keys, drawing, forms and pop-ups |
| `crates/tracker-cli` | The `tracker` and `tracker-tui` binaries: commands, output, JSON schemas, config editing, the daemon process and its service files |
| `fuzz/` | Fuzz targets for the envelope, keyring record and phrase decoders |
| `docs/` | The [user guide](USER_GUIDE.md), the technical design, specifications, ADRs and plans |

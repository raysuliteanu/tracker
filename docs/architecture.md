# Tracker — Architecture

**Status:** Accepted baseline for M0 to M2, as built (reviewed against the code 2026-12-19), amended by the [ADRs](adr/README.md) and the M2 specifications. [ARCHITECTURE.md](../ARCHITECTURE.md) is a shorter overview with diagrams. Sharing Phase 1 and Phase 2a (removing a member) are built in M4, as the [sharing design](2026-12-21-sharing-design.md), the [removal design](2026-12-21-sharing-phase-2-design.md) and ADRs 0014 to 0017 and 0019 describe; so is Stage 1 of Phase 2b (removing a device, without changing keys), as the [device removal design](2026-12-22-device-removal-design.md) and ADRs 0020 and 0021 describe. The sections below say where these change this baseline. One open item remains, deferred by the owner (OPEN-16). Open questions are marked **[OPEN-n]** and collected in §16.
**Inputs:** [`prd.md`](prd.md), [`product-brief.md`](product-brief.md), [`web-ui-wasm-investigation.md`](web-ui-wasm-investigation.md), and the archived [`old/design-local-first.md`](old/design-local-first.md) (concepts only; the product brief says to start fresh).
**Decision records:** Decisions up to M1 are recorded here. Later changes are recorded as ADRs (`adr` skill) that reference the affected section.
**Language:** Rust. Section 3 records the stack. The [encryption specification](sync-encryption.md) selected the algorithms and libraries that §9 first listed as candidates.
**Scope:** system structure, data and sync design, and the technical decisions needed to start M0 without blocking M1–M5. Detailed crypto specs, the wire protocol, and the UI designs are separate documents (§15).

---

## 1. Drivers

Architecture is shaped by these PRD requirements, in priority order:

| # | Driver | Source |
| --- | --- | --- |
| D1 | Fully offline; every change applies locally first and never needs the network | Goals 4–5, S-3, AC-3, AC-24 |
| D2 | Multi-device merge of offline edits, per-field, no silent loss | S-4, S-5, AC-25 |
| D3 | Server sees only ciphertext plus routing metadata; no keys on the server | S-6, AC-27, §11 |
| D4 | Post-quantum-safe key establishment, standard primitives, independent review before sync ships | S-8, §14 |
| D5 | Sharing (per-project keys, owners, members, standing grants) must fit later with no data-model rework | §10 |
| D6 | Explainable, deterministic "next" ranking | §7, AC-9–AC-12 |
| D7 | Stable, versioned JSON; non-interactive; documented exit codes | AC-21–AC-23 |
| D8 | CLI, then TUI, then sharing, then a browser peer, over one set of rules | §12, web-ui investigation |
| D9 | Sync never blocks or slows local commands | S-12 |
| D10 | Self-hostable server with the same protocol as the hosted one | §11 |

## 2. Principles

1. **The operation log is the source of truth.** Task tables are a materialized view that can be dropped and rebuilt. This is the one decision that cannot be retrofitted, so it is in M0 even though sync is M2.
2. **A pure core.** All task rules (transitions, dependencies, recurrence, ranking, merge) live in a crate with no I/O, no clock, and no filesystem. Time and randomness are passed in.
3. **Everything else is a thin shell.** CLI, TUI, store, sync client, and server call the core. None re-implement a rule.
4. **Encrypt at the envelope.** The op payload is opaque to the log and to the server. Encryption and signing wrap ops at upload and do not change the op itself.
5. **Design for sharing, build for one person.** Keys, ownership, and actor identity exist from M0 with a single owner.
6. **No custom cryptography.** Use reviewed libraries for audited primitives.

## 3. Technology stack

| Concern | Choice | Notes |
| --- | --- | --- |
| Language | Rust (stable, edition 2024), pinned in `rust-toolchain.toml` | Per project convention. |
| Workspace | Cargo workspace; `mise` for non-Rust tooling; `just` for tasks | |
| CLI | `clap` (derive) + `clap_complete` | AC-33. |
| Config | `toml` + `serde`; paths via `directories` | AC-34. |
| Local store | SQLite via `rusqlite` (bundled), WAL mode; raw SQL, no ORM | AC-20. Plain SQLite in v1 (§9.4). |
| IDs | Random 128-bit IDs for tasks and projects; UUIDv7 for ops; CLI shows names such as `TRK-12` and accepts ID prefixes | §5.1, §10. |
| Serialization | `serde`; ops as CBOR (`ciborium`); sync envelope metadata, CLI output, and export as JSON | §5.2, §8.6. |
| JSON schema | `schemars` generates the versioned output schema | AC-21. |
| Server | `axum` + `tokio`; `tower` middleware | |
| Server DB | Postgres for the hosted service; storage trait; self-host also supports SQLite | §8.7. |
| Client HTTP | `ureq` 3 with `rustls` (the `ring` provider) and `rustls-platform-verifier` | Blocking, which suits the CLI and the daemon's single sync loop. Trusts the operating system's certificate authorities. |
| TUI | `ratatui` + `crossterm` | M3. |
| Errors | `thiserror` in libraries; `anyhow` with `.context()` in binaries | |
| Observability | `tracing` (+ `tracing-subscriber`); no OTel in the client | The relay logs to stderr for the platform to collect, one line per request with an ID returned as `X-Request-Id`; IDs shortened and addresses truncated by default ([relay issues](relay-issues.md), [self-hosting](self-hosting.md#logs)). |
| Testing | `proptest`, `insta`, `assert_cmd`, `cargo-fuzz`, `cargo-nextest` | §14. |
| Time | `jiff` for civil dates, recurrence and local display | Dates are timezone-free in v1. |
| Crypto | RustCrypto (`chacha20poly1305`, `hkdf`, `hmac`, `sha2`), `ed25519-dalek`, `bip39`, `getrandom`, `zeroize` | Selected in the [encryption specification](sync-encryption.md#primitives-and-review-evidence); §9.3. |
| Releases | `dist` builds `tracker` and `tracker-server` for macOS and Linux on each version tag; `git-cliff` writes the changelog | [ADR 0011](adr/0011-prebuilt-release-binaries.md). |

## 4. System context and components

```
                      ┌────────────────────────────────────────────┐
                      │                User machine                │
                      │   ┌────────────────────────────────────┐   │
  tracker (CLI) ──┐   │   │ tracker-app (write path, lookup,   │   │
  tracker tui   ──┼──►│   │ parsing, commands; ADR 0012)       │   │
  (tracker-tui)   │   │   └──────┬──────────────────┬──────────┘   │
                  │   │          ▼                  ▼              │
                  │   │   ┌─────────────┐      ┌───────────────┐   │
  sync worker   ──┴──►│   │ tracker-core│◄─────│ tracker-store │   │
                      │   │ (pure rules)│      │ (SQLite)      │   │
                      │   └──────▲──────┘      └───────▲───────┘   │
                      │          │                     │           │
                      │   ┌──────┴──────┐       ┌──────┴────────┐  │
                      │   │tracker-sync │──────►│ tracker-crypto│  │
                      │   │  (client)   │       │   (keys, AEAD)│  │
                      │   └──────┬──────┘       └───────────────┘  │
                      └──────────┼─────────────────────────────────┘
                                 │ HTTPS: encrypted ops only
                      ┌──────────▼─────────┐
                      │   tracker-server   │  stores ciphertext + routing metadata
                      │ (hosted/self-host) │  serves web UI assets (M5)
                      └──────────┬─────────┘
                                 │
                      browser peer (M5): same core compiled to WASM,
                      its own store and keys, enrolled like any device
```

### 4.1 Crates

```
crates/
  tracker-core/     Domain types, ops, fold/materialize, merge rules, transitions,
                    dependencies, recurrence, ranking + explanation. No I/O.
                    Must compile for wasm32-unknown-unknown.
  tracker-proto/    Wire types: envelopes, sync request/response, versioned.
  tracker-crypto/   Key hierarchy, AEAD, signing, KEM, recovery phrase. No I/O.
                    Must compile for wasm32-unknown-unknown.
  tracker-store/    SQLite schema, migrations, op append, materialization,
                    queries, outbox. Native only.
  tracker-sync/     Client sync engine: push/pull, enrollment, retry, state.
  tracker-server/   Server library + binary.
  tracker-app/      Application layer front ends share: write path, name and
                    project lookup, parsing, front-end config (ADR 0012).
  tracker-cli/      Binaries `tracker` and `tracker-tui`. Commands, output
                    rendering, exit codes; hosts the TUI (`tui` feature).
  tracker-tui/      (M3) ratatui front end, a library.
  tracker-web/      (M5) browser peer; deferred.
```

Dependency rules (enforced in CI by `scripts/check-crate-deps`):

- `tracker-core` and `tracker-crypto` depend on no other workspace crate (`tracker-core` may not depend on `tracker-crypto` or vice versa).
- `tracker-store` depends on `tracker-core`.
- `tracker-sync` depends on core, store, crypto, proto.
- `tracker-server` depends on proto only. It never depends on core or crypto, so it structurally cannot read content. It verifies signatures with `ed25519-dalek` directly, over the public byte frames that `tracker-proto` encodes for both sides.
- `tracker-app` depends on core and store.
- Front ends depend on core, store, sync, and app; never on each other, except that the `tracker` binary crate hosts `tracker-tui` ([ADR 0012](adr/0012-shared-app-crate-and-hosted-tui.md)). `tracker-tui` never depends on `tracker-cli`.

This is more crates than the minimum. The web investigation asks for portability, not a crate per concern; the splits here are the ones that carry a rule (WASM-clean, server cannot read content, no I/O in core). If M0 feels heavy, `tracker-proto` can start as a module of `tracker-sync` and move out at M2.

### 4.2 Processes

| Process | Lifetime | Role |
| --- | --- | --- |
| `tracker <cmd>` | Short-lived | Opens the store, applies one command, prints, exits. |
| `tracker tui`, `tracker-tui` (M3) | Interactive | Same store, through `tracker-app`; reloads when `PRAGMA data_version` shows another connection committed. |
| `tracker daemon` | Long-lived, per user | Background sync (§8.5). Optional for local use; the CLI never requires it. |
| `tracker-server` | Long-lived | Stores and relays encrypted ops. |

There is no local HTTP API in v1 (PRD §12.4). The CLI and TUI link `tracker-app`, and through it the core and store, directly.

## 5. Data model

### 5.1 Identities

| Name | What it is |
| --- | --- |
| `AccountId` | Random 128-bit local account ID, generated at first run. A device that joins a sync account adopts that account's shared person ID ([ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md)). The M2 protocol separates this ID from the phrase-derived relay account ID ([ADR 0004](adr/0004-sync-identities.md)). |
| `DeviceId` | Random 128-bit ID per device; a sync device registers a signing keypair for this ID. |
| `ActorId` | The person an op is attributed to, carried on every op. The local CLI uses its `AccountId` for new ops. A store that joins a sync account replaces its former local ID with the account's person ID as the actor of the ops it holds, once, before its first push; an op that has been pushed is never rewritten ([ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md)). |
| `ProjectId`, `TaskId` | Random 128-bit. **Not UUIDv7:** time-ordered IDs share their leading characters, so the short prefixes the CLI displays would be useless. Creation time is stored as a field. Newtypes in Rust. People see names such as `TRK-12`, which are stored fields and not identities ([ADR 0007](adr/0007-task-names.md)). |
| `OpId` | UUIDv7 (never typed by users; time order helps storage locality). |

All IDs and enums are newtypes or enums in `tracker-core`.

### 5.2 Operations

An op is an immutable fact. The unit of sync and the activity log.

```
Op {
  id:        OpId           // UUIDv7
  device:    DeviceId
  actor:     ActorId
  hlc:       Hlc            // hybrid logical clock (§6.1)
  project:   ProjectId      // the stream this op belongs to
  kind:      OpKind         // enum, versioned
  kind_ver:  u16
  body:      bytes          // typed per kind, opaque to store and server
}
```

Op kinds (initial set):

| Kind | Effect |
| --- | --- |
| `project.create` / `project.set` | Name, ranking mode, archived flag, owner. |
| `task.create` | Task ID, initial field values. |
| `task.set` | One or more fields: title, notes, status, due, priority, assignee, recurrence, explicit position. Each field is an independent register (§6.2). |
| `task.label` | Add or remove a label (set semantics, §6.3). |
| `dep.add` / `dep.remove` | Dependency edge. |
| `member.set`, `member.invite`, `member.remove` | Sharing (M4): a person's display name in a project, and the records that the owner invited or removed someone. They carry no authority; membership is the roster (§9.5). |
| `grant.*`, `key.*` | Reserved for later sharing phases. Not emitted. |

Rules:

- An op that changes status, completion time, or the recurrence chain carries the data it needs. Folds never read the clock.
- `kind_ver` is honored forever. Unknown kinds or versions are stored, synced, and skipped in the fold, not dropped. Older clients keep working with newer ones, with a warning, until upgrade. A supported op whose body does not decode is also kept and skipped; `import` and `admin rebuild` report how many were skipped. A new field or enum value in a body requires a new `kind_ver`.
- `task.set` may carry several fields. The merge is still per field. From version 3 an unchanged field is absent and null clears a field; versions 1 and 2 wrote null for both (ADR 0013). A status change writes status, start and completion time together.

### 5.3 Local store (SQLite)

Two groups of tables, kept apart:

1. **Log tables (authoritative):** `ops` (above, plus `received_at`, `origin`), `device`, `account`, and `outbox` (op IDs not yet acknowledged by the server, with their sealed envelopes).
2. **Sync tables:** `sync_enrollment` (relay and enrollment state), `sync_streams` (per-stream cursors), `sync_keyring` (keyring records; the project keys inside stay encrypted), `sync_status` (last success, last error), `sync_quarantine` and `accepted_future` (ops from clocks too far ahead, §6.1), and `sync_rejected` (records kept but not applied). For sharing (schema version 21): `sync_shared_projects` (the keyring's shared projects, own and joined, with the owning account), `sync_roster_entries` and `sync_roster_members` (each verified roster and its members) with `sync_roster_proposals`, `sync_kept_envelopes` and `sync_signers` (the envelope and the signing account and device of ops), `sync_key_bundles`, `sync_key_bundle_keys` and `sync_devices` (other accounts' verified key bundles and devices), `sync_outgoing_invitations` and `sync_incoming_invitations`, and `project_aliases` (local keys for shared projects). For removing a member (schema version 22; version 23 folds the log again for `member.remove`): `sync_roster_removals`, `sync_roster_added_again` and `sync_roster_cuts` (roster entries that remove an account, add one again or cut an epoch), `sync_cut_digests` (verified cut manifests), `sync_removal_reports` (removals of this account already reported), `sync_outgoing_removals` and `sync_outgoing_key_updates` (an owner's removal in progress and the key updates it sealed), and `sync_cut_rejected` (applied ops that a cut rejected; the append-only log keeps them, and the fold, the activity log, export and the outbox leave them out). Version 23 also adds the `removed` column of `people`. For removing a device (schema version 24): `sync_device_lists` and `sync_device_list_entries` (each verified device list, with its account key, and its entries) with `sync_device_list_proposals`, `sync_device_manifest_digests` (verified device manifests), `sync_device_removal_reports` (this device's removal, once reported), `sync_device_change_intents` (a removal or retirement in progress), `sync_device_names` (names from the keyring), and `sync_roster_device_cuts` and `sync_device_cut_digests` (device cuts on rosters and their verified manifests). Version 25 adds `sync_envelope_digests` (the signing device and digest of each envelope committed or pushed, from which a manifest is built) and `sync_envelope_digest_reads` (the one-time read of the streams an earlier version pulled); version 26 adds `sync_own_envelopes` (the envelope that each op applied in an own stream that is not shared came in, so that a removal can judge it again). Device secrets, content keys and the encryption seed are not in the database (§9.4).
3. **View tables (derived, droppable):** `projects`, `tasks` (with, from schema version 27, each task's `creator`: the actor of its first `task.create` in fold order), `task_labels`, `task_deps`, `field_meta` (the winning `(hlc, device)` and the superseded values for each field), `former_names` (keys and numbers that still resolve, ADR 0007), the search index (FTS5, `task_fts`), `op_entities` (the projects and tasks that each op affects), and `people` and `person_meta` (what a project's ops say about each person, rewritten with the project).

A local command runs in **one transaction**: validate against the view, append the op, apply it to the view, append an outbox row. Either all happen or none, so a change and its outbound operation are durable together (web-ui investigation §2). `tracker admin rebuild` drops the view tables and replays `ops` in order; a test proves it matches the incremental result.

The view is updated by folding part of the log again. Tasks are linked when one op names both, as dependencies and recurrence do. A commit finds the group linked to its ops through `op_entities`, folds all of that group's ops, and replaces its rows. This gives the same result for ops that arrive late as for new ones, with one set of merge rules, and it does not read the rest of the log. The whole log is folded only by `import`, `admin rebuild` and a schema upgrade, so a change to the fold's result needs a new schema version.

Concurrency: SQLite WAL, `busy_timeout`, short transactions. CLI, TUI, and the sync worker can all use the file at once. The TUI detects changes through `PRAGMA data_version` polling.

SQL schema is separate from the JSON output schema, export format, and sync protocol. Each has its own version.

### 5.4 Activity log

The activity log is a query over `ops` for a project, plus `field_meta` for superseded values. No separate table is written. It is therefore automatically complete for the project's life (PRD §10.2), carries actor identity, and preserves losing values (S-5).

## 6. Merge

### 6.1 Clock

Hybrid logical clock `(wall_ms, counter, device_id)`.

- **Why:** the PRD says "newest timestamp wins, device ID tie-break." A plain wall clock lets a device with a wrong clock override everything forever. An HLC follows wall time but never moves backward and absorbs remote times, so ordering is total and monotonic per device.
- Total order is `(wall_ms, counter, device_id)`. It is compared in the fold; never wall time alone.
- Clock skew bound: the sync client rejects remote ops with an HLC more than a configured limit (24 h) ahead of local time, so one broken clock cannot win every future conflict. Rejected ops are kept in quarantine, retried as local time catches up, and surfaced in `sync status`; the user can accept them explicitly.

### 6.2 Per-field registers

Each task field is a last-writer-wins register ordered by HLC. A losing value moves to `field_meta` and is reachable through the activity log.

- **Status** is one register. The local command validates transitions (§6.2 of the PRD) against local state. Two devices can concurrently produce a combination that is invalid on one device (for example, cancel and start); the merge takes the later status without re-validating. Folds never reject an op for transition rules, or devices would diverge.
- **Notes** are a single register in v1. Concurrent note edits lose one version into the activity log. Text merge is not planned for v1.
- **Explicit position** is a register holding a fractional index string; ties on equal keys break by `TaskId`. The position lives on the task, so a reorder is a one-field write that fits per-field merge. Concurrent moves into the same gap tie-break by `TaskId` and never lose tasks. Keys can grow long under repeated insertion between the same neighbours, so the client re-spaces a project's keys occasionally (as ordinary `task.set` ops).

### 6.3 Sets and edges

- **Labels:** add-wins set (an add with a later or concurrent HLC beats a remove). Concurrent add/remove resolves to present.
- **Dependencies:** add-wins edge set within a project.
- **Cycles from concurrent adds.** The local command rejects a cycle (AC-17). Two devices can each add one edge of a cycle offline. The fold detects a cycle when applying an edge and **deactivates the edge with the highest HLC in the cycle**. The edge stays in the log; the activity log and `tracker dep list` show it as "dropped to resolve a cycle." The rule is deterministic, so every device converges.
- **Ops are project-scoped.** A fold ignores any task op whose project differs from the task's project. The first create decides a task's project.
- **Cross-project edges** are impossible by construction: `dep.add` is a project-scoped op, and a fold ignores an edge whose endpoints are not both in its project.

### 6.4 Recurrence under concurrency

If two devices complete the same recurring task offline, each would create a next occurrence, violating AC-18 ("exactly one").

- The next occurrence has a **deterministic `TaskId`** derived from `(parent TaskId, occurrence due date)`. Completions that calculate the same date produce the same ID, so their create ops merge into one task. The first create sets the initial values. Later creates of the same task are recorded as superseded and never undo an explicit change, and removing an initial label removes it from every create.
- `done` on the parent records `occurrence_created = <child id>`. If devices calculate different dates, the parent's winning link selects the successor using the normal HLC and op-ID order. Replay presents any open child linked only by a superseded value as cancelled. If that child was already completed, replay follows its own successors and cancels the open one, so only one chain continues. It keeps the child's edits and log intact, and does not change an already completed child.
- Reopening and completing a parent reuses its recorded successor rather than scheduling a second one.

### 6.5 Delete and archive

No hard delete. Projects archive. Tasks end as `done` or `cancelled`. This avoids tombstone resurrection problems. There is no purge or delete in v1. A synced hard delete needs tombstones and server garbage collection, and conflicts with the activity-log guarantees; it is a later design pass.

### 6.6 Moving tasks

A task never changes project in place, because each project is its own encrypted stream. `tracker move` creates a copy with a deterministic `TaskId` in the target project and cancels the original ([ADR 0006](adr/0006-move-tasks-by-copy.md)).

### 6.7 Convergence property

For any set of ops, any application order yields identical view tables. Tested with proptest (§14). The fold is deterministic, uses no clock or randomness, and depends only on op content and HLC order.

## 7. Next list and ranking

Ranking is a pure function in `tracker-core`: `rank(view, now: Date, filter) -> Vec<RankedTask>`. It reads no clock.

- **Eligibility:** pending or active (PRD §7.1), and not assigned to another person unless the caller asks for everyone (`Assignees` in `RankFilter`). Blocked is derived: any dependency in pending, active, or waiting. Cancelled and done dependencies do not block.
- **Computed score:** a sum of named factors, each a small integer or bounded value, so the explanation is the list itself:

  | Factor | Contribution (initial weights; tunable via tests, not user config in v1) |
  | --- | --- |
  | Due | Overdue and due-today highest, then decays over days until the due date is far; none = 0 |
  | Priority | high > medium > low > none |
  | Active over pending | fixed bonus |
  | Blocked | large penalty, enough to rank below all unblocked tasks |
  | Age | tie-break only: oldest `created` first, then lowest task number |

- **Explicit mode:** the project's tasks sorted by position. Cross-project merge maps position `i` of `n` to a score in the computed range, where position 1 is the top (PRD §7.3). Positions are counted over the tasks the viewer is eligible to see (sharing design §6.8), so another person's tasks in a shared project never move mine. The mapping is one function and is documented.
- **Explanation:** the same function returns `Vec<Factor { name, value, contribution }>`. `--explain` renders it. There is no separate "explain" code path, so the explanation cannot disagree with the order.
- **Time:** "today" is passed in by the caller using the local civil date. Due dates are plain dates, so there is no timezone handling in the core.
- **Performance:** ranking runs over the open-task set in memory loaded by one query. At personal scale (thousands of open tasks) this is well under any interactive threshold. No incremental ranking structure is planned. The ranking is not stored.

Golden fixtures for ranking are shared by the native and WASM builds (§12).

## 8. Sync

### 8.1 Model

Sync is replication of encrypted ops. The server is an append-only relay of opaque envelopes grouped into **streams**. It checks authorization and envelope signatures, but does not merge, validate, or interpret the encrypted ops.

- **One stream per project**, plus one **keyring stream** per account (holds wrapped project keys; §9). Per-project streams are what make sharing a matter of key distribution instead of a data migration.
- A shared project also has a **roster stream**: public entries signed by the owner's devices that list the member accounts. The relay grants those accounts access to the project stream; clients verify the roster themselves ([ADR 0016](adr/0016-owner-signed-roster-and-envelope-authorship.md)). Each account also has a **mailbox** where an owner leaves a sealed invitation.
- The server assigns each envelope in a stream a monotonic **sequence number**. Clients keep one cursor per stream.
- **Push:** the client uploads outbox envelopes. The server appends and returns assigned sequence numbers. Uploads are idempotent by opaque envelope op ID ([ADR 0004](adr/0004-sync-identities.md)).
- **Pull:** the client asks for envelopes after its cursor, in order, and applies them via the fold. It also names the last entry it holds, so a relay restored from a backup is detected ([repair](sync-wire-protocol.md#relay-restore-and-repair)).
- Merge is entirely client side. Order of arrival does not matter (§6.7).

### 8.2 Envelope

```
Envelope {
  stream:     StreamId
  v:          version
  op_id:      opaque ID     // not the raw UUIDv7 from the log
  key_epoch:  u32           // which key encrypted this
  device:     DeviceId      // upload signer, not necessarily the op's creator
  sig:        Signature     // covers the account, envelope metadata and ciphertext
  ciphertext: bytes         // nonce and AEAD output, with envelope metadata authenticated
}
```

Visible to the server: stream ID, opaque op ID, key epoch, upload signer, sizes, arrival time. Not visible: raw op ID, kind, fields, titles, notes, labels, project names, actor, HLC. See the [encryption specification](sync-encryption.md#envelope-and-record-types) for the exact frames.

Because signing and encryption wrap the stored op bytes, history created in M0 (before sync exists) is uploaded at first enable with no format change. M0 ops are never "retrofitted."

### 8.3 Authentication to the server

A device holds a keypair enrolled to the account. Requests are signed (or use a short-lived token obtained by signing a server challenge). The server tracks the phrase-derived sync account ID `-> {device public keys, stream IDs, quotas, optional email}`.

**Hosted-service access control (decided).** The hosted service launches as an invited alpha/beta. Creating an account requires an **invite code**, usually delivered by email; the server enforces an allowlist or code redemption, plus per-IP rate limits and per-account storage and op-rate quotas. Self-hosted servers can disable invite codes. Invite codes gate hosted account creation only; they do not change the key model.

**Email.** Resolved 2026-12-21: no email is required. Sharing identifies people by share code ([ADR 0015](adr/0015-share-codes-identify-people.md)), so S-1 stands. The earlier discussion is kept for the record. The PRD (S-1, §11) says enabling sync requires no email. The owner leaned toward requiring a verified email for hosted accounts, because sharing was to be by email invitation. Architecturally either works: the relay account is identified by its phrase-derived ID, and email is an optional server-visible attribute bound to it, so requiring it later adds a verification step without changing keys, streams, or ops. Trade-off: required email makes account recovery of the *login* easier and supports invites, but gives the server a link between a person and their encrypted data, a privacy cost the PRD currently avoids. Email does not by itself make atproto easier; atproto would replace or complement email as an identity (DID/handle) at the sharing phase (PRD §10.3), and the design keeps `ActorId` and `AccountId` abstract so that is possible.

### 8.4 Enrollment

- **New account:** generate the recovery phrase, derive account keys (§9.2), register the first device, create the keyring stream, upload history. The CLI shows the phrase once with the loss warning (S-7).
- **Join:** enter the phrase on the new device; derive the same account keys; register the device; pull the keyring; adopt the account's person ID and Inbox, and, in the same transaction and before the first push, replace the former local ID with the person ID as the actor of every op the store holds ([ADR 0022](adr/0022-restamp-the-actor-when-a-store-joins-an-account.md)); push; then pull each project stream. The join refuses to restamp an op that may already have been sent. A device that joins again as a new device already has the person ID and restamps nothing.
- **Disable:** stop all network activity. Local data and pending outbox stay (AC-31).

### 8.5 Automatic sync: the daemon

S-9 asks for sync after local changes, on reconnect, and periodically, while the CLI is a short-lived process.

**Decision: a per-user background daemon (`tracker daemon`) performs sync.** Reasoning, drawing on Atuin's experience:

- Atuin originally synced from a forked process after a command ran, throttled by elapsed time, to avoid operating a daemon. Its stated reasons for adding a daemon (PR #2006, 2024) were: sync not driven by shell usage, so machines are current before first use; keeping database writes off the hot path; and flexibility for later features such as an in-memory search index. Its later work added autostart, pidfile and locking, version-mismatch detection and restart, and `start/status/stop/restart` subcommands.
- That matches S-9 directly. A forked, usage-driven sync cannot do "periodic in the background" or "on reconnect" when no command is running.
- Not all of Atuin's motives apply. Our writes go to a local SQLite file in a short transaction and are not on a hot path, so we do not route writes through the daemon.

Design:

1. **The store is the coordination point, not the daemon.** The CLI and TUI write to SQLite directly, in one transaction with the outbox row (§5.3). They work identically whether or not the daemon runs (D1, D9).
2. **The daemon pushes the outbox, pulls streams, and applies them through the same fold.** After a pull it must update every view derived from the log (Atuin had a bug where only one record type was rematerialized after sync; ours has one fold, and a test covers it).
3. **Wake-ups:** a local IPC (Unix domain socket, `<database>.daemon.sock`) lets the CLI nudge the daemon after a write so sync starts at once. The daemon also checks the store for changes every second, so a missed nudge only delays sync. A periodic timer (`sync_poll`, five minutes by default) covers reconnecting after the network returns; there are no network-change events.
4. **Lifecycle:** while sync is enabled, a command that writes starts the daemon if it is not running, without waiting for it (a lock file holding its PID, `<database>.daemon-lock`, keeps it to one per store); `TRACKER_DAEMON=off` prevents that. The daemon stops by itself when sync is disabled. Optional `tracker daemon install` writes a launchd agent or systemd user unit. The TUI does not run the sync loop itself (M3 design, non-goals): its writes wake or start the daemon exactly as the CLI's do, through the after-write hook the `tracker` binary registers with `tracker-app`; from `tracker-tui`, the daemon is started as the `tracker` binary beside it.
5. **Version skew:** the CLI sends `wake <version>`; a daemon of another version answers `replace`, stops, and a new one starts (Atuin lesson).
6. **Subcommands:** `tracker daemon start|stop|status|restart|install`.
7. **Fallback:** if the daemon cannot run (restricted environment, no IPC), `tracker sync now` still works in the foreground, and the CLI may spawn a short-lived detached worker after writes.

Failure handling: the daemon records `last_error` and `last_success` in `sync_status`; the pending count is the outbox. Each command reads that row and prints one stderr warning line while failing (AC-29, S-12). The command's own path never does network I/O.

Cost accepted: a long-lived process to package, supervise, upgrade, and test, and one more thing to explain to users. Windows needs a different IPC (named pipes) and service model, which fits the "Windows follows" plan.

### 8.6 Protocol shape

HTTPS, JSON envelopes with encrypted CBOR ops (§5.2), versioned in the path (`/v1`). See the [wire protocol](sync-wire-protocol.md) for authentication, endpoints and sequence semantics. Polling with backoff is sufficient for M2.

### 8.7 Server

- Stores envelopes and account/device/stream metadata. No decryption keys, no plaintext, no content-aware code (crate rule, §4.1).
- Same binary and protocol serve hosted and self-hosted. "Self-hosted" means the user runs the sync server and the web server (which serves the M5 web UI) themselves; local devices always use SQLite regardless.
- **Hosted:** Postgres. The service is expected to run on a platform such as Fly.io, so the server is stateless apart from the database and can scale horizontally. Per-stream sequence numbers are assigned in the database, not in process memory. Scale is unknown and depends on adoption, so no scale-specific design is made now.
- **Self-host:** the server's storage need is small (append-only envelopes with a per-stream sequence, plus account and device records), so it sits behind a storage trait. Self-hosters can choose SQLite (a single binary with no database to run) or Postgres. The cost is two backends to test, against a small storage surface.
- Serves the web UI static assets in M5 (web-ui investigation, Option A).
- Telemetry: the client sends anonymous aggregated counters only after opt-in, to an endpoint distinct from sync, with no task content. Event list is defined with the telemetry spec.

## 9. Security and cryptography

> **This section states structure and candidates.** See the [encryption specification](sync-encryption.md) for the concrete choices and audit evidence. The independent review required by PRD §14 remains a separate release gate.

### 9.1 Threat model (initial)

In scope: an honest-but-curious or compromised server or database; network attackers; stolen server backups; tampered, replayed, reordered, or wrong-key envelopes; a lost device (before and after removal). Out of scope for v1: a compromised client device or OS; malicious modified app code for the browser peer (called out in the web investigation); traffic analysis beyond coarse metadata.

### 9.2 Key hierarchy

```
Recovery phrase (high-entropy, e.g. 256-bit, human-encoded)
   └─ HKDF ─► Account root key
                ├─► Account signing keypair   (→ sync account ID)
                ├─► Keyring encryption key    (encrypts the keyring stream)
                ├─► Op-ID key                 (→ one key per project stream)
                └─► (reserved) key-wrapping keys

Per device:    device signing keypair
Per account:   hybrid encryption keypair for sharing (X-Wing); its random
               seed is a keyring record, not derived from the phrase (ADR 0017)
Per project:   random 256-bit content key, one per key epoch
```

- **Why the phrase is symmetric:** a 256-bit secret from the phrase makes enrollment of the user's own devices post-quantum-safe by construction, with no public-key exchange. The hybrid KEM is needed where the secret cannot be shared in advance: sharing with other people (built in M4), and optionally device-to-device enrollment without typing the phrase.
- **Project content keys** are random, stored wrapped under the keyring key (owner's devices). For sharing they are sealed to each member's account encryption key with the hybrid KEM, and the member's device writes them into that member's own keyring ([ADR 0017](adr/0017-one-hybrid-encryption-key-per-account.md)).
- **Rotation:** removing a member creates a new key epoch. New ops use the new epoch; old ops stay readable with old epoch keys. A removed member keeps what they received (PRD §10.2).

### 9.3 Primitives

Selected in the [encryption specification](sync-encryption.md#primitives-and-review-evidence), which records the rationale and review evidence for each:

| Need | Selection |
| --- | --- |
| AEAD | XChaCha20-Poly1305 (`chacha20poly1305`, RustCrypto) |
| Signatures | Ed25519 (`ed25519-dalek` 3.x); S-8 requires post-quantum safety for key establishment only |
| KDF, hashing, opaque IDs | HKDF-SHA-256, HMAC-SHA-256, SHA-256 (`hkdf`, `hmac`, `sha2`) |
| Phrase encoding | BIP-39 English, 24 words, as entropy (`bip39`), prefixed `tracker-v1` |
| Randomness | OS CSPRNG (`getrandom`), including its `wasm32` support via browser `crypto.getRandomValues` |
| KEM (hybrid), sharing only | X-Wing: X25519 + ML-KEM-768 (`x-wing`, RustCrypto), pinned. No independent audit yet, and X-Wing is an Internet-Draft; see the [sharing design](2026-12-21-sharing-design.md#11-hybrid-kem-crates) |

Rules: no custom constructions; versioned key and envelope formats; constant-time comparisons through the libraries; secrets wrapped in `zeroize`-aware types.

### 9.4 Local key storage

Key storage sits behind a small interface, so other secret managers can be added later. The device's signing seed and derived sync keys (never the account seed or phrase) live in the Secret Service on Linux, with a restricted-permission file for headless hosts. On macOS the file is the default and the Keychain a choice, because the Keychain prompts each rebuilt binary ([ADR 0008](adr/0008-macos-secret-file-default.md)). The local store is a SQLite file, not encrypted at rest in v1.

SQLite itself has no built-in encryption (the official encryption extension is a paid product). The usual open-source route is SQLCipher (AES-256, page level), which `rusqlite` supports through the `bundled-sqlcipher` feature. Trade-offs that lead to deferring it:

- The database key must live somewhere. If it sits in the OS keychain, protection is against someone who copies the file without the login session; full-disk encryption (FileVault, LUKS) gives most of that already.
- Build cost: SQLCipher needs a crypto backend (OpenSSL or vendored), which complicates Windows and cross builds. The WASM build uses a different backend.
- It is a different SQLite build to track for security fixes, and it adds a second layer to the encryption review.

Mitigation: all database opens go through one function in `tracker-store`, so adding a SQLCipher feature flag and a keyed open later does not touch callers. The plain-SQLite choice is revisited before M2 if the review recommends it.

### 9.5 Sharing (M4)

The v1 design carried what sharing needs: per-project streams and keys, `key_epoch` on every envelope, per-stream op-ID keys, and an owner and actor on projects and ops. The [sharing design](2026-12-21-sharing-design.md) builds on it in three phases. Phase 1 and Phase 2a, removing a member, are built in M4; in outline:

- **Identity.** A person is named by a share code, their sync account ID. Their key bundle, signed by one of their devices, publishes one hybrid encryption key per account (ADRs [0015](adr/0015-share-codes-identify-people.md), [0017](adr/0017-one-hybrid-encryption-key-per-account.md)).
- **Membership.** An owner-signed, hash-chained roster stream per shared project, appended with the keyring's compare-and-append rule. The relay derives access from it and cannot alter it ([ADR 0016](adr/0016-owner-signed-roster-and-envelope-authorship.md)).
- **Key delivery.** The owner seals the project's keys to the invitee's encryption key and posts them to the invitee's mailbox. On acceptance the invitee's device records them in its own keyring, which carries them to that person's other devices.
- **Authorship.** The envelope signature is the proof. The sync engine applies an op from a shared project only if its signer is a device of exactly one roster account (certified by it, or for an account with a device list, on that list), within that account's membership epochs, with that account's person as actor and an op kind the account may write. Devices keep the envelopes of shared projects and never sign another person's op.
- **Removal.** The owner's device records in its keyring whom the next epoch's key is withheld from, sends that key to every member who stays as a key update, appends a roster record that removes the account and raises the roster epoch, then a cut that signs the list of the closed epoch's envelopes ([ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md)). Devices and the relay accept an envelope of a closed epoch only if the cut lists it. The removed person keeps what they received.
- **Limits.** Roles are enforced by honest clients; the relay enforces only access, since it cannot read ops. A member can set a clock ahead within the skew limit. Both people must use the same relay; streams never cross relays.

Phase 2b, removing one of a person's own devices ([ADR 0020](adr/0020-account-signed-device-list-and-rekey.md)), has two stages. Stage 1 is built: an account-signed device list on the relay, removing a device with the recovery phrase against a manifest of the envelopes it signed, retiring a device, and the device cut in shared projects ([ADR 0021](adr/0021-the-stream-owner-cuts-a-removed-device.md)). Stage 2, new keys for the devices that remain, is specified and not built, so a removed device keeps the keys it had.

Still to come: Stage 2 of Phase 2b; Phase 3, several relays per client, private projects, standing grants, owner transfer and the export window.

### 9.6 Review gate

M2 does not ship until the independent review is complete (PRD §14). Who reviews and when is **deferred by the owner**: a paid external review is only justified if the project gains users, so the decision waits for traction. The architecture does not depend on it. It can be built and run by the owner on their own devices before any release, but the PRD gate (S-8) still applies to anything shipped to others, and the PRD's open item stays open. Architecture helps the review by keeping crypto in `tracker-crypto` (small, no I/O), keeping the server unable to import it, and providing the AC-27 test (§14).

## 10. CLI architecture

- Commands map to core use cases: each is `parse → load context → core function → store transaction → render`. Handlers hold no business rules.
- **Output:** every command builds a typed result. A renderer produces human text or the JSON form. JSON types derive `Serialize` + `JsonSchema` and include `schema_version`. Changes to JSON are additive within a version; breaking changes bump it.
- **Streams:** data goes to stdout; warnings and sync notices go to stderr (S-12). `--json` stdout is always valid JSON.
- **Exit codes:** `0` success; `2` usage or invalid input; `3` not found; `4` conflict (invalid transition, cycle, cross-project dep); `5` sync failure; `141` the reader of the output stopped early (as `head` does); `1` other. Documented in the [user guide](../USER_GUIDE.md#output-errors-and-exit-codes).
- **Non-interactive:** no prompts. The one exception is the hidden recovery-phrase prompt of `sync enable --join` on a terminal, and `--phrase-stdin` replaces it.
- **Notes:** `$EDITOR` is launched only on request; web has an in-page editor.
- **Task names:** lists show `<project key>-<number>` ([ADR 0007](adr/0007-task-names.md)). The ID options below still apply to IDs.
- **Task IDs:** random 128-bit IDs, shown as the shortest unique prefix (minimum 4 characters, like git or jj), accepted anywhere as any unambiguous prefix. Example: `tracker done 7f3a`. JSON always carries the full ID. Trade-offs considered:

  | Option | User experience | Cost |
  | --- | --- | --- |
  | Random ID + shortest unique prefix (chosen) | Short to type, stable forever, safe in scripts and across devices | Prefix may lengthen as the task set grows (a synced device may need 5 characters where one needed 4); not memorable |
  | Short random keys (e.g. 5 base32 characters) | Easy to read aloud and type | Global collisions are possible when devices create tasks offline, so one gets renamed on merge, which breaks scripts and references |
  | Per-listing numbers (Taskwarrior style: `1`, `2`, `3`) | Easiest to type | Meaning changes between commands, unsafe for scripts; could be added later as a convenience that resolves through the last listing, never in JSON |
- **Completions and config:** `clap_complete` generates scripts; config is validated against a typed struct, and `config set` rejects unknown keys.
- **Paths:** config and data in separate directories ([ADR 0010](adr/0010-separate-config-and-data-paths.md)): XDG config and data on Linux; `~/Library/Application Support` on macOS, with config in `~/.config/tracker` when it exists there; `data_dir` in the config moves the data; `TRACKER_HOME` puts everything in one directory. Documented in the [user guide](../USER_GUIDE.md#where-files-live) (AC-20).

## 11. Export and import

- `tracker export` emits a versioned JSON document. The user chooses the content when exporting:
  - `--format state` (default): current projects, tasks, labels, dependencies, recurrence, and the activity summary. Readable, small, and portable.
  - `--format log`: the full operation log, lossless, including superseded values and actor and clock data.
- `tracker import` of a state export into an empty store creates ops attributed to the importing device and its person, preserving IDs, task names (former keys and numbers included) and the created, started and completed times, which the op bodies carry, so a second import of the same file is idempotent. Owners and assignees that were the exporting person (`exported_by`) become the importing person; a store with no person yet takes the exporting one. Importing a log export replays the original ops. The round-trip test (AC-19) compares the view tables for both formats.
- Export format has its own version, separate from SQL, JSON output, and sync protocol.

## 12. TUI and web readiness

- **TUI (M3):** `tracker-tui`, a ratatui front end hosted by the `tracker` binary as `tracker tui` and the `tracker-tui` binary ([ADR 0012](adr/0012-shared-app-crate-and-hosted-tui.md), [design](2026-12-19-tui-design.md)). Every change goes through `tracker-app`, the same calls the CLI makes, so there are no new rules. Refresh polls `data_version` every 500 ms while idle. Forms collect input before a transaction starts, so the write lock is never held while the user types.
- **Browser peer (M5):** follows the web investigation, Option A. `tracker-core` and `tracker-crypto` compile to WASM; the browser has its own store (SQLite-WASM on OPFS is the leading candidate), keys, and enrollment. It syncs only through the sync server. The web investigation's checks apply (offline durability, two-tab concurrency, interop, delivery trust).
- **Constraints that apply from M0:**
  - No `std::fs`, `std::time::SystemTime`, `std::env`, threads, or native-only crates in core or crypto.
  - `just wasm-check` (part of `just ci`) builds `tracker-core` and `tracker-crypto` for `wasm32-unknown-unknown`.
  - Behavioral fixtures (ops in → view and ranking out) are data files used by native tests and, later, browser tests.
  - Core APIs are task-operation or query granularity, not per-field getters, to keep a WASM boundary coarse.
- **Not decided:** UI framework, browser DB implementation, hosting of web assets.

## 13. Cross-cutting concerns

- **Time:** every function that depends on "now" takes it as a parameter. The store layer owns the system clock. The HLC is the only clock inside the fold.
- **Op schema evolution:** forward-compatible by `kind_ver`; kinds are never removed; a migration test replays a saved op-log corpus from each released version.
- **Store schema migrations:** forward-only, versioned (`PRAGMA user_version`), tested from every prior version. View tables can always be rebuilt from the log, so view migrations are cheap.
- **Log growth:** the log grows forever in v1. Estimated at hundreds of bytes per op; a heavy personal user is in the low tens of MB. Compaction/snapshots are deferred; ops are self-contained and streams are sequenced so a snapshot-plus-tail scheme can be added later.
- **Logging:** `tracing` with a quiet default; never logs task content or key material at any level.
- **Platforms:** macOS and Linux first; Windows after. Avoid POSIX-only assumptions in core, store, and sync where cheap (paths, locks via a crate).
- **Dependency hygiene:** `cargo deny` (licences, bans and sources on every change; advisories daily), `cargo audit` (daily, in the Audit workflow), `scripts/check-crate-deps` for the crate rules, a minimal-dependency bias in `tracker-crypto`, and lockfile review for security-relevant crates.

## 14. Verification strategy

| Layer | Method | Covers |
| --- | --- | --- |
| Core rules | Unit + table tests per transition; golden fixtures for ranking and explanations | §6.2, §7, AC-7, AC-9–AC-12 |
| Merge | `proptest`: shuffle and duplicate ops across simulated replicas → identical view; incremental ≡ rebuild. Fuzzing: any set of ops folds, in any order, and the ops of a linked group give its entities the same state as the whole log | D2, AC-25 |
| Named merge cases | Cycle from concurrent deps; double completion of a recurring task; concurrent same-field edit with losing value kept; unknown op kinds | §6.3–§6.4, S-5 |
| Store | Transactional atomicity (change + op + outbox), crash tests, migration tests | §5.3 |
| CLI | `assert_cmd` + `insta` snapshots for text and `--json`; schema validation of every JSON output; exit-code table test | AC-1–AC-23, AC-33–34 |
| Sync | In-process server with N simulated clients, fault injection (drop, duplicate, reorder, partition); offline-then-reconnect | AC-24–AC-32 |
| Network silence | Test with sync disabled that no socket opens | AC-24, AC-31 |
| Crypto | Known-answer tests; negative tests (tamper, replay, wrong key, wrong epoch); fuzz of envelopes, keyring records, key updates and relay messages | PRD §14.1 |
| AC-27 | Test that dumps the server's whole DB after a scenario and asserts no seeded plaintext (titles, notes, labels, project names) appears | AC-27 |
| WASM | `cargo check --target wasm32-unknown-unknown` for core/crypto; browser tests at M5 | §12 |
| Sharing | Hostile-member cases for each authorship rule; roster tampering; invitation negative tests; system tests in containers with several devices and people | §9.5, sharing design §8 |
| CI | `just ci`: `fmt --check`, `clippy -D warnings`, `nextest`, `deny` (bans, licences, sources), the crate dependency rules, the WebAssembly check, and the build without `sync`. The advisory checks (`cargo audit`, `cargo deny check advisories`) run daily. GitHub Actions also runs coverage and fuzzing, and a longer weekly fuzz run whose corpus lives in the Actions cache. | |

## 15. Milestone mapping

| Milestone | Architecture content |
| --- | --- |
| **M0** | `tracker-core` (ops, fold, transitions, ranking), `tracker-store` (log + view + FTS), `tracker-cli`, export/import, config, completions. The op log, HLC, device and actor IDs exist; no envelope, no network. Dependencies and recurrence rules may land after, but the op kinds and merge slots are reserved. |
| **M1** | `dep.*` and recurrence ops, cycle rule (§6.3), deterministic next-occurrence IDs (§6.4), their proptests. |
| **M2** | `tracker-crypto`, `tracker-proto`, `tracker-sync`, `tracker-server`, enrollment, sync worker/daemon, sync commands. **Gated by** the crypto spec and the independent review. |
| **M3** | `tracker-app`, `tracker-tui` (ADR 0012). |
| **M4** | Sharing (§9.5). Phase 1, built: share codes and key bundles, roster streams, mailboxes, hybrid-KEM key delivery, authorship rules, people and assignment. Phase 2a, built: removing a member, with a new key epoch, key updates and a signed cut. Phase 2b, removing a device: Stage 1, built, with a device list, device manifests, retiring and device cuts; Stage 2, new keys, specified. Phase 3: several relays, grants, private projects, owner transfer, export window. |
| **M5** | `tracker-web`: WASM build, browser store, hosted assets, delivery-trust review. |

Companion documents: [encryption specification](sync-encryption.md), [sync wire protocol](sync-wire-protocol.md), the [user guide](../USER_GUIDE.md) (commands and exit codes), and the [JSON schemas](json-schema.md). Telemetry spec remains to be written.

## 16. Decisions from review and open questions

### 16.1 Resolved

| ID | Decision | Where |
| --- | --- | --- |
| OPEN-1 | `rusqlite` with raw SQL, no ORM. | §3 |
| OPEN-2 | Random 128-bit task IDs, shown as shortest unique prefix. Names were added later ([ADR 0007](adr/0007-task-names.md)). | §5.1, §10 |
| OPEN-4 | Per-user sync daemon, informed by Atuin; CLI works without it. | §8.5 |
| OPEN-10 | Local store is plain SQLite in v1; SQLCipher left possible behind one open function. | §9.4 |
| OPEN-12 | Export offers both `state` and `log`, chosen at export time. | §11 |
| OPEN-13 | WASM compile check in CI once `tracker-core` has content. | §12 |
| OPEN-15 | Ed25519 for v1 signatures. | §9.3 |
| OPEN-17 | Nine-crate split as drafted; `tracker-proto` may start as a module. | §4.1 |
| OPEN-3 | CBOR for ops; JSON envelope and CLI/export output. | §3, §8.6 |
| OPEN-5 | 24 h HLC skew limit; excess ops quarantined, retried, user can accept. | §6.1 |
| OPEN-6 | Hosted on Postgres; self-host supports SQLite and Postgres behind a trait. | §8.7 |
| OPEN-7 | Per-task fractional index. | §6.2 |
| OPEN-8 | No purge or delete in v1. | §6.5 |
| OPEN-9 | Invite-code gated hosted alpha/beta, plus rate limits and quotas. | §8.3 |
| OPEN-11 | Exit codes as proposed (0, 1, 2, 3, 4, 5). | §10 |
| OPEN-14 | Compaction deferred; ops designed to allow it later. | §13 |
| OPEN-18 | Hosted accounts do not require an email. Sharing uses share codes ([ADR 0015](adr/0015-share-codes-identify-people.md)). | §8.3 |

### 16.2 Open

| ID | Question | Where | Leaning |
| --- | --- | --- | --- |
| **[OPEN-16]** | Independent review definition (carried from PRD §14.1): who, scope, passing criteria. | §9.6 | **Deferred by owner** until there is traction; not needed to start M0 or build M2 |

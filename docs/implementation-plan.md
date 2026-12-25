# Tracker — v1 Implementation Plan (Draft v0.1)

**Status:** In use. M0, M1 and the M1 addition are done; dogfooding continues. The M2 specifications are accepted and M2 implementation has started.
**Inputs:** [`architecture.md`](architecture.md) (references are `§n` below) and [`prd.md`](prd.md) (acceptance criteria are `AC-n`).
**Scope:** task-level plan for v1, which the PRD defines as milestones M0, M1 and M2 (§15 of the PRD). M3 (TUI), M4 (sharing) and M5 (web UI) are outlined only; sharing moved ahead of the web UI on 2026-12-21 ([ADR 0014](adr/0014-sharing-before-web-ui.md)).

---

## 1. How to read this plan

- Each milestone has **entry criteria**, numbered **tasks**, and **exit criteria**. A task is a unit of work with a definition of done. A milestone is complete when all its exit criteria pass.
- **Definition of done for every task** unless stated otherwise:
  - Code is formatted and `clippy -D warnings` is clean.
  - New behavior has tests. Bug fixes get a test that fails before the fix.
  - Each task is its own commit or small set of commits, with a conventional commit message.
- **Order:** tasks are listed in dependency order. For M2, the [dependency table](#task-dependencies) takes precedence. Tasks marked (p) can run in parallel with the task before them.
- **Tracking:** once M0 passes, this plan's remaining work is tracked in Tracker itself (the PRD M0 gate). Until then it is tracked here. **From M3 on, task-level planning lives only in Tracker**, as dogfooding: this plan and the milestone's design document give the outline, and each task's notes in Tracker hold or point to its details. Task tables in this plan stay for M0–M2 only. The first dogfood project is another project of the owner's (`~/src/contextus`), whose coding agent uses Tracker through an agent skill (M0-7.5).
- **Architecture:** if a task needs a decision that `architecture.md` does not cover, record it as an ADR, because the architecture is the accepted baseline. Existing decisions are in the [ADR index](adr/README.md).
- **Deviations from the PRD, agreed by the owner:**
  1. Ranking and the next list (AC-9 to AC-12) are in M0. PRD §15 leaves them out, but the M0 gate is dogfooding, and the next list is the default view.
  2. The independent security review that gates M2 release (PRD S-8, §14.1) is deferred. M2 is built and tested without it. **Owner's decision, 2026-12-21:** the review is required before general availability (GA), and possibly before a beta, but not before a limited alpha. Alpha releases, from 0.2.0, are for early testers who help validate Tracker, sync above all. They are not a general release and carry no guarantees; the README says so. This replaces the PRD's rule that sync does not ship before the review, for the alpha only.
  3. AC-6 (completing a blocked task shows a warning) is verified in M1, because M0 has no dependencies.

### Picking up a task

1. Run `tracker next --project tracker --label m2`. Tasks marked blocked wait for others; take an unblocked one and run `tracker start <id>`.
2. Read its row in this plan. The row and the documents it names are authoritative; Tracker notes only point here.
3. For M2, read [sync-encryption.md](sync-encryption.md), [sync-wire-protocol.md](sync-wire-protocol.md) and ADRs [0004](adr/0004-sync-identities.md) to [0006](adr/0006-move-tasks-by-copy.md) first. The [architecture review](m2-architecture-review.md) explains why they are the way they are. If a spec is wrong or silent, raise it with the owner; do not settle it in code.
4. Write a failing test, implement, run `just ci`, then run `tracker done <id>`. Building `tracker-cli` regenerates the JSON schemas in `docs/`.

Use the installed `tracker` for task tracking. A development build can upgrade the owner's database to a schema the installed version cannot open, so run it only with `TRACKER_HOME` set to a temporary directory.

## 2. Milestone overview

| Milestone | Goal | Acceptance criteria | Depends on |
| --- | --- | --- | --- |
| **M0** | Dogfood CLI, local only | AC-1–5, AC-7–15, AC-19–23, AC-33, AC-34 | — |
| **M1** | Dependencies and recurrence | AC-6, AC-16–18 | M0 |
| **M2** | Personal sync | AC-24–32, AC-35, AC-36, AC-39, AC-40 | M0, M1 |
| **M3** | TUI | PRD §12.2 | M2 (sync can still be unreleased) |
| **M4** | Sharing, in three phases | PRD §10, [sharing design](2026-12-21-sharing-design.md) | M2 |
| **M5** | Web UI | PRD §12.3, web investigation | M3, M4 |

M0, M1 and M2 together are v1. The founder's own daily use is the test for all three.

## 3. Milestone M0 — Dogfood CLI (local only)

**Goal:** the owner tracks their real work in Tracker on one machine, with no network code of any kind.

**Entry criteria:**
- `architecture.md` accepted as the baseline. This plan accepted.
- Rust stable toolchain pinned. `mise` and `just` installed.

### Phase 0 — Workspace and tooling

| Task | Work | Done when |
| --- | --- | --- |
| M0-0.1 | Create the Cargo workspace with `tracker-core`, `tracker-store` and `tracker-cli`. Add `rust-toolchain.toml`, `mise.toml` and `justfile` (`fmt-check`, `lint`, `test`, `ci`). | `just ci` passes on an empty workspace. |
| M0-0.2 | Lints: add `cargo-deny` (license and advisory checks) and `cargo-nextest`. Fail `clippy` on warnings. Set `unwrap_used` and `expect_used` lints to warn, with `expect` allowed and given a message (per project Rust convention). | `just ci` fails on a deliberate `unwrap`. |
| M0-0.3 | Error conventions: `thiserror` types in `tracker-core` and `tracker-store`. `anyhow` with `.context()` in `tracker-cli`. | A sample error prints a readable message with its context. |
| M0-0.4 | `tracing` setup with a quiet default. CI runs on every push (GitHub Actions or equivalent). | A debug log line appears only with `TRACKER_LOG=debug`. |

### Phase 1 — Core: ops, clock and fold

| Task | Work | Done when |
| --- | --- | --- |
| M0-1.1 | ID newtypes (`ProjectId`, `TaskId`, `OpId`, `DeviceId`, `AccountId`, `ActorId`) with serde and CBOR support. | Round-trip tests. |
| M0-1.2 | Hybrid logical clock (§6.1): tick, merge with a remote timestamp, total ordering by `(wall_ms, counter, device_id)`. | Unit tests for order and for absorbing a remote clock that is ahead. |
| M0-1.3 | `Op` and `OpKind` (§5.2): `project.create`, `project.set`, `task.create`, `task.set`, `task.label`. CBOR encoding, with `kind_ver`. | Golden CBOR fixtures. An unknown kind or version decodes without error. |
| M0-1.4 | View types: `Project`, `Task` and the in-memory view that the fold builds. | Type-level tests only. |
| M0-1.5 | The fold (§5.2, §6.2): apply ops in HLC order and build the view. Per-field last-writer-wins registers, with the superseded value kept. Labels as an add-wins set. Unknown ops are skipped. | A test for each rule. The fold takes no clock and no I/O. |
| M0-1.6 | Convergence proptests (§6.7): shuffle and duplicate a random op set. Every order gives an identical view. | Proptest passes. A deliberately order-dependent fold fails it. |

### Phase 2 — Core: task rules and projects

| Task | Work | Done when |
| --- | --- | --- |
| M0-2.1 | Status transitions (PRD §6.2), as a pure function that returns the new state or a typed rejection. `active` records a start time passed in by the caller. | Table test of every valid and invalid transition (AC-7). |
| M0-2.2 | Field validation (PRD §6.1): title 1–200 characters on one line, priority scale, due date as a civil date, labels as free-form strings. | Unit tests, including boundary cases. |
| M0-2.3 | Commands that build ops: add task, set fields, change status, add project, rename project, archive project, set ranking mode. Each checks the current view, then returns the op or ops to append. | Unit tests per command. An invalid transition names the current status (AC-7). |
| M0-2.4 | An inbox project is created on first run, and used as the default project. | First-run test. |

### Phase 3 — Ranking and the next list

| Task | Work | Done when |
| --- | --- | --- |
| M0-3.1 | `rank(view, today, filter)` (§7): eligibility (pending and active), the computed score with its named factors, and tie-breaks. Ranking mode is read from the project and defaults to computed (AC-12). | Golden fixture files shared with later browser tests. |
| M0-3.2 | Explanation output: the same function returns each factor's value and contribution (AC-10). | Test that the explanation list matches the score. |
| M0-3.3 | Explicit mode: a fractional-index position on the task (§6.2). Cross-project merge maps a position onto the computed scale (§7). | Fixtures for one explicit project in a multi-project list. |
| M0-3.4 | Blocked is left as a ranking factor with no blockers possible in M0. The dependency hook is added in M1. | The factor exists and contributes zero in M0. |

### Phase 4 — Store (SQLite)

| Task | Work | Done when |
| --- | --- | --- |
| M0-4.1 | Open and create the database through one function (§9.4). WAL mode and `busy_timeout`. Schema versioning with `user_version` and forward-only migrations. Paths follow the platform convention and `TRACKER_HOME` (AC-20). | Database is created at the documented path. The path is in `tracker config path` output and the docs. |
| M0-4.2 | Log tables (§5.3): `ops`, `device`, `account`, `sync_state`, `outbox`. | Ops are append-only, which a test asserts. |
| M0-4.3 | View tables (§5.3): `projects`, `tasks`, `task_labels`, `field_meta`. One function applies an op to them. | Incremental result equals the fold result. |
| M0-4.4 | The local transaction (§5.3): validate, append the op, update the view, append an outbox row. All in one SQLite transaction. | Fault-injection test: a crash between steps leaves no partial change. |
| M0-4.5 | `tracker admin rebuild`: drop the view tables and replay the log. | Rebuild equals incremental state, tested on a random op set. |
| M0-4.6 | Activity log as a query over `ops` and `field_meta` (§5.4). | The log shows superseded values and the actor. |
| M0-4.7 | Queries for `list` filters (AC-14): project, label, status, due date, priority, and combinations. | Snapshot tests for each filter and for combinations. |
| M0-4.8 | FTS5 search over titles and notes (AC-15). Keep the FTS table in sync inside the local transaction. | Search finds text in titles and notes. The FTS table rebuilds correctly. |
| M0-4.9 | Concurrency: the CLI and a second process can both open the store. | A test opens two connections and interleaves writes without a `SQLITE_BUSY` error. |

### Phase 5 — CLI

| Task | Work | Done when |
| --- | --- | --- |
| M0-5.1 | Command framework with `clap`: parse, load, call core, write in a transaction, render. Handlers hold no rules (§10). | `tracker help` and per-command help work. |
| M0-5.2 | Capture and change: `add`, `done`, `start`, `wait`, `cancel`, `reopen`, `edit` (one or more named fields, AC-8). Notes open `$EDITOR` on request. | AC-1, AC-2, AC-5, AC-7, AC-8 pass as CLI tests. No command prompts. |
| M0-5.3 | Task ID display: the shortest unique prefix of at least 4 characters, and any unambiguous prefix accepted (§10). | Tests for prefix growth and for ambiguity errors. |
| M0-5.4 | Projects: `project add`, `project rename`, `project archive`, and setting the ranking mode (AC-11, AC-13). Archived projects are hidden from active views. | CLI tests. A mode change reorders the next list on the next command (AC-11). |
| M0-5.5 | Views: `next` (AC-9), `next --explain` (AC-10), `list` with filters (AC-14), `find` (AC-15), and `view <task-id-prefix>` for full task details, including notes, project name, recurrence, timestamps, dependencies, and open blockers. | Snapshot tests of the text output and JSON schema validation. |
| M0-5.6 | JSON output (AC-21): typed results that derive `Serialize` and `JsonSchema`, with a `schema_version`. The schema is generated into `docs/` on each build. | Every command's `--json` output validates against the schema. |
| M0-5.7 | Streams and exit codes (§10, AC-23): data on stdout, warnings on stderr. Codes: 0 success, 1 other error, 2 usage, 3 not found, 4 conflict. | A table test for the exit codes. `--json` stdout stays valid when a warning is printed. |
| M0-5.8 | Non-interactive by default (AC-22). | A test runs every command with stdin closed. |
| M0-5.9 | Config (AC-34): a TOML file with `config show`, `get`, `set`, `edit`, `path`. Unknown keys and invalid values are rejected. The schema version is v1. | CLI tests. |
| M0-5.10 | Completions (AC-33): `completions bash|zsh|fish` generated with `clap_complete`. | A smoke test that each script parses in its shell. |

### Phase 6 — Export and import

| Task | Work | Done when |
| --- | --- | --- |
| M0-6.1 | `export --format state` and `export --format log` (§11). Versioned JSON with its own schema. | Snapshot tests of both formats. |
| M0-6.2 | `import`: state and log imports into an empty store. IDs are preserved, and a second import is idempotent. | The round trip reproduces the same data (AC-19). |

### Phase 7 — Hardening, agent skill, and dogfooding

| Task | Work | Done when |
| --- | --- | --- |
| M0-7.1 | Test suite as described in §14 for M0: core fixtures, proptests, store, CLI snapshots with `insta` and `assert_cmd`. | `just ci` runs all of it in under a few minutes. |
| M0-7.2 | `cargo check --target wasm32-unknown-unknown -p tracker-core` in CI (§12). | The check fails if `tracker-core` gains a native dependency (prove it once). |
| M0-7.3 | Docs: install and build instructions, the JSON schema reference, exit codes, and data paths. | A new machine can build and run `tracker add` by following the docs. |
| M0-7.4 | Packaging: build and install on macOS and Linux. Decide the install method (cargo install, Homebrew tap, or a release binary) and record it. | The owner installs from the chosen method, not from `target/debug`. |
| M0-7.5 | Agent skill: a `SKILL.md` that lets a coding agent working in another project use the Tracker CLI. Contents: when to use Tracker, the command list, the non-interactive rule, `--json` and the schema, exit codes, task ID prefixes, the data path, and a short workflow (capture, list what is next, start, done). Location: the owner's agent skills directory (`~/.agents/skills/tracker/`), so that agents in any project can load it. It is written against the M0 command surface and the generated JSON schema. | A coding agent in a fresh session, given only the skill, can add a task, list the next tasks as JSON, and complete one, without reading the full docs. Tried once with a real agent. |
| M0-7.6 | Dogfood in parallel: the owner tracks real work in Tracker, including other projects such as `~/src/contextus`. Bugs are recorded in Tracker. | Ongoing validation, not a fixed-duration or milestone gate. No data loss. Blocking bugs are resolved. **Closed by the owner, 2026-12-20;** dogfooding continues. |

### M0 exit criteria

- [x] AC-1 to AC-5, AC-7 to AC-15, AC-19 to AC-23, AC-33 and AC-34: `just ci` passes, and `just docker-test` exercises capture with networking disabled (AC-3).
- [x] The tracking requirement (PRD §15): the remaining work for M1, M2 and this plan is tracked in Tracker. Dogfooding continues in parallel and is not a fixed-duration exit gate.
- [x] The owner confirmed that a coding agent uses the CLI skill in `contextus` to manage tasks in `--project contextus` (M0-7.5; see also [dogfood evidence](dogfood.md#agent-skill-validation)).
- [x] No known networking crates in the runtime dependency tree (`cargo tree --locked --workspace -e normal`). This supports AC-24 before sync exists.
- [x] Injected failures after log append, view update and outbox append roll back the local write; random-op and historical-fixture checks confirm `admin rebuild` reproduces the view.
- [x] Performance: `tracker next` and `tracker add` each have a median under 100 ms on the owner’s machine with 2,000 synthetic tasks. See [the test commands and measurements](../CONTRIBUTING.md#isolated-checks).

## 4. Milestone M1 — Dependencies and recurrence

**Goal:** the owner can model real work where tasks wait on each other and repeat. All merge rules are covered by proptests before sync exists.

**Entry criteria:** M0 exit criteria met. Dogfooding continues in parallel and is not an entry gate.

| Task | Work | Done when |
| --- | --- | --- |
| M1-1.1 | Dependency ops `dep.add` and `dep.remove` (§5.2). Both tasks must be in the same project. Edges are an add-wins set in the fold (§6.3). | AC-16 passes. A cross-project edge is rejected with a conflict exit code. |
| M1-1.2 | Cycle detection on `dep.add`: search from the blocker to the task and name the cycle in the error (AC-17). | The error lists the tasks in the cycle. |
| M1-1.3 | Blocked derivation: a task is blocked when any dependency is pending, active or waiting. A cancelled or done dependency does not block. The store computes it on demand, with an index on the dependency table. | Unit tests for each status of the blocker. |
| M1-1.4 | Blocked in the next list: shown, marked, ranked below all unblocked tasks, with the names of the open blockers (AC-9). | Snapshot test. |
| M1-1.5 | Completing a blocked task: the warning lists the open blockers, and the task is completed (AC-6). `--force` or `--json` behavior: with `--json` the warning goes to stderr. | AC-6 passes. |
| M1-1.6 | Merge rule for a cycle formed by concurrent adds: the edge with the highest HLC in the cycle is deactivated and reported as dropped (§6.3). | A named test. A proptest finds and checks such cases. |
| M1-1.7 | Recurrence rule type: daily, weekly on chosen weekdays, monthly on a day of month, and every N days (PRD §6.4). The next due date is a pure function of the rule and the completion date. | Table tests, including month-end and leap-day cases. |
| M1-1.8 | Reschedule on complete: completing a recurring task creates the next occurrence. It copies title, notes, project, priority, labels and recurrence. It does not copy dependencies or assignee. It starts pending. | AC-18: exactly one next occurrence, with the correct due date. |
| M1-1.9 | Deterministic occurrence ID derived from the parent ID and the next due date (§6.4). | A test completes the same task on two simulated devices and gets one child. Reopen and complete again is idempotent. |
| M1-2.1 | CLI: `dep add <task> <blocker>`, `dep list <task>`, `dep remove`. Recurrence is set through `add` and `edit` options. | Snapshot tests. |
| M1-2.2 | Export and import cover dependencies and recurrence. The `state` export records a recurrence link between occurrences. | Round trip passes with dependencies and recurring tasks. |
| M1-2.3 | Convergence proptests extended with dependency and recurrence ops, including duplicates of every op. | The proptest passes with the full op set. |
| M1-2.4 | Dogfood with real dependencies and recurring work in parallel with later development. | Ongoing validation, not a fixed-duration or milestone gate. No convergence failure in the rebuild check (`admin rebuild` equals incremental state). **Closed by the owner, 2026-12-20;** dogfooding continues. |

### M1 addition — Moving tasks

Added 2026-12-15, after the M1 exit criteria were met. **Done 2026-12-15.** It does not depend on sync.

| Task | Work | Done when |
| --- | --- | --- |
| M1-3.1 | `tracker move` for one task and `--all-from` for a project ([ADR 0006](adr/0006-move-tasks-by-copy.md)). Requires the fix for Tracker task `d422`. Update the CLI documentation (then `docs/cli.md`, now `USER_GUIDE.md`), the JSON schemas and `skills/tracker/SKILL.md`. | AC-37 and AC-38 pass. A test moves the same task on two devices and gets one copy. An interrupted move changes nothing. |
| M1-3.2 | **Done 2026-12-15.** Task names such as `TRK-12` ([ADR 0007](adr/0007-task-names.md)). | AC-41 to AC-43 pass. |

### M1 exit criteria

- [x] AC-6, AC-16, AC-17 and AC-18 pass as CLI integration tests for local workflows (`capture` and `dependencies`).
- [x] Every applicable merge rule in architecture §6 has a named test and is covered by the convergence proptest (clock skew quarantine belongs to M2-D.4):
  - §6.1 HLC ordering: `timestamps_order_by_wall_counter_then_device`
  - §6.2 per-field LWW, superseded values, status conflicts, and explicit-position tie-breaks: `task_fields_merge_independently_and_keep_superseded_values`, `architecture_merge_rules_cover_registers_ties_and_status_conflicts`, and `shuffled_and_duplicated_ops_converge`
  - §6.3 add-wins labels/dependencies, concurrent cycle deactivation, and cross-project isolation: `labels_are_add_wins`, `dependency_edges_are_add_wins_and_project_scoped`, `concurrent_label_and_dependency_adds_survive_a_later_unobserving_remove`, `concurrent_dependency_cycle_drops_highest_hlc_edge`, `concurrent_dependency_cycles_converge_and_drop_the_highest_hlc_edge`, and `shuffled_and_duplicated_ops_converge` (see [ADR 0003](adr/0003-observed-add-set-removals.md))
  - §6.4 same-date and different-date recurring completions and reopen idempotence: `concurrent_completions_create_one_deterministic_occurrence`, `concurrent_completions_on_different_dates_leave_one_open_successor`, `reopen_and_complete_again_does_not_create_another_occurrence`, and `different_date_completions_converge_when_shuffled_and_duplicated`
  - §6.5 project archive exclusion without deletion: `architecture_merge_rules_cover_registers_ties_and_status_conflicts` and `project_fields_use_last_writer_wins`
  - §6.7 order/duplication convergence: `shuffled_and_duplicated_ops_converge`, `concurrent_dependency_cycles_converge_and_drop_the_highest_hlc_edge`, and `different_date_completions_converge_when_shuffled_and_duplicated`
- [x] The repository-stored synthetic [M0/M1 op-log corpus](../crates/tracker-cli/tests/fixtures/replay/) replays to its expected state. Automated tests also check M0 database migration and rebuild equivalence.
- [x] Still no known networking crates in the runtime dependency tree (`cargo tree --locked --workspace -e normal`).

## 5. Milestone M2 — Personal sync

**Goal:** the owner's tasks are the same on all their devices, with changes made offline merged safely. The server stores ciphertext only.

**Entry criteria:** M1 exit criteria met. Dogfooding continues in parallel and is not an entry gate. `architecture.md` §8 and §9 are the baseline. If a change to them is needed, it is recorded as an ADR.

**Gate status:** the owner accepted the Phase A specifications on 2026-12-15, so
implementation may start. Build and test do not require the
independent security review, which is deferred. **General release is
blocked** until that gate is resolved; limited alpha releases are not (owner's
decision, 2026-12-21).

### Task dependencies

Phases group related work, and are not strictly sequential. These dependencies are also recorded in Tracker. M2-B.1, M2-C.1 and M2-D.12 are done.

| Task | Depends on |
| --- | --- |
| M2-B.1 | — |
| M2-B.2 | M2-B.1 |
| M2-B.3 | M2-B.1 |
| M2-B.4 | M2-B.3, M2-C.1 |
| M2-B.5 | M2-B.3, M2-C.1 |
| M2-B.6 | M2-B.4, M2-B.5 |
| M2-B.7 | M2-B.2, M2-B.6 |
| M2-C.1 | — |
| M2-C.2 | M2-C.1 |
| M2-C.3 | M2-C.2 |
| M2-C.4 | M2-C.3 |
| M2-C.5 | M2-C.3 |
| M2-C.6 | M2-C.5 |
| M2-C.7 | M2-C.6 |
| M2-C.8 | M2-C.6, M2-D.2 |
| M2-C.9 | M2-C.4, M2-C.7 |
| M2-D.1 | M2-B.6 |
| M2-D.2 | M2-D.5 |
| M2-D.3 | M2-D.5 |
| M2-D.4 | M2-D.3 |
| M2-D.5 | M2-D.1, M2-C.6 |
| M2-D.6 | M2-D.2 |
| M2-D.7 | M2-B.3 |
| M2-D.8 | M2-D.2, M2-D.3 |
| M2-D.9 | M2-D.5 |
| M2-D.10 | M2-D.3 |
| M2-D.11 | M2-D.9 |
| M2-D.13 | M2-D.1 |
| M2-D.12 | — |
| M2-E.1 | M2-D.2, M2-D.3, M2-D.12 |
| M2-E.2 | M2-E.1 |
| M2-E.3 | M2-E.1 |
| M2-E.4 | M2-E.3 |
| M2-E.5 | M2-E.2, M2-E.3 |
| M2-E.6 | M2-E.1 |
| M2-F.1 | M2-D.6, M2-D.7, M2-D.9, M2-D.11, M2-D.13 |
| M2-F.2 | M2-F.1 |
| M2-F.3 | M2-F.1 |
| M2-F.4 | M2-F.1, M2-D.4, M2-D.10 |
| M2-F.5 | M2-F.4 |
| M2-F.6 | M2-F.2 |
| M2-F.7 | M2-F.3 |
| M2-F.8 | M2-F.1 |
| M2-F.9 | M2-E.5, M2-E.6, M2-F.5, M2-F.6, M2-F.7, M2-F.8 |
| M2-G.1 | M2-D.6, M2-D.8, M2-D.10 |
| M2-G.2 | M2-F.3, M2-C.9 |
| M2-G.3 | M2-F.7 |
| M2-G.4 | M2-E.5, M2-F.5 |
| M2-G.5 | M2-F.7, M2-C.9 |
| M2-G.6 | — |

### Details settled after the review

The owner decided these on 2026-12-15. The specifications and PRD include them.

| Task | Decision |
| --- | --- |
| M2-C.5, M2-F.8 | `GET /v1/devices` and `tracker sync devices` list enrolled devices |
| M2-C.9 | Account deletion is required before the hosted service opens to others, and is not part of M2 |
| M2-D.1 | Trust the operating system's certificate authorities |
| M2-D.13 | ureq 3 with rustls on the ring provider, trusting the operating system's authorities through rustls-platform-verifier. The ISC licence is allowed for ring and webpki (owner, 2026-12-18). ring has no post-quantum key exchange; TLS carries only end-to-end-encrypted envelopes and session tokens |
| M2-D.4 | Accepting a future op does not advance the local clock. A local change that could not win against it is refused |
| M2-D.7 | Keychain or Secret Service by default, with a file as an explicit choice, behind an interface that allows more backends later. First test whether the Keychain prompts after a `cargo install` upgrade. If that blocks the daemon, ask the owner before changing the default. Tested 2026-12-17: a rebuilt binary gets a Keychain prompt before it can read an item that the previous build saved, so each `cargo install` upgrade blocks the daemon until someone answers it. The owner chose the file as the macOS default ([ADR 0008](adr/0008-macos-secret-file-default.md)) |
| M2-E.1 | Poll every five minutes by default, set by `sync_poll_seconds` |
| M2-F.9 | The `sync` feature is on by default, since M2 is the sync release; `--no-default-features` builds a local-only CLI. The JSON output types are not gated, so the generated schema is the same in both builds |
| M2-F.1 | Hidden prompt in a terminal, `--phrase-stdin` otherwise |
| M2-G.5 | After a leaked phrase or stolen device, document starting over with a new account |

### Phase A — Specifications (no product code)

| Task | Work | Done when |
| --- | --- | --- |
| M2-A.1 | Encryption specification: the key hierarchy (§9.2), chosen primitives with their audit status (§9.3), key and phrase formats, the envelope format (§8.2), rotation format (epoch), and the threat model (§9.1). | The document is in `docs/`. Every primitive and library named has a recorded rationale. |
| M2-A.2 | Wire protocol specification (§8.6): endpoints, request and response types, error codes, versioning, idempotency rules, and stream sequence semantics. | The document is in `docs/`. |
| M2-A.3 | Review the two specifications in-house against a checklist of known failure classes: nonce reuse, key confusion, replay, downgrade, wrong-epoch decryption, and metadata leaks. Findings are fixed in the specs. | Checklist results are recorded. This is **not** the independent review and does not lift the release gate. |

#### Phase A specification review (M2-A.3)

This was a specification self-review, not an implementation audit or the
independent review. The specifications and fixes are in the
[encryption specification](sync-encryption.md), [wire protocol](sync-wire-protocol.md)
and [ADR 0004](adr/0004-sync-identities.md).

| Failure class | Finding and specification fix | Verification to add during implementation |
| --- | --- | --- |
| Nonce reuse | Offline devices cannot share a counter, and retries cannot use op IDs as nonces. Require a fresh 192-bit OS-random nonce for every encryption; retry the exact persisted envelope. | Known-answer AEAD tests, injected entropy errors, independent encryptions and a lost push response. |
| Key confusion | A relay-only device registry would let a compromised relay substitute a device key. Require an account-signed certificate and strict verification. Domain-separate key derivation, certificates, proofs, envelope signatures and AAD; authenticate account, stream, signer, op ID and epoch. | Reject swapped device keys, wrong account/stream, substituted payloads and a proof reused as a certificate. |
| Replay | A signed enroll request or valid envelope alone does not show freshness. Require nonce/expiry/purpose/origin binding with atomic challenge consumption, stable append idempotency, and transactionally committed pull cursors. Distinguish replay from legitimate unseen old entries. | Race the same challenge, resend an accepted push, reopen after a dropped response, and reject skipped or regressed cursors. A compromised relay can still hide history or present a stale history to a new device. |
| Downgrade | Require both the v1 transport route and v1 envelope with versioned cryptographic domains. Reject unknown versions, redirects and transport fallback. | Modify route or envelope version and assert no state changes or fallback requests. |
| Wrong epoch | Guessing a key or uploading before a concurrent keyring proposal wins could make history unreadable. Compare-and-append the keyring, require verified mappings and bind the epoch to the envelope. Retain old, immutable epoch records. | Race first writers for one project; reject conflicting mappings, wrong epoch and tamper; verify valid historical entries after an epoch change. |
| Metadata leaks | Raw UUIDv7 exposes offline creation time and `ProjectId` is unnecessary for routing. Use keyed op IDs and random project stream IDs. Keep the full op and project/key mapping encrypted and redact logs. | Test that only approved fields reach the relay and scan its database and logs for synthetic content and credentials. Sizes, grouping and traffic timing remain visible. |

The 2026-12-15 [architecture review](m2-architecture-review.md) found gaps in
classes this checklist had not covered. Both specifications were amended:

| Failure class | Finding and specification fix | Verification to add during implementation |
| --- | --- | --- |
| Forward compatibility | Keyring records had no type, and v1 responses could not gain fields. Add record types with a skip rule, and let clients ignore unknown response fields. | Unknown keyring type and unknown response field leave sync working. |
| Unusable records | One authentic but invalid op stopped a stream for every device. Reject it durably and continue. | One test per class of record that cannot be applied, including a fresh recovery. |
| Relay data loss | A restored relay could reuse sequences unnoticed. Check the op ID at the cursor and add an explicit repair. | Restore below and past a cursor, then repair. |
| Identity on join | Two devices meant two Inboxes and two owners. Share one person ID and Inbox ([ADR 0005](adr/0005-account-identity-and-inbox.md)). | Join with no Inbox, an empty one and a used one. |
| Key scope | One op-ID key covered every project. Derive it per stream. | Known-answer vector; different streams give different IDs. |

Review of the selected dependency versions and Tracker's running implementation
is still required. No external audit evidence is asserted beyond the recorded
scope of each source.

### Phase B — Crypto crate

| Task | Work | Done when |
| --- | --- | --- |
| M2-B.1 | **Done 2026-12-17.** `tracker-crypto` crate skeleton. It has no I/O and no dependency on other workspace crates. Randomness comes from a trait supplied by the caller. CI enforces the dependency rules in architecture §4.1; `deny.toml` does not do so today. | Compiles for `wasm32-unknown-unknown`. |
| M2-B.2 | Recovery phrase: generation with OS randomness, encoding, checksum, and parsing with useful errors (§9.3). The format is `tracker-v1` plus 24 BIP-39 words, using the decoded entropy and not the BIP-39 seed. Secret types are redacted, zeroized and not serializable. | Known-answer and round-trip tests. Invalid checksums and unknown words are rejected. |
| M2-B.3 | Key hierarchy (§9.2): account root from the phrase with HKDF, account signing key, keyring key, random project keys, and key epochs. Includes one op-ID key per project stream and account-signed device certificates. | Known-answer tests for each derivation. The specification's derivation vector passes. |
| M2-B.4 | AEAD encrypt and decrypt of op bytes, with the stream ID, op ID and epoch as associated data (§8.2). | Round-trip tests. Tampered ciphertext and wrong associated data fail. |
| M2-B.5 | Device signatures (Ed25519) over the envelope. | Tampering tests. Cross-device verification test. |
| M2-B.6 | Keyring format: typed records under the keyring key. Project keys have one record per project and epoch; one record holds the account's person ID and Inbox. Unknown types are kept and skipped. | Round-trip test. A wrong key fails cleanly. |
| M2-B.7 | Negative tests and fuzzing (§14): tamper, replay, wrong key, wrong epoch, truncated input, and a fuzz target for envelope parsing. | Fuzz target runs for a fixed time in CI without a crash. |

### Phase C — Server

| Task | Work | Done when |
| --- | --- | --- |
| M2-C.1 | **Done 2026-12-17.** `tracker-proto`: versioned request and response types, plus the public byte frames for AAD, certificates, proofs and envelope signatures. Serialization and encoding dependencies only. Needed by M2-B.4 and M2-B.5 callers. | Types round-trip through JSON. Frame known-answer vectors pass for client and server. |
| M2-C.2 | `tracker-server` skeleton with `axum`. It depends on `tracker-proto` and nothing else from the workspace, and uses `ed25519-dalek` directly to verify signatures. CI fails if it imports `tracker-core` or `tracker-crypto`. | A dependency check in CI. |
| M2-C.3 | Storage trait: append envelope, read a stream after a sequence, create account, register device. Postgres backend with migrations. Appending a batch is atomic, and each stream exposes its `head_op`. | Integration tests against Postgres. Sequence numbers are assigned in the database, so two server instances are safe. |
| M2-C.4 | SQLite backend for the same trait. | The same integration tests pass against SQLite. |
| M2-C.5 | Account and device registration with signed challenges or tokens (§8.3). Invite-code enforcement, which is configurable and off by default for self-host. Includes the device list. | Tests for valid, invalid and replayed signatures, and for valid and invalid codes. The list never crosses accounts. |
| M2-C.6 | Stream endpoints: batch push with idempotency by op ID, pull after a cursor and its op ID (§8.1), and `GET /v1/info`. | Tests for duplicate push, mixed and rejected batches, pull from a cursor, and wrong-cursor errors. |
| M2-C.7 | Limits: per-IP rate limits and per-account storage and op-rate quotas. | A test shows a limit being applied. |
| M2-C.8 | AC-27 test (§14): after a full scenario, dump the server database and assert that no seeded title, note, label or project name appears. | The test fails when a plaintext field is added to the server schema. |
| M2-C.9 | Packaging: a Docker image and a compose file for self-hosting, and a deployment config for the hosted service (Fly.io or similar). Account deletion is out of scope here, but must exist before the hosted service opens to others. | The server runs from the image with SQLite and with Postgres. |

### Phase D — Sync client and enrollment

| Task | Work | Done when |
| --- | --- | --- |
| M2-D.1 | `tracker-sync` crate: sync state per stream (cursor), the outbox, and the engine that pushes and pulls. Network transport is behind a small trait so tests run in process. Adds the enrollment and per-stream cursor tables. The outbox envelopes (M2-D.2), keyring records (M2-D.5), quarantined ops (M2-D.4) and rejected envelopes (M2-D.10) get their tables with the tasks that use them; the store's existing `device` row marks the current device. Create the database with mode `0600`. Only one sync engine may run per store, so take a lock shared by the daemon, `sync now`, `sync repair` and the fallback worker. | Unit tests with an in-memory transport. |
| M2-D.2 | Push: read the outbox, encrypt and sign each op, upload, and mark it acknowledged. An interrupted push is safe to retry (idempotent by op ID). Uploads are batched within the relay's advertised limits. Verify each returned entry before acknowledging it. | A fault-injection test drops the connection mid-push and retries without duplicates. |
| M2-D.3 | Pull: fetch envelopes after the cursor, verify, decrypt, append to the log, apply through the same fold, and advance the cursor only after the commit. Send `after_op` with each cursor. Decode strictly: reject trailing bytes, and an op whose `device` differs from its HLC device. `Op::from_cbor` accepts both today. | A crash between fetch and commit loses nothing. The incremental view equals a rebuild. |
| M2-D.4 | Skew quarantine (§6.1): remote ops more than 24 hours ahead are held, shown in `sync status`, retried, and accepted on request. `last_hlc_from` in `tracker-store` reads every op, so it must ignore accepted ops that are still in the future. | Tests for quarantine, release by time passing, and release by the user. A local edit that would lose to an accepted future op is refused with exit code 4 and stores nothing. |
| M2-D.5 | Keyring sync: on first sync, upload the keyring stream. When a project key is needed and missing, fetch the keyring before the project's ops. Confirm a project's key record, and the account identity record, before uploading any of its ops. | A new device decrypts all history. |
| M2-D.6 | M0 history: when sync is enabled, every existing local op is encrypted and uploaded, with no format change (§8.2). Enumerate `ops`, not the outbox: log import adds no outbox rows. | A test enables sync on a store with M0 data and checks a second device sees all of it (AC-26). |
| M2-D.7 | Local key storage (§9.4): OS credential store with a restricted-permission file fallback for headless hosts. Keys never appear in logs. Keep backends behind one interface and record the chosen one at enrollment. Test early whether the Keychain prompts after an upgrade installed with `cargo install`. | Tests on macOS and Linux. A log scan in tests finds no key bytes. |
| M2-D.8 | Merge acceptance: two simulated clients edit different fields of one task offline, then sync (AC-25). The losing value of a same-field edit appears in the activity log (S-5). | AC-25 passes. |
| M2-D.9 | Account identity and Inbox on join ([ADR 0005](adr/0005-account-identity-and-inbox.md)). | AC-35 passes. |
| M2-D.10 | Store and report records that cannot be applied. | One bad record does not stop a stream or a fresh recovery. |
| M2-D.11 | Once enrolled, the CLI finds the Inbox by the ID in the account identity record, not by name, and does not create a new one while it waits for the account's Inbox to arrive. The Inbox cannot be archived while sync is enabled ([ADR 0005](adr/0005-account-identity-and-inbox.md)). | A joined device has one Inbox before and after its first pull; archiving it is refused. |
| M2-D.13 | HTTPS transport for the sync client: a blocking `Transport` that trusts the operating system's certificate authorities, refuses plain HTTP except to loopback, applies timeouts, and maps connection failures to offline. M2-D.1 left it out. | Tests against a local relay; a certificate from an unknown authority is refused. |
| M2-D.11 | **Done 2026-12-15.** Fix the merge defects C1 to C5 in the [architecture review](m2-architecture-review.md#51-fix-before-a-second-device-syncs). | Tracker tasks `d656`, `d422`, `5259`, `409a` and `dc41` are done, with regression tests. |
| M2-D.12 | **Done 2026-12-17.** Update view tables incrementally. Every commit used to refold the whole log under the write lock: `add` took about 75 ms at 2,000 tasks, and it grew with the log. A commit now folds only the ops of the tasks it affects ([architecture §5.3](architecture.md#53-local-store-sqlite)), in any arrival order. | The view equals a rebuild for random ops in random arrival order. `add` stays under 100 ms at 20,000 tasks (`TRACKER_SCALE_TASKS=20000 just test-scale`). |

### Phase E — Daemon

| Task | Work | Done when |
| --- | --- | --- |
| M2-E.1 | `tracker daemon` main loop (§8.5): push, pull, a periodic timer, and store change detection through `data_version`. The interval is the config key `sync_poll_seconds`, default 300. | Sync runs with no command from the user (AC-28). |
| M2-E.2 | Local IPC for the CLI to wake the daemon after a write. A handshake carries the version, and a mismatched daemon is restarted. | A write triggers a sync within a short, tested interval. A version mismatch restarts the daemon. |
| M2-E.3 | Lifecycle: pidfile and lock, one daemon per store, and `tracker daemon start|stop|status|restart|install`. | Each subcommand is tested. A second start is refused cleanly. |
| M2-E.4 | `tracker daemon install` writes a launchd agent on macOS and a systemd user unit on Linux. | Installed units survive a reboot and start the daemon. |
| M2-E.5 | CLI integration: when sync is enabled, a command starts the daemon on demand if it is not running. If the daemon cannot run, the command still succeeds. | Tests with the daemon stopped, and with IPC unavailable. |
| M2-E.6 | Fallback: a short-lived detached sync worker when the daemon cannot be used. | A sync still happens after a write in the fallback path. |

### Phase F — Sync commands and UX

| Task | Work | Done when |
| --- | --- | --- |
| M2-F.1 | `tracker sync enable`: new account with a recovery phrase shown once with the loss warning (S-7), or join with an existing phrase (S-2, S-11). If joining renames a local Inbox, name it and show the `tracker move` command that empties it. Joining accepts `--phrase-stdin`. | A test for each path. The phrase is not written to disk or logs. AC-40 passes. |
| M2-F.2 | `tracker sync disable`: stops all network activity and keeps local data and the outbox. Re-enabling syncs the pending changes (AC-31). | A socket-level test shows no connection while disabled. |
| M2-F.3 | `tracker sync now`: runs a sync and exits non-zero on failure (AC-30). | Test for success, failure, and disabled states. |
| M2-F.4 | `tracker sync status` and `--json`: enabled state, last success, pending count, last error (AC-32). Also counts quarantined and rejected records. `tracker sync accept` applies quarantined ops on this device (M2-D.4). | Snapshot tests for text and JSON. |
| M2-F.5 | Failure warning: while sync fails, every command prints one line to stderr naming the problem, until a sync succeeds (AC-29). Local commands still succeed and are not slowed (S-12). Being offline is not a failure until seven days have passed with changes pending (S-13). | Tests with a failing server. A timing test shows a command does not wait on the network. |
| M2-F.6 | Network silence with sync disabled or never enabled (AC-24). | An integration test with a blocked network namespace or a transport that panics on use. |
| M2-F.7 | `tracker sync repair`, with `--relay` to move to another relay. | AC-36 passes. An interrupted repair can be run again. |
| M2-F.8 | `tracker sync devices` and `--json`: list enrolled devices, check their certificates, and mark the current one. | AC-39 passes. A device with an invalid certificate is reported as a relay fault. |
| M2-F.9 | Gate sync, daemon, and sync CLI commands behind a Cargo `sync` feature flag (omitting optional sync, crypto, and network dependencies when disabled; future `sharing` feature implies `sync`). Decide default features during implementation, and verify both `--no-default-features` and `--features sync` builds, CLI help/completions/JSON schemas, and `cargo tree`. | Both feature builds pass tests; without `sync`, `sync`/`daemon` commands and sync/crypto/network crates are absent from the binary and `cargo tree`. |

### Phase G — Multi-device verification and dogfooding

When the sync server and client exist, consider a Docker Compose scenario alongside M2-G.1: one server and at least two clients with separate `TRACKER_HOME` stores and device identities. Start with a synthetic dataset, verify offline edits converge after reconnect, then increase the task and operation counts and measure catch-up time. Keep the Compose scenario separate from the fast in-process tests and the real-device check (M2-G.2).

| Task | Work | Done when |
| --- | --- | --- |
| M2-G.1 | End-to-end test harness: an in-process server and three simulated clients with partitions, delays, duplicates and reordering. Include the scenarios listed at the end of both specifications. | The scenario suite passes: offline edits on all three, reconnect in different orders, identical views. |
| M2-G.2 | Real-device test: two physical devices (macOS and Linux) against one self-hosted server. | AC-25 and AC-26 pass manually. Steps are documented in [`runbook.md`](runbook.md), which also covers M2-E.4, M2-G.4 and M2-G.5. |
| M2-G.3 | Recovery test: a device is wiped and re-enrolled from the phrase. A lost phrase with no device is confirmed unrecoverable (S-7). Also restore a relay from an old backup and repair it (AC-36). | Documented results. **Results 2026-12-18**, automated in `crates/tracker-sync/tests/recovery.rs` and `repair.rs`: a wiped device re-enrolled from the phrase gets every task and the same person ID; another phrase names an account that does not exist, so without the phrase and every device nothing is recoverable; after a relay is restored from an older SQLite backup, sync reports the loss, and repair on the devices returns every op, so a newly joined device has all of them. |
| M2-G.4 | Dogfood with sync on two or more devices in parallel with later development, including long offline periods. | Ongoing validation, not a fixed-duration or release gate. No convergence failure and no silent data loss. |
| M2-G.5 | Documentation: sync setup, self-hosting, recovery, and what the server can and cannot see. Include how to start over after a leaked phrase or stolen device, and how to pipe the phrase from a password manager. | A second person could follow the self-hosting guide (tested once). |
| M2-G.6 | Independent security review of the encryption and wire specifications and their implementation: the gate for GA, and possibly for a beta, but not for the limited alpha (owner, 2026-12-21; PRD S-8, §14.1). Who reviews, the scope and the passing criteria are open ([OPEN-16](architecture.md)) and deferred by the owner until there is traction. A separate AI model alone is not sufficient (PRD §14.1). | The review is complete, its findings are fixed or accepted by the owner, and the GA gate below is checked. |

### M2 exit criteria

Checked 2026-12-19 against the tests named below, which run in `just ci` and GitHub Actions (TRK-134).

- [x] AC-24 to AC-32, AC-35, AC-36, AC-39 and AC-40 pass as automated tests:
  AC-24 `no_command_contacts_the_network_unless_sync_is_enabled`; AC-25 `merge.rs`; AC-26 `pull.rs` and `a_device_joins_with_the_phrase_on_stdin_and_gets_the_history`; AC-27 `relay_blindness.rs`; AC-28 `the_daemon_syncs_a_change_without_a_command` and `daemon.rs`; AC-29 `every_command_warns_while_sync_fails_until_a_sync_succeeds` and `being_offline_warns_only_after_seven_days_with_changes_pending`; AC-30 `sync_now_pushes_and_pulls_and_reports_failure_and_disabled_states`; AC-31 `a_disabled_store_contacts_nothing_and_re_enabling_syncs_pending_changes`; AC-32 `sync_status_reports_state_last_success_pending_and_errors`; AC-35 `adoption.rs`; AC-36 `repair.rs`, `recovery.rs` and `sync_repair_restores_a_relay_and_moves_to_another`; AC-39 `sync_devices_lists_every_device_and_marks_this_one`; AC-40 `a_device_joins_with_the_phrase_on_stdin_and_gets_the_history` and `joining_without_a_terminal_needs_phrase_stdin`.
- [x] The server cannot read content: `scripts/check-crate-deps` (in `just ci`) keeps `tracker-server` to `tracker-proto`, so it cannot depend on `tracker-crypto`, and `relay_blindness.rs` checks AC-27.
- [x] Crypto negative tests (wrong keys, tampering, invalid and forged records in `tracker-crypto/tests`) and the fuzz targets (`envelope`, `keyring_record`, `phrase`; the Fuzz job in CI) pass.
- [x] The three-client scenario suite (`three_clients_converge_through_partitions_duplicates_and_reordering`, seeded) and the real-device test (macOS and Linux, [`runbook.md`](runbook.md), TRK-54, 2026-12-18; AC-25 and AC-26 passed) end with identical views.
- [x] A crash at any point in push, pull or enrollment loses no data and needs no manual repair: `a_push_whose_response_is_lost_is_retried_without_duplicates`, `a_lost_pull_response_loses_nothing_and_duplicates_nothing`, `a_failed_commit_stores_none_of_the_page`, `an_interrupted_enrollment_resumes_with_the_same_device_key`, `an_interrupted_repair_can_be_run_again`.
- [x] Local commands never wait on the network, with and without the daemon: `a_command_never_waits_on_the_network` and `a_command_never_waits_on_the_network_with_the_daemon_running` (added 2026-12-19, which closed a gap: the first ran only with the daemon off).
- [x] `tracker-crypto` and `tracker-core` compile for `wasm32-unknown-unknown` (`just wasm-check`, in `just ci`).
- [x] A build without the `sync` feature omits `sync`/`daemon` commands and sync/network/crypto crates, and passes local tests (`just without-features`, in `just ci`).
- [ ] **GA gate (open):** independent security review (M2-G.6), deferred by the owner. There is no general release until this is resolved; the owner decides whether a beta also waits for it. Limited alpha releases to early testers do not (decided 2026-12-21).

Also open, outside this list: M2-G.5's second-person run of the self-hosting guide (TRK-57). M2-E.4's reboot check (TRK-44) passed on Linux on 2026-12-18 and on macOS on 2026-12-19.

## 6. After v1

### Future CLI enhancements (unscheduled)

- **One-shot add with dependencies** (Tracker task `87f9abe4`): support a command such as `tracker add "Title" --deps fce8,fb5c` to create a task and its dependency edges without a separate `dep add`. Validate blocker IDs, same-project rules, and cycles before committing so invalid input does not leave a partial capture. Decide whether `--deps` is comma-separated, repeatable, or both during implementation.
- **Pager for long result lists** (Tracker task `fcacf55d`): when human-readable views such as `list`, `next`, `find`, and `dep list` exceed the terminal height and stdout is a terminal, send them through `$PAGER`. Never invoke a pager for JSON, redirected output, completions, or non-interactive automation. Decide terminal-height fallbacks and explicit pager overrides during implementation, and test with a fake pager.

### M3 — TUI

- Design: [`2026-12-19-tui-design.md`](2026-12-19-tui-design.md) (approved 2026-12-19). Tasks: `tracker list --project tracker --label m3`; TRK-58 is blocked by all of them.
- Entry criteria: the CLI is stable. The store and core APIs support the queries the TUI needs.
- Work: move the CLI's application layer into a shared `tracker-app` crate, then a `tracker-tui` crate with `ratatui`, run as `tracker tui` or `tracker-tui`. Three columns: projects (with All projects) and views, the task list, task detail. It writes through the same library and refreshes on store change.
- Release: v2 ships the TUI with module docs across the workspace (TRK-175), as release binaries on GitHub like v1 (ADR 0011). Publishing to crates.io (TRK-119) is not part of it.
- Exit criteria: every task-management workflow from M0 and M1 is possible in the TUI (config, sync, daemon, admin and completions excluded; import only on first run). Changes appear in the CLI and TUI on refresh (PRD §12.2). The "keystrokes to capture and finish" measure is measurable (PRD §13).

### M4 — Sharing (Phase 1 and Phase 2a built)

- Status: Phase 1 is built and not yet released. What remains of it: the owner's dogfooding (TRK-227); TRK-60 closes it. Phase 2 is split. Removing a member (Phase 2a), [designed](2026-12-21-sharing-phase-2-design.md) and approved by the owner on 2026-12-22, is built: `tracker share remove`, roster records `03` and `04`, cut manifests, key updates, keyring record `08`, and repair with removals, as the specifications' sections on removing a member describe. What remains of it: the property test and container scenarios (TRK-285), the test of an owner's replacement device finishing a removal (TRK-288), and the bug of a forged `member.remove` on a device that was older when it arrived (TRK-295). Removing one of your own devices (Phase 2b) is [designed](2026-12-22-device-removal-design.md) and accepted with [ADR 0020](adr/0020-account-signed-device-list-and-rekey.md) and [ADR 0021](adr/0021-the-stream-owner-cuts-a-removed-device.md), and specified (TRK-291). Its Stage 1 is built: the device list, `tracker sync devices remove` and `retire`, device manifests and device cuts, as the specifications' sections on removing a device describe. Its Stage 2, changing the keys, is not built. Phase 3 (several relays and the rest) is an [outline](2026-12-21-sharing-phase-3-outline.md), not started.
- Design: [`2026-12-21-sharing-design.md`](2026-12-21-sharing-design.md) (approved 2026-12-21), with ADRs [0014](adr/0014-sharing-before-web-ui.md) to [0017](adr/0017-one-hybrid-encryption-key-per-account.md). Tasks: `tracker list --project tracker --label m4`; TRK-60 is blocked by all Phase 1 tasks.
- Entry criteria: M2 built. The hybrid KEM spike is done (design §11).
- Work, Phase 1: the specifications first (encryption and wire protocol), then share codes and key bundles, the owner-signed roster, invitations through a mailbox, authorship rules in the sync engine, people's names and assignment, the next-list rule, the `share`, `assign` and `unassign` commands, and system tests in containers. Behind a `sharing` Cargo feature that implies `sync`.
- Work, Phase 2a: the specifications' sections on removing a member, then the roster records and cut manifests in `tracker-proto`, key updates and keyring record `08` in `tracker-crypto`, the relay's routes and checks, the store's tables, the engine's removal, verdicts on closed epochs and repair, and `tracker share remove`. Tasks M4-2a.1 to M4-2a.12 in Tracker.
- Work, Phase 2b, Stage 1: the specifications' sections on removing a device, then device list entries, device manifests and the device cut in `tracker-proto`, the store's tables, the relay's routes and checks, the engine's device list, removal, retirement, device cuts and the one-time read of older streams, and `tracker sync devices remove` and `retire`. Tasks titled M4-2b in Tracker.
- Stage 2 of Phase 2b, new keys for the devices that remain, is planned in Tracker as tasks `M4-2c.1` to `M4-2c.13` (TRK-330 to TRK-342) and not built.
- Later phases, each planned in Tracker when it starts: Phase 3, several relays per client, private projects, standing grants, owner transfer and the export window.
- Release: Phase 1 ships as an alpha, like sync. The independent review (TRK-113) covers the sharing key model before general availability.
- Exit criteria, Phase 1: the PRD's sharing acceptance criteria (AC-44 to AC-52) pass; the system tests pass in CI; the owner has shared the `tracker` project between two accounts.

### M5 — Web UI (outlined)

- Entry criteria: M3 and M4 Phase 1 shipped. The browser spike in the web investigation is done: OPFS durability, two-tab concurrency, and crypto in WASM.
- Work: `tracker-web`. The core and crypto crates compiled to WASM, a browser store, enrollment as a device, and static assets served by the sync server. It includes the sharing features that exist by then.
- Exit criteria: functional parity with the CLI (PRD §12.3). The checks listed in the web investigation pass. A review of app delivery and trust is complete.

## 7. Risks and watch items

| Risk | Where | Response |
| --- | --- | --- |
| Op schema must stay readable forever once sync exists | M0-1.3, M1 | `kind_ver` and skip-unknown from day one. A replay corpus test from M1 onward. |
| Ranking weights need tuning during dogfooding | M0-3.1 | Weights live in one place with golden fixtures. They are not user-configurable in v1. |
| Fractional index keys grow long | M0-3.3 | Re-spacing ops. Watch key length in dogfooding. |
| FTS and view tables must stay in sync with the log | M0-4.8 | Both are rebuilt by `admin rebuild`. A periodic check during dogfooding. |
| The sync release is blocked on a review decision | M2 | The owner decides when there is traction. The owner's own use is allowed. |
| Hosted accounts and email (OPEN-18) | M2-F, M2-C.5 | Decide before hosted signup opens. Invite codes work with or without email. |
| Metadata leaks beyond the PRD's list | M2-C, M2-G.5 | The AC-27 test and a written list of what the server stores. |

## 8. Acceptance criteria coverage

| AC | Milestone | Task |
| --- | --- | --- |
| AC-1, AC-2, AC-4 | M0 | M0-5.2, M0-5.6 |
| AC-3, AC-24 (local part) | M0 | M0 exit: no network code |
| AC-5 | M0 | M0-5.2 |
| AC-6 | M1 | M1-1.5 |
| AC-7, AC-8 | M0 | M0-2.1, M0-5.2 |
| AC-9 to AC-12 | M0 | M0-3.1 to M0-3.3, M0-5.4, M0-5.5 |
| AC-13 | M0 | M0-5.4 |
| AC-14, AC-15 | M0 | M0-4.7, M0-4.8, M0-5.5 |
| AC-16, AC-17 | M1 | M1-1.1, M1-1.2 |
| AC-18 | M1 | M1-1.8, M1-1.9 |
| AC-19, AC-20 | M0 | M0-6.1, M0-6.2, M0-4.1 |
| AC-21 to AC-23 | M0 | M0-5.6 to M0-5.8 |
| AC-24 to AC-32 | M2 | M2-D, M2-E, M2-F |
| AC-35, AC-36 | M2 | M2-D.9, M2-F.7 |
| AC-39, AC-40 | M2 | M2-F.8, M2-F.1 |
| AC-37, AC-38 | M1 addition | M1-3.1 |
| AC-41 to AC-43 | M1 addition | M1-3.2 |
| AC-33, AC-34 | M0 | M0-5.9, M0-5.10 |

Every acceptance criterion in the PRD is covered by at least one task.

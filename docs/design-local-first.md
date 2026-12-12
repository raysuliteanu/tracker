# Tracker — Local-first architecture (proposal)

Status: **Proposal, under consideration (2026-10-31).** This is an alternative
to the server-authoritative design in [`design.md`](design.md), not a
replacement for it yet. Nothing here is implemented; the repo is still
scaffolding.

Motivation: the intrinsic interest of building it, and data ownership. The
reference point is `atuin` — local SQLite as the source of truth, with optional
sync to a server that can only ever see ciphertext.

**Chosen shape: build the part that cannot be retrofitted — the op log as source
of truth, and the merge semantics — and defer every transport. This proposal's
MVP contains no network code at all.**

---

## 1. What this reverses in `design.md`

| Decision | `design.md` | Here |
|---|---|---|
| Database | Postgres only | SQLite, local |
| Source of truth | Mutable tables; event log a side-effect | **Op log; tables are a materialized view** |
| Auth | argon2 + sessions + API tokens + setup links | **None** — single user, own machine |
| Orgs / roles | Multi-tenant, enforced `owner/admin/member` | **Dropped.** Project is the top unit. Org returns later as a *sync scope*, not an enforcement boundary |
| Concurrency | `version` + `If-Match` → 409 | Last-write-wins registers |
| Transport | axum HTTP + SSE | None in MVP; local daemon later for the web UI |
| Dev env | Docker Compose + Postgres + Jaeger | None needed |
| Isolation tests | org A cannot see org B | **Convergence tests** (any order → same state) |
| Observability | tracing + OTel + Jaeger | `tracing` only; OTel is speculative for a local CLI |

**Counterintuitively, this MVP is smaller than the server one.** Dropping the
server removes Postgres, Docker, Compose, all of auth, orgs, memberships, the
permission matrix, HTTP, SSE and the isolation suite. What remains is an op log,
a deterministic fold, and a CLI. The difficulty is subtle rather than large.

Carried over unchanged: fractional indexing, soft WIP limits,
archive-never-delete, work item types, labels, blocked+reason, `gh`-style CLI,
`just`-based CI, `insta` + `assert_cmd` tests.

**Soft WIP limits turn out to be load-bearing.** A hard limit is a global
invariant that cannot hold across disconnected replicas without someone losing
work on merge. Soft limits are computed on read and converge for free. Hard
limits become a relay-tier-only feature.

## 2. Op log

One append-only table, never updated. Per-replica chains make future sync a
trivial "my tips are `{A:17, B:4}`, send what follows" — no vector clocks, no
merkle trees at this scale.

```
ops(
  id           BLOB PK   -- ULID
  replica_id   BLOB      -- this machine
  seq          INTEGER   -- per-replica, monotonic
  parent       BLOB      -- previous op id in THIS replica's chain
  lamport      INTEGER   -- logical clock; cross-replica ordering
  wall_clock   INTEGER   -- display only, NEVER an ordering input
  kind         TEXT      -- 'card.moved', etc.
  kind_version INTEGER   -- forward-compat across replica versions
  payload      BLOB      -- self-contained, opaque serialized op
)
```

`payload` stays an **opaque, self-contained unit** so a future sync layer can
encrypt it wholesale without touching the log design.

**Deliberately deferred: op signing and encryption.** Both are retrofittable —
in tier 1 there is exactly one replica and no adversary, and pre-sync records
are trusted by definition. Building them now would be speculative.
`replica_id` / `lamport` / `parent` *are* included from day one, because they
make the fold deterministic by construction rather than by discipline.

## 3. Deterministic materialization

Total order over ops is `(lamport, replica_id)` — never wall clock. Folding in
that order produces the materialized tables (`projects`, `cards`,
`workflow_states`, `card_types`, `labels`), which are a cache:
`tracker admin rebuild` drops and replays them.

The property that must hold, and that proptest must prove: **shuffling op
application order yields byte-identical materialized state.**

## 4. Merge semantics

This is exactly where a generic CRDT library would make Kanban's judgment calls
silently and wrongly, which is the argument for a hand-rolled op log over
`cr-sqlite`, Automerge or Loro.

- `title`, `description`, `owner`, `type`, `blocked`, `blocked_reason` — LWW
  register, tiebroken on `(lamport, replica_id)`.
- **`state` and `position` move as one atomic pair.** Splitting them lands a card
  in one column holding a position computed for another.
- Concurrent fractional-index inserts between the same two neighbours — tiebreak
  by appending `replica_id` to the position key.
- Card `labels` — add-wins set; concurrent add+remove resolves to added.
- Card lifecycle — create + archive tombstone, never delete.
- **Orphaned cards.** Replica A deletes a workflow state (with `move_to`) while
  replica B moves cards into it. On merge those cards reference a state that no
  longer exists. Rule: relocate to the lowest-position state in the same
  category; `move_to` becomes advisory. Must not panic — needs an explicit test.
- Concurrently created duplicate project keys or label names — LWW on the name,
  deterministic rename of the loser.

## 5. Card keys — open decision

The one genuine casualty of coordination-free creation. Both shown in context.

**Option 1 — short random keys (Crockford base32, 5 chars):**

```
$ tracker card ls
KEY        TITLE                   STATE         OWNER
WEB-k3f9d  Fix login redirect      In Progress   me
WEB-7m2pq  Add rate limiting       Todo          —
WEB-q8xrt  Flaky auth test         Todo          me
$ tracker card mv WEB-k3f9d done
```

Stable forever, no coordination, works offline. Five characters keeps birthday
collision near 1.5% at 1000 cards per project; a local uniqueness check covers
everything but genuinely concurrent offline creation, which resolves by
deterministic rename. Loses "lower number is older".

**Option 2 — sequential with per-replica number blocks:**

```
$ tracker card ls
KEY      TITLE                    STATE         OWNER
WEB-42   Fix login redirect       In Progress   me
WEB-43   Add rate limiting        Todo          —
WEB-201  Flaky auth test          Todo          me      ← created on laptop
$ tracker card mv WEB-42 done
```

Perfect on one machine. As soon as a second machine exists, block boundaries
leak replica identity into the UI as unexplained jumps, and numbers stop
tracking creation order — which was the only reason to want them.

**Recommendation: Option 1.** Option 2 preserves the aesthetics of sequential
keys only in the single-machine case that Option 1 already handles, and degrades
precisely when multi-machine sync — the point of the exercise — arrives.

## 6. Workspace

```
crates/tracker-core/   domain, op log, fold, SQLite materialization,
                       fractional index, merge semantics
tracker-cli/           links tracker-core DIRECTLY (same machine, same trust
                       domain) — no HTTP in the MVP
tracker-server/        untouched placeholder until the daemon phase
tracker-web/           untouched placeholder
```

`design.md`'s rule that every client goes through the HTTP API becomes **"all
logic lives in `tracker-core`"** — the better form of the same constraint. When
the web UI arrives, `tracker serve` exposes core over localhost and tails the op
log for SSE.

Toolchain and dev tools managed with `mise`.

## 7. Phases

**Phase 0 — workspace & tooling.** `crates/tracker-core`; `mise.toml`;
`justfile` (`fmt-check`, `lint`, `test`, `ci`); `tracing` init.

**Phase 1 — op log & fold.** Schema, replica identity, lamport clock, append and
fold, `admin rebuild`. Convergence proptests land before any domain logic.

**Phase 2 — domain ops.** Projects, workflow states, card types, labels, cards;
create/edit/move/block/label/archive; fractional indexing; soft WIP warnings;
orphan relocation. Every rule in §4 gets a test.

**Phase 3 — CLI.** `gh`-style groups, `--json`, exit codes, config under
`$XDG_CONFIG_HOME/tracker/`.

**Phase 4 — file sync, still no network.** `tracker sync export <file>` /
`sync import <file>` exchanging op bundles. Validates the entire merge design
against real multi-machine use — over Dropbox, git, a USB stick — with zero
infrastructure, and is useful on its own. The cheapest possible proof that the
hard part works.

**Later, each its own design pass:** web UI + local daemon; LAN transport (mDNS
+ QUIC, pairwise anti-entropy — true gossip is overkill for a team of five);
relay tier with E2E encryption and op signing, which is also the only tier where
roles can be *enforced* rather than advisory.

## 8. Verification

- `just ci`: `cargo fmt --check`, `clippy -D warnings`, `cargo test`.
- **Convergence proptest** — random op sets applied in shuffled orders across
  simulated replicas produce identical state. This exercises multi-replica
  semantics with no network code, which is why Phase 4 can be deferred safely.
- **Rebuild equivalence** — `admin rebuild` equals incrementally materialized state.
- **Named merge-rule tests** — the `state`+`position` pair; add-wins labels;
  orphaned cards after concurrent state deletion; duplicate key rename.
- **CLI e2e** — `assert_cmd` + `insta` snapshots for table and `--json` output.
- **Phase 4 manual** — two replicas, diverge both offline, exchange bundles both
  directions, confirm identical boards.

## 9. Risks

- **Op schema migration is a permanent tax.** Replicas on different versions must
  merge each other's ops in both directions, so `kind_version` must be honoured
  and op kinds can essentially never be removed. This is the cost most
  underestimated in local-first projects.
- **Roles can never be enforced peer-to-peer.** A replica holding project data can
  modify any of it; authorization is advisory until a relay tier exists. Inherent
  to the architecture, not a gap in this proposal.
- **A browser cannot be a peer** without a local daemon, a Tauri shell, or a WASM
  replica. The local daemon is much the cheapest and preserves `design.md` §6.

## 10. Open decisions

1. Adopt this proposal, or keep `design.md`?
2. Card keys: Option 1 or Option 2 (§5).
3. If adopted, `design.md` needs a rewrite rather than a patch. Its reasoning
   stays valid for the relay tier, so preserve it rather than discard it.

## 11. On `atuin`

Confirmed from atuin's documentation: sync is end-to-end encrypted so the server
operator cannot read history; history is encrypted on the client before upload;
the key is generated at registration, never leaves the user's devices, is needed
to log in on another machine, and is unrecoverable if lost. Protocol V2 uses a
record store in which all data types share one sync path via tagged records.

The per-replica chaining, lamport ordering and merge rules in §2–§4 above are
**this project's design**, not documented atuin behaviour. Atuin's records are
immutable facts (shell history is never edited), so it does not need the merge
semantics a Kanban tool does.

Sources: <https://docs.atuin.sh/main/reference/sync/>, <https://atuin.sh/sync-shell-history/>

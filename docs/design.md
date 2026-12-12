# Tracker — Design

Status: **MVP design agreed (2026-09-22), pre-implementation.** This document
records decisions, not suggestions. Anything not yet decided is listed under
[Post-MVP](#10-post-mvp) or [Open items](#11-open-items).

Repo: `~/src/tracker`

---

## 1. Vision

A clean, simple, modern Kanban tool that is powerful and **agent-enabled**.

- **Kanban-first.** Someone who knows Kanban should be productive immediately:
  columns (states), WIP limits, work item types, blocked cards.
- **Good out-of-box defaults, customizable per tenant.** Workflow states, card
  types, and (post-MVP) card fields are configurable per organization via the
  web UI and CLI.
- **Live, collaborative.** Changes by one user appear for everyone on the board.
- **Agentic access is first-class**: a scriptable CLI now; MCP post-MVP.
- **Multi-tenant**: an `Organization` contains users (via membership) and projects.
- **Dashboards and reports** per tenant post-MVP (cycle time, throughput, CFD,
  WIP over time), which is why the event log exists from day one.

## 2. MVP scope

The MVP is **data model + server + CLI + web UI**, plus testing, CI (via
`just`), and a Docker dev/demo environment.

It is delivered as two sub-projects:

1. **Core** (this document): data model, server API, CLI, tests, CI, Docker.
   It must be shaped for the web UI (drag-and-drop move API, browser auth,
   generated TS types, live updates).
2. **Web UI**: needs its own design pass first. UX must be tight and modern,
   with drag-and-drop. `tracker-web/` is a placeholder until then.

The MVP demonstrates **multiple users per org** with card owners and proven
isolation between orgs.

Out of scope for this document: health endpoints (being reworked separately;
target is hand-rolled liveness/readiness).

## 3. Decisions summary

| Area | Decision |
|---|---|
| Backend | Rust |
| Web frontend | TypeScript + React |
| Database | **Postgres only** (no SQLite) |
| Tenant isolation | Shared schema with `org_id`, enforced via `OrgContext` in the service layer; DB-level composite FKs as backstop. Structured so schema-per-tenant or RLS can be added later without refactoring services. |
| Users | Global identities, may belong to many orgs; roles `owner / admin / member` |
| Auth | Email + password (argon2). Browser: session cookie. CLI/agents: personal API tokens. `admin init` bootstraps; `admin seed-demo` for demos. |
| Card fields (MVP) | title, description, type, state, owner, requester, labels, blocked (+ reason) |
| Card types | Per-org configurable table of **work item types** (Feature/Bug/Chore), seeded defaults. Class of service is post-MVP. |
| Card IDs | UUIDv7 internally; per-project human keys like `WEB-42` |
| Live updates | **Server-Sent Events**, per project, resumable via `Last-Event-ID` |
| WIP limits | Per state, **soft** in MVP (warn, don't block) |
| Errors | RFC 9457 `application/problem+json` |
| Pagination | Cursor-based on UUIDv7; board endpoint unpaginated |
| Concurrency | Card edits use `version` + `If-Match` (409 on stale); moves are last-write-wins |
| API contract | `tracker-api` crate; TS types generated via `ts-rs` |
| CLI UX | `gh`/`git`-style grouped subcommands |
| CI | Platform-neutral `justfile` (`just ci`); host (GitHub vs Codeberg) undecided |
| Dev/demo env | One `compose.yaml` with profiles: default, `demo`, `otel` |
| Observability | `tracing` + OpenTelemetry (OTLP) traces in MVP; metrics post-MVP |
| Tests | Unit + proptest, `#[sqlx::test]` service tests, in-process API tests, CLI end-to-end tests |

## 4. Architecture

### Workspace layout

Shared crates live under `crates/`; binaries stay at the top level.

```
Cargo.toml              workspace: tracker-cli, tracker-server, crates/*
rust-toolchain.toml     pinned toolchain (1.98)
justfile                fmt-check | lint | test | ci | dev | demo | db-* | gen-ts
compose.yaml            postgres (default) · migrate/seed/server (demo) · jaeger (otel)
Dockerfile              tracker-server image
.env.example            dev settings incl. DATABASE_URL
.sqlx/                  committed sqlx offline query metadata
docs/design.md

crates/
  tracker-api/          request/response DTOs, problem types, event payloads; ts-rs derive.
                        deps: serde, uuid, time. No sqlx, no axum.
  tracker-core/         domain types, services, repositories, OrgContext, auth
                        (argon2, token hashing), fractional ordering, event log,
                        migrations/{global,tenant}, testing helpers.
                        deps: tracker-api, sqlx. No axum.
tracker-server/         lib + bin `tracker-server`: axum routes → core services;
                        session/bearer auth; SSE; subcommands serve | migrate | admin.
tracker-cli/            bin `tracker`: clap subcommands → HTTP (reqwest).
                        deps: tracker-api only (tracker-server as dev-dependency for e2e tests).
tracker-web/            placeholder
```

**Hard rule:** every client (web UI, CLI, future MCP) goes through the same HTTP
API. The CLI never links `tracker-core`. Each route is a thin adapter over one
core service call. No UI-only business logic.

### Request flow

1. An axum extractor authenticates the caller (session cookie or bearer token).
2. It loads the membership for the org in the URL and builds
   `OrgContext { org_id, user_id, role }`. A non-member gets `404`.
3. A core service method checks permissions, validates input, and writes in a
   transaction. Every card mutation appends a `CardEvent` **in the same
   transaction**.
4. After commit, the event is broadcast in-process to that project's SSE
   subscribers.

### Designed-for-later: schema-per-tenant

- Tables are split into **global** and **tenant** sets with separate migration
  directories and migrators (`migrations/global/`, `migrations/tenant/`). Today
  both run against `public`; per-tenant schemas would run the tenant set per
  schema.
- All tenant data access goes through `OrgContext`. Today it scopes queries by
  `org_id`; later it could hand out a connection with `search_path` set to the
  org's schema, without changing services.
- No cross-org queries against tenant tables. Cross-org work reads global
  tables only. Tenant → global FKs (e.g. `cards.owner_id → users.id`) are fine.
- Globally unique IDs (UUIDv7) mean an org's data can be moved without
  rewriting keys.
- `org_id` stays on tenant tables even if it becomes redundant (also enables RLS).

## 5. Data model

All primary keys are UUIDv7; timestamps are `timestamptz`. Tenant tables use
**composite FKs including `org_id`** (e.g. `cards (org_id, project_id) →
projects (org_id, id)`), so the database rejects cross-org references.

### Global (`migrations/global/`)

| Table | Key columns |
|---|---|
| `organizations` | `slug` (unique), `name` |
| `users` | `email` (unique, lowercased), `display_name`, `password_hash` (null until setup) |
| `memberships` | PK `(org_id, user_id)`, `role` ∈ `owner / admin / member` |
| `sessions` | `user_id`, `token_hash`, `expires_at` |
| `api_tokens` | `user_id`, `name`, `token_hash`, `prefix`, `last_used_at`, `revoked_at` |
| `setup_links` | `user_id`, `token_hash`, `expires_at`, `used_at` |

Tokens and sessions belong to the user, not an org. The org comes from the URL,
and membership is checked on every request.

### Tenant (`migrations/tenant/`, all carry `org_id`)

| Table | Key columns |
|---|---|
| `workflows` | `name`, `is_default` |
| `workflow_states` | `workflow_id`, `name`, `category` ∈ `unstarted / started / done`, `position`, `wip_limit` (null = none) |
| `card_types` | `name`, `color`, `icon`, `position`, `is_default` |
| `labels` | `name` (unique per org, case-insensitive), `color` |
| `projects` | `key` (e.g. `WEB`, unique per org), `name`, `workflow_id`, `next_card_number`, `event_seq`, `archived_at` |
| `cards` | `project_id`, `number` (unique per project), `state_id`, `type_id`, `title`, `description`, `owner_id`, `requester_id`, `position`, `blocked`, `blocked_reason`, `version`, `archived_at` |
| `card_labels` | `(card_id, label_id)` |
| `card_events` | `project_id`, `seq` (unique per project), `card_id`, `actor_id`, `kind`, `data` (jsonb), `occurred_at` |

### Rules

- **Workflows** belong to the org; projects reference one. In the MVP all
  projects use the org default. Per-project workflows later need no schema change.
- **State categories** (`unstarted / started / done`) are fixed underneath
  user-defined names, so metrics stay valid however tenants rename or add columns.
- **Ordering**: `position` is a text fractional-index key compared with
  `COLLATE "C"`. It is used for states within a workflow and cards within a column.
- **Per-project write serialization**: every card mutation first locks its
  project row, then allocates `next_card_number` and `event_seq` from it. This
  makes the per-project `seq` strictly increasing in commit order, so SSE
  `Last-Event-ID` resume cannot skip events. (A global `bigserial` can commit out
  of order under concurrent transactions.)
- **Cards are archived, never deleted**, so event history stays intact for reports.
- **Deleting a state that still has cards** is rejected unless a `move_to`
  target state is given. The moves are recorded as events.
- **Seeded on org creation**: the default workflow (`Todo → In Progress → Done`),
  card types (`Feature`, `Bug`, `Chore`), no labels.
- **WIP limits** are soft: a move that exceeds the limit succeeds, the response
  carries `wip_exceeded`, and the event records it.

### Card events

`kind` values: `card.created`, `card.moved` (from/to state, position,
`wip_exceeded`), `card.updated` (field-level old/new), `card.assigned`,
`card.blocked`, `card.unblocked`, `card.labeled`, `card.unlabeled`,
`card.archived`. Workflow and state changes are recorded too, so reports can
rebuild the board as it was at any point in time.

### Card fields and future customization

- Built-in fields have fixed columns and **stable keys**: `title`, `state`,
  `type`, `description`, `owner`, `labels`, `blocked`.
- Core fields (`title`, `state`, `type`) are always required and can't be
  hidden. Post-MVP, others can be renamed (e.g. "Description" shown as "Note"),
  made optional or required, or hidden, via per-org field config. The column
  never changes.
- Custom fields (post-MVP) live outside `cards` (`jsonb` column or values table,
  decided then).
- The API always uses stable field keys, never display names, so field config
  can be added without breaking the API.

## 6. API

REST under `/api/v1`, tenant routes under `/orgs/{org_slug}`. Card keys are
unique within an org, so cards are addressed by key directly.

```
POST   /auth/login                 {email, password} → session cookie
POST   /auth/logout
POST   /auth/setup                 {setup_token, password, display_name}
POST   /auth/tokens                {email, password, name} → token (shown once)
GET    /me                         user + memberships
GET    /me/tokens · DELETE /me/tokens/{id}

GET    /orgs                       my orgs
GET    /orgs/{org}
GET|POST        /orgs/{org}/members            POST returns a setup link for new users
PATCH|DELETE    /orgs/{org}/members/{user_id}

GET             /orgs/{org}/workflows · /orgs/{org}/workflows/{id}
POST            /orgs/{org}/workflows/{id}/states
PATCH|DELETE    /orgs/{org}/states/{id}        rename · wip_limit · reorder (after/before) · DELETE ?move_to=
CRUD            /orgs/{org}/types · /orgs/{org}/labels

GET|POST        /orgs/{org}/projects
GET|PATCH       /orgs/{org}/projects/{key}     (+ POST …/archive)
GET             /orgs/{org}/projects/{key}/board
GET             /orgs/{org}/projects/{key}/events      SSE; Last-Event-ID = project seq
GET|POST        /orgs/{org}/projects/{key}/cards       filters: state, owner, label, type, blocked; cursor
GET|PATCH       /orgs/{org}/cards/{key}                PATCH requires If-Match: <version>
POST            /orgs/{org}/cards/{key}/move           {state, after?, before?}
POST            /orgs/{org}/cards/{key}/archive
PUT|DELETE      /orgs/{org}/cards/{key}/labels/{label_id}
GET             /orgs/{org}/cards/{key}/events         card history (paginated)
```

- **Move**: clients send neighbors (`after` / `before` card keys, or null), and
  the server computes the fractional position. This is what a drag-and-drop drop
  handler needs. `after`/`before` must be adjacent in the target column.
- **Blocking**: `PATCH` with `{blocked, blocked_reason}`.
- **Orgs** are created only by `tracker-server admin init` in the MVP.
- **Errors**: RFC 9457 problem+json with stable `type` URIs (e.g.
  `…/not-found`, `…/conflict`, `…/validation`).
- **Pagination**: cursor-based (UUIDv7 order) for growing lists; the board
  endpoint is unpaginated.

### Authentication

- **Browser**: `tracker_session` cookie (`HttpOnly`, `SameSite=Lax`, `Secure`
  unless `TRACKER_COOKIE_SECURE=false`). CSRF defense: mutating requests must be
  `application/json`.
- **CLI and agents**: `Authorization: Bearer trk_<32 random bytes, base62>`.
- Session IDs, tokens and setup-link tokens are high-entropy random values stored
  as **SHA-256 hashes**. Argon2 is used for passwords only.
- Failed logins return one generic error. Login rate limiting is post-MVP.
- An org the caller is not a member of returns **404**, not 403.
- **No CORS in the MVP.** Dev: Vite proxies `/api` (same origin). Production:
  the UI is served from the same origin by the server or a reverse proxy.

### Permissions

Checked in core services using `OrgContext.role`.

| Action | member | admin | owner |
|---|:-:|:-:|:-:|
| Read anything in the org; create, edit, move, block, label, archive cards; manage own tokens | ✓ | ✓ | ✓ |
| Create, edit, archive projects; edit workflows, states, card types, labels | | ✓ | ✓ |
| Add and remove members; set member/admin roles | | ✓ | ✓ |
| Grant or revoke owner; remove admins | | | ✓ |

The org's last owner can't be removed or demoted.

### Live updates (SSE)

- One in-process `tokio::sync::broadcast` channel; each subscriber filters by project.
- On connect with `Last-Event-ID`: subscribe to the live channel **first**, then
  replay events with `seq > last_id` from the database, then stream live events,
  skipping any `seq` already sent. Subscribing first means nothing is missed in between.
- A lagging subscriber is disconnected; it reconnects and catches up from the
  database, which is always the source of truth.
- Keep-alive comment every 15 s.
- Event payload is the `tracker-api` `CardEvent` type (also generated as TS).
- Post-MVP, with multiple server instances: Postgres `LISTEN/NOTIFY` replaces
  the in-process broadcast.

## 7. CLI (`tracker`)

`gh`/`git`-style grouped subcommands (clap derive), one module per group:

```
tracker auth     login | logout | status
tracker org      list | show | switch
tracker org member   list | add | role | remove
tracker project  list | create | show | switch
tracker board    [show] | watch
tracker card     create | list | show | edit | move | assign | block | unblock | label
tracker workflow show | state add | state rename | state reorder | state limit | state remove
tracker type     list | create | edit | remove
tracker label    list | create | edit | remove
tracker config   get | set | list
```

Examples:

```
tracker auth login [--server URL] [--email E] [--password-stdin]
tracker card create "Fix login redirect" [--type Bug] [--owner @me|EMAIL] [--label ui]...
tracker card list [--state S] [--owner @me] [--label L] [--blocked]
tracker card move WEB-42 "In Progress" [--after WEB-40 | --before WEB-41]   # default: bottom of column
tracker card block WEB-42 --reason "waiting on API keys"
tracker card edit WEB-42 [--title T] [--description-file PATH|-]
tracker board watch
tracker workflow state add "Review" --category started --after "In Progress" [--limit 3]
```

- **Config**: `$XDG_CONFIG_HOME/tracker/config.toml` (fallback `~/.config/tracker/`)
  holds server URL, current org and project. The token is in `credentials.toml`
  (mode `0600`); OS keychain is post-MVP. Env overrides: `TRACKER_SERVER`,
  `TRACKER_TOKEN`, `TRACKER_ORG`, `TRACKER_PROJECT`. Flags `--org` / `--project`
  override everything.
- **Output**: tables by default. `--json` prints `tracker-api` types exactly (a
  stable contract for scripts and agents). Errors and warnings (e.g. WIP exceeded)
  go to stderr; with `--json`, errors are the problem+json body.
- **Exit codes**: `0` ok, `1` error, `2` usage, `3` auth, `4` not found, `5` conflict.
- States, types and labels are matched by name, case-insensitively; ambiguous
  matches are errors.
- `card edit` fetches the current `version` and sends `If-Match` automatically.
- Password prompt without echo (`rpassword`), or `--password-stdin`.
- Dependencies: `clap`, `reqwest` (blocking; also reads SSE line by line),
  `serde`, `toml`, `anyhow`, `comfy-table`, `rpassword`.

## 8. Server runtime

- **Subcommands**: `serve`, `migrate`, `admin init --org-slug … --org-name …
  --email …` (prints a setup link for the first owner), `admin seed-demo`.
- **Config via environment only** (clap `env`): `DATABASE_URL`, `TRACKER_BIND`
  (default `0.0.0.0:8080`), `TRACKER_COOKIE_SECURE` (default `true`), `RUST_LOG`,
  standard `OTEL_*`.
- `serve` **exits if migrations are pending**; it never migrates itself.
- Graceful shutdown on SIGTERM: close SSE streams, drain in-flight requests.
- **Errors**: `tracker-core` defines a `thiserror` `CoreError` (`NotFound`,
  `Forbidden`, `Conflict { current_version }`, `Validation { field, message }`,
  `Unauthenticated`, `Internal`). The server maps these to problem+json.
  `Internal` is logged in full with the trace ID; responses carry only a generic
  message plus the trace ID.
- **Validation**: shape at deserialization into `tracker-api` types; rules in
  core (project key `^[A-Z][A-Z0-9]{1,9}$`, org slug, hex colors, length limits,
  valid move neighbors).
- **Observability**: `tracing` + `tracing-subscriber` (env filter; pretty in dev,
  JSON in the container); `tower-http` `TraceLayer` with request ID, org and user
  in the span; `tracing-opentelemetry` + OTLP exporter enabled only when
  `OTEL_EXPORTER_OTLP_ENDPOINT` is set. OTel crate versions pinned in the
  workspace, with a duplicate-version check in `just lint`.

### Demo data (`admin seed-demo`)

Created through the service layer (passwords hashed properly), idempotent:

- Org **Acme**: `alice@acme.test` (owner), `bob@acme.test` (member), and a
  sample project with cards across all states.
- Org **Globex**: `carol@globex.test` (owner), to show isolation.
- One shared demo password, documented in the README.

Seeding runs automatically only in the Compose `demo` profile and `just dev`.

## 9. Testing, CI and environments

### Test layers

1. **Unit** tests in `tracker-core`: fractional ordering (plus a `proptest`
   property: any sequence of moves keeps a valid strict order), key parsing, the
   permission table, workflow validation.
2. **Service/repository** tests with `#[sqlx::test(migrations = false)]` plus
   `tracker_core::testing::migrate(&pool)` (runs global then tenant migrations;
   `sqlx::test` supports only one migrator). Fixtures: `org()`, `user(role)`,
   `project()`, `card()`. **Isolation tests**: for every tenant resource, org B
   can't read, list, change or move org A's data.
3. **API** tests run the axum `Router` in-process (`tower::ServiceExt::oneshot`):
   auth, JSON, problem+json, `If-Match`, and SSE (a move emits the expected event).
4. **End-to-end CLI** tests in `tracker-cli/tests/`: start the server in-process
   on port 0, then run the `tracker` binary via `assert_cmd` with `TRACKER_SERVER`
   and a temp `XDG_CONFIG_HOME` (login, create project, add card, move, check
   board). `insta` snapshots cover table output, JSON output and problem+json.

`tracker-server` is a library plus binary (`app(state) -> Router` in `lib.rs`)
so tests build the real app.

### justfile

| Recipe | What it does |
|---|---|
| `db-up` / `db-down` / `db-reset` | Start (and wait for), stop, or wipe the Compose Postgres |
| `fmt-check` | `cargo fmt --all --check` |
| `lint` | `clippy --workspace --all-targets -D warnings`, `cargo sqlx prepare --check`, OTel duplicate-version check |
| `test` | `db-up`, then `cargo test --workspace` |
| `gen-ts` | Export `ts-rs` types to `tracker-web/src/api/generated/` |
| `ci` | `fmt-check` + `lint` + `test` + generated-TS up-to-date check + `docker build` |
| `dev` | `db-up`, `migrate`, `seed-demo`, `cargo run -p tracker-server -- serve` |
| `demo` / `demo-down` | `docker compose --profile demo up --build` / down |

CI host (GitHub or Codeberg) is undecided; whichever is chosen runs `just ci`.

### compose.yaml

- `postgres` (default profile): `postgres:17`, published on **port 55432**,
  `pg_isready` container healthcheck, named volume.
- `migrate` → `seed` → `server` (`demo` profile): the same image running
  `tracker-server migrate`, `admin seed-demo`, `serve`, chained with
  `depends_on: service_completed_successfully`. Server on `localhost:8080`.
- `jaeger` (`otel` profile): all-in-one with OTLP; UI at `localhost:16686`.
- Committed `.env.example`; `.env` is gitignored.

### Dockerfile

Multi-stage: `rust:1.98` + `cargo-chef` for dependency caching,
`SQLX_OFFLINE=true cargo build --release -p tracker-server`; runtime
`debian:bookworm-slim`, non-root user, `tracker-server` only (migrations
embedded via `sqlx::migrate!`).

`.sqlx/` offline metadata is committed so Docker builds, clippy and editors work
without a database.

## 10. Post-MVP

- **Web UI**: separate design pass first (board by state, card detail panel,
  activity stream, drag-and-drop via e.g. `dnd-kit`).
- **Card field configuration**: rename, optional/required/hidden for built-in
  fields; custom fields.
- **Hard WIP limits**: per-state `wip_enforcement` (soft or hard) chosen by the
  tenant, together with **class of service** (Standard / Expedite / Fixed Date /
  Intangible) as its own per-org configurable table, and Expedite exemption rules.
  Class of service is distinct from work item type: type is *what kind of work*,
  class of service is *how urgently it is pulled*.
- **Dashboards and reports** per tenant: cycle time, throughput, CFD, WIP over
  time, blocked time. All derived from `card_events`.
- **MCP server** (in-process in `tracker-server` or a separate `tracker-mcp`
  over HTTP; decide then).
- **CLI shell completions** command.
- **Agent skill** definition for working with the CLI and MCP.
- Comments and a per-project activity/chat feed; WebSocket only if truly
  bidirectional messaging is needed.
- Per-project workflows; moving cards between projects (old key kept as alias).
- `POST /orgs` (self-service org creation), OIDC login, email delivery for
  setup links, login rate limiting, OS keychain for CLI credentials.
- HTTP metrics and `tokio-metrics` as OTel instruments.
- Multi-instance SSE fan-out via Postgres `LISTEN/NOTIFY`; optional Postgres RLS.

## 11. Open items

- CI host: GitHub or Codeberg.
- Health endpoints: being reworked separately (hand-rolled liveness/readiness,
  DB check in readiness only).

## 12. Roadmap (MVP)

**Phase 0 — Workspace and tooling**
- [ ] `crates/tracker-api`, `crates/tracker-core`; `tracker-server` as lib + bin
- [ ] `rust-toolchain.toml`, `justfile`, `compose.yaml` (postgres), `.env.example`
- [ ] `tracing` + OTel init; server subcommands and env config

**Phase 1 — Data model and core services**
- [ ] Global and tenant migrations; `testing::migrate` helper and fixtures
- [ ] Fractional ordering + proptest
- [ ] `OrgContext`, `CoreError`, permission checks
- [ ] Services: orgs (with seeded defaults), members, workflows/states, card
      types, labels, projects, cards (create/edit/move/block/label/archive)
- [ ] `card_events` written in the same transaction; per-project serialization
- [ ] Isolation tests for every tenant resource

**Phase 2 — Authentication**
- [ ] Argon2 passwords, sessions, API tokens, setup links
- [ ] `admin init`

**Phase 3 — HTTP API**
- [ ] Routes, auth extractors, problem+json, `If-Match`, cursor pagination
- [ ] SSE with `Last-Event-ID` replay
- [ ] API tests; `ts-rs` generation (`just gen-ts`)

**Phase 4 — CLI**
- [ ] Command groups, config/credentials, env overrides, `--json`, exit codes
- [ ] End-to-end tests with `assert_cmd` + `insta`

**Phase 5 — Demo environment**
- [ ] `admin seed-demo`
- [ ] Dockerfile; Compose `demo` and `otel` profiles; `just demo`
- [ ] README: running dev and demo

**Phase 6 — Web UI**
- [ ] Separate design session and spec, then implementation

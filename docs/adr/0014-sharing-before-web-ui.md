# 0014. Build sharing before the web UI

- Status: accepted
- Date: 2026-12-21
- Deciders: Tracker owner

## Context

The [PRD](../prd.md#15-release-plan) and the
[implementation plan](../implementation-plan.md) put the web UI at M4 (v3) and
sharing after it. v1 (CLI and personal sync) and v2 (TUI) are built. The web UI
needs a browser store, a WebAssembly build of the core and a review of how the
app is delivered. Sharing needs keys for people, membership and a security
review of its key model. Each is a large milestone, and only one can be next.

## Decision

Sharing is milestone M4 and release v3. The web UI is M5 and v4. Sharing ships
in three phases, each of which may be its own release
([design](../2026-12-21-sharing-design.md)):

1. Invite a person to a project, read and edit together, assign tasks,
   authenticated authorship. Both people use the same relay.
2. Remove a member, rotate keys, remove a device.
3. Several relays per client, private projects, standing grants, owner
   transfer, the export window.

## Considered options

### Option A — Web UI first, as planned — pros / cons

Reaches people who do not use a terminal, and the investigation is done. It
adds no capability: the CLI and TUI already cover personal use. Sharing would
later have to be built for three front ends at once.

### Option B — Sharing first — pros / cons

Adds what Tracker cannot do today, and is the "path to sharing" that the
[product brief](../product-brief.md) positions it on. The web UI is then
designed once, with sharing in it. Sharing users need a terminal until M5, and
the security review grows before any release beyond alpha.

### Option C — Both in parallel — pros / cons

No ordering decision. The browser peer would be built against a key model that
is still changing.

## Consequences

The PRD, architecture, README and plan change their milestone order. `tracker-web`
stays deferred, and the `wasm-check` on `tracker-core` and `tracker-crypto`
stays, so new sharing code must build for WebAssembly. The independent review
(TRK-113) covers the sharing key model before general availability. The web UI
design starts from a product that already has members, names and assignment.

## Links

- [Sharing design](../2026-12-21-sharing-design.md)
- [Web UI investigation](../web-ui-wasm-investigation.md)

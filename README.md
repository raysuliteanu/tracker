# Tracker

Tracker is an offline-first personal task CLI. M0 stores all data locally in SQLite and performs no network operations.

## Project status

Tracker is a work in progress and is not yet a stable release. The current builds are intended for the owner's testing and dogfooding; interfaces and stored formats may change.

- **M0 — Dogfood CLI:** implemented, including local projects and tasks, ranking, search, configuration, JSON output, completions, export/import, and the agent skill. Dogfooding continues in parallel and is not a fixed-duration milestone gate.
- **M1 — Dependencies and recurrence:** implemented, including task blockers, cycle handling, and recurring tasks. Real-world validation continues in parallel.
- **M2 — Personal sync:** planned encrypted multi-device sync and background synchronization.
- **M3 — TUI:** planned terminal interface over the same core and store.
- **M4 — Web UI:** planned browser peer, building on the core's WebAssembly compatibility.

M0, M1, and M2 make up the planned v1. See `docs/implementation-plan.md` for task-level details and `docs/dogfood.md` for the current dogfood checklist.

## Install

Install Rust with `rustup`, then install Tracker from this checkout:

```sh
cargo install --path crates/tracker-cli
```

The `tracker` binary is installed in Cargo's binary directory, normally `~/.cargo/bin`.

## Build and test from a fresh checkout

The Rust toolchain is pinned in `rust-toolchain.toml`. `rustup` selects it automatically.

```sh
rustup target add wasm32-unknown-unknown
mise install
cargo install cargo-deny cargo-nextest cargo-audit
just ci
```

`just ci` runs formatting, Clippy with warnings denied, `nextest`, `cargo deny`, `cargo audit`, the crate dependency rules, and the WebAssembly compatibility check for `tracker-core` and `tracker-crypto`. For local line coverage (`just coverage`), install `rustup component add llvm-tools` and `cargo-llvm-cov >= 0.9.3` (earlier releases miss test binaries produced under Cargo 1.100's `build-dir` layout).

`just fuzz` runs each fuzz target in `fuzz/` for 30 seconds; it needs the pinned nightly toolchain and the `cargo-fuzz` that `mise install` provides.

The server's storage tests need Postgres. `just test-postgres` runs them against a throwaway Postgres in Docker; elsewhere they are skipped, except in CI, where `TRACKER_TEST_POSTGRES_URL` must be set.

## Isolated M0/M1 checks

With Docker running, use `just docker-test` to build a release test image and run
CLI capture tests, historical replay, and the 2,000-task latency check. The test container runs
without networking or host mounts and never reads the dogfood store. Building
the image may download Rust dependencies. Replay also runs in the regular test
suite; latency is opt-in because timings vary with hardware and load.

- `just test-scale` runs the same latency workload natively, on the owner's machine.
- `TRACKER_SCALE_TASKS=5000 just docker-test` runs a larger workload. The same
  threshold applies, so larger runs may fail; this does not invalidate the
  2,000-task result.

The latency test measures five full CLI invocations of each command after
warm-up, excluding setup, and reports the median and maximum. At 2,000 tasks,
median `next` / `add` times were **6.5 / 60.6 ms** in Linux arm64 Docker and
**10.8 / 79.3 ms** on native arm64 macOS (both below 100 ms).

Once sync is available, the [M2 plan](docs/implementation-plan.md#phase-g--multi-device-verification-and-dogfooding)
describes where a multi-container test can fit.

## First use

```sh
tracker add "Write my first task"
tracker next
tracker start <task>
tracker done <task>
```

The first command creates an Inbox project. Tasks are named by project key and number, such as `INBOX-1`; see [task names](docs/cli.md#task-names).

Use `--json` before any data command for versioned JSON:

```sh
tracker --json add "Read the JSON schema"
tracker --json next --explain
```

See [the CLI reference](docs/cli.md), [JSON schema reference](docs/json-schema.md), and [data paths](docs/data-paths.md).

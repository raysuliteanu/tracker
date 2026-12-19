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

Each release on GitHub has prebuilt `tracker` and `tracker-server` binaries for macOS and Linux, on arm64 and x86_64. Either download the archive for your machine from the [releases page](https://github.com/raysuliteanu/tracker/releases), check it against its `.sha256` file, and put the binary on your `PATH`, or install with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), which downloads the same archive:

```sh
cargo binstall --git https://github.com/raysuliteanu/tracker tracker-cli
cargo binstall --git https://github.com/raysuliteanu/tracker tracker-server   # only for a relay
```

`--git` is needed because Tracker is not published on crates.io.

To build from this checkout instead, install Rust with `rustup`, then:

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

## Releasing

Releases are built by [dist](https://opensource.axo.dev/cargo-dist/), configured in `dist-workspace.toml`; `mise install` installs it and `git-cliff`. To release version `X.Y.Z`:

1. Set `version = "X.Y.Z"` in `crates/tracker-cli/Cargo.toml` and `crates/tracker-server/Cargo.toml`, update the changelog with `git-cliff --tag vX.Y.Z -o CHANGELOG.md`, run `just ci`, and commit. `git-cliff` builds the changelog from the conventional commit messages (`cliff.toml`); dist uses that version's section as the release notes.
2. Tag that commit `vX.Y.Z` and push the tag, for example with `git tag vX.Y.Z <commit>` and `git push origin vX.Y.Z`.
3. The tag starts `.github/workflows/release.yml`, which builds both binaries on each platform and creates the GitHub release with the archives and checksums.

`dist plan` shows what a release would contain, and `dist build --artifacts=local` builds this machine's archives into `target/distrib`. After changing `dist-workspace.toml`, run `dist generate` to update the workflow.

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

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Tracker by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

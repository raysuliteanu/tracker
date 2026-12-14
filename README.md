# Tracker

Tracker is an offline-first personal task CLI. M0 stores all data locally in SQLite and performs no network operations.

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

`just ci` runs formatting, Clippy with warnings denied, `nextest`, `cargo deny`, `cargo audit`, and the WebAssembly compatibility check for `tracker-core`.

## First use

```sh
tracker add "Write my first task"
tracker next
tracker start <task-id-prefix>
tracker done <task-id-prefix>
```

The first command creates an Inbox project. Task IDs are shown as the shortest unique prefix of at least four characters; any unambiguous hexadecimal prefix is accepted.

Use `--json` before any data command for versioned JSON:

```sh
tracker --json add "Read the JSON schema"
tracker --json next --explain
```

See [the CLI reference](docs/cli.md), [JSON schema reference](docs/json-schema.md), and [data paths](docs/data-paths.md).

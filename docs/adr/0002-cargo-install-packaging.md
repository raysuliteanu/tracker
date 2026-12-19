# 0002. Use cargo install for M0 packaging

- Status: superseded
- Date: 2026-12-13
- Deciders: Tracker owner and implementation agent
- Superseded by: [0011](0011-prebuilt-release-binaries.md)

## Context

M0 needs one install method that works on macOS and Linux without requiring users to invoke a binary from `target/debug`. Tracker is currently a single-user Rust application with no release infrastructure.

## Decision

Use `cargo install --path crates/tracker-cli` as the M0 install method. The command builds and installs `tracker` into Cargo's binary directory. Verify the installed binary on macOS and Ubuntu CI. Revisit Homebrew and prebuilt release archives when Tracker is released to other users.

## Considered options

### Cargo install — pros / cons

Uses the pinned Rust workspace, works on both target platforms, and requires no new release service. It requires a Rust toolchain and compilation time on each machine.

### Homebrew tap — pros / cons

Convenient on macOS and Linux, but adds formula, hosting, update, and release-signing work before M0 needs it.

### Downloadable release binaries — pros / cons

Avoids local compilation but requires cross-platform build, signing, and update infrastructure that is not justified for the dogfood milestone.

## Consequences

The README's installation command is the supported M0 path. Later user-facing releases can add other methods without changing the CLI or data layout.

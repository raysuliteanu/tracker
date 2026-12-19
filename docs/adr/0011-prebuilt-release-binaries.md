# 0011. Release prebuilt binaries with dist

- Status: accepted
- Date: 2026-12-19
- Deciders: Tracker owner
- Supersedes: [0002](0002-cargo-install-packaging.md)

## Context

[ADR 0002](0002-cargo-install-packaging.md) chose `cargo install --path
crates/tracker-cli` as the M0 install method and said to revisit prebuilt
archives when Tracker is released to other users. Installing that way needs a
Rust toolchain and a build on every machine, including a relay host. The owner
wants release binaries regardless of other choices (TRK-118), installable by
download or with `cargo binstall`, and already releases the Dreidel project
with `dist`.

## Decision

- [dist](https://opensource.axo.dev/cargo-dist/) builds `tracker` and
  `tracker-server` for macOS and Linux on arm64 and x86_64, each on a native
  GitHub runner, when a `vX.Y.Z` tag is pushed, and attaches `.tar.xz` archives
  and checksums to the GitHub release (`dist-workspace.toml`,
  `.github/workflows/release.yml`).
- Each binary crate declares its archive layout for `cargo binstall`; Tracker is
  not on crates.io, so binstall needs `--git` (crates.io is TRK-119, undecided).
- `scripts/release` bumps both crates together, regenerates `CHANGELOG.md` with
  `git-cliff`, runs `just ci`, pushes `main` and tags the pushed commit, after
  the push because jj signs commits as it pushes them.
- `cargo install --path crates/tracker-cli` stays supported for building from
  source.

## Considered options

### Option A — dist release archives — pros / cons

No toolchain needed to install; one workflow builds every platform; the owner
knows it from Dreidel. A generated workflow to keep in step with
`dist generate`, and archives are not signed beyond checksums.

### Option B — Keep cargo install only — pros / cons

Nothing to maintain. Every user and relay host needs Rust and a full build, and
there is nothing for `cargo binstall` to download.

### Option C — Homebrew and distribution packages — pros / cons

Familiar installs per platform. Several packaging formats to maintain before
there are users; can be added later on top of the release archives.

## Consequences

- Windows binaries follow when Windows is supported.
- The first tag push is the release workflow's first real run (TRK-118).
- The README and the user guide document installing from a release.

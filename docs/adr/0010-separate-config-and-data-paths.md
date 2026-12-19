# 0010. Keep config and data in separate directories

- Status: accepted
- Date: 2026-12-19
- Deciders: Tracker owner

## Context

Tracker kept `config.toml`, the database, the device's sync secrets and the
daemon's files in one platform data directory: XDG data on Linux,
`~/Library/Application Support` on macOS ([architecture](../architecture.md),
AC-20). The owner uses Linux and macOS with a dotfile manager and wants the
configuration in the same place on both, such as `~/.config`, and kept apart
from the data. A dotfile repository must never receive the database or the
secrets.

## Decision

- `config.toml` lives in a config directory: `${XDG_CONFIG_HOME:-~/.config}/tracker`
  on Linux. On macOS it is `$XDG_CONFIG_HOME/tracker` when that is set,
  `~/.config/tracker` when `config.toml` exists there, else Application Support.
- Everything else lives in the data directory: XDG data on Linux, Application
  Support on macOS, or `data_dir` from `config.toml`.
- `TRACKER_HOME` keeps everything in one directory and ignores `data_dir`.
- A `config.toml` left in the data directory by older versions moves to the
  config directory on first use, unless one is already there.
- `data_dir` is edited in the file, not with `config set`, because the data must
  be moved with it. `tracker setup` (proposed) will offer both locations and do
  the move.

## Considered options

### Option A — Separate directories, macOS follows `~/.config` when present — pros / cons

The same dotfiles work on both platforms, and nothing secret is in the config
directory. Two places to look instead of one, and macOS has a lookup rule rather
than one fixed path.

### Option B — One directory, chosen with an environment variable — pros / cons

Simplest code. Config and data stay together, so a dotfile repository would
hold the database and secrets, and every shell and service needs the variable.

### Option C — Separate directories with fixed platform defaults only — pros / cons

No lookup rule on macOS. Users who want `~/.config` on macOS would need
`XDG_CONFIG_HOME` in every environment, including launchd services.

## Consequences

- `StorePaths` locates the two directories; `home()` is the data directory.
- `daemon install` writes `XDG_CONFIG_HOME` and `XDG_DATA_HOME` into the service
  file when they are set, so the daemon opens the same store.
- The [user guide](../../USER_GUIDE.md#where-files-live) documents the rules (first in docs/data-paths.md).

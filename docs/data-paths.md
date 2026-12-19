# Data paths

Tracker keeps its configuration and its data in separate directories, so the
configuration can live in a dotfile repository without the database or the
device's sync secrets ([ADR 0010](adr/0010-separate-config-and-data-paths.md)).

| | Linux | macOS |
| --- | --- | --- |
| Config (`config.toml`) | `${XDG_CONFIG_HOME:-~/.config}/tracker/` | `~/Library/Application Support/tracker/`, or `$XDG_CONFIG_HOME/tracker/` when that is set, or `~/.config/tracker/` when `~/.config/tracker/config.toml` exists |
| Data | `${XDG_DATA_HOME:-~/.local/share}/tracker/` | `~/Library/Application Support/tracker/` |

The data directory holds the database (`tracker.sqlite3`), the device's sync
secrets when they are kept in a file (`secrets/`), and the sync daemon's log,
lock and socket. Nothing in the config directory is secret.

To use the same layout on Linux and macOS, for example with a dotfile manager,
keep `config.toml` in `~/.config/tracker/` on both and set `data_dir` in it:

```toml
schema_version = 1
data_dir = "~/.local/share/tracker"
```

`data_dir` is an absolute path or starts with `~/`. Changing it does not move
any data: stop the daemon (`tracker daemon stop`), move the data directory's
contents to the new place, then edit `config.toml` (`tracker config edit`).
`tracker config set` does not change `data_dir`, for that reason.

Older versions kept `config.toml` in the data directory. On Linux, and on macOS
with `XDG_CONFIG_HOME` set, the first command moves it to the config directory,
unless one is already there.

Set `TRACKER_HOME` to keep everything, config included, in one directory
instead; `data_dir` is then ignored. `tracker config path` prints the config and
database paths in use. `tracker daemon install` records `TRACKER_HOME`, or
`XDG_CONFIG_HOME` and `XDG_DATA_HOME`, in the service file, since a service
does not see the shell's variables.

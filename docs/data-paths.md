# Data paths

Tracker stores its database and configuration in one platform data directory:

- macOS: `~/Library/Application Support/tracker/`
- Linux: `${XDG_DATA_HOME:-~/.local/share}/tracker/`

Set `TRACKER_HOME` to override that directory. The database is `tracker.sqlite3` and the configuration is `config.toml` within it. `tracker config path` prints both paths.

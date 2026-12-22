# Store fixtures

Synthetic stores written by released schema versions, for migration tests.
Never regenerate one with current code: its value is that an older version
wrote it.

- `v20.sqlite3`: schema version 20, written through the `tracker-store` API at
  jj change `vwqvxrvm` (TRK-213, before version 21) and saved with
  `VACUUM INTO`, so it needs no WAL. It holds a project with two tasks, a
  label and a dependency; a `member.invite` and a pulled `member.set`; an
  enrollment with its Inbox; confirmed and proposed keyring records; outbox
  rows, one with an envelope; a quarantined op; a rejected record; and a
  sync success.

# Historical replay fixtures

These files contain only synthetic work from isolated stores. Keep the log
bodies unchanged: their CBOR bytes are what make this a compatibility test.

- `m0.log.json` and `m0.sqlite3` came from the M0 CLI at jj change `nppuukwymlqr`
  (SQLite schema v4). The workload creates and renames a project, sets explicit
  ranking, then captures, edits, labels, starts, and completes a task. The
  database is a SQLite backup with no WAL required. The expected state is the
  historical export with only the later empty recurrence and dependency fields
  added for the current export shape.
- `m1.log.json` extends that log using the M1 dependency/recurrence export build
  (jj change `nvqlopvwulqq`, schema v7). It adds and removes dependency edges,
  edits a recurrence rule, and completes a recurring parent to create a child.
  `m1.state.json` is the resulting state export.

Replay compares the current exported state to these frozen expectations,
checks that the operation log is preserved, and checks that rebuilding
preserves the full materialized view. The M0 database also exercises opening
and migrating an actual historical store. Add new fixtures for new formats;
do not regenerate historical logs with the current CLI to make failures pass.

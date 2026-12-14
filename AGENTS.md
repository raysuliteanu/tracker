# Tracker project instructions

## Dogfood workflow

Record bugs discovered in Tracker as tasks in the `tracker` project, using the
`bug` label and reproduction notes:

```sh
tracker add "Bug: <short description>" \
  --project tracker \
  --label bug \
  --notes $'Steps to reproduce:\n1. ...\n\nExpected:\n...\n\nActual:\n...'
```

The agent working a bug should also update its status:

1. Run `tracker start <task-id>` before implementing the fix.
2. Add or update the regression test and verify the fix.
3. Run `tracker done <task-id>` only after verification succeeds.

Use `--project tracker` explicitly for bugs found while working in another
project. Check open bug work with `tracker list --project tracker --label bug`.
Dogfooding is ongoing parallel validation, not a fixed-duration milestone gate.
Keep M0-7.6 active while dogfooding; do not complete it based on elapsed time
alone.

## CLI documentation

Whenever a CLI command or its options change, keep `skills/tracker/SKILL.md` in
sync with `docs/cli.md` and the generated JSON schemas. Treat agent-skill
updates as part of the same task, not as optional follow-up documentation.

# Tracker project instructions

## Tracking work with Tracker

This project tracks its own work in Tracker, in the `tracker` project, whose tasks
are named `TRK-<number>`. Use these names in commit messages, in messages, and in
working papers: designs, plans, runbooks and ADRs. Keep them out of what users and
reviewers read, since the project is private and the names mean nothing to them:
the README, `USER_GUIDE.md`, `ARCHITECTURE.md`, `SECURITY.md`, `CONTRIBUTING.md`,
the specifications (`docs/sync-encryption.md`, `docs/sync-wire-protocol.md`),
`docs/glossary.md`, `docs/self-hosting.md`, `skills/` and `editors/`. There, say
what is planned or missing in words. A name such as `TRK-12` as an example of a
task name is fine anywhere. Pass
`--project tracker` to the commands that choose or filter a project (`add`, `next`,
`list`, `find`, `labels`): the default project is usually a different one. Commands
that take a task name (`view`, `start`, `done`, `wait`, `edit`, `dep`, ...) need no
`--project` and reject it, since `TRK-<number>` already names the project. See
`skills/tracker/SKILL.md` for the full command reference.

### Regular work

Choose a task that is not marked blocked:

```sh
tracker next --project tracker --label m2
tracker view <task>
```

1. Run `tracker start <task>` before changing anything. If the task is already
   active, `start` changes nothing and warns on stderr that someone else may
   be working on it, and since when; ask before continuing.
2. Read what the notes point to. For M0–M2 tasks, the row in
   `docs/implementation-plan.md` is authoritative, not the task title. From
   M3 on, the task in Tracker is the plan: its notes point to the design
   section it implements.
3. Write a failing test, implement, and run `just ci`.
4. Run `tracker done <task>` only after verification succeeds.

If you stop before finishing, do not mark the task done. Run
`tracker wait <task>` if it needs a decision or an outside event, otherwise
leave it active, and tell the user what remains.

Label every new task:

| Label | Use for |
| --- | --- |
| `m1`, `m2`, `m3`, ... | Work from the implementation plan, by milestone |
| `bug` | Defects in Tracker; add the milestone label too if it blocks one |
| `enhancement` | Improvements that are not in the plan |

Start the title of a plan task with its ID, such as `M2-B.1` or `M3-A.1`.
Plan task-level work in Tracker, not in markdown: this is how Tracker is
dogfooded. Markdown holds the overall plan and designs, for review. For
M0–M2, point a task's notes to its plan row instead of copying the text, and
change the plan and Tracker together. From M3 on, the task list exists only in
Tracker; record dependencies there (`tracker dep add <task> <blocker>`).

Record work you discover but will not do now as a new task, instead of leaving a
TODO or widening the current change.

### Bugs

Record every bug you find in Tracker, even if you fix it right away or find it
while working in another project. Check for an existing report first:

```sh
tracker find "<keyword>" --project tracker
tracker add "Bug: <short description>" \
  --project tracker \
  --label bug \
  --notes $'Steps to reproduce:\n1. ...\n\nExpected:\n...\n\nActual:\n...'
```

To fix one, follow the steps for regular work, and reproduce the bug with a
failing regression test before changing the code.

### Protecting the real data

- Use the installed `tracker` for task tracking. A development build can upgrade
  the user's database to a schema that the installed version cannot open.
- Run development builds only against a temporary store:
  `TRACKER_HOME="$(mktemp -d)" cargo run -p tracker-cli -- <command>`.
- Do not run `just dogfood-reset`, `tracker import` or `just install` against
  the real store unless the user asks.
- Never edit the database directly.

### Dogfooding

Using Tracker for this work is also how it is tested. Report confusing output,
missing features and slow commands as `enhancement` or `bug` tasks. Dogfooding
continues after its milestone tasks: the owner closed M0-7.6 and M1-2.4 on
2026-12-20. Close other dogfood tasks only when the owner says so, not because
time has passed.

## Editing files

Change files with the file tools (Edit, Write), never by passing their content
or a script through the shell. Do not use heredocs, `sed -i` or `perl -i`, a
script piped into an interpreter or given on its standard input
(`python3 -`, `bash -s`), or an inline script of several lines
(`python3 -c`, `bash -c`). This holds for every agent and subagent, and for
short and "safe" text too: judging a text safe is the mistake the rule exists
to prevent.

The reason is an incident, not style. A heredoc that held runbook text
contained its own end marker, so the shell ran the rest of the text as
commands against the owner's real relay. Text that passes through the shell is
parsed by the shell.

For a bulk edit or a longer script, write the script to a file with the Write
tool, then run that file. One-line expressions (`python3 -c 'print(1)'`) and
commands that only read (`sed -n`, `rg`, pipes into `head`) are fine.

A hook enforces this: `.claude/hooks/no-shell-edits.py`, set in
`.claude/settings.json`, refuses such a Bash command before it runs and says
what to do instead. It does not catch everything, such as `echo` or `printf`
redirected into a file, so the rule still applies where the hook is silent.

## Releasing

Never run `scripts/release --release` unless the user asks for a release. Without
`--release` the script is a dry run, which is always safe.

## After every push

The owner pushes with `jj-push [bookmark]`, a script on their `PATH` (kept in
their dotfiles, not in this repository): it moves the bookmark, `main` by
default, to `@-` and pushes it. Push only when the user asks.

1. Use `gh run list --branch <branch> --commit <sha>` to find the GitHub
   Actions CI runs for the pushed commit, not an earlier run. If a run has not
   appeared yet, check again.
2. Watch each run to completion with `gh run watch <run-id> --exit-status`.
3. If CI fails, inspect `gh run view <run-id> --log-failed`, fix the cause, and
   run `just ci`. Push the fix and watch the new run. Repeat until CI passes;
   if blocked, report the failure and link to the run.

## Vocabulary

Use the terms in [`docs/glossary.md`](docs/glossary.md) in code, documents,
commit messages and task titles, and avoid the words it lists under "Not". For
example: "relay", not "server"; "share code" is not "invite code". When a change
introduces a concept, add its term to the glossary in the same change.

## Design documents

Put designs, specs and plans directly in `docs/`, like the other documents there,
for example `docs/2026-12-19-tui-design.md`. Do not use `docs/superpowers/` or other
subdirectories, even when a skill such as superpowers' brainstorming or
writing-plans suggests one.

A design that adds or changes a signed record includes an authority check: a
table with, for each such record, who signs it, whether that signer can read
everything the record covers, and what a dishonest signer could leave out or
add. Do this in the design, not later in the specification.

## Architecture decision records

Update the ADR index at `docs/adr/README.md` in the same change that adds an
ADR or changes its status. List ADRs in numeric order with their title, status,
and a link to the record.

An ADR whose decision needs a specification stays `proposed` until that
specification is written. Offer the two to the owner for acceptance together,
so that writing the specification cannot force a change to an accepted ADR.

## CLI documentation

Whenever a CLI command or its options change, keep `skills/tracker/SKILL.md` in
sync with `USER_GUIDE.md` and the generated JSON schemas. Treat agent-skill
updates as part of the same task, not as optional follow-up documentation.

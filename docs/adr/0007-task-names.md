# 0007. Name tasks with a project key and a stored number

- Status: accepted
- Date: 2026-12-15
- Deciders: Tracker owner
- Superseded by: [0009](0009-two-character-project-keys.md) for the minimum key length only

## Context

Tasks have random 128-bit IDs shown as short hex prefixes such as `bb3c`. These
are safe offline but hard to remember, and say nothing about order or project.
People want to write names in commits and CI, or tell someone to work on `TRK-12`,
so a name must not change meaning later. Devices create tasks offline, so no one
can hand out numbers centrally.

## Decision

Each project has a key and each task a number, shown as `TRK-12`. The UUID stays
the task's identity, and its prefixes still work.

- A new task stores the next number in its project, counting closed tasks.
  Numbers are never reused.
- If two devices take the same number before syncing, both keep it. They are
  shown with part of their UUID, as `TRK-12.5c`. The plain name is then ambiguous
  and refused with exit code 4.
- Every key and number that was ever recorded stays valid for lookup. This covers
  changed keys, and a recurring successor that two devices numbered differently.
- A key has 1 to 10 ASCII letters or digits and starts with a letter. Input
  ignores case. `--key` is optional: without it, Tracker derives a free key from
  the project name and prints it. `tracker project key` changes it. Inbox starts
  as `INBOX`.
- Existing projects and tasks are named once, in creation order, by the first
  command that changes anything.

## Considered options

### Option A — Stored number, keep both on a clash — pros / cons

Works offline, and a name is either right or refused. Clashing names are longer.

### Option B — Number by position — pros / cons

Nothing to store and no clashes, but an older task arriving from another device
shifts later numbers, so written names would silently point to other tasks.

### Option C — Number assigned by the relay — pros / cons

No clashes. Offline tasks would have no name, users without sync would never get
one, and the relay cannot tell which encrypted ops create tasks.

### Option D — Device in the name — pros / cons

Never clashes, but names such as `TRK-a12` expose the device and split the order.

## Consequences

Ops that carry a key or number use `kind_ver` 2. A clash is possible only while
two devices create tasks in one project before syncing. The suffix uses `.`
because `~` is invalid in git branch names and special in zsh. When a joining
device renames its second Inbox ([ADR 0005](0005-account-identity-and-inbox.md)),
it also gives that project a new key.

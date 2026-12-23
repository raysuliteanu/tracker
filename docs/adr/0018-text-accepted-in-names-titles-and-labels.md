# 0018. Say which text names, titles and labels accept

- Status: proposed
- Date: 2026-12-22
- Deciders: Tracker owner and implementation agent

## Context

Tracker stores text as UTF-8 and limits only its length (PRD §6.1, TRK-123).
A project name is "1 to 100 characters on one line". Trying this on a temporary
store on 2026-12-22 showed what that allows (TRK-274):

- **Two spellings of one name.** "Café" typed as one accented letter, and
  "Cafe" followed by a combining accent, became two projects that look the
  same. So did two projects both named "Dup".
- **Lookup by name is exact.** `--project café` does not find "Café", and a
  name that two projects share is refused as ambiguous, with advice to use
  "its full ID".
- **Characters nobody can see** are accepted: a zero-width space, spaces at
  the ends, an escape character. Output escapes control and direction-override
  characters, so they cannot harm a terminal, but they stay in the value.
- **Any script works,** and should keep working: Japanese and Hebrew names
  were stored and listed.

Names are typed on the command line, and with sharing they come from other
people and are read by agents. A list of projects in one argument
(`share invite a,b,c`, TRK-272) also needs a character that a name cannot
hold.

The owner's direction: be more restrictive, without being English-centric.
The useful line is therefore not which languages are allowed but which kinds
of character.

## Decision

### 1. What each field accepts

| Field | Accepts |
| --- | --- |
| Notes | Any UTF-8, stored as written. Unchanged. |
| Title | Text of any script, on one line, without the characters in section 3 |
| Label | As a title, and no comma |
| Project name | As a title, and no comma; unique as section 4 says |
| Display name | As a title |
| Project key | ASCII letters and digits, starting with a letter. Unchanged. |

Length limits stay as they are, counted in characters after section 2.

### 2. Commands normalize what they are given

Before checking a title, label, project name or display name, a command:

1. converts it to Unicode Normalization Form C (NFC), so that one text has one
   spelling;
2. removes whitespace at its start and end.

Notes are not changed. Every place that takes such a value does this: `add`,
`edit`, `project add`, `project rename`, `label`, `config set name`, state
import, the TUI and the Neovim plugin, which go through the same functions.
A value given to a command to find something (a project by name, a label to
filter by, a person) is normalized in the same way before it is compared.

### 3. Characters that one-line fields refuse

- Control characters (Unicode category Cc), which include tab and newline.
- Line and paragraph separators (Zl, Zp).
- Format characters (Cf), which are invisible. This covers the zero-width
  space, the direction marks and overrides, and the tag characters.
- **Two format characters are allowed:** the zero-width joiner (U+200D) and
  the zero-width non-joiner (U+200C). Persian spelling, several Indic scripts
  and most compound emoji need them, so refusing them would break ordinary
  text in those languages.

A refused value fails with exit code 2, names the character by its code point,
and changes nothing, like the other field limits.

### 4. Project names are unique, and found without regard to case

- Two names are **the same** when they are equal after NFC and Unicode
  lower-casing. `project add` and `project rename` refuse a name that is the
  same as another project's in the store, and name that project's key.
- `--project <name>` and the other places that take a project find it by this
  comparison. A key is still tried first, as today.
- Projects can still end up with the same name: from history, or because a
  project shared by someone else has a name the store already uses. Then the
  error lists their keys, not IDs, since a key always tells them apart.

### 5. Keys stay ASCII

A key is typed constantly and leaves Tracker in task names such as `TRK-12`:
in commit messages, branch names and shell commands. It must be typeable on
any keyboard and compared without regard to case by simple rules. A name with
no ASCII letter still gets `PRJ`, `PRJ2` and so on; `project add` then says
so and shows how to choose a key.

### 6. What is already stored stays valid

These rules apply to what commands accept. The fold applies every op from the
log, from another device or from another person whatever it holds, as today,
and output keeps escaping what a terminal should not receive. An older version
or another client can therefore still produce a value that breaks the rules.

There is no automatic migration and no schema change, since no op changes.
For values that predate the rules:

- `tracker doctor` reports them: names, titles and labels that the rules
  would refuse or would spell differently, and projects with the same name.
- A one-time command, `tracker admin normalize-text`, fixes what it can with
  ordinary ops: it renames projects, sets titles and replaces labels with
  their normalized values. History is kept, the changes sync to the person's
  other devices and to members like any edit, and only an owner's device
  changes a shared project. It lists what it would change with `--dry-run`,
  and leaves projects with the same name for the person to rename.

### 7. Where it lives

`tracker-core` gains one function per field that normalizes and then
validates, replacing direct calls to the `validate_*` functions, so a caller
cannot validate without normalizing. It uses `unicode-normalization` and a
general-category table, both already in the lockfile through other
dependencies.

## Considered options

### Option A — Restrict by kind of character, normalize, compare without case (chosen)

- Pros: any language works; one text has one spelling; invisible characters
  and duplicate names stop at the door; a comma becomes available as a list
  separator.
- Cons: two new dependencies in `tracker-core`; Unicode lower-casing is not
  perfect (see Consequences); values in history are not covered until the
  person runs the one-time command.

### Option B — ASCII only for project names

- Pros: trivial rules, no normalization, keys can always be derived.
- Cons: English-centric, which the owner ruled out; it would refuse names that
  work today.

### Option C — Keep accepting everything, and fix only display and lookup

- Pros: no input is ever refused; nothing to migrate.
- Cons: the store keeps values that look alike and differ; every comparison,
  now and later, has to remember to normalize; a list separator still cannot
  be chosen.

### Option D — Allow joiners only where they have an effect

The Unicode identifier rules allow U+200C and U+200D only beside characters of
the scripts that use them, so "ab" and "a" + joiner + "b" cannot both exist.

- Pros: closes the last way to make two names that look the same with these
  characters.
- Cons: script tables and context rules for a personal task manager. Deferred:
  adopt it if such names cause a real problem.

### Migration by export and import (rejected)

- A **log** export holds every op unchanged, and import stores them as they
  are, so nothing would be normalized.
- A **state** export, imported into a new store, would go through the input
  rules, but it drops the history, makes new ops for everything, and with
  sync means starting a new account on every device.
- The one-time command in section 6 changes only the values that need it and
  keeps history and sync.

## Consequences

- `tracker project add "Café"` twice, in either spelling or case, is refused
  the second time. `--project café` finds "Café".
- Two projects named alike in an existing store keep working, and are named by
  key until one is renamed.
- **Three flags are lost.** The emoji flags of England, Scotland and Wales are
  built from tag characters, which section 3 refuses because they are
  invisible and can carry hidden text to an agent that reads a title. They
  still work in notes.
- **Lower-casing has known gaps:** "ß" and "SS" stay different, and Turkish
  dotted and dotless "i" follow the default rules, not Turkish ones. Names that
  differ only in these ways are treated as different, which is safe.
- **Look-alike letters across scripts** (Latin "a", Cyrillic "а") are not
  detected. Refusing mixed scripts would refuse legitimate names. For people,
  the share code is the identity, not the display name.
- **Labels stay case-sensitive:** "Bug" and "bug" remain two labels. Changing
  that would merge labels people may have chosen on purpose; it is a separate
  question.
- Right-to-left text is stored and printed in the order typed. How it is laid
  out in columns depends on the terminal.
- A space at either end of a label was an error and is now removed.
- The field limits table in the user guide, `skills/tracker/SKILL.md`, the
  PRD's field limits and the glossary entry for the project key change with
  the code.

## Links

- TRK-274 (this question), TRK-272 (lists of projects in `share invite`),
  TRK-273 (CLI columns padded by character count), TRK-123 (field limits).
- [Unicode Standard Annex #15](https://unicode.org/reports/tr15/), normalization forms.
- [Unicode Standard Annex #31](https://unicode.org/reports/tr31/), identifiers, for Option D.

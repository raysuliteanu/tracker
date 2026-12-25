#!/usr/bin/env python3
"""PreToolUse hook for Bash: refuse commands that pass file content or a
script through the shell. See "Editing files" in AGENTS.md for the reason.

Reads the hook's JSON on standard input. Prints a deny decision for a refused
command and nothing for any other. A payload it cannot read is let through,
so a fault here never blocks all shell use.
"""

import json
import re
import sys

# A quoted string is replaced by one of these, so that text inside quotes
# (a commit message that mentions `sed -i`, say) is not taken for a command.
ONE_LINE = "\x00S\x00"
MANY_LINES = "\x00M\x00"

INTERPRETER = r"(?:python3?|perl|ruby|node|bash|sh|zsh)"
END = r"(?=\s*(?:$|[|;&)\n]))"

RULES = [
    (
        "a heredoc",
        re.compile(r"(?<!<)<<(?!<)[-~]?\s*(?:\\?\w|\x00)"),
    ),
    (
        "an in-place edit with sed",
        re.compile(r"\bsed\s(?:[^|;&\n]*?\s)?-(?:-in-place|[A-Za-z]*i)"),
    ),
    (
        "an in-place edit with perl",
        re.compile(r"\bperl\s(?:[^|;&\n]*?\s)?-[pnlae0]*i"),
    ),
    (
        "a script piped into an interpreter",
        re.compile(r"\|\s*" + INTERPRETER + END),
    ),
    (
        "a script on an interpreter's standard input",
        re.compile(r"\b(?:python3?|perl|ruby|node)\s+-" + END),
    ),
    (
        "a script on a shell's standard input",
        re.compile(r"\b(?:bash|sh|zsh)\s+(?:[^|;&\n]*?\s)?-s\b"),
    ),
    (
        "an inline script of several lines",
        re.compile(
            r"\b" + INTERPRETER + r"\s(?:[^|;&\n]*?\s)?-[A-Za-z]*[ce]\s*\x00M\x00"
        ),
    ),
]


def strip_quotes(command: str) -> str:
    """Replace each quoted string by a marker that says only whether it
    spans lines, and drop comments."""
    out = []
    i = 0
    n = len(command)
    while i < n:
        c = command[i]
        if c == "\\" and i + 1 < n:
            out.append("_")
            i += 2
        elif c == "'" or c == '"' or (c == "$" and command[i + 1 : i + 2] == "'"):
            ansi = c == "$"
            quote = "'" if ansi else c
            escapes = ansi or quote == '"'
            j = i + (2 if ansi else 1)
            start = j
            while j < n and command[j] != quote:
                j += 2 if escapes and command[j] == "\\" else 1
            body = command[start:j]
            out.append(MANY_LINES if "\n" in body else ONE_LINE)
            i = j + 1
        elif c == "#" and (i == 0 or command[i - 1].isspace()):
            while i < n and command[i] != "\n":
                i += 1
        else:
            out.append(c)
            i += 1
    return "".join(out)


def refused(command: str) -> str | None:
    bare = strip_quotes(command)
    for what, pattern in RULES:
        if pattern.search(bare):
            return what
    return None


def main() -> None:
    try:
        command = json.load(sys.stdin)["tool_input"]["command"]
    except (ValueError, KeyError, TypeError):
        return
    if not isinstance(command, str):
        return
    what = refused(command)
    if what is None:
        return
    reason = (
        f"This command uses {what}. This project does not pass file content "
        "or scripts through the shell (AGENTS.md, 'Editing files'). Change "
        "files with the Edit or Write tool. For a bulk edit or a longer "
        "script, write the script to a file with the Write tool, then run "
        "that file."
    )
    json.dump(
        {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        },
        sys.stdout,
    )


if __name__ == "__main__":
    main()

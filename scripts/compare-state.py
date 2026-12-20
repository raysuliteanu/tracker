#!/usr/bin/env python3
"""Compare two `tracker export` state documents, such as one from each of two
synced devices (TRK-56). Converged devices fold the same ops into the same
state, so any difference means sync has not caught up or has gone wrong.

Usage: scripts/compare-state.py HERE.json THERE.json [--labels HERE THERE]

Exits 0 when the states match, 1 when they differ, 2 on bad input.
"""
import argparse
import json
import sys


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(2)


def load(path):
    try:
        with open(path, encoding="utf-8") as file:
            document = json.load(file)
    except (OSError, json.JSONDecodeError) as error:
        fail(f"cannot read {path}: {error}")
    if document.get("format") != "state":
        fail(f"{path} is not a state export (tracker export --format state)")
    return document


def by_key(items, key):
    return {key(item): item for item in items}


def describe(kind, item):
    if kind == "task":
        return f"task {item.get('title')!r} ({item['id']})"
    if kind == "project":
        return f"project {item.get('name')!r} ({item['id']})"
    return f"dependency {item['task']} on {item['blocker']}"


def compare(kind, here, there, key, labels):
    """Lines describing what differs between two collections."""
    here, there = by_key(here, key), by_key(there, key)
    lines = []
    for missing_from, present, absent in ((labels[1], here, there), (labels[0], there, here)):
        for item_key in sorted(present.keys() - absent.keys(), key=str):
            lines.append(f"{describe(kind, present[item_key])}: missing on {missing_from}")
    for item_key in sorted(here.keys() & there.keys(), key=str):
        a, b = here[item_key], there[item_key]
        for field in sorted(a.keys() | b.keys()):
            if a.get(field) != b.get(field):
                lines.append(
                    f"{describe(kind, a)}: {field} is {a.get(field)!r} on {labels[0]}, "
                    f"{b.get(field)!r} on {labels[1]}"
                )
    return lines


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("here")
    parser.add_argument("there")
    parser.add_argument("--labels", nargs=2, default=["here", "there"])
    args = parser.parse_args()
    here, there = load(args.here), load(args.there)
    labels = args.labels

    differences = (
        compare("project", here["projects"], there["projects"], lambda p: p["id"], labels)
        + compare("task", here["tasks"], there["tasks"], lambda t: t["id"], labels)
        + compare(
            "dependency",
            here.get("dependencies", []),
            there.get("dependencies", []),
            lambda d: (d["task"], d["blocker"]),
            labels,
        )
    )
    counts = f"{len(here['projects'])} projects, {len(here['tasks'])} tasks"
    if not differences:
        print(f"{labels[0]} and {labels[1]} match: {counts}, "
              f"{len(here.get('dependencies', []))} dependencies")
        return 0
    print(f"{labels[0]} and {labels[1]} differ in {len(differences)} places:")
    for line in differences:
        print(f"  {line}")
    return 1


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Compare two `tracker export` state documents, such as one from each of two
synced devices (TRK-56), or a store and a new store that its state export was
imported into (TRK-348). Converged devices fold the same ops into the same
state, and an import restores the state it was given, so any difference means
sync has not caught up or the import lost something.

An importing store's person may differ from the exporting one's. Owners and
assignees that are each document's own person (`exported_by`) count as the
same person, "me".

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
    return as_me(document)


def as_me(document):
    """Owners and assignees that are the document's own person, as "me"."""
    exporter = document.get("exported_by") or {}
    me = {exporter.get("person"), *exporter.get("former_ids", [])} - {None}
    for project in document["projects"]:
        if project.get("owner") in me:
            project["owner"] = "me"
    for task in document["tasks"]:
        if task.get("assignee") in me:
            task["assignee"] = "me"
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


def compare_former(kind, here, there, labels):
    """Lines describing the former keys or numbers that differ, by ID."""
    here, there = here.get(kind) or {}, there.get(kind) or {}
    lines = []
    for item_id in sorted(here.keys() | there.keys()):
        a, b = sorted(here.get(item_id, [])), sorted(there.get(item_id, []))
        if a != b:
            lines.append(f"{kind} of {item_id}: {a!r} on {labels[0]}, {b!r} on {labels[1]}")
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
        + compare_former("former_keys", here, there, labels)
        + compare_former("former_numbers", here, there, labels)
    )
    if here.get("inbox") != there.get("inbox"):
        differences.append(
            f"the Inbox is {here.get('inbox')!r} on {labels[0]}, "
            f"{there.get('inbox')!r} on {labels[1]}"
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

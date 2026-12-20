#!/usr/bin/env python3
"""Summarize local dogfood evidence without telemetry or network access."""

import argparse
import json
import subprocess
from datetime import datetime, timedelta


def export(format_name):
    return json.loads(
        subprocess.check_output(["tracker", "export", "--format", format_name], text=True)
    )


def main():
    parser = argparse.ArgumentParser()
    # A day counts when Tracker was used in any project (TRK-182).
    parser.add_argument("--project", help="Count only this project's activity")
    parser.add_argument("--start", required=True, help="First dogfood day, YYYY-MM-DD")
    parser.add_argument("--days", type=int, default=7)
    args = parser.parse_args()

    state = export("state")
    log = export("log")
    project_id = None
    if args.project is not None:
        project = next(
            (project for project in state["projects"] if project["name"] == args.project),
            None,
        )
        if project is None:
            raise SystemExit(f"project {args.project!r} was not found")
        project_id = project["id"]

    start = datetime.strptime(args.start, "%Y-%m-%d").date()
    expected = {start + timedelta(days=index) for index in range(args.days)}
    end = start + timedelta(days=args.days)
    task_kinds = {"task.create", "task.set", "task.label", "dep.add", "dep.remove"}
    active_dates = {
        datetime.fromtimestamp(op["received_at"] / 1000)
        .astimezone()
        .date()
        for op in log["ops"]
        if op["kind"] in task_kinds and project_id in (None, op["project"])
    }
    observed = active_dates & expected
    missing = sorted(expected - active_dates)
    today = datetime.now().date()
    activity_passed = today >= end and not missing

    print(f"project: {args.project or 'all'}")
    print(f"dogfood days: {len(observed)}/{args.days}")
    print(f"required completion date: {end}")
    print(f"activity criterion: {'met' if activity_passed else 'pending'}")
    if missing:
        print("missing days: " + ", ".join(map(str, missing)))

    open_bugs = [
        task
        for task in state["tasks"]
        if "bug" in task["labels"] and task["status"] not in {"done", "cancelled"}
    ]
    if not open_bugs:
        print("open bugs: 0")
    for owner in state["projects"]:
        bugs = [bug for bug in open_bugs if bug["project"] == owner["id"]]
        if bugs:
            print(f"open {owner['name']} bugs: {len(bugs)}")
        for bug in bugs:
            print(f"  {bug['status']}: {bug['title']}")


if __name__ == "__main__":
    main()

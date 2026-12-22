#!/usr/bin/env python3
"""System tests: the real tracker binaries syncing through the real relay.

tests/system/compose.yaml starts the relay behind Caddy and one container per
device. Each scenario gets a fresh stack, enrolls devices through the public
CLI (`--json`, `--phrase-stdin`, exit codes) over `docker compose exec`, and
checks what the CLI reports; it never reads a database or internal file.

Usage: tests/system/run.py [--list] [--keep] [--no-build] [SCENARIO ...]

With no scenario, all of them run. --keep leaves the last scenario's stack
up for debugging, for example:

    docker compose -f tests/system/compose.yaml exec alice-1 tracker sync status
    docker compose -f tests/system/compose.yaml logs relay
    docker compose -f tests/system/compose.yaml down -v

Recovery phrases and invite codes are made at run time, kept in variables,
and never printed.

To add a scenario, write a function taking the stack and decorate it with
@scenario("name"); start each check with step("...") so a failure names it.
A check that fails because of a bug in Tracker goes through known_bug(...)
until the bug is fixed. To add a device or a person, add device services to compose.yaml; the stack
finds them by name, as stack.device("bob-1").
"""

import argparse
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
COMPOSE = ["docker", "compose", "-f", str(HERE / "compose.yaml")]
PROJECT = "tracker-system-test"  # the name in compose.yaml
NETWORK = f"{PROJECT}_relay"
RELAY = "https://relay.internal"
ROOT_CERT = "/data/caddy/pki/authorities/local/root.crt"
SERVICES = {"relay", "caddy"}
# The daemon's shortest poll interval, so changes from other devices arrive
# within seconds rather than the default five minutes.
FAST_POLL = "15s"

SCENARIOS = {}
current = {"scenario": None, "step": None}


class Failure(Exception):
    pass


def scenario(name):
    def register(function):
        SCENARIOS[name] = function
        return function

    return register


def step(description):
    current["step"] = description
    print(f"  - {description}", flush=True)


def check(condition, message):
    if not condition:
        raise Failure(message)


def known_bug(description, correct, detail):
    """A check that fails because of a known Tracker bug: report it and go on.

    Once the bug is fixed the check passes, and this fails so that the
    expectation is removed and the check made strict again.
    """
    if correct:
        raise Failure(f"known bug no longer happens, make the check strict: {description}")
    detail = detail.strip().replace("\n", "\n      ")
    print(f"    known bug: {description}\n      {detail}", flush=True)


def wait_until(probe, what, timeout=60, interval=1):
    """Calls probe until it returns a true value, and returns that value."""
    deadline = time.monotonic() + timeout
    while True:
        value = probe()
        if value:
            return value
        if time.monotonic() > deadline:
            raise Failure(f"timed out after {timeout}s waiting for {what}")
        time.sleep(interval)


def run(command, stdin=None, check_exit=True):
    """Runs a host command and captures its output."""
    process = subprocess.run(
        command,
        input=stdin,
        stdin=None if stdin is not None else subprocess.DEVNULL,
        capture_output=True,
        text=True,
    )
    if check_exit and process.returncode != 0:
        raise Failure(
            f"`{' '.join(command)}` exited {process.returncode}\n{process.stderr.strip()}"
        )
    return process


class Device:
    """One device container, driven through the tracker CLI."""

    def __init__(self, name):
        self.name = name

    def tracker(self, *args, stdin=None, expect=0, env=None, wrap=(), secrets=(), quiet_stdout=False):
        """Runs `tracker ARGS` and checks its exit code (any code if expect is None).

        Arguments in `secrets` are masked in messages; with quiet_stdout,
        the output is never shown, because it holds a recovery phrase.
        """
        command = [*COMPOSE, "exec", "-T"]
        for key, value in (env or {}).items():
            command += ["-e", f"{key}={value}"]
        command += [self.name, *wrap, "tracker", *args]
        process = run(command, stdin=stdin, check_exit=False)
        if expect is not None and process.returncode != expect:
            shown = " ".join(
                "***" if any(secret in arg for secret in secrets) else arg
                for arg in (*wrap, "tracker", *args)
            )
            output = "" if quiet_stdout else f"\nstdout: {process.stdout.strip()}"
            raise Failure(
                f"{self.name}: `{shown}` exited {process.returncode}, expected {expect}"
                f"\nstderr: {process.stderr.strip()}{output}"
            )
        return process

    def json(self, *args, **kwargs):
        """The `data` of a command's --json result."""
        process = self.tracker(*args, "--json", **kwargs)
        try:
            return json.loads(process.stdout)["result"]["data"]
        except (json.JSONDecodeError, KeyError) as error:
            output = "(hidden)" if kwargs.get("quiet_stdout") else process.stdout
            raise Failure(f"{self.name}: `tracker {args[0]}` gave no JSON result ({error}): {output}")

    def add(self, title, *args):
        return self.json("add", title, *args)["name"]

    def view(self, task):
        return self.json("view", task)

    def status(self):
        return self.json("sync", "status")

    def sync_now(self, expect=0):
        return self.tracker("sync", "now", expect=expect)

    def export(self, format="state"):
        return self.tracker("export", "--format", format).stdout

    def fast_daemon(self):
        """Polls the relay every FAST_POLL, with a daemon restarted to read it."""
        self.tracker("config", "set", "sync_poll", FAST_POLL)
        self.tracker("daemon", "restart")
        check(self.json("daemon", "status")["running"], f"{self.name}: the daemon is not running")


class Stack:
    """The compose project: a relay, Caddy and the device containers."""

    def __init__(self):
        services = run([*COMPOSE, "config", "--services"]).stdout.split()
        self.devices = {name: Device(name) for name in services if name not in SERVICES}

    def compose(self, *args, **kwargs):
        return run([*COMPOSE, *args], **kwargs)

    def device(self, name):
        return self.devices[name]

    def down(self):
        self.compose("down", "--volumes", "--remove-orphans", "--timeout", "2")

    def up(self):
        """A fresh stack whose devices trust the relay's certificate."""
        self.down()
        self.compose("up", "--detach", "--wait", "--no-build")
        self.wait_for_relay()
        # As docs/self-hosting.md says: copy Caddy's root, never trust the handshake.
        certificate = wait_until(
            lambda: self.compose("exec", "-T", "caddy", "cat", ROOT_CERT, check_exit=False).stdout,
            "Caddy's root certificate",
        )
        for name in self.devices:
            self.compose(
                "exec", "-T", "--user", "root", name, "sh", "-c",
                "cat > /usr/local/share/ca-certificates/tracker-relay.crt && update-ca-certificates >/dev/null",
                stdin=certificate,
            )

    def wait_for_relay(self):
        wait_until(
            lambda: self.compose(
                "exec", "-T", "caddy", "wget", "-qO-", "http://relay:8080/v1/info", check_exit=False
            ).returncode == 0,
            "the relay to answer",
        )

    def invite(self):
        """A new invite code; the relay keeps only its digest."""
        return self.compose("exec", "-T", "relay", "tracker-server", "add-invite").stdout.strip()

    def enroll(self, device):
        """Creates an account on `device` and returns its recovery phrase."""
        step(f"{device.name} creates an account")
        invite = self.invite()
        result = device.json(
            "sync", "enable", "--relay", RELAY, "--invite", invite, "--secret-store", "file",
            secrets=(invite,), quiet_stdout=True,
        )
        phrase = result.get("phrase") or ""
        check(phrase.startswith("tracker-v1 "), f"{device.name}: sync enable showed no recovery phrase")
        return phrase

    def join(self, device, phrase):
        step(f"{device.name} joins with the phrase on standard input")
        return device.json(
            "sync", "enable", "--relay", RELAY, "--join", "--phrase-stdin", "--secret-store", "file",
            stdin=phrase + "\n",
        )

    def container(self, name):
        return self.compose("ps", "--quiet", name).stdout.strip()

    def disconnect(self, device):
        run(["docker", "network", "disconnect", NETWORK, self.container(device.name)])

    def connect(self, device):
        run(["docker", "network", "connect", NETWORK, self.container(device.name)])

    def relay_volumes(self, script):
        """Runs `script` beside the stopped relay's data and snapshots."""
        self.compose("stop", "relay")
        run([
            "docker", "run", "--rm", "--network", "none", "--user", "root", "--entrypoint", "sh",
            "-v", f"{PROJECT}_relay-data:/data", "-v", f"{PROJECT}_relay-snapshots:/snapshots",
            "tracker-system-relay", "-c", script,
        ])
        self.compose("start", "relay")
        self.wait_for_relay()

    def snapshot_relay(self, name):
        self.relay_volumes(f"rm -rf /snapshots/{name} && mkdir /snapshots/{name} && cp -a /data/. /snapshots/{name}/")

    def restore_relay(self, name):
        self.relay_volumes(f"find /data -mindepth 1 -delete && cp -a /snapshots/{name}/. /data/")


def sync_round(*devices, times=2):
    """`sync now` on each device in turn, so each sees every other's changes."""
    for _ in range(times):
        for device in devices:
            device.sync_now()


def assert_same_state(*devices):
    """Every device's state export matches the first's (scripts/compare-state.py)."""
    with tempfile.TemporaryDirectory() as directory:
        first = devices[0]
        here = Path(directory, f"{first.name}.json")
        here.write_text(first.export())
        for other in devices[1:]:
            there = Path(directory, f"{other.name}.json")
            there.write_text(other.export())
            process = run(
                [sys.executable, str(ROOT / "scripts" / "compare-state.py"), str(here), str(there),
                 "--labels", first.name, other.name],
                check_exit=False,
            )
            check(process.returncode == 0, process.stdout.strip() + process.stderr.strip())


def no_sync_warning(process, device):
    check("warning: sync" not in process.stderr,
          f"{device.name}: offline, but the command warned: {process.stderr.strip()}")


def task_titles(device):
    """Every task's title, in any status: `list` shows one status at a time."""
    return {task["title"] for task in json.loads(device.export())["tasks"]}


# Scenarios


@scenario("enroll-join")
def enroll_and_join(stack):
    """AC-26: a device that joins gets the history from before sync."""
    a1, a2, a3 = stack.device("alice-1"), stack.device("alice-2"), stack.device("alice-3")
    step("an invite code that starts with '-' is accepted as `--invite CODE`")
    # About one code in 64 that `tracker-server add-invite` prints starts with "-".
    # The relay never issued this code, so it refuses it; the refusal names a
    # relay request, which shows that the code reached the relay (TRK-233).
    process = a3.tracker("sync", "enable", "--relay", RELAY, "--invite", "-" + "A" * 42,
                         "--secret-store", "file", expect=None, quiet_stdout=True)
    check(process.returncode != 0 and "relay request" in process.stderr,
          f"alice-3: the code did not reach the relay: {process.stderr.strip()}")
    step("alice-1 has tasks before sync, one of them done and one in another project")
    a1.add("written before sync")
    done = a1.add("finished before sync")
    a1.tracker("done", done)
    a1.tracker("project", "add", "Work")
    a1.add("work before sync", "--project", "Work")
    phrase = stack.enroll(a1)
    status = a1.status()
    check(status["state"] == "enabled" and status["relay"] == RELAY, f"alice-1 status: {status}")
    stack.join(a2, phrase)
    step("alice-2 has all of alice-1's history")
    titles = task_titles(a2)
    expected = {"written before sync", "finished before sync", "work before sync"}
    check(expected <= titles, f"alice-2 is missing {sorted(expected - titles)}")
    sync_round(a1, a2)
    assert_same_state(a1, a2)


@scenario("merge")
def offline_edits_merge(stack):
    """AC-25 and S-5: offline edits merge; a same-field conflict keeps the loser."""
    a1, a2 = stack.device("alice-1"), stack.device("alice-2")
    stack.join(a2, stack.enroll(a1))
    step("a task reaches both devices")
    fields = a1.add("merge check")
    same = a1.add("conflict check")
    sync_round(a1, a2, times=1)
    a2.view(fields)
    step("the relay goes away")
    stack.compose("stop", "caddy")
    step("each device edits while the relay is gone")
    no_sync_warning(a1.tracker("edit", fields, "--title", "merge check, renamed on alice-1"), a1)
    no_sync_warning(a2.tracker("edit", fields, "--priority", "high", "--notes", "edited on alice-2"), a2)
    a1.tracker("edit", same, "--title", "loses: alice-1")
    # Timestamps are in milliseconds; alice-2's edit is clearly the newer one.
    time.sleep(0.05)
    a2.tracker("edit", same, "--title", "wins: alice-2")
    for device in (a1, a2):
        pending = device.status()["pending"]
        check(pending == 2, f"{device.name}: pending is {pending} with the relay gone, expected 2")
    step("the relay returns and both devices sync")
    stack.compose("start", "caddy")
    sync_round(a1, a2)
    step("both devices have both edits of the first task")
    for device in (a1, a2):
        task = device.view(fields)
        check(
            (task["title"], task["priority"], task["notes"])
            == ("merge check, renamed on alice-1", "high", "edited on alice-2"),
            f"{device.name}: {fields} is {task['title']!r}, {task['priority']!r}, {task['notes']!r}",
        )
    step("the newer title wins on both devices")
    for device in (a1, a2):
        title = device.view(same)["title"]
        check(title == "wins: alice-2", f"{device.name}: {same} is titled {title!r}")
    assert_same_state(a1, a2)
    step("the losing title stays in both devices' activity log, replaced by the winner")
    for device in (a1, a2):
        titles = {
            change["to"]: (entry, change)
            for entry in device.json("activity", same)["entries"]
            for change in entry["changes"]
            if change["change"] == "task_field" and change["field"] == "title"
        }
        check({"loses: alice-1", "wins: alice-2"} <= titles.keys(),
              f"{device.name}: the activity log of {same} has the titles {sorted(titles)}")
        winner, won = titles["wins: alice-2"]
        _, lost = titles["loses: alice-1"]
        check(won["replaced_by"] is None, f"{device.name}: the winning title is marked as replaced")
        check((lost["replaced_by"] or {}).get("op") == winner["op"],
              f"{device.name}: the losing title is not marked as replaced by the winning one")


@scenario("daemon")
def daemon_syncs(stack):
    """AC-28: the daemon syncs changes with no `sync now`; sync status reports it."""
    devices = [stack.device(name) for name in ("alice-1", "alice-2", "alice-3")]
    a1, a2, a3 = devices
    phrase = stack.enroll(a1)
    for device in (a2, a3):
        stack.join(device, phrase)
    step("each device runs the daemon, polling every " + FAST_POLL)
    for device in devices:
        device.fast_daemon()
    step("a task added on alice-1 reaches the others")
    a1.add("synced by the daemon")
    for device in (a2, a3):
        wait_until(lambda: "synced by the daemon" in task_titles(device),
                   f"the task to reach {device.name}")
    step("an edit on alice-3 reaches the others")
    task = a3.json("list", "--all-projects")[0]["name"]
    a3.tracker("edit", task, "--priority", "high")
    for device in (a1, a2):
        wait_until(lambda: device.view(task)["priority"] == "high",
                   f"the edit to reach {device.name}")
    step("sync status reports a recent success with nothing pending")
    for device in devices:
        status = wait_until(lambda: (s := device.status())["pending"] == 0 and s,
                            f"{device.name} to have nothing pending")
        check(status["state"] == "enabled" and status["relay"] == RELAY
              and status["last_success"] and status["last_error"] is None
              and status["quarantined"] == 0 and status["rejected"] == 0,
              f"{device.name} status: {status}")
    assert_same_state(*devices)


@scenario("offline")
def offline_device(stack):
    """A device off the network keeps working, reports no failure, and catches up."""
    a1, a2 = stack.device("alice-1"), stack.device("alice-2")
    stack.join(a2, stack.enroll(a1))
    for device in (a1, a2):
        device.fast_daemon()
    step("alice-2 leaves the network")
    stack.disconnect(a2)
    step("alice-2 keeps working, with no sync warning")
    task = a2.add("written offline")
    no_sync_warning(a2.tracker("start", task), a2)
    no_sync_warning(a2.tracker("list", "--all-projects"), a2)
    step("sync now says it cannot sync, with exit code 5")
    a2.sync_now(expect=5)
    status = a2.status()
    check(status["pending"] > 0 and status["last_error"] is None,
          f"alice-2 status offline: {status}")
    step("alice-1 changes something meanwhile")
    a1.add("written while alice-2 was away")
    step("alice-2 comes back and the daemon catches up both ways")
    stack.connect(a2)
    wait_until(lambda: "written while alice-2 was away" in task_titles(a2), "alice-2 to catch up")
    wait_until(lambda: "written offline" in task_titles(a1), "alice-1 to get alice-2's task")
    wait_until(lambda: a2.status()["pending"] == 0, "alice-2 to send everything")
    sync_round(a1, a2)
    assert_same_state(a1, a2)


@scenario("relay-restore")
def relay_restore(stack):
    """AC-36: after the relay is restored from an older snapshot, repair restores every op."""
    a1, a2, a3 = (stack.device(name) for name in ("alice-1", "alice-2", "alice-3"))
    phrase = stack.enroll(a1)
    a1.add("before the snapshot")
    a1.sync_now()
    step("snapshot the relay's volume, before alice-2 joins")
    stack.snapshot_relay("early")
    stack.join(a2, phrase)
    a1.add("after the snapshot, on alice-1")
    a2.add("after the snapshot, on alice-2")
    sync_round(a1, a2)
    step("restore the relay from the snapshot")
    stack.restore_relay("early")
    step("sync fails and names the repair")
    for device in (a1, a2):
        process = device.sync_now(expect=5)
        status = device.status()
        # The relay no longer knows alice-2 at all, and refuses its sign-in
        # (TRK-234); both places must name the repair.
        names_repair = all("tracker sync repair" in text
                           for text in (process.stderr, status["last_error"] or ""))
        detail = f"{device.name}: stderr: {process.stderr.strip()}; last_error: {status['last_error']}"
        check(names_repair, detail)
    step("tracker sync repair on each device")
    for device in (a1, a2):
        device.tracker("sync", "repair")
    sync_round(a1, a2)
    step("a new device gets every op from the repaired relay")
    stack.join(a3, phrase)
    titles = task_titles(a3)
    expected = {"before the snapshot", "after the snapshot, on alice-1", "after the snapshot, on alice-2"}
    check(expected <= titles, f"alice-3 is missing {sorted(expected - titles)}")
    sync_round(a1, a2, a3)
    assert_same_state(a1, a2, a3)


@scenario("clock-ahead")
def clock_ahead(stack):
    """A device whose clock is days ahead: the others hold its changes until accepted."""
    a1, a2 = stack.device("alice-1"), stack.device("alice-2")
    stack.join(a2, stack.enroll(a1))
    task = a1.add("clock check")
    sync_round(a1, a2, times=1)
    step("alice-2 edits the task with its clock three days ahead")
    # Only this command runs with the shifted clock: Caddy's certificate is
    # valid for hours, so TLS would fail from three days ahead. The daemon
    # must not inherit the clock either, hence TRACKER_DAEMON=off.
    a2.tracker("edit", task, "--title", "from the future", wrap=("faketime", "-f", "+3d"),
               env={"TRACKER_DAEMON": "off"})
    a2.sync_now()
    step("alice-1 holds the change instead of applying it")
    result = a1.json("sync", "now")
    status = a1.status()
    check(result["quarantined"] >= 1 or status["quarantined"] >= 1,
          f"alice-1 quarantined nothing: sync now {result}, status {status}")
    title = a1.view(task)["title"]
    check(title == "clock check", f"alice-1 applied the future edit: {title!r}")
    step("sync accept applies it")
    a1.tracker("sync", "accept")
    title = a1.view(task)["title"]
    check(title == "from the future", f"after sync accept, alice-1 has {title!r}")
    check(a1.status()["quarantined"] == 0, "alice-1 still holds changes after sync accept")
    step("a local edit that the accepted change overrides is refused (exit 4)")
    a1.tracker("edit", task, "--title", "edited on alice-1", expect=4)
    assert_same_state(a1, a2)


@scenario("devices-inbox")
def devices_and_inbox(stack):
    """AC-39 and AC-35: sync devices lists every device; a used Inbox is renamed on join."""
    a1, a2, a3 = devices = [stack.device(name) for name in ("alice-1", "alice-2", "alice-3")]
    a1.add("account inbox task")
    phrase = stack.enroll(a1)
    step("alice-2, whose own Inbox has a task, joins and its Inbox is renamed")
    a2.add("alice-2's own task")
    renamed = stack.join(a2, phrase).get("renamed_inbox")
    check(renamed and renamed.startswith("Inbox ("), f"alice-2's Inbox was renamed to {renamed!r}")
    projects = {project["name"] for project in a2.json("project", "list")}
    check({"Inbox", renamed} <= projects, f"alice-2's projects are {sorted(projects)}")
    own = [task["title"] for task in a2.json("list", "--project", renamed)]
    check(own == ["alice-2's own task"], f"{renamed} on alice-2 has {own}")
    step("alice-3, with an empty Inbox, joins and nothing is renamed")
    renamed_3 = stack.join(a3, phrase).get("renamed_inbox")
    check(renamed_3 is None, f"alice-3's empty Inbox was renamed to {renamed_3!r}")
    sync_round(*devices)
    step("sync devices lists the three devices on each, marking that one")
    lists = {}
    for device in devices:
        listed = device.json("sync", "devices")["devices"]
        current_ids = [entry["id"] for entry in listed if entry["current"]]
        check(len(listed) == 3 and len(current_ids) == 1,
              f"{device.name}: sync devices listed {listed}")
        lists[device.name] = ({entry["id"] for entry in listed}, current_ids[0])
    check(len({frozenset(ids) for ids, _ in lists.values()}) == 1, f"devices disagree: {lists}")
    check(len({current for _, current in lists.values()}) == 3, f"current devices repeat: {lists}")
    assert_same_state(*devices)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("scenarios", nargs="*", metavar="SCENARIO")
    parser.add_argument("--list", action="store_true", help="list the scenarios and exit")
    parser.add_argument("--keep", action="store_true", help="leave the last stack up")
    parser.add_argument("--no-build", action="store_true", help="use the images already built")
    args = parser.parse_args()
    if args.list:
        for name, function in SCENARIOS.items():
            print(f"{name:15} {function.__doc__}")
        return 0
    unknown = [name for name in args.scenarios if name not in SCENARIOS]
    if unknown:
        parser.error(f"unknown scenario {', '.join(unknown)}; --list shows them")
    selected = args.scenarios or list(SCENARIOS)

    if not args.no_build:
        print("building the relay and device images", flush=True)
        subprocess.run([*COMPOSE, "build", "--quiet"], check=True)
    stack = Stack()
    failed = []
    try:
        for name in selected:
            current.update(scenario=name, step="start a fresh stack")
            print(f"{name}: {SCENARIOS[name].__doc__}", flush=True)
            started = time.monotonic()
            try:
                stack.up()
                SCENARIOS[name](stack)
            except Failure as error:
                failed.append(name)
                print(f"FAIL {name}, at step \"{current['step']}\":\n  "
                      + str(error).replace("\n", "\n  "), flush=True)
            else:
                print(f"ok {name} ({time.monotonic() - started:.0f}s)", flush=True)
    finally:
        if args.keep:
            print(f"the stack is still up: docker compose -f {HERE / 'compose.yaml'} down -v")
        else:
            stack.down()
    passed = len(selected) - len(failed)
    print(f"{passed} passed, {len(failed)} failed" + (f": {', '.join(failed)}" if failed else ""))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

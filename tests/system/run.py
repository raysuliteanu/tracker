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

When a scenario fails, the relay's, Caddy's and every device daemon's logs
are saved to a directory in the system's temporary directory, which the
failure names.

Recovery phrases and invite codes are made at run time, kept in variables,
and never printed.

To add a scenario, write a function taking the stack and decorate it with
@scenario("name"); start each check with step("...") so a failure names it.
A check that fails because of a bug in Tracker goes through known_bug(...)
until the bug is fixed. To add a device or a person, add device services to compose.yaml; the stack
finds them by name, as stack.device("bob-1").

The share-* scenarios have two people with two devices each, Alice (alice-1,
alice-2) who owns the shared project and Bob (bob-1, bob-2), and Carol
(carol-1). share-remove-twice-offline enrolls bob-2 as a person of its own,
Dave. share-old-client and share-remove-old-client also use alice-old, a
device with the released 0.2.0 client, which the run builds from the v0.2.0
tag, so that tag must be fetched; alice-upgraded is that device after an
upgrade. In both, alice-old creates Alice's account, which then has no device
list, and alice-1 creates the list when it joins, as the first device of an
existing account to be upgraded would.

The device-* scenarios remove a device or retire one: device-remove,
device-retire and device-remove-repair use Alice's three devices,
device-remove-shared has Bob remove bob-2 from a project Alice shares with
him and Carol, device-list-old-client has alice-old join an account that
has a device list, and device-list-upgrade has alice-old create an account,
which has none, then upgrade and sync before alice-1 joins and creates it.
"""

import argparse
import base64
import json
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
COMPOSE = ["docker", "compose", "-f", str(HERE / "compose.yaml")]
PROJECT = "tracker-system-test"  # the name in compose.yaml
NETWORK = f"{PROJECT}_relay"
RELAY = "https://relay.internal"
# The released client that the upgrade scenario starts from.
OLD_RELEASE = "v0.2.0"
OLD_IMAGE = "tracker-system-device-0.2"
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


def run(command, stdin=None, check_exit=True, timeout=None):
    """Runs a host command and captures its output; a timeout in seconds is a failure."""
    try:
        process = subprocess.run(
            command,
            input=stdin,
            stdin=None if stdin is not None else subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        raise Failure(f"`{' '.join(command)}` did not finish within {timeout}s")
    if check_exit and process.returncode != 0:
        raise Failure(
            f"`{' '.join(command)}` exited {process.returncode}\n{process.stderr.strip()}"
        )
    return process


class Device:
    """One device container, driven through the tracker CLI."""

    def __init__(self, name):
        self.name = name

    def tracker(self, *args, stdin=None, expect=0, env=None, wrap=(), secrets=(), quiet_stdout=False,
                timeout=None):
        """Runs `tracker ARGS` and checks its exit code (any code if expect is None).

        Arguments in `secrets` are masked in messages; with quiet_stdout,
        the output is never shown, because it holds a recovery phrase.
        A command that may stall gets a timeout, in seconds.
        """
        command = [*COMPOSE, "exec", "-T"]
        for key, value in (env or {}).items():
            command += ["-e", f"{key}={value}"]
        command += [self.name, *wrap, "tracker", *args]
        process = run(command, stdin=stdin, check_exit=False, timeout=timeout)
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

    def sync_now(self, expect=0, timeout=None):
        return self.tracker("sync", "now", expect=expect, timeout=timeout)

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

    def save_logs(self, scenario):
        """Writes the relay's, Caddy's and every daemon's log to a new
        directory under the system temporary directory, and returns it."""
        directory = Path(tempfile.mkdtemp(prefix=f"tracker-system-{scenario}-"))
        for service in sorted(SERVICES):
            logs = self.compose("logs", "--no-color", "--timestamps", service, check_exit=False)
            (directory / f"{service}.log").write_text(logs.stdout + logs.stderr)
        for name in self.devices:
            log = self.compose("exec", "-T", name, "sh", "-c",
                               'cat "$TRACKER_HOME/daemon.log" 2>/dev/null', check_exit=False)
            if log.stdout:
                (directory / f"{name}-daemon.log").write_text(log.stdout)
        return directory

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


def build_old_client():
    """The device image of the released client, from its tag's sources."""
    archive = subprocess.run(["git", "-C", str(ROOT), "archive", OLD_RELEASE], capture_output=True)
    if archive.returncode != 0:
        raise SystemExit(f"cannot read the {OLD_RELEASE} tag, which share-old-client builds; "
                         f"fetch the tags: {archive.stderr.decode().strip()}")
    with tempfile.TemporaryDirectory() as context:
        subprocess.run(["tar", "-x", "-C", context], input=archive.stdout, check=True)
        subprocess.run(
            ["docker", "build", "--quiet", "-t", OLD_IMAGE, "-f", str(HERE / "Dockerfile.device-0.2"), context],
            check=True, stdout=subprocess.DEVNULL,
        )


# Sharing


def two_people(stack):
    """Alice and Bob, each with an account on two devices and a display name."""
    a1, a2, b1, b2 = (stack.device(name) for name in ("alice-1", "alice-2", "bob-1", "bob-2"))
    stack.join(a2, stack.enroll(a1))
    stack.join(b2, stack.enroll(b1))
    for devices, name in (((a1, a2), "Alice"), ((b1, b2), "Bob")):
        for device in devices:
            device.tracker("config", "set", "name", name)
    return a1, a2, b1, b2


def share_code(device):
    return device.json("share", "id")["share_code"]


def project_id(device, name):
    ids = [project["id"] for project in device.json("project", "list") if project["name"] == name]
    check(len(ids) == 1, f"{device.name}: {len(ids)} projects named {name!r}")
    return ids[0]


def invite(owner, project, member):
    step(f"{owner.name} invites {member.name} to {project}")
    invited = owner.json("share", "invite", project, share_code(member))
    check(invited["step"] == "posted", f"{owner.name}: the invitation is not posted: {invited}")
    return invited


def received_from(device, sender_code):
    received = device.json("share", "invites")["received"]
    return [invitation for invitation in received if invitation["sender_code"] == sender_code]


def accept(device, owner):
    """Accepts the device's one invitation, which must come from `owner`'s
    code; `share accept` reads the mailbox itself."""
    step(f"{device.name} accepts, checking the sender's code")
    return device.json("share", "accept", "1", "--from", share_code(owner))


def share(owner, member, project, *titles):
    """Creates `project` with tasks on `owner` and shares it with `member`."""
    step(f"{owner.name} creates {project} and shares it with {member.name}")
    owner.tracker("project", "add", project)
    for title in titles:
        owner.add(title, "--project", project)
    invite(owner, project, member)
    accept(member, owner)
    return project_id(owner, project)


def project_state(device, project):
    """The state export of one project: its record, tasks and dependencies."""
    state = json.loads(device.export())
    tasks = [task for task in state["tasks"] if task["project"] == project]
    ids = {task["id"] for task in tasks}
    return {
        "format": "state",
        "projects": [item for item in state["projects"] if item["id"] == project],
        "tasks": tasks,
        "dependencies": [item for item in state.get("dependencies", []) if item["task"] in ids],
    }


def assert_same_project(project, *devices):
    """Every device, of any person, holds the same state of `project`."""
    with tempfile.TemporaryDirectory() as directory:
        paths = []
        for device in devices:
            path = Path(directory, f"{device.name}.json")
            path.write_text(json.dumps(project_state(device, project)))
            paths.append(path)
        for device, path in zip(devices[1:], paths[1:]):
            process = run(
                [sys.executable, str(ROOT / "scripts" / "compare-state.py"), str(paths[0]), str(path),
                 "--labels", devices[0].name, device.name],
                check_exit=False,
            )
            check(process.returncode == 0, process.stdout.strip() + process.stderr.strip())
    check(project_state(devices[0], project)["tasks"], f"{devices[0].name} has no task of the project")


def project_titles(device, project):
    return {task["title"] for task in project_state(device, project)["tasks"]}


def repair(device, *args, expect=0):
    """`sync repair --json` and the one shared project it reports."""
    report = device.json("sync", "repair", *args, expect=expect, secrets=args)
    projects = report.get("shared_projects") or []
    check(len(projects) == 1, f"{device.name}: repair reported {len(projects)} shared projects: {report}")
    return projects[0]


def repaired(device, *args):
    project = repair(device, *args)
    check(project["outcome"] == "repaired", f"{device.name}: repair outcome {project}")
    return project


def waiting_names(project):
    return {waiting["name"] for waiting in project["waiting"]}


def converge(project, people):
    """Sync rounds until every device of both people holds the same project."""
    step("every device syncs, and all hold the same project")
    sync_round(*people)
    assert_same_project(project, *people)
    a1, a2, b1, b2 = people
    assert_same_state(a1, a2)
    assert_same_state(b1, b2)


def person(stack, device, name):
    """`device` with an account of its own, as the person `name`."""
    stack.enroll(device)
    device.tracker("config", "set", "name", name)


def members(device, project):
    return {person["name"]: person["state"] for person in device.json("share", "members", project)["people"]}


def remove(owner, project, name):
    """`share remove`, which must finish: the relay can be reached."""
    step(f"{owner.name} removes {name} from {project}")
    removed = owner.json("share", "remove", project, name)
    check(removed["complete"] and removed["name"] == name, f"{owner.name}: share remove: {removed}")
    return removed


def told_removed(device, project, owner, unsent=0):
    """The device's next sync says once that `owner` removed it from
    `project`, with the count of its changes that were never sent."""
    step(f"{device.name} syncs and is told once that {owner} removed it from {project}")
    said = device.sync_now().stderr
    line = (f"warning: you were removed from {project} by {owner}; "
            "its tasks stay on this device and no longer sync")
    if unsent == 1:
        line += "; 1 change made here was never sent and stays here only"
    elif unsent:
        line += f"; {unsent} changes made here were never sent and stay here only"
    check(line in said and (unsent or "never sent" not in said), f"{device.name}: sync now said: {said.strip()}")
    again = device.tracker("list").stderr
    check("removed" not in again, f"{device.name}: said again: {again.strip()}")
    marked = [item for item in device.json("project", "list") if item["name"] == project]
    check(marked and marked[0].get("removed"), f"{device.name}: project list shows {marked}")


# Device lists


def own_device(device):
    """The ID of the device itself, from `sync devices`."""
    ids = [listed["id"] for listed in device.json("sync", "devices")["devices"] if listed["current"]]
    check(len(ids) == 1, f"{device.name}: sync devices marks {len(ids)} devices as this one")
    return ids[0]


def device_states(device):
    """Each device of the account and its state on the list, as `device` sees them."""
    return {listed["id"]: listed["state"] for listed in device.json("sync", "devices")["devices"]}


def remove_device(device, target, phrase):
    """`sync devices remove` with the phrase on standard input, which must finish."""
    step(f"{device.name} removes device {target[:8]} with the phrase on standard input")
    removed = device.json("sync", "devices", "remove", target, "--phrase-stdin", stdin=phrase + "\n")
    check(removed["outcome"] == "removed" and removed["device"] == target,
          f"{device.name}: sync devices remove: {removed}")
    return removed


def old_device_is_listed(stack, old, upgraded):
    """An account that the 0.2.0 client `old` creates, so it has no device
    list, until `upgraded`, the current client, joins with the phrase and
    creates it with an entry for each certified device, `old` among them.
    `old` keeps syncing beside the list it ignores. Returns the phrase."""
    phrase = stack.enroll(old)
    old.add("before the device list")
    old.sync_now()
    # 0.2.0 shows a device ID in unpadded base64url, the current client as a UUID.
    old_id = str(uuid.UUID(bytes=base64.urlsafe_b64decode(own_device(old) + "==")))
    stack.join(upgraded, phrase)
    step(f"{upgraded.name} created the device list, which holds {old.name}")
    # One `sync devices` and no `sync now` after `add`, which sends the task
    # itself: each command takes a challenge, and the relay allows an address
    # 20 a minute.
    listed = upgraded.json("sync", "devices")["devices"]
    states = {device["id"]: device["state"] for device in listed}
    expected = {old_id: "live", **{device["id"]: "live" for device in listed if device["current"]}}
    check(len(expected) == 2 and states == expected, f"{upgraded.name} lists {listed}, expected {expected}")
    check("before the device list" in task_titles(upgraded), f"{upgraded.name} has {task_titles(upgraded)}")
    step(f"{old.name} keeps syncing both ways once the list exists")
    upgraded.add("after the device list")
    old.sync_now()
    check("after the device list" in task_titles(old), f"{old.name} has {task_titles(old)}")
    old.add(f"written on {old.name} beside the list")
    old.sync_now()
    upgraded.sync_now()
    check(f"written on {old.name} beside the list" in task_titles(upgraded),
          f"{upgraded.name} has {task_titles(upgraded)}")
    # The relay refills an address's challenges at one every 3 seconds. This
    # setup takes about six from `upgraded`'s; wait for them to return, so
    # the scenario that follows has the room it had when `upgraded` only
    # created the account.
    time.sleep(18)
    return phrase


def told_off_the_list(device, words):
    """The device's sync is refused with exit 5 and says why: `words` is
    "was removed" or "retired"."""
    step(f"{device.name} syncs, is refused and says it {words}")
    said = device.sync_now(expect=5).stderr
    check(f"{words} from your account" in said, f"{device.name}: sync now said: {said.strip()}")
    state = device.status()["device_state"]
    expected = "removed" if words == "was removed" else "retired"
    check(state == expected, f"{device.name}: sync status says this device is {state}")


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


@scenario("share-invite")
def share_invite(stack):
    """Invite to accept, a duplicate invitation, and AC-48: what the relay and a non-member see."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    c1 = stack.device("carol-1")
    stack.enroll(c1)
    c1.tracker("config", "set", "name", "Carol")
    step("alice-1 creates a project and invites Bob twice")
    a1.tracker("project", "add", "Hidden garden")
    a1.add("plant moonflowers", "--project", "Hidden garden")
    first = invite(a1, "Hidden garden", b1)
    again = invite(a1, "Hidden garden", b1)
    check(first["added"] and not again["added"], f"invited twice: {first}, then {again}")
    step("bob-1 sees one invitation, with the claimed names, and accepts it")
    alice = share_code(a1)
    invitations = received_from(b1, alice)
    check(len(invitations) == 1, f"bob-1 sees {len(invitations)} invitations from Alice")
    check((invitations[0]["project_name"], invitations[0]["owner_name"]) == ("Hidden garden", "Alice"),
          f"bob-1's invitation: {invitations[0]}")
    joined = accept(b1, a1)
    check(joined["tasks"] == 1 and not joined["already_joined"], f"bob-1 joined: {joined}")
    project = project_id(a1, "Hidden garden")
    step("an invitation sent again after the acceptance does not ask Bob again")
    invite(a1, "Hidden garden", b1)
    check(not received_from(b1, alice), "bob-1 is asked again after accepting")
    step("Bob's other device gets the project; Alice's other device lists Bob as accepted")
    b2.sync_now()
    check(project_titles(b2, project) == {"plant moonflowers"}, f"bob-2 has {project_titles(b2, project)}")
    a2.sync_now()
    members = {person["name"]: person["state"] for person in a2.json("share", "members", project)["people"]}
    check(members == {"Alice": "owner", "Bob": "accepted"}, f"alice-2 lists {members}")
    b2.add("water the moonflowers", "--project", "Hidden garden")
    sync_round(*people)
    assert_same_project(project, *people)
    step("Carol, who is not a member, has no invitation and cannot reach the project")
    c1.sync_now()
    check(not c1.json("share", "invites")["received"], "carol-1 has an invitation")
    c1.tracker("share", "members", project, expect=3)
    check("plant moonflowers" not in task_titles(c1), "carol-1 has the project's task")
    step("the relay's stored data has no task title, project name or display name in plain text")
    # The relay is stopped while its volume is read; the first grep shows the
    # search reads the database at all.
    stack.relay_volumes(
        "grep -q -a 'SQLite format 3' /data/relay.sqlite3 && "
        "! grep -r -a -l -e moonflowers -e 'Hidden garden' -e Alice -e Bob -e Carol /data"
    )


@scenario("share-edits")
def share_edits(stack):
    """AC-47, AC-50 and AC-51: offline edits by two people merge; assignment and next."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    project = share(a1, b1, "Garden", "water the roses", "weed the beds")
    sync_round(*people)
    roses = next(task["id"] for task in project_state(b2, project)["tasks"] if task["title"] == "water the roses")
    step("alice-1 and bob-1 go offline and edit different fields of the same task")
    for device in (a1, b1):
        stack.disconnect(device)
    a1.tracker("edit", roses, "--priority", "high")
    b1.tracker("edit", roses, "--notes", "the red ones first")
    for device in (a1, b1):
        stack.connect(device)
    sync_round(*people)
    step("both edits are on every device of both people")
    for device in people:
        task = device.view(roses)
        check((task["priority"], task["notes"]) == ("high", "the red ones first"),
              f"{device.name}: {task['priority']!r}, {task['notes']!r}")
    step("alice-1 assigns the task to Bob by name; assigning to Carol, not a member, fails")
    a1.tracker("assign", roses, "Bob")
    a1.tracker("assign", roses, "Carol", expect=3)
    sync_round(*people)
    step("Bob's next list has it, Alice's leaves it out unless --everyone")
    for device in (b1, b2):
        titles = {task["title"] for task in device.json("next", "--project", "Garden")}
        check("water the roses" in titles, f"{device.name}: next has {titles}")
    for device in (a1, a2):
        titles = {task["title"] for task in device.json("next", "--project", "Garden")}
        check(titles == {"weed the beds"}, f"{device.name}: next has {titles}")
        titles = {task["title"] for task in device.json("next", "--project", "Garden", "--everyone")}
        check("water the roses" in titles, f"{device.name}: next --everyone has {titles}")
        titles = {task["title"] for task in device.json("list", "--project", "Garden", "--for", "Bob")}
        check(titles == {"water the roses"}, f"{device.name}: list --for Bob has {titles}")
    step("bob-2 unassigns it; Alice's next list has it again")
    b2.tracker("unassign", roses)
    sync_round(*people)
    titles = {task["title"] for task in a1.json("next", "--project", "Garden")}
    check("water the roses" in titles, f"alice-1: next has {titles}")
    converge(project, people)


@scenario("share-leave")
def share_leave(stack):
    """A member leaves on one device, the other follows, and rejoining catches up both ways."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    project = share(a1, b1, "Garden", "water the roses")
    sync_round(*people)
    step("bob-1 leaves the project")
    b1.tracker("share", "leave", "Garden")
    sync_round(*people)
    step("Alice lists Bob as left; Bob's devices keep the tasks but leave them out of list")
    for device in (a1, a2):
        members = {person["name"]: person["state"] for person in device.json("share", "members", project)["people"]}
        check(members.get("Bob") == "left", f"{device.name} lists {members}")
    for device in (b1, b2):
        left = [item for item in device.json("project", "list") if item["id"] == project]
        check(left and left[0].get("left"), f"{device.name}: project list shows {left}")
        titles = {task["title"] for task in device.json("list", "--all-projects")}
        check("water the roses" not in titles, f"{device.name}: list has {titles}")
    step("Alice changes the project while Bob is away, and Bob writes a task that waits")
    a1.add("prune the hedge", "--project", "Garden")
    b2.add("written after leaving", "--project", "Garden")
    unsent = b2.status()["pending"]
    sync_round(*people)
    check("prune the hedge" not in project_titles(b1, project), "bob-1 got a change after leaving")
    step("bob-2 rejoins: Bob gets Alice's change, and Alice gets Bob's waiting task")
    rejoined = b2.json("share", "rejoin", "Garden")
    check(rejoined["pulled"] >= 1, f"bob-2 rejoined: {rejoined}, {unsent} were pending")
    sync_round(*people)
    for device in people:
        titles = project_titles(device, project)
        check({"prune the hedge", "written after leaving"} <= titles, f"{device.name} has {titles}")
    members = {person["name"]: person["state"] for person in a1.json("share", "members", project)["people"]}
    check(members.get("Bob") == "accepted", f"alice-1 lists {members}")
    converge(project, people)


@scenario("share-old-client")
def share_old_client(stack):
    """A 0.2.0 device of the owner stalls on a shared project and resumes after the upgrade."""
    a1, old, upgraded, b1 = (stack.device(name) for name in ("alice-1", "alice-old", "alice-upgraded", "bob-1"))
    step("alice-old runs the released client")
    version = old.tracker("--version").stdout.strip()
    check(version.startswith("tracker 0.2."), f"alice-old runs {version!r}")
    old_device_is_listed(stack, old, a1)
    stack.enroll(b1)
    for device, name in ((a1, "Alice"), (b1, "Bob")):
        device.tracker("config", "set", "name", name)
    step("sharing warns to upgrade every device first")
    a1.tracker("project", "add", "Garden")
    a1.add("water the roses", "--project", "Garden")
    process = a1.tracker("share", "invite", "Garden", share_code(b1))
    check("Upgrade Tracker on all of your devices" in process.stdout, f"alice-1: {process.stdout.strip()}")
    accept(b1, a1)
    project = project_id(a1, "Garden")
    b1.add("Bob's task", "--project", "Garden")
    b1.sync_now()
    a1.sync_now()
    step("alice-old stalls on Bob's change, says sync is failing, and keeps the store as it was")
    old.sync_now(expect=5)
    old.sync_now(expect=5)
    status = old.status()
    check(status["last_error"], f"alice-old status: {status}")
    check("Bob's task" not in task_titles(old), "alice-old applied Bob's change")
    step("alice-old still gets changes to the projects that are not shared")
    a1.add("Inbox after sharing")
    a1.sync_now()
    old.sync_now(expect=5)
    check("Inbox after sharing" in task_titles(old), "alice-old stopped pulling the Inbox too")
    step("the same device, upgraded, resumes and catches up")
    upgraded.sync_now()
    status = upgraded.status()
    check(status["last_error"] is None and status["pending"] == 0, f"alice-upgraded status: {status}")
    titles = project_titles(upgraded, project)
    check(titles == {"water the roses", "Bob's task"}, f"alice-upgraded has {titles}")
    sync_round(a1, upgraded, b1)
    assert_same_state(a1, upgraded)
    assert_same_project(project, a1, upgraded, b1)


def shared_before_snapshot(stack, snapshot):
    """Alice and Bob; the relay snapshot `snapshot` holds their accounts and
    devices, taken before sharing; then a shared project with a task by each."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    step(f"snapshot the relay's volume as {snapshot}, before sharing")
    stack.snapshot_relay(snapshot)
    project = share(a1, b1, "Garden", "water the roses")
    b1.add("Bob's task", "--project", "Garden")
    sync_round(*people)
    assert_same_project(project, *people)
    return people, project


def repair_the_others(people, first):
    step("the other devices repair")
    for device in people:
        if device not in first:
            repaired(device)


@scenario("share-repair-owner-first")
def share_repair_owner_first(stack):
    """After a restore, the owner repairs first and then the member; a move to another relay is refused."""
    people, project = shared_before_snapshot(stack, "accounts")
    a1, a2, b1, b2 = people
    step("sync repair --relay is refused while the store holds a shared project, with no request")
    stack.disconnect(a1)
    process = a1.tracker("sync", "repair", "--relay", "https://elsewhere.internal", expect=4)
    check("Garden" in process.stderr, f"alice-1: {process.stderr.strip()}")
    stack.connect(a1)
    step("restore the relay from before sharing")
    stack.restore_relay("accounts")
    b1.sync_now(expect=5)
    step("alice-1, the owner, repairs: the roster and both people's changes return")
    owner = repaired(a1)
    check(owner["owner"] and owner["roster_entries_restored"] and owner["envelopes_uploaded"] >= 2
          and not owner["waiting"], f"alice-1 repair: {owner}")
    step("bob-1, the member, repairs")
    repaired(b1)
    repair_the_others(people, (a1, b1))
    converge(project, people)


@scenario("share-repair-member-first")
def share_repair_member_first(stack):
    """After a restore, the member repairs first and waits for the owner, then finishes after the owner."""
    people, project = shared_before_snapshot(stack, "accounts")
    a1, a2, b1, b2 = people
    stack.restore_relay("accounts")
    step("bob-1 repairs first: the project waits for its owner, exit 5, nothing uploaded")
    member = repair(b1, expect=5)
    check(member["outcome"] == "waits_for_owner" and not member["roster_entries_restored"]
          and member["envelopes_uploaded"] == 0 and member["ops_sealed"] == 0,
          f"bob-1 repair: {member}")
    step("alice-1 repairs and restores every roster entry: Bob uploaded none")
    owner = repaired(a1)
    restored = owner["roster_entries_restored"]
    check(restored == list(range(1, len(restored) + 1)) and len(restored) >= 2,
          f"alice-1 restored roster entries {restored}")
    step("bob-1 repairs again and finishes")
    repaired(b1)
    repair_the_others(people, (a1, b1))
    converge(project, people)


@scenario("share-repair-total-loss")
def share_repair_total_loss(stack):
    """The relay loses everything: the owner lists the member as waiting until the member repairs."""
    step("snapshot the empty relay")
    stack.snapshot_relay("empty")
    people = two_people(stack)
    a1, a2, b1, b2 = people
    project = share(a1, b1, "Garden", "water the roses")
    b1.add("Bob's task", "--project", "Garden")
    sync_round(*people)
    step("restore the empty relay: every account is lost")
    stack.restore_relay("empty")
    step("alice-1 repairs with a new invite code; Bob's changes wait for Bob")
    code = stack.invite()
    owner = repaired(a1, "--invite", code)
    check(owner["roster_entries_restored"] and waiting_names(owner) == {"Bob"}, f"alice-1 repair: {owner}")
    step("a second repair by alice-1 still lists Bob as waiting")
    check(waiting_names(repaired(a1)) == {"Bob"}, "Bob no longer waits before repairing")
    step("bob-1 repairs with a new invite code")
    repaired(b1, "--invite", stack.invite())
    step("alice-1 no longer lists Bob as waiting")
    check(not repaired(a1)["waiting"], "Bob still waits after repairing")
    repair_the_others(people, (a1, b1))
    converge(project, people)
    check(project_titles(a2, project) == {"water the roses", "Bob's task"}, "a task is lost")


@scenario("share-repair-partial")
def share_repair_partial(stack):
    """A member alone restores the roster entries and changes that a partial loss took."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    c1 = stack.device("carol-1")
    stack.enroll(c1)
    c1.tracker("config", "set", "name", "Carol")
    project = share(a1, b1, "Garden", "water the roses")
    sync_round(*people)
    step("snapshot the relay, once Bob has joined")
    stack.snapshot_relay("bob-joined")
    invite(a1, "Garden", c1)
    accept(c1, a1)
    c1.add("Carol's task", "--project", "Garden")
    a1.add("after the snapshot", "--project", "Garden")
    sync_round(*people, c1)
    step("restore the relay: Carol's roster entries and the later changes are lost")
    stack.restore_relay("bob-joined")
    step("bob-1 repairs alone and restores them")
    member = repaired(b1)
    check(member["roster_entries_restored"] and member["envelopes_uploaded"] >= 2,
          f"bob-1 repair: {member}")
    step("bob-2 gets everything from the relay before Alice or Carol repairs")
    b2.sync_now()
    titles = project_titles(b2, project)
    check({"Carol's task", "after the snapshot"} <= titles, f"bob-2 has {titles}")
    members = {person["name"]: person["state"] for person in b2.json("share", "members", project)["people"]}
    check(members.get("Carol") == "accepted", f"bob-2 lists {members}")
    for device in (a1, a2, c1):
        repaired(device)
    sync_round(*people, c1)
    assert_same_project(project, *people, c1)


@scenario("share-repair-mailbox")
def share_repair_mailbox(stack):
    """An invitation the relay lost from the mailbox is posted again by the owner's repair."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    alice, bob = share_code(a1), share_code(b1)
    a1.tracker("project", "add", "Garden")
    a1.add("water the roses", "--project", "Garden")
    step("snapshot the relay before the invitation")
    stack.snapshot_relay("before-invitation")
    invite(a1, "Garden", b1)
    step("restore the relay: Bob's mailbox is empty")
    stack.restore_relay("before-invitation")
    check(not received_from(b1, alice), "bob-1 still has the invitation")
    step("alice-1 repairs and posts the invitation again")
    owner = repaired(a1)
    # Bob has no name in the project until he accepts, so his code names him.
    reposted = [person["share_code"] for person in owner["invitations_reposted"]]
    check(reposted == [bob], f"alice-1 repair: {owner}")
    accept(b1, a1)
    project = project_id(a1, "Garden")
    repaired(a2)
    converge(project, people)


@scenario("share-remove-offline")
def share_remove_offline(stack):
    """A member removed while offline is told once, keeps the tasks, and syncs the project no more."""
    people = two_people(stack)
    a1, a2, b1, b2 = people
    c1 = stack.device("carol-1")
    person(stack, c1, "Carol")
    project = share(a1, b1, "Garden", "water the roses")
    invite(a1, "Garden", c1)
    accept(c1, a1)
    b1.add("Bob's task", "--project", "Garden")
    sync_round(*people, c1)
    step("Bob's devices leave the network; bob-1 writes a task that is not sent")
    for device in (b1, b2):
        stack.disconnect(device)
    b1.add("written offline by Bob", "--project", "Garden")
    removed = remove(a1, "Garden", "Bob")
    check(removed["key_updates"] == 1, f"alice-1: the new key went to {removed['key_updates']} people, not Carol alone")
    a1.add("after Bob's removal", "--project", "Garden")
    sync_round(a1, a2, c1)
    step("Alice's other device and Carol list Bob as removed and get the change after it")
    for device in (a2, c1):
        check(members(device, project).get("Bob") == "removed", f"{device.name} lists {members(device, project)}")
        check("after Bob's removal" in project_titles(device, project), f"{device.name} has {project_titles(device, project)}")
    step("Bob's devices come back")
    for device in (b1, b2):
        stack.connect(device)
    told_removed(b1, "Garden", "Alice", unsent=1)
    told_removed(b2, "Garden", "Alice")
    step("Bob keeps the project's tasks, without the change written after the removal")
    for device in (b1, b2):
        titles = {task["title"] for task in device.json("list", "--project", "Garden")}
        check({"water the roses", "Bob's task"} <= titles and "after Bob's removal" not in titles,
              f"{device.name}: list --project Garden has {titles}")
        listed = {task["title"] for task in device.json("list", "--all-projects")}
        check("water the roses" not in listed, f"{device.name}: list leaves the project out, but has {listed}")
    step("bob-2 writes to the project after the removal; sync succeeds and the change stays unsent")
    b2.add("written by Bob after the removal", "--project", "Garden")
    process = b2.sync_now()
    status = b2.status()
    check("warning" not in process.stderr and status["last_error"] is None and status["pending"] == 1,
          f"bob-2: sync now said {process.stderr.strip()!r}; status {status}")
    step("nothing Bob wrote after the removal reaches Alice or Carol")
    sync_round(a1, a2, c1)
    for device in (a1, a2, c1):
        titles = project_titles(device, project)
        check(not {"written offline by Bob", "written by Bob after the removal"} & titles,
              f"{device.name} has {titles}")
    step("Alice and Carol hold the same project, with Bob's task from before the removal")
    assert_same_project(project, a1, a2, c1)
    check("Bob's task" in project_titles(c1, project), "Bob's task before the removal is lost")


@scenario("share-remove-twice-offline")
def share_remove_twice_offline(stack):
    """A member offline through two removals catches up with both keys, and its offline change is sealed again."""
    a1, a2, b1, d1, c1 = (stack.device(name) for name in ("alice-1", "alice-2", "bob-1", "bob-2", "carol-1"))
    stack.join(a2, stack.enroll(a1))
    for device in (a1, a2):
        device.tracker("config", "set", "name", "Alice")
    # bob-2 is a third member, Dave, with an account of his own.
    for device, name in ((b1, "Bob"), (d1, "Dave"), (c1, "Carol")):
        person(stack, device, name)
    project = share(a1, b1, "Garden", "water the roses")
    for member in (c1, d1):
        invite(a1, "Garden", member)
        accept(member, a1)
    for device, name in ((b1, "Bob"), (d1, "Dave"), (c1, "Carol")):
        device.add(f"{name}'s task", "--project", "Garden")
    everyone = (a1, a2, b1, d1, c1)
    sync_round(*everyone)
    assert_same_project(project, *everyone)
    step("carol-1 leaves the network and writes a task that is not sent")
    stack.disconnect(c1)
    c1.add("written offline by Carol", "--project", "Garden")
    remove(a1, "Garden", "Bob")
    a1.add("between the removals", "--project", "Garden")
    a1.sync_now()
    remove(a1, "Garden", "Dave")
    a1.add("after both removals", "--project", "Garden")
    sync_round(a1, a2)
    told_removed(b1, "Garden", "Alice")
    told_removed(d1, "Garden", "Alice")
    step("Bob and Dave write to the project after their removal, and sync")
    for device, name in ((b1, "Bob"), (d1, "Dave")):
        device.add(f"written by {name} after the removal", "--project", "Garden")
        device.sync_now()
    step("carol-1 comes back and syncs")
    stack.connect(c1)
    sync_round(c1, a1, a2)
    step("Carol has every change after both removals, and Alice has Carol's offline task")
    titles = project_titles(c1, project)
    check({"between the removals", "after both removals"} <= titles, f"carol-1 has {titles}")
    check("written offline by Carol" in project_titles(a1, project), f"alice-1 has {project_titles(a1, project)}")
    listed = members(c1, project)
    check((listed.get("Bob"), listed.get("Dave"), listed.get("Carol")) == ("removed", "removed", "accepted"),
          f"carol-1 lists {listed}")
    status = c1.status()
    check(status["last_error"] is None and status["pending"] == 0, f"carol-1 status: {status}")
    step("nothing Bob or Dave wrote after the removals is on Alice's or Carol's devices")
    for device in (a1, a2, c1):
        titles = project_titles(device, project)
        check(not {"written by Bob after the removal", "written by Dave after the removal"} & titles,
              f"{device.name} has {titles}")
    assert_same_project(project, a1, a2, c1)
    assert_same_state(a1, a2)


@scenario("share-remove-old-client")
def share_remove_old_client(stack):
    """A 0.2.0 device of the owner meets removals without hanging; after the upgrade it catches up."""
    a1, old, upgraded, b1, c1 = (
        stack.device(name) for name in ("alice-1", "alice-old", "alice-upgraded", "bob-1", "carol-1"))
    version = old.tracker("--version").stdout.strip()
    check(version.startswith("tracker 0.2."), f"alice-old runs {version!r}")
    old_device_is_listed(stack, old, a1)
    a1.tracker("config", "set", "name", "Alice")
    for device, name in ((b1, "Bob"), (c1, "Carol")):
        person(stack, device, name)
    # A withdrawn invitation is a removal whose every change is signed by
    # Alice's devices, so alice-old meets the removal's records and the new
    # epoch without first stalling on a change by another person.
    step("alice-1 invites Carol to Shed and withdraws the invitation before she accepts")
    a1.tracker("project", "add", "Shed")
    a1.add("oil the hinges", "--project", "Shed")
    invite(a1, "Shed", c1)
    withdrawn = a1.json("share", "remove", "Shed", share_code(c1)[:30])
    check(withdrawn["invitation"] and withdrawn["complete"], f"alice-1: share remove: {withdrawn}")
    a1.add("after the withdrawal", "--project", "Shed")
    a1.sync_now()
    shed = project_id(a1, "Shed")
    step("alice-old applies Alice's change at the new key, and keeps the removal's changes for an upgrade")
    process = old.sync_now(timeout=120)
    check("changes from a newer version of Tracker are kept but not applied; upgrade tracker" in process.stderr,
          f"alice-old: sync now said {process.stderr.strip()!r}")
    check({"oil the hinges", "after the withdrawal"} <= task_titles(old), f"alice-old has {task_titles(old)}")
    step("a change alice-old writes to Shed reaches alice-1")
    old.add("written on alice-old", "--project", "Shed")
    old.sync_now(timeout=120)
    a1.sync_now()
    check("written on alice-old" in project_titles(a1, shed), f"alice-1 has {project_titles(a1, shed)}")
    project = share(a1, b1, "Garden", "water the roses")
    invite(a1, "Garden", c1)
    accept(c1, a1)
    sync_round(a1, b1, c1)
    step("alice-old stalls on Garden, which has changes by Bob and Carol, before the removal")
    old.sync_now(expect=5, timeout=120)
    remove(a1, "Garden", "Bob")
    a1.add("after Bob's removal", "--project", "Garden")
    a1.add("Inbox after the removal")
    sync_round(a1, c1)
    step("alice-old meets the removal: each sync ends within the timeout with exit 5 and an error")
    for _ in range(2):
        old.sync_now(expect=5, timeout=120)
    status = old.json("sync", "status", timeout=60)
    check(status["last_error"], f"alice-old status: {status}")
    check("after Bob's removal" not in task_titles(old), "alice-old applied a change after the removal")
    step("alice-old still gets changes to the projects that are not shared")
    check("Inbox after the removal" in task_titles(old), "alice-old stopped pulling the Inbox too")
    step("the same device, upgraded, resumes, lists Bob as removed and catches up")
    upgraded.sync_now(timeout=120)
    status = upgraded.status()
    check(status["last_error"] is None and status["pending"] == 0, f"alice-upgraded status: {status}")
    check(members(upgraded, project).get("Bob") == "removed", f"alice-upgraded lists {members(upgraded, project)}")
    sync_round(a1, upgraded, c1)
    assert_same_state(a1, upgraded)
    assert_same_project(project, a1, upgraded, c1)
    assert_same_project(shed, a1, upgraded)


@scenario("share-remove-repair")
def share_remove_repair(stack):
    """The relay loses everything after a removal: everyone repairs, and the removed member stays removed."""
    step("snapshot the empty relay")
    stack.snapshot_relay("empty")
    people = two_people(stack)
    a1, a2, b1, b2 = people
    c1 = stack.device("carol-1")
    person(stack, c1, "Carol")
    project = share(a1, b1, "Garden", "water the roses")
    invite(a1, "Garden", c1)
    accept(c1, a1)
    b1.add("Bob's task", "--project", "Garden")
    c1.add("Carol's task", "--project", "Garden")
    sync_round(*people, c1)
    remove(a1, "Garden", "Carol")
    a1.add("after Carol's removal", "--project", "Garden")
    sync_round(*people)
    told_removed(c1, "Garden", "Alice")
    step("restore the empty relay: every account is lost")
    stack.restore_relay("empty")
    step("alice-1 repairs first, with a new invite code")
    owner = repaired(a1, "--invite", stack.invite())
    check(owner["manifests_restored"] and waiting_names(owner) == {"Bob", "Carol"}, f"alice-1 repair: {owner}")
    step("bob-1 repairs with a new invite code; Carol's changes from before the removal wait for her")
    member = repaired(b1, "--invite", stack.invite())
    check(waiting_names(member) == {"Carol"}, f"bob-1 repair: {member}")
    repair_the_others(people, (a1, b1))
    step("carol-1, who was removed, repairs: nothing of the project is restored")
    removed = repair(c1, "--invite", stack.invite())
    check(removed["outcome"] == "removed" and removed["envelopes_uploaded"] == 0, f"carol-1 repair: {removed}")
    step("alice-1 repairs again: nobody waits, and Carol's earlier changes are uploaded")
    again = repaired(a1)
    check(not again["waiting"] and again["envelopes_uploaded"] >= 1, f"alice-1 repair: {again}")
    converge(project, people)
    titles = project_titles(a2, project)
    check({"water the roses", "Bob's task", "Carol's task", "after Carol's removal"} <= titles,
          f"alice-2 has {titles}")
    check(members(b2, project).get("Carol") == "removed", f"bob-2 lists {members(b2, project)}")
    step("Carol stays removed: what Alice writes after the repair does not reach her")
    a1.add("after the repair", "--project", "Garden")
    a1.sync_now()
    process = c1.sync_now()
    check("removed" not in process.stderr, f"carol-1 is told again: {process.stderr.strip()}")
    check("after the repair" not in project_titles(c1, project), "carol-1 got a change after the repair")
    marked = [item for item in c1.json("project", "list") if item["id"] == project]
    check(marked and marked[0].get("removed"), f"carol-1: project list shows {marked}")


def three_devices(stack):
    """Alice's account on alice-1, alice-2 and alice-3, and its phrase."""
    a1, a2, a3 = (stack.device(name) for name in ("alice-1", "alice-2", "alice-3"))
    phrase = stack.enroll(a1)
    for device in (a2, a3):
        stack.join(device, phrase)
    return (a1, a2, a3), phrase


@scenario("device-remove")
def device_remove(stack):
    """One of three devices is removed: it is refused and says so, the others agree, and it joins again as a new one."""
    (a1, a2, a3), phrase = three_devices(stack)
    a3.add("sent by alice-3")
    a3.sync_now()
    sync_round(a1, a2)
    target = own_device(a3)
    step("alice-3 leaves the network and writes a task that is not sent")
    stack.disconnect(a3)
    a3.add("written offline on alice-3")
    remove_device(a1, target, phrase)
    a1.add("after the removal")
    sync_round(a1, a2)
    step("alice-2 lists alice-3 as removed")
    check(device_states(a2).get(target) == "removed", f"alice-2 lists {device_states(a2)}")
    stack.connect(a3)
    told_off_the_list(a3, "was removed")
    step("alice-3 keeps its tasks, and gets nothing written after the removal")
    titles = task_titles(a3)
    check({"sent by alice-3", "written offline on alice-3"} <= titles and "after the removal" not in titles,
          f"alice-3 has {titles}")
    step("alice-1 and alice-2 agree: alice-3's task sent before the removal counts, the offline one never arrives")
    for device in (a1, a2):
        titles = task_titles(device)
        check("sent by alice-3" in titles and "written offline on alice-3" not in titles,
              f"{device.name} has {titles}")
    assert_same_state(a1, a2)
    step("alice-3 joins again with the phrase, as a new device")
    stack.join(a3, phrase)
    rejoined = own_device(a3)
    check(rejoined != target, "alice-3 kept the removed device's ID")
    a3.add("written after joining again")
    a3.sync_now()
    sync_round(a1, a2)
    states = device_states(a1)
    check(states.get(target) == "removed" and states.get(rejoined) == "live", f"alice-1 lists {states}")
    step("alice-3 syncs both ways; its change from before joining again stays on it alone")
    check("after the removal" in task_titles(a3), f"alice-3 has {task_titles(a3)}")
    for device in (a1, a2):
        titles = task_titles(device)
        check("written after joining again" in titles and "written offline on alice-3" not in titles,
              f"{device.name} has {titles}")
    assert_same_state(a1, a2)


@scenario("device-remove-shared")
def device_remove_shared(stack):
    """A member removes a device; the project waits until the owner's device syncs, and a third person agrees."""
    a1, a2, b1, b2, c1 = (stack.device(name) for name in ("alice-1", "alice-2", "bob-1", "bob-2", "carol-1"))
    stack.join(a2, stack.enroll(a1))
    bob = stack.enroll(b1)
    stack.join(b2, bob)
    for devices, name in (((a1, a2), "Alice"), ((b1, b2), "Bob")):
        for device in devices:
            device.tracker("config", "set", "name", name)
    person(stack, c1, "Carol")
    project = share(a1, b1, "Garden", "water the roses")
    invite(a1, "Garden", c1)
    accept(c1, a1)
    step("bob-2 gets Garden from Bob's account and writes to it")
    b2.sync_now()
    b2.add("sent by bob-2", "--project", "Garden")
    everyone = (a1, a2, b1, b2, c1)
    sync_round(*everyone)
    assert_same_project(project, *everyone)
    target = own_device(b2)
    step("bob-2 leaves the network and writes a task that is not sent")
    stack.disconnect(b2)
    b2.add("written offline on bob-2", "--project", "Garden")
    remove_device(b1, target, bob)
    step("bob-1 says Garden waits for its owner's device")
    b1.sync_now()
    waiting = b1.status().get("waiting") or ""
    check("Garden waits for its owner's device" in waiting, f"bob-1: sync status waiting: {waiting!r}")
    step("alice-1 syncs, and her device cuts Bob's removed device from Garden")
    a1.sync_now()
    step("bob-1 no longer waits")
    b1.sync_now()
    status = b1.status()
    check(not status.get("waiting") and status["last_error"] is None, f"bob-1 status: {status}")
    step("Carol, Alice and Bob hold the same project, with bob-2's task from before the removal")
    sync_round(a1, a2, b1, c1)
    assert_same_project(project, a1, a2, b1, c1)
    check("sent by bob-2" in project_titles(c1, project), f"carol-1 has {project_titles(c1, project)}")
    stack.connect(b2)
    told_off_the_list(b2, "was removed")
    step("bob-2's offline task reaches nobody")
    sync_round(a1, a2, b1, c1)
    for device in (a1, a2, b1, c1):
        titles = project_titles(device, project)
        check("written offline on bob-2" not in titles, f"{device.name} has {titles}")
    assert_same_project(project, a1, a2, b1, c1)


@scenario("device-retire")
def device_retire(stack):
    """A device retires after sending its changes; they still count, also on a device that joins later."""
    a1, a2, a3 = (stack.device(name) for name in ("alice-1", "alice-2", "alice-3"))
    phrase = stack.enroll(a1)
    stack.join(a2, phrase)
    target = own_device(a2)
    stack.disconnect(a2)
    a2.add("written on alice-2 before retiring")
    stack.connect(a2)
    step("alice-2 retires: it sends what it had not sent, then stops")
    retired = a2.json("sync", "devices", "retire", "--yes")
    check(retired["outcome"] == "retired" and retired["unsent"] == 0, f"alice-2: sync devices retire: {retired}")
    told_off_the_list(a2, "retired")
    check("written on alice-2 before retiring" in task_titles(a2), "alice-2 lost its task")
    step("alice-1 lists alice-2 as retired and has its task")
    a1.sync_now()
    check(device_states(a1).get(target) == "retired", f"alice-1 lists {device_states(a1)}")
    check("written on alice-2 before retiring" in task_titles(a1), f"alice-1 has {task_titles(a1)}")
    step("alice-3 joins after the retirement and accepts what alice-2 signed")
    stack.join(a3, phrase)
    check("written on alice-2 before retiring" in task_titles(a3), f"alice-3 has {task_titles(a3)}")
    sync_round(a1, a3)
    assert_same_state(a1, a3)


@scenario("device-remove-repair")
def device_remove_repair(stack):
    """The relay is restored from before a removal: a device's repair returns it, and the removed device is refused again."""
    (a1, a2, a3), phrase = three_devices(stack)
    a1.add("before the snapshot")
    sync_round(a1, a2, a3)
    target = own_device(a3)
    step("snapshot the relay, with all three devices live")
    stack.snapshot_relay("three-devices")
    step("alice-3 leaves the network before it learns of its removal")
    stack.disconnect(a3)
    remove_device(a1, target, phrase)
    a1.add("after the removal")
    sync_round(a1, a2)
    step("restore the relay from before the removal")
    stack.restore_relay("three-devices")
    step("alice-1 repairs: the removal and its device manifest go back")
    report = a1.json("sync", "repair")
    returned = report["device_list"]
    check(returned["entries_restored"] and returned["manifests_restored"] == [target],
          f"alice-1 repair: {returned}")
    step("alice-2 repairs, and both agree")
    a2.json("sync", "repair")
    sync_round(a1, a2)
    assert_same_state(a1, a2)
    check("after the removal" in task_titles(a2), f"alice-2 has {task_titles(a2)}")
    check(device_states(a2).get(target) == "removed", f"alice-2 lists {device_states(a2)}")
    stack.connect(a3)
    told_off_the_list(a3, "was removed")
    check("after the removal" not in task_titles(a3), "alice-3 got a change written after its removal")


@scenario("device-list-old-client")
def device_list_old_client(stack):
    """A 0.2.0 device that joins an account with a device list is served nothing; upgraded, it finishes joining."""
    a1, old, upgraded = (stack.device(name) for name in ("alice-1", "alice-old", "alice-upgraded"))
    version = old.tracker("--version").stdout.strip()
    check(version.startswith("tracker 0.2."), f"alice-old runs {version!r}")
    phrase = stack.enroll(a1)
    a1.add("before alice-old joins")
    a1.sync_now()
    old.tracker("add", "written on alice-old")
    step("alice-old joins with the released client: the relay serves the unlisted device nothing")
    joined = old.tracker("sync", "enable", "--relay", RELAY, "--join", "--phrase-stdin", "--secret-store", "file",
                         stdin=phrase + "\n", expect=None, timeout=120)
    check(joined.returncode != 0, "alice-old: joining an account with a device list succeeded")
    check(old.sync_now(expect=None, timeout=120).returncode != 0, "alice-old: sync now succeeded")
    titles = task_titles(old)
    check("written on alice-old" in titles and "before alice-old joins" not in titles, f"alice-old has {titles}")
    step("the same device, upgraded, does not sync until it joins again")
    check(upgraded.sync_now(expect=None).returncode != 0, "alice-upgraded synced without joining again")
    stack.join(upgraded, phrase)
    step("it is on the list and syncs both ways, with the task written before the upgrade")
    upgraded.sync_now()
    a1.sync_now()
    check(device_states(a1).get(own_device(upgraded)) == "live", f"alice-1 lists {device_states(a1)}")
    check("before alice-old joins" in task_titles(upgraded), f"alice-upgraded has {task_titles(upgraded)}")
    check("written on alice-old" in task_titles(a1), f"alice-1 has {task_titles(a1)}")
    assert_same_state(a1, upgraded)


@scenario("device-list-upgrade")
def device_list_upgrade(stack):
    """A 0.2.0 account on the current relay has no device list; its upgraded device syncs without one, until a join creates it."""
    a1, old, upgraded = (stack.device(name) for name in ("alice-1", "alice-old", "alice-upgraded"))
    version = old.tracker("--version").stdout.strip()
    check(version.startswith("tracker 0.2."), f"alice-old runs {version!r}")
    phrase = stack.enroll(old)
    step("alice-old syncs with the relay, which keeps device lists, and its account has none")
    old.add("written on alice-old")
    old.sync_now()
    step("the same device, upgraded, syncs without the phrase and creates no list")
    upgraded.sync_now()
    upgraded.add("written after the upgrade")
    upgraded.sync_now()
    status = upgraded.status()
    check(status["last_error"] is None and status["pending"] == 0, f"alice-upgraded status: {status}")
    # No device state: the device has read no list, since the account has none.
    check(status.get("device_state") is None, f"alice-upgraded status: {status}")
    stack.join(a1, phrase)
    step("alice-1's join creates the list with both devices, and both sync both ways")
    check(device_states(a1) == {own_device(upgraded): "live", own_device(a1): "live"}, f"alice-1 lists {device_states(a1)}")
    check({"written on alice-old", "written after the upgrade"} <= task_titles(a1), f"alice-1 has {task_titles(a1)}")
    a1.add("written on alice-1")
    upgraded.sync_now()
    check(device_states(upgraded).get(own_device(upgraded)) == "live", f"alice-upgraded lists {device_states(upgraded)}")
    a1.sync_now()
    assert_same_state(a1, upgraded)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("scenarios", nargs="*", metavar="SCENARIO")
    parser.add_argument("--list", action="store_true", help="list the scenarios and exit")
    parser.add_argument("--keep", action="store_true", help="leave the last stack up")
    parser.add_argument("--no-build", action="store_true", help="use the images already built")
    args = parser.parse_args()
    if args.list:
        for name, function in SCENARIOS.items():
            print(f"{name:26} {function.__doc__}")
        return 0
    unknown = [name for name in args.scenarios if name not in SCENARIOS]
    if unknown:
        parser.error(f"unknown scenario {', '.join(unknown)}; --list shows them")
    selected = args.scenarios or list(SCENARIOS)

    if not args.no_build:
        print("building the relay and device images", flush=True)
        subprocess.run([*COMPOSE, "build", "--quiet"], check=True)
        print(f"building the {OLD_RELEASE} device image", flush=True)
        build_old_client()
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
                print(f"  logs: {stack.save_logs(name)}", flush=True)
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

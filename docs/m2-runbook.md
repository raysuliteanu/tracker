# Manual validation runbook

What still needs real machines or a person, for personal sync (M2) and sharing
(M4). Everything else is automated.

## What the tests cover instead

`just system-test` automates the checks this runbook used to make by hand on
two machines (AC-25 and AC-26), and more: it runs the relay behind Caddy with
its own certificate authority and several devices in Docker containers, with
the CLI and relay built from the working copy (`tests/system/run.py`; see
[CONTRIBUTING.md](../CONTRIBUTING.md#system-tests)). The System test workflow
runs it on every push that changes more than documentation. Its scenarios
cover:

| Scenario | What it checks |
| --- | --- |
| `enroll-join` | Enrolling with an invite, joining with `--phrase-stdin`, and the history from before sync arriving (AC-26) |
| `merge` | Offline edits to different fields of a task merging, with the relay stopped (AC-25); a same-field conflict keeping the losing value in the log |
| `daemon` | The daemon syncing with no `sync now` (AC-28), and `sync status` |
| `offline` | A device off the network working with no sync warning, `sync now` exiting with 5, and catching up when it returns |
| `relay-restore` | The relay restored from an older copy of its volume: sync naming the repair, and `tracker sync repair` restoring every change (AC-36) |
| `clock-ahead` | Changes from a device whose clock is days ahead held until `tracker sync accept` |
| `devices-inbox` | `sync devices` on three devices (AC-39); a used Inbox renamed on join (AC-35) |

Sharing has nine scenarios of its own, with two people on two devices each, a
person who is not a member, and a released 0.2.0 client:

| Scenario | Covers |
| --- | --- |
| `share-invite` | Inviting and accepting, a second invitation for the same project, and a person who is not a member seeing nothing (AC-48) |
| `share-edits` | Offline edits by two people merging on every device (AC-47); assigning, unassigning and the next list (AC-50, AC-51) |
| `share-leave` | Leaving on one device, the other following, and rejoining |
| `share-old-client` | A 0.2.0 device stalling on a member's change, keeping its store, and catching up after the upgrade |
| `share-repair-owner-first`, `share-repair-member-first` | The relay restored from an older copy, repaired in each order; a move to another relay refused |
| `share-repair-total-loss` | Every account lost, and each device repairing |
| `share-repair-partial` | A member restoring a shorter roster and later changes alone |
| `share-repair-mailbox` | The owner's repair posting a lost invitation again |

The finer cases stay in process against the relay's own code
(`crates/tracker-sync/tests/`, `crates/tracker-server/tests/`), and the
`share` commands end to end are in `crates/tracker-cli/tests/share.rs`.

## What still needs a person

Parts 1 to 3 set up the relay and two machines for it; the later parts use
them.

| Task | Covered by |
| --- | --- |
| TRK-44 M2-E.4 `daemon install` survives a reboot | Part 4: launchd on macOS, systemd on a real Linux login. Passed; repeat when the daemon or its install changes |
| TRK-56 M2-G.4 Dogfood sync across devices | Part 5, then ongoing |
| TRK-57 M2-G.5 A second person follows the self-hosting guide | Part 1, if that person does it |
| TRK-227 M4-G.4 Share the `tracker` project between two accounts | Part 6, then ongoing |
| TRK-113 M2-G.6 Independent security review | Not covered: it needs a reviewer |

The containers keep their keys in the file secret store, so Part 3 is also
where the macOS default and the operating system's credential stores
(`--secret-store os`: the Keychain, or the Secret Service on a desktop login)
meet a real relay.

You need a macOS machine (your usual one, with your real store), a Linux
machine, and a host for the relay with Docker. The relay host can be the Linux
machine. A public domain is not needed: Part 1 uses a private name and Caddy's
own certificate authority, which the guide also describes. Allow about half an
hour, plus a night for the reboot check if you prefer.

Write down anything confusing, slow or wrong as you go; Part 7 turns it into
tasks.

## Part 1: Run the relay

If someone else is available, let them do this part from
[`self-hosting.md`](self-hosting.md) alone, without this runbook. That is the
TRK-57 check. Note where they get stuck.

Follow the guide's [Without a public domain](self-hosting.md#without-a-public-domain)
section with the name `relay.internal`, and require invites. On the relay host:

```sh
git clone <tracker repository> && cd tracker
cat > .env <<'EOF'
TRACKER_DOMAIN=relay.internal
TRACKER_CADDY_ARGS=--internal-certs
TRACKER_SERVER_INVITE_REQUIRED=1
EOF
docker compose up -d
docker compose cp caddy:/data/caddy/pki/authorities/local/root.crt relay-root.crt
docker compose exec relay tracker-server add-invite   # prints a code once; keep it
```

Copy `relay-root.crt` to both machines. On each, add `relay.internal` to
`/etc/hosts` and trust the certificate, as the guide shows. The address is the
relay host's, not a container's: `127.0.0.1` on the relay host itself, and its
network address (`ipconfig getifaddr en0` on macOS,
`ip -4 -brief addr show scope global` on Linux) on the other machine. Then, on each:

```sh
curl https://relay.internal/v1/info    # JSON with the relay's limits
```

With a public domain instead, leave out `TRACKER_CADDY_ARGS` and the `/etc/hosts`
and certificate steps, and use your domain wherever this runbook says
`relay.internal`. The daemon in Part 4 reaches the relay by this name after a
reboot, so the name and the trusted certificate must still be in place then.

## Part 2: Install the same build on both machines

On each machine, from a checkout of the same commit:

```sh
cargo install --path crates/tracker-cli --locked
tracker version            # the same commit on both
```

The Linux machine needs Rust from [rustup](https://rustup.rs); the repository's
`rust-toolchain.toml` picks the version.

## Part 3: Enable sync

### macOS, the first device, with your real store

Back up first. Nothing should go wrong, but this store holds your real tasks:

```sh
tracker export --format log > ~/tracker-before-sync.json
cp "$HOME/Library/Application Support/tracker/tracker.sqlite3" ~/tracker-before-sync.sqlite3
tracker list --all-projects | wc -l   # note the number of open tasks
```

Then:

```sh
tracker sync enable --relay https://relay.internal --invite <code from Part 1>
```

Store the printed recovery phrase in your password manager now. Then:

```sh
tracker sync status        # sync: enabled, a last success, pending: 0
tracker sync devices       # one device, marked (this device)
```

### Linux, joining with the phrase from the password manager

Use the file secret store, so the daemon can read its keys after a reboot
before anyone logs in (the Secret Service stays locked until then). Pipe the
phrase rather than typing it; for example, with the 1Password CLI:

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.internal --join --phrase-stdin --secret-store file
tracker sync devices       # two devices, this one marked
```

## Part 4: The daemon after a reboot (TRK-44)

On each machine:

```sh
tracker daemon install     # prints the command that loads it; run that command
```

On macOS that is `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.tracker.daemon.plist`;
on Linux, `systemctl --user enable --now tracker-daemon.service`. On Linux, also
run `loginctl enable-linger "$USER"` if it should run before you log in.

Reboot both machines. Then, without running any other tracker command first:

```sh
tracker daemon status      # running, on both
```

Check that it syncs on its own: add a task on the Mac, wait a few seconds, and
run `tracker list --all-projects` on Linux. If it is not there, see Troubleshooting.

## Part 5: Keep using it (TRK-56)

From now on, use Tracker on both machines as usual, including stretches with
one of them offline for a day or more. Things to watch for:

- a task, edit or completion that never shows up on the other machine;
- the two machines showing different values after both have synced;
- `warning: sync` lines that do not go away after `tracker sync now`;
- anything slow, especially a command that waits on the network.

## Part 6: Share a project between two accounts (TRK-227)

This needs a second account. Best is a second person with their own devices,
following the user guide's [sharing chapter](../USER_GUIDE.md#10-sharing-a-project)
without this runbook; note where they get stuck. Otherwise use a second store
on the Linux machine, with a second invite code from Part 1:

```sh
export TRACKER_HOME=~/tracker-second     # this shell only
tracker sync enable --relay https://relay.internal --invite <second code>
tracker config set name "Second"
tracker share id                         # copy the share code
```

On the Mac, with the first account:

```sh
tracker config set name "<your name>"
tracker share id                         # your own code, for the other side
tracker share invite tracker <second account's code>
```

With the second account:

```sh
tracker share invites
tracker share accept 1 --from <the first account's code>
tracker share members tracker            # both people, the owner marked
```

Then use it from both accounts: assign tasks to each other, edit the same task
on both sides while one is offline, and check `tracker activity` names the
right person. Watch for the same problems as in Part 5, and for any change
that one side never sees.

## Part 7: Record the results

For each problem, add a task (`--label bug`, plus `m2` or `m4` if it blocks
that milestone):

```sh
tracker add "Bug: <what happened>" --project tracker --label bug \
  --notes $'Steps to reproduce:\n1. ...\n\nExpected:\n...\n\nActual:\n...'
```

Then mark what passed:

```sh
tracker done TRK-57        # a second person got the relay running from the guide
```

Keep TRK-56 and TRK-227 open: dogfooding is ongoing, and only the owner closes
them.

## Troubleshooting

| Symptom | Look at |
| --- | --- |
| `curl` from the other machine gets `Connection reset by peer` | With Docker Desktop on a Mac as the relay host, see the Mac note in the guide's [Without a public domain](self-hosting.md#without-a-public-domain) section |
| `sync enable` fails | Its message; `curl https://relay.internal/v1/info`; `docker compose logs relay`; the `/etc/hosts` entry and the trusted certificate |
| `sync enable` failed after showing the phrase | Run it again with `--resume` and the phrase it showed |
| A change does not arrive | `tracker sync status` on both; `tracker sync now` on both |
| The daemon is not running | `daemon.log` in the Tracker home (`tracker config path` shows the directory); `launchctl print gui/$(id -u)/dev.tracker.daemon` or `systemctl --user status tracker-daemon` |
| A `warning: sync` line names a lost relay | `tracker sync repair` on each machine |
| You want to undo everything on the Mac | `tracker sync disable`; your tasks stay. The backups from Part 3 are there too. |

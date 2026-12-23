# Runbook

Steps for the owner's own machines: installing Tracker, syncing a second
device, and sharing a project with a second person. It is a working paper for
this setup, with its real names and paths. Other people have only the
[user guide](../USER_GUIDE.md) and the [self-hosting guide](self-hosting.md);
following those alone, without this file, is a separate check to do later.

Everything a machine can check is automated; see
[What the tests cover](#what-the-tests-cover) at the end. What is left here
needs real machines, a reboot, or a person's judgement.

## The setup

| What | Where |
| --- | --- |
| Mac | `raysuliteanu@rays-mac-mini`, macOS. The real store. This checkout: `~/src/tracker` |
| Linux laptop | `ray@kidoni`, Arch Linux (Omarchy) |
| Relay | On the Mac, in Docker Compose, started from this checkout (Compose project `tracker-relay`), with Caddy's own certificate authority |
| Relay name | `relay.internal`, set in `/etc/hosts` on both machines to the Mac's network address |
| Account 1 | The Mac's store and `ray@kidoni`'s store: one person, two devices |
| Account 2 | A second login on kidoni, for sharing (Part 3) |

| Part | Status |
| --- | --- |
| [1. One person, one device](#part-1-one-person-one-device) | Done. Repeat the upgrade steps for each new build |
| [2. One person, a second device](#part-2-one-person-a-second-device) | Done in M2: both devices sync, and `just sync-compare kidoni` passes. Dogfooding continues (TRK-56) |
| [3. Two people sharing a project](#part-3-two-people-sharing-a-project) | To do (TRK-227) |

Write down anything confusing, slow or wrong as you go.
[Recording results](#recording-results) turns it into tasks.

## Part 1: One person, one device

### Install or upgrade on the Mac

A new build can change the store's format, and an older build cannot open it
afterwards. Back up first:

```sh
tracker export --format log > ~/tracker-backup-$(date +%F).json
cp "$HOME/Library/Application Support/tracker/tracker.sqlite3" ~/tracker-backup-$(date +%F).sqlite3
tracker list --all-projects | wc -l    # note the number of open tasks
```

Then, in `~/src/tracker`:

```sh
just install               # cargo install --path crates/tracker-cli
tracker version            # the commit you expect
tracker daemon restart     # only if the daemon is installed (Part 2)
tracker list --all-projects | wc -l    # the same number
```

With no sync, that is all: nothing leaves the machine.

## Part 2: One person, a second device

### 2.1 The relay, on the Mac

First time: follow the self-hosting guide's
[Without a public domain](self-hosting.md#without-a-public-domain) section with
the name `relay.internal`, and require invites. Put these three lines in
`~/src/tracker/.env`:

```text
TRACKER_DOMAIN=relay.internal
TRACKER_CADDY_ARGS=--internal-certs
TRACKER_SERVER_INVITE_REQUIRED=1
```

Then, in `~/src/tracker`:

```sh
docker compose up -d
docker compose cp caddy:/data/caddy/pki/authorities/local/root.crt ~/relay-root.crt
docker compose exec relay tracker-server add-invite   # prints a code once; keep it
```

On the Mac, add `<the Mac's address> relay.internal` to `/etc/hosts`
(`ipconfig getifaddr en0` gives the address) and trust the certificate:

```sh
sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain ~/relay-root.crt
```

On kidoni, copy `relay-root.crt` over, add the same line to `/etc/hosts`, and:

```sh
sudo trust anchor --store relay-root.crt
```

Check from both: `curl https://relay.internal/v1/info` prints JSON. Docker
Desktop on a Mac needs two settings before kidoni can reach it; see the
[Troubleshooting](#troubleshooting) table. If the Mac's address changes, fix
the `/etc/hosts` line on both machines.

**Upgrading the relay.** The relay upgrades its database when it starts, and an
older relay cannot open it afterwards. Back up the volume, then rebuild from
this checkout:

```sh
docker run --rm -v tracker-relay_relay-data:/data -v "$HOME":/backup alpine \
  tar czf /backup/tracker-relay-backup-$(date +%F).tgz -C /data .
docker compose up -d --build
curl https://relay.internal/v1/info
```

`docker compose up -d` without `--build` starts whatever image was built last,
which may be older or newer than the one that was running.

### 2.2 Install or upgrade on kidoni

```sh
sudo pacman -S --needed rustup base-devel git    # first time only
cd ~/src/tracker && git pull                     # or wherever the checkout is
tracker export --format log > ~/tracker-backup-$(date +%F).json   # if a store exists
cargo install --path crates/tracker-cli --locked
tracker version            # the same commit as the Mac
tracker daemon restart     # if the daemon is installed
```

The repository's `rust-toolchain.toml` picks the Rust version.

### 2.3 Enable sync

Done in M2 for both machines. For the record, and for a new device.

On the Mac, the first device, after the backup in Part 1:

```sh
tracker sync enable --relay https://relay.internal --invite <code from 2.1>
```

Store the printed recovery phrase in the password manager. Then:

```sh
tracker sync status        # sync: enabled, a last success, pending: 0
tracker sync devices       # one device, marked (this device)
```

On kidoni, joining with the phrase. Use the file secret store, so the daemon
can read its keys after a reboot before anyone logs in:

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.internal --join --phrase-stdin --secret-store file
tracker sync devices       # two devices, this one marked
```

### 2.4 The daemon, and a reboot

On each machine:

```sh
tracker daemon install     # prints the command that loads it; run that command
```

On the Mac that is `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.tracker.daemon.plist`;
on kidoni, `systemctl --user enable --now tracker-daemon.service`, and
`loginctl enable-linger "$USER"` so that it runs before you log in.

Reboot both. Then, without running any other tracker command first,
`tracker daemon status` says running on both. Add a task on the Mac, wait a few
seconds, and look for it on kidoni. This passed in M2 (TRK-44); repeat it when
the daemon or its install changes. The relay runs on the Mac, so after the Mac
reboots Docker must be running before either daemon can sync.

### 2.5 Check, and keep using it

From the Mac, after `tracker sync now` on both:

```sh
just sync-compare kidoni   # compares the two stores over ssh
```

Then use Tracker on both as usual, including stretches with one offline for a
day or more (TRK-56).

"Offline" means off the network: turn Wi-Fi off, or unplug. `tracker daemon
stop` does not do it, because the next command that changes something starts
the daemon again and it syncs at once. To take one device offline without
touching the network, run `tracker daemon stop` and then work in a shell with
`export TRACKER_DAEMON=off`; `tracker daemon start` ends it. `tracker sync
disable` also stops syncing, but it is not what a person does when a laptop
leaves the network, so it tests less.

Watch for:

- a task, edit or completion that never shows up on the other machine;
- the two machines showing different values after both have synced;
- `warning: sync` lines that do not go away after `tracker sync now`;
- anything slow, especially a command that waits on the network.

## Part 3: Two people sharing a project

The second person is a second login on kidoni. It has its own home directory,
so its own store, keys and daemon, with no `TRACKER_HOME` to remember. Account 1
keeps its two devices, so the owner's side is tested on two devices and the
member's on one.

Two things to know first. A member cannot be removed in this version: the
second account stays on the project's roster. And the order matters: the relay
first, then every device, then share.

### 3.1 Upgrade everything

1. The relay: "Upgrading the relay" in [2.1](#21-the-relay-on-the-mac). Then
   `curl https://relay.internal/v1/info` must show `"sharing":true`.
2. The Mac: [Part 1](#part-1-one-person-one-device), backup included.
3. `ray@kidoni`: [2.2](#22-install-or-upgrade-on-kidoni).
4. From the Mac: `tracker sync now` on both, then `just sync-compare kidoni`.
   Both stores must agree before anything is shared.

### 3.2 The second login on kidoni

As `ray@kidoni`:

```sh
sudo useradd -m -s /bin/bash dana          # any name; "dana" below
sudo passwd dana
sudo install -m 755 ~/.cargo/bin/tracker /usr/local/bin/tracker
```

The `/etc/hosts` line and the trusted certificate are system-wide, so the new
login already has them. Repeat the `install` line after each upgrade.

Log in as `dana` with a real login, so that it gets its own user services: a
text console (Ctrl+Alt+F3, and Ctrl+Alt+F1 or F2 to come back), or
`ssh dana@localhost` if sshd runs. `su - dana` is enough for everything except
the daemon.

### 3.3 Create account 2

On the Mac, make an invite code for the relay:

```sh
cd ~/src/tracker && docker compose exec relay tracker-server add-invite
```

As `dana@kidoni`:

```sh
tracker version                             # the same commit as the others
curl https://relay.internal/v1/info
tracker sync enable --relay https://relay.internal --invite <the new code> --secret-store file
tracker config set name "Dana"
tracker share id                            # copy the share code
tracker daemon install                      # optional; run the command it prints
```

Keep the recovery phrase it prints. It is a different account from account 1,
with a different phrase.

### 3.4 Invite, from the Mac

```sh
tracker config set name "Ray"
tracker share id                            # your code, for 3.5
tracker share invite tracker <dana's share code>
```

### 3.5 Accept, as dana@kidoni

```sh
tracker share invites
tracker share accept 1 --from <the Mac account's share code>
tracker share members tracker               # both people, the owner marked
tracker list --project tracker | head
```

Then on the Mac, and as `ray@kidoni`: `tracker sync now` and
`tracker share members tracker`. Both show Dana as accepted. From the Mac,
`just sync-compare kidoni` still passes: it compares account 1's two stores and
does not see account 2.

### 3.6 What to try

- **Assign both ways:** `tracker assign <task> Dana` on the Mac, and back to
  Ray as dana. `tracker next` on each side shows that person's and unassigned
  tasks; `--everyone` and `--for` show the rest.
- **Edit one task on both sides** with one side offline, then sync both.
  Different fields merge on all three stores.
- **History:** `tracker activity <task>` names the right person everywhere.
- **What a member cannot do:** as dana, `tracker project rename tracker X` is
  refused and names the owner.
- **The owner's second device:** `ray@kidoni` shows everything the Mac shows.
- **The TUI and Neovim:** the Mine view, the `[shared]` marker, assigning.
- **Leaving:** as dana, `tracker share leave tracker`, then
  `tracker share rejoin tracker`.
- **A project of dana's own:** create one as dana and check that neither of
  account 1's stores ever sees it.

Watch for the same problems as in 2.5, and for any change one side never sees.

## Recording results

For each problem, on the Mac (add `m4` if it blocks sharing):

```sh
tracker add "Bug: <what happened>" --project tracker --label bug \
  --notes $'Steps to reproduce:\n1. ...\n\nExpected:\n...\n\nActual:\n...'
```

TRK-56 (sync dogfooding) and TRK-227 (sharing dogfooding) stay open until the
owner closes them. Still to do, and not in this runbook: a second person
following the self-hosting guide alone (TRK-57), the owner following only the
user guide, and an independent security review (TRK-113).

## Troubleshooting

| Symptom | Look at |
| --- | --- |
| `curl` from the other machine gets `Connection reset by peer` | With Docker Desktop on a Mac as the relay host, see the Mac note in the guide's [Without a public domain](self-hosting.md#without-a-public-domain) section |
| `sync enable` fails | Its message; `curl https://relay.internal/v1/info`; `docker compose logs relay`; the `/etc/hosts` entry and the trusted certificate |
| `sync enable` failed after showing the phrase | Run it again with `--resume` and the phrase it showed |
| A change does not arrive | `tracker sync status` on both; `tracker sync now` on both |
| The daemon is not running | `daemon.log` in the Tracker home (`tracker config path` shows the directory); `launchctl print gui/$(id -u)/dev.tracker.daemon` or `systemctl --user status tracker-daemon` |
| A `warning: sync` line names a lost relay | `tracker sync repair` on each machine |
| You want to undo everything on the Mac | `tracker sync disable`; your tasks stay. The backups from Part 1 are there too. |

## What the tests cover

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

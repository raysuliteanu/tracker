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
| [2. One person, a second device](#part-2-one-person-a-second-device) | Done in M2: both devices sync, and `just sync-compare kidoni` passes. Dogfooding continues (TRK-56). A lost device, [2.6](#26-a-lost-device), to do |
| [3. Two people sharing a project](#part-3-two-people-sharing-a-project) | To do (TRK-227); removal, [3.7](#37-removing-by-hand), to do too |

[Part 4](#part-4-starting-the-data-again), starting the data again with a new
account (TRK-349), is written and not run.
[Part 5](#part-5-the-relay-without-docker), running the relay on the Mac
without Docker (a first trial for TRK-358), is written and not run either.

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

### 2.6 A lost device

Removing a device is built (Stage 1 of device removal: TRK-306 to TRK-312,
TRK-314, TRK-318 to TRK-320 and TRK-322); it does not change keys. The commands are in the user guide's
[Removing or retiring a device](../USER_GUIDE.md#removing-or-retiring-a-device).
Try it first with a throwaway third device, so that neither real store is
removed.

**Before anything:** upgrade the relay, the Mac and `ray@kidoni`
([3.1](#31-upgrade-everything), steps 1 to 4).
`curl https://relay.internal/v1/info` must show `"device_list":true`. Every
device of the account must run a build with device removal: an older one
keeps accepting a removed device's changes.

**A throwaway device**, on kidoni as `ray`, in a store of its own. The daemon
stays off, so its changes wait for `tracker sync now`:

```sh
export TRACKER_HOME="$(mktemp -d)" TRACKER_DAEMON=off
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.internal --join --phrase-stdin --secret-store file
tracker add "Sent from the throwaway device"
tracker sync now
tracker add "Never sent from the throwaway device"
tracker sync devices       # three devices, this one marked; note the start of its ID
```

It has the host name `kidoni`, as the real store there does, so name it by the
start of its ID below, not by its name. If the account had no device list
yet, this join created it: `sync devices` on the Mac now shows states.

**Remove it**, on the Mac, as for a lost device:

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync devices remove <the start of its ID> --phrase-stdin
tracker sync devices       # the throwaway device: removed
```

Check:

- On the Mac and on `ray@kidoni` (the real store, without `TRACKER_HOME`):
  `tracker sync now`, then `tracker sync devices` shows it removed on both,
  and `tracker doctor` reports no problem. "Sent from the throwaway device"
  is there; "Never sent from the throwaway device" is not. From the Mac,
  `just sync-compare kidoni` passes.
- On the throwaway device, `tracker sync now`: it stops with `this device was
  removed from your account on <date>; its tasks stay here and no longer
  sync`. `tracker list` still shows both tasks.
- Join it again, still with the throwaway `TRACKER_HOME`, using the same
  `op read ... | tracker sync enable ... --join --phrase-stdin` line as above.
  `tracker sync devices` then shows it as a new device, with a new ID, and the
  old ID still removed. "Never sent from the throwaway device" stays on it and
  is never sent.
- Then retire it there: `tracker sync devices retire --yes`. On the Mac,
  `tracker sync devices` shows it retired after a `tracker sync now`.

When done, on kidoni: `unset TRACKER_HOME TRACKER_DAEMON`, and delete the
temporary directory that `mktemp` made. On the Mac, cancel "Sent from the
throwaway device" with `tracker cancel <task>`.

**A real lost device.** If another device of the account still works, run
`tracker sync devices remove <device>` there; it asks for the phrase with a
hidden prompt. If no device is left, first join a new one with the phrase, as
in [2.3](#23-enable-sync), then remove the lost one from it. Afterwards, on
each remaining device: `tracker sync now`, `tracker sync devices` (the lost
one removed) and `tracker doctor`. The lost device keeps the keys it had:
whoever holds it can still read what is synced later if they obtain it from
the relay. To protect what you write from now on, start over with a new
account ([user guide](../USER_GUIDE.md#starting-over)).

**After a relay restore**, run `tracker sync repair` on an existing device
before joining a new one. A device that joins a restored relay first can take
the place of a device list entry the relay lost, and the existing devices then
stop at the entry that differs
([wire protocol](sync-wire-protocol.md#repair-with-device-lists)).

## Part 3: Two people sharing a project

The second person is a second login on kidoni. It has its own home directory,
so its own store, keys and daemon, with no `TRACKER_HOME` to remember. Account 1
keeps its two devices, so the owner's side is tested on two devices and the
member's on one.

Two things to know first. Removing a member is built (TRK-276 to TRK-284), and
[3.7](#37-removing-by-hand) tries it on a scratch project, so that the second
account can stay on the `tracker` project. And the order matters: the relay
first, then every device, then share.

### 3.1 Upgrade everything

1. The relay: "Upgrading the relay" in [2.1](#21-the-relay-on-the-mac). Then
   `curl https://relay.internal/v1/info` must show `"sharing":true`, and for
   [3.7](#37-removing-by-hand) `"removal":true`.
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

### 3.7 Removing, by hand

On a scratch project, so that dana stays on `tracker`. All three stores must
run a build with removal; an older one stops syncing the project after the
first removal. Below, "Dana" is the name dana set, and `<dana's code>` and
`<the Mac's code>` are the share codes from 3.3 and 3.4.

**Set up**, on the Mac:

```sh
tracker project add Scratch --key SCR
tracker share invite scratch <dana's code>
```

As dana: `tracker share accept <n> --from <the Mac's code>`. Then on the Mac,
after `tracker sync now`, give dana work:

```sh
tracker add "Open task for Dana" --project scratch --for Dana
tracker add "Done task for Dana" --project scratch --for Dana
tracker done <the second task>
tracker sync now
```

As dana, `tracker sync now` and `tracker list --project scratch` shows both.
Make one change as dana and sync it, so the closed epoch holds a member's
change.

**Remove a member**, on the Mac:

```sh
tracker share remove scratch Dana
#   Removed Dana from Scratch (SCR).
#   Dana keeps what they already received, and can read nothing written from now on.
#   1 open task that was assigned to Dana is now unassigned.
#   Sent the project's new key to 0 people.
#   Everyone in the project must upgrade Tracker on all of their devices: ...
tracker share members scratch      # Dana: removed
tracker activity <the open task>   # the unassigning, by Ray
```

Check:

- On `ray@kidoni`, after `tracker sync now`: `share members scratch` shows
  Dana removed, and the open task is unassigned; the done task still names
  Dana.
- As dana, `tracker sync now`, then any command: one warning,
  `you were removed from Scratch by Ray; its tasks stay on this device and no
  longer sync`. The next command does not repeat it. `tracker project list`
  marks Scratch `[removed]`; `tracker list --project scratch` still shows its
  tasks; `tracker next` leaves them out.
- As dana, change a Scratch task and `tracker sync now`: the change stays on
  dana's device, and nothing of it reaches the Mac.
- On the Mac, add a Scratch task and sync: dana never sees it.
- `tracker assign <a Scratch task> Dana` on the Mac is refused.

**Invite again**, on the Mac: `tracker share invite scratch <dana's code>`. As
dana: `tracker share invites`, then `tracker share accept <n> --from <the Mac's
code>`. Scratch syncs again on dana's device, with the task added while dana
was removed; `share members scratch` shows Dana accepted on all three stores,
and the activity log shows both the removal and the new invitation. Note what
happens to the change dana made while removed.

**Withdraw an invitation.** Remove Dana again, then invite again and, before
dana accepts, on the Mac: `tracker share remove scratch Dana`. As dana,
`tracker sync now`, then `tracker share invites` no longer lists it, and
Scratch stays `[removed]`.

**An interrupted removal, finished by sync.** Invite dana again and let dana
accept. On `ray@kidoni`, run `tracker share remove scratch Dana` and turn the
network off while it runs; it makes several requests, so try again if it
finishes first. When it says the removal is not finished, `tracker doctor` on
`ray@kidoni` names it, and every command's warning line says so. Turn the
network back on and run `tracker sync now` on the Mac: if the removal got as
far as the keyring record that names Dana, the Mac finishes it; otherwise
only `ray@kidoni` can, with its own `tracker sync now`. Either way
`share members scratch` then shows Dana removed on all three stores, and
`share remove scratch Dana` says Dana was already removed.

**Repair after a restore with a removal.** Invite dana again, and let dana
accept. Back up the relay with it stopped:

```sh
cd ~/src/tracker && docker compose stop relay
docker run --rm -v tracker-relay_relay-data:/data -v "$HOME":/backup alpine \
  tar czf /backup/relay-before-removal.tgz -C /data .
docker compose start relay
```

Remove Dana from Scratch on the Mac, add a Scratch task, sync all three. Then
restore the backup, losing the removal on the relay:

```sh
docker compose stop relay
docker run --rm -v tracker-relay_relay-data:/data -v "$HOME":/backup alpine \
  sh -c 'find /data -mindepth 1 -delete && tar xzf /backup/relay-before-removal.tgz -C /data'
docker compose start relay
```

`tracker sync now` on each store names `tracker sync repair`. Run it as dana
first: it prints `you were removed from it; nothing to restore` for Scratch,
and exits 0. Then on `ray@kidoni`, then on the Mac. Each prints what it
restored for Scratch: roster entries, the cut manifest put back before its
cut, and the changes. Afterwards `tracker sync now` is clean on all three,
and `just sync-compare kidoni` passes. Dana's repair restores nothing of
Scratch in any order; a member who stays would need a third account, which
the in-process tests cover (`removal_repair.rs`).

When done, archive Scratch on the Mac: `tracker project archive scratch`.

## Part 4: Starting the data again

A reset of the owner's data (TRK-349): export the current state, put the old
stores and the relay's data aside, create a new account, and import. Every
change is then newly made under the current rules, by one person, on an
account that has a device list from its first device. Tracker has no other
user yet, so nothing is migrated.

**What is kept:** every project and task as it is now, with its name
(`TRK-347` stays `TRK-347`), notes, labels, status, dates, order,
dependencies and recurrence.

**What is lost:** the history of changes, and with it the activity log; the
old account, its recovery phrase and its devices.

**Every step that deletes or moves something is the owner's to run.** An
agent may prepare and check, and runs none of 4.4 to 4.7 unless the owner
asks for that step by name.

### 4.1 Before

1. Both machines and the relay run a build that has the state import that
   keeps task names and the restamping of a joining store's changes (TRK-348,
   TRK-347): [3.1](#31-upgrade-everything), steps 1 to 4.
2. Nothing waits anywhere:

   ```sh
   tracker sync now && tracker sync status    # on both: a last success, pending: 0
   just sync-compare kidoni                   # on the Mac: the two stores match
   ```

   If kidoni holds changes it cannot send, sort that out first. Only the Mac's
   state is exported.
3. No shared project is in use. If Part 3 was tried, its people and rosters do
   not come back: a shared project is imported as the owner's own, and is
   shared again afterwards.

### 4.2 Back up

On the Mac. Keep all of this until [4.9](#49-afterwards).

```sh
keep=~/tracker-reset-$(date +%F) && mkdir -p "$keep"
tracker export > "$keep/state.json"                  # what will be imported
tracker export --format log > "$keep/log.json"       # the full history, to go back
cp -R "$HOME/Library/Application Support/tracker" "$keep/mac-data"
docker run --rm -v tracker-relay_relay-data:/data -v "$keep":/backup alpine \
  tar czf /backup/relay-data.tgz -C /data .
```

On kidoni:

```sh
cp -R ~/.local/share/tracker ~/tracker-reset-$(date +%F)-kidoni-data
```

The copies of the data directories hold the old account's device keys. They
are worth as much as the recovery phrase was.

### 4.3 A dry run

On the Mac, into a temporary store. It touches nothing real.

```sh
dry="$(mktemp -d)"
TRACKER_HOME="$dry" tracker import "$keep/state.json"
just compare-stores "$HOME/Library/Application Support/tracker" "$dry"   # "... match: N projects, M tasks, K dependencies"
TRACKER_HOME="$dry" tracker view TRK-1         # and a few more, old and new, open and done
TRACKER_HOME="$dry" tracker add "Probe" --project tracker   # gets the next free number
```

Stop here if the comparison shows a difference, a task has another name, or
the probe gets a number that a task already had. Nothing has changed yet.

### 4.4 Stop both machines

On each:

```sh
tracker daemon stop
tracker sync disable
```

### 4.5 Put the old stores and the relay's data aside

On the Mac, then on kidoni with its own path (`~/.local/share/tracker`):

```sh
mv "$HOME/Library/Application Support/tracker" "$HOME/Library/Application Support/tracker.before-reset"
```

This moves the database, the configuration and the device's keys together.
If `tracker doctor` named the system's credential store for the keys, and not
a `secrets` directory, the old keys stay there; `sync enable` in 4.6 must then
be given `--secret-store file`, as on kidoni.

The relay, on the Mac, in `~/src/tracker`. The backup of 4.2 is the only copy
after this:

```sh
docker compose down
docker volume rm tracker-relay_relay-data      # not caddy-data: it holds the certificate
docker compose up -d --build
curl https://relay.internal/v1/info            # "device_list":true
docker compose exec relay tracker-server add-invite   # a new code; keep it
```

### 4.6 The Mac: import, then a new account

Import first, so that the import's changes are the first device's own and
carry the account's person from the start. A store with no person yet takes
the person ID that the export names, so the new account's person has the same
ID as the old one; only the account, its keys and its phrase are new.
`import` prints a warning for an owner or assignee it does not know, and for
an Inbox it would not find: there should be none.

```sh
tracker import "$keep/state.json"
just compare-stores "$HOME/Library/Application Support/tracker.before-reset" "$HOME/Library/Application Support/tracker"
tracker sync enable --relay https://relay.internal --invite <code from 4.5>
```

Store the new recovery phrase in the password manager as a new entry, and
keep the old entry, renamed, until 4.9. Then:

```sh
tracker sync status        # sync: enabled, a last success, pending: 0
tracker sync devices       # one device, live, marked (this device)
```

### 4.7 kidoni: join with nothing of its own

Do not import on kidoni. It starts empty and gets everything from the relay.

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.internal --join --phrase-stdin --secret-store file
tracker sync devices       # two devices, both live, this one marked
```

Use the new entry's name in `op read`.

### 4.8 Check

```sh
tracker daemon start                      # on both
just sync-compare kidoni                  # on the Mac: the two stores match
just compare-stores "$HOME/Library/Application Support/tracker.before-reset" "$HOME/Library/Application Support/tracker"
tracker view TRK-347                      # and a few more, on both machines
tracker doctor                            # on both
```

Add a task on kidoni and see it on the Mac, with the next free number.

### 4.9 Afterwards

Use it for some days. Then the owner decides when to delete the old phrase's
entry, `tracker.before-reset` on both machines, the copies of 4.2 and
`relay-data.tgz`. `state.json` and `log.json` are worth keeping longer.

**Going back**, at any point before those are deleted: stop the daemons; move
the new data directory away and `tracker.before-reset` back on both machines;
`docker compose down`, remove the `tracker-relay_relay-data` volume, and
restore it:

```sh
docker volume create tracker-relay_relay-data
docker run --rm -v tracker-relay_relay-data:/data -v "$keep":/backup alpine \
  tar xzf /backup/relay-data.tgz -C /data
docker compose up -d
```

Then, on both machines, `tracker sync enable --relay https://relay.internal`,
which turns sync back on without the phrase after the `disable` of 4.4, and
`tracker daemon start`. The old recovery phrase is the account's again.

## Part 5: The relay without Docker

Written and not run. It moves the relay on the Mac from Docker Compose to two
plain programs that launchd keeps running: `tracker-server`, and Caddy from
Homebrew for HTTPS. The relay keeps its name, its certificate authority and
its data, so neither device has to change anything. It is a first trial of the
"no Docker" setup that the self-hosting guide should describe (TRK-358);
write down what was unclear or wrong, for that guide.

Do Part 4 first if both are planned, each on its own day: two changes at once
make a fault hard to place.

Everything lives in one directory, `~/tracker-relay`:

| Path | Holds |
| --- | --- |
| `relay` | A script with the relay's settings; it starts `tracker-server` |
| `data/relay.sqlite3` | The relay's data |
| `Caddyfile` | Caddy's configuration |
| `caddy-data/` | Caddy's certificate authority, the one both machines already trust |
| `relay.log`, `caddy.log` | What the two programs print |

Steps marked **check** rest on something not yet tried on this Mac.

### 5.1 Before

- Both devices are in sync: `tracker sync now` on each, then
  `just sync-compare kidoni`.
- `caddy version` prints a version (`/opt/homebrew/bin/caddy`; if not,
  `brew install caddy`).
- Nothing else listens on port 8080: `lsof -nP -iTCP:8080 -sTCP:LISTEN`
  prints nothing.

### 5.2 Install the relay's program

`just install` installs only `tracker`. In `~/src/tracker`:

```sh
cargo install --path crates/tracker-server --locked
~/.cargo/bin/tracker-server help      # the settings and the commands
```

Build it from the same commit as the relay that is running, or a newer one:
an older relay cannot open the database.

### 5.3 Stop the Compose relay and take its data

Back up the volume, as for an upgrade in [2.1](#21-the-relay-on-the-mac), then
stop the stack. `stop`, not `down`: the containers and both volumes stay, for
[going back](#57-going-back).

```sh
cd ~/src/tracker
docker run --rm -v tracker-relay_relay-data:/data -v "$HOME":/backup alpine \
  tar czf /backup/tracker-relay-backup-$(date +%F).tgz -C /data .
docker compose stop
mkdir -p ~/tracker-relay/data ~/tracker-relay/caddy-data/caddy
chmod 700 ~/tracker-relay
docker compose cp relay:/data/. ~/tracker-relay/data/
docker compose cp caddy:/data/caddy/pki ~/tracker-relay/caddy-data/caddy/pki
ls -l ~/tracker-relay/data            # relay.sqlite3; perhaps -wal and -shm beside it
```

From here until 5.5 passes, the devices cannot sync. They carry on working
and catch up afterwards.

The `pki` directory holds the private key of the certificate authority. Keep
it inside `~/tracker-relay` and out of any backup that leaves the machine
unencrypted.

**Check** that the authority came across: these two print the same
fingerprint.

```sh
openssl x509 -in ~/relay-root.crt -noout -fingerprint -sha256
openssl x509 -in ~/tracker-relay/caddy-data/caddy/pki/authorities/local/root.crt -noout -fingerprint -sha256
```

### 5.4 The relay

Create `~/tracker-relay/relay` in an editor, with this content, then
`chmod 700 ~/tracker-relay/relay`:

```sh
#!/usr/bin/env bash
set -euo pipefail
export TRACKER_SERVER_ORIGIN=https://relay.internal
export TRACKER_SERVER_ADDRESS=127.0.0.1:8080
export TRACKER_SERVER_DATABASE="$HOME/tracker-relay/data/relay.sqlite3"
export TRACKER_SERVER_INVITE_REQUIRED=1
export TRACKER_SERVER_TRUSTED_PROXIES=127.0.0.1
exec "$HOME/.cargo/bin/tracker-server" "$@"
```

The origin must stay `https://relay.internal`: the devices' proofs are bound
to it. If `~/src/tracker/.env` sets any other `TRACKER_SERVER_` variable, add
it here with the same value; never a lower `TRACKER_SERVER_MAX_OP_BYTES` or
`TRACKER_SERVER_MAX_CUT_DIGESTS` than the relay had.

Try it in the foreground. In one terminal:

```sh
~/tracker-relay/relay
```

In another:

```sh
curl http://127.0.0.1:8080/v1/info    # JSON, with "device_list":true
```

Stop it with Ctrl-C.

### 5.5 Caddy

Create `~/tracker-relay/Caddyfile`:

```text
{
	skip_install_trust
}

relay.internal {
	tls internal
	reverse_proxy 127.0.0.1:8080
}
```

`tls internal` is what `--internal-certs` was in Compose.
`skip_install_trust` stops Caddy asking for a password to trust its
authority: both machines trust it already.

Try both in the foreground. The relay in one terminal, as in 5.4; in another:

```sh
XDG_DATA_HOME="$HOME/tracker-relay/caddy-data" XDG_CONFIG_HOME="$HOME/tracker-relay/caddy-config" \
  caddy run --config ~/tracker-relay/Caddyfile
```

**Check:** Caddy listens on ports 80 and 443 without `sudo`. macOS allows
that for an ordinary program; if Caddy reports `permission denied`, stop here
and note it. If macOS asks whether `caddy` may accept incoming connections,
allow it, or kidoni cannot reach the relay.

Then, on the Mac and on kidoni:

```sh
curl https://relay.internal/v1/info   # JSON, and no certificate error
tracker sync now
```

A certificate error means Caddy made a new authority and did not use the
copied one: look at the fingerprints of 5.3 again, and at where
`caddy-data/caddy/pki` ended up. Do not trust a new certificate to get past
it.

Stop both with Ctrl-C.

### 5.6 Keep both running with launchd

Create two files in `~/Library/LaunchAgents`. A property list takes no `~`,
hence the whole paths.

`dev.tracker.relay.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.tracker.relay</string>
  <key>ProgramArguments</key>
  <array><string>/Users/raysuliteanu/tracker-relay/relay</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>/Users/raysuliteanu/tracker-relay/relay.log</string>
  <key>StandardErrorPath</key><string>/Users/raysuliteanu/tracker-relay/relay.log</string>
</dict>
</plist>
```

`dev.tracker.relay-caddy.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.tracker.relay-caddy</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/caddy</string>
    <string>run</string>
    <string>--config</string>
    <string>/Users/raysuliteanu/tracker-relay/Caddyfile</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>XDG_DATA_HOME</key><string>/Users/raysuliteanu/tracker-relay/caddy-data</string>
    <key>XDG_CONFIG_HOME</key><string>/Users/raysuliteanu/tracker-relay/caddy-config</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>/Users/raysuliteanu/tracker-relay/caddy.log</string>
  <key>StandardErrorPath</key><string>/Users/raysuliteanu/tracker-relay/caddy.log</string>
</dict>
</plist>
```

Start them, and look:

```sh
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.tracker.relay.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.tracker.relay-caddy.plist
launchctl print gui/$(id -u)/dev.tracker.relay | rg 'state|last exit'
launchctl print gui/$(id -u)/dev.tracker.relay-caddy | rg 'state|last exit'
curl https://relay.internal/v1/info
```

Then, to finish:

1. `tracker sync now` on both machines, a change made on each, and
   `just sync-compare kidoni`.
2. A code to create an account still comes from the relay's own program, now
   through the script: `~/tracker-relay/relay add-invite`. Try it once.
3. Restart the Mac and log in. **Check:** both programs are running again,
   without Docker Desktop open, and kidoni syncs. They run only while this
   login is active, as Docker Desktop did.
4. Change the Relay row of [The setup](#the-setup) at the top of this file.

**Backing up and upgrading**, from now on. The relay upgrades its database
when it starts, as before:

```sh
launchctl bootout gui/$(id -u)/dev.tracker.relay
cp -a ~/tracker-relay/data ~/tracker-relay-data-backup-$(date +%F)
cargo install --path ~/src/tracker/crates/tracker-server --locked
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.tracker.relay.plist
curl https://relay.internal/v1/info
```

### 5.7 Going back

The Compose stack is as it was when 5.3 stopped it.

```sh
launchctl bootout gui/$(id -u)/dev.tracker.relay
launchctl bootout gui/$(id -u)/dev.tracker.relay-caddy
cd ~/src/tracker && docker compose start
curl https://relay.internal/v1/info
```

That relay has nothing the devices synced after 5.3. If they synced in
between, each tells you on its next sync that the relay lost data; run
`tracker sync repair` on each, as after any restored relay.

When the new setup has run for a while, the Compose stack can go:
`docker compose down` removes the containers and keeps the volumes. Removing
the volumes too is for you to decide, later.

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
| The relay without Docker ([Part 5](#part-5-the-relay-without-docker)) does not answer | `~/tracker-relay/relay.log` and `caddy.log`; `launchctl print gui/$(id -u)/dev.tracker.relay`; `curl http://127.0.0.1:8080/v1/info` tells the relay from Caddy |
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

No scenario removes a member yet (TRK-285); until one does, removal is tested
in process (`crates/tracker-sync/tests/removal.rs`, `removal_repair.rs`,
`crates/tracker-server/tests/removal.rs`) and by hand in
[3.7](#37-removing-by-hand). No scenario removes or retires a device either;
that is tested in process (`crates/tracker-sync/tests/device_list.rs`,
`device_removal.rs`, `device_cuts.rs`, `crates/tracker-server/tests/device_lists.rs`,
`device_removal.rs`, `crates/tracker-cli/tests/sync_devices.rs`) and by hand
in [2.6](#26-a-lost-device).

The finer cases stay in process against the relay's own code
(`crates/tracker-sync/tests/`, `crates/tracker-server/tests/`), and the
`share` commands end to end are in `crates/tracker-cli/tests/share.rs` and
`share_remove.rs`.

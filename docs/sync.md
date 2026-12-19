# Syncing your devices

Tracker syncs your tasks between your own devices through a relay: a small
server that stores and forwards encrypted changes. Everything is encrypted on
your devices before it leaves them, with keys the relay never has. You can use
a hosted relay or [run your own](self-hosting.md).

Every command keeps working offline. Changes made on several devices merge field
by field when they meet: when two devices change the same field, the newest
change wins, and the other value stays in the task's activity log.

## Set up the first device

```sh
tracker sync enable --relay https://relay.example.org
```

This prints a **recovery phrase**: `tracker-v1` followed by 24 words. Write it
down or store it in a password manager now. It is shown only once, and it is
never stored on the device. The phrase is the only way to add another device or
to recover after losing every device. Anyone who has it can read your synced
data.

If the relay needs an invite code, add `--invite <code>`. If the command fails
after showing the phrase, for example because the relay was unreachable, run it
again with `--resume` and enter the phrase it showed.

## Add another device

```sh
tracker sync enable --relay https://relay.example.org --join
```

It asks for the phrase without echoing it. Without a terminal, pass the phrase
on standard input with `--phrase-stdin`, for example from a password manager:

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.example.org --join --phrase-stdin
pass show tracker/recovery-phrase \
  | tracker sync enable --relay https://relay.example.org --join --phrase-stdin
```

Never pass the phrase as a command-line argument or an environment variable,
where other programs and your shell history can see it.

The device then uses the account's Inbox. If it had tasks in an Inbox of its
own, that project is kept and renamed `Inbox (xxxx)`, and the command shows the
`tracker move` command that moves its open tasks into the account's Inbox. An
empty local Inbox is archived.

Each device keeps its keys in the operating system's credential store, or in an
owner-only file in the Tracker home. The default is the file on macOS and the
credential store elsewhere; `--secret-store os|file` chooses. The phrase itself
is never stored.

## Day to day

Sync runs in the background. While sync is enabled, the first command that
changes something starts the daemon, which syncs at once after every change,
every five minutes (`tracker config set sync_poll_seconds <seconds>`), and when
it starts. `tracker daemon install` makes it start at login instead.

- `tracker sync status` shows whether sync works, when it last succeeded, and how
  many changes wait to be uploaded.
- `tracker sync now` syncs immediately and fails (exit code 5) if it cannot.
- `tracker sync devices` lists the devices enrolled in the account.
- `tracker sync disable` stops all network use; local data and pending changes
  are kept. `tracker sync enable --relay <same relay>` turns it back on.

When sync needs attention, every command prints one `warning: sync ...` line on
stderr until a sync succeeds. Being offline is normal and is not reported, until
a week passes without a successful sync while changes wait.

A change larger than the relay accepts (64 KiB by default) is not sent.
Tracker limits field sizes so new changes always fit, but a task created by an
older version, with very long notes, can exceed it. `tracker sync now` names
the task, and the warning stays until it is sent; the rest of sync carries on.
Editing the task does not help, because the original change still waits. Ask
whoever runs the relay to raise `TRACKER_SERVER_MAX_OP_BYTES`
([self-hosting](self-hosting.md#settings)); the next sync sends it.

A change from a device whose clock is more than a day ahead is held rather than
applied, so one wrong clock cannot override everything else. It is applied once
your clock catches up, or at once with `tracker sync accept`.

## What the relay can and cannot see

The relay, its operator, its backups and anyone on the network cannot read
task titles, notes, labels, project names or any other content, and cannot
change, swap or replay a change without devices rejecting it.

The relay does see: that your account exists and which devices it has, how
changes are grouped (one stream per project, without names), when and how
often each device syncs, how many changes there are and how large each is, and
the network addresses it is reached from. It can refuse to serve data or delay
it. The [encryption specification](sync-encryption.md#threat-model) has the
details.

A device, and anyone holding the phrase, can read everything synced to the
account, including history.

## Recovery

| What happened | What to do |
| --- | --- |
| A device was wiped or replaced | Join again with the phrase. Everything synced before comes back. Changes that were never synced from the lost device are gone. |
| The phrase is lost, but a device still works | Synced data stays usable on that device, but no device can be added. Start over (below) to get a new phrase. |
| The phrase and every device are lost | The data cannot be recovered by anyone, including the relay operator. |
| The phrase leaked, or a device was stolen | Start over (below). Tracker cannot remove a device from an account, and whoever has the phrase or the device can still read what was already synced. |
| The relay was restored from an older backup | Commands warn that the relay lost data. Run `tracker sync repair` on each device: it uploads everything that device has. |
| You want to use another relay | Run `tracker sync repair --relay <new origin>` on each device. A device switches only after the move succeeds. |

### Starting over

1. Sync every device you still trust, then run `tracker sync disable` on each.
2. On one of them, export the log and import it into a new, empty store:

   ```sh
   tracker export --format log > tracker-log.json
   TRACKER_HOME=~/tracker-new tracker import tracker-log.json
   ```

3. Enroll the new store as a new account with a new phrase:
   `TRACKER_HOME=~/tracker-new tracker sync enable --relay <origin>`. Use the new
   store from now on, by moving it into place or setting `TRACKER_HOME`.
4. On each other device, start an empty store and join with the new phrase.
5. The relay keeps the old account's encrypted data; the relay has no command to delete an account yet.

History is kept, but whoever has the old phrase or a stolen device can still
read everything synced to the old account before the change.

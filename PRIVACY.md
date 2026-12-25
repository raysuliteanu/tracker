# Privacy

What data Tracker creates, where it is kept, and who can see it.

This page describes the software. It is not the privacy policy of any hosted
relay: whoever runs a relay for other people owes them their own policy, with
a named operator, retention periods and a contact. [SECURITY.md](SECURITY.md)
covers the related question of what an attacker can do.

## The short version

- **Without sync, nothing leaves your device.** Tracker opens no network
  connection.
- **With sync, the relay stores your tasks encrypted** and cannot read them. It
  does see that your account exists, how much you sync and when.
- **With sharing, the people you share a project with see everything in it,**
  and the relay learns which accounts share a project.
- **Tracker collects nothing about you.** No email address, no name, no
  contacts, no analytics, no telemetry.

## What is on your device

| Data | Where | Protected by |
| --- | --- | --- |
| Tasks, projects, and the full history of every change | A SQLite file in Tracker's data directory | Your disk encryption and login. The file itself is not encrypted. |
| Sync keys, if sync is on | The system credential store, or an owner-only file | The same |
| Your recovery phrase | Nowhere on the device. You keep it. | You |
| Configuration | A text file | Nothing: it holds no secret |

Exports (`tracker export`) are plain files holding everything, readable by
anyone who gets them.

History is never trimmed: a cancelled task and a changed title stay in the
history, on every device that synced them. Tracker has no command that deletes
a task.

## Who can see what

"Content" means titles, notes, labels, dates, priorities, project names and
display names.

| | Content | That your account exists | Who you share with | When and how much you sync | Your network address |
| --- | --- | --- | --- | --- | --- |
| Your own devices | Yes | Yes | Yes | Yes | — |
| People you share a project with | That project only | Yes | The members of that project | When you change that project | No |
| The relay and its operator | **No** | Yes | **Yes**, as account IDs | Yes | Yes |
| Someone watching the network | No | No | No | That you contact the relay | Yes |
| Someone you gave your share code to | No | Yes | No | No | No |

### The relay and its operator

The relay stores, for each account:

- the account's ID and public key, and the ID, public key and certificate of
  each device;
- each change as ciphertext, with its size, the time it arrived, the device
  that signed it, and which stream it belongs to. Each project is one stream,
  so the relay sees how many projects you have and how active each is, without
  their names;
- with sharing: your key bundle, which holds your public encryption key, your
  person ID and the device that published it; and for each shared project its
  roster, signed by the owner, with each member's account ID, account public
  key and person ID, the key epoch from which they are a member, and when each
  was added. Every change pushed to a shared project names the device that
  signed it, so the relay sees which member pushed what, how much and when.
  It also holds each invitation, encrypted, with the sender's and the
  recipient's account IDs and the project's stream, until the recipient
  accepts or declines it, the sender replaces it, or the recipient is
  removed;
- when a member is removed: the removal in the roster, with the removed
  account's ID and the new key epoch; each **key update**, the encrypted
  message that gives a remaining member the new key, with its sender,
  recipient, project stream, key epoch and size, until the recipient's device
  applies it; and a **cut manifest**, a list of one 32-byte digest for each
  change of the closed key epoch, which tells the relay nothing it does not
  already hold. The roster stays readable by every account it has ever
  listed, removed ones included, so a removed person's devices can confirm
  the removal and can see later additions and removals;
- once the account keeps a **device list**, the signed list of its devices:
  the ID and public key of each device, and when each was added, retired or
  removed, by the clock of the device that wrote the entry. When a device is
  removed, the relay also stores its **device manifest**, one 32-byte digest
  for each change it had signed in your account's streams, and so learns how
  many changes it made; in each shared project where its changes are cut, a
  **device cut** in the roster with a similar list for that project. None of
  these tells the relay anything about the changes it does not already hold.

The relay's database holds no network addresses. Its log has one line for each
request, with the account and device IDs shortened and the client's address cut
to its network, unless the operator turns on full detail for an investigation.
How long logs are kept is the operator's choice.

The relay never receives your recovery phrase, a key that decrypts anything, a
display name, a device's name, or an email address. Device names travel
encrypted in your keyring, which only your own devices read. An account is a key pair, and nothing ties
it to who you are except what the operator can infer from network addresses
and timing.

### People you share a project with

Every member of a shared project can read:

- everything in that project, including its whole history from before they
  joined, and values that were later changed;
- the display name each member chose;
- who made each change and when, to the millisecond, from which follow your
  working hours and time zone; and who uploaded it, when that was someone
  else, such as "Dana, uploaded by Ray";
- which of your devices made each change, as an opaque device ID, and so
  roughly how many devices you use;
- your device list, as the relay holds it: your devices' IDs and public keys,
  when each was added, retired or removed, and, for a removed device, how many
  changes it had signed. They never see your devices' names;
- who was invited, when, and by whom, who accepted, who left, and who was
  removed and when;
- each person's share code;
- anything you put in a task's notes. The Neovim plugin's capture from a
  selection writes the file's path in its repository, the lines, the commit,
  a GitHub permalink when there is one (which names the repository), and the
  selected code; it asks before adding such a task to a shared project.

A member cannot read your other projects, your Inbox, or anything about them:
they hold the keys of the shared project only.

**Leaving does not take anything back.** Members keep what they received, and
the history names each person for the life of the project. The other members
see that you left.

**Being removed does not take anything back either.** A person the owner
removes keeps everything their devices received before the removal, and sees
nothing written after it. Their name and changes stay in the project's
history, which says who removed them. On the relay, their account stays in
the roster as removed, and they can still read the roster, so they can see
which accounts are added or removed later; nothing else of the project.

A project alias, the key a shared project has on your device when its owner's
key is taken there, stays on your device and is never sent.

### Your share code

A share code is your sync account ID, written for copying. It is public, the
same for everyone you give it to, and it does not change; only starting over
with a new account gives you a new one. Two people who each have it can tell
that they know the same account.

Anyone who has it and has an account on the same relay can fetch your key
bundle, once a sharing command such as `tracker share id` has published it:
your public encryption key, your
person ID, and the ID and public key of the device that published it. They can
also invite you to a project of their own, under any name, which you can
decline. They learn nothing else: not your projects, your other devices or
your name.

## What Tracker does not collect

- **No telemetry.** Tracker sends no usage data and makes no update check.
  If opt-in telemetry is ever added, it will be off by default, asked for once
  in plain words, kept away from task content, and described here first.
- **No email address or name.** An account is created from random data on your
  device.
- **No contacts.** Tracker never reads an address book. You invite a person
  with a code they give you.

## Deleting data

| To remove | Do this | Limits |
| --- | --- | --- |
| A task or project from view | `tracker cancel`, `tracker project archive` | It stays in the history on every device and, encrypted, on the relay |
| Everything on a device | Delete Tracker's data directory | Other devices and the relay keep their copies |
| A device from your account | `tracker sync devices remove` from another device, or `tracker sync devices retire` on the device itself | The device keeps everything it had, and the keys to read it. The relay keeps its entries in the device list, and the changes it sent |
| Your account from a relay | Not possible from Tracker yet. Ask the relay's operator, or delete the relay's database if it is yours | Ciphertext that nobody holds a key for is unreadable, but its metadata remains until deleted |
| What you wrote in a shared project | Not possible | Other members hold copies |
| Yourself from a shared project | Not possible in this version. `tracker share leave` stops syncing it on your devices | You stay among its people, and they keep everything you wrote |
| Someone from a project you own | `tracker share remove` | They keep everything they received. Their account and person IDs, and the removal, stay in the roster on the relay; their name and changes stay in the history |

## Changes to this page

This page changes when the software changes what it stores or sends. The
history of the file shows each change.

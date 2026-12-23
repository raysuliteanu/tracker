# Guided setup for sync and sharing: design proposal

**Date:** 2026-12-22  
**Status:** Proposal with options, for the owner's review. Nothing here is built or decided. It extends [the simple sync proposal](simple-sync-proposal.md) (TRK-117) from one person's devices to sharing.  
**Assumes:** everything planned for sharing is complete: Phase 1 (built), [Phase 2](2026-12-21-sharing-phase-2-design.md) (removing a person, withdrawing an invitation) and [Phase 3](2026-12-21-sharing-phase-3-outline.md) (several relays, standing grants, owner transfer). `tracker setup` is built after them.  
**Inputs:** the owner's run of the [runbook](runbook.md) on 2026-12-22, the [Taskwarrior comparison](taskwarrior-sync-comparison.md), the [sharing design](2026-12-21-sharing-design.md).

## 1. Why

The owner set up sharing between two accounts by following the runbook. It
worked, and it took too many steps. The comparison with Taskwarrior reaches
the same conclusion for sync alone: Tracker is easier in daily use and harder
to get running.

The aim is to remove friction. A person says what they want ("share this
project with Dana") and the tool does whatever that needs, in order. It never
answers "first you must set up sync". If sharing needs sync, setting up sync
is a step inside setting up sharing.

This document has two parts, as the owner asked:

- **Part A:** how much easier setup can be with no redesign.
- **Part B:** what it could look like with some redesign, as a list of
  separate changes, each with what it removes and what it costs.

"No redesign" here means no change to the wire protocol, the encryption
specification, the relay or the threat model. New client commands and new
prompts are allowed.

## 2. Goals, non-goals and anti-goals

- **Goals**
  - One command, `tracker setup`, covers the ten situations in section 4.
  - It starts from what the person wants, finds out what is already set up,
    and does only the missing steps.
  - It can be stopped at any point and run again, and it continues from where
    it stopped.
  - Everything it does is also a plain command, and it shows those commands.
  - A plain `tracker doctor` checks the installation, and `tracker setup`
    runs the same checks.
  - It says plainly what it cannot do, and what the other person has to do.
- **Non-goals**
  - Designing sharing itself, or a hosted relay.
  - Setup in the TUI or the Neovim plugin. They can start `tracker setup`
    later.
  - Windows.
- **Anti-goals**
  - A prompt in any ordinary command. Agents and scripts must never be
    stopped by one (AC-22).
  - Hiding a security decision to save a step: who is being let into a
    project, and whether the recovery phrase is saved.
  - A setup that cannot be undone or repeated without the wizard.

## 3. Where the friction is today

Steps to share one project with a person who has nothing installed, on a
self-hosted relay that requires invite codes, taken from runbook Part 3:

| Who | Step |
| --- | --- |
| Relay operator | Make an invite code on the relay host (`tracker-server add-invite`) |
| Owner → person | **Message 1:** relay address and invite code |
| Person | Install; `sync enable --relay … --invite …`; save the recovery phrase |
| Person | `config set name`; `share id` |
| Person → owner | **Message 2:** their share code |
| Owner | `config set name`; `share invite <project> <code>`; `share id` |
| Owner → person | **Message 3:** the owner's share code, by a trusted channel |
| Person | `share invites`; `share accept 1 --from <owner's code>` |
| Both | Optionally `daemon install`, and the command it prints |

That is about a dozen commands, three messages, and five things to know
beforehand: the relay address, that the relay must support sharing, that every
device must be upgraded first, that names are set separately, and that codes
are exchanged both ways.

Two kinds of friction are mixed here:

1. **Commands and knowledge.** A wizard removes almost all of it (Part A).
2. **Messages between people.** A wizard cannot remove them. Each exists
   because of a design decision, so only redesign removes them (Part B).

## 4. The situations to cover

| # | Situation | Menu entry |
| --- | --- | --- |
| 1 | First install | (the first run) |
| 2 | Set up sync: first device, or another device | Sync my tasks with my other devices |
| 3 | Share a project, sync already set up | Share a project with someone |
| 4 | Share a project, sync never set up | Share a project with someone |
| 5 | Invite someone to a project | Share a project with someone |
| 6 | Accept an invitation | Join a project someone shared with me |
| 7 | Set up a relay to host it yourself | Run my own relay |
| 8 | Stop sharing, as the owner | Stop sharing a project |
| 9 | Leave, as a member | Stop sharing a project |
| 10 | Change what is set up: the relay, the display name, the daemon | Change settings |

Every situation starts with the same command, `tracker setup`.

Situations 3, 4 and 5 are one flow that starts at different points. That is
the main idea of the whole design.

## 5. The shape of the command

Three shapes were considered. The owner chose A on 2026-12-22.

**A. One command (chosen).** `tracker setup`, with no subcommands and no
arguments, opens a menu built from the current state and prompts step by
step. It is for people. Scripts and agents already have `tracker sync …`,
`tracker share …` and `tracker daemon …` for every action, so a second set
of subcommands would only add to a command list that is already long. The
one thing to remember is `tracker setup`.

The menu puts the likely next step first, so a later visit does not start
with reading a list: an unfinished flow ("Continue sharing YouTube channel:
waiting for their share code"), then an invitation that arrived, then the
rest.

**B. A menu and goals.** `tracker setup share`, `join`, `sync`, `relay` and
`unshare` would go straight to one goal. Rejected: more subcommands, for
people who do not need them.

**C. No wizard; ordinary commands chain their prerequisites.** `tracker share
invite` on a store without sync would ask to enable it. This breaks the rule
that ordinary commands never prompt, so it is rejected. One part of it is
kept: when an ordinary command fails because something is not set up, its
error points to `tracker setup`.

```text
$ tracker share invite youtube tracker-share-2-…
error: sync is not enabled on this device, and sharing needs it
  run: tracker setup
```

### How it behaves

- **It reads the state first:** whether sync is enabled and to which relay,
  whether the relay answers and supports sharing, whether the daemon is
  installed and running, whether a display name is set, which projects are
  shared and in which role, which invitations wait, and the version of this
  device.
- **It asks only what it cannot find out,** and shows each current setting as
  the default answer.
- **It shows the plan before changing anything,** as a list of steps with the
  ones already done ticked.
- **It prints each command it runs.** A person learns the commands by using
  the wizard, and can repeat any step by hand.
- **It can be left and entered again** at any point (section A.7). It picks
  up where the person stopped, and on a device that is already set up it
  shows what is configured and lets the person change it (section A.8).
- **Without a terminal it does nothing.** It says that it is interactive,
  names the plain commands (`tracker sync`, `tracker share`,
  `tracker daemon`), and exits with a usage error. It has no flags for
  answering its questions in advance.
- **It ends with a check:** a sync, then one line per thing that now works.

## Part A: without redesign

### A.1 First install (situation 1)

A single person needs no setup, as today. `tracker setup` with nothing
configured asks the questions of the simple sync proposal: default project,
date format, where configuration and data live. Then it asks what else the
person wants, and each answer is one of the flows below.

```text
$ tracker setup
Tracker works on this device with no setup. What would you like to do?
  › Nothing more, just use it here
    Sync my tasks with my other devices
    Share a project with someone
    Join a project someone shared with me
    Run my own relay
```

### A.2 Sync (situation 2)

As in the simple sync proposal, Part 1. The wizard asks whether this is the
first device or another one, finds or asks for the relay, shows the recovery
phrase or asks for it, and offers the daemon. It runs the command that
`daemon install` prints, after showing it, instead of asking the person to
copy it.

Two additions from the runbook run:

- **It checks before it starts:** the relay answers, and its address is the
  one the other devices use.
- **It says what the other device needs,** and prints that device's one
  command: `tracker setup`.

### A.3 Share a project (situations 3, 4 and 5)

One flow. The steps in brackets run only when needed.

```text
$ tracker setup
› Share a project with someone
Which project? › YouTube channel (YT)

To share it, Tracker will:
  [ ] keep an encrypted copy on a relay      (sync is not set up yet)
  [ ] set the name other people see for you
  [ ] invite the person
Continue? › Yes

Relay: › https://relay.example.org           (answers; supports sharing)
Recovery phrase, shown once:
  tracker-v1 entire mass spring ...
  It is the only way back to your tasks on the relay. Saved it? › Yes
Keep syncing in the background? › Yes
Your name, as others will see it: › Ray

Who do you want to invite?
  › I have their share code
    They do not have Tracker yet
```

When the person is not set up, the wizard writes the message to send them.
This removes most of what the owner has to know and explain:

```text
Send this to them. Nothing in it is secret except the invite code,
which works once.

  I'd like to share a Tracker project with you.
  1. Install Tracker 0.9 or later: https://…
  2. Run:  tracker setup
     Choose "Join a project someone shared with me", and paste this
     whole message when it asks.
  3. Send me the share code it shows you.

  Or, instead of step 2, run these commands:
     tracker sync enable --relay https://relay.example.org --invite 2LmeWJ…
     tracker config set name "<your name>"
     tracker share id
  and, once I have invited you:
     tracker share accept 1 --from tracker-share-2-9d0c1-…-b2f

  Relay:          https://relay.example.org
  Invite code:    2LmeWJ…
  My share code:  tracker-share-2-9d0c1-…-b2f

[c] copy to the clipboard   [Enter] continue

Their share code (paste it here, or run this command again later): ›
```

What the wizard handles here that a person does by hand today:

- **Sync as a step of sharing.** A person with one device is never told to
  set up sync. They are told that sharing keeps an encrypted copy on a relay,
  which is the truth they need.
- **The checks before sharing:** the relay supports sharing, and the display
  name is set.
- **Messages 1 and 3 become one.** The owner's share code travels with the
  relay address in the first message, so the person can verify the sender
  when the invitation arrives.
- **The invite code,** when the wizard can make one: it can if it installed
  the relay over SSH (A.5). Otherwise it prints the command for the relay's
  operator.
- **Waiting.** If the owner stops at "their share code", the next
  `tracker setup` offers to continue from there, as its first entry.
- **Standing grants** (Phase 3): the question "only this project, or every
  project I own, now and later?" belongs in this flow.

### A.4 Join a project (situation 6)

```text
$ tracker setup
› Join a project someone shared with me
Paste what they sent you, or answer the questions:
  Relay: › https://relay.example.org
  Invite code: › 2LmeWJ…
  Their share code: › tracker-share-2-9d0c1-…-b2f

To join, Tracker will:
  [ ] keep an encrypted copy of your tasks on that relay
  [ ] set the name other people see for you
  [ ] show your share code, to send back
  [ ] accept the invitation when it arrives

…recovery phrase and name, as in A.3…

Your share code. Send it to Ray:
  tracker-share-2-4k2m9-…-x7q            [c] copy

Waiting for the invitation. Press Enter to check, or q to stop;
`tracker setup` continues from here.

  YouTube channel, from Ray. The sender is the share code you gave. ✔
  Join it? › Yes
Joined YouTube channel as YT. 143 tasks.
```

- If the whole message from A.3 is pasted, the wizard reads the relay, the
  invite code and the share code from it.
- The sender check (`--from`) is done by the wizard with the code from the
  message. The person does not have to understand it, and it is not skipped.
- If the person already has sync, the first step is ticked. With Phase 3
  their account may be on another relay, and the wizard asks nothing about
  relays at all.
- If the project's key is taken on this device, the wizard explains the alias
  and offers to change it.

### A.5 Run a relay (situation 7)

The simple sync proposal, Part 5: `tracker relay install ssh://USER@HOST`
downloads the release binary, writes the service file, starts it and checks
that it answers. The "Run my own relay" entry wraps it and asks the
questions it needs:

- which machine, with this one as a choice;
- the address that devices will use, since proofs bind it;
- whether to require invite codes, with "yes" as the default for anything
  reachable from outside.

It then offers to go on to syncing with that relay. A public
HTTPS relay stays the documented Docker and Caddy path; the wizard links to
it and does not attempt it.

Because this path keeps the SSH target, later flows can use it: making an
invite code in A.3, and upgrading the relay.

### A.6 Stop sharing (situations 8 and 9)

"Stop sharing a project" lists the shared projects with the person's role
in each, then:

- **As the owner,** it lists the people. The choices are to remove one
  person, withdraw an invitation, or remove everyone. It says what removal
  does and does not do: the person keeps what they received and reads nothing
  new. It lists the tasks still assigned to them and offers to reassign them.
- **As a member,** it explains the two states. Leaving stops syncing on all
  of this person's devices and can be undone. Being off the roster needs the
  owner, so the wizard writes the message to send them.

### A.7 Leaving and coming back

Most flows cannot finish in one sitting: the owner waits for a share code,
the other person waits for an invitation. So `tracker setup` never assumes it
runs once.

- **Most of where a flow stands is read from the state,** not remembered: sync
  is enabled or not, a name is set or not, an invitation was sent and not yet
  accepted, an invitation waits to be answered. Nothing has to be saved for
  the wizard to see these.
- **What the state cannot say is the person's intent,** such as "I am about to
  invite someone to YouTube channel and wait for their share code", or "I
  expect an invitation from this share code". The wizard keeps these in a
  small file beside the configuration. It is local to the device, never
  synced, and holds nothing secret: never the recovery phrase.
- **The menu starts with what is unfinished:**

  ```text
  $ tracker setup
  Sync: on, relay https://relay.example.org, last synced 2 minutes ago
  Sharing: YouTube channel (owner, 1 person invited)

    › Continue: invite someone to YouTube channel (waiting for their share code)
      Answer an invitation: Garden plan, from Dana
      Share a project with someone
      …
  ```

- **An unfinished flow can be dropped** from the same entry, which deletes
  its note and changes nothing else.
- **Stopping in the middle of a step is safe,** because each step is an
  existing command that can be repeated. The one special case is stopping
  after the recovery phrase was shown and before the account was created:
  the wizard then asks for the phrase again, as `sync enable --resume` does
  today, and does not make a second account.

### A.8 Changing what is set up (situation 10)

On a device that is already set up, the menu opens with a summary of the
current state, as above, and has a "Change settings" entry. Each setting
shows its current value, and Enter keeps it.

| Setting | What changing it does |
| --- | --- |
| Display name | `config set name`; it changes in the shared projects too |
| Relay address | A move, not an edit: `sync repair --relay`. The wizard says that each of the person's devices must do the same, and what happens to shared projects on the old relay |
| Background sync | Installs, restarts or removes the daemon |
| Default project, date format | The same questions as the first run |
| Where configuration and data live | Moves the store, stopping and restarting the daemon |
| A shared project's alias on this device | `share alias` |
| Turn sync off on this device | `sync disable`; tasks stay. Refused, with the reason, while the device holds shared projects that would stop syncing, unless the person confirms |

The wizard separates settings that are safe to change at any time (the name,
the date format) from those with consequences for other devices or other
people (the relay, turning sync off), and says the consequence before asking
for confirmation.

It also has a "Check that everything works" entry, which runs the checks of
`tracker doctor` (section A.9) and offers to repair what they find.

### A.9 `tracker doctor`

A plain command that checks the installation and says what is wrong, like
`brew doctor`, `mise doctor` and `atuin doctor`. `tracker setup` runs the
same checks, from the same code: once before a flow starts, once when a flow
ends, and from its "Check that everything works" entry.

Unlike `tracker setup` it is an ordinary command: it never prompts, changes
nothing, and has `--json`, so agents and scripts can use it, and a person can
paste its output into a bug report.

```text
$ tracker doctor
Tracker 0.9.0 (6fa2197), macOS 15.2
ok    configuration   ~/.config/tracker/config.toml
ok    store           ~/.local/share/tracker, schema 14
ok    sync            enabled, account 9d0c1…
ok    relay           https://relay.example.org answers; supports sharing
warn  daemon          running an older version (0.8.2); restart it:
                        tracker daemon install
ok    last sync       2 minutes ago; nothing waiting to be sent
fail  shared project  YouTube channel needs an upgrade on this device
1 problem, 1 warning.
```

What it checks:

| Area | Checks |
| --- | --- |
| Configuration | The file parses. A `.tracker.toml` in this directory or above it is readable and names a project that exists |
| Store | It opens; its schema is the one this version expects; the data directory is writable |
| Secrets | The secret store can be read: the keychain is unlocked, or the secret file has the right mode |
| Sync | Whether it is enabled; an enrolment that stopped half way |
| Relay | It answers; its certificate is trusted; its protocol version; whether it supports sharing; this device's session is accepted |
| Clock | The device's clock against the relay's. A clock that is far off puts changes in quarantine |
| Daemon | Installed, running, and the same version as the CLI |
| Sync health | Time of the last successful sync; the outbox; rejected and quarantined records |
| Sharing | Display name set; projects that need attention (an upgrade, a removal, an owner's relay that does not answer); invitations waiting |
| Versions | This device's; with B.8, the person's other devices' |

Rules:

- **Each line says what to do,** as a command where there is one.
- **The exit code is 0 when nothing fails.** Warnings do not change it.
- **It reaches the relay with a short timeout,** and `--offline` skips those
  checks. Everything else reads only local state.
- **It prints nothing secret:** no phrase, key, token or invite code, and no
  task or project content beyond the names of shared projects with a problem.
  Share codes and the relay address are shown; `--redact` hides them for a
  public bug report.
- **It does not repair.** `tracker setup` offers the repair for what the
  checks find, since repairs need answers from a person.

It does not depend on sharing or on `tracker setup`, and most of its checks
exist already inside `sync status` and the warnings that commands print. It
can be built first, and would have explained the one stumble in the owner's
runbook run: a `.tracker.toml` above the current directory that the second
login could not read.

### A.10 What stays hard in Part A

- **The messages.** With an open relay there are two: the owner's message,
  and the share code coming back. With a closed relay the invite code rides
  in the first, as long as someone can make one.
- **The relay.** Someone still has to run one that both people can reach.
  With Phase 3 each person can use their own, which removes "the same relay"
  but not "a relay".
- **HTTPS at home.** The certificate work that took the evening is untouched.
- **The recovery phrase.** A person who only wanted to share is stopped in
  the middle of the flow to save 24 words.
- **Other devices' versions.** The wizard knows this device's version. It can
  only remind the person about the others.

### A.11 Counting

| | Today | Part A |
| --- | --- | --- |
| Owner: commands | 4 to 6 | 1 |
| Person: commands | 5 to 7 | 1 |
| Messages between them | 3 | 2 |
| Things to know beforehand | 5 | 0 |
| Relay operator steps | 1 per person | 0 if the wizard installed the relay, else 1 |

## Part B: with some redesign

Each change below stands alone. They are ordered by how much friction each
removes, in this author's judgement.

### B.1 An invitation link (removes a message, and the person's first questions)

Today the owner needs the person's share code before inviting, because the
project key is sealed to that person's account. So a person who has nothing
installed must set up, send a code back, and wait.

With an invitation link the owner goes first:

```text
$ tracker setup
› Share a project with someone
Which project? › YouTube channel (YT)
Who do you want to invite? › They do not have Tracker yet
Send them this. The link works once, until 2026-12-29:
  Run `tracker setup`, choose "Join a project someone shared with me",
  and paste this link. Or run:
    tracker share join tracker-invite-1-7hq2k-…-m4x
                                            [c] copy

$ tracker setup                                # the other person
› Join a project someone shared with me
Paste the link: › tracker-invite-1-7hq2k-…-m4x
…recovery phrase and name…
Asked Ray to let you in. Waiting…
Joined YouTube channel as YT. 143 tasks.
```

How it could work:

1. The link holds the relay address, the owner's share code, an expiry, a
   one-time secret, and a relay invite code if the relay needs one.
2. The owner's keyring records the pending link, so any of the owner's
   devices can complete it.
3. The person's client creates their account if needed, then leaves a **join
   request** in the owner's mailbox: its share code and key bundle,
   authenticated with the one-time secret.
4. A device of the owner verifies the request, adds the person to the roster
   and sends the ordinary invitation. The daemon does this without the owner.
5. The person's client accepts the invitation by itself, because its sender
   is the share code in the link.

The plain command for the same thing, `tracker share join <link>`, is new. It
needs sync enabled already, or `--relay` taken from the link together with
the flags of `sync enable`, so that scripts and agents keep a way that does
not prompt.

- **Removes:** one message; the question "what is your share code" on both
  sides; the sender check as a visible step. Owner: one command, one message.
  Person: one command.
- **Costs:**
  - **The link is a bearer secret.** Today the channel between the two people
    only needs to be honest, since share codes are public. A link also needs
    the channel to be private: whoever uses it first joins the project and
    reads its whole history. Removal (Phase 2) stops further reading and
    cannot take back what was read.
  - **New relay surface:** a mailbox item from a person to an owner who has
    not invited them yet, which needs limits against misuse.
  - **A device of the owner must come online** once after the person joins.
  - A new term for the glossary, a specification change and a security
    review.
- **A safer variant:** the owner confirms each join. Both screens show the
  same short code, and the owner answers yes after comparing it on a call.
  The link then needs no secrecy. It costs the owner one more action, and an
  owner who presses yes without comparing has verified nothing.
- **Recommendation:** confirmation on by default, with a flag to turn it off
  for a link sent over a channel the owner trusts.

### B.2 Invite codes that account holders can make (removes the relay operator)

Today only someone with a shell on the relay host makes invite codes. Let the
relay accept a request for one from an account it allows: the first account,
or any account, up to a limit that the operator sets.

- **Removes:** the operator step for each new person. It also makes B.1
  complete on a closed relay, since the link can carry a fresh invite code.
- **Costs:** a relay policy setting and a route. An account holder can then
  spend the relay's storage on other people, within the limit.

### B.3 Plain HTTP on private networks (removes the certificate evening)

The simple sync proposal, Part 2, unchanged. It is the largest single saving
for a self-hosted relay at home or on a tailnet, and has no effect on a
person using a public or hosted relay.

### B.4 A default relay (removes "which relay?")

With a hosted relay (TRK-174), the relay question gets a default answer and
most people never see it. The share flow for a new person is then: project,
recovery phrase, name, link.

- **Costs:** running a service; the questions of the hosted relay's own
  design. Self-hosting stays one choice in the same prompt.

### B.5 The recovery phrase without stopping the flow

A person who wanted to share is interrupted to save a phrase. Two options:

- **Hand it to a password manager.** The wizard offers to run a command that
  stores the phrase (`op`, `pass`, the macOS Keychain), and confirms by
  reading it back. No protocol change; it belongs in Part A if the owner
  agrees. The phrase passes through one more program.
- **Save later.** The wizard keeps the phrase in the device's secret store,
  finishes the flow, and reminds the person on later commands until they
  confirm it is saved, then deletes it. This changes a stated property:
  enrolled devices do not keep the account's secret. For that time, a stolen
  device gives up the whole account, not only the device. Needs an ADR.

### B.6 Adding a device by pairing (removes typing the phrase)

The simple sync proposal, Part 4. It needs devices that can certify other
devices. Device removal (Phase 2b) already calls for a new key model, so the
two should be designed together.

### B.7 A member asks to be removed (completes situation 9)

Only the owner signs the roster, so a member can leave but cannot take
themselves off it. A signed **removal request** in the owner's mailbox, which
the owner's device applies without a question, would let "leave for good" be
one step for the member.

- **Costs:** every removal changes the key epoch, so a member could make the
  owner's devices do that work. One request per membership bounds it.

### B.8 Devices record their version (removes "upgrade everything first")

If each device writes its version to the account's keyring, the wizard can
say which device must be upgraded before sharing, instead of reminding the
person to check them all.

- **Costs:** a keyring record type. It discloses nothing new to the relay,
  since the keyring is encrypted.

### B.9 Considered and not proposed

- **Finding people by email or user name on the relay.** It would remove
  share codes from view altogether, and the relay would learn who people are.
  That contradicts what the relay is allowed to know.
- **The relay inside one device's daemon** (simple sync proposal, Part 3 B).
  It helps one person's devices. It does not help sharing, where the other
  person must reach the relay when that device is asleep.
- **Sync with no relay.** A different protocol, as the Taskwarrior comparison
  says.

### B.10 What it could look like

With B.1 to B.4, sharing with a person who has nothing installed:

| | Today | Part A | Part B |
| --- | --- | --- | --- |
| Owner: commands | 4 to 6 | 1 | 1 |
| Person: commands | 5 to 7 | 1 | 1 |
| Messages between them | 3 | 2 | 1, plus a yes from the owner if confirmation is on |
| Relay operator steps | 1 per person | 0 or 1 | 0 |
| Relay setup at home | An evening | An evening | One guided command (B.3 and A.5) |
| Relay setup, hosted | Not available | Not available | None (B.4) |

## 6. Copying to the clipboard

The owner suggested offering to copy the share code. What is copied matters
more than how:

| Item | Secret? | Proposal |
| --- | --- | --- |
| Share code | No, it is public | Offer to copy |
| The message to send (A.3) | Only the invite code, which works once | Offer to copy |
| Invitation link (B.1) | Yes, until used, unless confirmation is on | Offer to copy, and say that it works once |
| Recovery phrase | Yes, for ever | Do not copy. Offer a password manager command (B.5) |

Why not the phrase: clipboard managers keep history, some sync the clipboard
to other devices (Universal Clipboard, for one), and any program running as
the user can read it. Clearing the clipboard after a minute does not undo any
of these.

Other points:

- **Copying is always a key press, never automatic.** Replacing what a person
  had on the clipboard without asking is its own annoyance.
- **Reading the clipboard is more sensitive than writing it,** since it may
  hold a password. The wizard reads it only when the person pastes into a
  prompt themselves.
- **How to copy:** the platform's tool where there is one (`pbcopy`,
  `wl-copy`, `xclip`), and the terminal's OSC 52 sequence otherwise, which
  also works over SSH in terminals that allow it. When neither works, the
  wizard says so and shows the text on a line of its own, easy to select.
- **A QR code in the terminal** is an alternative for moving a share code or
  link to a phone. It has no use until there is a client that reads one.

## 7. What `tracker setup` cannot do

- Reach the other person. It writes the message; the person sends it.
- Know that the other person is who they claim to be. It can make the check
  easy and cannot make it for them.
- Make a relay reachable from the other person's network: DNS, firewalls and
  a tailnet are outside it.
- Install or upgrade Tracker on another machine, except a relay over SSH.
- Keep the recovery phrase safe for the person.
- Take back what a removed person already received.

## 8. Building it

- One new command in `tracker-cli`, with `inquire` for the prompts as the
  simple sync proposal suggests. The flows call the same functions in
  `tracker-app` as the existing commands; no flow gets logic of its own.
- Each flow is a function from the state and a source of answers to a list of
  steps, so tests script the answers and need no terminal. One test per
  situation in section 4, from each starting state.
- A test that no command other than `tracker setup` prompts, and that
  `tracker setup` without a terminal asks nothing and changes nothing.
- The user guide gains a short "the quick way" at the top of the sync and
  sharing chapters. `skills/tracker/SKILL.md` tells agents not to run
  `tracker setup` and to use the plain commands.

## 9. Suggested order

0. `tracker doctor` (A.9), which depends on nothing here and can be built
   now. Its checks grow as sharing does.
1. The rest of Part A, after sharing Phase 3. It needs no review of the
   security design.
2. B.3 (plain HTTP) and `tracker relay install`, which are already proposed
   and independent of sharing.
3. B.2, then B.1, with one security review for both.
4. B.8 and B.7, which are small.
5. B.5 "save later" and B.6, with the device removal design.

B.4 follows the hosted relay's own schedule.

## 10. Decisions for the owner

1. Decided 2026-12-22: one command, `tracker setup`, with no subcommands
   (section 5, A).
2. Is the message to send in A.3 acceptable as the Part A answer to "too many
   things to explain"?
3. B.1: is an invitation link wanted at all, given that it turns a public
   code into a secret? If so, with confirmation by default?
4. B.2: may account holders make invite codes, and under what limit?
5. B.5: a password manager command in Part A? "Save later" at all?
6. Clipboard: the table in section 6, with the phrase never copied?
7. Phase 3, question 1 (must a member have an account on the owner's relay?)
   decides how much A.4 has to ask. This design is simplest if the answer is
   no, or if the invitation always carries what the member needs.
8. Which of B.7 and B.8 are worth their record types.

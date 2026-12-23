# Tracker — PRD (Draft v0.1)

**Status:** Draft for review. Not approved. Built from [`product-brief.md`](product-brief.md), where each decision is recorded.
**Working name:** "Tracker." The CLI binary is shown as `tracker` in examples and may be renamed.
**Scope of this document:** product requirements and acceptance criteria for the first release. Architecture, cryptographic choices, and the sync protocol belong to the technical design.

All product questions from the brief are decided. The remaining open items are non-product work and are listed in §14.

---

## 1. Summary

Tracker is a local-first task manager for one person that is easier to start with than Taskwarrior and more capable than simple terminal todo tools. It answers "what should I do next?" by default. Its first release is personal and works fully offline, with optional end-to-end encrypted sync across the user's own devices. Sharing projects with collaborators is designed in the first release so it can ship later without reworking the data model; it is the next milestone after the TUI (§10, §15).

## 2. Problem

- Simple terminal task tools (for example Taskline, todo.txt tools) are quick to start with, but they lack dependencies, recurrence, and a trustworthy "what next" view.
- Capable tools (for example Taskwarrior) reward expertise with a dense command grammar, and they make the default experience hard to discover.
- Tools that support team work (Linear, Jira) carry process overhead that a small team or solo creator doesn't need.
- A person who grows from solo work to a small team has to move their work to another tool or rebuild it.

## 3. Goals

1. A new user captures a task and acts on the "next" list in minutes, without reading documentation.
2. A solo user's active work stays organized with projects, due dates, priorities, dependencies, and recurrence, without setup.
3. The "next" list explains why each task is where it is.
4. Data stays on the user's machine unless the user turns on sync.
5. The same tasks are available on the user's other devices, with changes made offline merged safely.
6. Every user-facing action is also available from the CLI, with stable JSON output.

## 4. Non-goals (first release)

- Team sharing and collaborator management. Designed here, but not shipped in the first release (see §10).
- Comments, notifications, and assignee notifications.
- Kanban boards, configurable workflow states, WIP limits, sprints, estimates, or custom fields.
- Enterprise roles or any permission beyond owner and member.
- Taskwarrior import.
- A local HTTP API, SDK, or agent-specific integrations or MCP server.
- Hosted backup. Users export and back up locally.
- Mobile apps.
- Web UI in the first release. It follows the TUI and sharing.

## 5. Users and scenarios

**Primary: solo user.** Someone who wants to capture and follow through on work without learning a system. Illustrative persona: a YouTube creator who manages their own channel work.

**Secondary: power user and automation author.** Someone who scripts their task list, or whose agent or cron job reads and writes it. Needs JSON output, exit codes, and non-interactive operation.

**Future: owner and member.** A solo user who later invites an editor or illustrator to specific projects (§10). Not in the first release.

### Core scenarios

- S1: Capture a task from the terminal in one command, with no prompts.
- S2: Open the default view and see the next task to do, with the reason it's there.
- S3: Group tasks under "YouTube channel" and filter the next list to that project.
- S4: Mark a task as depending on another task, and see it marked as blocked.
- S5: Set a recurring task that creates its next occurrence when the current one is completed.
- S6: Work offline on a laptop, then find those changes on a desktop after sync.
- S7: Script a query for overdue high-priority tasks, and receive the results as JSON.

## 6. Concepts and data model

| Concept | Description |
| --- | --- |
| **Task** | The unit of work. Has title, notes, project, status, due date, priority, labels, optional assignee, and recurrence rule. |
| **Project** | Groups tasks. Each task belongs to exactly one project. Has an owner. |
| **Access grant** | A standing grant from an owner to a member covering all projects the owner owns, current and future. Member-level access. Sharing phase only. |
| **Dependency** | A task can depend on other tasks in the same project. |
| **Recurrence** | A rule attached to a task. On completion, the next occurrence is created. |
| **Activity** | An append-only record of changes. Stored for each project. |
| **Device** | A device enrolled to a person's account. Holds the keys for that person's data. |

### 6.1 Task fields

| Field | Required | Rules |
| --- | --- | --- |
| Title | Yes | Single line, 1–200 characters, any script, without invisible or control characters (ADR 0018). |
| Notes | No | Free text, multi-line, at most 32 KiB. Edited in `$EDITOR` when requested. |
| Project | Yes | Defaults to the user's inbox project if none is given. |
| Status | Yes | One of the statuses in §6.2. Defaults to pending. |
| Due date | No | Date only in v1. No time-of-day. Entered as a date in the user's date format, ISO, or relative to today (today, tomorrow, 3d, 2w, 1m, a weekday). |
| Priority | No | low, medium, or high. Defaults to none. Fixed scale; not customizable. |
| Labels | No | Free text on one line, 1–50 characters, as a title and without commas; whitespace at the ends is removed. At most 20 per task. |
| Assignee | No | Shared projects only. One person. |
| Recurrence | No | See §6.4. |

### 6.2 Statuses and transitions

| Status | Meaning |
| --- | --- |
| pending | Open, not started. |
| active | Open, started by the user. |
| waiting | Open, deliberately on hold. Not in the next list. |
| done | Completed. |
| cancelled | Abandoned. Not counted as incomplete. |

Transitions:

- pending ⇄ active
- pending or active → waiting, and waiting → pending or active
- any open state → done or cancelled
- done or cancelled → pending (reopen)

"Blocked" is not a status. A task is blocked when at least one of its dependencies is open (pending, active, or waiting). A cancelled dependency no longer blocks.

`active` records a start timestamp. Starting a task that is already active does nothing. Active tasks never return to pending automatically; the next list can show how long a task has been active.

### 6.3 Dependencies

- A task can depend on any number of tasks in the same project. Dependencies across projects are not allowed in v1.
- Dependencies cannot form cycles. Adding one that would create a cycle is rejected with an explanation.
- A blocked task appears in the next list marked blocked, with the names of its open blockers.
- A blocked task can be completed. Completing it shows a warning listing the open blockers, and the completion is recorded.

### 6.4 Recurrence

- A recurring task has a rule. Rules in v1 cover daily, weekly (chosen weekdays), monthly (day of month), and every N days. Rules are no more complex than this.
- Recurrence is reschedule-on-complete. Completing a recurring task marks it done and creates the next occurrence. Its due date is the first one the rule allows after the later of the completion date and the task's due date, so completing early does not repeat the same date.
- The next occurrence copies title, notes, project, priority, labels, and recurrence. It does not copy dependencies or assignee, and it starts as pending.
- Missed occurrences are not created in bulk. Only one next occurrence exists at a time.

### 6.5 Task names

- Each project has a key and each task a number in its project. Together they form the task's name, such as `TRK-12`.
- Numbers follow creation order in a project and are never reused.
- A name never changes meaning. If two devices give out the same number before syncing, both tasks keep it, are shown with a suffix, and the plain name is refused as ambiguous.
- Changing a project's key changes its task names. The old names still find the same tasks.

## 7. The "next" list

The next list is the default view. It shows the tasks the user can act on now, in an order the user can understand.

### 7.1 Eligibility

A task is eligible for the next list when its status is pending or active. Done, cancelled, and waiting tasks are excluded. Blocked tasks are included, marked blocked, and ranked below unblocked tasks.

In a shared project (§10), a task assigned to another person is not eligible for my next list. Unassigned tasks are eligible for every member. `--everyone` includes all of them.

### 7.2 Ranking modes (per project)

Each project chooses one mode. **Default: computed.**

- **Computed:** tasks are ranked by a score. Each factor is listed so a user can see why a task is where it is:
  - Overdue or due soon, based on the due date.
  - Priority: high over medium over low over none.
  - Active over pending.
  - Unblocked over blocked.
  - Ties are broken by creation time, oldest first.
- **Explicit:** the user orders the tasks in the project. The explicit order is used as that project's rank. Tasks added without an explicit position go at the end.

### 7.3 Cross-project view

The default next view merges all projects into one list. Each task gets a score on one shared scale. Explicit-mode tasks map their normalized position onto that scale: a project's explicit order is normalized onto the same score range, so position 1 sits at the top of the range.

Filtering by project or label narrows the list without changing the ranking.

### 7.4 Explanation

Each task in the next list can be shown with its score breakdown on request (`tracker next --explain` in the CLI). The score breakdown lists each factor and its contribution.

## 8. Core workflows and acceptance criteria

Each criterion is testable. "Shown" means present in CLI output, and in the TUI once it ships.

### 8.1 Capture

- AC-1: `tracker add "Title"` creates a pending task in the inbox project and prints its name. No prompts are shown.
- AC-2: Options set project, due date, priority, and labels in the same command.
- AC-3: Capture works fully offline.
- AC-4: `tracker add` with `--json` prints the created task as JSON.

### 8.2 Complete and change

- AC-5: `tracker done <id>` changes status to done and records the time.
- AC-6: Completing a blocked task shows the open blockers as a warning, and still completes the task.
- AC-7: `tracker start`, `tracker wait`, `tracker cancel`, and `tracker reopen` apply the transitions in §6.2. Invalid transitions fail with a message naming the current status.
- AC-8: Editing a field updates only that field. Fields not named in the command are unchanged.

### 8.3 Next list

- AC-9: `tracker next` shows the eligible tasks in rank order, with blocked tasks marked.
- AC-10: `tracker next --explain` shows each factor and its contribution for each task.
- AC-11: Changing a project's ranking mode changes the order of its tasks in the next list on the next command, without any other action.
- AC-12: A project's ranking mode defaults to computed when the project is created.

### 8.4 Projects, labels, and search

- AC-13: Projects can be created, renamed, and archived. Archiving hides a project's tasks from active views without deleting them.
- AC-14: `tracker list` filters by project, label, status, due date, and priority, and combinations of these. Tasks are listed in name order (project key, then number; oldest first until TRK-152), or sorted by creation, due date, priority or title with `--sort`, in either direction.
- AC-15: `tracker find <text>` searches titles and notes.
- AC-37: `tracker move <task> --project <target>` moves an open task to another project. The new task keeps its details and status, and gets a new ID, which the command prints. The original is cancelled. Dependencies that cannot follow are named in a warning.
- AC-38: `tracker move --all-from <project> --project <target>` moves every open task in one step, and keeps dependencies between the moved tasks.
- AC-41: Wherever a command takes a task, it accepts the task's name, in any letter case, or a prefix of its ID. Lists show names, and JSON has both.
- AC-42: An ambiguous name exits with the conflict code, names the choices, and changes nothing.
- AC-43: `tracker project add` takes an optional `--key` and derives one otherwise. `tracker project key` changes it.

### 8.5 Dependencies and recurrence

- AC-16: `tracker dep add <task> <blocker>` rejects a dependency across projects.
- AC-17: The same command rejects a dependency that would create a cycle, and names the cycle.
- AC-18: Completing a recurring task creates exactly one next occurrence with the correct due date.

### 8.6 Export and data

- AC-19: `tracker export` writes all of the user's data in a documented, open format (JSON). The output round-trips: importing it into an empty store reproduces the same data.
- AC-20: Data is stored in a local file on the user's machine. The file path is documented.

### 8.7 Automation

- AC-21: Every command that changes or reads data accepts `--json` and prints output that conforms to a versioned schema.
- AC-22: Commands are non-interactive by default. Any command that would prompt has a flag to skip the prompt.
- AC-23: Exit codes are documented. Success is 0. Usage errors, not-found, and conflict each have a distinct non-zero code.

### 8.8 Shell completion and configuration

- AC-33: `tracker completions <shell>` prints a completion script for bash, zsh, and fish. The script completes subcommands and flags.
- AC-34: `tracker config show`, `get <key>`, `set <key> <value>`, `edit`, and `path` work. `config path` prints the config file path. `config edit` opens the file in `$EDITOR`. `config set` validates the value and rejects unknown keys.

## 9. Sync and devices (first release)

Personal sync is in the first release. Sharing is not.

### 9.1 Behavior

- S-1: Sync is off until the user enables it. Enabling it requires no email or account.
- S-2: A user enrolls a device with a recovery phrase generated on the first device. The phrase unlocks that person's data on a new device.
- S-3: Every change is applied locally first. The network is never needed to make a change.
- S-4: When devices reconnect, changes merge through an operation log with per-field merge.
- S-5: When two devices change the same field, the newest timestamp wins, with device ID as tie-break. The losing value is preserved in the activity log so nothing is silently lost.
- S-6: The server stores only encrypted content and the metadata needed to route sync (§11).
- S-7: Losing the recovery phrase and every enrolled device means the data cannot be recovered. The user is warned of this when the phrase is generated.
- S-8: Encryption uses audited, standard primitives with no custom cryptography. Key establishment must be post-quantum safe. Between one person's devices, a pre-shared 256-bit secret carried by the recovery phrase satisfies this. Where no secret can be shared in advance, as in sharing with other people, it must be hybrid classical and post-quantum. Specific algorithms, libraries, and key formats are chosen in the technical design. Sync does not ship until an independent security review is complete (§14).
- S-9: Once sync is enabled, it runs automatically without user action. It triggers after local changes, when the device reconnects, and periodically in the background.
- S-10: Sync requires user action only when it fails. Failures are shown as described in AC-29. The user recovers by fixing the cause, then running `tracker sync now` if they want to retry immediately.
- S-11: `tracker sync enable` starts enrollment: a new account with a recovery phrase, or joining an existing account with its phrase. `tracker sync disable` stops all network activity. Local data is kept, and pending changes wait until sync is re-enabled.
- S-12: Sync failures never block or slow local commands. Warnings go to stderr, so `--json` stdout stays valid.
- S-13: Being offline is not a sync failure. Faults that need attention are, and so is being offline for seven days with changes pending.
- S-14: An account has one Inbox. A joining device uses it. A different Inbox already on that device is archived if it has never held a task; otherwise it is renamed and kept as a project, and its tasks can be moved with `tracker move`.
- S-15: If a relay loses data, or the user moves to another relay, `tracker sync repair` restores it from the device's local history. It runs only when the user asks.
- S-16: The user can list the devices enrolled in their account. Removing a device is not possible in the first release.
- S-17: The daemon checks for other devices' changes every five minutes by default. The interval is configurable. Local changes sync without waiting for it.

### 9.2 Acceptance criteria

- AC-24: With sync disabled, the network is never contacted.
- AC-25: Two devices that make offline changes to different fields of the same task have both changes after sync.
- AC-26: A new device enrolled with the recovery phrase receives all of the user's projects and tasks.
- AC-27: A server operator inspecting stored data cannot read task titles, notes, labels, or project names.
- AC-28: With sync enabled and the device online, a local change reaches the server and other devices without any command from the user.
- AC-29: While sync is failing (S-13), every command prints one warning line to stderr naming the problem, until a sync succeeds. Local commands still succeed.
- AC-30: `tracker sync now` runs a sync immediately and exits non-zero if it fails.
- AC-31: After `tracker sync disable`, the network is never contacted. After `tracker sync enable`, pending changes sync.
- AC-32: `tracker sync status` reports enabled or disabled, last successful sync time, count of pending changes, and last error. It also counts quarantined and rejected records. It supports `--json`.
- AC-35: After a device with a used Inbox joins an account, every device shows one Inbox, and no task is lost or changes project.
- AC-36: After a relay is restored from an older backup, sync reports the problem, and `tracker sync repair` returns every op still held by the repairing device.
- AC-39: `tracker sync devices` lists the account's enrolled devices and marks the current one. It supports `--json`.
- AC-40: A device can join with `--phrase-stdin` and no terminal.

## 10. Sharing (designed in v1, shipped in M4)

The first release does not ship sharing. The data model and key structure must support it without rework. This section records the decided behavior so the v1 design doesn't contradict it. Sharing is built in three phases as milestone M4; §10.4 has the phases and the acceptance criteria of the first, and the [sharing design](2026-12-21-sharing-design.md) has the rest.

### 10.1 Required in v1 (so sharing fits later)

- Every project has an owner, and the owner's identity is stored on the project.
- Every project has its own content key. Task content is encrypted under its project's key.
- Membership is stored per project, even though only the owner exists in v1.
- Standing access grants can be represented per owner, so a member can be added automatically to projects created later.
- Activity records carry an actor identity.
- Dependencies are limited to a single project, so they never cross a sharing boundary.

### 10.2 Decided behavior (for the later release)

- Owners share their own projects, by project. A member can be given a private project only if the owner allows it.
- An owner can give a member a standing grant covering all projects the owner owns, current and future. New projects automatically include that member, and the project's key is shared with them at creation. The grant covers only projects the grantor owns.
- The grant gives member-level access: read and edit tasks. It does not allow inviting or removing members, changing project settings, or deleting projects.
- Revoking a standing grant stops automatic membership in future projects. Existing memberships remain and are removed per project, with the usual key rotation.
- A member who owns a private project can share that project with others. The original owner's permissions do not extend to it.
- The original sharer sees nothing about a member's private project: not its name, existence, or contents. A shared task cannot depend on a private task.
- Withdrawing a member's allowance to create private projects leaves existing private projects with the member, and blocks new ones.
- Removing a member rotates that project's key and re-encrypts going forward. The removed member keeps what they already received.
- Members see the project's activity log for the project's whole life.
- Assignees are project members. Assigning a task to a non-member is not allowed.
- Roles are owner and member. There are no read-only roles in the first sharing release. An owner-equivalent grant tier may be added later based on feedback.
- A member's private project is stored on the member's own server or locally, never on the owner's server.
- When an owner deletes their account, ownership of each shared project transfers to a designated member. Members keep their copies.
- When a member loses access to the owner's server, they have a 30-day window to export their data. After the window, the owner's server deletes its copy only. The member's local copies and devices remain. The window length defaults to 30 days, and the owner can adjust it within 14–60 days.
- Invitations identify the invitee by their share code, a public code derived from their account key that they send to the owner ([ADR 0015](adr/0015-share-codes-identify-people.md)). No email is collected. The invitee must accept the invitation on an enrolled device.
- Sharing activity (invite, accept, remove, rotate) is recorded in the project's activity log.

### 10.3 Identity and atproto

Share codes plus device keys are the identity model for sharing; email lookup may be added later as a convenience. atproto was evaluated: its DIDs and handles fit identity and key recovery, but its repositories are public by default and its private-data layer is not yet standardized. It is revisited at the sharing phase. Task content never goes into public repositories.

### 10.4 Phases and Phase 1 acceptance criteria

| Phase | Content |
| --- | --- |
| 1 | Invite a person to a project by share code; both read and edit; assign tasks; every change is attributed to a person and checked. Both people use the same relay. An invitation cannot be withdrawn and a member cannot be removed. |
| 2 | Remove a member, withdraw an invitation, remove a device, with key rotation. |
| 3 | Several relays per client, private projects, standing grants, owner transfer, the export window, and the rest of §10.2. |

- AC-44: `tracker share id` prints the person's share code. It requires sync to be enabled and a display name to be set, and says what to run otherwise.
- AC-45: `tracker share invite <project> <code>` invites the person with that code, warns that they will read the whole project and that the invitation cannot be withdrawn, and fails without changing anything if the code names no account on the relay.
- AC-46: `tracker share invites`, `accept` and `decline` list and answer invitations. After accepting, the project and its whole history are on every device of the invitee without further action.
- AC-47: Changes that the owner and a member make offline to different fields of the same task are both present on all devices of both after sync.
- AC-48: A server operator inspecting stored data cannot read task content, project names or people's display names of a shared project. A person who is not a member cannot fetch the project or learn that it exists.
- AC-49: A change that a member's device signs but that names another person as its author, or that changes project settings or membership, is not applied on any device, and `tracker sync status` reports it.
- AC-50: `tracker assign <task> <person>`, `tracker unassign <task>` and `--for <person>` on `add`, `list` and `next` work with a display name, `me`, or a share code prefix. Assigning to a person who is not a member fails. An ambiguous name fails with the conflict code.
- AC-51: `tracker next` omits tasks assigned to another person, and `--everyone` includes them. With no shared project, the next list is unchanged.
- AC-52: `tracker share members <project>` lists the members, marking the owner, people who have not accepted, and people who left. `tracker share leave` and `rejoin` stop and resume syncing a project on all of the person's devices. All `share` commands support `--json` and never prompt.

## 11. Privacy, data, and the server

| Data | Visible to server? | Notes |
| --- | --- | --- |
| Task title, notes, labels, project names | No | Encrypted per project before upload. |
| Encrypted blobs | Yes | Required for sync. |
| Account and device identifiers | Yes | Needed for routing. |
| Sizes and timestamps of sync operations | Yes | Coarse metadata. |
| Project membership (sharing) | Yes | The account IDs of a shared project's members, needed for access control. Not their names. |
| Email addresses | Not collected | Sharing uses share codes (§10). |
| Usage telemetry | Only if opted in | Anonymous and aggregated. Never includes task content. |

- The server is available as a hosted service and as a self-hostable server. Both expose the same data model and protocol.
- The server does not hold decryption keys.
- The hosted service must let users delete their account and its stored data before it opens to anyone but the owner. Self-hosters control their own database.
- The telemetry default is off. Consent is asked once, with a plain description of what is measured.
- The first release does not provide hosted backup. Users export data with AC-19.

## 12. Interfaces

### 12.1 CLI (first release)

- The primary interface. Commands are verb-first (`add`, `done`, `next`, `list`, `project`, `dep`, `export`, `sync`, `config`, `completions`).
- v1 has a TOML config file. It holds at least the sync server address (for self-hosting), the sync polling interval, and the telemetry choice. It is managed with `tracker config` (AC-34).
- Output is human-readable by default and structured with `--json`.
- Non-interactive by default (AC-22).
- Help is discoverable from `tracker help` and from every command.

### 12.2 TUI (first release, second)

- Keyboard-driven, shows the next list and project views.
- Reads and writes the same store as the CLI. Changes made in one appear in the other on refresh.
- The TUI ships after the CLI is stable. The first release does not depend on it.

### 12.3 Web UI (later)

- Full parity with the CLI and TUI, shipped after the TUI and sharing.
- Not part of the first release. Its requirements are recorded here so the data model does not make it harder later.

### 12.4 Automation API

- The stable JSON CLI is the automation interface in the first release.
- No local HTTP API, SDK, or MCP server in the first release.

## 13. Success measures

Measured only for users who opt in to telemetry (§11).

| Measure | Definition |
| --- | --- |
| Time to first next-list action | Time from first launch to the first `start` or `done` of a task shown in the next list. |
| Keystrokes to capture and finish | Count of keystrokes to add a task and complete it, measured in the TUI. |
| 90-day retention | Share of opted-in users who record at least one change in the 90 days after their first launch. |

- Numeric targets are set after a baseline from dogfooding and early testers.
- Because telemetry is opt-in, the measured population will be biased toward engaged users. The PRD treats the numbers as directional until the population is understood.
- The founder's own use is the first baseline.

## 14. Open items

All product questions from the brief are resolved. What remains is non-product work:

1. **Encryption specification and review.** Direction is decided (S-8): audited standard primitives, no custom cryptography, post-quantum-safe key establishment. Exact algorithms, libraries, key formats, and rotation formats are specified in the technical design.
   - **[Open] Define "independent security review."** A separate AI model or agent is not sufficient on its own. It shares blind spots with the model that wrote the design, and it can't be held accountable for a sign-off. It can be a useful extra pass, but not the review gate. To decide: who reviews (an external cryptography firm, an independent expert with no role in authorship, a public audit contest, or a combination); what is reviewed (the key hierarchy, recovery and rotation, the threat model, the sync and merge implementation, and dependencies); what testing is required (known-answer tests against the primitives, property-based and fuzz tests of sync and merge, negative tests for tampered, replayed, or wrong-key data, and a test that verifies AC-27); and what passing means (all findings closed or accepted in writing).
2. **Numeric success targets.** Set after a dogfooding and early-tester baseline (§13).
3. **Competitor verification.** Entries marked *(partial)* in the brief's positioning table were checked from summary pages only. Verify them before relying on them for positioning decisions.

## 15. Release plan

Milestones:

- **M0 — Dogfood CLI (local only):** capture, next list, state changes, projects, labels, due dates, priority, notes, search, export, and JSON output on one machine (AC-1 to AC-15, AC-19 to AC-23, AC-33, AC-34). Dependencies, recurrence, and sync are not required yet. **Gate:** once M0 passes, the project's remaining deliverables are tracked in Tracker, not in other tools.
- **M1 — Dependencies and recurrence:** AC-16 to AC-18, added while dogfooding. Moving tasks (AC-37, AC-38) follows as an addition before M2 sync.
- **M2 — Personal sync (first release):** sync across devices (AC-24 to AC-32, AC-35, AC-36, AC-39, AC-40). Gate: the independent encryption security review (§14) is complete. Platforms: macOS and Linux; Windows follows.
- **M3 — TUI:** §12.2. Ships after the CLI is stable.
- **M4 — Sharing:** §10, in three phases, each of which may be its own release. Phase 1 is AC-44 to AC-52. Alpha releases need no review; the independent review (§14) must cover the sharing key model before general availability.
- **M5 — Full web UI:** §12.3. Ships after the TUI and sharing.

M0 through M2 together are the first release. Each milestone is gated by its acceptance criteria. Sharing is not a v1 gate. The owner moved sharing ahead of the web UI on 2026-12-21 ([ADR 0014](adr/0014-sharing-before-web-ui.md)).

## 16. Traceability to the brief

| Brief section | Where this PRD covers it |
| --- | --- |
| §3 outcomes | §3 goals, §8 workflows |
| §4 principles | §3, §9, §11, §12.4 |
| §5 conceptual model | §6, §10 |
| §6 candidate experience | §6–§8 |
| §7 non-goals | §4 |
| §8 positioning | §1, §2 (summary only; full comparison stays in the brief) |
| §9 transition | §10 |
| §10 architecture | §9, §10.3, §11 |
| §12 questions | Recorded in the brief; all resolved. Remaining non-product items are in §14 |

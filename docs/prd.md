# Tracker — PRD (Draft v0.1)

**Status:** Draft for review. Not approved. Built from [`product-brief.md`](product-brief.md), where each decision is recorded.
**Working name:** "Tracker." The CLI binary is shown as `tracker` in examples and may be renamed.
**Scope of this document:** product requirements and acceptance criteria for the first release. Architecture, cryptographic choices, and the sync protocol belong to the technical design.

Items marked **[Assumption]** were not decided in discussion. They are proposed defaults that need confirmation. Items marked **[Open]** are unresolved and listed in §14.

---

## 1. Summary

Tracker is a local-first task manager for one person that is easier to start with than Taskwarrior and more capable than simple terminal todo tools. It answers "what should I do next?" by default. Its first release is personal and works fully offline, with optional end-to-end encrypted sync across the user's own devices. Sharing projects with collaborators is designed in the first release so it can ship later without reworking the data model.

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
- Web UI in the first release. It follows the TUI.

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
| Title | Yes | Single line, 1–200 characters. |
| Notes | No | Free text, multi-line. Edited in `$EDITOR` when requested. |
| Project | Yes | Defaults to the user's inbox project if none is given. |
| Status | Yes | One of the statuses in §6.2. Defaults to pending. |
| Due date | No | Date only in v1. **[Assumption]** No time-of-day. |
| Priority | No | low, medium, or high. Defaults to none. Fixed scale; not customizable. |
| Labels | No | Free-form strings. Multiple per task. |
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

"Blocked" is not a status. A task is blocked when at least one of its dependencies is open (pending, active, or waiting). **[Assumption]** A cancelled dependency no longer blocks.

**[Assumption]** `active` records a start timestamp. Starting a task that is already active does nothing.

### 6.3 Dependencies

- A task can depend on any number of tasks in the same project. Dependencies across projects are not allowed in v1.
- Dependencies cannot form cycles. Adding one that would create a cycle is rejected with an explanation.
- A blocked task appears in the next list marked blocked, with the names of its open blockers.
- A blocked task can be completed. Completing it shows a warning listing the open blockers, and the completion is recorded.

### 6.4 Recurrence

- A recurring task has a rule. Rules in v1 cover daily, weekly (chosen weekdays), monthly (day of month), and every N days. **[Assumption]** Rules are no more complex than this.
- Recurrence is reschedule-on-complete. Completing a recurring task marks it done and creates the next occurrence with the next due date.
- The next occurrence copies title, notes, project, priority, labels, and recurrence. **[Assumption]** It does not copy dependencies or assignee, and it starts as pending.
- Missed occurrences are not created in bulk. Only one next occurrence exists at a time.

## 7. The "next" list

The next list is the default view. It shows the tasks the user can act on now, in an order the user can understand.

### 7.1 Eligibility

A task is eligible for the next list when its status is pending or active. Done, cancelled, and waiting tasks are excluded. Blocked tasks are included, marked blocked, and ranked below unblocked tasks.

### 7.2 Ranking modes (per project)

Each project chooses one mode. **Default: computed.**

- **Computed:** tasks are ranked by a score. Each factor is listed so a user can see why a task is where it is:
  - Overdue or due soon, based on the due date.
  - Priority: high over medium over low over none.
  - Active over pending.
  - Unblocked over blocked.
  - **[Assumption]** Ties are broken by creation time, oldest first.
- **Explicit:** the user orders the tasks in the project. The explicit order is used as that project's rank. Tasks added without an explicit position go at the end.

### 7.3 Cross-project view

The default next view merges all projects into one list. Each task gets a score on one shared scale. Explicit-mode tasks map their position onto that scale. **[Open]** The exact mapping (see §14).

Filtering by project or label narrows the list without changing the ranking.

### 7.4 Explanation

Each task in the next list can be shown with its score breakdown on request (`tracker next --explain` in the CLI). The score breakdown lists each factor and its contribution.

## 8. Core workflows and acceptance criteria

Each criterion is testable. "Shown" means present in CLI output, and in the TUI once it ships.

### 8.1 Capture

- AC-1: `tracker add "Title"` creates a pending task in the inbox project and prints its ID. No prompts are shown.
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
- AC-14: `tracker list` filters by project, label, status, due date, and priority, and combinations of these.
- AC-15: `tracker find <text>` searches titles and notes.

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

## 9. Sync and devices (first release)

Personal sync is in the first release. Sharing is not.

### 9.1 Behavior

- S-1: Sync is off until the user enables it. Enabling it requires no email or account.
- S-2: A user enrolls a device with a recovery phrase generated on the first device. The phrase unlocks that person's data on a new device.
- S-3: Every change is applied locally first. The network is never needed to make a change.
- S-4: When devices reconnect, changes merge through an operation log with per-field merge.
- S-5: **[Open]** When two devices change the same field, the merge rule must be deterministic (see §14). The chosen rule must be documented.
- S-6: The server stores only encrypted content and the metadata needed to route sync (§11).
- S-7: Losing the recovery phrase and every enrolled device means the data cannot be recovered. The user is warned of this when the phrase is generated.

### 9.2 Acceptance criteria

- AC-24: With sync disabled, the network is never contacted.
- AC-25: Two devices that make offline changes to different fields of the same task have both changes after sync.
- AC-26: A new device enrolled with the recovery phrase receives all of the user's projects and tasks.
- AC-27: A server operator inspecting stored data cannot read task titles, notes, labels, or project names.

## 10. Sharing (designed in v1, shipped later)

The first release does not ship sharing. The data model and key structure must support it without rework. This section records the decided behavior so the v1 design doesn't contradict it.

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
- When a member loses access to the owner's server, they have a 30-day window to export their data. After the window, the owner's server deletes its copy only. The member's local copies and devices remain. The window length is set by the platform default, and the owner can adjust it within a platform-defined range. **[Open]** The range.
- Invitations identify the invitee by email, and each device holds a keypair. **[Assumption]** The invitee must accept the invitation on an enrolled device.
- Sharing activity (invite, accept, remove, rotate) is recorded in the project's activity log.

### 10.3 Identity and atproto

Email plus device keys is the v1 identity model for sharing. atproto was evaluated: its DIDs and handles fit identity and key recovery, but its repositories are public by default and its private-data layer is not yet standardized. It is revisited at the sharing phase. Task content never goes into public repositories.

## 11. Privacy, data, and the server

| Data | Visible to server? | Notes |
| --- | --- | --- |
| Task title, notes, labels, project names | No | Encrypted per project before upload. |
| Encrypted blobs | Yes | Required for sync. |
| Account and device identifiers | Yes | Needed for routing. |
| Sizes and timestamps of sync operations | Yes | Coarse metadata. |
| Project membership (sharing phase) | Yes | Needed for access control. |
| Usage telemetry | Only if opted in | Anonymous and aggregated. Never includes task content. |

- The server is available as a hosted service and as a self-hostable server. Both expose the same data model and protocol.
- The server does not hold decryption keys.
- The telemetry default is off. Consent is asked once, with a plain description of what is measured.
- The first release does not provide hosted backup. Users export data with AC-19.

## 12. Interfaces

### 12.1 CLI (first release)

- The primary interface. Commands are verb-first (`add`, `done`, `next`, `list`, `project`, `dep`, `export`, `sync`).
- Output is human-readable by default and structured with `--json`.
- Non-interactive by default (AC-22).
- Help is discoverable from `tracker help` and from every command.

### 12.2 TUI (first release, second)

- Keyboard-driven, shows the next list and project views.
- Reads and writes the same store as the CLI. Changes made in one appear in the other on refresh.
- The TUI ships after the CLI is stable. The first release does not depend on it.

### 12.3 Web UI (later)

- Full parity with the CLI and TUI, shipped after the TUI.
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

## 14. Open questions and assumptions

### Blocking the technical design

1. **[Open] Same-field merge rule.** When two devices change the same field offline, what decides the result? Options: last writer wins by timestamp with device ID as tie-break; or prompt the user, as Aven does. The rule must be deterministic and documented.
2. **[Open] Explicit-to-computed score mapping.** How does an explicit position in an explicit-mode project map onto the cross-project score?
3. **[Open] Encryption and key format.** Primitives, key derivation from the recovery phrase, and key rotation format. Requires a separate security review before sync ships.
4. **Whole-workspace sharing (resolved).** Sharing is always per project. "Whole workspace" is a standing access grant covering all projects the owner owns, current and future, with member-level access. See §10.2.

### Blocking the PRD

5. **[Open] Top-level grouping.** Is a grouping above projects needed for solo users (for example, "work" and "personal")? The PRD assumes not.
6. **[Open] Export window range.** The platform-defined range for owner-adjustable windows.
7. **[Open] Platforms.** Which operating systems ship first? **[Assumption]** macOS and Linux. Windows is later.
8. **[Open] Priority labels.** Are "low, medium, high" the right names, and must they be customizable? The PRD assumes fixed names.
9. **[Open] "Active" definition.** Does "active" need to clear automatically after a period of inactivity? The PRD assumes no.

### Assumptions to confirm

- A cancelled dependency no longer blocks (§6.2).
- Due dates are date-only in v1 (§6.1).
- The recurrence rules listed in §6.4 are sufficient for v1.
- Recurring tasks copy dependencies and assignee as shown in §6.4.
- Ties in the computed score are broken by creation time (§7.2).
- Blocked tasks rank below unblocked ones (§7.1).
- The invitee must accept on an enrolled device (§10.2).

## 15. Release plan

- **First release:** CLI with stable JSON output, personal sync across devices, export and local backup, and the next list with computed and explicit modes. Acceptance: AC-1 through AC-27. Gate: the encryption review in §14 item 3 must be complete before sync ships.
- **Next:** TUI.
- **After the TUI:** full web UI.
- **Later:** sharing, following §10. Its release gate is a security review of the sharing key model and the open questions in §14.

Each release is gated by its acceptance criteria. Sharing is not a v1 gate.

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
| §12 questions | Recorded in the brief; carried into §14 where open |

# Tracker — Product Direction Brief

**Status:** Working draft. Decisions from product discussions are recorded in §12. This is not an approved spec; the PRD ([`prd.md`](prd.md)) is the next artifact.
**Purpose:** Capture the product direction before writing the PRD and relaunching the technical design.

## 1. Product idea

Build a low-friction task tracker that works well for one person and can naturally grow into a lightweight tool for a small, distributed team. For a solo user it has to compete on two fronts: it should be easier than capable tools such as Taskwarrior and Aven, and more capable than simple tools such as Taskline and todo.txt. Teams should be able to collaborate on existing work without leaving the tool or learning a new process.

The product is **about managing work and deciding what to do next**, not about adopting Kanban. Boards may be a useful view, but Kanban should not define the product or force users into workflow administration.

> **Emerging positioning:** The default "what next?" experience of a simple tool, with the depth of a capable one, and a path to sharing that doesn't require a project-management platform.

## 2. Who it is for

### Primary starting point: an individual

Someone who wants to capture, organize, and follow through on their work without learning a large system or configuring a methodology first. The founder's own solo workflow is a useful initial test case. The illustrative story is a creator working alone, who later hires help.

### Growth path: a small team

A person may begin a project alone, gain traction, then bring in a few collaborators. Example: a new YouTube creator starts by doing everything themselves, then hires a video editor and an illustrator. The tool should let them collaborate on the existing work without moving to a different product or rebuilding their task system.

The small-team case is a growth path, not a reason to make every solo user deal with team setup on day one.

## 3. Product outcomes

A user should be able to:

1. Capture a task with little ceremony, from the CLI, TUI, or (later) web UI.
2. Organize work into a small number of understandable projects.
3. Get a useful "next" view of what is active, due, important, or ready to do.
4. Keep enough detail and history to act on tasks without turning each one into a heavyweight issue record.
5. Add collaborators later, make ownership clear, and share chosen projects without exposing unrelated private work.

These are intended outcomes. The PRD turns them into acceptance criteria.

## 4. Product principles

- **Tasks first, workflow second.** A small set of built-in states works without setup. Custom workflows are not required to get value.
- **Opinionated defaults; optional depth.** Make common actions easy, while allowing useful metadata and queries for users who need more.
- **A good "what next?" experience.** The default list helps users decide what to do, rather than displaying every task. It must be explainable.
- **Progress without process overhead.** No boards, sprints, elaborate issue types, or project administration.
- **Solo is a complete experience.** No organization setup, team concepts, or empty collaboration controls should get in the way for a one-person user. Solo use must beat simple tools on depth and capable tools on ease.
- **Growth adds people, not a new methodology.** Existing projects and tasks remain understandable as collaborators join.
- **Make sharing intentional.** A user must understand what becomes visible when another person is invited.
- **Local by default; sync by choice.** Tracker is useful without an account or network connection. If the user never enables sync or sharing, data stays on their machine.
- **Sync without trusting the server with task contents.** Task content is encrypted per project before it leaves a device. The server holds no decryption keys. The server can see membership and coarse metadata, because it has to route access.
- **Build for automation as well as people.** Nearly everything a user can do should also be possible through the CLI, with non-interactive operation and a stable, documented JSON output. No agent-specific product surface or MCP requirement in v1.

## 5. Conceptual model

The model below reflects decisions in §12. Items marked *open* are resolved in the PRD or still need confirmation.

- **Person / account:** An identity with one or more devices. Devices hold the keys for the person's data. Email is optional and only needed for invitations.
- **Project:** The unit of ownership, sharing, and encryption. Each project has exactly one owner. Owners decide who is a member. Projects group tasks without implying a board or workflow.
- **Task:** The core unit of work. Fields: title, notes, project, status, due date, priority, labels, and an optional assignee. Tasks can depend on other tasks in the same project and can recur.
- **Activity:** An append-only record of changes to a shared project, visible to its members.
- **Membership:** Who may read and edit a shared project. Membership is per project, not per workspace.
- **Access grant:** A standing grant from an owner to a member covering every project the owner owns, current and future. It gives member-level access and exists so a co-founder doesn't have to be added to each new project. Revoking it stops automatic membership in future projects; existing memberships remain.
- **Private project:** A project owned by a member, created because the owner allowed it. The original sharer sees nothing about it, and shared tasks cannot depend on it.

There is no grouping above projects in v1. Labels cut across projects.

## 6. Candidate experience and capabilities

### Core task management

- Fast task creation and completion.
- Statuses: pending, active, waiting, done, cancelled. "Blocked" is derived from dependencies, not stored.
- Projects, due dates, priority (low/medium/high), labels, and filtering and search.
- Notes for context.
- A default "next" list, plus project and all-task views.
- Done and cancelled work leaves active views without being lost.
- Dependencies within a project. Recurrence by reschedule-on-complete.
- CLI first with stable JSON output, then TUI, then full web UI. The CLI also provides shell completion (bash, zsh, fish) and a `tracker config` subcommand for the TOML config file.
- The project's own work is tracked in Tracker once the local CLI is usable (the dogfood gate in the PRD).

### Small-team collaboration

- Invite a collaborator to a specific project, and make the shared scope clear.
- Assign a task to one person.
- Activity log showing who changed or completed shared work.
- Owners can allow members to create private projects.

Comments and notifications are not in the first collaboration release. Assignee plus activity log is the minimum that answers "who owns the next action" and "who finished this."

## 7. Initial non-goals and deferrals

Avoid making these prerequisites for the first useful version:

- Kanban boards as the required or primary organizing model.
- User-configurable workflow states, WIP limits, or workflow administration.
- Custom fields or a large catalog of issue types.
- Sprints, portfolio planning, dashboards, or delivery analytics.
- Enterprise roles, or a permissions matrix beyond owner and member.
- A broad integrations platform, a local HTTP API, or an SDK.
- Comments and notifications in the first collaboration release.
- Taskwarrior import in v1.
- Hosted backup in v1. Users export and back up locally.

These are deferrals, not permanent prohibitions.

## 8. Positioning relative to reference tools

Taskwarrior and Taskline are the two most direct solo comparisons, and Aven is the closest current tool overall. Entries marked *(partial)* were checked from summary pages only and should be verified before the PRD relies on them.

| Tool | Useful lesson | Distinction for Tracker |
| --- | --- | --- |
| **Taskwarrior** | Rich metadata, filtering, and command-line efficiency support serious personal task management. | Reduce the learning curve. Useful defaults should be discoverable, and depth should not require mastering a dense command grammar. |
| **Taskline** | Boards, notes, and a flat terminal syntax are approachable. The project's public releases date to 2020 and its snap is marked possibly unmaintained. | Competes on the same simple terminal experience, but with a stronger "what next" view, dependencies, recurrence, and a sharing path. |
| **Aven** *(partial)* | Local-first TUI plus a compact CLI, dependencies, epics, a "ready" queue, self-hosted end-to-end encrypted sync, and a prompt when two devices edit the same field. Its sync is between one person's devices. | Closest overlap. Tracker's differentiator must be per-project sharing with collaborators and a more explicit solo "next" experience. Aven's conflict prompt is worth comparing against our merge rule. |
| **Taskbook** *(partial)* | Boards, priorities, timeline, and end-to-end encrypted sync across devices, self-hosted or managed. | Shows that encrypted personal sync is expected in this niche. Tracker's differentiator is the same as against Aven. |
| **SealTask** *(partial)* | End-to-end encrypted projects, tasks, comments, and attachments, with a CLI that has a versioned JSON contract. | Closest existing model for encrypted team tasks. Tracker should compare its sharing and key model directly and keep the solo experience simpler. |
| **dstask / todo.txt / Tuxedo** *(partial)* | Plain-text or git-backed tasks, which are lightweight and durable. | Simplicity benchmark for solo users. Tracker needs a clearly better "next" view and sync to justify its structure. |
| **MonoTask** *(partial)* | Serverless peer-to-peer sharing with QR invites, built on CRDTs. | Shows team sharing without a server. It is Kanban-based, so it is a counterexample to Tracker's no-board stance, not a direct competitor. |
| **Pivotal Tracker** | A simple view can make in-progress and up-next work obvious. | Borrow the clarity without requiring an Agile workflow, estimates, or iterations. |
| **Linear / Jira** | Shared work and team coordination can be polished and powerful. | Avoid the breadth, process overhead, and configuration burden of a full project-management platform. |

The goal is not feature parity with any of these tools. The opportunity is the combination of solo ease, a trustworthy "what next" view, encrypted per-project sharing, and gradual growth.

## 9. Solo-to-team transition

A possible user journey:

1. A user opens Tracker and gets a usable personal space immediately, without an account.
2. They create tasks and group some under a project such as "YouTube channel."
3. Their work succeeds and they hire an editor and an illustrator.
4. They invite collaborators to specific projects and assign relevant tasks.
5. Their original tasks and project context remain intact. Private or unrelated work is not exposed unintentionally.

The transition preserves existing tasks and project context without export, re-import, or recreation. Before enabling sync or inviting others, the user sees what leaves the device and who can see it. Syncing across one's own devices and inviting someone else are separate consent decisions, but they should feel like extensions of the same workflow.

## 10. Architecture direction: local-first, with opt-in sync

Atuin is the reference for the opt-in model: start on one machine, then optionally sync through a server so the same work is available elsewhere. Personal sync is useful on its own. Adding a collaborator should feel like adding another device in terms of workflow, but it grants a different person access, so the shared scope must be explicit.

Decisions that shape the design:

- **Release sequencing:** v1 ships personal sync. Sharing is not built in v1, but its architecture is designed now so v1 does not require rework.
- **Keys:** one content key per project, shared only with that project's members. Removing a member rotates the key and re-encrypts going forward. A removed member keeps what they already received; the brief accepts this. When a project is created, its key is also shared with members holding a standing access grant from the owner.
- **Device enrollment:** a recovery phrase unlocks personal data on a new device. Losing the phrase and every device loses the data. The server never holds keys.
- **Merge:** an operation log with per-field merge, as in the local-first design. Same-field conflicts resolve by last writer wins (newest timestamp, device ID tie-break), and the losing value is preserved in the activity log.
- **Offline:** devices work fully offline. On reconnect they catch up, including fetching a rotated key.
- **Sync is automatic.** Once enabled, sync runs in the background without user action. Users act only when sync fails, and failures are shown without blocking local work. Manual control is available through `tracker sync` (status, now, enable, disable).
- **Hosting:** a hosted service and a self-hostable server. The server sees encrypted blobs, identifiers, sizes, timestamps, and project membership.
- **Identity:** email plus device keys for v1. atproto (DIDs and handles) was investigated. It fits identity well, but its repositories are public by default and private data is not yet standardized. It is revisited at the sharing phase, and task content never goes into public repositories.
- **Private storage:** a member's private projects live on their own server or locally, never on the owner's server.

Encryption direction: audited standard primitives, no custom cryptography, and post-quantum-safe key establishment. Exact algorithms, libraries, key formats, and the sync protocol belong in the technical design. Sync does not ship until an independent security review is complete.

## 11. Existing design documents and relaunch implications

- [`design.md`](old/design.md) describes a Kanban-first, agent-enabled, multi-tenant tool with configurable workflows and types, WIP limits, reporting, and a server/CLI/web MVP. That scope is broader and more workflow-centric than the direction captured here.
- [`design-local-first.md`](old/design-local-first.md) better reflects a solo-first experience, but explicitly drops membership and collaboration from the initial model and defers network transport.
- Both documents are archived references, not active designs. Start the new design from this brief. Reuse earlier choices where they still fit, particularly ideas from the local-first design.

## 12. Questions and decisions

Each original question from the earlier draft is listed with its recorded answer. All product questions are resolved; the PRD's §14 lists the remaining non-product work.

1. **First target user beyond the founder?** Illustrative story (the creator), not a beachhead.
2. **When should optional sync ship, and what offline behavior?** Personal sync is in v1. Offline work is fully supported. Changes merge through an operation log with per-field merge. Same-field conflicts resolve by last writer wins, with the losing value kept in the activity log.
3. **What is shared when a solo user invites someone?** **Answer:** both a whole workspace and selected projects, decided by the person doing the sharing. *Clarified:* sharing is always per project. "Whole workspace" means a standing access grant covering all projects the owner owns, current and future — a convenience for co-founders, not a separate sharing unit.
4. **Smallest useful team-collaboration set?** Single assignee and activity log. Comments and notifications are deferred.
5. **Exact task fields and lifecycle?** Fields: title, notes, project, status, due date, priority (low/medium/high), labels, assignee. Statuses: pending, active, waiting, done, cancelled. Dependencies and recurrence are in v1. Recurrence is reschedule-on-complete. Blocked tasks can be completed with a warning.
6. **CLI and API capabilities first, and the role of web and TUI?** CLI with stable JSON output first, then the TUI, then the full web UI. No local HTTP API or SDK in v1.
7. **Data export, backup, privacy, and account expectations?** Export plus local backup in v1, with no hosted backup. Email is optional. Departing members get a 30-day export window on the owner's server, after which only that server's copy is deleted. Telemetry is opt-in and anonymous.
8. **Observable measures for "easier than Taskwarrior" for newcomers?** All three: time to first next-list action, keystrokes to capture and finish, and 90-day retention. Numeric targets are set after a baseline from dogfooding and early testers.
9. **Which existing technical decisions to keep?** Start from scratch. Reuse only concepts (such as the operation log) from the old designs.

### Additional decisions

- **"Next" list:** a computed score by default, with explicit picks, chosen per project. The cross-project view is one merged score. Blocked tasks are shown and marked blocked.
- **Dependencies:** same project only. A task can't depend on one the viewer can't see, which also rules out cross-project dependencies on private work.
- **Ownership and re-sharing:** owners share their own projects. A member who owns a private project can share it.
- **Standing access grants:** an owner can grant a member access to all projects they own, current and future. Access is member-level only. Revoking the grant stops automatic membership in future projects; existing memberships remain and are removed per project. An owner-equivalent grant tier may be added later based on feedback.
- **Private-project visibility:** the sharer sees nothing about a member's private project.
- **Allowance withdrawn:** the member keeps existing private projects and can't create new ones.
- **Owner account deletion:** ownership transfers to a member. Members keep their copies.
- **Activity log:** all members see it, and it is kept for the life of the project.
- **Automation:** stable, documented JSON from the CLI. No local HTTP API in v1.
- **Migration:** Taskwarrior import is post-v1.
- **Further decisions:** normalized explicit-to-computed score mapping, no grouping above projects, export window adjustable within 14–60 days (default 30), macOS and Linux first, fixed priority names, and no automatic clearing of active tasks. Details are in the PRD.
- **Sync UX and tooling:** sync is automatic once enabled, with failures surfaced as a warning line and in `tracker sync status`. v1 has a TOML config file. The dogfood gate is the local CLI, before sync.

## 13. Suggested next artifact

The PRD is drafted at [`prd.md`](prd.md). It records what is decided, specifies the v1 scope and acceptance criteria, and lists the open questions and assumptions that need confirmation before the technical design is written. Use those decisions to write a fresh technical design, drawing on the archived designs where useful.

# Tracker — Product Direction Brief

**Status:** Working draft; summary of product discussions, not an approved PRD or technical spec.
**Purpose:** Capture the emerging direction before revisiting the existing design documents and relaunching the project.

## 1. Product idea

Build a low-friction task tracker that works well for one person and can naturally grow into a lightweight tool for a small, distributed team. It should offer more structure and capability than a bare-bones task-and-notes app, retain some of Taskwarrior's usefulness, and require less learning and administration than Linear, Jira, or similar project-management platforms.

The product is **about managing work and deciding what to do next**, not about adopting Kanban. Boards may be a useful view, but Kanban should not define the product or force users into workflow administration.

> **Emerging positioning:** Taskwarrior-like capability with easier defaults and interaction; less process and surface area than Linear/Jira.

## 2. Who it is for

### Primary starting point: an individual

Someone who wants to capture, organize, and follow through on their work without learning a large system or configuring a methodology first. The founder's own solo workflow is a useful initial test case.

### Growth path: a small team

A person may begin a project alone, gain traction, then bring in a few collaborators. Example: a new YouTube creator starts by doing everything themselves, then hires a video editor and an illustrator. The tool should let them collaborate on the existing work without moving to a different product or rebuilding their task system.

The small-team case is a growth path, not a reason to make every solo user deal with team setup on day one.

## 3. Product outcomes

A user should be able to:

1. Capture a task with little ceremony. CLI or web UI or TUI. Maybe iOS/Andriod
   down the line.
2. Organize work into a small number of understandable contexts.
3. Get a useful view of what is active, due, important, or ready to do next.
4. Keep enough detail and history to act on tasks without turning each task into a heavyweight issue record (at least initially).
5. Add collaborators later, make ownership clear, and share the relevant work without exposing unrelated private tasks by accident.

These are intended outcomes, not yet formal acceptance criteria or metrics.

## 4. Product principles

- **Tasks first, workflow second.** A small set of sensible built-in states should work without setup. Custom workflows should not be necessary to get value.
- **Opinionated defaults; optional depth.** Make common actions easy, while allowing useful metadata and queries for users who need more.
- **A good “what next?” experience.** The default list should help users decide what to do, rather than merely display every task.
- **Progress without process overhead.** Avoid requiring boards, sprints, elaborate issue types, or project-management administration.
- **Solo is a complete experience.** No organization setup, team concepts, or empty collaboration controls should get in the way for a one-person user.
- **Growth should add people, not force a new methodology.** Existing projects and tasks should remain understandable as collaborators join.
- **Make sharing intentional.** A user must understand what becomes visible when another person is invited.
- **Local by default; sync by choice.** Tracker must be useful without an account or network connection. If the user never enables sync or sharing, Tracker data stays on their machine.
- **Sync without trusting the server with task contents.** Whether syncing across personal devices or collaborating, encrypt shared task contents end to end so only authorized devices and collaborators can read them. The sync service should not hold the keys needed to decrypt that content.
- **Build for automation as well as people.** Following Rex's example, nearly everything a user can do in Tracker should also be possible through the CLI and/or API. Make those interfaces discoverable and reliable for scripts and agents, with non-interactive operation and structured output where applicable. This does not make agent-specific workflows or MCP launch requirements. (MCP at some point or just a skill file? KISS says good skill file; see rex)

## 5. Conceptual model to explore

A promising model is a **workspace** that starts with one member and can later include more. A workspace contains projects and tasks. This is a product-level model to investigate, not a settled schema decision.

- **Workspace:** A user's or team's working area. It may begin as personal and later become shared, or a shared workspace may be created alongside a personal one.
- **Project:** Optional context for a body of work, such as “YouTube channel.” It should group tasks without implying a particular board or workflow process.
- **Task:** The core unit of work. Candidate attributes include title, description/context, status, due date, priority, labels, and an optional assignee. Notes or activity may help preserve task context. Sub-tasks and/or task dependencies should be supported.

Important open question: when collaborators are added, is sharing workspace-wide, project-scoped, or explicitly chosen during an upgrade/share flow? A creator may want to share channel work while keeping personal tasks private. Initial take is sharing decided case-by-case when adding collaborators. Also original/initial user who is adding collaborators should be able to decide if a mew collaborator can create a mew (possibly private) project for his/her own use.

## 6. Candidate experience and capabilities

These are candidates to validate and scope—not a committed MVP checklist.

### Core task management

- Fast task creation and completion.
- A small, clear status model (for example: pending, active, done; exact names and transitions TBD).
- Lightweight project grouping.
- Due dates and priority.
- Labels/tags and useful filtering/search.
- Task descriptions or notes for context.
- A default “next” or actionable list, plus project and all-task views.
- Archive or history behavior that keeps completed work from cluttering active work.
- The CLI and API are first-class interfaces. The launch scope and priority of the web UI and TUI remain open. TUI before web UI probably.

### Small-team collaboration

When there is more than one member, likely needs include:

- Inviting a collaborator and making the shared scope clear.
- Assigning a task to a person.
- Seeing who changed or completed shared work.
- A lightweight way to discuss or clarify a task (comments, activity, or another minimal mechanism).
- Notifications only where they help people coordinate.

The exact collaboration minimum is open. A shared list alone may not be sufficient if people cannot tell who owns the next action.

## 7. Initial non-goals / defer unless validated

Avoid making these prerequisites for the first useful version:

- Kanban boards as the required or primary organizing model.
- User-configurable workflow states, WIP limits, or workflow administration.
- A large catalog of issue/work-item types or custom fields.
- Sprints, portfolio planning, dashboards, or advanced delivery analytics.
- Enterprise roles and a complex permissions matrix.
- A broad integrations platform or agent-specific product surface.

These are candidates to defer, not permanent prohibitions. Add them only when a clear user need outweighs their complexity.

## 8. Positioning relative to reference tools

| Reference | Useful lesson | Desired distinction |
| --- | --- | --- |
| **Taskline** | Boards, notes, and straightforward terminal task handling can be approachable. | Tracker may offer a more capable task model and growth path, without making boards the point. |
| **Taskwarrior** | Rich task metadata, filtering, and command-line efficiency can support serious personal task management. | Reduce the learning curve and make useful defaults discoverable; depth should not require mastering a dense command grammar. |
| **Pivotal Tracker** | A simple web interface can make it easy to see what's in progress and what comes next. | Borrow the clarity without requiring an Agile workflow, estimates, or iterations. |
| **Linear / Jira** | Shared work and team coordination can be polished and powerful. | Avoid the breadth, process overhead, and configuration burden of a full project-management platform. |

The goal is not feature parity with any of these tools. The opportunity is in the combination of capability, ease, and gradual growth.

## 9. Solo-to-team transition

A possible user journey:

1. A user opens Tracker and gets a usable personal space immediately.
2. They create tasks and group some under a project such as “YouTube channel.”
3. Their work succeeds and they hire an editor and an illustrator.
4. They invite collaborators to the appropriate shared area and assign relevant tasks.
5. Their original tasks and project context remain intact; private or unrelated work is not exposed unintentionally.

The transition should preserve existing tasks and project context without requiring the user to export, re-import, or recreate their work. Before enabling sync or inviting others, the user should understand what leaves the device and who can see it. Syncing work across one's own devices and inviting someone else are distinct consent decisions, but they should feel like natural extensions of the same workflow. A person who already works on a project from a desktop and a laptop should be able to invite collaborators to that existing work without moving it or learning a new way to manage tasks.

## 10. Architecture direction: local-first, with opt-in sync

Atuin is the reference for the opt-in model: start on one machine, then optionally sync through a server so the same work is available on other devices. Personal sync is useful on its own, even if the user never invites anyone. Tracker should make adding collaborators feel as seamless as adding another device: everyone works on the same tasks using the same core workflow. Unlike adding one's own device, inviting someone grants a different person access, so the shared scope must be explicit and unrelated work must stay private.

This sets the product direction, not the sync protocol or release scope. The existing [`design-local-first.md`](old/design-local-first.md) proposes an operation log and deterministic merge semantics. That is one candidate, not a commitment. The design still needs to address what gets synced, how local work becomes shared, and how identity, invitations, permissions, and concurrent edits work.

### Open architecture question: encrypted sync and sharing

Atuin's user-held encryption key is a reference for personal sync, not a key-sharing design for teams. Tracker should protect task contents from the sync service in both personal and collaborative use without making people share a personal key with teammates. The architecture discussion should cover how users authorize another device or collaborator, recover from lost devices or keys, revoke access to future updates, and understand what metadata the service can still see. Revocation cannot take back data someone has already received.

## 11. Existing design documents and relaunch implications

- [`design.md`](old/design.md) currently describes a Kanban-first, agent-enabled, multi-tenant tool with configurable workflows and types, WIP limits, reporting, and a server/CLI/web MVP. That scope is broader and more workflow-centric than the direction captured here.
- [`design-local-first.md`](old/design-local-first.md) better reflects a solo-first experience, but explicitly drops membership and collaboration from the initial model and defers network transport.
- Neither document should be treated as the final product spec without reconciling it against this brief. This document does not yet supersede either architecture proposal.

## 12. Questions for the PRD/spec phase

1. Who is the first target user beyond the founder's own use? Are small creators/independent operators a specific beachhead or only an illustrative story? Answer: illustrative story, but a good one
2. When should optional sync ship, and what offline behavior should synced devices support?
3. What exactly is shared when a solo user invites someone: a whole workspace, selected projects, or both? Answer: both, decided by user doing the sharing
4. What is the smallest useful team-collaboration set: assignee, comments/activity, notifications, and/or something else?
5. What are the exact task fields and lifecycle for the first version? Are dependencies, recurrence, time tracking, or saved filters essential? Answer: dependencies and recurrence.
6. What CLI and API capabilities should ship first, and what role should the web UI/TUI play at launch?
7. What data export/import, backup, privacy, and account expectations are required?
8. What observable measures would show that Tracker is easier than Taskwarrior for newcomers while remaining useful over time?
9. Which existing technical decisions should be retained, revised, or discarded before implementation resumes? Answer: start from scratch

## 13. Suggested next artifact

Turn this brief into a PRD by deciding the target user, solo-to-team sharing model, launch interface scope, and release timing for sync. Then define the MVP workflow, acceptance criteria, and exclusions. Only after those are stable should the technical design be reconciled around the chosen product and sync model.

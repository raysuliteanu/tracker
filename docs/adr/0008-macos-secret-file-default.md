# 0008. Keep device secrets in a file by default on macOS

- Status: accepted
- Date: 2026-12-17
- Deciders: Tracker owner

## Context

Each device keeps its signing seed, keyring key and op-ID key
([encryption specification](../sync-encryption.md#local-secret-handling-and-recovery)).
The sync daemon reads them unattended, so a backend must work without a person
present. The specification chose the macOS Keychain or the Linux Secret Service
by default, and asked for a test of Keychain behaviour after an upgrade first
(plan task M2-D.7).

Tracker is installed with `cargo install` ([ADR 0002](0002-cargo-install-packaging.md)),
which builds a new, ad hoc signed binary each time. On 2026-12-17 a rebuilt
binary got a Keychain prompt before it could read an item that the previous
build saved; the same binary read it without one. So every upgrade would stop
background sync until someone answered a dialog, and over SSH sync would fail.
The Secret Service on Linux does not tie items to a binary.

## Decision

New enrollments on macOS store device secrets in the owner-only file by
default. The Keychain stays available as a choice. Linux keeps the Secret
Service as its default. The backend is recorded at enrollment and never changes
silently, and every backend sits behind the same `SecretStore` interface, so the
default can change later without touching enrollment or sync.

## Considered options

### Option A — Owner-only file on macOS

Pros: no prompts, so the daemon works after every upgrade; same code as
headless Linux hosts. Cons: any process running as the user can read the file,
which the Keychain would prevent. The local database has the same exposure,
since it is not encrypted at rest (architecture §9.4).

### Option B — Keychain on macOS

Pros: other programs cannot read the keys without the user's approval. Cons:
sync stops after each upgrade until someone chooses "Always Allow", and fails
without a GUI session.

### Option C — Keychain, with a stable local code-signing identity

Pros: no prompts for a user who signs each installed binary with the same
identity. Cons: needs setup per machine, and other `cargo install` users still
get prompts.

## Consequences

- `SecretBackend::platform_default()` in `tracker-sync` holds the default.
  `tracker sync enable` (M2-F.1) uses it and lets the user choose another.
- Stores already enrolled keep their recorded backend if the default changes.
- Revisit when Tracker ships a signed macOS binary: a stable signature would
  make Option B work without prompts.

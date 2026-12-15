# Architecture review before M2 sync

- **Date:** 2026-12-15, at commit `d198250a`
- **Scope:** all current docs, the archived designs, and the M0/M1 code. The focus is the acceptance gate on [sync-encryption.md](sync-encryption.md) and [sync-wire-protocol.md](sync-wire-protocol.md).
- **Reviewer:** Claude (AI), at the owner's request. This is **not** the independent security review required by [PRD §14](prd.md#14-open-items).

## 1. Verdict

**Do not accept the two specifications yet. Amend them, then accept.** The cryptographic construction is sound and I would not change the primitives. The problems are in the parts that freeze once a second device or a relay holds data: record formats, error rules and recovery.

| Area | Assessment |
| --- | --- |
| Product brief and PRD | Coherent and ready. Three small amendments (§6). |
| Architecture | Sound. The op log, pure core and opaque relay are the right foundations. |
| Encryption spec | Accept after S1–S4. |
| Wire protocol | Accept after W1–W4. |
| M0/M1 code | Good for one device. Four merge defects (C1–C4) and one robustness defect (C5) must be fixed before a second device syncs. |

The code defects don't block accepting the specs. They do block Phase D (the sync client). Fix them now: with one device, changing the fold only means rebuilding the view. Once devices run different versions, the same change makes them disagree.

### What can start now

M2-B.1 (crate skeleton), M2-B.2 (recovery phrase), M2-B.4 (AEAD) and M2-B.5 (signatures) don't depend on any amendment below. M2-B.3 (key hierarchy) and M2-B.6 (keyring) wait for S1 and S2. Server work waits for W1–W4 and S4. Starting any of it still needs your approval, because the current gate covers all implementation.

## 2. Decisions needed from you

**Decided 2026-12-15:** the owner accepted every recommendation below. The specs, PRD, architecture, plan and ADRs were amended to match. Two details were settled while amending: a used second Inbox is renamed, not merged ([ADR 0005](adr/0005-account-identity-and-inbox.md)), and an AEAD failure under a valid device signature counts as "not applicable", not as a relay fault. The owner accepted the amended specs the same day. The rest of this document describes the specs as first reviewed.

| # | Decision | Recommendation |
| --- | --- | --- |
| 1 | Make the keyring record extensible (S1)? | Yes. Add a type byte and a rule for unknown types. |
| 2 | Derive op-ID keys per project (S2)? | Yes. One more HKDF step. |
| 3 | What happens to an authentic op that can't be applied (S3)? | Record it, advance the cursor, report it. Stop only on relay or authentication faults. |
| 4 | Where do the signed byte frames live (S4)? | In `tracker-proto`, used by both client and server. |
| 5 | What happens to the second Inbox when a device joins (W4)? | Give Inbox one fixed identity per account. |
| 6 | Batch push in v1 (W1)? | Yes. |
| 7 | Is being offline a "sync failure" (§6)? | No. Warn only for faults, or after a long time without success. |

## 3. Encryption specification

### 3.1 What holds up

- I recomputed the derivation vector with an independent Python implementation. All eight values and the 24-word phrase match.
- Random 192-bit nonces suit offline writers that can't share a counter. Retrying the stored envelope, not re-encrypting, is correct.
- Signatures and AEAD both cover account, stream, op ID, epoch and signer, so a relay can't move an envelope between streams.
- Account-signed device certificates stop a relay from substituting a device key.
- The account seed is never stored. A stolen device therefore can't enroll others, though it can still read and write.
- Hiding UUIDv7 op IDs and raw project IDs (ADR 0004) is worth its cost.
- The stated limits are honest: no freshness proof, no device removal, no protection from a compromised device.

### 3.2 Required before acceptance

#### S1. The keyring record can't be extended

The plaintext is "exactly" project, stream, epoch and key. It has no type field, and any other content is invalid. But [architecture §9.5](architecture.md#95-sharing-fit-not-built-in-v1) puts standing access grants in this stream. Device names, revocations and an Inbox identity (W4) would need it too. Adding any of them later means a new envelope version that older clients reject, which breaks the "no rework for sharing" driver (D5).

**Change:** start the plaintext with `record_type[1]`. Type `01` is today's record. A client that meets an authentic but unknown type keeps it, skips it, advances the cursor and warns. A malformed type `01` record stays an error.

#### S2. The op-ID key is account-wide, so sharing would break it

`op_id_key` comes from the account root, and every reader must recompute the opaque ID before accepting an op. A future project member doesn't have the owner's root. They would either fail that check on all history or need a key that covers every project the owner has.

**Change:** derive a key per stream and use it for the HMAC:

```
project_op_id_key = HKDF-Expand(op_id_key, "tracker/v1/project-op-id" || stream[32], 32)
op_id             = HMAC-SHA256(project_op_id_key, raw_op_id[16])
```

The owner's devices can derive this at any time, so nothing new is stored. Sharing hands over one project's key only. Update the test vector. Also state that `sync_account_id` in the envelope header means the **account that owns the stream**, since a later signer may belong to another account.

#### S3. One bad record can stop sync permanently

The wire spec says invalid entries don't advance the cursor, and that a different op under a known ID is an error. That is right for a dishonest relay. It is wrong for an op that an enrolled device really signed but that can't be applied, for example after a client bug. Nobody can delete it from the relay, so every device stops at that sequence number, and so does any new device recovering from the phrase.

**Change:** define three classes.

| Class | Examples | Action |
| --- | --- | --- |
| Not authentic | Bad signature, certificate or AEAD tag; sequence gap | Stop the stream, keep the cursor, report a relay fault |
| Authentic, not applicable | Undecodable body, op ID or project mismatch, trailing bytes, conflicting duplicate | Store it as rejected, advance the cursor, report it in `sync status` |
| Authentic, newer | Unknown op kind, kind version or keyring type | Store it, skip it in the fold, suggest an upgrade |

The second class must be decided from the content alone, so every device rejects the same records. The conflicting duplicate needs care: the device that wrote the other version already holds it. Keep the version with the lower relay sequence, and surface the conflict. Conflicting keyring mappings should still stop sync, because guessing a key is unsafe.

#### S4. The server must verify signatures it isn't allowed to know about

The wire spec has the relay check Ed25519 proofs, certificates and envelope signatures. [Architecture §4.1](architecture.md#41-crates) and task M2-C.2 forbid the server from importing `tracker-crypto`, and M2-C.1 limits `tracker-proto` to `serde`. As written, the security-critical byte frames would be implemented twice.

**Change:** put the public frame encoders and wire types in `tracker-proto`. Let `tracker-server` use `ed25519-dalek` and `sha2` directly. Client code passes the frame bytes to `tracker-crypto`. The server still has no AEAD or key-derivation code, so the rule keeps its purpose. Share known-answer vectors between both sides.

### 3.3 Should be specified, not blocking

- **Accepting quarantined ops.** Accepting an op stamped far in the future also moves the local clock there. Every later op from that device is then quarantined by the others. Define whether acceptance applies the op *without* advancing the clock, and what that does to later edits. Also warn locally when the system clock is far behind the last HLC: a device whose clock was once wrong keeps that timestamp forever.
- **Leaked phrase or stolen device.** There is no removal, and the spec forbids repointing a store. Document the way out: export the log, import it into a new store, enroll with a new phrase, then delete the old relay account.
- **Entering the phrase without a prompt.** The spec bans argv, environment and config. AC-22 requires a way around every prompt. Specify a `--phrase-stdin` option.
- **macOS Keychain.** Keychain access is tied to the program's code signature. A `cargo install` build is signed ad hoc, so each upgrade may trigger an access prompt that a background daemon can't answer. I haven't tested this. Try it before M2-D.7. Record the chosen key backend at enrollment, and let the user choose the file backend explicitly. The task database is already unencrypted, so a `0600` key file adds little risk on the same machine.
- **Missing key after a keyring refresh.** Say what happens if the key still isn't there: stall that stream only, and report it.

## 4. Wire protocol

### 4.1 What holds up

Challenges are bound to origin, purpose and key, and are consumed atomically. Enrollment retries are safe. Sequence numbers are allocated in the database. The keyring uses compare-and-append, so two devices can't both define a project's key. Listing streams returns every head, so polling is cheap.

### 4.2 Required before acceptance

#### W1. Pushing one envelope per request is too slow, and can't be fixed within v1

`Push` carries a single envelope. At 50 ms per round trip, 10,000 ops take over eight minutes, and per-IP limits count each request. Because v1 rejects undefined fields, adding batches later means `/v2`.

**Change:** accept an array of envelopes for project streams, bounded by count and bytes. Return one result per envelope in order, and append the batch in one transaction. Keep the keyring at one envelope per request.

#### W2. Restoring a relay backup can silently lose data

Suppose client A has cursor 500 and the relay is restored to head 450. A correctly refuses to continue, but the spec gives it no way to recover. The worse case is that another client first pushes 60 new ops. The head is then 510, A sees nothing wrong, and it never receives the new entries 451–500. Ops acknowledged before the restore have also left every outbox, so nobody re-uploads them.

**Change:**

1. On pull, send the op ID of the last committed entry along with `after`. The relay returns `409 invalid_cursor` if that position holds a different op.
2. Add an explicit `tracker sync repair`: reset cursors, pull everything, and push any local op the relay lacks. This is safe because op IDs are stable and the fold ignores duplicates.

The same command would cover moving to a new relay, which the spec currently forbids without offering an alternative.

#### W3. v1 has no room to evolve

Both sides must reject undefined fields, and clients can't learn the relay's limits except by failing.

**Change:** servers reject unknown request fields, but clients ignore unknown response fields. Add an unauthenticated `GET /v1/info` with supported versions, maximum op and batch sizes, and whether an invite is needed. Signed frames stay strict.

#### W4. Joining a device duplicates Inbox and the owner

Every store creates its own random Inbox, account ID and actor ID on first use. When a second device joins, its user gets two projects called Inbox:

- `--project Inbox` fails as ambiguous.
- The default becomes whichever Inbox has the lower random ID.
- Tasks in the other one can't be moved, because no move operation exists.
- Projects created on different devices also have different owners for the same person. [PRD §10.1](prd.md#101-required-in-v1-so-sharing-fits-later) needs the owner's identity to be meaningful.

ADR 0004 is right to keep relay and local identities separate, but it leaves this gap open.

**Change:** add a keyring record (using S1) that names the account's canonical Inbox and the canonical person ID. The first device writes it. A joining device adopts both for new ops and treats older local account IDs as aliases. If the joining store's Inbox is empty, archive it. If it isn't, either add a task-move op or rename the project to something like "Inbox (laptop)". Record the choice in ADR 0004 or a new ADR.

### 4.3 Should be specified, not blocking

- **Device list.** `GET /v1/devices` would let a user notice an unexpected device. Today only a known ID can be looked up.
- **Account deletion.** There is no endpoint. The hosted service needs one before it opens to others.
- **Private certificates.** HTTPS is mandatory, which is right. Say whether self-hosters can use a certificate authority trusted by the operating system.
- **One sync engine at a time.** The daemon, `sync now` and the fallback worker can all run against one store. Require a shared lock.
- **Polling interval.** AC-28 has no target. Choose one, such as 60 seconds when idle plus a nudge after local writes.

## 5. Code review

`just ci` passes. The structure matches the architecture: the core has no I/O, the CLI holds almost no rules, the log is protected by triggers, and tests are broad. The convergence tests prove that every order of the same ops gives the same result. They don't check that the result is the *right* one, which is how C2 and C3 got through.

**Update 2026-12-15:** C1–C7 are fixed, each with a regression test. §5.3 and §5.4 are still open, as tasks M2-D.12, M2-D.1, M2-D.3 and M2-D.6 in the [implementation plan](implementation-plan.md#5-milestone-m2--personal-sync). The text below describes the code as reviewed.

I reproduced C1–C7 with tests outside the repository or with the real binary on isolated stores. Each is recorded in Tracker.

### 5.1 Fix before a second device syncs

| ID | Task | Defect |
| --- | --- | --- |
| C1 | `d656` | Edits are silently lost when another device's clock is ahead |
| C2 | `d422` | Completing a recurring task on a second device resets its existing successor |
| C3 | `5259` | A recurring task splits into two permanent chains |
| C4 | `409a` | An op in one project can modify a task in another |
| C5 | `dc41` | One undecodable op makes every later fold fail |

**C1. Lost edits.** `Store::last_hlc` (`crates/tracker-store/src/identity.rs:35`) reads only this device's ops, and `HlcClock::merge` is never called outside its tests. I imported a log whose clock was two hours ahead, then ran `edit` and `done`. Both exited 0 and changed nothing, because the new ops sort before `task.create` and the fold drops them. This is possible today through log import. *Fix:* resume from the highest HLC across all accepted ops, read inside the write transaction. The `ops_order` index already supports that query.

**C2. Reset successor.** Both devices create the child with the same ID, as designed. The fold treats `task.create` as a write to every field (`fold.rs:189`), so the later create wins. In my test a renamed, completed child went back to pending with its old title. *Fix:* values from a create should lose to any explicit `task.set`, whatever their timestamps. Between two creates, pick one deterministically.

**C3. Split chain.** Device A completes a daily task on Monday and its successor on Tuesday. Device B, offline, completes the original on Wednesday. After merging, both Wednesday's and Thursday's tasks are open and both recur. `cancel_superseded_occurrences` (`fold.rs:38`) cancels only an open direct child, and here that child is already done. *Fix:* follow the losing child's own successor links and cancel open descendants. Guard against loops. This breaks the PRD §6.4 rule that only one next occurrence exists, and a daily habit on two devices would hit it.

**C4. Cross-project writes.** I confirmed this for `task.set`. From reading the code, `task.label` and `task.create` have the same gap. Dependencies do check. For one user it is a correctness problem. With sharing, a member of one project could change tasks in a private one if they knew the ID. *Fix:* ignore an op whose project doesn't match the task's.

**C5. Undecodable body.** The fold returns an error on a bad body (`decode_body(op)?`), so every later commit fails and the append-only log can't be repaired. No CLI command can cause this today, but a pull could, for example if a newer client adds an enum value without raising `kind_ver`. *Fix:* skip and report the op, matching S3. Add a rule that any new enum value requires a new `kind_ver`.

### 5.2 Fix soon

| ID | Task | Defect |
| --- | --- | --- |
| C6 | `0231` | Concurrent first commands create several Inboxes, or fail |
| C7 | `bbac` | State import isn't atomic and slows down quadratically |

**C6.** Four parallel `add` commands on an empty store, repeated 12 times: 5 runs made two or three Inboxes, and 6 runs lost at least one `add` to "database is locked". The dogfood log already mentions a duplicate project from this kind of race. The cause of the duplicates is that commands validate *before* opening the write transaction, although [architecture §5.3](architecture.md#53-local-store-sqlite) requires validation inside it. A daemon will make such races common. *Fix:* load, validate and append in one immediate transaction. This also makes "complete and create successor" atomic; today `change` commits them separately (`app.rs:150`). Setting the busy timeout before the WAL pragma in `store.rs:32` is worth trying for the lock errors.

**C7.** Importing 500 tasks took 2.3 s and 1,000 took 10.5 s. After I killed an import partway, the store was partly filled and the retry was refused. Log import already does this correctly in one transaction.

### 5.3 Performance: every write rebuilds everything

`apply_op` ignores its argument. Each commit refolds the whole log and rewrites every view table while holding the write lock.

| Tasks | `next` median | `add` median |
| ---: | ---: | ---: |
| 2,000 | 10 ms | 81 ms |
| 10,000 | 36 ms | 366 ms |
| 20,000 | 75 ms | 740 ms |

The 100 ms target is met at 2,000 tasks with little room. Cost follows the size of the log, which never shrinks. Your real store has 344 ops, so this isn't urgent for local use. Under sync, though, each pulled page would hold the lock this long and delay local commands, which S-12 forbids. Plan incremental application before the daemon (M2-E).

It also means the "incremental equals rebuild" checks compare a full rebuild with itself. They will only become meaningful once application is incremental.

### 5.4 Store changes that sync needs

These are expected gaps, listed so that M2-D includes them:

- **Outbox:** it holds only op IDs. It must store the exact encrypted envelope for retries.
- **First upload:** it must enumerate `ops`, not the outbox, because log import adds no outbox rows.
- **New tables:** quarantined ops, rejected ops, keyring records and enrollment state.
- **Strict decoding:** `Op::from_cbor` accepts trailing bytes. An op whose `device` differs from `hlc.device` is silently changed by storage. Reject both on receipt.
- **Current device:** `local_identity` takes any one row from `device`. Re-enrollment under a new device ID needs an explicit "current" marker.
- **File permissions:** the database is created world-readable (`0644`), and only the parent directory might protect it. Create it as `0600`.

## 6. Documentation

**PRD amendments**

- **S-8** requires *hybrid* post-quantum key establishment. The spec uses a pre-shared 256-bit secret instead, which is sound for one person's devices. Amend S-8 to allow it, so the deviation is yours and not the spec's.
- **AC-29** prints a warning on every command while sync fails. Read literally, that includes every command on a plane. Exclude being offline.
- **§6.4** should say what completing a recurring task *early* does. Completing Friday's weekly task on Tuesday creates another one due the same Friday. That follows the documented rule, but looks wrong to a user. Consider scheduling after the later of the completion date and the due date. *Done 2026-12-15.*

**Out of date or inconsistent**

- Architecture §8.2–8.3 still uses `AccountId` as the relay account; ADR 0004 replaced it.
- Architecture is marked "Not approved", while the implementation plan calls it the accepted baseline. The plan also says "No ADRs exist yet"; there are four.
- Architecture §4.1 says dependency rules are enforced in CI. `deny.toml` has no such rule. Add one when `tracker-server` is created.
- `export-schema.json` describes projects, tasks and ops only as arrays. AC-19 promises a documented format, so define the items.
- The Phase A self-review covers cryptographic failure classes well. It has no rows for recovery, forward compatibility or identity on joining, which is where this review found the gaps. Add them.

## 7. Recommended order

1. Decide the seven questions in §2.
2. Amend both specs, ADR 0004, the PRD and the test vector. Accept them together.
3. Fix C1–C5, each with a regression test that checks the outcome as well as convergence. Add a multi-device recurrence scenario to the property tests.
4. Fix C6 and C7 by moving validation into the write transaction.
5. Build `tracker-proto` and `tracker-crypto` with shared vectors, then the server, then the client.
6. Make view updates incremental before starting the daemon.

## 8. How this was checked

- **Run:** `just ci`; the scale test at three sizes on the owner's Mac; an independent derivation check; five fold and decoding tests; CLI tests on isolated stores. The real store was opened read-only for an op count, and through `tracker` to record the seven bugs.
- **By reading only:** the specification findings, the label and create cases of C4, and the items in §5.4 except strict decoding and file permissions.
- **Not checked:** the audit reports and Atuin sources cited by the specs, Keychain behavior, and the competitor claims in the brief.

# Tracker personal sync wire protocol, v1

Status: **accepted by the owner 2026-12-15**, as amended after the
[architecture review](m2-architecture-review.md). See the [encryption specification](sync-encryption.md)
for byte frames, keys and trust assumptions. V1 handles one person's devices;
there is no email verification, server-side merge or telemetry.
[Sharing](#sharing) is an addition to v1, **accepted by the owner 2026-12-21**.
It changes no object and no rule for a project that is not shared;
for a shared project it replaces one push rule, on both routes that reach it.

## Transport and types

Use HTTPS with certificate and hostname verification against the configured
relay origin. Clients do not follow redirects or fall back to HTTP, a different
origin, or an older version. Trust the certificate authorities that the operating
system trusts, so self-hosters can install a private one. Secure local test transports can exercise the same
contract in process. Routes are under `/v1`; incompatible changes require a new
major version. Every envelope also has `v: 1`; reject unknown versions before
using any record. HTTP requests with bodies and all protocol responses use
`application/json` (UTF-8). Both sides reject duplicate keys, missing required
fields, invalid types, and trailing input. The relay also rejects request fields
not defined for this version. Clients ignore undefined **response** fields, so a
relay can add information within v1; a client must never need such a field for
safety. Fields inside an `Envelope` are the exception: both sides reject unknown
ones. The signed and encrypted byte frames are always strict.

All byte strings use canonical, unpadded [RFC 4648 §5 base64url](https://www.rfc-editor.org/rfc/rfc4648#section-5),
including path IDs. The same decoded bytes must have exactly one wire encoding
(no whitespace, padding, or nonzero pad bits). Lengths below are decoded byte
lengths. Sequence numbers, cursors, and stream heads are canonical decimal
strings in `0..=9223372036854775807`, with no sign or leading zero except `"0"`.
String encoding avoids loss on clients whose JSON numbers are IEEE doubles.
`v`, `key_epoch`, `expires_in` (seconds) and page `limit` are integers.

| Object | JSON fields |
| --- | --- |
| `Envelope` | `v`, `stream` (32), `op_id` (32), `key_epoch` (u32), `device` (16), `ciphertext` (at least 40), `sig` (64) |
| `Device` | `device_id` (16), `device_key` (Ed25519 public key, 32), `certificate` (account signature, 64) |
| `DeviceList` | `devices` (array of `Device`), `next_after` (16 or `null`) |
| `ChallengeRequest` | `action` (`create`, `join`, or `session`), `account_id` (32), `device_id` (16), `device_key` (32) |
| `ChallengeResponse` | `challenge` (32), `expires_in` |
| `CreateAccount` | `challenge` (32), `proof` (64), `account_key` (Ed25519 public key, 32), `certificate` (64), optional `invite_code` (32) |
| `JoinDevice` | `challenge` (32), `proof` (64), `certificate` (64) |
| `SessionRequest` | `challenge` (32), `proof` (64) |
| `Account` | `account_id` (32), `keyring_stream` (32) |
| `Session` | `token` (32), `expires_in` |
| `Info` | `versions` (array of integers), `invite_required` (boolean), `max_ciphertext_bytes`, `max_batch_envelopes`, `max_batch_bytes` (integers); [sharing](#objects) adds `sharing`, and [removal](#objects-for-removal) adds `removal` and `max_cut_digests` |
| `Stream` | `id` (32), `head`, `head_op` (32, or `null` when `head` is `"0"`), `kind` (`keyring` or `project`) |
| `StreamList` | `streams` (array of `Stream`), `next_after` (32 or `null`) |
| `Push` | `envelopes` (nonempty array of `Envelope`; exactly one for a keyring push), `if_head` (required only for a keyring push, forbidden otherwise) |
| `PushResult` | `entries` (array of `Entry`, one per pushed envelope, in request order) |
| `Entry` | `seq` (positive sequence), `envelope` (`Envelope`) |
| `Pull` | `head`, `entries` (array of `Entry`) |
| `Error` | `code` (see below), optional `index` (position of the offending envelope in a push); no backend text or echoed values |

## Enrollment and sessions

| Method and path | Request → success response | Authorization |
| --- | --- | --- |
| `GET /v1/info` | → `200 Info` | IP-limited, no bearer |
| `POST /v1/challenges` | `ChallengeRequest` → `200 ChallengeResponse` | IP-limited, no bearer |
| `POST /v1/accounts` | `CreateAccount` → `200 Account` | `create` proof plus valid device certificate and invite if required |
| `POST /v1/devices` | `JoinDevice` → `200 Account` | `join` proof plus valid device certificate |
| `POST /v1/sessions` | `SessionRequest` → `200 Session` | `session` proof for enrolled device |
| `GET /v1/devices/{device_id}` | → `200 Device` | bearer for the device's account |
| `GET /v1/devices?after=ID&limit=N` | → `200 DeviceList`, ordered by decoded device ID; pagination as for streams | bearer for the devices' account |

`Info` is advisory: it lets a client size batches and explain a limit before
failing. It is not authenticated and never selects an older version or weaker
behavior.

The device list lets a user notice a device they did not enroll. The client
verifies every certificate and reports an invalid one as a relay fault. A relay
can omit a device, so a clean list is not proof. It cannot invent one, because it
cannot sign a certificate. This table cannot remove a device: a device is
removed with the account's signed device list of
[Removing a device](#removing-a-device), which is a separate object.

The server generates a fresh 32-byte CSPRNG challenge, persists the original
request and expiry (60 seconds), and returns the same response shape even if
an account or device is unknown. Do not let the request change the relay's
configured public origin. The client uses its own configured origin and
original request to sign this proof, not fields returned by the relay:

```
Ed25519(device_seed, "tracker/v1/auth-proof" || action[1]
                     || origin_len_be[2] || origin[origin_len]
                     || account_id[32] || device_id[16] || device_key[32]
                     || challenge[32])
```

`action` is `01`, `02`, or `03` (one binary byte for create, join, or session).
`origin` is the ASCII HTTPS origin: lowercase scheme and canonical ASCII host
(IDNA ASCII for domain names), URL-serialized IP literal if used, explicit port
only if not 443, no userinfo, path, trailing slash, query or fragment. The
deployment config supplies this value, including behind a TLS proxy. Cap it at
512 bytes. Origin and nonce bind the proof to this service and attempt;
operation and key binding prevent reusing it for another purpose or device.

Verify expiry, expected action and the strict device signature from the
outstanding challenge. For create, verify `SHA256(account_key) == account_id`,
then verify the account-signed device certificate. In a single transaction,
consume the challenge, validate/redeem a required invite, create the account
and first device, and create the empty keyring stream. Self-host invite
checking is off by default; hosted deployments enable it. Invites are random,
single-use, stored by SHA-256 digest, and never returned or logged. A client
must verify that the account and keyring IDs in an enrollment response match
the IDs it derived locally.
Create with a *fresh* challenge is idempotent for a matching account key and
original first device/key/certificate and does not spend another invite. A
conflicting existing account is not overwritten. A join requires an existing
account, verifies the certificate under its pinned account key and requires
the device key to match the proof; retrying the exact registration with a fresh
challenge is safe. A device ID cannot be rebound to a different key. An expired
or consumed challenge never authorizes a request, even on retry. Expire unused
challenges and bound outstanding challenges per IP.

For session issuance, verify the challenge tuple matches an enrolled key.
Consume a successful challenge atomically with registration or token issuance
so concurrent submissions cannot both succeed. Issue a 32-byte random bearer
token with a 15-minute expiry; persist only its SHA-256 digest, device binding
and expiry. Use `Authorization: Bearer <token>`; never send the token in a URL.
Renew by a fresh challenge, not by reusing a proof. A missing, expired or
invalid token is unauthorized. Set `Cache-Control: no-store` on protocol
responses; do not log credentials, proofs, or request bodies.

## Streams and sequences

| Method and path | Request → success response |
| --- | --- |
| `GET /v1/streams?after=ID&limit=N` | Optional `after` (32-byte ID, exclusive), `limit` (default 100, max 256) → `200 StreamList`, ordered lexicographically by decoded ID; `next_after` is the last returned ID if more entries exist, else `null` |
| `GET /v1/streams/{id}?after=N&after_op=ID&limit=N` | Required `after` (cursor; `"0"` initially); `after_op` (32-byte wire op ID of the entry at `after`), required unless `after` is `"0"`, then forbidden; optional `limit` (default 100, max 256) → `200 Pull` |
| `POST /v1/streams/{id}/ops` | `Push` → `200 PushResult` (original committed entries, even on retry) |

All stream operations require a bearer for the owning account. The relay scopes
storage lookups to `(account_id, stream)`; a stream outside that scope is
indistinguishable from a nonexistent stream. The project stream is created
lazily on its first successful push. The keyring is created at enrollment and
has one well-known ID for that account. The relay does not use the encrypted
keyring contents for access control or discover project metadata from them.
Clients use the verified keyring, not relay stream discovery, as the authority
for which project streams they may apply. A project known from the keyring may
legitimately have no relay stream until its first op is uploaded. Treat a
missing stream as an empty project only before any entry has been committed
for it; a missing keyring or previously committed stream is an error.

A project push carries up to `max_batch_envelopes` (at least 1, default 256).
It is all or nothing: one invalid envelope rejects the whole batch and is named
by `index`, and no new entry is stored. A batch may mix new and already committed
envelopes. Reject two envelopes with the same op ID in one batch. New entries get
consecutive sequences in request order.

On push, require for every envelope path and envelope stream equality, matching
signer and bearer device, an enrolled key, a valid signature, and epoch 0 only for the keyring
(positive epoch otherwise). Check `(account, stream, op_id)` for an existing
record before comparing heads or charging append quotas. The existing entry
wins; never replace it. Device retries persist and resend the exact envelope.
An independently encrypted copy of the same op (e.g. an imported history) can
receive an existing envelope from a different device. Before acknowledging its
outbox op, the client verifies the returned entry and, if it differs, decrypts
it and compares the immutable op. The relay cannot make that comparison itself.
On a mismatch, follow the conflict rule in
[records that cannot be applied](sync-encryption.md#records-that-cannot-be-applied).

For a new keyring entry, compare `if_head` with the current stream head. If
unequal, return `409 head_changed`. Refresh and verify the keyring before
retrying or choosing a different proposal. The client must not use a proposal
until it has pulled and committed the matching keyring record. A returned
existing record for the same random keyring ID must be the same authenticated
logical record, else error.

New entries get sequence `head + 1`, starting at 1. Append the batch and update the
head and quota counters in one DB transaction; there are no holes on rollback.
Use a database lock or transactional write serialization, plus unique
constraints on both sequence and op ID within the stream. No process-local
counter can allocate sequences or enforce account quotas. Sequence exhaustion
fails without mutation. A pull observes a consistent snapshot of `head` and
entries. Reject `after > head`, or an `after_op` that is not the op ID stored at
`after`, with `409 invalid_cursor`; otherwise return a contiguous nonempty prefix
starting at `after + 1` when `after < head`, subject to the page count and byte
limits. It is empty only if `after == head`. Request the next page after the
last **committed** entry, not after `head`.

A client verifies the device certificate, envelope and opaque ID as specified
in the encryption spec, and checks the expected contiguous sequence. It commits the accepted op, fold/view,
and cursor together in a local transaction. An authenticated op more than 24 h
ahead of local time can advance the cursor only with a durable quarantine entry
in that transaction; it does not advance the local HLC or affect the view
until released by time or explicit acceptance. Quarantine must survive restart.

Explicit acceptance applies the op on this device only and still does not advance
the local HLC. Otherwise one bad clock would spread, and other devices would
quarantine this device's later ops too. The local clock must therefore ignore
accepted ops that are still in the future. A local change to a field, or to a
task, whose current value carries such a future timestamp could never win. Reject
that command as a conflict and name the reason; never store a change that the
fold would discard. Release by time advances the HLC as for any other op.
Entries that are not authentic do not advance the cursor. Authentic entries that
cannot be applied advance it only with a durable rejected entry in the same
transaction ([classes](sync-encryption.md#records-that-cannot-be-applied)).
Missing keys trigger a keyring pull first. Relay-assigned sequence is never used to choose a conflict winner.

## Relay restore and repair

A relay restored from a backup can lose entries that clients have already
acknowledged. New pushes may then reuse those sequence numbers, so a cursor
alone does not reveal the loss. Clients compare the listed `head` and `head_op`
with their last committed entry, and send `after_op` on every pull. A lower head,
or a different op ID at the same position, stops sync for that stream and tells
the user to run `tracker sync repair`. Clients never repair on their own. These
checks detect an honest relay's data loss, not a relay that lies.

`tracker sync repair` holds the store's sync lock and:

1. Re-registers the device if the relay no longer knows it, using the stored
   certificate and pinned account key. If the account itself is missing, it
   creates it again. This can need an invite code, but not the phrase.
2. Pulls the keyring from sequence 0 and verifies it against local records.
   Known records missing from the relay are sealed and signed again by this
   device, with the same record ID and plaintext, and appended in their original
   order. A conflicting mapping stops the repair.
3. Pulls every project stream from 0. Entries already in the local log are
   no-ops.
4. Pushes every op in the local log that the relay did not return, not only
   those in the outbox.

Each step is idempotent, so an interrupted repair can be run again. Local
history is never deleted. Data that no remaining device holds cannot be restored.

`tracker sync repair --relay <origin>` runs the same steps against a different
relay and switches to it only after they succeed. This is the only way to
repoint an enrolled store.

## Limits and failures

Bound request bytes before parsing or decoding, ciphertext and batch sizes,
challenge creation and request rate per IP, and persisted bytes and new ops per
account. Only trust forwarded client IP information from a configured trusted
proxy. IP throttling includes duplicate requests; quota charges for stored
bytes and new ops are on successful append only. An oversized historical op
must stay in the outbox with an actionable error indicating the relay limit;
never silently truncate or drop it. Operators can raise the configurable
single-op limit to admit existing history. Pull byte limits must still allow
returning one committed entry, even if upload limits were lowered since append.

| HTTP status | `code` | Treatment |
| --- | --- | --- |
| `400` | `invalid_request`, `unsupported_version` | Fix input or upgrade; no downgrade retry |
| `401` | `invalid_proof`, `invalid_token` | Start a new challenge once, or surface the error |
| `403` | `invalid_invite`, `invalid_envelope`, `quota_exceeded` | Surface the problem; keep local pending records |
| `404` | `not_found` | Missing or out-of-scope resource; absent project stream can be empty as above |
| `409` | `identity_conflict`, `head_changed`, `invalid_cursor`, `sequence_exhausted` | Only `head_changed` triggers a keyring refresh and conditional retry. `invalid_cursor` stops the stream and suggests `sync repair`; never reset a cursor silently |
| `413` | `too_large` | Split the batch. If a single op is too large, retain it and adjust relay limits |
| `429` | `rate_limited` | Respect `Retry-After` (seconds) and back off |
| `503` | `unavailable` | Retry with bounded backoff and jitter |

On a timeout or lost response, write outcome may be unknown. Retry push by
stored envelope ID; retry enrollment/session with a fresh challenge and the
same local enrollment intent. No ordinary local command waits on these calls.

The daemon syncs when it starts, after a local change, when the network returns,
and otherwise polls every `sync_poll`, a duration from `15s` to `1d`
(default `5m`; older configs call it `sync_poll_seconds`, in seconds).
When sync is never enabled or disabled, do not resolve hosts or open sockets.
During enable, enrollment calls are explicitly authorized by that command;
background work cannot run until it has an enabled account. Re-enable the same
relay/account without deleting the outbox, keys or cursors. Do not repoint an
existing enabled store to a different account or relay implicitly; see
[repair](#relay-restore-and-repair) for the explicit command.

A client that cannot reach the network is offline, which is normal and not a
sync failure. DNS failures, refused connections and timeouts count as offline.
Certificate errors, rejected credentials, quota errors, invalid records and
repeated `5xx` responses are failures and trigger the warning in AC-29. Being
offline for seven days with changes pending also triggers it.

Automated acceptance tests cover invalid, expired and replayed proofs,
invalid invites, bearer scope, concurrent appends, wrong cursors, interrupted
push/pull, keyring compare-and-append, mixed and rejected batches,
a relay restored below and then past a client's cursor, repair after entry and
account loss, moving to a new relay, unknown response fields, and database dumps from a seeded
scenario containing no task or project plaintext (AC-27).

## Sharing

Status: **accepted by the owner 2026-12-21**. It adds
routes and objects to `/v1` for Phase 1 of the
[sharing design](2026-12-21-sharing-design.md). The
[encryption specification](sync-encryption.md#sharing) has the byte frames and
the client's checks. A relay that does not support sharing answers these routes
with `404 not_found`, and a client finds out first from `Info`.

The relay verifies signatures over the public frames with the encoders in
`tracker-proto`. It never holds an encryption private key, a shared secret or a
content key, and gains no dependency beyond `tracker-proto`.

### Objects

`Info` gains `sharing` (boolean). A client treats an absent field as `false`,
fails sharing commands with a message that the relay must be upgraded, and
sends no sharing request.

| Object | JSON fields |
| --- | --- |
| `KeyBundle` | `account_id` (32), `account_key` (32), `person_id` (16), `keys` (array of 1 to 8 `BundleKey`, in ascending order of `alg`, each `alg` once), `device` (`Device`), `sig` (64) |
| `BundleKey` | `alg` (integer, 1 to 255), `kem_public` (1216 for `alg` 1; 1 to 4096 for another) |
| `RosterEntry` | `v`, `owner` (32), `stream` (32, the project stream), `index` (positive sequence), `prev` (32), `device` (16), `record` (1 to 256), `sig` (64) |
| `RosterPush` | `entry` (`RosterEntry`), `if_head`, `returned` (optional boolean; absent means `false`; see [roster checks for removal](#roster-checks-for-removal)) |
| `RosterPull` | `head`, `entries` (array of `RosterEntry`) |
| `Invitation` | `v`, `id` (32), `from` (32), `to` (32), `stream` (32), `alg` (integer), `device` (16), `kem_ct` (1120 for `alg` 1; 1 to 4096 for another), `ciphertext` (at least 40), `sig` (64) |
| `Mailbox` | `invitations` (array of `Invitation`), `next_after` (32 or `null`) |
| `DeviceRecord` | `device` (`Device`) |

Both sides reject unknown fields in `KeyBundle`, `BundleKey`, `RosterEntry` and
`Invitation`, as for `Envelope`.

### Access

Two accounts are **co-members** when one roster lists both, counting the owner.
In the table, "member" includes the owner.

| Method and path | Request → success response | Authorization |
| --- | --- | --- |
| `PUT /v1/keys` | `KeyBundle` → `200 KeyBundle` | Bearer of that account; `device` is the bearer's device |
| `GET /v1/accounts/{account}/keys` | → `200 KeyBundle` | Any bearer |
| `GET /v1/accounts/{account}/devices/{device}` | → `200 Device` | Bearer of the account or of a co-member; or of an account that a roster owned by `account` has ever listed |
| `POST /v1/accounts/{account}/devices` | `DeviceRecord` → `200 Device` | Bearer of the account or of a co-member |
| `GET /v1/accounts/{owner}/streams/{id}?after=N&after_op=ID&limit=N` | → `200 Pull`, as for the owner's own route | Bearer of a member of that project |
| `POST /v1/accounts/{owner}/streams/{id}/ops` | `Push` → `200 PushResult` | Bearer of a member of that project |
| `GET /v1/accounts/{owner}/streams/{id}/roster?after=N&limit=N` | → `200 RosterPull` | Bearer of a member of that project |
| `POST /v1/accounts/{owner}/streams/{id}/roster` | `RosterPush` → `200 RosterEntry` | Bearer of `owner`, or of an account that the roster lists or that the entry adds |
| `POST /v1/accounts/{account}/mailbox` | `Invitation` → `200 Invitation` | Bearer of `from`, which owns a roster for `stream` that lists `account` |
| `GET /v1/mailbox?after=ID&limit=N` | → `200 Mailbox`, ordered by decoded `id` | Bearer; own mailbox |
| `DELETE /v1/mailbox/{id}` | → `200 {}` | Bearer; own mailbox |

`{id}` is always the project stream; a roster has no ID of its own. The
existing `/v1/streams/{id}` routes remain and mean the bearer's own account.
`GET /v1/streams` is unchanged and lists only the bearer's own streams, so a
member learns a shared stream's head from `Pull.head` and checks continuity with
`after_op`.

A resource that the bearer may not access is `404 not_found`, indistinguishable
from one that does not exist. This includes a project the bearer is not a member
of, its roster, and a device of an account that is not a co-member. The one
exception is the key bundle: any account on the relay may fetch the bundle of an account
ID it already knows, because an invitation starts there. Account IDs are 256-bit
values that cannot be guessed or listed.

### Key bundles

Verify the bundle's chain as the encryption specification orders: `account_key`
is the stored key of the bearer's account, `device` is the bearer's enrolled
device, and `sig` verifies. Check the form of `keys` and the length of a key
whose `alg` the relay knows; the relay does not otherwise interpret a key, and
stores one of an `alg` it does not know. A bundle with no key of an `alg`
the relay knows, and one that fails any check here, is `400 invalid_request`;
the relay's log has the reason.

Store one bundle per account. A bundle only grows, as the encryption
specification [defines](sync-encryption.md#account-encryption-key-and-key-bundle).
([Key bundles, Stage 2](#key-bundles-stage-2), part of Stage 2 of device
removal and specified and not built, lets a
bundle of a higher generation replace it.)
A put, from any device of the account:

| The bundle put | Result |
| --- | --- |
| Is the first, or extends the stored one | Stored; `200` with it |
| Is the same as the stored one, or the stored one extends it | Nothing changes; `200` with the stored one |
| Anything else: another person ID, or another key for an `alg` | `409 identity_conflict` |

A bundle counts against the account's stored bytes. An account with no bundle
answers `404 not_found`.

### Roster

On `POST`, in one transaction: if the entry is byte-identical to the stored one
at its index, return it and change nothing. Otherwise require `entry.owner` and
`entry.stream` to equal the path; the stream not to be the owner's keyring
stream; `index == head + 1`; `prev` to be the hash of the stored head entry, or
zero at index 1; a valid signature by an enrolled device of `owner`; a known
record type that meets the conditions in the encryption specification
([roster](sync-encryption.md#roster), and for `03` and `04`
[roster records](sync-encryption.md#roster-records)); and `if_head` equal
to the current head, else `409 head_changed`. An unknown record type is
`400 unsupported_version`, as is a version other than 1; every other failure
is `400 invalid_request`. Check `if_head` before the entry's own index, so that
the loser of a race is told to refresh. Append the entry and update the
membership and the roster epoch that the relay derives from it.

An entry proves itself, since an owner's device signed it and it names its place
in the chain. So the bearer need not be the owner: any account that the roster
lists or has listed, or that the entry adds, may append the next entry. An account that is
not yet listed is in scope only when its entry verifies or equals the stored
one; otherwise it is answered as for a missing roster. This lets a member
return entries that a restored relay has lost, and keeps an owner's device with
a shorter stored copy from starting a different chain.

A roster may be created before its project stream has an entry. A pull returns
a contiguous prefix after `after`, as for streams. Entries are never deleted or
replaced. Roster entries count against the owner's stored bytes.

### Shared project streams

A project with a roster is shared. For a push to it, through either the owner's
own route or the owner-addressed one, in place of "matching signer and bearer
device":

- the bearer's account is a current member;
- for each envelope, `device` names an enrolled device, of some account the
  roster has listed, whose key verifies the signature. The relay tries the
  enrolled devices with that ID among those accounts;
- `key_epoch` lies within one of that account's membership ranges and is not
  above the roster epoch, else `403 invalid_envelope`. If several accounts
  have such a device, their ranges together apply; clients decide the signer.
  An epoch that a removal closed takes only what its cut lists
  ([epoch checks on a push](#epoch-checks-on-a-push)).

So a member can return another member's envelope unchanged, which repair needs,
and nobody can upload an envelope that no member's device signed. All other push
rules hold, including idempotency by `(owner, stream, op_id)`.

Stored bytes are charged to the owner's quota, and each shared project also has
its own byte limit, configurable and below the account quota, so that a member
cannot use up the owner's storage for other projects. The limit on new ops per
time window is charged to the bearer's account. When either byte limit is
reached, the pusher receives `403 quota_exceeded` and keeps the ops in its
outbox.

Idempotency is unchanged: the first envelope stored for an op ID stays. After a
relay has lost data, a member could therefore upload a different op under the ID
of another person's lost op before it is returned. Clients detect and report
this ([displaced op](sync-encryption.md#kept-envelopes-and-repair)); it is an
accepted limit of this version.

### Devices of other accounts

A device certificate is signed by the account key, so it proves itself.
`POST /v1/accounts/{account}/devices` registers a device from its record with no
challenge: the account must exist, the certificate must verify under its stored
key, and a device ID already bound to a different key is
`409 identity_conflict`. So is a device key that is already enrolled under
another account; this only narrows what a hostile member can set up, and clients
do not rely on it. Each account has a limit on enrolled devices and on
registrations per time window. This grants nothing, because a session still needs a
proof by the device key. It exists so that repair can return envelopes signed by
devices that a restored relay has forgotten.

### Mailbox

On `POST`: `to` equals the path account; `from` is the bearer's account and
`device` its device; `from` owns a roster for `stream` that lists `to`; the
signature verifies; sizes are within limits. The relay keeps at most one
invitation for each `(from, stream, to)`: a new one replaces the old. Identity is
`(from, to, stream, id)`: posting the stored invitation again returns it, and an
`id` that equals another sender's never matches. Posting an invitation that was
replaced or deleted stores it again, so a client posts a persisted invitation
only until it has seen the invitee's first `member.set`. Invitations count against the
sender's stored bytes. `DELETE` of an unknown `id` succeeds.

### Repair with shared projects

`tracker sync repair` proceeds stream by stream. A stream that cannot be
repaired is reported and skipped, and the others continue; the command exits
non-zero if any was skipped. After the steps for the device's own account:

1. **Owner, and members the relay still lists.** For each shared project whose
   owning account exists on the relay, pull the roster from 0 and compare it
   with the verified entries, entry by entry; a relay entry that differs from a
   verified one stops that project. Append the verified entries that the relay
   lacks, unchanged and in order, with the compare-and-append condition, after
   registering the owner's devices that signed them from their stored records.
   Whoever holds the longest chain restores it, so an owner's device with fewer
   entries cannot fork it. A member may register the owner's devices only while
   the relay's roster lists it, and may append only while that roster lists it
   or when the next entry is the one that adds it ([Access](#access)). So if the
   relay lost the roster up to the member's own entry, lost it entirely, or
   forgot an owner's device that signed the entries, the member restores
   nothing: it reports that the project waits for its owner's repair, and skips
   it. Once the owner's repair has run, the member's repair restores the rest.
2. **Owner and members.** For each shared project whose roster and owning
   account exist on the relay: register the devices of co-members whose
   envelopes the device holds and that the relay has forgotten; pull the stream
   from 0; push every kept envelope that the relay did not return, and, on the
   owner's devices only, seal and push the account's own ops that have no kept
   envelope.
3. **Member whose project is missing.** If the owning account is not on the
   relay, or step 1 leaves a member nothing it may restore, report that the
   project waits for its owner's repair, and skip it. A member's account that the relay has lost is created again by that
   member's own repair; until then others skip its envelopes and report them.

Every account's repair publishes its key bundle again if the relay has none, and
the owner's repair posts pending invitations again. Only the device that sealed an invitation posts
it again, since the relay requires the invitation's `device` to be the bearer's;
an invitation the invitee declined comes back this way, because the sender
cannot read the invitee's mailbox. Every step is idempotent, so the people involved can run
repair in any order and again. `tracker sync repair --relay` is refused, before any request, while
the store holds a shared project; the message names the projects.

### Removing a member

Status: **accepted 2026-12-23, and built.**
It adds objects and routes for Phase 2a of sharing. The
[encryption specification](sync-encryption.md#removing-a-member) has the byte
frames and the client's checks, and
[ADR 0019](adr/0019-signed-cut-with-a-manifest-of-envelope-digests.md) the
reason for the cut manifest. Where this section changes an earlier one, it
says so, and the earlier one points here.

#### Objects for removal

`Info` gains `removal` (boolean; absent means false) and `max_cut_digests` (integer; sent when `removal` is true, never `null`). A client
treats an absent `removal` as `false` and refuses to remove a member on such a
relay, before any request, since the relay would not enforce it.

| Object | JSON fields |
| --- | --- |
| `KeyUpdate` | `v`, `id` (32), `from` (32), `to` (32), `stream` (32), `epoch` (positive integer), `alg` (integer), `kem_key` (32), `device` (16), `kem_ct` (1120 for `alg` 1; 1 to 4096 for another), `ciphertext` (at least 40), `sig` (64) |
| `KeyUpdates` | `updates` (array of `KeyUpdate`), `next_after` (32 or `null`) |
| `CutManifest` | `v`, `owner` (32), `stream` (32), `epoch` (positive integer), `digests` (array of 32-byte values, ascending, no repeats, at most `max_cut_digests`) |
| `CutPage` | `epoch`, `count` (the manifest's number of digests), `digests` (array of 32-byte values), `next_after` (the number of digests returned so far, to pass as `after`, or `null` at the end) |

Both sides reject unknown fields in `KeyUpdate` and `CutManifest`. Key updates
have their own routes and are never returned by `GET /v1/mailbox`, so a client
of the earlier version sees nothing it cannot parse.

#### Access after a removal

A **current member** of a project is an account whose membership the roster
has not closed; the owner always is. In the earlier sections, "member" now
means current member, except where this section says otherwise.

| Method and path | Request → success response | Authorization |
| --- | --- | --- |
| `POST /v1/accounts/{account}/key-updates` | `KeyUpdate` → `200 KeyUpdate` | Bearer of `from`, which owns a roster for `stream` that lists `account` as a current member |
| `GET /v1/key-updates?after=ID&limit=N` | → `200 KeyUpdates`, ordered by decoded `id` | Bearer; own key updates |
| `DELETE /v1/key-updates/{id}` | → `200 {}` | Bearer; own key updates |
| `PUT /v1/accounts/{owner}/streams/{id}/cuts/{epoch}` | `CutManifest` → `200 {}` | Bearer of `owner`; or of a current member, when the roster holds the `04` for `epoch`. To a current member before then, `404 not_found` |
| `GET /v1/accounts/{owner}/streams/{id}/cuts/{epoch}?after=N&limit=N` | Required `after` (a count, `0` initially), optional `limit` (1 to 16384, default 16384) → `200 CutPage` | Bearer of a current member |

`{epoch}` is a positive decimal number.

Changes to the existing routes:

- **Roster, read.** Any account that the roster has ever listed may read it,
  so a removed member's device can verify its own removal.
- **Roster, append.** "An account that the roster lists" includes accounts it
  listed and removed. An entry proves itself, so this grants nothing, and
  repair by any holder of the chain keeps working.
- **Stream, mailbox and manifests.** A removed account is answered as a
  non-member: `404 not_found`.
- **Devices of other accounts.** For a lookup and for a registration, the
  bearer must be a current member of a roster that has ever listed the account
  in the path. A new member can then verify what a removed member wrote
  before the removal, and repair can return it. In addition, an account
  that a roster has ever listed may look up, but not register, the devices
  of that roster's owner, and of no other account. A removed member's
  device needs them to verify the owner's signatures on its own removal,
  which a device it has not met before may have signed.

#### Roster checks for removal

On `POST`, in addition to the checks above:

- While a closed epoch has no cut, the entry must be its `04`.
- A `03` names a current member that is not the owner, and its `new_epoch` is
  the roster epoch + 1. In the same transaction the relay closes that
  account's membership, raises the roster epoch, and deletes the invitations
  and key updates it holds for that account and stream.
- A `04` names the roster epoch − 1. A manifest must be stored for that epoch
  whose count and hash equal the record's, and every envelope of that epoch
  that the stream holds must be in it. If no manifest is stored, if its count
  or hash differs, or if the stream holds an envelope it lacks, answer
  `409 head_changed`: the owner's device puts the manifest, or pulls and
  builds it again. The relay checks this in the transaction that appends the
  `04`, so no push or manifest put falls between.

  With `returned` true in the `RosterPush`, the relay does not require that
  every envelope of that epoch is in the manifest; the manifest must still be
  stored and equal the record. [Repair](#repair-with-removals) sets it, for
  a cut that a restored relay lost: the restored relay took the removed
  member for a current one, who may have pushed at that epoch since, and
  without this the relay could never take the cut back. The relay keeps
  those envelopes, as it keeps all history, and every device rejects them,
  because the manifest lacks them. `returned` is `400 invalid_request` with a
  record that is not a cut (`04`) or a
  [device cut](#roster-checks-for-device-removal) (`05`). A device sets it
  only for a record it has verified in the roster and never when it makes a
  cut: there, the `409` is what makes it build the manifest again, so that
  nothing a member sent is left out. The field is not signed and needs no
  authority of its own. The record and the manifest hash in it are signed by
  an owner's device, so whoever sets `returned` wrongly can only finish a cut
  the owner made, with the manifest the owner made.
- A `02` follows the conditions in the encryption specification, which let a
  removed account be added again.

#### Cut manifests

A manifest is stored under `(owner, stream, epoch)`. Before the roster holds
the `04` for that epoch, only the owner may put one, and a later put replaces
it. Once the `04` is stored, the manifest is immutable; a put must then equal
the record's count and hash, which lets any current member return a manifest
that a restored relay lost. After the `04`, a put of the same manifest answers
`200` and changes nothing, and one that differs is `409 identity_conflict`.
The relay bounds the body before parsing. A manifest whose digests are out of
order or repeated, or whose `owner`, `stream` or `epoch` is not the path's, is
`400 invalid_request`; one with more than `max_cut_digests` digests is
`413 too_large`. A manifest counts against the owner's stored bytes.

A relay that lost both a cut and its manifest takes them back only from the
owner: a member's put needs the `04`, and the `04` needs the manifest. So the
owner repairs first, as for a lost roster.

`GET` returns the digests in order, `after` being the number already received.
It serves a stored manifest to current members even before its `04` is
stored. An `after` above the manifest's count is `409 invalid_cursor`; an
epoch with no stored manifest is `404 not_found`.

#### Epoch checks on a push

The epoch check on a push becomes, for each envelope with key epoch `e`:

| Case | Answer |
| --- | --- |
| `e` is the roster epoch | Accepted if `e` lies in a membership range of an account that has an enrolled device with that ID whose key verifies the signature; the widest range applies, as before |
| `e` is closed, and its cut is stored | Accepted only if the envelope's digest is in the manifest and `e` lies in such a range. This is how repair returns history |
| `e` is closed, and its cut is not stored | `403 invalid_envelope` |
| `e` is below the epoch of record `01` | Accepted if `e` lies in such a range: it is from before sharing and needs no cut |
| `e` is above the roster epoch | `403 invalid_envelope`, as before |

The bearer must be a current member in every case. So after a removal record
the old epoch takes nothing new, and after its cut it takes only what the cut
lists.

These checks come before the check for an envelope already stored under the
op ID. So between the removal record and the cut, sending again an envelope
of the closed epoch that the relay already holds is `403 invalid_envelope`;
after the cut, the same push succeeds, since the manifest lists it. If the
roster changes while a push is being stored, the relay checks the push again
against the new roster; if it keeps changing, the answer is `503 unavailable`,
which the client retries.

#### Key updates

On `POST`: `to` equals the path account; `from` is the bearer's account and
`device` its device; the signature verifies; `from` owns a roster for `stream`
that lists `to` as a current member, else `404 not_found`; `epoch` is not
above the roster epoch + 1; sizes are within limits. The other failures are
`400 invalid_request`. The relay keeps at most one key update for each
`(from, stream, to, epoch)`: a new one replaces the old. Posting the stored
one again returns it; an `id` that another of the recipient's key updates
holds is `409 identity_conflict`. Key updates count against the sender's
stored bytes, and a sender has a limit on the key updates waiting for their
recipients (`403 quota_exceeded`). `DELETE` of an unknown `id` succeeds.

An owner's device posts a member's key update for an epoch again, sealing it
anew if another device of the owner sealed the stored one, until it has
verified an envelope at that epoch or a later one signed by that member's
account, or until its verified roster no longer lists that member as a
current member. A `404` does not end it: the verified roster still lists the
member, so the relay has lost their account or roster entry
([Removing](sync-encryption.md#removing)).

The device that sealed a key update may be lost, and the relay's copy with
it. So the owner's repair, on any of the owner's devices, also seals a key
update again from the keyring's keys: for each current member, for each
epoch after the first of that member's current membership range, up to the
roster epoch. It leaves out an epoch when the device has verified an
envelope signed by that member at that epoch or later, and an epoch whose
keyring record `08` names that member. It never seals one to an account
that is not a current member. When the relay refuses a post for its limits,
the device stops, and the rest stay saved for a later sync or repair.

A device that has verified its own removal no longer pulls that roster or
checks it against the relay's head. An invitation back reads it again when
it is accepted.

#### Repair with removals

Repair with shared projects follows what the relay accepts, in this order:

- **Removed member.** A device whose verified roster removed its account
  restores nothing of the project. It reports the project as removed, and
  does not count it as skipped, so it alone does not make repair exit
  non-zero.
- **Roster entries** go back in order (step 1). Before each `04`, the owner's
  device puts the manifest it verified for that cut, since the relay takes a
  `04` only with its manifest stored and only the owner may put one before
  the `04`. Every device posts a `04` that it puts back with `returned`, so
  that envelopes pushed at the closed epoch after the restore do not block
  it. A member's device whose `04` the relay refuses waits for the
  owner's repair.
- **A trailing removal.** A `03` with no cut after it, as when the owner's
  device stopped between steps 4 and 5 of removing, goes back only after the
  device has pushed its kept envelopes of the epoch the `03` closes: from that
  record until the cut, the relay takes none of them. The owner's repair then
  finishes the removal, making the cut from what the relay holds. A member's
  device may return that `03` too, and then reports that the project waits
  for its owner's repair.
- **Manifests.** Once the roster is back, any current member that holds a
  verified manifest the relay lacks puts it, before pushing envelopes.
- **Envelopes** of a closed epoch are pushed like the others (step 2). The
  relay takes those its manifest lists. One it refuses is reported and stays
  on the device.
- **Key updates.** The owner's repair seals and posts key updates again,
  including those that a lost device had saved, as
  above, with pending invitations. One the relay answers with `404` is kept,
  and its recipient is reported as waiting for their own repair.

#### Limits and tests

Bound a key update and a manifest before parsing: this relay reads at most
8 KiB of a key update, and a manifest body large enough for `max_cut_digests`
digests. Limit key update posts and manifest puts per account, and the number
of key updates waiting per sender; the defaults are in
[self-hosting](self-hosting.md#settings).

Add to the acceptance tests: every new route called by the owner, a current
member, a removed member, a non-member and without a bearer; `Info` without
`removal`; a `03` and a `04` with each condition broken, and any other record
while a cut is missing; a `04` with no manifest, with one whose hash or count
differs, and while the stream holds an envelope the manifest lacks, with and
without `returned`; `returned` with another record type; a manifest
replaced before the `04` and refused after it; a manifest over the limit; a
push at a closed epoch with no cut, listed by the cut, and not listed; a push,
pull, mailbox post and device lookup by a removed account; the roster read by
a removed account; invitations and key updates deleted by a `03`; a key update
for a non-member, for an epoch too high, replaced and posted again; repair in
each order after losing the roster, a manifest and envelopes of a closed
epoch; and the database dump of a scenario with a removal containing no
plaintext (AC-27).

### Logs and limits

Bound the size of a key bundle, a roster record and an invitation before parsing.
Limit key bundle fetches, mailbox posts, roster creations and device registrations per
account, and the number of rosters and devices an account may have. A refusal is logged with
shortened IDs, and no log line names both an owner and a member
([relay issues](relay-issues.md)).

### Tests

Add to the acceptance tests: every route above called by the owner, a member, a
non-member and without a bearer; a key bundle put again, extended, shortened
and in conflict, and one with a key of an unknown `alg`; roster races, a wrong index,
`prev`, signer or record, and a replayed entry; a roster entry appended by a member and by a non-member; a roster on
the keyring stream; a push to a shared stream by a non-member, with an
unenrolled signer, below the member's epoch, above the roster epoch, through the
owner's own route, and of another member's envelope; a member reaching the
project's byte limit; a device key registered under a second account and a
registration flood; a mailbox `id` reused by another sender and a replaced
invitation posted again; roster repair by the device with the shorter chain; quota charging to owner and bearer; device registration from
a valid, an invalid and a conflicting record; mailbox posts by a stranger,
replacement and deletion; repair in each order after losing an account, a
roster and stream entries; and the database dump of a shared scenario
containing no task, project or display-name plaintext (AC-27).

## Removing a device

Status: **accepted 2026-12-24. Stage 1 is built; Stage 2 is not.** It adds objects
and routes for the
[encryption specification's section](sync-encryption.md#removing-a-device),
which has the byte frames, the client's checks and the two stages. The
sections above describe the protocol as it was before device removal. A relay that does not keep device lists
answers these routes with `404 not_found`, and a client finds out first from
`Info`.

The relay verifies device list entries with the encoders in `tracker-proto`,
as it verifies roster entries. It still holds no encryption private key and
no content key.

### Objects for device removal

`Info` gains `device_list` (boolean) for Stage 1 and `rekey` (boolean) for
Stage 2. A client treats an absent field as `false`. It refuses to remove a
device on a relay without `device_list`, and to change the keys on one
without `rekey`, before any request. The limit on a device manifest and on a
device cut manifest is `max_cut_digests`, which a relay also sends whenever
`device_list` is true.

| Object | JSON fields |
| --- | --- |
| `DeviceListEntry` | `v`, `account` (32), `index` (positive sequence), `prev` (32), `record` (1 to 256), `sig` (64) |
| `DeviceListPush` | `entry` (`DeviceListEntry`), `if_head`, `returned` (optional boolean; absent means `false`) |
| `DeviceListPull` | `head`, `entries` (array of `DeviceListEntry`) |
| `DeviceManifest` | `v`, `account` (32), `device` (16), `digests` (array of 32-byte values, ascending, no repeats, at most `max_cut_digests`) |
| `DeviceCutManifest` | `v`, `owner` (32), `stream` (32), `account` (32), `device` (16), `digests` (as above) |
| `DigestPage` | `count` (the manifest's number of digests), `digests` (array of 32-byte values), `next_after` (the number returned so far, or `null` at the end) |

Both sides reject unknown fields in `DeviceListEntry`, `DeviceManifest` and
`DeviceCutManifest`. The existing object `DeviceList`, from `GET /v1/devices`,
is the relay's table of enrolled devices. It is not the device list of this
section, and it does not change.

Stage 2 adds two optional fields to `KeyBundle`, present together or not at
all: `generation` (positive integer) and `replace_sig` (64).

### Routes for device removal

| Method and path | Request → success response | Authorization |
| --- | --- | --- |
| `GET /v1/device-list?after=N&limit=N` | → `200 DeviceListPull`, as a roster pull | Bearer of any enrolled device of the account, including one that is removed, retired or not on the list |
| `POST /v1/device-list` | `DeviceListPush` → `200 DeviceListEntry` | Bearer of an enrolled device of the account that is not removed or retired |
| `GET /v1/accounts/{account}/device-list?after=N&limit=N` | → `200 DeviceListPull` | As for a [device lookup](#access-after-a-removal) of that account |
| `POST /v1/accounts/{account}/device-list` | `DeviceListPush` → `200 DeviceListEntry` | The same accounts. The entry proves itself, which lets a co-member return entries a restored relay lost |
| `PUT /v1/device-list/manifests/{device}` | `DeviceManifest` → `200 {}` | Bearer of a live device of the account |
| `GET /v1/device-list/manifests/{device}?after=N&limit=N` | → `200 DigestPage` | Bearer of a live device of the account |
| `PUT /v1/accounts/{owner}/streams/{id}/device-cuts/{account}/{device}` | `DeviceCutManifest` → `200 {}` | Bearer of `owner`; or of a current member, once the roster holds the `05` |
| `GET /v1/accounts/{owner}/streams/{id}/device-cuts/{account}/{device}?after=N&limit=N` | → `200 DigestPage` | Bearer of a current member |

Paging of a manifest is that of a [cut manifest](#cut-manifests).

### What the relay refuses a device

For an account that has a device list, every route but the two below needs a
bearer of a **live** device. To any other device of the account the answer is
`403 device_removed` when the list removed or retired it, and
`403 device_not_listed` when the list does not hold it. A client never acts
on these codes alone: it reads the list and verifies it.

- `GET /v1/device-list` answers every enrolled device of the account, so a
  removed device can verify its removal and a device that joined can find the
  head.
- `POST /v1/device-list` answers a device that is not on the list, so that it
  can append its own entry.

A session is still issued to any enrolled device. For an account with no
list, nothing changes.

### Device list checks

On `POST`, in one transaction: if the entry is byte-identical to the stored
one at its index, return it and change nothing. Otherwise require
`entry.account` to equal the account; `if_head` to equal the current head,
else `409 head_changed`; `index == head + 1`; `prev` to be the hash of the
stored head entry, or zero at index 1; a signature that verifies under the
key the record's type names; and the record's conditions from the
[encryption specification](sync-encryption.md#the-device-list). An unknown
record type, a `04` on a relay without `rekey`, and a version other than 1
are `400 unsupported_version`; every other failure is `400 invalid_request`.
Entries are never deleted or replaced, and they count against the account's
stored bytes.

- **`01`** enrolls the device if the relay does not know it, with the key the
  record gives. A device ID bound to another key, and a key enrolled under
  another account, are `409 identity_conflict`.
- **`02`** needs a stored device manifest whose count and hash equal the
  record's, and every envelope whose `device` is that device, in every stream
  the account owns, must be in it. Otherwise the answer is `409 head_changed`:
  the device puts the manifest, or pulls and builds it again. In the same
  transaction the relay ends the device's sessions.

  With `returned` true, the relay does not require that every such envelope
  is in the manifest; the manifest must still be stored and equal the record.
  [Repair](#repair-with-device-lists) sets it, for a removal that a restored
  relay lost: the removed device may have pushed since, and without this the
  relay could never take the removal back. The relay keeps those envelopes,
  as it keeps all history, and every device rejects them, because the
  manifest lacks them. `returned` is `400 invalid_request` with any other
  record type. A device sets it only for a `02` it has verified in the list
  and never when it removes a device: there, the `409` is what makes it
  build the manifest again, so that nothing the device sent is left out.
  The field is not signed and needs no authority of its own. The `02` and
  the manifest hash in it are signed by the account key, so a live device
  that sets `returned` wrongly can only finish a removal the account made,
  with the manifest the account made, at the cost of its own account's
  changes that the manifest lacks.
- **`03`** ends the device's sessions in the same transaction.
- **`04`** raises the account's keyring generation.

### Manifests

A device manifest is stored under `(account, device)`. Before the list holds
the `02` for that device, a later put replaces it. Once the `02` is stored it
is immutable: a put must equal the record's count and hash, which lets a
device of the account return one that a restored relay lost. A device cut
manifest is stored under `(owner, stream, account, device)` and follows the
rules of a [cut manifest](#cut-manifests), with the roster's `05` in place of
the `04`. Form, order, the limit and the errors are those of a cut manifest.

### Push checks

**A stream the account owns.** The relay verifies an envelope's signature
with the key the device list gives the device. If the list removed that
device, the envelope is accepted only if its digest is in the device
manifest; otherwise `403 invalid_envelope`. This holds for the keyring, for
a project that is not shared, and for the account's own shared projects. So
between a removal and the owner's device cut, a shared project that the
removing account owns already takes nothing new that the removed device
signed.

**A shared stream.** In [shared project streams](#shared-project-streams),
"an enrolled device of some account the roster has listed" becomes, for an
account with a device list, a device that its list has added, whatever its
state now. An account for which the roster holds a `05` for that device
counts only if the cut's manifest holds the envelope's digest. If no account
counts, the answer is `403 invalid_envelope`. A removal in a member's own
list changes nothing here until the roster holds the `05`.

**The keyring, Stage 2.** A keyring envelope's `key_epoch` is at most the
account's keyring generation, and at least the `key_epoch` of the keyring's
head entry; otherwise `403 invalid_envelope`. Repair appends records in
their first order, so it meets both.

### Roster checks for device removal

On `POST`, in addition to the checks above:

- A `05` names the owner or an account the roster has listed, and the roster
  holds none for that account and device. A device cut manifest must be
  stored whose count and hash equal the record's, and every envelope in the
  stream whose `device` is that device, and whose signature verifies under
  the key that the account's list gives it, must be in it. Otherwise the
  answer is `409 head_changed`. The relay checks this in the transaction that
  appends the record. With `returned` true the relay does not require that
  every such envelope is in the manifest, under the same rules as for a
  [returned `04`](#roster-checks-for-removal): the removed device may have
  pushed to a restored relay before the cut was put back.
- A `06` (Stage 2) names the owner or a current member, a `new_epoch` of the
  roster epoch + 1, and a generation of at least 1 and above that of any
  earlier `06` for the account. The relay raises the roster epoch and closes
  the epoch below, as for a `03`, and changes no membership. From then on
  [epoch checks on a push](#epoch-checks-on-a-push) apply to it as to an
  epoch that a removal closed.

A [key update](#key-updates) post is unchanged: its `epoch` is not above the
roster epoch + 1.

### Key bundles, Stage 2

A bundle with no `generation` has generation 0. For one that carries a
generation, also verify `replace_sig` under the account key. A put:

| The bundle put | Result |
| --- | --- |
| Has a higher generation than the stored one | Stored in its place; `200` with it |
| Has the stored one's generation | As [before](#key-bundles): it may extend the stored one |
| Has a lower generation | Nothing changes; `200` with the stored one |

### Repair with device lists

Before the other steps of [repair](#relay-restore-and-repair), after the
device and the account are registered again:

- **The account's own list** goes back in order, unchanged, with the
  compare-and-append condition. Before each `02`, the device puts the device
  manifest it verified, and it posts the `02` with `returned`, so that
  envelopes the removed device pushed after the restore do not block it. A
  relay entry that differs from a verified one stops the repair.
- **The keyring** follows. Each record is sealed again with the key of its
  own generation, in its first order.
- **Other accounts' lists.** A device returns the entries it has verified of
  the lists of people it shares with, up to the first `02`: that one needs a
  manifest that only its account holds, so it waits for that account's own
  repair.
- **Rosters.** Before each `05`, the owner's device puts the device cut
  manifest it verified, as it does before a `04`, and posts the `05` with
  `returned`. Once the roster is back,
  any current member that holds a verified device cut manifest the relay
  lacks puts it, before pushing envelopes.

Until a device of the account has repaired, a relay that lost a removal
serves the removed device again. Clients go on refusing what it signs, since
they hold the list.

One limit is the same as for a roster. If a new device joins a restored
relay before any existing device has repaired, it can append an entry where
the relay lost one. An existing device then finds an entry that differs from
the one it verified, and stops. So after a relay restore, run repair on an
existing device before joining a new one.

### Limits and tests for device removal

Bound a device list entry and both manifests before parsing. Limit device
list appends and manifest puts per account. The defaults are in
[self-hosting](self-hosting.md#settings).

Add to the acceptance tests: every new route called by a live, a removed, a
retired and an unlisted device of the account, by a co-member, by a
non-member and without a bearer; `Info` without `device_list` and without
`rekey`; each list record with each condition broken, a replayed entry and a
race; a `02` with no manifest, with one whose hash or count differs, and
while a stream holds an envelope it lacks, with and without `returned`;
`returned` with another record type; a manifest replaced before the
`02` and refused after it; every other route refused to a removed, a retired
and an unlisted device; a push of a removed device's envelope into each kind
of stream, listed and not listed, before and after the `05`; a returned `05` while the stream holds an
envelope its manifest lacks; a `05` and a
`06` with each condition broken; a keyring push at a generation that is too
high and one that goes down; a key bundle of a higher, the same and a lower
generation, and one with a wrong signature; repair in each order after
losing a device list, a manifest and a device cut; and the database dump of
a scenario with a removal and a key change containing no plaintext and no
device name (AC-27).

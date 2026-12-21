# Tracker — Relay Issues and What an Operator Needs: Analysis

**Date:** 2026-12-19  
**Status:** Analysis for discussion. Decided (2026-12-19): the relay logs to stderr only, and the platform's standard tools collect and rotate the logs (docker logs, journald, launchd, Fly.io); there is no log file. The proposed defaults below were accepted and implemented (TRK-138), except the periodic summary; [self-hosting](self-hosting.md#logs) documents them. Revisit after the first real debugging session. It informs the relay's logs
(TRK-138), remote log viewing (TRK-139) and account-side debugging (TRK-104).  
**Context:** [wire protocol](sync-wire-protocol.md) (errors, limits, repair),
[encryption specification](sync-encryption.md#threat-model) (what the relay may
see), [self-hosting guide](self-hosting.md).

## Why

The person running a relay has to understand and fix problems without reading
anyone's tasks. Today the relay prints a "listening" line and storage errors,
nothing else. Before deciding what to log, this lists what can go wrong, what
each party sees, and what the operator needs to resolve it. That also shows
which details are sensitive and must be hidden or shortened.

## Who sees what

| Party | Sees |
| --- | --- |
| The user | `tracker sync status`, the `warning: sync ...` line, `sync now` errors with their error code |
| The relay's database | Account, device and stream IDs; device certificates and public keys; entry sizes, key epochs and sequence numbers; creation times; ciphertext; digests of invite codes and session tokens. **No client IP addresses.** |
| The relay's memory | Per-address request counters for rate limiting, forgotten after a minute |
| The operator, today | The database, the startup line, storage errors |

So any log line that records a client address keeps something the relay
otherwise forgets, and a line that records an address with an account links a
person's network to their account.

## Issues with today's relay

Each row: what the user or operator notices, what the relay knows, and how the
problem is resolved. The last column says what a log line would need.

### 1. Startup and configuration

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| A setting missing or invalid (`TRACKER_SERVER_ORIGIN`, `MAX_OP_BYTES` out of range) | The relay exits with `error: ...` (code 2) | Fix the setting; `tracker-server help` lists them | Already printed |
| The listening address is in use, or the port is privileged | The relay exits | Change `TRACKER_SERVER_ADDRESS` or free the port | Already printed |
| The SQLite file cannot be opened (permissions, missing volume) or Postgres refuses the connection | The relay exits | Fix permissions, the volume or the URL | The error, with the database kind and location, never the password |
| The origin does not match what clients use (`relay.internal` vs an IP address) | Every enrollment fails with `invalid_proof`, because proofs are bound to the origin | Set `TRACKER_SERVER_ORIGIN` to the address in clients' `--relay` | A startup line with the effective origin, and each `invalid_proof` with its reason |

### 2. Reaching the relay

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| DNS, firewall, TLS certificate or proxy problems (the M2 runbook hit several) | Clients report the relay offline or a TLS error; **the relay sees nothing** | Fix the network path; test with `curl https://<origin>/v1/info` | Nothing on the relay. A request count over time shows that requests stopped arriving |
| `TRACKER_SERVER_TRUSTED_PROXIES` missing behind a proxy | All clients appear to come from the proxy's address, so one client's traffic rate-limits everyone | Set the proxy's address | A warning when `X-Forwarded-For` arrives from an untrusted peer; rate-limit events with the address limited |
| Plain HTTP used where HTTPS is required | The client refuses before sending | Use `https://`, or a loopback `TRACKER_RELAY_URL` | Nothing on the relay |

### 3. Enrollment and sessions

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| The invite is missing, wrong or used | `sync enable` fails with `invalid_invite` | Issue a code with `tracker-server add-invite` | The event, without the code |
| A proof fails: wrong origin, an expired challenge, a clock far off, a bad certificate | `invalid_proof` | Depends on the reason, which the client is not told | The reason: origin mismatch, expired, signature, certificate |
| A session token expired or the relay lost sessions | `invalid_token`; clients sign in again on their own | None, unless it repeats | The event, at debug level |
| An account or device ID already exists with other keys | `identity_conflict` | Rare; investigate | The event, with the account |

### 4. Syncing

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| A change larger than the relay accepts | The user's `sync now` names the task (TRK-121); the relay never sees it, since clients do not send it | Raise `TRACKER_SERVER_MAX_OP_BYTES` | Nothing on the relay; the user reports it |
| An account exceeds its quota (1 GiB, 100,000 new ops an hour) | `quota_exceeded`; changes wait | Raise the quota, or investigate a runaway client | The event, with the account and which limit |
| A client exceeds the request rate | `rate_limited`; clients back off | Usually none; repeated hits mean abuse or a proxy problem (§2) | The event, with the address limited |
| An envelope fails the signature check (unknown or wrongly enrolled device) | `invalid_envelope` | Re-enroll the device; investigate if unexpected | The event, with the account and device |
| The relay was restored from an older backup | Clients report the relay lost data and suggest `tracker sync repair` (`invalid_cursor`) | Run `tracker sync repair` on each device | The event, with the account and stream, so the operator sees which accounts are affected |
| Two devices change the keyring at once | `head_changed`; clients retry on their own | None | Debug level only |

### 5. Storage

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| The disk is full, SQLite is locked, or Postgres is down | Clients get `unavailable` and retry | Free space, restart, or fix the database | The storage error, without stored data; the request it broke |
| Growth | Disk use rises | Plan capacity; there is no compaction yet | A periodic summary: accounts, streams, entries and bytes |
| Backups | None, until a restore is needed | Back up while stopped, or with `sqlite3 .backup`; clients detect an old copy (§4) | The startup line notes the database; nothing per request |

### 6. Capacity and performance

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| Slow requests, large pulls, many clients | Clients time out or sync slowly | Faster storage, Postgres, more instances | Each request's duration and size |
| Limits set too low or too high | Unnecessary `rate_limited` or `too_large` | Tune the settings | Counts of each error code over time |

### 7. Abuse and security

| Issue | Noticed as | Resolution | Log needs |
| --- | --- | --- | --- |
| Floods, challenge storms, invite guessing, scanning of unknown paths | Rate limits trip; load rises | Block at the network edge; tighten limits | The client address, **in full**, because blocking needs it. This conflicts with privacy (below) |
| Stolen session token | Activity from an unusual address | Sessions expire; the user starts over (user guide, recovery) | Address with account, which is the sensitive pairing |

### 8. Problems on the client that look like relay problems

The relay sees little or nothing of these; the operator needs the user's
`tracker sync status` and `tracker daemon status`.

| Issue | What the user sees |
| --- | --- |
| A device's clock is more than a day ahead | Changes held in quarantine; `sync accept` |
| A device runs an older version (`unsupported_version`) | An error naming the upgrade |
| The daemon is not running or is out of date | `tracker daemon status` (with its version, TRK-136) |
| Local changes wait in the outbox | `sync status` shows pending changes and the last error |

## Issues with upcoming capabilities

| Capability | New issues | Sensitivity |
| --- | --- | --- |
| Hosted relay for other people | Support requests ("my sync fails") need one account's events without others'; abuse at scale | The operator is no longer the user: account and address data become other people's personal data, under a privacy policy |
| Deleting an account (TRK-89) | Proving deletion happened; logs that outlive it | Logs must not keep the deleted account's data longer than the policy says |
| Device names, platform, last seen (TRK-114) | More metadata to show and protect | Device names are user-chosen text, possibly personal; encrypt them or treat them as personal data |
| Plain HTTP on private networks (TRK-117) | Origin mismatches between `http://` and `https://`; HTTP over an unsafe network | Startup line shows the scheme; a warning when it is plain HTTP |
| `tracker relay install` over SSH (simple-sync proposal) | Install, service and upgrade failures on the relay host | Local to the operator |
| Remote logs, `tracker relay log` (TRK-139) | Admin token leaks or guessing; the log endpoint as an attack surface | The admin token is a secret; the endpoint only shows what the logs hold |
| Web UI served by the relay (M5) | Asset delivery, browser clients, cross-origin errors | Browsers send more identifying headers |
| Sharing (M4) | Membership and authorization failures across accounts; key distribution | Logs could reveal who shares with whom; record the decision, not the relationship |
| Email for invites (OPEN-18) | Delivery failures | Email addresses are personal data and must not be in logs |

## What this means for logging

### Sensitivity classes

| Class | Examples | In logs |
| --- | --- | --- |
| **Secret** | Session tokens, admin token, invite codes, proofs and signatures, ciphertext, Postgres passwords | Never |
| **Personal: linking** | Client address together with an account or device | Not by default; see below |
| **Personal** | Account, device and stream IDs; client address alone; device names; email | Shortened by default |
| **Operational** | Route, status, error code and reason, duration, sizes, counts, settings without secrets | Always |

### Proposed defaults, to decide

1. **IDs are shortened**, as the first 8 hexadecimal characters of the ID,
   enough to find an account in the database or match a user's report, but not
   a full identifier in every log line. An operator who needs more already has
   the database.
2. **Client addresses are truncated** to the network (`/24` for IPv4, `/48` for
   IPv6) in request lines. Rate-limit and abuse events, where blocking needs the
   full address, log it in full but without the account.
3. **A setting raises the detail for an investigation**, such as
   `TRACKER_SERVER_LOG_DETAIL=full`, logged at startup so it is never on by
   accident.
4. **A request ID** in every log line and in every error response
   (`X-Request-Id`), shown by `tracker sync status` with the last error. A user
   can then give the operator one ID, and the operator finds the exact lines
   without searching by account.
5. **What to log:** a startup line (version, origin and scheme, address,
   database kind and location without password, limits, log detail); one line
   per request (request ID, route template, status, error code, internal
   reason, duration, sizes, short account and device IDs, truncated address);
   storage errors with their request; warnings for untrusted forwarded headers;
   a periodic summary of counts.

### What the operator gets from this

| Question | Answer from |
| --- | --- |
| Is the relay up, and reachable? | The startup line; requests arriving; `/v1/info` |
| Why does this user's sync fail? | Their request ID, or their short account ID, in the request lines |
| Is something wrong for everyone? | Error codes over time; storage errors |
| Which accounts need `sync repair` after a restore? | `invalid_cursor` events by account |
| Who is attacking the relay? | Rate-limit events with full addresses |

## Open questions

- The defaults above: shortened IDs, truncated addresses, and the full-detail
  setting.
- How long logs are kept is the platform's choice (Docker, journald, Fly.io);
  should the self-hosting guide recommend retention, and the hosted service
  publish it?
- Is the request ID enough for support, or should a user be able to see their
  own account's recent relay events (TRK-104)?
- Does `tracker relay log` (TRK-139) show the same lines as the platform log, or
  only a filtered view?

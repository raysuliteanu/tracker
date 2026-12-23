# Taskwarrior sync compared with Tracker sync

**Date:** 2026-12-22 (replaces the 2026-12-15 comparison with the M2 proposal)  
**Scope:** Taskwarrior 3.6.0 and Tracker's `main` at change `qmzyorrr`.

## Summary

Tracker is easier to use once sync is running, and harder to get running. It
needs no scheduling, no invented identifiers and no per-device recurrence
setting, but it requires its own relay, reachable over HTTPS. TaskChampion can
sync through a bucket, a git repository or a plain HTTP server.

## Taskserver (Taskwarrior 2.x)

Taskserver (`taskd`) is Taskwarrior's old sync server. Taskwarrior 3.0 (March
2024) [dropped support for it](https://github.com/GothenburgBitFactory/taskwarrior/releases/tag/v3.0.0).

- It spoke its own [message protocol](https://djmitche.github.io/taskwarrior/rfcs/request)
  over TLS, with client certificates and a per-user key.
- A device sent the sync key from its last sync and the tasks changed since.
  The server replied with the tasks the device needed and a new key.
- The server [merged on its side](https://djmitche.github.io/taskwarrior/rfcs/sync):
  it took the task as of the last sync as the base, and applied both sides'
  changed attributes in order of modification time.
- The server read tasks in plaintext.

## TaskChampion (Taskwarrior 3.x)

The merge moved to the client.

- Devices (replicas) exchange
  [operations](https://gothenburgbitfactory.org/taskchampion/sync-model.html):
  create, delete, and set one property with a timestamp.
- The server stores one unbranched chain of
  [versions](https://gothenburgbitfactory.org/taskchampion/sync-protocol.html),
  each an encrypted batch of operations.
- A replica pulls the versions it lacks, transforms its pending operations
  against them (much like a rebase), and pushes, naming the parent version. If
  another replica pushed first, it pulls and tries again.
- Replicas upload encrypted
  [snapshots](https://gothenburgbitfactory.org/taskchampion/snapshots.html)
  when the server asks, so new replicas start quickly and old versions can be
  deleted.

### Setup and configuration

Choose a backend ([`task-sync(5)`](https://taskwarrior.org/docs/man/task-sync.5/)):

| Backend | Settings, besides `sync.encryption_secret` |
| --- | --- |
| TaskChampion sync server | `sync.server.url`, `sync.server.client_id` |
| Git repository | `sync.git.local_path`, `sync.git.branch`, and `sync.git.remote` to reach other machines |
| S3 or compatible storage | `sync.aws.region`, `sync.aws.bucket`, credentials |
| Google Cloud Storage | `sync.gcp.bucket`, credentials |
| Local directory | `sync.local.server_dir` |

To run the [server with Docker Compose](https://gothenburgbitfactory.org/taskchampion-sync-server/usage/docker-compose.html),
download the project's `docker-compose.yml` on a host with a public name and
ports 80 and 443 open:

```sh
TASKCHAMPION_SYNC_SERVER_HOSTNAME=tw.example.com \
TASKCHAMPION_SYNC_SERVER_CLIENT_ID=<uuid> \
docker compose up
```

The server creates a user for any client ID it has not seen.
`TASKCHAMPION_SYNC_SERVER_CLIENT_ID` limits it to the listed IDs.

On the first device, make up a client ID and a secret:

```sh
task config sync.server.url https://tw.example.com
task config sync.server.client_id "$(uuidgen)"
task config sync.encryption_secret "$(openssl rand -base64 32)"
task sync
```

On every other device, set the **same three values** (do not generate new
ones) on an empty replica, then run `task sync`.

Then, by hand:

- Schedule `task sync`, for example with cron. Nothing syncs on its own.
- Set `recurrence off` on every device but one, which the man page advises to
  avoid duplicated recurring tasks.

The client ID is all the server checks, and the encryption secret sits in
`.taskrc`. The client also accepts an `http://` URL. Task content stays
encrypted, but the client ID is then visible on the network.

## Tracker

The [user guide](../USER_GUIDE.md#9-syncing-your-devices) and
[self-hosting guide](self-hosting.md) have the details. First run a relay:
Docker Compose builds it from a checkout, or use the `tracker-server` release
binary behind your own HTTPS proxy. Then:

```sh
# first device: prints the recovery phrase, once
tracker sync enable --relay https://relay.example.org
# each other device: asks for the phrase
tracker sync enable --relay https://relay.example.org --join
# optional, on each device: start the daemon at login
tracker daemon install
```

The daemon syncs after each change and every `sync_poll` (five minutes by
default).

Without a public domain, `https://` still applies: every device needs a name
for the relay (an `/etc/hosts` entry) and must trust Caddy's local root
certificate. Docker Desktop on a Mac needs a further setting.

## Comparison

| | TaskChampion | Tracker |
| --- | --- | --- |
| **Server** | Optional: a bucket or git repository also works | Its relay is required |
| **HTTPS** | Advised, not enforced | Required |
| **Secrets** | Client ID and encryption secret, which you make up and copy | One generated recovery phrase; each device gets its own signing key |
| **When it syncs** | `task sync`, by hand or from cron | Automatically |
| **Merge** | Operational transform; per property, the later edit wins | Per field, by hybrid logical clock; the losing value stays in the task's activity |
| **Recurrence** | Enable on one device only | Deterministic IDs, so devices converge on one next occurrence |
| **History** | Snapshots let the server delete old versions | Full operation log kept, no compaction: storage and first syncs grow |
| **Sharing** | Whole dataset or nothing | Per project, with invitations and authorship |
| **Review** | Not assessed here | No [independent security review](../SECURITY.md) yet |

## Ease of setup

The goal that Tracker be easier than Taskwarrior is met in daily use and not
yet in setup. The relay is the cause: setting up sync between two machines for
the M2 test [took an evening](simple-sync-proposal.md#why), mostly on Docker,
Caddy, a private certificate authority and `/etc/hosts`.

Work already recorded, in the order it would help, in this author's judgement:

1. **Plain HTTP on private networks** (TRK-117,
   [proposal Part 2](simple-sync-proposal.md#part-2-no-https-on-a-private-network)).
   Removes the certificate and HTTPS proxy steps at home and on a tailnet. It
   changes the specifications and threat model, so it needs an ADR.
2. **A hosted relay** (TRK-174, host not yet chosen). Removes running a relay
   at all for those content to use one.
3. **`tracker setup`** (TRK-117, Part 1). One guided command, with no protocol
   change.
4. **A published relay image** (TRK-142). Removes building from a checkout.

A way to sync with no relay, like TaskChampion's bucket or git backends, is not
planned. The relay's sequence numbers and cursors are part of the protocol, so
it would be a large change.

## How this was checked

The TaskChampion merge behaviour was tried with two temporary replicas and a
local sync directory: edits to different properties both survived, and for the
same property the later edit won although it synced first. The server, git and
cloud backends were not run; their setup comes from the linked documentation.
Tracker's behaviour comes from its guides and specifications, and was not run
for this comparison.

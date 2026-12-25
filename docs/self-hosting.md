# Self-hosting a sync relay

The relay stores and serves encrypted envelopes. It never has keys, so it
cannot read tasks, notes, labels, project names or people's names; see the
[encryption specification](sync-encryption.md#threat-model) for what it can
see. Clients only talk to it over HTTPS.

## Run it with Docker Compose

In a checkout of the repository, `compose.yaml` builds the relay and runs it
behind [Caddy](https://caddyserver.com/), which gets a certificate for your domain. Point the domain's DNS at the host, open
ports 80 and 443, and run:

```sh
echo TRACKER_DOMAIN=relay.example.org > .env
docker compose up -d
```

Every `docker compose` command reads the whole file, so every one needs
`TRACKER_DOMAIN`; keeping it and the other settings below in `.env`, next to
`compose.yaml`, means you set them once. Git ignores that file.

Data is in the `relay-data` volume, in SQLite. Back it up while the relay is
stopped, or with `sqlite3 relay.sqlite3 ".backup copy.sqlite3"`. A relay
restored from an older backup is detected by clients, and each runs
`tracker sync repair` to upload what it lost.

To use Postgres, start the `postgres` profile and point the relay at it:

```sh
POSTGRES_PASSWORD=... \
TRACKER_SERVER_DATABASE=postgresql://relay:...@172.30.0.4:5432/relay \
TRACKER_DOMAIN=relay.example.org docker compose --profile postgres up -d
```

To run it without Docker, use the `tracker-server` archive of a
[release](https://github.com/raysuliteanu/tracker/releases), with the
[settings](#settings) below and your own HTTPS proxy in front.

## Without a public domain

Caddy cannot get a public certificate for a name that only your own machines
can resolve, such as one in `/etc/hosts`. It can issue one from its own local
certificate authority instead, which each device then trusts once. Use a name
under `.internal`, which is reserved for private networks:

```sh
printf 'TRACKER_DOMAIN=relay.internal\nTRACKER_CADDY_ARGS=--internal-certs\n' > .env
docker compose up -d
docker compose cp caddy:/data/caddy/pki/authorities/local/root.crt relay-root.crt
```

To get the certificate onto another machine without copying files by hand,
pipe it over SSH from that machine:

```sh
ssh <relay host> 'cd <path to tracker> && docker compose exec -T caddy cat /data/caddy/pki/authorities/local/root.crt' > relay-root.crt
```

Do not take it from a TLS connection to the relay instead: the handshake does
not include the root, and trusting whatever answered would defeat the check.

Then, on every device that syncs, including the relay host if it is one:

1. Map the name to the relay host in `/etc/hosts`. Use the address of the
   machine Docker runs on, not a container's: Caddy publishes ports 80 and 443
   there, and with Docker Desktop the containers' addresses are not reachable
   from the host at all. On the relay host itself, add `127.0.0.1 relay.internal`.
   On other devices, use the relay host's network address, for example
   `192.168.1.20 relay.internal`; find it on the relay host with
   `ipconfig getifaddr en0` on macOS (`en1` on some Macs) or
   `ip -4 -brief addr show scope global` on Linux, which lists each interface
   with its address; use the part before the `/`.
2. Trust Caddy's root certificate:
   - macOS: `sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain relay-root.crt`
   - Debian or Ubuntu: `sudo cp relay-root.crt /usr/local/share/ca-certificates/tracker-relay.crt && sudo update-ca-certificates`
   - Fedora: `sudo cp relay-root.crt /etc/pki/ca-trust/source/anchors/tracker-relay.crt && sudo update-ca-trust`
   - Arch: `sudo trust anchor --store relay-root.crt`
3. Check: `curl https://relay.internal/v1/info` prints the relay's limits.

Devices need to reach port 443 on the relay host.

With Docker Desktop on a Mac as the relay host, connections from other machines
to ports 80 and 443 can be reset even though `curl` on the Mac itself works
through `127.0.0.1`. Docker Desktop opens ports below 1024 through a helper that
drops connections from the network unless it is allowed to: turn on Settings →
Advanced → **Allow privileged port mapping**, which asks for an administrator
password. Docker may also need **Local Network** access (System Settings →
Privacy & Security → Local Network; add Docker if it is not listed). Then quit
Docker Desktop and start it again; its Restart command does not restart the
part that accepts connections. To check from the Mac itself, test the Mac's
network address rather than `127.0.0.1`:
`curl --resolve relay.internal:443:<Mac's address> https://relay.internal/v1/info`. The certificate authority's
key lives in the `caddy-data` volume: keep it, because a new one has to be
trusted again everywhere, and protect the host, because whoever has that key
can impersonate any site to the devices that trust it. To stop trusting it,
on macOS run `sudo security delete-certificate -c "Caddy Local Authority" /Library/Keychains/System.keychain`;
on Linux, delete the copied file and run `sudo update-ca-certificates --fresh`
or `sudo update-ca-trust`, or on Arch run `sudo trust anchor --remove relay-root.crt`.

## Invite codes

A relay open to the internet should require invite codes. Set
`TRACKER_SERVER_INVITE_REQUIRED=1`, then create one code per account:

```sh
docker compose exec relay tracker-server add-invite
```

The command prints the code once; the relay stores only its digest.

## Settings

`tracker-server help` lists these settings and the commands.

| Variable | Meaning | Default |
| --- | --- | --- |
| `TRACKER_SERVER_ORIGIN` | The public origin clients use, such as `https://relay.example.org`. Proofs are bound to it. | required |
| `TRACKER_SERVER_ADDRESS` | Listening address. | `127.0.0.1:8080` (`0.0.0.0:8080` in the image) |
| `TRACKER_SERVER_DATABASE` | A SQLite path, or a `postgresql://` URL. | `tracker-server.sqlite3` |
| `TRACKER_SERVER_INVITE_REQUIRED` | `1` to require an invite code to create an account. | `0` |
| `TRACKER_SERVER_MAX_OP_BYTES` | The largest encrypted change the relay accepts, from 65536 to 1048576. Raise it only if a device reports changes too large to send, which can happen for tasks created before Tracker limited field sizes. Never lower it once changes are stored. | `65536` |
| `TRACKER_SERVER_MAX_PROJECT_BYTES` | The most ciphertext one shared project may hold, from 1048576 to just below the 1 GiB account quota. Its bytes also count against the owner's quota; this limit keeps the members of one project from using up the owner's storage for the others. | `268435456` |
| `TRACKER_SERVER_MAX_CUT_DIGESTS` | The most changes that one key epoch of a shared project may hold when its owner removes a member, from 1024 to 4194304. The relay keeps a list of 32 bytes per change of the closed epoch, counted against the owner's quota; the relay reports the limit, and an owner's device refuses a removal that would exceed it. The same limit bounds the lists kept when a device is removed: one of the changes the device made in its account's streams, and one per shared project of the changes it made there. Never lower it below a list the relay already holds. | `262144` |
| `TRACKER_SERVER_LOG` | Log filter, such as `info` or `debug`. | `info` |
| `TRACKER_SERVER_LOG_FORMAT` | `text`, or `json` for a log collector. | `text` |
| `TRACKER_SERVER_LOG_DETAIL` | `short`, or `full` to keep whole account and device IDs and client addresses during an investigation (see Logs). | `short` |
| `TRACKER_SERVER_TRUSTED_PROXIES` | Comma-separated addresses or networks of proxies whose `X-Forwarded-For` names the client. Rate limits apply per client address. | none |

The relay limits each client address to 600 requests and 20 challenges a
minute, and each account to 1 GiB of ciphertext and 100,000 new ops an hour.
For sharing, it also limits each account to 600 key bundle fetches, 100
device registrations from another device's record, 100 roster creations,
600 invitations posted to mailboxes, 600 key updates and 100 manifests an
hour (cut manifests, and the device manifests and device cut manifests of a
device's removal, counted together); it refuses such a registration once the account has 100 devices, a new
roster once it owns 1,000, a new invitation once 1,000 it sent wait in
mailboxes, and a new key update once 1,000 it sent wait for their recipients.
It limits each account to 100 entries an hour appended to device lists, its
own or another account's. Device list entries and device manifests count
against their account's 1 GiB.
Roster entries, cut manifests, device cut manifests and every change pushed
to a shared project
count against the owner's 1 GiB, and invitations and key updates against the
sender's until the recipient deletes them. New changes count against the
hourly limit of the account that pushes them, owner or member.
Like the address limits, the hourly ones are counted in each relay process.

## Sharing

People who share a project must have accounts on the same relay. The relay
serves sharing and says so in `/v1/info` (`"sharing": true`); there is no
setting to turn it off. With invite codes required, each person needs an
account, and so an invite code, before anyone can share with them.

**Upgrade the relay first, then every device.** A relay from before sharing
does not report it, and newer clients then refuse the sharing commands that
need the relay, such as `tracker share id`, `invite` and `accept`, with a
message that the relay must be upgraded; personal sync keeps working. Older clients keep working against a newer relay for projects that
are not shared. An older device of someone who shares stops syncing the shared
project until it is upgraded. The same holds for removing a member: a relay
from before removal does not report it (`"removal": true` in `/v1/info`), and
`tracker share remove` then refuses before changing anything; a device from
before removal stops syncing a project once someone is removed from it.
Likewise a relay from before device lists does not report them
(`"device_list": true` in `/v1/info`), and a device refuses to remove another
device of its account there. The relay upgrades its database when it starts,
and an older relay refuses a database that a newer one has upgraded, so keep a
backup from before the upgrade if you may need to go back.

**Storage.** The [limits](#settings) above apply. Everything stored for a
shared project counts against its owner's quota, whoever pushed it, and
`TRACKER_SERVER_MAX_PROJECT_BYTES` caps each shared project below that quota.
When either is reached, whoever pushes gets a quota error and their changes
wait on their device.

**What you can see.** The relay stores each shared project's roster in clear,
signed by its owner: the account ID, account public key and person ID of the
owner and every member, when each was added, and when one was removed. It also stores each account's
key bundle (its public encryption key and person ID), invitations waiting in
mailboxes with their sender, recipient, project stream and size, key updates
waiting for members with the same and the key epoch they are for, and, for each
change, the device that signed it. When a member is removed, it also stores the
cut manifest of the key epoch that the removal closed: a list of 32-byte
digests, one for each change of that epoch, which tells nothing beyond the
changes it already holds. An account that keeps a device list stores it in
clear, signed by its account key or by the device itself: the ID and public
key of each of its devices, and when each was added, retired and removed.
When a device is removed, the relay also stores its device manifest, the
digests of the changes it made in its account's streams, and for each shared
project where it is cut, a device cut manifest of the changes it made there;
like a cut manifest, these tell nothing beyond the changes the relay already
holds. Device names are stored encrypted, as changes, and you cannot see
them. So your database shows which accounts share
which project streams, and how much each of them writes there, and when. Accounts are random
keys: nothing in the database ties one to a person, but network addresses in
full-detail logs could. You cannot see task content, project names, people's
names, or what an invitation or a key update holds. Log lines record sharing decisions with
shortened IDs, and no line names both an owner and a member.

**Removing a member.** When an owner removes a member, the relay records it
in the roster and from then on answers the removed account as if it had never
been on the project, except that it can still read the roster, so its devices
learn of the removal. Invitations and key updates waiting for it in that
project are deleted. The owner's device then uploads the cut manifest of the
closed key epoch and records the cut in the roster; the relay accepts the cut
only once the manifest lists every change of that epoch it holds. From the
removal on, the relay takes no new change of the closed epoch, and after the
cut only those the manifest lists, which lets repair return them. A manifest
cannot be changed once its cut is recorded. `TRACKER_SERVER_MAX_CUT_DIGESTS`
bounds its size.

**Removing a device.** When a device of an account that keeps a device list
removes another, it first uploads the device manifest of the changes that
device made in the account's streams. The relay records the removal only once
the manifest lists every such change it holds, and ends the removed device's
sessions. From then on it answers the removed device only with the account's
device list, and takes a change that device signed into the account's streams
only if the manifest lists it. In a shared project, the project's owner then
records a device cut in the roster after uploading the device cut manifest of
the changes the device made there; from then on the project takes only those
of its changes. Until the device cut, a removal in a member's own list changes
nothing in a project that someone else owns. Neither manifest can be changed
once its removal or device cut is recorded.

**Backups and restores.** Restoring an older backup loses what came after it,
and devices tell their people to run `tracker sync repair`. For a shared
project, the owner should repair first. Until the owner has, a member's repair
of that project reports that it waits for its owner, skips it and exits
non-zero; running it again afterwards restores the rest. The owner's repair
restores the roster from its signed entries, unchanged, and posts again the
invitations that were not accepted, so an invitation someone declined can
reach their other devices again, and the key updates that members have not
used. If the backup lost a removal's cut and manifest, only the owner's repair
can put them back; members' repairs wait for it. A manifest lost while its cut
stayed is put back by the repair of any current member. If the backup lost a
removal that the owner's device had not finished, the owner's repair returns
the changes of the closed key epoch first, then the removal, and finishes it.
Each person's repair returns the changes they hold, including other people's,
unchanged; of a closed key epoch the relay takes only those its manifest lists.
A removed person's repair restores nothing of that project. `tracker sync repair --relay`
refuses to move a store that holds a shared project to another relay. To move
such a relay to another host, move its database and keep its
`TRACKER_SERVER_ORIGIN`.

**What a lost relay costs.** People's devices hold every change of their
projects, shared ones included, so a relay that loses its database loses no
task data once everyone has run repair, as long as each account still has a
device. An account whose devices were all lost loses everything, even with
its phrase: its keys were only on the relay and on those devices. A shared
project whose owner has no device left stops syncing for good, though its
members keep what their devices hold. Until everyone has repaired, nobody
syncs. So a backup of the relay's database protects people against the one
loss their own devices cannot cover; take one as often as you can afford to
lose. What no backup of yours can replace is a project owner's recovery
phrase: the
[user guide](../USER_GUIDE.md#if-something-is-lost) tells owners how to keep
their projects recoverable.

**Postgres.** The sharing tables are created by the same automatic upgrade as
the others. Several relay processes can share one database: quotas and the
caps on rosters, devices, waiting invitations and key updates are kept in it,
while the
hourly sharing limits are counted in each process.

## Logs

The relay logs to stderr; your platform collects and rotates the logs:
`docker compose logs relay` (add `-f` to follow) with Compose, or
`journalctl -u <unit>` for a systemd service.

- **At startup**, one line with the version, origin, listening address,
  database (never a password), limits and log detail.
- **For each request**, one line: its ID, method, route, status, error code,
  the reason for a refusal, duration, sizes, the account and device it acted
  for, and the client's address. Each response carries the same ID in
  `X-Request-Id`, and users see it in errors as `(relay request <id>)`: ask
  for it, then search the log for it.
- **Storage errors**, inside the request that hit them; **rate-limit events**;
  and a warning if a proxy's `X-Forwarded-For` is ignored because the proxy is
  not in `TRACKER_SERVER_TRUSTED_PROXIES`.

The logs never contain encrypted data, session tokens, proofs or invite codes.
Account and device IDs are shortened to 8 characters and client addresses to
their network (`/24`, `/48`), except in rate-limit events, which keep the full
address for blocking but name no account. `TRACKER_SERVER_LOG_DETAIL=full` keeps
everything, for an investigation; the startup line says when it is on. The
reasoning is in [relay issues](relay-issues.md).

A refused enrollment logs why. The most common reason on a new relay is
"proof signature does not verify": the clients use another address than
`TRACKER_SERVER_ORIGIN`.

## Connect your devices

Once the relay is reachable at your domain, enable sync on each device with
`tracker sync enable --relay https://<your domain>`; see the
[user guide](../USER_GUIDE.md#9-syncing-your-devices).

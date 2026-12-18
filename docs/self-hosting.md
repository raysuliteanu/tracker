# Self-hosting a sync relay

The relay stores and serves encrypted envelopes. It never has keys, so it
cannot read tasks, notes, labels or project names; see the
[encryption specification](sync-encryption.md#threat-model) for what it can
see. Clients only talk to it over HTTPS.

## Run it with Docker Compose

`compose.yaml` runs the relay behind [Caddy](https://caddyserver.com/), which
gets a certificate for your domain. Point the domain's DNS at the host, open
ports 80 and 443, and run:

```sh
TRACKER_DOMAIN=relay.example.org docker compose up -d
```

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

## Invite codes

A relay open to the internet should require invite codes. Set
`TRACKER_SERVER_INVITE_REQUIRED=1`, then create one code per account:

```sh
docker compose exec relay tracker-server add-invite
```

The command prints the code once; the relay stores only its digest.

## Settings

| Variable | Meaning | Default |
| --- | --- | --- |
| `TRACKER_SERVER_ORIGIN` | The public origin clients use, such as `https://relay.example.org`. Proofs are bound to it. | required |
| `TRACKER_SERVER_ADDRESS` | Listening address. | `127.0.0.1:8080` (`0.0.0.0:8080` in the image) |
| `TRACKER_SERVER_DATABASE` | A SQLite path, or a `postgresql://` URL. | `tracker-server.sqlite3` |
| `TRACKER_SERVER_INVITE_REQUIRED` | `1` to require an invite code to create an account. | `0` |
| `TRACKER_SERVER_TRUSTED_PROXIES` | Comma-separated addresses or networks of proxies whose `X-Forwarded-For` names the client. Rate limits apply per client address. | none |

The relay limits each client address to 600 requests and 20 challenges a
minute, and each account to 1 GiB of ciphertext and 100,000 new ops an hour.

## Connect your devices

Once the relay is reachable at your domain, enable sync on each device with
`tracker sync enable --relay https://<your domain>`; see the
[sync guide](sync.md).

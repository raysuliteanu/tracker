# Pilot runbook: Tangled for development, GitHub for CI and releases

**Status: proposed (TRK-176).** This is a rehearsal and cutover plan, not a
record of a deployed service. No spindle is needed for this setup.

This runbook investigates several placements. The fixed starting point is that
GoDaddy manages `kidoni.dev` and `https://kidoni.dev` serves the owner's blog.
Leave the apex (`@`), blog records, and nameservers alone. `knot.kidoni.dev` is
the proposed public knot name, not a commitment to a host.

```text
Contributors ──► tangled.org                 web UI, issues, PRs
                      │
Public HTTPS Git ─────┴──► knot.kidoni.dev    Caddy on a public VPS
                                   │ TCP 5555 over Tailscale
                                   ▼
                            selected knot host    canonical Git and repo state
                                   │
                     maintainer mirrors main and selected release tags
                                   ▼
                       GitHub ──► Actions ──► GitHub Releases
```

The VPS provides **inbound** HTTPS; a Tailscale exit node is for outbound
traffic and isn't needed. Contributors and GitHub runners never join the
tailnet. Keep the existing GitHub repository URL so downloads and `cargo
binstall` continue to work. GitHub checks run after mirroring, not as a
required check on a Tangled PR before merge.

## 1. Pick a scratch deployment to try

The Mac mini was online on the tailnet with MagicDNS enabled when inspected.
The peer named `kidoni` is a Linux **laptop**, not the proposed server.

| Option | What to rehearse | What could rule it out |
| --- | --- | --- |
| **Current Mac mini + public VPS** | Run Tangled's Linux container in a Mac container runtime with persistent mounts, or in a Linux VM joined to the tailnet. Use the VPS for public HTTPS. Verify image architecture, startup after reboot without a login, sleep behavior, and reachability from the VPS. | If the runtime binds only to loopback or can't reliably bind to the Mac's Tailscale address, use a tailnet-joined Linux VM and apply section 2 there. Don't widen the bind to the LAN to make it work. |
| **Future Linux desktop + public VPS** | Follow section 2 directly. Confirm that the box stays awake, the tailnet listener returns after reboot, and backups can be restored. | Hardware isn't available yet; home power and Internet still determine availability. |
| **Fly.io knot** | Deploy a separate Fly app using the upstream knot image and a persistent [Fly Volume](https://fly.io/docs/volumes/overview/) for the knot's state. Configure public HTTP service forwarding to the knot on 5555, HTTPS at Fly, and the scratch hostname as the knot's identity. Verify image compatibility, HTTPS Git, WebSockets, indexing, and persistence across a restart. | A volume is local to a Machine and isn't an HA setup. Test backups and restore independently; keep the pilot Machine running if idle stops interrupt indexing or Git. This direct Fly path needs neither a VPS proxy nor tailnet ingress. |

Start locally for container and storage checks. For side-by-side public trials,
use disposable hostnames such as `knot-mac-test.kidoni.dev` and
`knot-fly-test.kidoni.dev` with scratch repos and separate knot state. Set each
knot's hostname to the actual public test name; don't run two independent
knots under `knot.kidoni.dev`. Tangled uses the hostname in the knot identity,
and [moving existing repos between knots is not currently supported](https://tangled.org/docs/guides/repositories/),
so pick the production placement before accepting real contributions. Use the scratch-repo, mirroring, release, and recovery steps below for
whichever placement wins.

- **Owner (tailnet option):** Approve the backend host, choose a public Linux
  VPS with a stable IPv4, and approve its tailnet enrollment and any policy
  changes. Keep management SSH private once you've verified a working path.
- **Agent after approval:** Check Docker Compose and storage on the selected
  host, and check the effective tailnet rules. Restrict the ingress VPS to the
  selected backend's TCP 5555; keep your normal admin access separate. Use dedicated device identities
  or tags if appropriate. Tailscale [grants](https://tailscale.com/docs/features/access-control/grants)
  are additive: adding a narrow rule does not override an existing broad
  ACL/grant. Verify the actual allowed path and that the VPS cannot reach
  unrelated tailnet services before publishing DNS.

## 2. Prepare the knot and proxy (tailnet option)

**Agent after host and policy approval:** Start from Tangled's official
[container setup](https://tangled.org/docs/self-hosting/knot/#run-with-docker).
Keep deployment files and credentials out of this repository.

1. On the selected backend, set `[server] hostname = "knot.kidoni.dev"` and set `admins`
   to the owner's account DID from Tangled Settings. Follow the upstream
   instructions for the persistent data directories and master key. Keep the
   master key private and backed up separately from the sealed key file.
2. On the selected backend, change the example's Compose HTTP port mapping from
   `127.0.0.1:5555:5555` to `<knot-tailnet-IPv4>:5555:5555`. Get that address
   with `tailscale ip -4` on the backend (inside the VM if it owns the tailnet address). Don't bind it to all host interfaces.
   Omit the sample's SSH port publishing for the HTTPS-only pilot; if you
   later want Git over SSH for maintainers, bind it to the tailnet only.
3. Start the knot and check from the VPS that
   `curl -fsS http://<kidoni-tailnet-IPv4>:5555/xrpc/_health` succeeds. If a
   reboot starts Docker before Tailscale has assigned the bind address, ensure
   the knot starts after Tailscale is ready and retest after a reboot.
4. On the VPS, allow public TCP 80 and 443 for Caddy. Configure this site and
   validate the Caddy config before reloading it:

   ```caddyfile
   knot.kidoni.dev {
       reverse_proxy <knot-tailnet-IPv4>:5555
   }
   ```

   Replace the placeholder with the address from step 2. Caddy handles TLS and
   WebSocket upgrades; don't add CORS headers at the proxy. Keep the knot's
   backend port off the public Internet. If enabling trusted forwarded client
   IPs, trust only the actual proxy address, not the whole tailnet.

## 3. Add the GoDaddy record

The public delegation was `ns59.domaincontrol.com` and
`ns60.domaincontrol.com` on 2026-12-22. A direct authoritative query returned
`NXDOMAIN` for both `knot.kidoni.dev` and `tracker.kidoni.dev` at the time of
inspection. Recheck before adding anything.

For a Fly-hosted knot, skip the VPS A record below. Run `fly certs add` and
`fly certs setup` for the knot hostname and knot app, and enter the records
Fly prints using the GoDaddy fields described below and in the optional relay
section. The knot app and any future relay app get separate names and records.

**Owner, tailnet/VPS option** (see GoDaddy's [Add an A record](https://www.godaddy.com/help/add-an-a-record-19238)):

1. Sign in to the [Domain Portfolio](https://dcc.godaddy.com/control/portfolio).
2. Select **kidoni.dev** to open **Domain Settings**, then select **DNS**.
3. Select **Add New Record**, set **Type** to **A**, and enter:

   | Field | Value |
   | --- | --- |
   | Name | `knot` (not `knot.kidoni.dev` or `@`) |
   | Value | The VPS's **public IPv4**, not a `100.x` tailnet address |
   | TTL | **1 hour** (GoDaddy default) |

4. Select **Save** and complete Domain Protection verification if prompted.
   Leave the root domain, nameservers, and unrelated records alone. Only add
   `AAAA` for `knot` if the VPS also serves this site on public IPv6.

**Agent:** Verify both the authoritative answer and the public endpoint. Run
this from outside the tailnet as well (e.g. another machine on mobile data
with Tailscale disconnected):

```sh
dig +short NS kidoni.dev
dig @ns59.domaincontrol.com knot.kidoni.dev A +noall +answer
dig +short knot.kidoni.dev A
curl -fsS https://knot.kidoni.dev/xrpc/_health
```

If the authoritative answer is correct but the recursive answer isn't, wait
for cached DNS to expire. For the VPS option, if DNS is correct but HTTPS fails, check Caddy's
certificate logs and whether the VPS accepts connections on 80/443. If Caddy
returns a 502, retest the backend from the VPS before changing DNS.

## 4. Rehearse with a scratch repo

1. **Agent after deployment approval:** Run `knot-server doctor` using the
   deployed config (inside the container if applicable). Verify the relay can
   discover the knot, and check that state persists across a service restart.
2. **Owner:** In `tangled.org`, open **Settings → Knots**, add
   `knot.kidoni.dev`, and create a scratch repository on that knot. Use the
   HTTPS URL from **Clone**. To push over HTTPS, use Tangled's
   [CLI authentication and Git setup](https://tangled.org/docs/guides/cli/).
3. **External tester:** From off-tailnet, with a separate non-maintainer
   Tangled account, clone, fork, push a branch to the fork, and open a PR to
   the scratch repo. Verify the maintainer can see and merge it on
   `tangled.org` without granting the contributor write access to the repo.
4. **Agent:** For a scratch GitHub mirror, test the branch push below and
   confirm a push-triggered workflow sees the same commit. For Tracker's real
   release pipeline, use the next *intentional* prerelease, not an arbitrary
   test tag on the public repo. `dist` can publish matching release tags.

Don't cut over if the external PR flow fails or if there is no tested backup.
Back up the knot's persistent state (not just Git refs), its config, SSH host
key if used, and sealed keys. Store the master key securely and separately;
rehearse restoring the state with its keys without putting a second copy of
the same identity online.

## 5. Cut over and mirror

**Owner:** Agree on a short freeze on GitHub merges and releases. Use Tangled's
[importer](https://tangled.org/docs/guides/importing/) to import Tracker into
`knot.kidoni.dev`. Check `main` and existing tags against GitHub. GitHub issues,
reviews, and release assets don't import. Keep them available on GitHub and
point new contributors at the Tangled repo. Keep Actions enabled and the
GitHub repo unarchived. Don't make a separate README commit on the mirror:
make any README changes on Tangled and mirror them with `main`.

**Maintainer or approved agent:** Run these commands in a separate **Git-only
mirror/maintenance clone** (not in Tracker's `jj` working copy). Name its
remotes `tangled` (the knot's HTTPS clone URL) and `github`
(`https://github.com/raysuliteanu/tracker.git`, or its SSH equivalent). Use
normal authenticated GitHub push credentials authorized for this repository.
After a Tangled web merge, fetch the actual canonical tip, not a local branch:

```sh
git fetch --no-tags tangled refs/heads/main &&
  git push github FETCH_HEAD:refs/heads/main
```

This intentionally fails on a non-fast-forward update. Check for a direct
GitHub change or a rewritten Tangled branch before proceeding. Don't use
`git push --mirror`, force-push, or mirror all tags. Start manually; if it
becomes tedious, automate the same one-way push of `main` on a trusted host
with a repo-scoped credential. Keep release tags deliberate. A push using
GitHub Actions' default [`GITHUB_TOKEN`](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow)
won't trigger the tag-driven release workflow.

After a push, look for runs for the exact mirrored commit per
[`AGENTS.md`](../AGENTS.md). Not every update triggers CI (e.g. a Markdown-only
push); confirm with a code-changing push in the pilot. Watch the relevant
runs and diagnose failures before cutting a release. If GitHub branch rules
require pre-merge checks, confirm they permit the intended mirror update;
never resolve a rejected push by turning off protections without review.

### Release procedure

1. Mirror `main` and verify the intended release commit's GitHub CI passed.
2. Create the version tag on that commit using the normal Tracker release
   process, and publish it to Tangled first. In the maintenance clone, fetch
   and push that **one** tag to GitHub (replace `vX.Y.Z-rc.1`):

   ```sh
   tag=vX.Y.Z-rc.1
   git fetch --no-tags tangled "refs/tags/$tag:refs/tags/$tag" &&
     git push github "refs/tags/$tag:refs/tags/$tag"
   ```

3. In GitHub Actions, find and watch the **Release** run for that specific
   tag. Check the GitHub release for `tracker` and `tracker-server` builds for
   Linux and macOS on ARM64 and x86-64. Smoke-test the published download and
   documented install command in an isolated environment; don't replace the
   Mac's working Tracker installation or open its real store with the test
   build.

### Recovery and rollback

If the proxy is down, restore Caddy or point the same DNS name at its
replacement. If the knot fails, restore its saved state and keys behind the
same hostname. GitHub downloads remain available during either outage. If
abandoning the pilot after accepting contributions, stop writes, reconcile
`main` and the intended tags, and record links or follow-up work for any open
Tangled issues and PRs before sending new work back to GitHub. Don't assume
GitHub contains changes that were merged but not yet mirrored.

## Optional: `tracker.kidoni.dev` for a Fly.io relay

This is independent of the forge and still TBD (TRK-174). Don't reserve it by
pointing it at the knot, and don't create records until the hostname and Fly
app are chosen. After deploying and testing the relay on its Fly hostname:

```sh
fly certs add tracker.kidoni.dev -a <fly-app-name>
fly certs setup tracker.kidoni.dev -a <fly-app-name>
```

GoDaddy path: **Domain Portfolio → kidoni.dev → DNS → Add New Record**.
For the service endpoint use **Name `tracker`** with the exact A/AAAA values
Fly prints, or use the [CNAME alternative](https://www.godaddy.com/help/add-a-cname-record-19236)
with Fly's exact DNS target instead. Don't combine a CNAME with A/AAAA at the
same name. Add any certificate validation records Fly requests, using names
relative to `kidoni.dev` in GoDaddy's **Name** field. Follow
[Fly's current custom domain instructions](https://docs.fly.io/networking/custom-domain),
then verify the certificate and the relay separately:

```sh
fly certs check tracker.kidoni.dev -a <fly-app-name>
curl -fsS https://tracker.kidoni.dev/v1/info
```

The relay has its own deployment, database, backups, and monitoring. This DNS
step does not choose Fly.io or move any existing Tracker clients to it.

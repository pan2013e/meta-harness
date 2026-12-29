# Deploy a remote workspace

Meta-Harness runs the remote workspace, harnesses, Git, and local Web Shell as the unprivileged `node` user inside a Linux container. The native Mac app and its database stay separate. Start the container alongside the native service and switch the proxy upstream after verifying pairing and a test chat. Use a current Docker Engine and Compose with support for the `!reset` override. [Compose merge rules](https://docs.docker.com/reference/compose-file/merge/#reset-value)

The remote service requires a Linux kernel with Landlock signal scoping (ABI 6, Linux 6.12 or newer) enabled in the Docker VM or host. On startup the server checks the kernel and container runtime before accepting connections. Each app-launched shell, agent, package installer and Git process tree can signal its descendants. The kernel rejects signals from those jobs to the backend, container init, forwarding helpers and sibling jobs. The backend can still cancel turns, and the Docker operator can stop or replace containers. Run Mutagen in the supplied `share` helper, which has a separate PID namespace. [Linux Landlock signal scopes](https://docs.kernel.org/userspace-api/landlock.html)

## Security model and responsibilities

Landlock filesystem rules restrict ACP workers and their brokered terminals. A worker can read its workspace and selected profile, with write access limited by its turn role and assigned checkout. The backend keeps its pairing token and state database outside the worker’s accessible paths. Filesystem-scoped container workers clear unknown server environment variables and inherit only a curated non-secret allowlist (`PATH`, `HOME`, `LANG`, `TZ`, CA bundle paths, and Cargo/Node/Python toolchain variables) plus explicit turn, profile, proxy, and adapter settings. An operator can explicitly supply necessary provider credentials in an adapter's `extra_env`. Repository `.git` directories and hooks stay isolated behind private `worker-git` metadata; working-tree config files such as `.envrc` or `flake.nix` remain writable for daily development unless restricted via persona or task read-only path globs. The owner's interactive Web Shell uses the container account's filesystem permissions and also runs under Landlock signal restrictions.

For a writable linked checkout, Git needs to create and rename lock files beside its branch ref. Container worktrees use a separate ref directory for each checkout. The familiar `mh/<session>/integration` and `mh/<session>/exec-<handle>` names resolve to the corresponding commits. Git can report the longer backing branch name inside the checkout. The server converts existing refs when preparing the writable checkout. Custom container images need Git with [symbolic ref transactions](https://git-scm.com/docs/git-update-ref/2.46.0). This isolation requires Git's `files` ref backend. The server rejects writable linked checkouts using `reftable`, which stores multiple refs together.

In a writable local linked checkout, the container worker and its brokered terminals use private Git state. They can read existing shared objects. New objects, the index, and branch updates stay private until the broker verifies an accepted turn. Before publishing, the broker rechecks the checkout and expected branch. Git publishes the revision only if the branch still points to the expected prior commit. Post-merge check commits stay in their private Git state.

The broker imports verified objects before it updates the branch. If publication stops between those operations, Git can retain unreachable objects. Use normal repository maintenance only when the workspace is idle. A stopped or interrupted turn can retain private state under `worker-git` in the app data directory. Leave it intact while reviewing or resuming the turn.

Working files still live in the assigned checkout. A background service can keep running and changing those files. Keep generated output separate from files you want to integrate. The SSH host enforces its own account permissions.

For a shared folder with a `.git` directory, use brokered writes to create files directly at the project root. Native commands can edit existing files and write inside permitted subdirectories, but granting creation across the root would also grant it inside `.git`.

The server checks brokered file requests against the container policy even in Full access mode. A configured skill or profile can grant specific reads. Writes stay inside the writable checkout. Private rollback copies and temporary Git indices live under the server data directory. Allow space there for protected local files, including ignored build outputs.

> [!CAUTION]
> **Exposing a remote coding workspace to the public Internet carries real risk.** Meta-Harness is a **single-owner workspace**. Before publishing it on a public hostname, review this section and the [security audit](https://github.com/pan2013e/meta-harness/blob/main/docs/SECURITY-AUDIT.md).

- Every paired browser, passkey login, and API bearer token represents the workspace owner. An authenticated owner can use Web Shell to access `/workspace` and the runtime home, which contains SQLite transcripts, saved tokens, and signed-in harness profiles. Run separate deployments and volumes for separate trust groups.
- Use [tailnet-only access](#tailnet-only-access) or an authenticating reverse proxy when only known users need network access to the sign-in page. Use HTTPS on the browser-facing hostname, including when the backend listens on a private loopback route.
- The operator manages DNS, TLS certificates and keys, host and Docker updates, Landlock availability, and backups. Set `MH_TRUSTED_PROXIES` to narrow CIDRs for controlled proxy hops so the app can apply failed sign-in cooldowns to the forwarded client address.
- Protect pairing URLs, `--auth-token` values, `pairing-token`, and the `runtime` Docker volume. Keep the host’s SSH identities, cloud credentials, and application data outside the container. Pass additional private paths to `scripts/share-workspace.mjs` as exclusions.
- **Auth and safety:** Keep the pairing URL private, protect the `runtime` volume, and use **Require approval** for untrusted repositories. Review the per-release `image-audit-*` artifacts and keep the image current. [Security audit](https://github.com/pan2013e/meta-harness/blob/main/docs/SECURITY-AUDIT.md)
- **Embedded switch isolation:** The embedded MCP bridge stays on loopback and authenticates each session member separately. Its tool catalog follows the member's current turn role, workspace isolation, and access to project memory.

### Deployment modes and security hardening

Not every deployment mode enforces the same boundaries. Use the matrix below to choose the right stack for your threat model:

| Deployment mode | Landlock FS & signal scope | Strict worker env allowlist & `MH_*` stripping | Fail-closed proxy default (when proxy set) | Network-enforced egress & DNS (no direct bypass) | Proxy-matched prompt `<client_time_zone>` / `TZ` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Native Desktop / CLI** | No (uses host OS user & process tree guards) | No (strips credential list & ambient `MH_*`, inherits user env) | No (opt in via `MH_OUTBOUND_PROXY_FAIL_CLOSED=1`) | No (uses host network / OS VPN) | Yes (when explicit proxy active & `MH_PROMPT_TIME_ZONE=auto`) |
| **Docker base** (`compose.yaml`) | Yes (read-only rootfs, `cap_drop: [ALL]`, `no-new-privileges`, Landlock ABI 6+) | Yes (`SCOPED_ENV_ALLOWLIST` + `MH_*` stripped) | Yes (automatic when `MH_OUTBOUND_PROXY` set; `=0` to opt out) | No (env proxy only; container has default bridge route) | Yes |
| **Docker + Tailscale** (`compose.tailscale.yaml`) | Yes | Yes | Yes | No (shares Tailscale netns; incompatible with `networks: [egress]`) | Yes |
| **Docker + Loopback + Squid** (`compose.loopback.yaml` + `compose.egress.yaml`) | Yes | Yes | Yes (pinned `1` to `egress-proxy:3128`) | Yes (`internal: true` `egress` network; blocks private/metadata SSRF & optional domain allowlist) | Yes |
| **Docker + Loopback + Mihomo** (`compose.loopback.yaml` + `compose.egress-mihomo.yaml`) | Yes | Yes | Yes (pinned `1` to `egress-proxy:7890`) | Yes (`internal: true` `egress` network, remote DNS via `socks5h://`, `MATCH,REJECT`, multi-port per-account IPs) | Yes |

- **Virtual worktrees / SSH (`compose.fuse.yaml`):** Gives `app` access to `/dev/fuse`, adds `SYS_ADMIN`, and resets `no-new-privileges` (attach a confined AppArmor profile in a trailing override file if your host supports it). Landlock worker isolation, strict worker env allowlisting, fail-closed proxy defaults, and `internal: true` egress isolation (when combined with `compose.egress*.yaml`) remain enforced, though the container runtime itself holds broader capabilities than the non-FUSE base stack.

## Download a release

Choose a published version from GitHub Releases and substitute it for `X.Y.Z`. Docker pulls the matching Linux ARM64 or AMD64 image from GHCR. For releases newer than v0.15.0, copy the Compose files, package allowlist, host update helper and optional Mac folder-sharing helper from the image to a fresh deployment directory. If you are deploying v0.15.0, use the release bundle below. [GitHub Releases](https://github.com/pan2013e/meta-harness/releases) · [Docker copy reference](https://docs.docker.com/reference/cli/docker/container/cp/)

```sh
mkdir "$HOME/meta-harness-deploy"
cd "$HOME/meta-harness-deploy"
version=X.Y.Z
image="ghcr.io/pan2013e/meta-harness:$version"
docker pull "$image"
container=$(docker create "$image")
docker cp "$container:/usr/local/share/meta-harness/deployment/." .
docker rm "$container" >/dev/null
printf 'MH_IMAGE=%s\n' "$image" > .env
```

For v0.15.0, download the bundle and its checksum into the deployment directory, then pull the versioned image selected by the bundled `.env`. [v0.15.0 assets](https://github.com/pan2013e/meta-harness/releases/tag/v0.15.0)

```sh
release=https://github.com/pan2013e/meta-harness/releases/download/v0.15.0
curl -fLO "$release/meta-harness-deploy.tar.gz"
curl -fLO "$release/SHA256SUMS"
awk '$2 == "meta-harness-deploy.tar.gz"' SHA256SUMS | shasum -a 256 -c - &&
  tar -xzf meta-harness-deploy.tar.gz &&
  docker compose pull app
```

## Check the Docker host before setup

After selecting the Compose files and image for the deployment, run the preflight from the deployment directory before starting the services.

```sh
node scripts/update-container.mjs preflight
```

The probe reports the Linux kernel and Landlock ABI used by Docker. It also verifies that the container can enter the required signal scope. If it fails, update the host kernel or the VM used by Docker Desktop or OrbStack and make sure Landlock is enabled and permitted by the container's security profile. Run the probe again before deploying.

## Forward a Mac loopback port

Use this setup for local HTTP access on the Mac, or as the upstream for either of the Tailscale examples below. The app listens on port `4410` inside the container. Mutagen listens on the Mac's loopback interface and reaches the app through the `share` helper's Docker connection. Docker publishes zero ports. The helper can forward traffic before you configure any file synchronization.

Run the following from the deployment directory. The example uses Mac port `4411` so a native service can keep listening on `4410` during a migration. Set `mac_port=4410` to use that port once it is free. If you move an existing forward, terminate it with `mutagen forward terminate mh-loopback` before creating it on the new port.

```sh
brew install mutagen-io/mutagen/mutagen
mutagen daemon start
export COMPOSE_FILE=compose.yaml:compose.loopback.yaml
docker compose --profile share up --no-build -d app share
container=$(docker inspect --format '{{.Name}}' "$(docker compose --profile share ps -q share)")
mac_port=4411
mutagen forward create --name mh-loopback "tcp:127.0.0.1:$mac_port" \
  "docker://node@${container#/}:tcp:127.0.0.1:4410"
curl -fsS "http://127.0.0.1:$mac_port/api/auth/status"
```

Expect `required: true`, `authenticated: false` and `remote: true`. Open the loopback URL and use the pairing token from `docker compose logs app`. The three ports in this guide serve different purposes. The app listens on container port `4410`, Mutagen selects the Mac loopback port, and Tailscale Serve selects the tailnet port. `MH_REMOTE_PORT` applies to the base Compose HTTPS configuration described below.

Keep the full `COMPOSE_FILE` list for updates and folder sharing, including any FUSE or site-specific overrides. You can put it in the deployment's `.env` to retain it across shell sessions. To start Mutagen at macOS login, run `mutagen daemon register` and configure Docker to start in the same user session. The forward uses the Compose container name so it can reconnect after replacement.

After a Docker restart, check `docker compose --profile share ps` and `mutagen forward list`. If the helper failed to join the app's network namespace, run `docker compose up -d app` followed by `docker compose --profile share up -d share`. Repeat the loopback check before switching a proxy upstream. [Mutagen installation](https://mutagen.io/documentation/introduction/installation/) · [Docker transport](https://mutagen.io/documentation/transports/docker/)

## Mac host with a Linux Caddy proxy

For a two-device tailnet, keep the existing public DNS record and TLS certificate on Linux.

```text
Browser → HTTPS harness.example.com → Caddy on Linux
        → encrypted tailnet → Mac TCP 14410
        → Mac loopback port (4411 in this example)
        → container 127.0.0.1:4410
```

On the Mac, set up and verify the loopback forward above, then expose it over the tailnet. Set `mac_port` to the port you selected for the forward.

```sh
tailscale serve --bg --tcp=14410 "tcp://127.0.0.1:${mac_port:-4411}"
tailscale serve status
```

Scope your tailnet grants so the Linux Caddy node can reach TCP 14410 on the Mac. Serve listens on the tailnet and the public entry point remains Linux Caddy. [Tailscale TCP forwarding](https://tailscale.com/docs/reference/tailscale-cli/serve)

On Linux, substitute the Mac’s actual MagicDNS name or Tailscale IP for `mac-host`. Check the new upstream before editing the existing Caddy site.

```sh
curl -fsS -H 'Host: harness.example.com' http://mac-host:14410/api/auth/status
```

Expect `required: true`, `authenticated: false` and `remote: true`. In the existing site block, set the upstream as shown below. Caddy preserves the public Host header for HTTP upstreams and handles WebSocket upgrades. The inter-machine connection travels over Tailscale.

```caddyfile
harness.example.com {
    reverse_proxy http://mac-host:14410
}
```

Validate and reload using the commands for your Caddy installation. For a systemd installation, run `caddy validate --config /etc/caddy/Caddyfile` and `sudo systemctl reload caddy`. Open the public URL, enter the current container pairing token and open a shell in a test session. Keep the old upstream configuration until these checks pass. To remove this forwarding path later, run `tailscale serve --tcp=14410 off` and `mutagen forward terminate mh-loopback` on the Mac. [Caddy reverse proxy](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)

## Tailnet-only access

With the [Mac loopback forward](#forward-a-mac-loopback-port), point Tailscale Serve at the selected Mac port. For a new route, run the commands below and follow the prompt to enable tailnet HTTPS if needed. If an existing Serve route already targets that port, verify it with `tailscale serve status`. Open the HTTPS URL printed by Serve. Access follows the tailnet’s grants. Passkeys enrolled at the public hostname and at the tailnet hostname are separate. [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)

```sh
tailscale serve --bg "http://127.0.0.1:${mac_port:-4411}"
tailscale serve status
```

Alternatively, Docker can run its own Tailscale node. Select the sidecar configuration from the deployment directory.

```sh
export COMPOSE_FILE=compose.yaml:compose.tailscale.yaml
docker compose up --no-build -d
docker compose logs tailscale
docker compose exec tailscale tailscale serve status
```

Follow the Tailscale login URL from the sidecar log and enable HTTPS for the tailnet. Use the printed `https://…ts.net` URL. The app binds `127.0.0.1:4410` inside the shared network namespace. The sidecar holds its device identity in a separate volume and provides HTTPS. This setup publishes zero Docker ports. [Tailscale container settings](https://tailscale.com/docs/features/containers/docker/docker-params)

## Provider access from the container

Harness sign-in and inference use different provider endpoints. If Codex sign-in succeeds but a turn or quota check times out, test `https://chatgpt.com` and `https://api.openai.com` from inside the `app` container. Compare the results with **Settings → Network**.

If your Docker network needs an outbound proxy, set `MH_OUTBOUND_PROXY` in the deployment’s `.env` to a proxy URL reachable from the container, such as `http://host.docker.internal:7890` on Docker Desktop when that host already serves a proxy on port 7890. Recreate `app` using the same Compose files you used to deploy it. Meta-Harness applies `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY=localhost,127.0.0.1,::1` to provider checks and harness subprocesses while keeping loopback traffic (the embedded MCP bridge, local tests, and port previews) direct. Confirm the proxy status in **Settings → Network**, then send a test turn to Codex.

### Fail-closed proxy mode

In remote Docker containers (`MH_REMOTE_ROOT` set), fail-closed mode is **enabled automatically** whenever `MH_OUTBOUND_PROXY` is configured—so transient connectivity-check failures (`https://www.gstatic.com/generate_204`) never silently drop back to direct host egress. Set `MH_OUTBOUND_PROXY_FAIL_CLOSED=0` only if you intentionally want direct fallback on proxy outages, or set `MH_OUTBOUND_PROXY_FAIL_CLOSED=1` to require an explicit proxy URL at startup (including on native CLI/desktop deployments). In fail-closed mode, **Settings → Network** reports **Proxy active (fail-closed)** or **Proxy unreachable (fail-closed)** and never clears proxy environment variables.

### Proxy-matched prompt and worker timezones

Every user turn can inject `<client_time_zone>...</client_time_zone>` into prompts, and workers inherit `TZ`. When an explicit outbound proxy (global or per-adapter) is active, Meta-Harness prevents browser-vs-proxy region mismatches by **never falling back to the browser's local timezone**:

1. **Per-adapter `timezone`** in `harnesses.toml` takes highest precedence when set.
2. **`MH_PROMPT_TIME_ZONE`** overrides the policy globally: `auto` (default, aligns with the active proxy's detected egress region or the browser timezone when unproxied), `none` / `off` (omits `<client_time_zone>` unless an adapter sets `timezone`), or an explicit IANA timezone such as `UTC` or `America/New_York`.
3. **Automatic proxy egress detection:** Unless `MH_PROXY_TIMEZONE_PROBE=0` is set, Meta-Harness probes the egress IP's IANA timezone strictly through the active proxy (`ipinfo.io`, `api.ip.sb`, `ipwho.is`) at startup and every 30 minutes, caches it per proxy URL, displays **Egress timezone** in **Settings → Network**, and applies it to `<client_time_zone>` and worker `TZ`. If detection fails or is disabled while proxied, `<client_time_zone>` is omitted rather than leaking the browser's timezone.

### Isolate container egress with a proxy sidecar

Environment variables alone cannot stop a subprocess that ignores `HTTP_PROXY` or resolves DNS directly. For kernel-enforced network and DNS isolation while keeping `127.0.0.1` unrestricted for unit tests, dev servers, and port previews, attach `app` to an `internal: true` Docker network using one of the bundled egress overrides:

- **Daily-driver SSRF & domain filtering (`compose.egress.yaml`):** Runs a Squid sidecar (`egress-proxy`) bridging the internal `egress` network and `egress_upstream`. The default [squid.conf](../deploy/egress/squid.conf) allows outbound HTTP/HTTPS while blocking loopback, RFC 1918 private subnets, CGNAT, and cloud metadata (`169.254.169.254`). Edit a local copy (or point `MH_EGRESS_PROXY_CONFIG` to it) to enable strict provider/registry domain allowlisting or `cache_peer` upstream chaining.
- **Multi-port real-IP & DNS isolation (`compose.egress-mihomo.yaml`):** Runs a read-only Mihomo sidecar (`egress-proxy`) bridging `egress` and `egress_upstream`, with `MATCH,REJECT` so traffic never falls back to `DIRECT`. Copy [mihomo.example.yaml](../deploy/egress/mihomo.example.yaml) to `./deploy/egress/mihomo.yaml` (or set `MH_MIHOMO_CONFIG`), fill in your upstream SOCKS5/HTTP proxies for ports `7890`–`7893`, and start the stack.

Both egress overrides work with `compose.loopback.yaml` (Mutagen) and `compose.fuse.yaml` (put `compose.fuse.yaml` and any AppArmor override last):

```sh
# Squid egress isolation with Mac Mutagen loopback forwarding
export COMPOSE_FILE=compose.yaml:compose.loopback.yaml:compose.egress.yaml
docker compose --profile share up --no-build -d app share egress-proxy

# Or Mihomo multi-port identity isolation (after creating ./deploy/egress/mihomo.yaml)
export COMPOSE_FILE=compose.yaml:compose.loopback.yaml:compose.egress-mihomo.yaml
docker compose --profile share up --no-build -d app share egress-proxy
```

> [!NOTE]
> Docker Compose cannot combine `networks: [egress]` with `network_mode: service:tailscale` from `compose.tailscale.yaml` on `app`. For remote browser access with egress isolation, use `compose.loopback.yaml` with host-side `tailscale serve` (see [Forward a Mac loopback port](#forward-a-mac-loopback-port)) or attach your HTTPS reverse proxy container to the `egress` network.

### Per-account proxy, timezone, and locale

Docker uses one profile per built-in harness at `profiles/<adapter-id>` under the Meta-Harness data directory. This is the former separate profile location. Docker overrides `profile_dir` for these harnesses and replaces the Antigravity `--gemini-dir` and `--app-data-dir` arguments with managed paths. Custom adapters using manual quotas keep their existing configuration. If you previously used the default CLI profile or a custom path, choose **Sign in** under **Settings → Harnesses**. Existing credentials stay in their original location.

When managing separate provider accounts on one container (for example with Mihomo listeners on ports `7891`–`7893`), configure each adapter in `/home/node/.config/meta-harness/harnesses.toml` (or `--config`):

```toml
[adapters.claude]
outbound_proxy = "socks5h://egress-proxy:7891"
timezone = "America/New_York"
locale = "en_US.UTF-8"

[adapters.codex]
outbound_proxy = "socks5h://egress-proxy:7892"
timezone = "America/Los_Angeles"
locale = "en_US.UTF-8"

[adapters.antigravity]
outbound_proxy = "socks5h://egress-proxy:7893"
timezone = "UTC"
locale = "C.UTF-8"
```

Use `socks5h://` so DNS lookups happen remotely through the proxy rather than inside the container. When `timezone` is omitted for an adapter with `outbound_proxy`, Meta-Harness automatically probes that proxy's egress timezone (unless `MH_PROXY_TIMEZONE_PROBE=0`) and applies it to both `<client_time_zone>` and worker `TZ` without leaking the browser's timezone. Meta-Harness applies each adapter's `outbound_proxy`, resolved `timezone` (`TZ`), and `locale` (`LANG`, `LC_ALL`) consistently across ACP turns, brokered terminals (blocking agent-supplied `HTTP_PROXY`/`NO_PROXY` overrides), live quota probes, model probes, conversation archive/delete helpers, and Web UI sign-in commands. Proxy URLs containing credentials are redacted to `host:port` in `/api/adapters` and the Settings UI.

### Verify egress isolation without breaking local tools

From inside the `app` container (`docker compose exec app sh`), confirm that unproxied external traffic fails while proxied provider checks and local loopback servers still work:

```sh
# 1. Direct external egress and DNS must fail on the internal Docker network:
curl --noproxy '*' --max-time 5 -I https://example.com && echo "UNEXPECTED DIRECT EGRESS" || echo "Direct egress blocked"

# 2. Proxied egress through the sidecar succeeds (use :7890 for Mihomo or :3128 for Squid):
curl --proxy http://egress-proxy:3128 --max-time 10 -s -o /dev/null -w '%{http_code}\n' https://api.anthropic.com/

# 3. Local loopback tests and dev servers remain unaffected:
python3 -m http.server 18080 --bind 127.0.0.1 >/dev/null 2>&1 &
pid=$!
curl --noproxy '*' -fsS http://127.0.0.1:18080/ >/dev/null && echo "Loopback OK"
kill "$pid"
```

## Backend RAM guard

To set a RAM guard for the backend process, add `MH_MAX_BACKEND_MEMORY_MIB=512` to the deployment’s `.env` and recreate `app`. Choose a positive whole number in MiB. The backend checks its resident memory before reporting readiness and once per second afterward, and exits with an error if a sample exceeds the limit. Leave the value empty to disable the guard. To cap total memory across the backend, agents, and terminal processes, set a separate container memory limit in Docker Compose.

## Workspace lifetime and recovery

After restarting the container, interrupted streaming replies offer **Resume**. Dispatch cards awaiting confirmation keep their actions. The backend waits for the user's decision before starting recovered work.

Archive and deletion close the session's connected and reconnectable Web Shells. Removing a member closes that member's shells. The server waits up to ten seconds for shell cleanup, including process exit and final SSH synchronization. If it cannot confirm cleanup, it keeps the checkout and reports the error. A later cleanup attempt can retry a failed SSH synchronization.

Archive checkpoints work on the managed branch and keeps the branch and chat history after pruning the checkout. Delete prunes managed checkouts and session branches. Detached or switched checkouts are preserved separately. A recovery notice can identify a Git ref under `mh-recovered/`, a private copy under `workspace-recovery` in the app data directory, or a retained Quick Session under `.mh-recovered` in the workspace directory. Keep the notice with the original revision. If recovery cannot be verified or private turn state needs attention, cleanup stops. For SSH repositories, inspect the saved Git refs on the SSH host. [Recovery instructions](https://github.com/pan2013e/meta-harness/blob/main/docs/USAGE.md#archiving-restoring--deleting-sessions)

The idle workspace scan can remove a clean local integration checkout and recreate it on demand. `git.idle_integration_ttl_hours` defaults to 72 hours. Set it to `0` to keep idle checkouts mounted or on disk. Open shells and active work prevent this cleanup. SSH workspaces stay outside the idle scan's removal path.

Git worktrees hosted in the container can use native reflinks when the workspace filesystem supports them. Their post-merge checks run under Landlock in the integration checkout. Keep check inputs in the project and write build outputs in that checkout or temporary storage. A seed directory can only include links that stay within that seed and outside Git and Meta-Harness metadata. Configure check commands and seed directories through the app, where Meta-Harness saves them in SQLite.

Dependency downloads share a cache per project. **Project defaults → Advanced → Dependency cache sharing** lets you isolate a project's caches per agent or share downloads with other projects that choose the same option. Agent logins and package-manager settings use private paths. Projects should use committed lockfiles and their package manager's locked install mode. Enable sharing for unverified downloads or compiler outputs only across projects and agents you trust to write to the same cache.

The compiler-cache option shares Go's build cache and the ccache directory. Each Rust worker runs its own sccache daemon with a 5 GiB disk limit, because that daemon starts the compiler with the filesystem permissions of its owner. Use copy-on-write seeding to reuse compiled Rust dependencies across workers.

Shared cache totals and a per-tool breakdown are available in **Settings → Storage & Data → Advanced**. Set `server.shared_dependency_cache_max_gib` in the server TOML to change the 20 GiB limit. Idle maintenance evicts the least recently used scopes first and defers work while a worker holds the shared-cache lease. A running build may temporarily take the cache beyond the limit.

Rust build seeds can reuse compiled dependencies across private Cargo homes with a toolchain that includes the [Cargo fingerprint fix](https://github.com/rust-lang/cargo/pull/17556). Set `trim-paths = "all"` in the project's Cargo profile and use that same profile and toolchain in the integration checkout and its member worktrees. Earlier Cargo versions can still reuse the dependency downloads. Each worktree keeps its own live `target/` directory.

### Enable virtual worktrees in Docker

The Docker image includes `fusermount3`. The host running Docker, or its Linux VM, must expose `/dev/fuse`. Keep your deployment directory, project name, transport, profiles, and site-specific files such as custom mounts. Start with your existing ordered file list, add `compose.fuse.yaml`, and put any file that sets app security options last.

The examples below cover stock deployments. Pick the one for your transport. Explicit `-f` flags replace the entire `COMPOSE_FILE` list, so add a flag for **every** local override before running the command. Check the resulting mounts and network with the same flags and `docker compose config` first.

```sh
# Local HTTPS or a reverse proxy on the Docker host
docker compose -f compose.yaml -f compose.fuse.yaml up --no-build -d

# Mac loopback with the Mutagen share helper
docker compose -f compose.yaml -f compose.loopback.yaml -f compose.fuse.yaml \
  --profile share up --no-build -d app share

# Docker Tailscale sidecar
docker compose -f compose.yaml -f compose.tailscale.yaml -f compose.fuse.yaml up --no-build -d
```

If you use `COMPOSE_FILE`, save the complete ordered list in `.env`. Update any exported `COMPOSE_FILE` in your shell to match, or run `unset COMPOSE_FILE` to use the saved value. Shell variables take precedence over `.env`. Omit the `-f` flags when using this method. Keep `--profile share` for Mutagen. The image update helper reads the file list from the running service, so recreate it with the new list before later updates.

The override gives `app` access to `/dev/fuse` and adds `SYS_ADMIN`. It clears the app's default `no-new-privileges` option so the setuid mount helper can acquire that capability. Use this mode for a trusted single-owner deployment.

On hosts where AppArmor blocks the mount, ask the Docker host administrator to load a confined profile for the app that permits its required FUSE mount operations. In a separate Compose file, set `services.app.security_opt` to the loaded profile. Use the name your administrator provides. [Docker AppArmor documentation](https://docs.docker.com/engine/security/apparmor/)

```yaml
services:
  app:
    security_opt:
      - apparmor=meta-harness-fuse
```

Add this file last in the `-f` arguments or `COMPOSE_FILE`. The FUSE override resets the app's security options, so include any other application security options you need in the final file. Keep the rest of the deployment confined and use native worktrees if the host cannot allow FUSE within its policy.

Choose **Virtual** in the workspace backend controls to use virtual worktrees (Beta). Native worktrees remain the default. Mounted virtual workspaces pin the shared blob cache until they are unmounted.

### Connect to a Git repository over SSH

**SSH workspaces (Beta)** open Git repositories through system OpenSSH on the backend machine. In a container, set `MH_ALLOW_REMOTE_SSH=1` in the deployment’s `.env` and recreate `app`. Configure a dedicated SSH identity and verified `known_hosts` records for the container user. Keep the host’s general-purpose `.ssh` directory outside the container. The connection uses batch authentication and strict host-key checking. Agent and X11 forwarding and SSH port forwards are disabled. The project records store the target and absolute repository path. Use **Test Connection & Driver** to verify the SSH connection and the local filesystem driver.

For brokered SSH terminals and remote post-merge checks, the local OpenSSH process receives read access to the container user's `$HOME/.ssh`. This grant applies only to the transport. Keep the files OpenSSH needs under that directory.

Apply the [FUSE Compose override](#enable-virtual-worktrees-in-docker) before opening an SSH project. The SSH host needs a POSIX shell, Git with the `files` ref backend, and permission to create linked worktrees. Enable SSH terminal allocation for Web Shell. Harness sign-in and inference processes live on the backend. Workspace commands and checks execute in linked worktrees with the SSH account's permissions. An ACP member needs an unrestricted writable turn and a command directory inside its checkout to use its SSH terminal. Browser preview ports refer to the backend container’s loopback interface.

The broker sends file changes and deletions before launching a command. It pulls back tracked changes and new non-ignored files when the command exits. An open SSH Web Shell shares its remote checkout with session commands and Git operations. The final Web Shell pull preserves newer edits on the local mount. Avoid editing the same file in both places at once. Use the remote repository's ignore rules for new build outputs that should stay on the SSH host.

Stop external edits before archiving or deleting an SSH checkout. Move separate nested repositories somewhere safe first. Cleanup rechecks the saved branch, revision, staged entries, and working files before removal. It uses `mktemp`, `mkfifo`, and a SHA-256 utility (`sha256sum`, `shasum`, or `sha256`). Preserving and checking untracked or ignored files requires a `tar` implementation that accepts a NUL-delimited file list and `--no-recursion`. Large build directories can take time to check.

If synchronization is unconfirmed, let the remote operation finish and retry. If a disconnected host leaves a stale synchronization lock, preserve the checkout and have the host administrator verify that no operation is still using it before clearing the stale lock.

## Preview a demo running in the container

Turn this on only for remote Docker deployments. Native CLI and desktop users can open the regular localhost URL directly.

1. Set `MH_PORT_PREVIEW_PORTS=5173,8000-8010,9999` in the deployment’s `.env`, then recreate `app`. Enable only the ports you intend to preview using comma-separated ports and inclusive ranges. Meta-Harness excludes privileged ports, `4410`, `4411`, the configured published app port, the running backend listener, and the embedded MCP bridge port. The existing workspace hostname and reverse proxy serve the preview paths.
2. The agent reads `MH_PORT_PREVIEW_PORTS` from its environment, starts an HTTP server on an allowed loopback port, and posts its URL, such as `http://localhost:9999/`, in chat. Agent processes and their brokered commands receive the filtered value after reserved ports are removed.
3. Click the rewritten link while signed in. The demo opens in a sandboxed workspace tab inside Meta-Harness. The signed grant binds access to the workspace hostname, session, port, and originating login. Its lifetime is up to 30 minutes, with earlier revocation on logout, session archive, or login revocation. Active HTTP streams and WebSockets recheck the grant at least every ten seconds. Common root-relative assets and WebSocket-based reload work through the prefix. Apps that require browser storage, service workers, upstream login cookies, or an origin-root router may need a preview-friendly configuration.

The preview header identifies the serving checkout, commit, and any Git changes it can detect. A demo running from a separate clone can still open. Its header says **Outside managed checkout** and warns that the page may differ from the integration checkout.

If the connection check fails, the workspace tab displays **No demo is responding on port …**. Start the demo on that port and choose **Retry**. If you return to a loaded preview and the background check fails, the tab keeps the existing page visible. Choose **Refresh preview** to reload it or renew an expired link. The initial connection check opens TCP without requesting a demo page. A direct preview URL or a server that stops after the check can still produce HTTP 502. A running demo's HTTP 404 is forwarded to the preview.

A detached demo can keep running while its agent hibernates. Ask the same session member to stop the demo when you are done. Archiving the chat, removing the member, or stopping Meta-Harness also stops its detached processes.

For a demo that should survive hibernation, redirect stdin from `/dev/null` and stdout and stderr to a log outside the directory you are serving. If the preview stops loading while the process is still listed, run `curl --noproxy '*' --max-time 5 http://127.0.0.1:8000/` inside the container with your demo's port. An empty reply means the demo accepted the connection and closed it before returning HTTP. Check the demo logs and restart the demo if needed.

## Reverse proxy on the Docker host

Run `docker compose -f compose.yaml up --no-build -d` to use the base configuration. Docker publishes HTTPS on **host** `127.0.0.1:4411`. Only this configuration uses `0.0.0.0:4410` **inside** the container so the Docker bridge can deliver connections. Set `MH_REMOTE_PORT` in `.env` to change the host port. The image alone defaults to a loopback listener.

Copy the upstream certificate with `docker compose -f compose.yaml cp app:/home/node/.local/share/meta-harness/tls/cert.pem ./mh-upstream.pem`. Configure your local HTTPS reverse proxy to trust this certificate, verify the upstream name `localhost`, preserve the browser's Host header and forward WebSockets. The generated certificate is valid for one year. You can supply your own managed certificate using the server’s `--tls-cert` and `--tls-key` flags. On a host running Tailscale, `tailscale serve --bg https+insecure://localhost:4411` skips certificate verification on the loopback hop. Substitute the configured host port if you changed it. [Tailscale local HTTPS targets](https://tailscale.com/docs/reference/tailscale-cli/serve)

## Update a deployment

Use **Settings → About → Check for image update** to compare the running Meta-Harness version with the latest stable release and its GHCR image for the running architecture. **Check CLI version** in Harnesses & Models reports installed and published agent versions. The web UI offers version checks for image-supplied binaries. Replace the container on the Docker host to install the new versions.

Before replacing the container, back up the `workspace` and `runtime` volumes. A schema upgrade also creates a private SQLite snapshot in `backups/` beside the database. The snapshot includes committed write-ahead log changes. The backend verifies it before migrating. A database rollback requires restoring the database separately from the image. [Database backup and restore instructions](https://github.com/pan2013e/meta-harness/blob/main/docs/USAGE.md#database-upgrade-backups)

Use **Settings → About → Export diagnostics** before restarting to preserve the available operational events. The downloadable JSON includes version, platform, availability, and resource counts, with up to 500 predefined events from the current process. Review it before sharing. Keep database backups and settings exports private. [Diagnostics report](https://github.com/pan2013e/meta-harness/blob/main/docs/USAGE.md#sharing-a-diagnostics-report)

If you use the Mutagen helper and are upgrading from v0.18.2, use the manual procedure below to refresh `compose.yaml` from the new image. The updated Compose file gives the helper its own home directory.

Finish active work, back up your deployment settings, and run the following on the host from the deployment directory. Substitute the version reported in Settings. The helper requires Node.js, pulls the selected image and verifies its version and Landlock support before replacement, reuses the running project's Compose files and named volumes, recreates the app and any active share helper, and checks startup before updating `MH_IMAGE` in `.env`. If startup fails, it attempts to restore the previously running image. Existing PTY connections end during replacement.

```sh
node scripts/update-container.mjs X.Y.Z
```

Docker automatically reuses cached image layers. Starting with releases that ship the updated helper, run the same command with your current version after a tools-only refresh. The helper compares image IDs and replaces the container when the ID changes. If the replacement fails, it restores the exact previous local image.

App-only releases can reuse the runtime and harness layers. A tools-only refresh preserves the application and system layers and the harness layers that have not changed. Each stable release lists the exact CLI and ACP launcher versions verified on Linux AMD64 and ARM64. The release job sends ACP `initialize` and `session/new` in an isolated profile with the network disabled. Codex and Antigravity use placeholder keys confined to the probe. Every launcher must open a session before release. Tools-only refreshes run the same checks and record their versions in the workflow summary. Provider sign-in and prompt testing follow the [manual checklist](https://github.com/pan2013e/meta-harness/blob/main/docs/RELEASE-CHECKLIST.md).

For a deployment created before this helper shipped, or to apply custom Compose changes, use the manual procedure below.

Copy the new release's deployment files into a separate directory first. Replace unmodified stock Compose files with the versions shipped with the new image. Review local Compose settings and carry forward the [package allowlist override](#install-development-tools) if you use a custom catalog. Keep the existing deployment directory, project name and local settings in `.env`, then update `MH_IMAGE` to the new version. This preserves the workspace and runtime volumes.

Pull and recreate with the complete file list and profiles used at startup. If you started with explicit `-f` flags, repeat **all** of them on both commands. For example, a base HTTPS deployment with just the FUSE override uses

```sh
docker compose -f compose.yaml -f compose.fuse.yaml pull
docker compose -f compose.yaml -f compose.fuse.yaml run --rm --no-deps -T --entrypoint meta-harness app container-preflight &&
docker compose -f compose.yaml -f compose.fuse.yaml up --no-build -d
```

If you saved the full list in `COMPOSE_FILE` in `.env`, clear any stale shell override first. The following example assumes no extra profiles. Add `--profile share` after `docker compose` on both commands when using the share helper.

```sh
unset COMPOSE_FILE
docker compose pull
node scripts/update-container.mjs preflight &&
docker compose up --no-build -d
```

For Mac loopback forwarding, keep `compose.loopback.yaml` in `COMPOSE_FILE` and include `--profile share`. For the Docker Tailscale sidecar, keep `compose.tailscale.yaml`. For egress proxy isolation, keep `compose.egress.yaml` or `compose.egress-mihomo.yaml`. Preserve the [FUSE and AppArmor override order](#enable-virtual-worktrees-in-docker) if you use either override. Verify the active URL and pairing after the containers are recreated.

If you are upgrading from a pre-0.18.2 Debian 12 image, recreate project virtual environments that reference its system Python. The current image uses Debian 13. The host update continues to reuse the workspace and runtime volumes.

## Pairing, passkeys and logout

### Offline recovery for a passkey-only Hub

Use a trusted terminal on the Docker host. Stop the Hub, then run the same container image as the usual non-root service user with the same private data volume and remote workspace mount. Only one Hub or sign-in command can hold the login lock. Use the Hub's browser-facing HTTPS origin, including any non-default port.

Run `meta-harness recover-passkeys https://hub.example` inside that stopped service's one-off container. The command revokes remembered logins and prints a private link. Restart the Hub and open the link within ten minutes. Choose **Register replacement passkey**, then sign in separately. The link grants no API access. A second recovery command invalidates the first link.

Successful registration disables the previous passkeys at the recovered address while retaining their records and labels. Other addresses keep their stored credentials and cannot sign in. An expired link or failed registration leaves the old keys unchanged.

To explicitly return to token pairing instead, stop the service and run `meta-harness disable-passkey-only` with the same mounts and user. This revokes previous logins and outstanding recovery links. Restart the Hub. Protect the pairing token as an owner credential.

### Pairing-enabled Hubs

Use the token in the latest pairing URL in `docker compose logs app`. Open the browser-facing HTTPS URL, or the local HTTP URL if you are pairing on the Mac through the loopback forward, and enter the token. Keep the pairing URL private. In **Settings → Authentication**, choose **Add passkey** on your intended hostname and complete the device prompt. On the next visit, choose **Sign in with a passkey**. Browsers without the WebAuthn JSON methods and IP-address deployments can use token pairing.

On the public HTTPS hostname, Authentication lists the registered passkeys, their names and their last use when known. Remove a key by verifying with a passkey or entering the current pairing token. Removing the last key leaves token pairing available.

The default token changes on server restart. Starting with v0.16.2, set `MH_PERSIST_PAIRING_TOKEN=1` in the deployment's `.env` and recreate the app with the same Compose files and profiles. The remote server generates a token on first startup with this setting and saves it inside the runtime volume. The default path is `/home/node/.local/share/meta-harness/pairing-token`. The token survives restarts and container replacement that reuses the volume. To rotate it, stop the app, remove the token file from the runtime volume, then start the app again. A token supplied explicitly with `--auth-token` takes precedence over the saved token.

Remote HTTPS sign-in offers **Remember this device for 30 days** for pairing and passkeys. A remembered login survives browser and server restarts when the deployment keeps its runtime volume. An ordinary browser session expires within 24 hours and ends on server restart. Rotating an explicitly configured or saved pairing token invalidates remembered sessions at startup.

**Settings → Authentication → Signed-in devices** shows the browser, OS, sign-in time, last authenticated request and expiry. Location uses the browser’s reported time zone. A user can opt to share approximate coordinates, rounded on their device to whole degrees. **Revoke** ends that login and closes its open chat and terminal connections. **Workspace → Log out** signs out the current browser.

Five failed remote sign-in attempts within ten minutes trigger a ten-minute cooldown for that browser or source IP. Behind a proxy, the default source is the connecting peer. Set `MH_TRUSTED_PROXIES` in the Compose environment to the comma-separated IP ranges of your controlled proxy hops when forwarding individual client addresses. Use narrow ranges, such as a single proxy address with `/32` or `/128`. Each trusted hop must set or append the observed client address to `X-Forwarded-For`. The server walks the chain from the nearest peer to the first untrusted address. A shared proxy or NAT can group multiple browsers under one address. API bearer credentials use the same source limit. Adding a passkey after five minutes or after restoring a remembered server login requires identity verification. Signing out also invalidates new requests using that browser’s preview links.

## Share a Mac folder, including the home folder

The default workspace is an empty Docker volume at `/workspace`. You can clone projects there directly. To share existing Mac files, install Mutagen and select the source with Node.js 24 on the Mac while the Docker volume is empty.

```sh
node scripts/share-workspace.mjs "$HOME"
```

You can select a project subtree instead. Pass additional private paths as subsequent arguments, including custom app data or harness profiles outside their usual locations. The script also honors the app and harness directory overrides exported in the launching shell.

```sh
node scripts/share-workspace.mjs "$HOME/Projects" "$HOME/Projects/private-client"
```

The helper synchronizes ordinary files and new directories in both directions. The app and agents see a Docker volume. The host runs Mutagen with the exclusions, and the transfer helper has its own home directory. In the Mac loopback setup it shares the app’s network namespace to forward traffic. In the base setup its network is disabled. Whole-home sharing skips top-level dotfiles and dot-directories, Library, Applications, AppData and bin. The deployment directory is private. Known credential, harness and Meta-Harness directories are also excluded below the chosen root. Symlinks and VCS metadata are excluded from synchronization. Initialize Git inside the container for an imported folder, or clone in the container when you need its original history. Use `mutagen sync list` to inspect initial progress and any conflicting edits. Large home folders require space for a second copy of the included files. [Mutagen ignores](https://mutagen.io/documentation/synchronization/ignores/) and [Docker transport](https://mutagen.io/documentation/transports/docker/)

In the remote folder picker, **Shared workspace** and `~` refer to `/workspace`. The shell’s `$HOME` is `/home/node`. The app, its agents and tools use that separate persistent home for settings, SQLite, harness credentials, Quick Sessions and user-installed programs. Sign in to the harnesses in this instance. A paired remote user has shell access as that container user and can access its runtime data. The Mac's native profile and application data stay on the Mac.

## Develop Meta-Harness in its own workspace

The image includes GitHub CLI, sccache, and stable Rust with Cargo, rustfmt, and Clippy on AMD64 and ARM64. The toolchain is part of the read-only image. Upgrade the image to update it. Package downloads and build products need writable space. Allow several GiB for a clean build. [Rust build cache](https://github.com/pan2013e/meta-harness/blob/main/docs/DEVELOPMENT.md#toolchain)

Ordinary local coding turns share dependency downloads within their project. The owner’s shell, per-agent configuration and credentials remain isolated. **Project defaults → Advanced** can isolate downloads by agent or share them across opted-in projects. Anyone who can write a shared cache can affect other workers using it. Keep weakly verified package caches and compiled-output caches isolated unless you trust the other writers. Use project lockfiles and verified package sources. **Storage & Data** reports shared usage and offers cleanup when agent turns, detached services and shells are idle. Deleting a chat removes its private tool cache. Archived chats retain private tool caches for seven days. Worktrees keep separate output directories such as `target` and `node_modules`.

Idle maintenance targets 20 GiB of shared cache storage and evicts the least recently used project or global cache scope first. Configure the target with `server.shared_dependency_cache_max_gib` in the server configuration. It can be exceeded while workers hold cache leases. Set it to 0 to disable automatic eviction.

Use **Settings → GitHub** to sign in on the container, then **Clone repository** to open a project under `/workspace`. A public repository also works by URL without signing in. GitHub CLI can store the login in plaintext in the persistent runtime volume. Protect that volume. Leave agent access off unless you intend to delegate the account's repository permissions. See the [GitHub connection guide](https://github.com/pan2013e/meta-harness/blob/main/docs/USAGE.md#connect-github).

In a local Web Shell at the Meta-Harness checkout root, run

```sh
node scripts/version.mjs --check
(cd web && npm ci && npm run typecheck && npm test && npm run build)
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The server embeds the built web assets. Build the web app first whenever they change. On a small machine, lower Cargo parallelism with `CARGO_BUILD_JOBS=2`. Use separate data, configuration, workspace directories, and a different port for a development instance. Keep the running workspace available while testing. For the full Linux mount and SSH integration checks, use a host with FUSE and a loopback OpenSSH server as in CI.

### Executor verification

From a Docker **agent executor**, use the checkout's fixture runner at the repository root. Run ordinary Git operations outside the runner.

```sh
bash scripts/test-in-executor.sh --probe
bash scripts/test-in-executor.sh --check
bash scripts/test-in-executor.sh -- cargo build --locked --bin meta-harness --bin mh-test-fixture
bash scripts/test-in-executor.sh --probe
bash scripts/test-in-executor.sh -- cargo test --locked -p mh-acp --lib deleting_a_native_checkout_reclaims_build_outputs_and_keeps_other_ignored_files
```

The runner creates executable fixtures under ignored `target/`, clears repository-specific Git variables in the subprocess and compares HEAD, staged entries and status on exit. A probe commit goes to a disposable repository. `PASS` means the indicated operation succeeded, `UNAVAILABLE` identifies missing prerequisites, and `FAIL` returns a nonzero status for a broken check. A clean checkout initially lacks the compiled worker and browser binaries. Repeat the probe after building. Startup checks do not certify the full suites.

| Domain | Fast check after setup | Required verification |
| --- | --- | --- |
| Store and core | `bash scripts/test-in-executor.sh -- cargo test --locked -p mh-store` | CI runs all workspace tests. |
| Dispatch | `bash scripts/test-in-executor.sh -- cargo test --locked -p mh-server --test e2e_switch dispatch_settings` | CI runs cancellation and recovery with mock ACP. |
| UI | `bash scripts/test-in-executor.sh -- npm --prefix web test -- App.test.tsx` | CI installs browser libraries, probes launch, loopback and online state, then runs all five profiles, including the Session settings accessibility scan. |
| Linux workers | `--probe` starts and shuts down a nested scope using the local debug binary. | Linux CI runs `cargo test --locked -p mh-server --test linux_worker_scope`. Release builds additionally verify the runner and nested startup under a real outer worker policy in a fresh container. |
| Host facilities | `--probe` tests PTY allocation, access to FUSE and loopback TCP plus SSH executables separately. | Linux CI exercises the restricted PTY, actual FUSE mounts and SSH login. |

Push a PR to run the matrix or use `gh workflow run ci.yml --ref BRANCH` and inspect the CI run in Actions. For a clean deployment rehearsal use `gh workflow run release-build.yml --ref BRANCH -f publish=false`. These jobs run on separate hosts. Keep the production container restrictions and browser sandbox settings unchanged. A failure during a Firefox accessibility scan after startup is a browser-test failure. Inspect its Playwright trace separately from missing libraries or a failed online-state probe.

For a review, run `bash scripts/test-in-executor.sh --check` from your own writable checkout. The helper uses that checkout’s `target` for Cargo outputs and executable temporary fixtures. The direct compiler cache stays under `.sccache/direct`. A long Linux checkout path selects an abstract socket keyed by user and checkout. If the cache server is unavailable, use `bash scripts/test-in-executor.sh -- env RUSTC_WRAPPER= cargo test --locked -p mh-core` for an individual diagnostic run. Leave checkout permissions, temporary mount flags, and the CI cache gate unchanged.

`--check` runs the version check, frontend checks and build, Rust formatting and Clippy, and the core and store tests. Use `--` for targeted tests that fit the executor's permissions. A full `cargo test --locked --workspace` run needs the Linux CI environment or an equivalent separate test host. PTY and Web Shell fixtures need access to a pseudoterminal, virtual worktree tests need a usable FUSE device, loopback SSH tests need an OpenSSH server, and worker-scope tests need their own writable fixture home and supported Landlock scope. The production image and executor can have fewer capabilities than this test environment.

## Install development tools

The AMD64 and ARM64 images include Debian Chromium Headless Shell, Fontconfig, Liberation and DejaVu, Noto Sans CJK, and Noto Color Emoji. Common system font names resolve to sans-serif fonts for Latin and CJK text. Use `/usr/bin/chromium-headless-shell` as the executable path in Playwright or Puppeteer.

The default container runs with dropped capabilities and `no-new-privileges`. For trusted local development pages, launch Chromium with a temporary profile:

```bash
chromium-headless-shell --no-sandbox --disable-dev-shm-usage \
  --user-data-dir="$(mktemp -d /tmp/chromium-profile.XXXXXXXX)" \
  --dump-dom http://127.0.0.1:3000
```

For untrusted pages, use a browser environment where Chromium’s own sandbox is available.

The image includes Node.js 24, npm, Codex and Claude Code with their ACP drivers, Antigravity CLI (`agy acp`), GitHub CLI (`gh`), Bubblewrap (`bwrap`), `fusermount3`, stable Rust (`rustc`, `cargo`, `rustfmt`, `clippy`), Python 3, **uv and uvx**, Git, OpenSSH client, Bash, GCC/G++, Make, CMake, pkg-config, curl, jq, pipx, ripgrep, and standard Linux network, process, and file utilities (`ss`, `ip`, `ping`, `dig`, `nc`, `lsof`, `ps`, `pkill`, `fuser`, `file`, `rsync`, `zip`, `xz`). In **Settings → Packages**, select **Install** beside an approved command. Pixi installs the package and its native dependencies from conda-forge as the container user. The catalog also includes Git LFS, delta, fzf, tree, tmux, rclone, Pandoc, Graphviz, yq and other development tools. Tools in `~/.pixi/bin` are available to both agents and interactive shells. Their environments and executable wrappers survive container replacement in the runtime volume.

The image supplies the default package allowlist. To use your own list, edit the `deploy/packages.json` file from the release bundle and include this Compose override alongside your existing Compose files. Each entry specifies a conda-forge package name and the executable it provides, such as `{"name":"zoxide","executable":"zoxide"}`. Choose packages published for your deployment architecture.

```yaml
services:
  app:
    environment:
      MH_PACKAGE_ALLOWLIST: /etc/meta-harness/custom-packages.json
    volumes:
      - type: bind
        source: ./deploy/packages.json
        target: /etc/meta-harness/custom-packages.json
        read_only: true
        bind:
          create_host_path: false
```

An explicitly configured allowlist must be readable and valid. Deployments that still use the legacy mount at `/etc/meta-harness/packages.json` use the mounted list when present and the bundled list if the path disappears. Recreate the app with the active Compose files and profiles after replacing the host file so the mount picks up the replacement.

The web shell also supports ordinary user installs with `uv tool install ruff` and `npm install -g typescript`. For project libraries, use `uv add` or `npm install` in the project directory. These commands run with the paired user's container permissions.

Operators who need to customize the base OS can build from a source checkout using the optional `compose.build.yaml` override and the `EXTRA_APT_PACKAGES` build argument. Release deployments use the published image.

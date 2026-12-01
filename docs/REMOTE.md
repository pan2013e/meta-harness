# Deploy a remote workspace

Meta-Harness runs the public workspace, harnesses, Git and web shell as the unprivileged `node` user inside a Linux container. The native Mac app and its database stay separate. Start the container alongside the native service and switch the proxy upstream after verifying pairing and a test chat. Use a current Docker Engine and Compose with support for the `!reset` override.

## Download a release

Choose a version from GitHub Releases and substitute it for `X.Y.Z`. Docker pulls the matching Linux ARM64 or AMD64 image from GHCR. The image includes the Compose files, package allowlist and optional Mac folder-sharing helper. Copy them to a fresh deployment directory to get started. [GitHub Releases](https://github.com/pan2013e/meta-harness/releases) · [Docker copy reference](https://docs.docker.com/reference/cli/docker/container/cp/)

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

For v0.15.0, get the Compose files from that release's deployment bundle. [v0.15.0 assets](https://github.com/pan2013e/meta-harness/releases/tag/v0.15.0)

## Mac mini running Meta-Harness, Linux running Caddy

For a two-device tailnet, keep the existing public DNS record and TLS certificate on Linux.

```text
Browser → HTTPS harness.example.com → Caddy on Linux
        → encrypted tailnet → Mac TCP 14410
        → Mac 127.0.0.1:4411 → container 127.0.0.1:4410
```

On the Mac, run these commands from the deployment directory. Mutagen provides the loopback forward through Docker. The container publishes zero ports. The forward uses the Compose container name so it reconnects after a rebuild.

```sh
brew install mutagen-io/mutagen/mutagen
export COMPOSE_FILE=compose.yaml:compose.loopback.yaml
docker compose --profile share up --no-build -d app share
container=$(docker inspect --format '{{.Name}}' "$(docker compose ps -q share)")
mutagen forward create --name mh-loopback tcp:127.0.0.1:4411 \
  "docker://node@${container#/}:tcp:127.0.0.1:4410"
tailscale serve --bg --tcp=14410 tcp://127.0.0.1:4411
tailscale serve status
docker compose logs --tail=30 app
```

Keep `COMPOSE_FILE` set for subsequent Compose and folder-sharing commands. For an unattended Mac, keep Docker and the Mutagen daemon available under the service account after reboot. Check the forward with `mutagen forward list`. Scope your tailnet grants so the Linux Caddy node can reach TCP 14410 on the Mac. Serve listens on the tailnet and the public entry point remains Linux Caddy. [Tailscale TCP forwarding](https://tailscale.com/docs/reference/tailscale-cli/serve)

On Linux, substitute the Mac’s actual MagicDNS name or Tailscale IP for `mac-mini`. Check the new upstream before editing the existing Caddy site.

```sh
curl -fsS -H 'Host: harness.example.com' http://mac-mini:14410/api/auth/status
```

Expect `required: true`, `authenticated: false` and `remote: true`. In the existing site block, set the upstream as shown below. Caddy preserves the public Host header for HTTP upstreams and handles WebSocket upgrades. The inter-machine connection travels over Tailscale.

```caddyfile
harness.example.com {
    reverse_proxy http://mac-mini:14410
}
```

Validate and reload using the commands for your Caddy installation. For a systemd installation, run `caddy validate --config /etc/caddy/Caddyfile` and `sudo systemctl reload caddy`. Open the public URL, enter the current container pairing token and open a shell in a test session. Keep the old upstream configuration until these checks pass. To remove this forwarding path later, run `tailscale serve --tcp=14410 off` and `mutagen forward terminate mh-loopback` on the Mac. [Caddy reverse proxy](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)

## Tailnet-only access

With the same Mac loopback forward, use `tailscale serve --bg http://127.0.0.1:4411` to open the HTTPS URL printed by Serve. Access follows the tailnet’s grants. Passkeys enrolled at the public hostname and at the tailnet hostname are separate. [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)

Alternatively, Docker can run its own Tailscale node. Select the sidecar configuration in a fresh shell.

```sh
export COMPOSE_FILE=compose.yaml:compose.tailscale.yaml
docker compose up --no-build -d
docker compose logs tailscale
docker compose exec tailscale tailscale serve status
```

Follow the Tailscale login URL from the sidecar log and enable HTTPS for the tailnet. Use the printed `https://…ts.net` URL. The app binds `127.0.0.1:4410` inside the shared network namespace. The sidecar holds its device identity in a separate volume and provides HTTPS. This setup publishes zero Docker ports. [Tailscale container settings](https://tailscale.com/docs/features/containers/docker/docker-params)

## Reverse proxy on the Docker host

With the base `compose.yaml`, run `docker compose up --no-build -d`. Docker publishes HTTPS on **host** `127.0.0.1:4411`. Only this configuration uses `0.0.0.0:4410` **inside** the container so the Docker bridge can deliver connections. Set `MH_REMOTE_PORT` to change the host port. The image alone defaults to a loopback listener.

Copy the upstream certificate with `docker compose cp app:/home/node/.local/share/meta-harness/tls/cert.pem ./mh-upstream.pem`. Configure your local HTTPS reverse proxy to trust this certificate, verify the upstream name `localhost`, preserve the browser's Host header and forward WebSockets. The generated certificate is valid for one year. You can supply your own managed certificate using the server’s `--tls-cert` and `--tls-key` flags. For Tailscale already installed on this host, `tailscale serve --bg https+insecure://localhost:4411` also supports the generated loopback certificate. [Tailscale local HTTPS targets](https://tailscale.com/docs/reference/tailscale-cli/serve)

## Update a deployment

In the existing deployment directory, update the version in `MH_IMAGE` in `.env`. Keep the Compose files and project name you used to start the deployment. Pull images and recreate the active services with the same options and profiles used at startup. Compose reuses the workspace and runtime volumes.

```sh
docker compose pull
docker compose up --no-build -d
```

For the Mac mini setup, set `COMPOSE_FILE=compose.yaml:compose.loopback.yaml` and include `--profile share` with both commands. To review changes to the supplied Compose files or package allowlist, copy the new image's deployment files into a fresh directory and merge the changes you need.

## Pairing, passkeys and logout

Use the token in the latest pairing URL in `docker compose logs app`. The default token changes on server restart. Open your intended HTTPS hostname and enter the token. In **Settings → Authentication**, choose **Add passkey** and complete the device prompt. On the next visit, choose **Sign in with a passkey**. Browsers without the WebAuthn JSON methods and IP-address deployments can use token pairing.

**Log out** revokes that browser session on the server and closes its open chat and terminal connections. Other devices keep their sessions. Pairing tokens and enrolled passkeys can sign in again. The database retains registered public keys across restarts. Protect the container's runtime volume as account data.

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

## Install development tools

The image includes Node.js 24, npm, Codex and its ACP driver, Python 3, **uv and uvx**, Git, OpenSSH client, Bash, GCC/G++, Make, CMake, pkg-config, curl, jq, pipx and ripgrep. In **Settings → Packages**, select **Install** beside an approved command. Pixi installs the package and its native dependencies from conda-forge as the container user. SQLite, FFmpeg, Ruff, ShellCheck, bat and fd are included in the default catalog. Tools in `~/.pixi/bin` are available to both agents and interactive shells. Their environments and executable wrappers survive container replacement in the runtime volume.

To extend the Settings catalog, edit `deploy/packages.json` on the Docker host. Each entry specifies a conda-forge package name and one command it provides, for example `{"name":"fzf","executable":"fzf"}`. Use packages published for the deployment architecture. Compose mounts the catalog read-only. Recreate the app after replacing the file so the bind mount points to the new file, then reopen Settings.

The web shell also supports ordinary user installs with `uv tool install ruff` and `npm install -g typescript`. For project libraries, use `uv add` or `npm install` in the project directory. These commands run with the paired user's container permissions.

Operators who need to customize the base OS can build from a source checkout using the optional `compose.build.yaml` override and the `EXTRA_APT_PACKAGES` build argument. Release deployments use the published image.

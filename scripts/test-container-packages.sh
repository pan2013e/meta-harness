#!/usr/bin/env bash
# Run on a disposable Docker builder before publishing each native architecture.
set -euo pipefail
image=${1:?image required}
volume=$(docker volume create)
container=""
deployment=$(mktemp -d)
cleanup() {
  if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null; fi
  docker volume rm "$volume" >/dev/null
  rm -rf -- "$deployment"
}
trap cleanup EXIT

container=$(docker create "$image")
docker cp "$container:/usr/local/share/meta-harness/deployment/." "$deployment/"
docker rm "$container" >/dev/null
container=""
test -s "$deployment/deploy/packages.json"
test -s "$deployment/deploy/tailscale/serve.json"
test -s "$deployment/compose.fuse.yaml"
test -s "$deployment/scripts/share-workspace.mjs"
test -s "$deployment/scripts/update-container.mjs"
test -s "$deployment/docs/REMOTE.md"
(
  cd "$deployment"
  export MH_IMAGE="$image"
  docker compose -f compose.yaml config --quiet
  docker compose -f compose.yaml -f compose.loopback.yaml config --quiet
  docker compose -f compose.yaml -f compose.tailscale.yaml config --quiet
  docker compose -f compose.yaml -f compose.loopback.yaml -f compose.fuse.yaml config --quiet
)

start() {
  container=$(docker run -d --init --read-only --tmpfs /tmp --cap-drop=ALL --security-opt=no-new-privileges \
    -v "$volume:/home/node" -e MH_REMOTE_TRANSPORT=published-https -p 127.0.0.1::4410 "$@" "$image")
  base="https://$(docker port "$container" 4410/tcp)"
  curl -kfsS --retry 20 --retry-all-errors --retry-delay 1 "$base/api/auth/status" | jq -e '.required and .remote and (.authenticated | not)'
  token=$(docker logs "$container" 2>&1 | sed -nE 's/.*#token=([a-f0-9]+).*/\1/p' | tail -1)
  test -n "$token"
}
# Mask the normal catalog path to exercise recovery from a missing legacy bind.
start --tmpfs /etc/meta-harness:mode=0755
docker exec "$container" uv --version
docker exec "$container" uvx --version
docker exec "$container" test -u /usr/bin/fusermount3
docker exec "$container" sh -ec '
  for binary in dig file ip ss ping lsof netstat nc ps pstree rsync xz zip; do
    command -v "$binary"
  done
'
for binary in codex claude agy codex-acp claude-agent-acp; do
  pinned=$(docker image inspect --format "{{index .Config.Labels \"io.meta-harness.$binary\"}}" "$image")
  if [[ "$binary" == *-acp ]]; then
    actual=$(docker exec "$container" node -p "require('/usr/local/lib/node_modules/@agentclientprotocol/$binary/package.json').version")
  else
    output=$(docker exec "$container" "$binary" --version)
    actual=$(grep -Eom1 '[0-9]+\.[0-9]+\.[0-9]+' <<< "$output" | head -1)
  fi
  test "$actual" = "$pinned" || { echo "Expected $binary $pinned; got $actual"; exit 1; }
done
docker exec "$container" sh -ec 'command -v codex-acp; command -v claude-agent-acp'
test "$(curl -ksS -o /dev/null -w '%{http_code}' "$base/api/settings/packages")" = 401
api() { curl -kfSs -H "Authorization: Bearer $token" "$@"; }
test "$(curl -ksS -H "Authorization: Bearer $token" -X POST -o /dev/null -w '%{http_code}' "$base/api/settings/packages/unlisted-probe")" = 404
MH_TEST_TOKEN="$token" docker exec -i -e MH_TEST_TOKEN \
  -e NODE_EXTRA_CA_CERTS=/home/node/.local/share/meta-harness/tls/cert.pem \
  "$container" node --input-type=module - < scripts/test-container-shell.mjs
api -X POST "$base/api/settings/packages/ruff" | jq -e '.started'
for ((i=0; i<150; i++)); do
  status=$(api "$base/api/settings/packages")
  if jq -e '.installing == null' <<<"$status" >/dev/null; then break; fi
  sleep 4
done
jq -e '.error == null and any(.packages[]; .name == "ruff" and .installed)' <<<"$status"
docker exec "$container" ruff --version
docker rm -f "$container" >/dev/null
container=""
start
api "$base/api/settings/packages" | jq -e 'any(.packages[]; .name == "ruff" and .installed)'
docker exec "$container" ruff --version

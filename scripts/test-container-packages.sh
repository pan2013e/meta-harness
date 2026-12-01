#!/usr/bin/env bash
# Run on a disposable Docker builder before publishing each native architecture.
set -euo pipefail
image=${1:?image required}
volume=$(docker volume create)
container=""
cleanup() {
  if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null; fi
  docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT

start() {
  container=$(docker run -d --init --read-only --tmpfs /tmp --cap-drop=ALL --security-opt=no-new-privileges \
    -v "$volume:/home/node" -e MH_REMOTE_TRANSPORT=published-https -p 127.0.0.1::4410 "$image")
  base="https://$(docker port "$container" 4410/tcp)"
  curl -kfsS --retry 20 --retry-all-errors --retry-delay 1 "$base/api/auth/status" | jq -e '.required and .remote and (.authenticated | not)'
  token=$(docker logs "$container" 2>&1 | sed -nE 's/.*#token=([a-f0-9]+).*/\1/p' | tail -1)
  test -n "$token"
}
start
test "$(curl -ksS -o /dev/null -w '%{http_code}' "$base/api/settings/packages")" = 401
api() { curl -kfSs -H "Authorization: Bearer $token" "$@"; }
test "$(curl -ksS -H "Authorization: Bearer $token" -X POST -o /dev/null -w '%{http_code}' "$base/api/settings/packages/unlisted-probe")" = 404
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

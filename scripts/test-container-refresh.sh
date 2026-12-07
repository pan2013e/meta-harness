#!/usr/bin/env bash
# Verify the registry layer digests with fresh builders and a disposable local registry.
set -euo pipefail
fixture=$(mktemp -d)
name="mh-layer-fixture-$$"
cleanup() {
  docker buildx rm "$name-new" "$name-old" >/dev/null 2>&1 || true
  docker rm -f -v "$name" >/dev/null 2>&1 || true
  rm -rf -- "$fixture"
}
trap cleanup EXIT
docker run -d --name "$name" -p 127.0.0.1::5000 registry:2 >/dev/null
registry=$(docker port "$name" 5000/tcp)
repo="$registry/meta-harness"
cat > "$fixture/buildkitd.toml" <<EOF
[registry."$registry"]
  http = true
EOF
for state in old new; do
  docker buildx create --name "$name-$state" --driver docker-container --driver-opt network=host \
    --buildkitd-config "$fixture/buildkitd.toml" >/dev/null
done
for content in app codex claude agy-old agy-new; do
  printf '%s\n' "$content" > "$fixture/$content"
done
cat > "$fixture/Dockerfile" <<'EOF'
FROM scratch AS base
COPY app /usr/local/bin/meta-harness
FROM scratch AS codex
COPY codex /harness/bin/codex
FROM scratch AS claude
COPY claude /harness/bin/claude
FROM scratch AS agy-old
COPY agy-old /harness/bin/agy
FROM scratch AS agy-new
COPY agy-new /harness/bin/agy
EOF

flags=(--push --quiet --provenance=false --sbom=false)
for stage in base codex claude agy-old agy-new; do
  docker buildx build --builder "$name-old" "${flags[@]}" --target "$stage" -t "$repo:$stage" "$fixture"
done
for state in old new; do
  cache=()
  if [[ "$state" == new ]]; then
    previous=$(docker buildx imagetools inspect "$repo:old" --format '{{.Manifest.Digest}}')
    cache+=(--cache-from "type=registry,ref=$repo@$previous")
  fi
  docker buildx build --builder "$name-$state" "${flags[@]}" --target app --cache-to type=inline "${cache[@]}" \
    --build-arg "RELEASE_APP_BASE=$repo:base" \
    --build-arg "RELEASE_CODEX_TOOLS=$repo:codex" \
    --build-arg "RELEASE_CLAUDE_TOOLS=$repo:claude" \
    --build-arg "RELEASE_AGY_TOOLS=$repo:agy-$state" \
    -t "$repo:$state" .
done
for state in base old new; do
  docker buildx imagetools inspect "$repo:$state" --raw > "$fixture/$state.json"
done
node scripts/check-container-layers.mjs "$fixture/base.json" "$fixture/new.json" "$fixture/old.json" codex claude
jq -es '.[0].layers[-1].digest != .[1].layers[-1].digest' "$fixture/old.json" "$fixture/new.json" >/dev/null

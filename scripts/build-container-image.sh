#!/usr/bin/env bash
# Build a native release image or refresh only the harness layers of a published image.
set -euo pipefail
: "${ARCH:?}" "${AGENT_PINS:?}" "${RUNTIME_KEY:?}" "${GITHUB_REPOSITORY:?}" "${GITHUB_SHA:?}"
[[ "$ARCH" == amd64 || "$ARCH" == arm64 ]]
[[ "$RUNTIME_KEY" =~ ^[a-f0-9]{32}$ ]]
version=$(node -p 'require("./web/package.json").version')
repo="ghcr.io/${GITHUB_REPOSITORY,,}"
image="$repo:$version"
builder="release-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}-$ARCH"
digest_pattern='^sha256:[a-f0-9]{64}$'
tools=(codex claude agy)
mapfile -t pins < <(jq -r 'to_entries[] | "--build-arg", "\(.key)=\(.value)"' <<< "$AGENT_PINS")
build_flags=(--builder "$builder" --platform "linux/$ARCH" --pull "${pins[@]}")
release_labels=(
  --label "org.opencontainers.image.source=$GITHUB_SERVER_URL/$GITHUB_REPOSITORY"
  --label "org.opencontainers.image.revision=$GITHUB_SHA"
  --label "org.opencontainers.image.version=$version"
)

native_digest() {
  local digest=$1
  docker buildx imagetools inspect "$repo@$digest" --raw |
    node scripts/image-platform-digest.mjs "$ARCH" "$digest"
}

image_labels() {
  docker buildx imagetools inspect "$repo@$1" --format '{{json .Image}}' | jq -ce '.config.Labels'
}

snapshot() {
  local stage=$1 cache_tag=$2 digest lookup="$RUNNER_TEMP/cache-$ARCH-$1.stderr"
  shift 2
  if digest=$(docker buildx imagetools inspect "$cache_tag" --format '{{.Manifest.Digest}}' 2>"$lookup"); then
    [[ "$digest" =~ $digest_pattern ]] || return 1
  elif [[ "$PUBLISH" == true ]]; then
    if ! grep -Eqi 'not found|manifest unknown' "$lookup"; then
      cat "$lookup" >&2
      return 1
    fi
    digest=$(push_stage "$stage" "$cache_tag" "$@") || return 1
  else
    echo "$stage"
    return
  fi
  echo "$repo@$digest"
}

push_stage() {
  local stage=$1 tag=$2 metadata="$RUNNER_TEMP/image-$ARCH-$1.json"
  shift 2
  docker buildx build "${build_flags[@]}" --target "$stage" --push --provenance=false --sbom=false \
    --metadata-file "$metadata" -t "$tag" "$@" . >&2 || return 1
  jq -er '."containerimage.digest" | select(test("^sha256:[a-f0-9]{64}$"))' "$metadata"
}

tool_key() {
  local tool=$1
  local keys_filter
  case "$tool" in
    codex) keys_filter='with_entries(select(.key | startswith("CODEX_")))' ;;
    claude) keys_filter='with_entries(select(.key | startswith("CLAUDE_")))' ;;
    agy) keys_filter='with_entries(select(.key == "AGY_VERSION" or (.key | startswith("AGY_" + $arch + "_"))))' ;;
  esac
  # Each tool recipe uses the same immutable checkout for a versioned release.
  { sed '/^FROM scratch AS deployment$/,$d' Dockerfile
    jq -cS --arg arch "${ARCH^^}" "$keys_filter" <<< "$AGENT_PINS"
  } | sha256sum | cut -c1-32
}

check_harnesses() {
  local versions
  versions=$(jq -c 'with_entries(select(.key | endswith("_VERSION")))' <<< "$AGENT_PINS")
  echo "Staging $ARCH harness compatibility checks for $versions" >&2
  docker run --rm --network none --read-only --tmpfs /tmp:mode=1777 -i \
    --cap-drop=ALL --security-opt=no-new-privileges --entrypoint node "$1" \
    --input-type=module - < scripts/test-harness-handshake.mjs | jq --argjson versions "$versions" '. + {versions: $versions}' | tee "$RUNNER_TEMP/acp-$ARCH.json"
}

declare -A keys sources
old_labels='{}'
old_digest=""
base="app-base"
runtime="runtime"
unchanged=()
if [[ "$TOOLS_ONLY" == true ]]; then
  [[ "${PUBLISHED_INDEX:-}" =~ $digest_pattern ]]
  old_digest=$(native_digest "$PUBLISHED_INDEX")
  old_labels=$(image_labels "$old_digest")
  jq -e --arg revision "$GITHUB_SHA" --arg version "$version" '
      .["org.opencontainers.image.revision"] == $revision and
      .["org.opencontainers.image.version"] == $version
    ' <<< "$old_labels" > /dev/null
  base_digest=$(jq -r '.["io.meta-harness.app-base"] // ""' <<< "$old_labels")
  if [[ ! "$base_digest" =~ $digest_pattern ]]; then
    echo "The published image does not identify a refreshable application base." >&2
    exit 1
  fi
  base="$repo@$base_digest"
  # This released base also supplies curl and tar when unpacking Antigravity.
  runtime="$base"
fi
for tool in "${tools[@]}"; do
  keys[$tool]=$(tool_key "$tool")
  if [[ "$TOOLS_ONLY" == true ]] && jq -e --arg tool "$tool" --arg key "${keys[$tool]}" \
      '.["io.meta-harness." + $tool + "-key"] == $key' <<< "$old_labels" > /dev/null; then
    digest=$(jq -er --arg tool "$tool" '.["io.meta-harness." + $tool + "-artifact"]' <<< "$old_labels")
    [[ "$digest" =~ $digest_pattern ]]
    sources[$tool]="$repo@$digest"
    unchanged+=("$tool")
  fi
done
if [[ "${#unchanged[@]}" == 3 ]]; then
  docker pull "$repo@$old_digest"
  check_harnesses "$repo@$old_digest"
  echo "The released image already has the resolved harness tools."
  echo "changed=false" >> "$GITHUB_OUTPUT"
  if [[ "$PUBLISH" == true ]]; then
    echo "$old_digest" > "$RUNNER_TEMP/digest-$ARCH"
  fi
  exit
fi

if [[ "$PUBLISH" == true ]]; then
  printf '%s\n' "$REGISTRY_TOKEN" | docker login ghcr.io -u "$GITHUB_ACTOR" --password-stdin
fi
docker buildx create --name "$builder" --driver docker-container
trap 'docker buildx rm "$builder" >/dev/null 2>&1 || true' EXIT
if [[ "$TOOLS_ONLY" != true ]]; then
  runtime=$(snapshot runtime "$repo:runtime-$RUNTIME_KEY-$ARCH")
  if [[ "$PUBLISH" == true ]]; then
    base_digest=$(push_stage app-base "$repo:app-base-$version-$ARCH" \
      --build-arg "RELEASE_RUNTIME=$runtime" --build-arg "MH_BUILD_COMMIT=$GITHUB_SHA" "${release_labels[@]}")
    base="$repo@$base_digest"
  fi
fi

args=(--build-arg "RELEASE_RUNTIME=$runtime" --build-arg "RELEASE_APP_BASE=$base" \
  --build-arg "MH_BUILD_COMMIT=$GITHUB_SHA" "${release_labels[@]}")
if [[ "$base" == *@sha256:* ]]; then
  args+=(--label "io.meta-harness.app-base=${base##*@}")
fi
for tool in "${tools[@]}"; do
  if [[ ! -v sources[$tool] ]]; then
    sources[$tool]=$(snapshot "$tool-tools" "$repo:tools-$tool-${keys[$tool]}-$ARCH" \
      --build-arg "RELEASE_RUNTIME=$runtime")
  fi
  source=${sources[$tool]}
  args+=(--build-arg "RELEASE_${tool^^}_TOOLS=$source" --label "io.meta-harness.$tool-key=${keys[$tool]}")
  if [[ "$source" == *@sha256:* ]]; then
    args+=(--label "io.meta-harness.$tool-artifact=${source##*@}")
  fi
done
if [[ "$PUBLISH" == true ]]; then
  tag="$image-$ARCH"
  if [[ "$TOOLS_ONLY" == true ]]; then
    tag="$repo:refresh-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT-$ARCH"
    args+=(--cache-from "type=registry,ref=$repo@$old_digest")
  fi
  digest=$(push_stage app "$tag" --cache-to type=inline "${args[@]}")
  candidate=$(native_digest "$digest")
  base_manifest=$(native_digest "${base##*@}")
  docker buildx imagetools inspect "$repo@$base_manifest" --raw > "$RUNNER_TEMP/base-$ARCH.json"
  if [[ "$TOOLS_ONLY" != true ]]; then
    runtime_manifest=$(native_digest "${runtime##*@}")
    docker buildx imagetools inspect "$repo@$runtime_manifest" --raw > "$RUNNER_TEMP/runtime-$ARCH.json"
    jq -es '([.[0].layers[].digest]) as $base | ($base | length) > 0 and
      ([.[1].layers[].digest] | .[:($base | length)] == $base)' \
      "$RUNNER_TEMP/runtime-$ARCH.json" "$RUNNER_TEMP/base-$ARCH.json"
  fi
  docker buildx imagetools inspect "$repo@$candidate" --raw > "$RUNNER_TEMP/candidate-$ARCH.json"
  jq -r --arg arch "$ARCH" '"Container image linux/\($arch): \([.layers[].size] | add) compressed layer bytes"' \
    "$RUNNER_TEMP/candidate-$ARCH.json"
  previous=""
  if [[ "$TOOLS_ONLY" == true ]]; then
    previous="$RUNNER_TEMP/previous-$ARCH.json"
    docker buildx imagetools inspect "$repo@$old_digest" --raw > "$previous"
  fi
  node scripts/check-container-layers.mjs "$RUNNER_TEMP/base-$ARCH.json" "$RUNNER_TEMP/candidate-$ARCH.json" \
    "$previous" "${unchanged[@]}"
  docker pull "$repo@$digest"
  docker tag "$repo@$digest" "$image"
else
  docker buildx build "${build_flags[@]}" --target app --load "${args[@]}" -t "$image" .
fi
test "$(docker image inspect -f '{{.Architecture}}' "$image")" = "$ARCH"
check_harnesses "$image"
bash scripts/test-container-packages.sh "$image"
bash scripts/test-container-development.sh "$image" "$ARCH" "$GITHUB_SHA"
if [[ "$PUBLISH" == true ]]; then
  echo "$digest" > "$RUNNER_TEMP/digest-$ARCH"
fi
echo "IMAGE=$image" >> "$GITHUB_ENV"
echo "changed=true" >> "$GITHUB_OUTPUT"

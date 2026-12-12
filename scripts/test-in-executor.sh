#!/usr/bin/env bash
set -euo pipefail

case "${1:---check}" in
  --check|--probe|--) ;;
  *) echo "Usage: bash scripts/test-in-executor.sh [--check | --probe | -- command ...]" >&2; exit 2 ;;
esac

checkout=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
cd -- "$checkout"
head_before=$(git rev-parse HEAD)
status_before=$(git status --porcelain=v1 --untracked-files=all)

mkdir -p target
fixtures=$(mktemp -d "$checkout/target/mh-fixtures.XXXXXXXX")
finish() {
  local status=$?
  rm -rf -- "$fixtures"
  if [[ $(git rev-parse HEAD) != "$head_before" ||
        $(git status --porcelain=v1 --untracked-files=all) != "$status_before" ]]; then
    echo "The executor's Git HEAD or status changed during verification." >&2
    status=1
  fi
  exit "$status"
}
trap finish EXIT

(
  # Repository-specific variables belong to the live executor checkout. Keep
  # the command's cache paths and process/filesystem restrictions in force.
  unset GIT_DIR GIT_COMMON_DIR GIT_WORK_TREE GIT_INDEX_FILE
  unset GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_QUARANTINE_PATH
  unset GIT_CONFIG GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT GIT_PREFIX GIT_IMPLICIT_WORK_TREE
  export GIT_CEILING_DIRECTORIES="$checkout"
  export TMPDIR="$fixtures" TMP="$fixtures" TEMP="$fixtures"
  export CARGO_TARGET_DIR="$checkout/target" SCCACHE_DIR="$checkout/.sccache/direct"
  # Keep the compiler server local to this checkout, including deep Linux paths.
  export SCCACHE_SERVER_UDS="$checkout/.sccache.sock"
  if (( $(printf %s "$SCCACHE_SERVER_UDS" | wc -c) >= 104 )); then
    if [[ $(uname -s) == Linux ]]; then
      key=$(printf %s "$checkout" | sha256sum | cut -c1-20)
      export SCCACHE_SERVER_UDS="\\x00mh-executor-$UID-$key"
    else
      echo "Checkout exceeds the socket limit. Shorten it or use -- env RUSTC_WRAPPER= cargo test ... for a focused run." >&2
      [[ ${RUSTC_WRAPPER-unset} == "" || ${2:-} == env ]] || exit 1
    fi
  fi

  printf '#!/bin/sh\nexit 0\n' > "$fixtures/probe.sh"
  chmod u+x "$fixtures/probe.sh"
  if ! "$fixtures/probe.sh"; then
    echo "Cannot execute temporary fixtures under $fixtures. Use a checkout on an executable volume." >&2
    exit 1
  fi
  git init -q "$fixtures/repository"
  if [[ $(git -C "$fixtures/repository" rev-parse --absolute-git-dir) != "$fixtures/repository/.git" ]]; then
    echo "The fixture repository resolved to an unexpected Git directory." >&2
    exit 1
  fi
  printf 'fixture\n' > "$fixtures/repository/probe.txt"
  git -C "$fixtures/repository" add probe.txt

  case "${1:---check}" in
    --probe) echo "Temporary execution and isolated Git fixture passed." ;;
    --check)
      node scripts/version.mjs --check
      (cd web && npm ci && npm run typecheck && npm test && npm run build)
      cargo fmt --all -- --check
      cargo clippy --locked --workspace --all-targets -- -D warnings
      cargo test --locked -p mh-core -p mh-store
      echo "Run the full Rust workspace suite on a Linux host with PTY, FUSE, loopback sshd, and worker-scope support."
      ;;
    --)
      shift
      if [[ $# == 0 ]]; then
        echo "Provide a command after --." >&2
        exit 2
      fi
      "$@"
      ;;
  esac
)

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
index_snapshot() { git ls-files --stage -z | git hash-object --stdin; }
index_before=$(index_snapshot)

mkdir -p target
fixtures=$(mktemp -d "$checkout/target/mh-fixtures.XXXXXXXX")
finish() {
  local status=$?
  rm -rf -- "$fixtures"
  if [[ $(git rev-parse HEAD) != "$head_before" ||
        $(index_snapshot) != "$index_before" ||
        $(git status --porcelain=v1 --untracked-files=all) != "$status_before" ]]; then
    echo "FAIL executor Git HEAD, index or status changed during verification." >&2
    status=1
  else
    echo "PASS executor HEAD, index and status unchanged"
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
    echo "FAIL cannot execute fixtures under $fixtures. Use an executable volume." >&2
    exit 1
  fi
  git init -q "$fixtures/repository"
  if [[ $(git -C "$fixtures/repository" rev-parse --absolute-git-dir) != "$fixtures/repository/.git" ]]; then
    echo "The fixture repository resolved to an unexpected Git directory." >&2
    exit 1
  fi
  printf 'fixture\n' > "$fixtures/repository/probe.txt"
  git -C "$fixtures/repository" add probe.txt

  # sccache also creates a temporary startup-notification socket under TMPDIR.
  # Start it with a short path, then run all tests with executable checkout-local
  # fixtures. The cache directory and the server socket remain checkout-specific.
  cache_ready=0
  if command -v sccache >/dev/null && command -v rustc >/dev/null &&
      [[ ${RUSTC_WRAPPER-unset} != "" && ! ( ${2:-} == env && ${3:-} == RUSTC_WRAPPER= ) ]]; then
    if TMPDIR=/tmp timeout 20s sccache rustc --version; then
      cache_ready=1
    else
      echo "FAIL cache socket: $SCCACHE_SERVER_UDS" >&2
      [[ ${1:-} == --probe ]] || exit 1
    fi
  fi

  case "${1:---check}" in
    --probe)
      echo "PASS executable fixtures: $fixtures"
      git -C "$fixtures/repository" -c user.name=Fixture -c user.email=fixture@example.invalid \
        -c commit.gpgsign=false -c core.hooksPath=/dev/null commit -qm 'test: exercise private index'
      echo "PASS isolated Git fixture commit"
      failed=0
      if [[ ${RUSTC_WRAPPER-unset} == "" ]]; then
        echo "UNAVAILABLE cache socket: RUSTC_WRAPPER is disabled"
      elif ! command -v sccache >/dev/null || ! command -v rustc >/dev/null; then
        echo "UNAVAILABLE cache socket: install sccache and Rust"
      elif (( cache_ready )); then
        echo "PASS cache socket: $SCCACHE_SERVER_UDS"
      else
        failed=1
      fi
      if command -v python3 >/dev/null; then
        python3 scripts/probe-executor.py || failed=1
      else
        echo "UNAVAILABLE PTY, FUSE, loopback SSH and nested worker probes: install python3"
      fi
      if command -v node >/dev/null && [[ -d web/node_modules/playwright ]]; then
        node scripts/probe-browsers.mjs || failed=1
      else
        echo "UNAVAILABLE Playwright: run npm ci in web with Node 24 and install browsers on a supported runner"
      fi
      exit "$failed"
      ;;
    --check)
      node scripts/version.mjs --check
      (cd web && npm ci && npm run typecheck && npm test && npm run build)
      cargo fmt --all -- --check
      cargo clippy --locked --workspace --all-targets -- -D warnings
      cargo test --locked -p mh-core -p mh-store
      echo "PASS executor checks. REQUIRED separately: CI workspace, worker, FUSE, PTY, loopback SSH and browser jobs."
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

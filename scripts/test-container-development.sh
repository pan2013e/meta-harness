#!/usr/bin/env bash
# Run the project gates from source in the packaged runtime as an ordinary user.
set -euo pipefail
image=${1:?image required}
arch=${2:?image architecture required}
revision=$(git rev-parse --verify --end-of-options "${3:-HEAD}^{commit}")

# Stream the exact tracked source without mounting the host checkout or credentials.
git archive --format=tar "$revision" | docker run --rm -i --init --read-only \
  --tmpfs /tmp:rw,nosuid,nodev,exec,mode=1777 --cap-drop=ALL --security-opt=no-new-privileges \
  --user node --volume /home/node --volume /workspace --workdir /workspace \
  --entrypoint /usr/bin/env "$image" -i \
  HOME=/home/node USER=node LANG=C.UTF-8 SHELL=/bin/bash \
  PATH=/usr/local/bin:/usr/bin:/bin RUSTUP_HOME=/usr/local/rustup \
  MH_BUILD_COMMIT="$revision" CI=1 CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 \
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  MH_REQUIRE_WORKER_DEVELOPMENT=1 \
  /bin/bash -euo pipefail -c '
    case "$1" in
      amd64) rust_target=x86_64-unknown-linux-gnu ;;
      arm64) rust_target=aarch64-unknown-linux-gnu ;;
      *) printf "Unsupported architecture %s\n" "$1" >&2; exit 1 ;;
    esac
    test "$(id -un)" = node
    test "$(dpkg --print-architecture)" = "$1"
    test ! -w "$RUSTUP_HOME"
    test -z "${MH_REMOTE_ROOT+x}"
    executable=$(mktemp /tmp/mh-executable.XXXXXXXX)
    printf "#!/bin/sh\nexit 0\n" >"$executable"
    chmod 700 "$executable"
    "$executable"
    tar -xf -
    test ! -e .git
    git config --global user.name "Meta-Harness Fixture"
    git config --global user.email "meta-harness-fixture@example.invalid"

    node --version
    npm --version
    git --version
    gh --version
    cargo --version
    rustup show active-toolchain
    rustc --version --verbose | grep -Fx "host: $rust_target"
    rustfmt --version
    cargo clippy --version
    df -h /workspace

    node scripts/version.mjs --check
    (cd web && npm ci && npm run typecheck && npm test && npm run build)
    cargo fmt --all -- --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo test --locked --workspace
    df -h /workspace
  ' -- "$arch"

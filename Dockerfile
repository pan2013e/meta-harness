ARG BASE_REGISTRY=docker.io/library
ARG RELEASE_RUNTIME=runtime
ARG RELEASE_APP_BASE=app-base
ARG RELEASE_CODEX_TOOLS=codex-tools
ARG RELEASE_CLAUDE_TOOLS=claude-tools
ARG RELEASE_AGY_TOOLS=agy-tools
ARG CODEX_VERSION=0.173.0
ARG CODEX_ACP_VERSION=2.12.1
ARG CLAUDE_VERSION=2.1.334
ARG CLAUDE_ACP_VERSION=0.114.0
ARG AGY_VERSION=1.5.22
FROM ${BASE_REGISTRY}/node:24-trixie-slim AS node

FROM ${BASE_REGISTRY}/rust:trixie AS rust-toolchain
RUN rustup component add rustfmt clippy && apt-get update && \
    apt-get install -y --no-install-recommends sccache && rm -rf /var/lib/apt/lists/*

FROM rust-toolchain AS rust-runtime
# Preserve the sysroot layout and leave rustup's writable state in the build stages.
RUN cp -a "$(rustc --print sysroot)" /packaged-rust && chmod -R go-w /packaged-rust

FROM node AS runtime
ARG EXTRA_APT_PACKAGES=""
RUN apt-get update && apt-get -y --with-new-pkgs upgrade && apt-get install -y --no-install-recommends \
    bash bind9-dnsutils bubblewrap build-essential ca-certificates chromium-headless-shell cmake curl \
    file fontconfig fonts-dejavu-core fonts-liberation fonts-noto-cjk fonts-noto-color-emoji fuse3 gh git \
    iproute2 iputils-ping jq less libsecret-1-0 lsof net-tools netcat-openbsd openssh-client openssl \
    pipx pkg-config procps psmisc python3 python3-venv ripgrep rsync sccache tar unzip xz-utils zip \
    ${EXTRA_APT_PACKAGES} && bwrap --version && rm -rf /var/lib/apt/lists/*
COPY deploy/fontconfig-sans.conf /etc/fonts/conf.d/99-meta-harness-sans.conf
# Keep Cargo's writable home under the node home volume.
COPY --from=rust-runtime /packaged-rust/ /usr/local/lib/meta-harness-rust/
RUN for tool in cargo rustc rustdoc rustfmt cargo-fmt clippy-driver cargo-clippy; do \
        ln -s "../lib/meta-harness-rust/bin/$tool" "/usr/local/bin/$tool"; \
    done
RUN case "$(dpkg --print-architecture)" in \
        arm64) arch=aarch64; sha=053b714663e5721d1362290279d66df98d3389f07cc4bb2782a9afa5a94d7ab3 ;; \
        amd64) arch=x86_64; sha=e3c34f16cb634d5f20ffd4aa60a2844b3cacbdb16b0566c2dfe1d89619f13cab ;; \
        *) exit 1 ;; esac && \
    curl -fsSL --retry 3 "https://github.com/prefix-dev/pixi/releases/download/v0.85.0/pixi-$arch-unknown-linux-musl.tar.gz" -o /tmp/pixi.tar.gz && \
    echo "$sha  /tmp/pixi.tar.gz" | sha256sum -c - && \
    tar -xzf /tmp/pixi.tar.gz -C /usr/local/bin pixi && rm /tmp/pixi.tar.gz
ARG UV_VERSION=0.13.12
ARG UV_AMD64_SHA256=0bc2e0afabc7791518b20545e54bc5dec8c401b4063ce4b5060133a73210f8ee
ARG UV_ARM64_SHA256=33566e9a9736a658745e843cae59e9d749c46b370ec1a96394a1bbae4cfc64bc
RUN case "$(dpkg --print-architecture)" in \
        amd64) arch=x86_64; sha="$UV_AMD64_SHA256" ;; arm64) arch=aarch64; sha="$UV_ARM64_SHA256" ;; *) exit 1 ;; esac && \
    release="uv-$arch-unknown-linux-gnu" && \
    curl -fsSL "https://github.com/astral-sh/uv/releases/download/$UV_VERSION/$release.tar.gz" -o /tmp/uv.tgz && \
    echo "$sha  /tmp/uv.tgz" | sha256sum -c - && \
    tar -xzf /tmp/uv.tgz -C /usr/local/bin --strip-components=1 "$release/uv" "$release/uvx" && rm /tmp/uv.tgz

FROM node AS codex-install
ARG CODEX_VERSION
ARG CODEX_ACP_VERSION
RUN npm install --global --prefix /harness --no-audit --no-fund \
    "@openai/codex@$CODEX_VERSION" "@agentclientprotocol/codex-acp@$CODEX_ACP_VERSION"

FROM scratch AS codex-tools
COPY --from=codex-install /harness/ /harness/

FROM node AS claude-install
ARG CLAUDE_VERSION
ARG CLAUDE_ACP_VERSION
RUN npm install --global --prefix /harness --no-audit --no-fund \
    "@anthropic-ai/claude-code@$CLAUDE_VERSION" "@agentclientprotocol/claude-agent-acp@$CLAUDE_ACP_VERSION"

FROM scratch AS claude-tools
COPY --from=claude-install /harness/ /harness/

FROM ${RELEASE_RUNTIME} AS agy-install
USER root
ARG AGY_AMD64_URL=https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.22-5241614164164608/linux-x64/cli_linux_x64.tar.gz
ARG AGY_AMD64_SHA512=eeaee801572073a8fa8c1b9faaac62fd2d7e9b76e8b9bd27d5f14707cfa5c64ee8661e08e57ebba8a25efe0714c5fe9d029a29e0412c352eb6714c9699d1fb35
ARG AGY_ARM64_URL=https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.22-5241614164164608/linux-arm/cli_linux_arm64.tar.gz
ARG AGY_ARM64_SHA512=c42f8dbf045f4041634155bcc42ad8297cbe34bf6c3e08da87cb31d9b857556496dc6bb06c57ada81e6010457c750008bacd7a4d6d599b3c951870681a857f2b
RUN case "$(dpkg --print-architecture)" in \
        amd64) url="$AGY_AMD64_URL"; sha="$AGY_AMD64_SHA512" ;; \
        arm64) url="$AGY_ARM64_URL"; sha="$AGY_ARM64_SHA512" ;; \
        *) exit 1 ;; esac && \
    curl -fsSL --retry 3 "$url" -o /tmp/agy.tar.gz && \
    echo "$sha  /tmp/agy.tar.gz" | sha512sum -c - && \
    tar -xzf /tmp/agy.tar.gz -C /tmp antigravity && install -D -m 755 /tmp/antigravity /harness/bin/agy && \
    rm /tmp/antigravity /tmp/agy.tar.gz

FROM scratch AS agy-tools
COPY --from=agy-install /harness/ /harness/

FROM scratch AS deployment
COPY compose.yaml compose.loopback.yaml compose.tailscale.yaml compose.fuse.yaml compose.egress.yaml compose.egress-mihomo.yaml /
COPY deploy/packages.json /deploy/
COPY deploy/egress/ /deploy/egress/
COPY deploy/tailscale/serve.json /deploy/tailscale/
COPY scripts/share-workspace.mjs scripts/update-container.mjs /scripts/
COPY docs/REMOTE.md /docs/

FROM rust-toolchain AS backend
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm
WORKDIR /build
COPY Cargo.toml Cargo.lock LICENSE ./
COPY .cargo/config.toml .cargo/config.toml
COPY crates/ crates/
COPY skills/ skills/
COPY scripts/ scripts/
COPY desktop/package*.json desktop/
COPY web/ web/
ARG MH_BUILD_COMMIT
RUN --mount=type=cache,target=/build/.sccache/shared,sharing=locked node scripts/build.mjs --cli-only

FROM ${RELEASE_RUNTIME} AS app-base
COPY deploy/packages.json /etc/meta-harness/packages.json
COPY --from=deployment / /usr/local/share/meta-harness/deployment/
COPY --from=backend /build/dist/cli/meta-harness /usr/local/bin/meta-harness
COPY deploy/web-shell.bash /usr/local/share/meta-harness/web-shell.bash
COPY deploy/remote-entrypoint.sh /usr/local/bin/mh-remote
# Mutagen runs chown as root with only CAP_CHOWN, so its home must be searchable.
RUN chmod 755 /usr/local/bin/mh-remote && install -d -o node -g node /workspace && \
    install -d -m 0710 -o node -g root /var/lib/meta-harness-share
ENV LANG=C.UTF-8 \
    SHELL=/bin/bash \
    HOME=/home/node \
    NPM_CONFIG_PREFIX=/home/node/.local \
    PATH=/home/node/.pixi/bin:/home/node/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    MH_REMOTE_ROOT=/workspace
WORKDIR /home/node
USER node
EXPOSE 4410
ENTRYPOINT ["/usr/local/bin/mh-remote"]

FROM ${RELEASE_CODEX_TOOLS} AS published-codex-tools
FROM ${RELEASE_CLAUDE_TOOLS} AS published-claude-tools
FROM ${RELEASE_AGY_TOOLS} AS published-agy-tools

FROM ${RELEASE_APP_BASE} AS app
# Keep each harness and its ACP driver in an independent layer.
COPY --link --from=published-codex-tools /harness/ /usr/local/
COPY --link --from=published-claude-tools /harness/ /usr/local/
COPY --link --from=published-agy-tools /harness/ /usr/local/
ARG AGY_VERSION
ARG CODEX_VERSION
ARG CODEX_ACP_VERSION
ARG CLAUDE_VERSION
ARG CLAUDE_ACP_VERSION
LABEL io.meta-harness.agy="$AGY_VERSION" io.meta-harness.codex="$CODEX_VERSION" io.meta-harness.claude="$CLAUDE_VERSION" \
    io.meta-harness.codex-acp="$CODEX_ACP_VERSION" io.meta-harness.claude-agent-acp="$CLAUDE_ACP_VERSION"

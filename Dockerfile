ARG BASE_REGISTRY=docker.io/library
FROM ${BASE_REGISTRY}/node:24-bookworm-slim AS node

FROM ${BASE_REGISTRY}/rust:bookworm AS backend
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm
WORKDIR /build
COPY Cargo.toml Cargo.lock LICENSE ./
COPY crates/ crates/
COPY skills/ skills/
COPY scripts/ scripts/
COPY desktop/package*.json desktop/
COPY web/ web/
RUN node scripts/build.mjs --cli-only

FROM node AS runtime
ARG EXTRA_APT_PACKAGES=""
RUN apt-get update && apt-get install -y --no-install-recommends \
    bash build-essential ca-certificates cmake curl git jq less openssh-client openssl \
    pipx pkg-config python3 python3-venv ripgrep tar unzip \
    ${EXTRA_APT_PACKAGES} && rm -rf /var/lib/apt/lists/*
RUN case "$(dpkg --print-architecture)" in \
        arm64) arch=aarch64; sha=053b714663e5721d1362290279d66df98d3389f07cc4bb2782a9afa5a94d7ab3 ;; \
        amd64) arch=x86_64; sha=e3c34f16cb634d5f20ffd4aa60a2844b3cacbdb16b0566c2dfe1d89619f13cab ;; \
        *) exit 1 ;; esac && \
    curl -fsSL --retry 3 "https://github.com/prefix-dev/pixi/releases/download/v0.85.0/pixi-$arch-unknown-linux-musl.tar.gz" -o /tmp/pixi.tar.gz && \
    echo "$sha  /tmp/pixi.tar.gz" | sha256sum -c - && \
    tar -xzf /tmp/pixi.tar.gz -C /usr/local/bin pixi && rm /tmp/pixi.tar.gz
COPY deploy/packages.json /etc/meta-harness/packages.json
COPY compose.yaml compose.loopback.yaml compose.tailscale.yaml /usr/local/share/meta-harness/deployment/
COPY deploy/packages.json /usr/local/share/meta-harness/deployment/deploy/
COPY deploy/tailscale/serve.json /usr/local/share/meta-harness/deployment/deploy/tailscale/
COPY scripts/share-workspace.mjs /usr/local/share/meta-harness/deployment/scripts/
COPY docs/REMOTE.md /usr/local/share/meta-harness/deployment/docs/
ARG UV_VERSION=0.13.10
RUN python3 -m venv /opt/uv && /opt/uv/bin/pip install --no-cache-dir "uv==$UV_VERSION" && \
    ln -s /opt/uv/bin/uv /usr/local/bin/uv && ln -s /opt/uv/bin/uvx /usr/local/bin/uvx
ARG CODEX_VERSION=0.172.0
ARG CODEX_ACP_VERSION=2.12.1
RUN npm install --global --no-audit --no-fund \
    "@openai/codex@$CODEX_VERSION" "@agentclientprotocol/codex-acp@$CODEX_ACP_VERSION" && \
    npm cache clean --force
COPY --from=backend /build/dist/cli/meta-harness /usr/local/bin/meta-harness
COPY deploy/remote-entrypoint.sh /usr/local/bin/mh-remote
RUN chmod 755 /usr/local/bin/mh-remote && install -d -o node -g node /workspace
ENV SHELL=/bin/bash \
    HOME=/home/node \
    NPM_CONFIG_PREFIX=/home/node/.local \
    PATH=/home/node/.pixi/bin:/home/node/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    MH_REMOTE_ROOT=/workspace
WORKDIR /home/node
USER node
EXPOSE 4410
ENTRYPOINT ["/usr/local/bin/mh-remote"]

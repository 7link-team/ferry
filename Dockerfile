ARG NODE_VERSION=24.14.0
ARG RUST_VERSION=1.99.0
ARG GO_VERSION=1.27.1
ARG BASE_REGISTRY=docker.io/library

FROM ${BASE_REGISTRY}/node:${NODE_VERSION}-bookworm-slim AS web
WORKDIR /build
COPY package.json package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY index.html tsconfig.json vite.config.ts ./
COPY scripts/build-raft-theme.mjs ./scripts/build-raft-theme.mjs
COPY src ./src
# The shared TypeScript project also checks the native launcher's entry point.
COPY desktop/ui ./desktop/ui
# The Web updater uses the bundled client's configured release repository.
COPY desktop/tauri.conf.json ./desktop/tauri.conf.json
# Vite copies public/ (brand logo, favicons) into dist; without it they fall back to index.html.
COPY public ./public
RUN npm run build

FROM ${BASE_REGISTRY}/golang:${GO_VERSION}-bookworm AS actions
WORKDIR /build
COPY workers/actions ./workers/actions
COPY scripts/build-actions-workers.sh ./scripts/build-actions-workers.sh
RUN --mount=type=cache,target=/go/pkg/mod \
    --mount=type=cache,target=/root/.cache/go-build \
    bash scripts/build-actions-workers.sh /out/actions-workers

FROM ${BASE_REGISTRY}/rust:${RUST_VERSION}-bookworm AS server
WORKDIR /build
ARG BUILD_JOBS=2
# Agent protocol fixtures execute Node.js during cargo test; keep it build-only.
COPY --from=web /usr/local/bin/node /usr/local/bin/node
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src/shared/workflow-contracts ./src/shared/workflow-contracts
COPY src/shared/mail ./src/shared/mail
COPY src/shared/ai ./src/shared/ai
COPY src/shared/i18n/locales ./src/shared/i18n/locales
COPY examples/workflow-extensions/public-repository.json ./examples/workflow-extensions/public-repository.json
# Marketplace tests embed the official index with include_str!.
COPY marketplace/index.json ./marketplace/index.json
# The engine tests check the same converted pipelines as the web tests.
COPY src/features/pipelines/convert/fixtures/converted ./src/features/pipelines/convert/fixtures/converted
COPY desktop/tauri.conf.json ./desktop/tauri.conf.json
COPY scripts/runner-install.sh scripts/runner-install.ps1 scripts/postgres-init.sh ./scripts/
# The node program starts the server with this profile.
COPY sandbox-seccomp.json ./sandbox-seccomp.json
COPY --from=web /build/dist ./dist
# Worktree tests need a disk that keeps its files; the image's own layers are an
# overlay, which the Runner refuses on purpose. The cache mount is a real disk.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    mkdir -p target/tmp && TMPDIR=/build/target/tmp cargo test --locked --jobs ${BUILD_JOBS} && \
    cargo build --locked --release --jobs ${BUILD_JOBS} -p ferry-server -p ferry-runner -p ferry-sandbox && \
    install -D target/release/ferry-server /out/ferry-server && \
    install -D target/release/ferry-runner /out/ferry-runner && \
    install -D target/release/ferry-sandbox /out/ferry-sandbox

# The runner binaries the host-enrollment command downloads.
FROM scratch AS artifacts
COPY --from=server /out/ferry-server /linux/ferry-server
COPY --from=server /out/ferry-runner /linux/ferry-runner

FROM ${BASE_REGISTRY}/docker:28-cli AS docker-cli

# The node program of a cluster host, for hosts that run it in a container:
# docker run --network host -v /var/run/docker.sock:/var/run/docker.sock \
#   -v /var/lib/ferry-cluster:/var/lib/ferry-cluster IMAGE cluster start ...
# It controls the host's Docker and therefore has the rights of its root user.
FROM ${BASE_REGISTRY}/debian:bookworm-slim AS node
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
COPY --from=server /out/ferry-runner /usr/local/bin/ferry
ENTRYPOINT ["/usr/local/bin/ferry", "node-container"]
CMD ["cluster", "start"]

FROM ${BASE_REGISTRY}/debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git openssh-client \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 ferry \
    && useradd --uid 10001 --gid ferry --no-create-home ferry \
    && mkdir /data && chown ferry:ferry /data
COPY --from=server /out/ferry-server /usr/local/bin/ferry-server
COPY --from=server /out/ferry-sandbox /usr/local/bin/ferry-sandbox
COPY --from=actions /out/actions-workers /usr/local/bin/actions-workers
COPY --from=server /out/ferry-runner /usr/local/share/ferry/runner/linux-amd64/ferry-runner
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
EXPOSE 4290
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:4290/api/status || exit 1
ENTRYPOINT ["/usr/local/bin/ferry-server"]

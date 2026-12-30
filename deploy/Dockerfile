# Build from the repository root: docker compose build
# tools/check.sh checks that the Rust version here matches rust-toolchain.toml.

FROM node:24.24.0-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6 AS web
ENV COREPACK_ENABLE_DOWNLOAD_PROMPT=0
RUN corepack enable
WORKDIR /src/web
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml web/.npmrc ./
COPY web/tools/api-client/package.json tools/api-client/
RUN --mount=type=cache,id=kurogane-pnpm,target=/pnpm-store \
    pnpm install --frozen-lockfile --store-dir /pnpm-store
COPY web/ ./
RUN pnpm build

FROM rust:1.99.1-slim-trixie@sha256:f6c4a35d21dbb3c89d7a8d056c193e94fc09037f2b58dd858b09c39a47dd02d7 AS panel
# The daemon that nodes fetch from the panel is linked statically, so that it runs whatever C
# library a node has. That takes the musl target of the image's processor, and a C compiler for
# the parts written in C.
# python3 writes the extensions' archives.
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools python3 \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add "$(uname -m)-unknown-linux-musl" wasm32-unknown-unknown
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY migrations migrations
COPY templates templates
# tools/build-extensions.sh packs the extensions that ship with the panel.
COPY extensions extensions
COPY tools/build-extensions.sh tools/
# The egg importer is built with what the installer image holds.
COPY deploy/installer/VERSION deploy/installer/packages.txt deploy/installer/
COPY --from=web /src/web/build web/build
# The binary compiles without the web app, so check that it is really there.
RUN test -f web/build/200.html
# Cargo compares file times, and COPY keeps them. Without the touch, code older than the
# cached build would count as already built, and the image would hold an outdated panel.
RUN --mount=type=cache,id=kurogane-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=kurogane-target,target=/src/target,sharing=locked \
    find crates deploy migrations templates -type f -exec touch {} + \
    && cargo build --release --locked -p kurogane \
    && cp target/release/kurogane /usr/local/bin/kurogane \
    && musl="$(uname -m)-unknown-linux-musl" \
    && cargo build --release --locked -p akagane --target "$musl" \
    && install -D "target/$musl/release/akagane" "/usr/local/share/kurogane/daemon/akagane-$(uname -m)"
RUN --mount=type=cache,id=kurogane-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=kurogane-target,target=/src/target,sharing=locked \
    find extensions -type f -exec touch {} + \
    && CARGO_TARGET_DIR=/src/target tools/build-extensions.sh /usr/local/share/kurogane/extensions

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/share/doc/kurogane/
COPY --from=panel /usr/local/bin/kurogane /usr/local/bin/kurogane
COPY --from=panel /usr/local/share/kurogane/daemon /usr/local/share/kurogane/daemon
COPY --from=panel /usr/local/share/kurogane/extensions /usr/local/share/kurogane/extensions
# What the panel checks backup storage against. The slim image has none.
COPY --from=panel /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
# A new volume mounted here takes this owner and mode.
RUN install -d -o 10001 -g 10001 -m 0700 /var/lib/kurogane
USER 10001:10001
ENV KUROGANE_LISTEN=0.0.0.0:8080 \
    KUROGANE_NODE_LISTEN=0.0.0.0:8443 \
    KUROGANE_DATA_DIR=/var/lib/kurogane \
    KUROGANE_DAEMON_DIR=/usr/local/share/kurogane/daemon \
    KUROGANE_EXTENSIONS_DIR=/usr/local/share/kurogane/extensions
EXPOSE 8080 8443
# Bash can open the socket itself, so the image needs no HTTP client.
HEALTHCHECK --interval=10s --timeout=5s --start-period=60s --start-interval=1s \
    CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080 && printf 'GET /api/v1/health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '^HTTP/1\\.[01] 200' <&3"]
ENTRYPOINT ["kurogane"]
CMD ["serve"]

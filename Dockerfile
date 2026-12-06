# syntax=docker/dockerfile:1

# The Spindle server: its database, schedule and web UI. It asks the agent on the host (spindle-agent, installed
# from the package) to read disks and run tests and scrubs, through the agent's unix socket (see the README).
#
# VARIANT=gnu (the default): the server linked against glibc, with glibc's loader and the libraries it needs, and
# nothing else. VARIANT=musl: a static musl binary alone, with mimalloc in place of musl's allocator (which keeps the
# memory the server frees).
ARG VARIANT=gnu

# The frontend is the same for every architecture: build it once, natively.
FROM --platform=$BUILDPLATFORM node:26.14.0-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# Backblaze's drive statistics, which the server compiles in: the release drive-stats.lock names, downloaded and
# verified (both signatures, the checksums and the lock) by the same script as `mise run drive-stats`. The same for
# every architecture. CI uses this stage too (`--target drive-stats --output`): it needs OpenSSL 3.5 for ML-DSA.
FROM --platform=$BUILDPLATFORM alpine:3.24 AS drive-stats-fetch
RUN apk add --no-cache bash coreutils curl gnupg openssl
WORKDIR /src
COPY scripts/drive-stats.sh scripts/
COPY crates/spindle-drive-stats/drive-stats.lock crates/spindle-drive-stats/
COPY crates/spindle-drive-stats/keys crates/spindle-drive-stats/keys
RUN scripts/drive-stats.sh fetch

FROM scratch AS drive-stats
COPY --from=drive-stats-fetch /src/crates/spindle-drive-stats/data/ /

# A static musl binary, built natively for each target platform.
FROM rust:1.100.1-alpine AS build-musl
RUN apk add --no-cache musl-dev gcc
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY .sqlx .sqlx
COPY crates crates
COPY --from=web /src/web/dist web/dist
COPY --from=drive-stats / crates/spindle-drive-stats/data/
# Appended to the version (`--version`), e.g. -dev.205+abc1234 for a build of main (commits up to it, and the commit).
ARG SPINDLE_VERSION_SUFFIX=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=target-musl \
    set -eux; \
    cargo build --locked --release -p spindle; \
    mkdir -p /rootfs/data; \
    chmod 1777 /rootfs/data; \
    cp target/release/spindle /rootfs/spindle

# Linked against Debian's glibc, built natively for each target platform; the libraries it needs go along, at the
# paths its loader looks in.
FROM rust:1.100.1-slim-trixie AS build-gnu
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY .sqlx .sqlx
COPY crates crates
COPY --from=web /src/web/dist web/dist
COPY --from=drive-stats / crates/spindle-drive-stats/data/
ARG SPINDLE_VERSION_SUFFIX=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=target-gnu \
    set -eux; \
    cargo build --locked --release -p spindle; \
    mkdir -p /rootfs/data; \
    chmod 1777 /rootfs/data; \
    cp target/release/spindle /rootfs/spindle; \
    for lib in $(ldd /rootfs/spindle | awk '$2 == "=>" {print $3} $1 ~ /^\// {print $1}'); do \
      cp -L --parents "$lib" /rootfs/; \
    done; \
    chroot /rootfs /spindle --version

# /data (1777, copied as contents) holds the database: a new named volume takes its mode, so any uid may write it.
FROM scratch AS musl
COPY --from=build-musl /rootfs/ /

FROM scratch AS gnu
COPY --from=build-gnu /rootfs/ /

FROM ${VARIANT}
LABEL org.opencontainers.image.source="https://github.com/nikarh/spindle" \
      org.opencontainers.image.description="Disk health: SMART history, self-tests and btrfs scrubs on a schedule, with a web UI" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
# nobody:nogroup. Any other uid:gid works too (`user:` in compose); it needs the socket's group (`group_add:`).
USER 65534:65534
VOLUME /data
EXPOSE 8080
# The first checks every second: a proxy (traefik) routes to it only once it is healthy.
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --start-interval=1s CMD ["/spindle", "healthcheck"]
ENTRYPOINT ["/spindle"]

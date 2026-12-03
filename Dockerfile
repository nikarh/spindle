# syntax=docker/dockerfile:1

# The Spindle server: its database, schedule and web UI. It asks the agent on the host (spindle-agent, installed
# from the package) to read disks and run tests and scrubs, through the agent's unix socket (see the README).

# The frontend is the same for every architecture: build it once, natively.
FROM --platform=$BUILDPLATFORM node:26.14.0-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# A static musl binary, built natively for each target platform.
FROM rust:1.100.1-alpine AS build
RUN apk add --no-cache musl-dev gcc
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY .sqlx .sqlx
COPY crates crates
COPY --from=web /src/web/dist web/dist
# Appended to the version (`--version`), e.g. -dev+abc1234 for a build of a branch.
ARG SPINDLE_VERSION_SUFFIX=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eux; \
    cargo build --locked --release -p spindle; \
    mkdir -p /rootfs/data; \
    chmod 1777 /rootfs/data; \
    cp target/release/spindle /rootfs/spindle

FROM scratch
# /data (1777, copied as contents) holds the database: a new named volume takes its mode, so any uid may write it.
COPY --from=build /rootfs/ /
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

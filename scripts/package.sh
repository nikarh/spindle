#!/usr/bin/env bash
# Release binaries of the agent and the server (with the frontend embedded), and the agent's Arch Linux package, in
# out/. The server is static (musl): its image has no libc. The agent runs on the host, which has glibc: linked against
# it, the binary is smaller and gets glibc's allocator. It needs glibc 2.35 or later (Debian 12, Ubuntu 22.04).
#
#   scripts/package.sh [x86_64|aarch64]
#
# Needs zig, cargo-zigbuild and nfpm (mise run package installs them), a built frontend (web/dist) and the drive
# statistics (mise run drive-stats).
set -euo pipefail
arch=${1:-x86_64}
case "${arch}" in
  x86_64) goarch=amd64 ;;
  aarch64) goarch=arm64 ;;
  *) echo "unknown architecture: ${arch}" >&2 && exit 2 ;;
esac
cd "$(dirname "$0")/.."
[[ -f web/dist/index.html ]] || { echo "web/dist is missing: mise run web:build" >&2; exit 1; }
glibc=2.35
musl=${arch}-unknown-linux-musl
gnu=${arch}-unknown-linux-gnu
rustup target add "${musl}" "${gnu}" >/dev/null
cargo zigbuild --locked --release --target "${musl}" -p spindle
# The suffix sets the oldest glibc the binary runs with.
cargo zigbuild --locked --release --target "${gnu}.${glibc}" -p spindle-agent
agent=target/${gnu}/release/spindle-agent
server=target/${musl}/release/spindle

stage=target/package
rm -rf "${stage}"
mkdir -p "${stage}" out
install -m 0755 "${agent}" "${stage}/spindle-agent"
version=$(cargo pkgid -p spindle | sed 's/.*[#@]//')${SPINDLE_VERSION_SUFFIX:-}
if [[ "${arch}" == "$(uname -m)" ]]; then
  for binary in "${agent}" "${server}"; do
    reported=$("${binary}" --version | awk '{print $2}')
    [[ "${reported}" == "${version}" ]] || { echo "${binary} is ${reported}, expected ${version}" >&2; exit 1; }
  done
fi
# Arch versions can't hold '-' or '+': 0.1.0-dev+abc1234 becomes 0.1.0.dev.abc1234.
pkg_version=$(echo "${version}" | tr -- '-+' '..')
SPINDLE_ARCH=${goarch} SPINDLE_PKG_VERSION=${pkg_version} nfpm package --config dist/packaging/nfpm.yaml \
  --packager archlinux --target "out/spindle-agent-${arch}.pkg.tar.zst"
cp "${agent}" "out/spindle-agent-${arch}"
cp "${server}" "out/spindle-${arch}"
# Where the server's compiled-in Backblaze data comes from, and Backblaze's conditions: shipped next to the binaries
# (not in the image).
cp crates/spindle-drive-stats/data/NOTICE.md out/NOTICE.md
echo "out/spindle-agent-${arch}.pkg.tar.zst (${pkg_version}), out/spindle-agent-${arch}, out/spindle-${arch}, out/NOTICE.md"

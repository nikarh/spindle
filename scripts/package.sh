#!/usr/bin/env bash
# A static release binary (musl, with the frontend embedded) and its Arch Linux package, in out/.
#
#   scripts/package.sh [x86_64|aarch64]
#
# Needs zig, cargo-zigbuild and nfpm (mise run package installs them) and a built frontend (web/dist).
set -euo pipefail
arch=${1:-x86_64}
case "${arch}" in
  x86_64) goarch=amd64 ;;
  aarch64) goarch=arm64 ;;
  *) echo "unknown architecture: ${arch}" >&2 && exit 2 ;;
esac
cd "$(dirname "$0")/.."
[[ -f web/dist/index.html ]] || { echo "web/dist is missing: mise run web:build" >&2; exit 1; }
target=${arch}-unknown-linux-musl
rustup target add "${target}" >/dev/null
cargo zigbuild --locked --release --target "${target}"
binary=target/${target}/release/spindle

stage=target/package
rm -rf "${stage}"
mkdir -p "${stage}" out
install -m 0755 "${binary}" "${stage}/spindle"
version=$(cargo pkgid | sed 's/.*[#@]//')${SPINDLE_VERSION_SUFFIX:-}
if [[ "${arch}" == "$(uname -m)" ]]; then
  reported=$("${stage}/spindle" --version | awk '{print $2}')
  [[ "${reported}" == "${version}" ]] || { echo "the binary is ${reported}, expected ${version}" >&2; exit 1; }
fi
# Arch versions can't hold '-' or '+': 0.1.0-dev+abc1234 becomes 0.1.0.dev.abc1234.
pkg_version=$(echo "${version}" | tr -- '-+' '..')
SPINDLE_ARCH=${goarch} SPINDLE_PKG_VERSION=${pkg_version} nfpm package --config dist/packaging/nfpm.yaml \
  --packager archlinux --target "out/spindle-${arch}.pkg.tar.zst"
cp "${binary}" "out/spindle-${arch}"
echo "out/spindle-${arch}.pkg.tar.zst (${pkg_version})"

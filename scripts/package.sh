#!/usr/bin/env bash
# Release archives of the agent and the server (with the frontend embedded), and the agent's Arch Linux and Debian
# packages, in out/; the bare binaries in target/bin/ (for the images and checks, not release files). The agent runs
# on the host, which has glibc: linked against it, the binary is smaller and gets glibc's allocator. It needs glibc
# 2.28 or later (RHEL/Alma/Rocky 8, Debian 10, Ubuntu 18.10 and newer). The server is built twice, and both are
# release files: linked against glibc (the same floor) for the default image, which carries glibc's loader and
# libraries, and static (musl) for the -musl image. The musl build has mimalloc in place of musl's allocator, which
# is slow and keeps the memory the server frees. Each binary carries the list of crates it was built from
# (cargo-auditable's .dep-v0 section), which `cargo audit bin`, Syft, Trivy and Grype read. Each archive has an SBOM
# next to it, <archive>.spdx.json: Syft's reading of that list.
#
#   scripts/package.sh [x86_64|aarch64]
#
# Needs zig, cargo-zigbuild, cargo-auditable, nfpm and syft (mise run package installs them), jq, a built frontend
# (web/dist) and the drive statistics (mise run drive-stats).
set -euo pipefail
arch=${1:-x86_64}
case "${arch}" in
  x86_64) goarch=amd64 ;;
  aarch64) goarch=arm64 ;;
  *) echo "unknown architecture: ${arch}" >&2 && exit 2 ;;
esac
cd "$(dirname "$0")/.."
[[ -f web/dist/index.html ]] || { echo "web/dist is missing: mise run web:build" >&2; exit 1; }
glibc=2.28
musl=${arch}-unknown-linux-musl
gnu=${arch}-unknown-linux-gnu
rustup target add "${musl}" "${gnu}" >/dev/null
# cargo auditable runs `cargo zigbuild` with itself as rustc's wrapper for this workspace's crates, which embeds the
# dependency list in each binary.
cargo auditable zigbuild --locked --release --target "${musl}" -p spindle
# The suffix sets the oldest glibc the binary runs with.
cargo auditable zigbuild --locked --release --target "${gnu}.${glibc}" -p spindle-agent -p spindle
agent=target/${gnu}/release/spindle-agent
server=target/${musl}/release/spindle
server_gnu=target/${gnu}/release/spindle
# Each carries its dependency list (stripping keeps the section).
for binary in "${agent}" "${server}" "${server_gnu}"; do
  grep -q ' \.dep-v0 ' < <(readelf -S -W "${binary}") || { echo "${binary} has no dependency list" >&2; exit 1; }
done

stage=target/package
rm -rf "${stage}"
mkdir -p "${stage}" out
install -m 0755 "${agent}" "${stage}/spindle-agent"
version=$(cargo pkgid -p spindle | sed 's/.*[#@]//')${SPINDLE_VERSION_SUFFIX:-}
if [[ "${arch}" == "$(uname -m)" ]]; then
  for binary in "${agent}" "${server}" "${server_gnu}"; do
    reported=$("${binary}" --version | awk '{print $2}')
    [[ "${reported}" == "${version}" ]] || { echo "${binary} is ${reported}, expected ${version}" >&2; exit 1; }
  done
fi
# A build of main (0.1.0-dev.205+abc1234: the commits up to it, and the commit) is packaged with that number, so that
# each build of main is newer than the one before (the pacman repository refuses anything else), and newer than the
# release of its base version if that is out already (Cargo.toml keeps it until the next release PR), or older:
#
#              released v0.1.0          no v0.1.0 yet
#   deb    0.1.0+dev205.abc1234     0.1.0~dev205.abc1234
#   Arch   0.1.0.dev205.abc1234     0.1.0dev205.abc1234
#
# (Arch versions can't have + or -.)
if [[ "${version}" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-dev\.([0-9]+)\+([0-9a-f]+)$ ]]; then
  base=${BASH_REMATCH[1]} build="dev${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
  if git ls-remote --exit-code --tags origin "refs/tags/v${base}" > /dev/null 2>&1; then
    deb_version="${base}+${build}" arch_version="${base}.${build}"
  else
    deb_version="${base}~${build}" arch_version="${base}${build}"
  fi
elif [[ "${version}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  deb_version=${version} arch_version=${version}
else
  echo "can't package version ${version}" >&2
  exit 1
fi
echo "packaging ${version} as ${deb_version} (deb) and ${arch_version} (Arch)"
export SPINDLE_ARCH=${goarch}
SPINDLE_PKG_VERSION=${arch_version} nfpm package --config dist/packaging/nfpm.yaml \
  --packager archlinux --target "out/spindle-agent-${arch}.pkg.tar.zst"
SPINDLE_PKG_VERSION=${deb_version} nfpm package --config dist/packaging/nfpm.yaml \
  --packager deb --target "out/spindle-agent_${goarch}.deb"

# Each executable is released as a flat archive (no directory): `curl -L <url> | tar xz spindle` takes the binary
# alone. The same bytes for the same commit: owners, order, times and gzip's header are fixed.
mtime=$(git log -1 --format=%ct 2>/dev/null || echo 0)
mkdir -p target/bin
# git-cliff's changelog, from the first release PR on.
changelog=()
[[ ! -f CHANGELOG.md ]] || changelog=(CHANGELOG.md)
archive() { # <release name> <binary> <name in the archive> <crate> [more files]
  local name=$1 binary=$2 exe=$3 crate=$4 dir=target/archive/$1 sbom=out/$1.tar.gz.spdx.json
  shift 4
  rm -rf "${dir}"
  mkdir -p "${dir}"
  install -m 0755 "${binary}" "target/bin/${name}"
  install -m 0755 "${binary}" "${dir}/${exe}"
  install -m 0644 LICENSE-MIT LICENSE-APACHE README.md "${changelog[@]}" "$@" "${dir}/"
  local files
  mapfile -t files < <(cd "${dir}" && ls)
  tar --owner=0 --group=0 --numeric-owner --sort=name --mtime="@${mtime}" -C "${dir}" -cf - "${files[@]}" \
    | gzip -9n > "out/${name}.tar.gz"
  SYFT_CHECK_FOR_APP_UPDATE=false syft scan -q "out/${name}.tar.gz" -o "spdx-json=${sbom}"
  jq -e --arg crate "${crate}" '[.packages[] | select(.name == $crate)] | length == 1' "${sbom}" > /dev/null \
    || { echo "${sbom} doesn't list the ${crate} crate" >&2; exit 1; }
}
archive "spindle-agent-${arch}-linux-gnu" "${agent}" spindle-agent spindle-agent
# Where the server's compiled-in Backblaze data comes from, and Backblaze's conditions: in the server's archives (not
# in the images).
notice=crates/spindle-drive-stats/data/NOTICE.md
archive "spindle-${arch}-linux-gnu" "${server_gnu}" spindle spindle "${notice}"
archive "spindle-${arch}-linux-musl" "${server}" spindle spindle "${notice}"
echo "out/spindle-agent-${arch}.pkg.tar.zst (${arch_version}), out/spindle-agent_${goarch}.deb (${deb_version}),"
echo "out/spindle-agent-${arch}-linux-gnu.tar.gz, out/spindle-${arch}-linux-gnu.tar.gz,"
echo "out/spindle-${arch}-linux-musl.tar.gz, and an SBOM of each archive (.spdx.json)"
echo "(the binaries alone: target/bin/)"

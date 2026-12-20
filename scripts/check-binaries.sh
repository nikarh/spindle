#!/usr/bin/env bash
# Checks the release files scripts/package.sh built for an architecture without running them, so that it works for
# one the machine can't run: each archive holds its executable (0755), the license files, the README and the
# changelog (once there is one), and the server's also NOTICE.md, and nothing else; each binary is for that architecture; the glibc ones
# ask for the loader at the path the images and distributions have it, need only the libraries the image carries
# (Dockerfile.ci) and no glibc newer than 2.28; the musl server is static and has mimalloc in it; the agent's packages are for that
# architecture.
#
#   scripts/check-binaries.sh <x86_64|aarch64> [directory, default out]
set -euo pipefail
arch=$1 dir=${2:-out}
case "${arch}" in
  x86_64) machine='Advanced Micro Devices X86-64' loader=/lib64/ld-linux-x86-64.so.2 deb_arch=amd64 ;;
  aarch64) machine=AArch64 loader=/lib/ld-linux-aarch64.so.1 deb_arch=arm64 ;;
  *) echo "unknown architecture: ${arch}" >&2 && exit 2 ;;
esac
# What Dockerfile.ci copies: a binary linked against glibc 2.28 still has libpthread and libdl apart from libc.
libraries=(libc.so.6 libm.so.6 libpthread.so.0 libdl.so.2)
glibc=2.28
export LC_ALL=C

fail() {
  echo "$1: $2" >&2
  exit 1
}
check_machine() {
  [[ $(readelf -hW "$1" | sed -n 's/^ *Machine: *//p') == "${machine}" ]] || fail "$1" "not an ${arch} binary"
}
interpreter() { readelf -lW "$1" | sed -n 's/.*Requesting program interpreter: \(.*\)]$/\1/p'; }
needed() { readelf -dW "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p'; }

# The changelog once the repository has one (from the first release PR on).
changelog=()
[[ ! -f "$(dirname "$0")/../CHANGELOG.md" ]] || changelog=(CHANGELOG.md)
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
# Unpacks <release name>.tar.gz, checks what it holds and prints the path of its executable.
unpack() { # <release name> <executable> [more files]
  local archive=${dir}/$1.tar.gz exe=$2 to=${work}/$1
  local expected
  expected=$(printf '%s\n' "${@:2}" "${changelog[@]}" LICENSE-APACHE LICENSE-MIT README.md | sort)
  mkdir -p "${to}"
  tar -xzf "${archive}" -C "${to}"
  [[ $(tar -tzf "${archive}" | sort) == "${expected}" ]] \
    || fail "${archive}" "doesn't hold exactly ${expected//$'\n'/ }"
  [[ $(stat -c %a "${to}/${exe}") == 755 ]] || fail "${archive}" "${exe} isn't mode 0755"
  echo "${to}/${exe}"
}

agent=$(unpack "spindle-agent-${arch}-linux-gnu" spindle-agent)
server_gnu=$(unpack "spindle-${arch}-linux-gnu" spindle NOTICE.md)
musl=$(unpack "spindle-${arch}-linux-musl" spindle NOTICE.md)
for binary in "${agent}" "${server_gnu}"; do
  check_machine "${binary}"
  [[ $(interpreter "${binary}") == "${loader}" ]] || fail "${binary}" "its loader isn't ${loader}"
  mapfile -t libs < <(needed "${binary}")
  grep -qxF libc.so.6 < <(printf '%s\n' "${libs[@]}") || fail "${binary}" "not linked against glibc"
  for lib in "${libs[@]}"; do
    # On aarch64 the loader itself is one (it has __stack_chk_guard): it is loaded already, under that name.
    [[ ${lib} == "${loader##*/}" ]] && continue
    grep -qxF "${lib}" < <(printf '%s\n' "${libraries[@]}") || fail "${binary}" "needs ${lib}, which the image lacks"
  done
  newest=$(readelf -VW "${binary}" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n 1)
  [[ $(printf '%s\n' "${newest}" "${glibc}" | sort -V | tail -n 1) == "${glibc}" ]] \
    || fail "${binary}" "needs glibc ${newest}, newer than ${glibc}"
  echo "${binary#"${work}"/}: ${arch}, ${loader}, ${libs[*]}, glibc ${newest}"
done

check_machine "${musl}"
[[ -z $(interpreter "${musl}") && -z $(needed "${musl}") ]] || fail "${musl}" "not static"
# Its symbols are stripped; mimalloc's messages show it is linked in.
grep -qaF 'mimalloc: warning' "${musl}" || fail "${musl}" "mimalloc isn't linked in"
echo "${musl#"${work}"/}: ${arch}, static, with mimalloc"

deb=${dir}/spindle-agent_${deb_arch}.deb
[[ $(ar p "${deb}" control.tar.gz | tar -xzO ./control | sed -n 's/^Architecture: //p') == "${deb_arch}" ]] \
  || fail "${deb}" "not for ${deb_arch}"
pkg=${dir}/spindle-agent-${arch}.pkg.tar.zst
[[ $(tar --zstd -xOf "${pkg}" .PKGINFO | sed -n 's/^arch = //p') == "${arch}" ]] || fail "${pkg}" "not for ${arch}"
echo "${deb}, ${pkg}: ${arch}"

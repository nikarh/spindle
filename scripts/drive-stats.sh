#!/usr/bin/env bash
# Backblaze's drive statistics, as drive-failure-stats releases them (https://github.com/nikarh/drive-failure-stats),
# which the server compiles in (crates/spindle-drive-stats/build.rs). Only the lock is committed; the files are downloaded.
#
#   scripts/drive-stats.sh fetch          the release crates/spindle-drive-stats/drive-stats.lock names, into
#                                         crates/spindle-drive-stats/data/ (ignored by git); nothing when it's there
#   scripts/drive-stats.sh update [tag]   another release (default: the newest data-YYYY-qN), and the lock rewritten
#
# Nothing is used unless it verifies: SHA512SUMS must carry both of drive-failure-stats' release signatures, ML-DSA-87
# (OpenSSL 3.5 or later) and ed25519 (GnuPG), by the keys in crates/spindle-drive-stats/keys/, which must have the
# fingerprints below; every file must match SHA512SUMS, and for `fetch` the lock too.
set -euo pipefail
cd "$(dirname "$0")/.."

repo=nikarh/drive-failure-stats
lock=crates/spindle-drive-stats/drive-stats.lock
keys=crates/spindle-drive-stats/keys
data=crates/spindle-drive-stats/data
# The SHA-384 of the ML-DSA-87 key's DER encoding, and the GPG key's fingerprint (as drive-failure-stats' README has
# them).
ml_dsa_fingerprint=81c01de19590cb222deed220b88ed9c01c02b52628a80ab49517a0bbaf83e2bee7c59251908d3dab258cabff72852d41
gpg_fingerprint=D148923F974FD343564F8B04785AAE915321A4F0
# The files used: the data, its notice (shipped with releases), and what verifies them.
files=(drive-failure-stats.json NOTICE.md SHA512SUMS SHA512SUMS.sig SHA512SUMS.asc)
# Downloads go here first, and stay only until verified.
tmp=""
trap '[[ -z "${tmp}" ]] || rm -rf "${tmp}"' EXIT

die() {
  echo "drive-stats: $*" >&2
  exit 1
}

sum() { sha512sum < "$1" | cut -d' ' -f1; }
locked_tag() { awk '$1 == "tag" { print $2 }' "${lock}"; }
locked_sum() { awk -v f="$1" '$2 == f { print $1 }' "${lock}"; }

# Whether data/ holds exactly the locked files.
current() {
  [[ -f "${lock}" ]] || die "${lock} is missing"
  local f want
  for f in "${files[@]}"; do
    want=$(locked_sum "${f}")
    [[ -n "${want}" ]] || die "${lock} has no checksum of ${f}"
    [[ -f "${data}/${f}" && "$(sum "${data}/${f}")" == "${want}" ]] || return 1
  done
}

check_tools() {
  local tool
  for tool in curl openssl gpg sha512sum; do
    command -v "${tool}" > /dev/null || die "${tool} is needed"
  done
  grep -qi 'ML-DSA-87' < <(openssl list -signature-algorithms 2> /dev/null) ||
    die "OpenSSL 3.5 or later is needed for ML-DSA-87 signatures; this is $(openssl version)"
  local fp
  fp=$(openssl pkey -pubin -in "${keys}/signing-key.pem" -outform DER | sha384sum | cut -d' ' -f1)
  [[ "${fp}" == "${ml_dsa_fingerprint}" ]] || die "${keys}/signing-key.pem is not the pinned key (its fingerprint is ${fp})"
  fp=$(gpg --batch --with-colons --show-keys "${keys}/signing-key.asc" 2> /dev/null | awk -F: '$1 == "fpr" { print $10; exit }')
  [[ "${fp}" == "${gpg_fingerprint}" ]] || die "${keys}/signing-key.asc is not the pinned key (its fingerprint is ${fp:-none})"
}

# Downloads a release's files into a directory and checks the signatures and the checksums.
download() {
  local tag=$1 dir=$2 f
  [[ "${tag}" =~ ^data-[0-9]{4}-q[1-4]$ ]] || die "${tag} is not a data release (data-YYYY-qN)"
  echo "drive-stats: downloading ${tag}" >&2
  for f in "${files[@]}"; do
    curl -fsSL --retry 3 -o "${dir}/${f}" "https://github.com/${repo}/releases/download/${tag}/${f}" ||
      die "couldn't download ${f} of ${tag}"
  done
  openssl pkeyutl -verify -pubin -inkey "${keys}/signing-key.pem" -rawin \
    -in "${dir}/SHA512SUMS" -sigfile "${dir}/SHA512SUMS.sig" > /dev/null 2>&1 ||
    die "the ML-DSA-87 signature of ${tag}'s SHA512SUMS does not verify: refusing it"
  local home status
  home=$(mktemp -d)
  GNUPGHOME="${home}" gpg --batch --quiet --import "${keys}/signing-key.asc" 2> /dev/null
  status=$(GNUPGHOME="${home}" gpg --batch --status-fd 1 --verify "${dir}/SHA512SUMS.asc" "${dir}/SHA512SUMS" 2> /dev/null) ||
    status=""
  rm -rf "${home}"
  # VALIDSIG <signing key> ... <primary key>: a good signature, by the pinned key.
  grep -qE "^\[GNUPG:\] VALIDSIG .* ${gpg_fingerprint}\$" <<< "${status}" ||
    die "the GPG signature of ${tag}'s SHA512SUMS does not verify: refusing it"
  for f in drive-failure-stats.json NOTICE.md; do
    grep -qE "^[0-9a-f]{128}  ${f}\$" "${dir}/SHA512SUMS" || die "${tag}'s SHA512SUMS has no checksum of ${f}"
  done
  (cd "${dir}" && sha512sum --quiet --strict --ignore-missing -c SHA512SUMS) ||
    die "${tag}'s files don't match its SHA512SUMS: refusing them"
}

# Moves verified files into data/.
install_data() {
  local dir=$1 f
  rm -rf "${data}"
  mkdir -p "${data}"
  for f in "${files[@]}"; do
    mv "${dir}/${f}" "${data}/${f}"
  done
}

fetch() {
  if current; then
    return 0
  fi
  check_tools
  local tag f got
  tag=$(locked_tag)
  [[ -n "${tag}" ]] || die "${lock} names no tag"
  tmp=$(mktemp -d)
  download "${tag}" "${tmp}"
  for f in "${files[@]}"; do
    got=$(sum "${tmp}/${f}")
    [[ "${got}" == "$(locked_sum "${f}")" ]] ||
      die "${f} of ${tag} is not the file ${lock} names (its SHA-512 is ${got}): refusing it"
  done
  install_data "${tmp}"
  echo "drive-stats: ${tag} in ${data}" >&2
}

# The newest data release.
latest() {
  local auth=()
  if [[ -n "${GH_TOKEN:-}" ]]; then
    auth=(-H "Authorization: Bearer ${GH_TOKEN}")
  fi
  curl -fsSL "${auth[@]}" -H 'Accept: application/vnd.github+json' \
    "https://api.github.com/repos/${repo}/releases?per_page=100" |
    grep -oE '"tag_name": *"data-[0-9]{4}-q[1-4]"' | grep -oE 'data-[0-9]{4}-q[1-4]' | sort | tail -n 1
}

update() {
  check_tools
  local tag=${1:-} f
  if [[ -z "${tag}" || "${tag}" == latest ]]; then
    tag=$(latest) || die "couldn't list ${repo}'s releases"
    [[ -n "${tag}" ]] || die "${repo} has no data release"
  fi
  tmp=$(mktemp -d)
  download "${tag}" "${tmp}"
  {
    echo "# The drive-failure-stats release (https://github.com/${repo}) the server is built with,"
    echo "# and the SHA-512 of each of its files used. \`mise run drive-stats:update [tag]\` writes it;"
    echo "# \`mise run drive-stats\` downloads and verifies the files into crates/spindle-drive-stats/data/."
    echo "tag ${tag}"
    for f in "${files[@]}"; do
      echo "$(sum "${tmp}/${f}")  ${f}"
    done
  } > "${tmp}/lock"
  mv "${tmp}/lock" "${lock}"
  install_data "${tmp}"
  echo "drive-stats: ${lock} now names ${tag}" >&2
}

case "${1:-fetch}" in
  fetch) fetch ;;
  update) update "${2:-}" ;;
  *) die "usage: $0 fetch | update [tag]" ;;
esac

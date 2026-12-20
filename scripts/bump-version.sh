#!/usr/bin/env bash
# Bumps the workspace version in Cargo.toml, and the version the crates require of each other, and prints the new one.
#
#   scripts/bump-version.sh patch|minor|major|current|X.Y.Z   (current: the version as it is, for a first release)
set -euo pipefail
cd "$(dirname "$0")/.."

current=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
IFS=. read -r major minor patch <<< "$current"
case "${1:?usage: bump-version.sh patch|minor|major|current|X.Y.Z}" in
  current) next=$current ;;
  patch) next="$major.$minor.$((patch + 1))" ;;
  minor) next="$major.$((minor + 1)).0" ;;
  major) next="$((major + 1)).0.0" ;;
  *.*.*) next=$1 ;;
  *) echo "unknown bump $1" >&2 && exit 1 ;;
esac

sed -i "/^\[workspace\.package\]/,/^\[/s/^version\( *\)= *\"$current\"/version\1= \"$next\"/" Cargo.toml
# Path dependencies on the workspace's own crates (spindle-varlink = { version = "X", path = "../spindle-varlink" }).
sed -i -E "/^spindle[a-z-]* *= *\{.*path *= *\"\.\.\//s/version *= *\"$current\"/version = \"$next\"/" crates/*/Cargo.toml
cargo update -q --workspace --offline 2> /dev/null || cargo update -q --workspace
echo "$next"

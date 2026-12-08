# Development

[mise](https://mise.jdx.dev) installs the tools and runs the tasks:

- `mise run dev`: the agent on fixtures (fake `smartctl` and `btrfs`, a made-up sysfs in `dev/`, no root and no real
  disks), the server, and the UI on http://localhost:5173.
- `mise run dev:remote <url>`: the UI alone on http://localhost:5173, on a Spindle running elsewhere (its own disks,
  for real: what the UI does is done there). Behind a proxy that signs people in, put a signed-in browser's session
  cookie (`name=value`) in `SPINDLE_UI_COOKIE` or `dev/remote-cookie`.
- `mise run check`: formatting, lints, tests, cargo-deny, and that generated files are current.
- `mise run package`: the release archives of the agent (glibc 2.28 or later) and the server (glibc 2.28 or later,
  and static with musl), and the agent's Arch and Debian packages, in `out/` (the bare binaries in `target/bin/`);
  `mise run package aarch64` cross-compiles them for arm64. `scripts/check-binaries.sh <x86_64|aarch64>` checks
  what the archives hold and what the binaries link against, without running them.
- `mise run docker`: the server's image (glibc; `docker build --build-arg VARIANT=musl .` for the musl one).
- `mise run metadata`: regenerates the attribute metadata from Scrutiny's source.
- `mise run drive-stats`: Backblaze's drive statistics (below). The tasks that build run it first.

## The crates

The workspace has four crates: `crates/spindle` (the server), `crates/spindle-agent`, `crates/spindle-varlink`
(the Varlink wire format and the agent's interface, shared by both) and `crates/spindle-drive-stats` (Backblaze's drive
statistics as static data, compiled only when the data changes).

[AGENTS.md](../AGENTS.md) describes each crate's files and the rules a change follows. [How it works](../README.md#how-it-works)
in the README describes how the agent and the server fit together.

## Backblaze's drive statistics

The server compiles in drive-failure-stats' JSON (about 850 KB), but the repository holds only
`crates/spindle-drive-stats/drive-stats.lock`: the release (`data-YYYY-qN`) and the SHA-512 of each of its files used.
`mise run drive-stats` downloads them into `crates/spindle-drive-stats/data/` (ignored by git) and checks them before
using them: both signatures of `SHA512SUMS`, then every file against `SHA512SUMS` and against the lock. Anything that
doesn't verify is refused. When the files are there and match the lock, it does nothing. The build
(`crates/spindle-drive-stats/build.rs`) checks the JSON against the lock again and fails, naming the task, when it is
missing or another file; it turns the JSON into static tables of numbers, so nothing is parsed at run time.

`mise run drive-stats:update [tag]` moves to another release (by default the newest) and rewrites the lock. The
**Drive statistics** workflow runs it every week and opens a pull request when there is a newer one. A data update is
a commit to `main` and reaches the `main` image; there are no releases for data alone.

The signatures are checked with drive-failure-stats' release keys, pinned in `crates/spindle-drive-stats/keys/`
(`scripts/drive-stats.sh` refuses keys with other fingerprints):

- ML-DSA-87, `signing-key.pem`, checked with `openssl pkeyutl` (OpenSSL 3.5 or later). Its fingerprint, the SHA-384
  of its DER encoding, is
  `81c01de19590cb222deed220b88ed9c01c02b52628a80ab49517a0bbaf83e2bee7c59251908d3dab258cabff72852d41`.
- ed25519 (GnuPG), `signing-key.asc`: `D148923F974FD343564F8B04785AAE915321A4F0`.

Where OpenSSL is older (CI's runners), the Dockerfile's `drive-stats` stage does the same in Alpine:
`docker build --target drive-stats --output type=local,dest=crates/spindle-drive-stats/data .`

# Releasing

## How a release happens

1. Run the **Create a release PR** workflow (Actions → Create a release PR → patch / minor / major). It bumps the
   workspace version in `Cargo.toml`, regenerates `CHANGELOG.md` with git-cliff from the conventional commits, and
   opens a pull request titled `Release vX.Y.Z` with the release notes as its body.
2. Review and merge it. The **Release** workflow tags the merge commit and creates the GitHub release with the notes.
3. The **Publish** workflow builds the binaries for x86_64 and aarch64 (cross-compiled; the server with the frontend
   embedded twice, against glibc 2.28 or later and static with musl, and the agent against glibc 2.28 or later; with
   cargo-auditable, which embeds the list of crates in each binary) and the agent's Arch Linux and Debian packages,
   checks each binary's architecture, loader and libraries (`scripts/check-binaries.sh`), installs the amd64 `.deb` on
   the runner and checks the agent runs, wraps each server in a `FROM scratch` image (the glibc one with glibc's loader
   and libraries from Debian, and the `libc6` package's dpkg record for scanners), checks both amd64 images run
   read-only without capabilities as an arbitrary user and serve the UI to a trusted proxy only
   (`scripts/image-check.sh`) and runs the arm64 ones if the runner emulates arm64, pushes them to
   `ghcr.io/nikarh/spindle` for `linux/amd64` and `linux/arm64` as `X.Y.Z`, `X.Y` and `latest` (glibc) and the same with
   `-musl`, with BuildKit's SBOM and provenance attestations, signs GitHub attestations of the provenance of each image
   (pushed to the registry too), archive and package and of the SBOM of each image platform and archive, writes
   `SHA256SUMS` and its GPG signature, and uploads everything to the release. Then it adds each Arch package to the
   pacman repository of its architecture and installs the x86_64 one from there, as a user would.

Every push to `main` also updates the `latest` pre-release (the **Latest** workflow): the tag moves to the new
commit, the notes list the unreleased changes, and Publish uploads the same files, signed the same way, with the
version marked as a build of main (`0.1.1-dev.205+abc1234`: the commits up to it and the commit, from
`SPINDLE_VERSION_SUFFIX`), and pushes the images as `main`, `sha-<commit>` and the version with `-` for `+`
(`0.1.1-dev.205-abc1234`), and the same with `-musl`. The pre-release is never marked as GitHub's latest release, so
`releases/latest` keeps pointing at the newest `vX.Y.Z`.

Asset names never change, so `https://github.com/nikarh/spindle/releases/latest/download/<name>` always points at the
newest file. `<arch>` is `x86_64` or `aarch64`, `<debarch>` `amd64` or `arm64`:

| Asset | Contents |
| --- | --- |
| `spindle-agent-<arch>-linux-gnu.tar.gz` | The agent (glibc 2.28 or later: RHEL/Alma/Rocky 8, Debian 10, Ubuntu 18.10 and newer), with the license files, the README and `CHANGELOG.md` |
| `spindle-agent-<arch>.pkg.tar.zst` | The agent's Arch Linux package (binary, systemd unit, sysusers and tmpfiles entries) |
| `spindle-agent_<debarch>.deb` | The agent's Debian package (the same files; it enables and starts the agent) |
| `spindle-<arch>-linux-gnu.tar.gz` | The server with the UI embedded, linked against glibc 2.28 or later (the plain images hold the same binary), with the license files, the README, `CHANGELOG.md` and `NOTICE.md` (where the compiled-in Backblaze drive statistics come from, and Backblaze's conditions) |
| `spindle-<arch>-linux-musl.tar.gz` | The server, a static musl binary with mimalloc as its allocator (the `-musl` images hold the same binary), with the same files |
| `<archive>.spdx.json` | The SBOM of each archive above (SPDX 2.3 JSON, by Syft; `spindle-x86_64-linux-gnu.tar.gz.spdx.json` and so on): the crates its executable is built from |
| `SHA256SUMS`, `SHA256SUMS.asc` | Checksums of all of the above and their detached GPG signature |

Builds of `main` are packaged with the number of commits up to them, so each is newer than the one before:
`0.1.0~dev205.abc1234` (deb) and `0.1.0dev205.abc1234` (Arch) before v0.1.0 is released, `0.1.0+dev205.abc1234` and
`0.1.0.dev205.abc1234` after it (`scripts/package.sh`).

## The pacman repository

Pre-releases hold pacman repositories, signed by the release key like everything else
(`scripts/pacman-repo.sh`) for each architecture: `pacman-x86_64` and `pacman-aarch64` have every release,
`pacman-latest-x86_64` and `pacman-latest-aarch64` the newest 100 builds of `main`. pacman reads them as `Server = https://github.com/nikarh/spindle/releases/download/pacman-$arch` (or
`pacman-latest-$arch`). A version already in a repository is never replaced, and an older one is never added.

Dependabot's pull requests are merged by the **Auto-merge** workflow once every required check is green. The
**Drive statistics** workflow opens a pull request (as the release bot) when drive-failure-stats publishes newer data.

## One-time setup

### Release bot and the `release` environment

The release workflows act as a GitHub App (`nikarh-release-bot`), like the other nikarh repositories: the app needs
*Contents* and *Pull requests* read & write, and to be installed on the repository. The `release` environment
(Settings → Environments) only allows the `main` and `release` branches and `v*` tags, and holds these secrets:

| Secret | Value |
| --- | --- |
| `APP_CLIENT_ID` | The app's client ID (`Iv…`, on the app's settings page) |
| `APP_PRIVATE_KEY` | A private key of the app (PEM) |
| `GPG_PRIVATE_KEY` | ASCII armored private key that signs `SHA256SUMS` |
| `GPG_PASSPHRASE` | Its passphrase |

```sh
gh secret set APP_CLIENT_ID --env release --repo nikarh/spindle --body <client id>
gh secret set APP_PRIVATE_KEY --env release --repo nikarh/spindle < release-bot.private-key.pem
```

### GPG signing key

"spindle releases" (`AC3465A6311E0030370FDD3417E22569E25C15F0`, ed25519, until 2029-12-03) is in the maintainer's GPG
keyring, its passphrase in the desktop keyring (`secret-tool lookup service spindle-release-gpg`). The public key is
[`signing-key.asc`](signing-key.asc). To set the secrets again:

```sh
secret-tool lookup service spindle-release-gpg | gh secret set GPG_PASSPHRASE --env release --repo nikarh/spindle
secret-tool lookup service spindle-release-gpg \
  | gpg --batch --pinentry-mode loopback --passphrase-fd 0 --armor \
    --export-secret-keys AC3465A6311E0030370FDD3417E22569E25C15F0 \
  | gh secret set GPG_PRIVATE_KEY --env release --repo nikarh/spindle
```

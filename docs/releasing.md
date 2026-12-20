# Releasing

## How a release happens

1. Run the **Create a release PR** workflow (Actions → Create a release PR → patch / minor / major, or current for the
   first release: the version `Cargo.toml` has). It bumps the workspace version in `Cargo.toml`, regenerates
   `CHANGELOG.md` with git-cliff from the conventional commits, and opens a pull request titled `Release vX.Y.Z` with
   the release notes as its body.
2. Review and merge it. The **Release** workflow tags the merge commit, creates the GitHub release with the notes,
   and starts Publish.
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
   pacman repository of its architecture and installs the x86_64 one from there, as a user would. It publishes only
   a tag whose commit is on `main`.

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

Dependabot proposes an update only once it is a week old, and its pull requests are merged by the **Auto-merge**
workflow once every required check is green, except updates of GitHub Actions, which are merged by hand. The **Drive
statistics** workflow opens a pull request when drive-failure-stats publishes newer data.

### Credentials

The workflows act with their own `GITHUB_TOKEN`, which is good for one repository and one run: no credential outlives
a run or reaches another repository. Its events start no workflows, so each workflow starts the next itself: Release
and Latest call Publish, and Create a release PR and Drive statistics approve the checks of the pull request they open
(GitHub holds them for approval, as an outside contributor's).

Publish keeps the tools apart from the credentials, one per job: the builds (cargo, npm, zig, nfpm, syft, pacman's
packages) run with a read-only token and no secrets; the attestations, the image push (skopeo), the signing (gpg, with
no token at all, `scripts/sign-release.sh`) and the upload (gh) each get only what they need, and run nothing else.
The pacman repositories are prepared next to the builds, signed by the sign job and uploaded by the upload job
(`scripts/pacman-repo.sh prepare` and `upload`).

## The pacman repository

Pre-releases hold pacman repositories, signed by the release key like everything else
(`scripts/pacman-repo.sh`) for each architecture: `pacman-x86_64` and `pacman-aarch64` have every release,
`pacman-latest-x86_64` and `pacman-latest-aarch64` the newest 100 builds of `main`. pacman reads them as `Server = https://github.com/nikarh/spindle/releases/download/pacman-$arch` (or
`pacman-latest-$arch`). A version already in a repository is never replaced, and an older one is never added.

## One-time setup

### The `release` environment

The `release` environment (Settings → Environments) only allows the `main` branch and `v*` tags, and holds the signing
key, used by Publish's sign job alone:

| Secret | Value |
| --- | --- |
| `GPG_PRIVATE_KEY` | ASCII armored private key that signs `SHA256SUMS` and the pacman repositories |
| `GPG_PASSPHRASE` | Its passphrase |

The workflows open pull requests with `GITHUB_TOKEN`: Settings → Actions → General → "Allow GitHub Actions to create
and approve pull requests" is on.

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

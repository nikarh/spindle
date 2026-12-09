# Spindle

Spindle watches the health of the disks in a Linux server. It reads each disk's SMART data every half hour and
keeps its history, runs the disks' self-tests and btrfs scrubs in the hours you allow, and tells you when a disk gets
worse: on its web page and, if you like, as a notification on your phone.

![The overview: a scrub running, five disks with their status and what was found, three btrfs filesystems](docs/screenshots/overview.png)

## Spindle and Scrutiny

Spindle does the same job as [Scrutiny](https://github.com/AnalogJ/scrutiny): a web page with your disks' SMART data
and its history. What it does differently:

- **Old errors can be acknowledged.** A disk is flagged again only when a counter rises, not for counts it already had.
- **It runs self-tests and btrfs scrubs** on a schedule, in the hours you allow.
- **It never wakes a sleeping disk** just to read it.
- **It is lighter:** one unprivileged container, no InfluxDB, and a small agent on the host for the disk access.
- **It imports Scrutiny's history**, so you keep what you have.

What it doesn't do: Spindle watches the host it runs on, not many machines from one page. It runs on Linux (x86_64
and aarch64), scrubs only btrfs filesystems, and notifies only through [ntfy](https://ntfy.sh).

## Screenshots

A disk's page: what was found, the history of each value, every attribute against its baseline.

![A disk's page with a warning: two uncorrectable errors appeared ten days ago, their history over a year](docs/screenshots/disk.png)

The schedule: every planned test and scrub, when it last ran, when it is due and what it waits for.

![The Schedule page: a scrub running, and every self-test and scrub with its last run, next run and hours](docs/screenshots/schedule.png)

A btrfs filesystem: its devices, scrubs and their errors.

![A filesystem's page with its two devices and its scrubs](docs/screenshots/filesystem.png)

On a phone the tables become cards.

<p>
  <img src="docs/screenshots/phone-overview.png" width="260" alt="The overview on a phone">
  <img src="docs/screenshots/phone-disk.png" width="260" alt="A disk's page on a phone">
</p>

The screenshots show made-up disks from the test fixtures, with a year of made-up history.

## Features

- **History.** Every value is kept when it changes, so years of readings take little space. Each value has a chart
  that shows when it changed, along with acknowledgements and imported history.
- **Status from change:**
  - A rise of an error counter (media, link or mechanical) since the baseline is a **warning** for 30 days, then a
    **notice**.
  - **Failing** means a counter fell below the manufacturer's threshold now, SMART's overall result is FAILED, a
    self-test failed after the baseline, or a scrub found errors it couldn't repair.
  - Counts that were already there when Spindle first saw the disk, and nothing since, are notices.
- **Self-tests on a schedule:**
  - A short test every 30 days and a read of the whole surface every 180 days, by default.
  - Everything runs in the allowed hours (08:00–13:00 by default), per disk and per filesystem if you like.
  - A disk whose extended self-test doesn't fit in the hours is read in **segments** (selective self-tests), one
    window at a time, until the whole surface is done. A segment still running when the hours end is stopped, and the
    next one starts where it got to.
  - One long job at a time: an extended self-test never runs during another one, nor during a scrub of the disk's
    filesystem.
  - Any of them from a disk's page, at once and whatever the hours: the short self-test, the extended one in
    segments (selective self-tests: exact progress, pause and resume; the default for a full read) or in one run
    (the disk's own extended self-test), and the conveyance self-test, which is never scheduled. Whichever extended
    self-test reads the whole disk counts for the schedule, and closes one in segments under way that it made
    needless. A test the disk reports in steps of
    10% shows an estimate between them, marked as one.
  - **Run early** on the Schedule page makes a task due now: it starts in its next hours, once nothing holds it back.
  - A sleeping disk is never woken just to be read. Whether each hard disk spins is checked every 10 seconds by
    default (ATA CHECK POWER MODE, which doesn't wake it or count as I/O), so a disk shows asleep or awake within
    seconds of it changing, and one that wakes after sleeping through a reading is read then.
  - The Schedule page lists every planned task: when it last ran, when it is due, and what it waits for.
- **btrfs scrubs:**
  - Every 90 days by default, or from the page, with progress, errors per device and a history.
  - A scheduled scrub still running when its hours end is **paused** and resumed in the next window. You can pause
    and resume one by hand too.
  - Scrubs started outside Spindle show as they run.
- **Notifications** through [ntfy](https://ntfy.sh): a disk that gets worse, tests and scrubs as they start and end,
  the agent out of reach. See [Notifications](#notifications).
- **Backblaze's drive statistics** on each ATA disk's page, from
  [Backblaze Drive Stats](https://www.backblaze.com/cloud-storage/resources/hard-drive-test-data) (as
  [drive-failure-stats](https://github.com/nikarh/drive-failure-stats) aggregates it, built in, no network):
  - the annualized failure rate of the disk's model, with its 95% interval, and of the model's drives that went into
    service the same year as the disk (estimated from its power-on hours);
  - each of the disk's values decoded as Backblaze's are, the range it falls in and how often drives in that range
    failed, against drives at zero;
  - every SMART attribute's failure rate for the model, and what stands out: the likely failure mode (media,
    interface or mechanical), next to what the model's failed drives showed;
  - a disk Backblaze doesn't run is matched to nothing: the figures are then those of all its hard disks or SSDs,
    and say so. A model matches only on its model number, kind (SSD or not) and capacity (within 1%). NVMe and SCSI
    disks get nothing: Backblaze runs none.

  The figures inform: they never change a disk's status.
- **Imports Scrutiny's history** (see [below](#importing-scrutinys-history)). Attribute names, descriptions and
  Backblaze failure rates come from [Scrutiny](https://github.com/AnalogJ/scrutiny)'s metadata.

## How it works

Spindle is two programs:

- **`spindle-agent`** runs on the host. It is small and keeps no state: it answers a fixed set of calls on a unix
  socket, `/run/spindle/agent.sock`. It lists the disks and btrfs filesystems, reads a disk's SMART data (with
  `smartctl`), tells whether the hard disks spin (one ioctl per disk), starts and aborts self-tests, and starts, cancels and reports btrfs scrubs. It decides nothing.
- **`spindle`**, the server, runs in a container, unprivileged. It keeps the history in a SQLite database, holds the
  configuration, the schedule and the health logic, and serves the web page. Everything it does to a disk goes
  through the agent.

### The agent's privileges

The agent runs as its own user, `spindle-agent`, not root. It is in the `disk` group (to open the disks) and has
three capabilities: `CAP_SYS_RAWIO` for SMART commands and self-tests, `CAP_SYS_ADMIN`, which the kernel requires for
btrfs scrubs and NVMe admin commands, and `CAP_SYSLOG`, to read in the kernel's log how a scrub ended that
btrfs-progs didn't record. It has no network and access to disk devices and `/dev/kmsg` (read-only) only; `/usr`,
`/boot` and `/etc` are read-only to it, and file permissions keep it out of everything else. The rest of the system
stays writable as far as the sandbox goes, because a scrub that repairs needs its filesystem mounted read-write: the
agent scrubs through a read-write mount of each filesystem.

A scrub runs as the agent's child and goes on when the agent stops or restarts: the server follows it through the
next agent.

### The socket

Only root and members of the socket's group (`spindle`) may call the agent. The socket speaks
[Varlink](https://varlink.org) (interface `io.spindle.Agent`, described in
`crates/spindle-varlink/src/io.spindle.Agent.varlink`), so you can call it by hand:

```sh
varlinkctl introspect /run/spindle/agent.sock io.spindle.Agent
varlinkctl call /run/spindle/agent.sock io.spindle.Agent.Inventory '{}'
```

## Install

### The agent

The agent needs `smartctl` (smartmontools 7.0 or later) and, for scrubs, `btrfs` (btrfs-progs).

The agent is for x86_64 and aarch64 (arm64) Linux with glibc 2.28 or later (RHEL/Alma/Rocky 8, Debian 10,
Ubuntu 18.10 and newer, Arch).

#### Arch Linux

From Spindle's pacman repository, whose packages and database are signed by its release key ("spindle releases",
`AC3465A6311E0030370FDD3417E22569E25C15F0`):

```sh
curl -fsSL https://raw.githubusercontent.com/nikarh/spindle/main/docs/signing-key.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key AC3465A6311E0030370FDD3417E22569E25C15F0
printf '\n[spindle]\nServer = https://github.com/nikarh/spindle/releases/download/pacman-$arch\n' \
  | sudo tee -a /etc/pacman.conf
sudo pacman -Sy spindle-agent
sudo systemctl enable --now spindle-agent
```

`pacman-$arch` has the releases; `pacman-latest-$arch` has every build of `main` instead. Both exist for `x86_64` and
`aarch64`.

#### Debian and Ubuntu

The `.deb` creates the agent's user and group and starts it (`spindle-agent_arm64.deb` on arm64):

```sh
curl -fLO https://github.com/nikarh/spindle/releases/latest/download/spindle-agent_amd64.deb
sudo apt install ./spindle-agent_amd64.deb
```

#### The files of a release

Every [release](https://github.com/nikarh/spindle/releases) has, for `x86_64` and `aarch64` (`<arch>` below), the
packages, the agent's binary (`spindle-agent-<arch>-linux-gnu.tar.gz`) and the server's two
(`spindle-<arch>-linux-gnu.tar.gz`, `spindle-<arch>-linux-musl.tar.gz`), and the `latest` pre-release has the newest
build of `main`. Each archive holds the executable, the license files, the README and `CHANGELOG.md` (the server's also
`NOTICE.md`), with no directory around them, and has an SBOM next to it (`<archive>.spdx.json`, SPDX 2.3: the crates its
executable is built from). `SHA256SUMS.asc` signs the checksums of the files:

```sh
base=https://github.com/nikarh/spindle/releases/latest/download
curl -fL -O "$base/spindle-agent_amd64.deb" -O "$base/SHA256SUMS" -O "$base/SHA256SUMS.asc"
curl -fL https://raw.githubusercontent.com/nikarh/spindle/main/docs/signing-key.asc | gpg --import
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

See [docs/releasing.md](docs/releasing.md) for every file a release has, and [Verifying](#verifying) for the signed
attestations of where each was built. `mise run package` builds the packages from source in `out/`.

#### Elsewhere

Install the binary from `spindle-agent-x86_64-linux-gnu.tar.gz` (or `spindle-agent-aarch64-linux-gnu.tar.gz`) as
`/usr/bin/spindle-agent`:

```sh
curl -fL https://github.com/nikarh/spindle/releases/latest/download/spindle-agent-x86_64-linux-gnu.tar.gz \
  | tar xz spindle-agent
sudo install -m 0755 spindle-agent /usr/bin/spindle-agent
```

Then install the files from `dist/`:

| From | To |
|---|---|
| `spindle-agent.service` | `/usr/lib/systemd/system/` |
| `spindle-agent.sysusers` | `/usr/lib/sysusers.d/spindle-agent.conf` |
| `spindle-agent.tmpfiles` | `/usr/lib/tmpfiles.d/spindle-agent.conf` |

Then run `systemd-sysusers`, `systemd-tmpfiles --create` and `systemctl enable --now spindle-agent`.

The unit sets up the agent's user and sandbox as [The agent's privileges](#the-agents-privileges) describes.

### The server

The image is `ghcr.io/nikarh/spindle`: `X.Y.Z`, `X.Y` and `latest` for releases, `main` for the newest build of
`main`. Each build of `main` is also tagged with its version, such as `0.1.0-dev.205-abc1234` (205 commits, then the
commit; `spindle --version` says `0.1.0-dev.205+abc1234`). Every tag is for `linux/amd64` and `linux/arm64`. It comes
in two variants, neither with a shell or any other program of a distribution:

| Tags | |
| --- | --- |
| `latest`, `X.Y.Z`, `X.Y`, `main` | The server linked against glibc, with glibc's loader and the libraries it needs (from Debian), and Debian's record of the `libc6` package they come from, for scanners. The one to use: it holds about 8 MB |
| `latest-musl`, `X.Y.Z-musl`, `X.Y-musl`, `main-musl` | The static musl binary alone, with mimalloc for its memory allocator. Smaller, but it holds about 30-40 MB |

The musl build links [mimalloc](https://github.com/microsoft/mimalloc) in place of musl's allocator, which is slow
and keeps the memory the server frees; the server and SQLite both allocate with it. It runs with mimalloc's defaults,
which can be changed with its [environment variables](https://microsoft.github.io/mimalloc/environment.html) (for
example `MIMALLOC_PURGE_DELAY=0` hands freed memory back at once). The glibc build uses glibc's allocator.

Both servers are also files of every release, for `x86_64` and `aarch64`: `spindle-<arch>-linux-gnu.tar.gz` (glibc
2.28 or later) and `spindle-<arch>-linux-musl.tar.gz` (static, with mimalloc), for example
`curl -fL https://github.com/nikarh/spindle/releases/latest/download/spindle-x86_64-linux-musl.tar.gz | tar xz spindle`.

```yaml
services:
  spindle:
    image: ghcr.io/nikarh/spindle:main
    restart: unless-stopped
    # Any user; it needs the agent's group (spindle), by number: getent group spindle
    user: "65534:65534"
    group_add: ["461"]
    read_only: true
    cap_drop: [ALL]
    security_opt: [no-new-privileges:true]
    volumes:
      - spindle:/data
      - /run/spindle:/run/spindle
      - ./spindle.toml:/etc/spindle/config.toml:ro
    environment:
      # The hours in the configuration are in this time zone.
      TZ: Europe/Berlin
      # Only requests from these addresses (the reverse proxy's), and only those naming a user.
      SPINDLE_TRUSTED_PROXIES: 172.30.0.2/32
      SPINDLE_USER_HEADER: Remote-User

volumes:
  spindle:
```

- `read_only`, `cap_drop: [ALL]` and `no-new-privileges`: the server writes only its database, needs no
  capabilities and never changes its user.
- `user` and `group_add`: the agent's socket is `0660`, owned by `root:spindle`. Membership of that group, and
  nothing else, lets the server call the agent.
- `/run/spindle` is mounted as a directory, not the socket, so the server still reaches the socket after the agent
  restarts and makes a new one.
- `/data` holds the database. A new named volume is writable by any user; a bind mount must be writable by the
  container's user.
- `TZ`: the allowed hours are local time. Without it they are UTC.
- `SPINDLE_TRUSTED_PROXIES` (required) and `SPINDLE_USER_HEADER`: the UI has no login of its own and full control
  of the schedule, tests and scrubs, so put it behind a reverse proxy that authenticates, and only that proxy may
  reach it. The configuration file can set them instead (`http.trusted_proxies`, `http.user_header`).

The image's healthcheck is `spindle healthcheck`. When the server can't reach the agent, the UI says why (no
socket, permission denied, agent not answering) and what to check.

### Verifying

Every release file and image is built by the Publish workflow, which signs a
[provenance attestation](https://docs.github.com/en/actions/concepts/security/artifact-attestations) of it (which
workflow built it, from which commit) and, for the archives and the images, one of its SBOM. The GitHub CLI checks
them:

```sh
# Built from this repository by its workflow:
gh attestation verify spindle-agent_amd64.deb --repo nikarh/spindle
gh attestation verify spindle-x86_64-linux-gnu.tar.gz --repo nikarh/spindle
gh attestation verify oci://ghcr.io/nikarh/spindle:main --repo nikarh/spindle
# The signed SBOM (an image has one for each platform):
gh attestation verify spindle-x86_64-linux-gnu.tar.gz --repo nikarh/spindle \
  --predicate-type https://spdx.dev/Document/v2.3 --format json --jq '.[].verificationResult.statement.predicate'
```

The binaries themselves list the crates they are built from
([cargo-auditable](https://github.com/rust-secure-code/cargo-auditable)), so scanners read them from the executable
or the image without the SBOM: `cargo audit bin spindle-agent`, `syft spindle`, `trivy rootfs .`,
`grype ghcr.io/nikarh/spindle:main`. The glibc image also carries Debian's record of the `libc6` package its
libraries come from, so scanners match glibc against Debian's advisories; the `-musl` image has nothing but the binary.
The images carry BuildKit's SBOM and provenance attestations too:

```sh
docker buildx imagetools inspect ghcr.io/nikarh/spindle:main --format '{{json .SBOM}}'
docker buildx imagetools inspect ghcr.io/nikarh/spindle:main --format '{{json .Provenance}}'
```

To list what a release archive's SBOM holds:

```sh
jq -r '.packages[] | "\(.name) \(.versionInfo)"' spindle-x86_64-linux-gnu.tar.gz.spdx.json
```

## Configuration

`/etc/spindle/config.toml` (or `--config`, or `$SPINDLE_CONFIG`); `dist/config.toml` is an example. Every setting
is optional, and without a file the defaults apply. Durations are written like `30s`, `30m`, `12h`, `7d` or `2w`.
Hours are local, written `start-end`: `8-13` starts at 08:00 and ends before 13:00, `22-4` wraps past midnight,
and `0-24` means any time.

| Setting | Default | |
|---|---|---|
| `database` | `/data/spindle.db` | The SQLite database. |
| `agent` | `/run/spindle/agent.sock` | The agent's socket. |
| `http.listen` | `0.0.0.0:8080` | Where the UI is served. `spindle healthcheck --address` must follow it. |
| `http.trusted_proxies` | none (required) | Addresses or CIDRs of the authenticating reverse proxy (`$SPINDLE_TRUSTED_PROXIES`, comma-separated). |
| `http.user_header` | none | The header the proxy names the user in; requests without it are refused (`$SPINDLE_USER_HEADER`). |
| `smart.interval` | `30m` | How often an awake disk is read. A sleeping disk isn't woken for it. |
| `smart.probe` | `5m` | How often a disk not read for `smart.interval` is checked for being awake with smartctl, without waking it: a disk that wakes between readings is read while it is up. A hard disk the agent tells the power state of is checked every `smart.power` instead, without smartctl, and isn't probed while it sleeps. |
| `smart.power` | `10s` | How often the agent is asked whether the hard disks spin (ATA CHECK POWER MODE, an ioctl per disk, which doesn't wake them or count as I/O): how soon a disk shows asleep or awake, and a disk that woke is read. |
| `smart.wake` | `24h` | A disk asleep through every reading this long is woken to be read, so its values and events don't go stale. `off`: never. |
| `smart.wake_hours` | `schedule.hours` | The local hours a sleeping disk may be woken in. |
| `smart.exclude` | `[]` | Kernel names never read (`sdf`). Virtual devices are never read. |
| `schedule.hours` | `8-13` | When scheduled work runs: tests start, extended self-tests and scrubs run. |
| `tests.short` | `30d` | A short self-test of each disk this often. `off`: never. |
| `tests.long` | `180d` | A read of each disk's whole surface this often. `off`: never. |
| `scrub.every` | `90d` | A scrub of each btrfs filesystem this often. `off`: never (the UI can still start one). |
| `health.recent` | `30d` | How long a rise stays a warning before it becomes a notice. |

A disk or a filesystem can have its own schedule. Disks are named by WWN ident (`wwn-0x…`), serial number or kernel
name; filesystems by label or fsid:

```toml
[disks."wwn-0x5000c500a1b2c3d4"]
short = "14d"
long = "off"
hours = "9-12"

[filesystems.archive]
every = "180d"
hours = "10-13"
```

`short`, `long` and `hours` for a disk, `every` and `hours` for a filesystem; what is left out comes from the
defaults above.

**Extended self-tests.** A disk whose extended self-test (its own estimate) fits in its hours runs it in one run
there. Otherwise it is read in segments (selective self-tests) sized to what is left of the window. Either way, one long job runs at a time.

**Scrubs.** A scrub runs per btrfs filesystem. When its hours end it is paused, and it is resumed in the next window
before anything new starts. A scrub started from the UI is not bound by the hours.

### Notifications

Spindle can send notifications to an [ntfy](https://ntfy.sh) server, its own or a public one. Nothing is sent
until `notify.url` is set:

```toml
[notify]
url = "https://ntfy.example.org"
topic = "spindle"
token_file = "/run/secrets/ntfy-token"
link = "https://spindle.example.org"
```

| Setting | Default | |
|---|---|---|
| `notify.url` | none (off) | The ntfy server, `https://…` or `http://…` (`$SPINDLE_NOTIFY_URL`). |
| `notify.topic` | `spindle` | The topic messages go to (`$SPINDLE_NOTIFY_TOPIC`). |
| `notify.token` | none | An access token, sent as `Authorization: Bearer` (`$SPINDLE_NOTIFY_TOKEN`). |
| `notify.token_file` | none | A file holding the token, read at start (`$SPINDLE_NOTIFY_TOKEN_FILE`). Not together with `token`. |
| `notify.link` | none | Spindle's address as its users open it: a message opens its disk's or filesystem's page (`$SPINDLE_NOTIFY_LINK`). |
| `notify.errors` | `true` | Problems (below). |
| `notify.tests` | `both` | Self-tests: `both`, `start`, `finish` or `off`. |
| `notify.scrubs` | `both` | Scrubs: `both`, `start`, `finish` or `off`. |
| `notify.error_priority` | `high` | The ntfy priority of problems, and of a test or scrub that ended badly. |
| `notify.start_priority` | `low` | The priority of a test or scrub that started. |
| `notify.finish_priority` | `default` | The priority of a test or scrub that ended well, and of the agent answering again. |

Priorities are ntfy's: `min`, `low`, `default`, `high`, `max`, or 1 to 5.

- **Problems** (`errors`): a disk's status getting worse, to a warning or failing (a counter that rose, a value
  below its threshold, the disk's own health check, a disk that can't be read or is gone); a counter that rises on a
  disk already in that state; the agent out of reach for two minutes, and back again. A disk's status is noted when
  Spindle first sees it, not notified; a failed self-test and errors a scrub finds are notified with the test or
  scrub.
- **Self-tests** (`tests`): short, extended and conveyance self-tests and the segments of an extended self-test, when they start and when they end,
  with how they ended. A test started outside Spindle counts once Spindle sees it (one that ran between two
  readings, when it ended in the last two hours).
- **Scrubs** (`scrubs`): when a scrub starts and when it is over (finished with or without errors, canceled,
  failed), with how long it took, what it read and the errors it found. A pause at the end of its hours, and the
  resume, are neither. A scrub started outside Spindle counts once Spindle sees it.
- A test that fails, and a scrub that finds errors or fails, are problems: they are sent (at `error_priority`)
  while `errors` is on, whatever `tests` and `scrubs` say.

A test or scrub Spindle takes up again after it or the agent restarted is the same one: it isn't notified again.
Messages that can't be sent are tried again for a few minutes, then dropped; they never hold up the schedule.
`spindle notify-test` sends a test message with the configuration (in the container: `docker compose exec spindle
/spindle notify-test`).

## Importing Scrutiny's history

Spindle can import Scrutiny's history: its device list and the values InfluxDB keeps. Each value is imported
up to the first reading Spindle has of it, so you can import into a running server. Rises in the imported history
become events, marked as imported, and charts show the imported part greyed out.

With Scrutiny's web app on `localhost:8080` and its InfluxDB on `localhost:8086` (the defaults; the token is
`INFLUXDB_TOKEN`, `scrutiny-default-admin-token` unless you changed it):

```sh
curl -fsS http://localhost:8080/api/summary > summary.json
for bucket in metrics metrics_weekly metrics_monthly metrics_yearly; do
  curl -fsS http://localhost:8086/api/v2/query?org=scrutiny \
    -H "Authorization: Token $TOKEN" -H 'Accept: application/csv' -H 'Content-Type: application/vnd.flux' \
    --data "from(bucket: \"$bucket\") |> range(start: 0) |> filter(fn: (r) => r._measurement == \"smart\")" \
    > "$bucket.csv"
done
```

Then run the import in the server's container, with the files where it can read them (here the current directory,
mounted at `/import`):

```sh
docker compose run --rm -v "$PWD:/import:ro" spindle \
  import-scrutiny /import/summary.json /import/metrics.csv /import/metrics_weekly.csv \
  /import/metrics_monthly.csv /import/metrics_yearly.csv
```

Disks are matched by WWN, or by model and serial when there is no WWN. A disk Spindle hasn't seen yet is created,
and it shows as missing until it is found. Forget a disk that is gone from its page.

## Development

[mise](https://mise.jdx.dev) installs the tools and runs the tasks:

- `mise run dev`: the agent on fixtures (fake `smartctl` and `btrfs`, a made-up sysfs in `dev/`, no root and no real
  disks), the server, and the UI on http://localhost:5173.
- `mise run dev:remote <url>`: the UI alone on http://localhost:5173, on a Spindle running elsewhere (its own disks,
  for real: what the UI does is done there). Behind a proxy that signs people in, put a signed-in browser's session
  cookie (`name=value`) in `SPINDLE_UI_COOKIE` or `dev/remote-cookie`.
- `mise run check`: formatting, lints, tests, cargo-deny, and that generated files are current.
- `mise run package`: the binaries and the agent's Arch and Debian packages, in `out/`.
- `mise run docker`: the server's image.

[docs/development.md](docs/development.md) has the rest: the crates, the attribute metadata and how Backblaze's
data is downloaded, verified and built in. [docs/releasing.md](docs/releasing.md) describes releases.

## License

MIT OR Apache-2.0, at your option.

`crates/spindle/src/metadata/scrutiny.json` is derived from Scrutiny's attribute metadata, copyright Jason
Kulatunga, under the MIT license.

The Backblaze figures, which the server's binary and image carry (`crates/spindle-drive-stats`, built from
drive-failure-stats' releases), are derived from
[Backblaze Drive Stats](https://www.backblaze.com/cloud-storage/resources/hard-drive-test-data). They are not under
MIT or Apache-2.0: Backblaze's conditions for that data apply
([how you can use the data](https://www.backblaze.com/cloud-storage/resources/hard-drive-test-data#howYouCanUseTheData)):

1. cite Backblaze as the source if you use the data;
2. you are solely responsible for how you use the data;
3. you may sell derivative works based on the data, but not the data itself.

The UI cites Backblaze under every figure, and the binaries come with drive-failure-stats' `NOTICE.md`. Spindle is not
affiliated with or endorsed by Backblaze.

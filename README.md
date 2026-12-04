# Spindle

Disk health for one host. Spindle reads every disk's SMART data on a schedule and keeps its history. It runs
self-tests and btrfs scrubs on a schedule of its own, in the hours you allow. A web UI shows what changed and when.

Its status reacts to **change** rather than to counts. A disk with 20 CRC errors from a bad cable a year ago is
not red forever. You **acknowledge** a disk, and from then on it is flagged only when a counter rises again, a
self-test fails, or the disk itself says it is failing.

- **History.** Every value is stored when it changes, so years fit in a small SQLite file. Each value has a step
  chart that shows when it changed, along with acknowledgements and imported history.
- **Status from change:**
  - A rise of an error counter (media, link or mechanical) since the baseline is a **warning** for 30 days, then a
    **notice**.
  - **Failing** means a counter fell below the manufacturer's threshold now, SMART's overall result is FAILED, a
    self-test failed after the baseline, or a scrub found errors it couldn't repair.
  - Counts that were already there when Spindle first saw the disk, and nothing since, are notices.
- **A schedule you can see.** The Schedule page lists every planned task: when it last ran, when it is due, and
  what it waits for.
  - Everything runs in the allowed hours (08:00–13:00 by default), per disk and per filesystem if you like, so the
    disks are quiet at night.
  - A short test every 30 days and a full surface read every 180 days, by default.
  - A disk whose long test doesn't fit in the hours is read in **slices** (selective self-tests), one window at a
    time, until the whole surface is done. A slice still running when the hours end is stopped, and the next one
    starts where it got to: the disk says which stretch it was reading.
  - One long job at a time: a long test or slice never runs during another one, nor during a scrub of the disk's
    filesystem.
  - A sleeping disk is never woken just to be read.
- **btrfs scrubs:**
  - Every 90 days by default, or from the UI, with progress, per-device errors and a history.
  - A scheduled scrub still running when its hours end is **paused** and resumed in the next window. You can pause
    and resume one from the UI too.
  - A scrub goes on when the agent restarts, and Spindle goes on following it.
  - Scrubs started outside Spindle show as they run, read from the kernel.
- **Backblaze's drive statistics** on each ATA disk's page, from
  [Backblaze Drive Stats](https://www.backblaze.com/cloud-storage/resources/hard-drive-test-data) (as
  [drive-failure-stats](https://github.com/nikarh/drive-failure-stats) aggregates it, compiled in, no network):
  - the annualized failure rate of the disk's model, with its 95% interval, and of the model's drives that went into
    service the same year as the disk (estimated from its power-on hours);
  - each of the disk's values decoded as Backblaze's are, the range it falls in and how often drives in that range
    failed, against drives at zero;
  - every SMART attribute's bucket, raw (decoded as the model's values were: a packed temperature as °C, Seagate's
    error rates as their error count) and normalized, and its failure rate for the model, and what stands out:
    the likely failure mode (media, interface or mechanical), next to what the model's failed drives showed;
  - a disk Backblaze doesn't run is matched to nothing: the figures are then those of all its hard disks or SSDs,
    and say so. A model matches only on its model number, kind (SSD or not) and capacity (within 1%). NVMe and SCSI
    disks get nothing: Backblaze runs none.

  The figures inform: they never change a disk's status.
- **Imports Scrutiny's history** (see below). Attribute names, descriptions and Backblaze failure rates come from
  [Scrutiny](https://github.com/AnalogJ/scrutiny)'s metadata.

## How it fits together

Spindle is two programs:

- **`spindle-agent`** runs on the host as its own user, with only the two capabilities smartctl and btrfs need. It is small
  and keeps no state: it answers a fixed set of calls on a unix socket, `/run/spindle/agent.sock`. It lists the
  disks and btrfs filesystems, reads a disk's SMART data, starts and aborts self-tests, and starts, cancels and
  reports btrfs scrubs. It decides nothing.
- **`spindle`**, the server, runs in a container, unprivileged. It holds the database, the configuration, the
  schedule and the health logic, and serves the web UI. Everything it does to a disk goes through the agent.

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

The agent is for x86_64 Linux with glibc 2.35 or later (Debian 12, Ubuntu 22.04 and newer, Arch).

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

`pacman-$arch` has the releases; `pacman-latest-$arch` has every build of `main` instead.

#### Debian and Ubuntu

The `.deb` creates the agent's user and group and starts it:

```sh
curl -fLO https://github.com/nikarh/spindle/releases/latest/download/spindle-agent_amd64.deb
sudo apt install ./spindle-agent_amd64.deb
```

#### The files of a release

Every [release](https://github.com/nikarh/spindle/releases) has the packages and the agent's binary, and the
`latest` pre-release has the newest build of `main`. `SHA256SUMS.asc` signs the checksums of the files:

```sh
base=https://github.com/nikarh/spindle/releases/latest/download
curl -fL -O "$base/spindle-agent_amd64.deb" -O "$base/SHA256SUMS" -O "$base/SHA256SUMS.asc"
curl -fL https://raw.githubusercontent.com/nikarh/spindle/main/docs/signing-key.asc | gpg --import
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

See [docs/releasing.md](docs/releasing.md) for every file a release has. `mise run package` builds the packages from
source in `out/`.

#### Elsewhere

Install the binary (`spindle-agent-x86_64`) as `/usr/bin/spindle-agent`, then install the files from `dist/`:

| From | To |
|---|---|
| `spindle-agent.service` | `/usr/lib/systemd/system/` |
| `spindle-agent.sysusers` | `/usr/lib/sysusers.d/spindle-agent.conf` |
| `spindle-agent.tmpfiles` | `/usr/lib/tmpfiles.d/spindle-agent.conf` |

Then run `systemd-sysusers`, `systemd-tmpfiles --create` and `systemctl enable --now spindle-agent`.

The unit runs the agent as its own user, `spindle-agent`, not root. It is in the `disk` group (to open the disks)
and has three capabilities: `CAP_SYS_RAWIO` for SMART commands and self-tests, `CAP_SYS_ADMIN`, which the kernel
requires for btrfs scrubs and NVMe admin commands, and `CAP_SYSLOG`, to read in the kernel's log how a scrub ended
that btrfs-progs didn't record. It has no network and access to disk devices and `/dev/kmsg` (read-only) only; `/usr`, `/boot`
and `/etc` are read-only to it, and file permissions keep it out of everything else. The rest of the system stays
writable as far as the sandbox goes, because a scrub that repairs needs its filesystem mounted read-write: the agent
scrubs through a read-write mount of each filesystem. A scrub runs as the agent's child and goes on when the agent
stops or restarts: the server follows it through the next agent.

### The server

The image is `ghcr.io/nikarh/spindle`: `X.Y.Z`, `X.Y` and `latest` for releases, `main` for the newest build of
`main`. The same server is a static binary on every release (`spindle-x86_64`).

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
| `smart.probe` | `5m` | How often a disk not read for `smart.interval` is checked for being awake, without waking it: a disk that wakes between readings is read while it is up. |
| `smart.wake` | `24h` | A disk asleep through every reading this long is woken to be read, so its values and events don't go stale. `off`: never. |
| `smart.wake_hours` | `schedule.hours` | The local hours a sleeping disk may be woken in. |
| `smart.exclude` | `[]` | Kernel names never read (`sdf`). Virtual devices are never read. |
| `schedule.hours` | `8-13` | When scheduled work runs: tests start, long tests and scrubs run. |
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

**Long tests.** A disk whose long test (its own estimate) fits in its hours runs a full long test there. Otherwise
it is read in selective slices sized to what is left of the window. Either way, one long job runs at a time.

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
- **Self-tests** (`tests`): short and long tests and the slices of a long pass, when they start and when they end,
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
- `mise run check`: formatting, lints, tests, cargo-deny, and that generated files are current.
- `mise run package`: the binaries of the agent (glibc 2.35 or later) and the server (static, musl), and the
  agent's Arch and Debian packages, in `out/`.
- `mise run docker`: the server's image.
- `mise run metadata`: regenerates the attribute metadata from Scrutiny's source.
- `mise run drive-stats`: Backblaze's drive statistics (below). The tasks that build run it first.

### Backblaze's drive statistics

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

The workspace has four crates: `crates/spindle` (the server), `crates/spindle-agent`, `crates/spindle-varlink`
(the Varlink wire format and the agent's interface, shared by both) and `crates/spindle-drive-stats` (Backblaze's drive
statistics as static data, compiled only when the data changes).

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

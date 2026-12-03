# Spindle

Disk health for one host. Spindle reads every disk's SMART data on a schedule and keeps its history. It runs
short and long self-tests and btrfs scrubs on a schedule of its own. A web UI shows what changed and when.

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
- **Self-tests on a schedule:**
  - Short weekly, long monthly, by default.
  - They start only in the hours you allow.
  - One long test at a time, never during a scrub of the disk's filesystem.
  - A sleeping disk is never woken just to be read.
- **btrfs scrubs:**
  - Started from the UI or on a schedule, with progress, per-device errors and a history.
  - A scrub that stops with the agent is resumed when it starts again.
  - Scrubs started outside Spindle are noticed too.
- **Imports Scrutiny's history** (see below). Attribute names, descriptions and Backblaze failure rates come from
  [Scrutiny](https://github.com/AnalogJ/scrutiny)'s metadata.

One agent per host, with its own UI. The agent runs on the host as root, with only the capabilities smartctl and
btrfs need. The UI is served on a unix socket that a small proxy in a container exposes behind your
authenticating reverse proxy.

## Install

Spindle needs `smartctl` (smartmontools 7.0 or later) and, for scrubs, `btrfs` (btrfs-progs).

On Arch Linux, use the package (`mise run package` builds `out/spindle-x86_64.pkg.tar.zst`):

```sh
pacman -U spindle-x86_64.pkg.tar.zst
systemctl enable --now spindle
```

Elsewhere, install the static binary (`out/spindle-x86_64`) as `/usr/bin/spindle`, then install the files from
`dist/`:

| From | To |
|---|---|
| `spindle.service` | `/usr/lib/systemd/system/` |
| `spindle.sysusers` | `/usr/lib/sysusers.d/spindle.conf` |
| `spindle.tmpfiles` | `/usr/lib/tmpfiles.d/spindle.conf` |
| `config.toml` | `/etc/spindle/` |

Then run `systemd-sysusers`, `systemd-tmpfiles --create` and `systemctl enable --now spindle`.

The unit runs the agent as root with a reduced set of capabilities (`CAP_SYS_ADMIN` and `CAP_SYS_RAWIO` for SMART
commands and scrubs), access to block devices only, and a read-only system apart from its state directory,
`/var/lib/btrfs` (scrub status files) and `/run/spindle-ui`.

## Configuration

`/etc/spindle/config.toml` (or `--config`, or `$SPINDLE_CONFIG`). Every setting is optional. Durations are written
like `30s`, `30m`, `12h`, `7d` or `2w`. Hours are local, written `start-end`: `1-6` starts at 01:00 and ends before
06:00, `22-4` wraps past midnight, and `0-24` means any time.

| Setting | Default | |
|---|---|---|
| `database` | `/var/lib/spindle/spindle.db` | The SQLite database (`$STATE_DIRECTORY/spindle.db` under systemd). |
| `ui.socket` | `/run/spindle-ui/ui.sock` | The UI's unix socket, for `spindle ui-proxy`. `""` for none. Only root, the agent's user and the socket's group may use it. |
| `ui.listen` | none | Also serve the UI over TCP, **without authentication** (development). |
| `smart.interval` | `30m` | How often every disk is read. A sleeping disk is skipped until it wakes. |
| `smart.devices` | every disk | Only these device paths (`/dev/disk/by-id/...`). Virtual devices are never read. |
| `smart.exclude` | `[]` | Kernel names never read (`sdf`). |
| `self_tests.short` | `7d` | Short self-test of each disk this often. `off`: never. |
| `self_tests.long` | `30d` | Long self-test of each disk this often. `off`: never. |
| `self_tests.hours` | `1-6` | When scheduled tests may start. |
| `scrub.every` | `30d` | Scrub of each btrfs filesystem this often. `off`: never (the UI can still start one). |
| `scrub.hours` | `1-6` | When scheduled scrubs may start. |
| `scrub.resume` | `true` | Resume a scrub that stopped with the agent. |
| `health.recent` | `30d` | How long a rise stays a warning before it becomes a notice. |

A task that is due waits for its hours. When it waits for something else, the UI says why: another long test is
running, the filesystem is being scrubbed, or the disk is asleep. The Schedule page lists every planned task.

## The UI container

`spindle ui-proxy` serves the UI and passes its API through to the agent's socket. It has no login of its own, so
put it behind a reverse proxy that authenticates, and tell it that proxy's address:

```yaml
services:
  spindle:
    image: ghcr.io/nikarh/spindle:main
    restart: unless-stopped
    # Anything; it needs the socket's group (spindle-ui), by number: getent group spindle-ui
    user: "65534:65534"
    group_add: ["461"]
    read_only: true
    cap_drop: [ALL]
    security_opt: [no-new-privileges:true]
    volumes:
      - /run/spindle-ui:/run/spindle-ui:ro
    environment:
      # Only requests from these addresses (the reverse proxy's), and only those naming a user.
      SPINDLE_TRUSTED_PROXIES: 172.30.0.2/32
      SPINDLE_USER_HEADER: Remote-User
```

- `read_only`, `cap_drop: [ALL]` and `no-new-privileges`: the proxy writes nothing, needs no capabilities and never
  changes its user.
- `user` and `group_add`: the socket is `0660`, owned by `root:spindle-ui`. Membership of that group, and nothing
  else, gives access to the agent.
- `/run/spindle-ui` is mounted as a directory, not the socket, so the container still reaches the socket after the
  agent restarts and makes a new one.
- `SPINDLE_TRUSTED_PROXIES` (`--trusted-proxy`, required) and `SPINDLE_USER_HEADER` (`--user-header`): the UI has
  full control of the agent, so only the authenticating proxy may reach it.

The image's healthcheck is `spindle healthcheck`. When the proxy can't reach the agent, the UI explains why (no
socket, permission denied, agent not answering).

## Importing Scrutiny's history

Spindle can import Scrutiny's history: its device list and the values InfluxDB keeps. Each value is imported
up to the first reading Spindle has of it, so you can import into a running agent. Rises in the imported history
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
spindle import-scrutiny summary.json metrics*.csv
```

Disks are matched by WWN, or by model and serial when there is no WWN. A disk Spindle hasn't seen yet is created,
and it shows as missing until it is found. Forget a disk that is gone from its page.

## Development

[mise](https://mise.jdx.dev) installs the tools and runs the tasks:

- `mise run dev`: the agent on fixtures (fake `smartctl` and `btrfs`) and the UI on http://localhost:5173.
- `mise run check`: formatting, lints, tests, cargo-deny, and that generated files are current.
- `mise run package`: the static binary and the Arch package, in `out/`.
- `mise run docker`: the UI image.
- `mise run metadata`: regenerates the attribute metadata from Scrutiny's source.

## License

MIT OR Apache-2.0, at your option.

`src/metadata/scrutiny.json` is derived from Scrutiny's attribute metadata, copyright Jason Kulatunga, under the MIT
license.

When adding dependencies don't edit manifests by hand - use the package managers (`cargo add`, `npm install <pkg>@latest`)
so the latest versions are used.
Commit your changes. Use conventional commits. Split logical changes into individual commits.
Before committing run `mise run check` (formatting, clippy, oxlint, type check, tests, cargo-deny, and that the
generated files are up to date).

Commit messages, code, tests and docs describe bugs and their fixes in general terms: what goes wrong, under which
conditions, and what changed. Never frame them around a particular deployment, server, disk or data set, and don't
carry over its details: host names, serial numbers, WWNs, mount points or what runs where. Test fixtures are
anonymized (`TEST0001`-style serials, made-up WWNs, no FARM logs or local times).

## Layout

A workspace of four crates:

- `crates/spindle-agent` - the host agent: root, stateless, a fixed set of Varlink calls on a unix socket. It runs
  smartctl and btrfs and reads sysfs and mountinfo; it decides nothing. `src/service.rs` answers the calls,
  `src/system.rs` finds disks and filesystems and parses btrfs-progs' output, `src/peer.rs` checks the caller.
- `crates/spindle-varlink` - the Varlink wire format (`src/wire.rs`, written here rather than taken from a crate),
  the agent's interface (`src/io.spindle.Agent.varlink`, `src/agent.rs`: its types, methods, errors and the client).
- `crates/spindle` - the server, in a container:
  - `src/smart.rs` - reading smartctl's JSON: attributes, NVMe and SCSI counters, self-test state and log.
  - `src/metadata.rs` + `src/metadata/scrutiny.json` - names, descriptions and Backblaze failure rates of
    attributes, generated from Scrutiny's source by `mise run metadata` (never edit the JSON by hand), and what kind
    each value is (`kind_of`: which rises count).
  - `src/health.rs` - the status of a disk from its history: pure functions, unit tested.
  - `src/db.rs` - storage: a value is stored only when it changes; rises become events.
  - `src/agent.rs` - calling the agent, and what is wrong when it can't be reached.
  - `src/app.rs` - polling the disks, running self-tests and following long passes (slices).
  - `src/schedule.rs` - the schedule: what is due, what waits, keeping work within its hours.
  - `src/scrub.rs` - scrubs: starting, pausing, resuming, following them and noticing outside ones.
  - `src/jobs.rs` - what runs now, and which long jobs (scrubs, long self-tests) may run together: never two on
    one disk.
  - `src/api.rs` (every RPC type), `src/rpc.rs` (the WebSocket), `src/ui.rs` (answers), `src/web.rs` (the embedded
    UI), `src/gate.rs` (only the trusted proxy), `src/run.rs` (the HTTP server).
  - `src/drive_stats.rs` - Backblaze's figures for a disk: matching it to a model (ATA only; same key, kind and
    capacity within 1%, else the pooled hard disks or SSDs), the service year, rates with their intervals, and what
    stands out. `src/drive_stats/model.rs` (model keys) and `src/drive_stats/decode.rs` (the decoding of the measures
    and of the attributes' raw values, and their buckets) are ports of drive-failure-stats' `src/model.rs` and
    `src/measures.rs`.
  - `src/import.rs` - importing Scrutiny's history.
  - `migrations/` - SQLite migrations. After changing a migration or a `query!`, run `mise run db:prepare` and
    commit `.sqlx/`.
- `crates/spindle-drive-stats` - Backblaze's drive statistics as static data: `build.rs` turns drive-failure-stats'
  JSON (`data/`, ignored by git, from `mise run drive-stats`) into the tables of `src/lib.rs` (`DATA`), after
  checking it against `drive-stats.lock` (format 2 only), and `fixture.json`, made-up data for tests, into `FIXTURE`. The tables are
  rows of numbers that refer to each other by index, read through views (`Model`, `Stats`, `Attribute`); keep
  pointers and padding out of them. Only the lock, the fixture and the pinned keys (`keys/`) are committed;
  `scripts/drive-stats.sh` downloads and verifies, `mise run drive-stats:update [tag]` moves to another release.
- `web/` - the React UI. `web/src/api/generated/` is generated from `crates/spindle/src/api.rs` by
  `mise run bindings` (`cargo test` does it too); never edit it by hand.
- `dist/` - the agent's systemd unit, sysusers and tmpfiles entries and package config, and the server's example
  configuration.
- `scripts/fake/` - stand-ins for smartctl and btrfs that answer from `tests/fixtures/`, for `mise run dev`.

## Rules

- A change to the protocol changes `api.rs`, then the bindings, then the frontend, in the same commit.
- A change to the agent's interface changes `io.spindle.Agent.varlink` and `agent.rs` together. Keep the agent
  small and without state or policy: schedules, decisions and history belong to the server.
- A change to the configuration updates the README's configuration section and `dist/config.toml` in the same commit.
- Old counts never make a disk red: only a change since the baseline (the last acknowledgement) does. Keep it so.
- The agent never wakes a sleeping disk to read it (`-n standby`).
- Model keys and the decoding of the measures and attributes must match drive-failure-stats (`src/model.rs`, `src/measures.rs`,
  `src/day.rs` and its README's measures table) exactly, test vectors included: the data was counted that way. A
  change there is ported here. Keep `metadata::comparable` and the stored history out of it.
- Backblaze's figures inform and never set a disk's status (`health.rs`). Backblaze is credited visibly wherever
  its figures are shown (the panel's heading, the chart note, the attributes column); the source with its link, the
  data's last day and tag, the disclaimer and Backblaze's conditions are in the ⓘ next to the panel's heading
  (`BackblazeInfo`), not repeated under each figure. Never commit the JSON; a data update is a change of the lock.
- On a phone a title keeps its width: nothing beside it (buttons, a value, a badge) may hold text that grows with the
  data. A reason or note goes under the title, across the row or card; a row's value column is `fit-content(50%)`
  and may wrap. Only a fixed short word (a status badge) stays `nowrap` there. Check every screen at 320–412 px
  after a layout change, with long data as well as the fixtures.

## Development

`mise run dev` runs the agent on fixtures (fake smartctl and btrfs, a made-up sysfs in `dev/`, no root), the server
and the Vite dev server in front of it. Self-tests take a minute (short), 90 seconds (a slice) or five minutes
(long) there, scrubs two minutes. Nothing touches real disks.
`node scripts/rpc.mjs <method> [params JSON]` calls the server's RPC; `varlinkctl call dev/agent.sock ...` the
agent.
`mise run dev:remote <url>` runs only the Vite dev server, its API proxied to a Spindle running elsewhere (see
`scripts/dev-remote.sh`): changes to the UI on real data, but what it does is done there.

## Releasing

Releases come from release PRs (the Create a release PR workflow), and every push to `main` rebuilds the `latest`
pre-release, the `main` images and the `pacman-latest-<arch>` repositories (`docs/releasing.md`). The agent's Arch and Debian packages
share `dist/packaging/nfpm.yaml`; each has its own install scripts there, and `scripts/check-deb.sh` installs the
`.deb` in CI. The version lives in `[workspace.package]`; the crates' versions of each other
follow it (`scripts/bump-version.sh`).

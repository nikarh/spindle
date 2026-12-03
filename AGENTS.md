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

- `src/smart.rs` - running smartctl (`--json`) and reading its answer: attributes, NVMe and SCSI counters, self-test
  state and log.
- `src/metadata.rs` + `src/metadata/scrutiny.json` - names, descriptions and Backblaze failure rates of attributes,
  generated from Scrutiny's source by `mise run metadata` (never edit the JSON by hand), and what kind each value is
  (`kind_of`: which rises count).
- `src/btrfs.rs` - btrfs filesystems from sysfs, `btrfs scrub` and its status files.
- `src/health.rs` - the status of a disk from its history: pure functions, unit tested.
- `src/db.rs` - storage: a value is stored only when it changes; rises become events.
- `src/app.rs` - the agent: polling, the schedule (self-tests, scrubs) and running them.
- `src/api.rs` (every RPC type), `src/rpc.rs` (the WebSocket), `src/ui.rs` (answers), `src/web.rs` (the embedded UI),
  `src/proxy.rs` and `src/peer.rs` (the UI container and the socket's checks).
- `src/import.rs` - importing Scrutiny's history.
- `web/` - the React UI. `web/src/api/generated/` is generated from `src/api.rs` by `mise run bindings`
  (`cargo test` does it too); never edit it by hand.
- `migrations/` - SQLite migrations. After changing a migration or a `query!`, run `mise run db:prepare` and commit
  `.sqlx/`.
- `dist/` - the systemd unit, sysusers and tmpfiles entries, the example configuration and the package's config.
- `scripts/fake/` - stand-ins for smartctl and btrfs that answer from `tests/fixtures/`, for `mise run dev`.

## Rules

- A change to the protocol changes `api.rs`, then the bindings, then the frontend, in the same commit.
- A change to the configuration updates the README's configuration section and `dist/config.toml` in the same commit.
- Old counts never make a disk red: only a change since the baseline (the last acknowledgement) does. Keep it so.
- The agent never wakes a sleeping disk to read it (`-n standby`).

## Development

`mise run dev` runs the agent on fixtures (fake smartctl and btrfs, a made-up sysfs in `dev/`) and the Vite dev
server in front of it. Self-tests take a minute (short) or five (long) there, scrubs two minutes.
`node scripts/rpc.mjs <method> [params JSON]` calls the agent's RPC.

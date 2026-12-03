-- Disks, by a stable identity (WWN, else model and serial), never by their kernel name.
CREATE TABLE devices (
    id INTEGER PRIMARY KEY,
    -- `wwn-0x5000c500a1b2c3d4`, or `serial-<model>-<serial>` for disks without a WWN.
    ident TEXT NOT NULL UNIQUE,
    -- `ata`, `nvme` or `scsi`.
    protocol TEXT NOT NULL,
    model TEXT NOT NULL DEFAULT '',
    family TEXT NOT NULL DEFAULT '',
    serial TEXT NOT NULL DEFAULT '',
    firmware TEXT NOT NULL DEFAULT '',
    capacity INTEGER NOT NULL DEFAULT 0,
    -- 0 for solid state, revolutions per minute otherwise, NULL when the disk doesn't say.
    rotation INTEGER,
    -- The kernel name it had when last seen (`sda`, `nvme0n1`).
    name TEXT NOT NULL DEFAULT '',
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    -- The latest full smartctl answer (JSON), for details the UI shows but nothing tracks.
    last_report TEXT
) STRICT;

-- Every value as it changed: a row is written only when something of the value differs from the row before it, so
-- the latest row of a key holds until `observations` says otherwise.
CREATE TABLE points (
    device_id INTEGER NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    ts INTEGER NOT NULL,
    raw INTEGER,
    value INTEGER,
    worst INTEGER,
    thresh INTEGER,
    raw_string TEXT,
    when_failed TEXT,
    -- 1 when it came from another tool's history (an import).
    imported INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, key, ts)
) STRICT, WITHOUT ROWID;

-- When a disk was read, and what came of it: `ok`, `standby` (asleep, not woken) or `error`.
CREATE TABLE observations (
    device_id INTEGER NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    state TEXT NOT NULL,
    imported INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, ts)
) STRICT, WITHOUT ROWID;

-- "What the disk shows now is known": values up to this moment no longer count as change.
CREATE TABLE acknowledgements (
    id INTEGER PRIMARY KEY,
    device_id INTEGER NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    note TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE INDEX acknowledgements_device ON acknowledgements (device_id, ts);

-- A reading of a disk's whole surface by long self-tests: one long test when it fits in the schedule's hours, else
-- selective tests of consecutive ranges of sectors, a slice a day, until the last sector is read.
CREATE TABLE long_passes (
    id INTEGER PRIMARY KEY,
    device_id INTEGER NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    -- The disk's logical sectors, and the first one no slice has read yet.
    sectors INTEGER NOT NULL,
    next_lba INTEGER NOT NULL DEFAULT 0,
    -- `running`, `passed`, `failed` (a slice found an error), `abandoned` (the disk changed or went away).
    status TEXT NOT NULL
) STRICT;
CREATE INDEX long_passes_device ON long_passes (device_id, started_at);

CREATE TABLE self_tests (
    id INTEGER PRIMARY KEY,
    device_id INTEGER NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    -- `short`, `long`, `selective` (a slice of a long pass) or `unknown` (found running, started by something else).
    kind TEXT NOT NULL,
    -- `schedule`, `manual` or `drive` (found in the disk's own log, started by something else).
    origin TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    -- `running`, `passed`, `failed`, `aborted`, `interrupted`, `unknown`.
    status TEXT NOT NULL,
    -- The disk's own words for the result.
    message TEXT NOT NULL DEFAULT '',
    -- Percent left while running.
    remaining INTEGER,
    -- The disk's power-on hours of its log entry, which identifies the entry.
    lifetime_hours INTEGER,
    failing_lba INTEGER,
    -- The sectors a selective test reads, and the long pass it is a slice of.
    first_lba INTEGER,
    last_lba INTEGER,
    pass_id INTEGER REFERENCES long_passes (id) ON DELETE SET NULL
) STRICT;
CREATE INDEX self_tests_device ON self_tests (device_id, started_at);

CREATE TABLE filesystems (
    id INTEGER PRIMARY KEY,
    fsid TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL DEFAULT '',
    mountpoint TEXT NOT NULL DEFAULT '',
    -- Device id within the filesystem → disk (devices.id) and kernel name, as JSON:
    -- [{"devid": 1, "name": "sda", "device_id": 3, "size": 4000787030016}].
    members TEXT NOT NULL DEFAULT '[]',
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
) STRICT;

CREATE TABLE scrubs (
    id INTEGER PRIMARY KEY,
    filesystem_id INTEGER NOT NULL REFERENCES filesystems (id) ON DELETE CASCADE,
    -- `schedule`, `manual` or `external` (found in btrfs' status file, started by something else).
    origin TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    -- `running`, `paused` (to be resumed), `finished`, `canceled`, `interrupted` (stopped, not to be resumed),
    -- `failed`.
    status TEXT NOT NULL,
    -- Who paused it: `schedule` (its hours ended: resumed in the next ones) or `user` (resumed from the UI).
    paused_by TEXT,
    bytes_total INTEGER NOT NULL DEFAULT 0,
    bytes_done INTEGER NOT NULL DEFAULT 0,
    -- Error counters summed over the devices, and per device as JSON: {"1": {"read_errors": 0, ...}}.
    read_errors INTEGER NOT NULL DEFAULT 0,
    csum_errors INTEGER NOT NULL DEFAULT 0,
    verify_errors INTEGER NOT NULL DEFAULT 0,
    super_errors INTEGER NOT NULL DEFAULT 0,
    uncorrectable_errors INTEGER NOT NULL DEFAULT 0,
    corrected_errors INTEGER NOT NULL DEFAULT 0,
    per_device TEXT NOT NULL DEFAULT '{}',
    message TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE INDEX scrubs_filesystem ON scrubs (filesystem_id, started_at);

-- What happened, for the timeline: counters that grew, tests and scrubs, acknowledgements, disks that came and went.
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    device_id INTEGER REFERENCES devices (id) ON DELETE CASCADE,
    filesystem_id INTEGER REFERENCES filesystems (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    -- `info`, `notice`, `warning`, `failing`.
    level TEXT NOT NULL,
    message TEXT NOT NULL,
    key TEXT,
    old_value INTEGER,
    new_value INTEGER,
    imported INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX events_ts ON events (ts);
CREATE INDEX events_device ON events (device_id, ts);
CREATE INDEX events_filesystem ON events (filesystem_id, ts);

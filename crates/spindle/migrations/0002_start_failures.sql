-- Scheduled tasks that didn't start: nothing ran, so no self-test or scrub row says so. `task` is `short`, `long`
-- or `scrub`; the subject is a disk or a filesystem.
CREATE TABLE start_failures (
    id INTEGER PRIMARY KEY,
    task TEXT NOT NULL,
    device_id INTEGER REFERENCES devices (id) ON DELETE CASCADE,
    filesystem_id INTEGER REFERENCES filesystems (id) ON DELETE CASCADE,
    ts INTEGER NOT NULL,
    message TEXT NOT NULL
) STRICT;
CREATE INDEX start_failures_device ON start_failures (device_id, task, ts);
CREATE INDEX start_failures_filesystem ON start_failures (filesystem_id, task, ts);

-- Until now they were events only: "Scheduled <task> didn't start: <error>".
INSERT INTO start_failures (task, device_id, filesystem_id, ts, message)
SELECT substr(message, 11, instr(message, ' didn''t start: ') - 11), device_id, filesystem_id, ts,
       substr(message, instr(message, ' didn''t start: ') + 15)
FROM events
WHERE kind = 'schedule' AND message LIKE 'Scheduled % didn''t start: %';

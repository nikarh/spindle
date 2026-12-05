-- A scheduled task asked from the UI to run before it is due: it is due from `requested_at` on, still in its hours,
-- until it next starts (a start of the task after `requested_at` uses the request up). `task` is `short`, `long` or
-- `scrub`; `subject_id` the disk's or the filesystem's id.
CREATE TABLE early_runs (
    task TEXT NOT NULL,
    subject_id INTEGER NOT NULL,
    requested_at INTEGER NOT NULL,
    PRIMARY KEY (task, subject_id)
);

-- A long pass paused from the UI (`user`): the schedule leaves it until it is resumed from the UI. NULL otherwise.
ALTER TABLE long_passes ADD COLUMN paused_by TEXT;

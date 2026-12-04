-- A disk's status (`ok`, `notice`, `warning`, `failing`) as notifications last knew it: a change for the worse is
-- notified once, also across restarts. NULL until it is first known, which isn't notified.
ALTER TABLE devices ADD COLUMN notified_level TEXT;

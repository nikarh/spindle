-- How far a running selective self-test (a slice of a long pass) has read: the first sector of the stretch the disk
-- reads now, as it last said. Exact, unlike `remaining`, which disks report in tens of per cent.
ALTER TABLE self_tests ADD COLUMN position INTEGER;

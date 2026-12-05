-- Self-tests' events in the names the UI uses now: the extended self-test (smartctl's "long"), its segments
-- (selective self-tests) and an extended self-test in segments (what was a "long pass").
UPDATE events SET message = REPLACE(message, 'Long test slice', 'Extended self-test segment') WHERE kind = 'test';
UPDATE events SET message = REPLACE(message, 'Long pass closed: a long self-test',
                                    'Extended self-test in segments closed: an extended self-test')
WHERE kind = 'test';
UPDATE events SET message = REPLACE(message, 'Long pass', 'Extended self-test in segments') WHERE kind = 'test';
UPDATE events SET message = REPLACE(message, 'Long self-test', 'Extended self-test') WHERE kind = 'test';

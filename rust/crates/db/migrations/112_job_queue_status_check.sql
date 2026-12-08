-- 112: job_queue.status holds only `pending`, `running` or `dead`, the words
-- rust/crates/jobs/src/queue.rs writes (a finished job is deleted) (#1409).
--
-- Exactly one table per migration (110 tasks, 111 participants, 112 job_queue):
-- sqlx runs each file in its own transaction, and this migration locks exactly
-- one application table and writes no application rows (the DDL updates system
-- catalogs and the migration runner records its ledger row), so no trigger
-- fires and it never waits for another application table's lock while holding
-- this one; it cannot deadlock with live writers that touch several of these
-- tables during a rolling upgrade.
--
-- The table is locked before the pre-flight count, so no writer can add an
-- unknown value between the count and the CHECK. Reads and writes on job_queue
-- wait until this migration commits.
--
-- Fails closed: if a status is not one of the three words, the migration stops
-- and changes nothing. The error gives only the table, the column, the number
-- of rows and the number of distinct values; stored text is never printed. The
-- CHANGELOG pre-flight query lists the values. The default (`pending`) is
-- already allowed and is unchanged.
--
-- Any constraint with this name is dropped right after the lock, before the
-- pre-flight, and the CHECK is re-added at the end, so its definition is exact
-- even if a constraint with this name existed; it is added NOT VALID and
-- validated in 113. Timeouts are SET LOCAL (#1468).

SET LOCAL lock_timeout = '10s';
SET LOCAL statement_timeout = '60s';

LOCK TABLE job_queue IN ACCESS EXCLUSIVE MODE;

ALTER TABLE job_queue DROP CONSTRAINT IF EXISTS job_queue_status_check;

DO $$
DECLARE
    bad_rows bigint;
    bad_values bigint;
BEGIN
    SELECT count(*), count(DISTINCT status) INTO bad_rows, bad_values FROM job_queue
        WHERE status NOT IN ('pending', 'running', 'dead');
    IF bad_rows > 0 THEN
        RAISE EXCEPTION '112: job_queue.status has % row(s) with % distinct value(s) outside the job statuses; nothing was changed. List them with the pre-flight query in the CHANGELOG (#1409), repair them, then restart.',
            bad_rows, bad_values;
    END IF;
END $$;

ALTER TABLE job_queue
    ADD CONSTRAINT job_queue_status_check
    CHECK (status IN ('pending', 'running', 'dead')) NOT VALID;

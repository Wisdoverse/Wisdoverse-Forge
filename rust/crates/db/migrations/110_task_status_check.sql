-- 110: orchestration_tasks.status holds only the words in `TaskStatus::ALL`
-- (rust/crates/core/src/types.rs) (#1409).
--
-- Exactly one table per migration (110 tasks, 111 participants, 112 job_queue):
-- sqlx runs each file in its own transaction, and this migration takes exactly
-- one table lock itself, so it never waits for participants or job_queue while
-- holding orchestration_tasks. One exception: the repair of an already-started
-- legacy row (`started_at` not NULL) fires the existing first-start trigger
-- (migration 106), which can insert into task_starts and read the task's
-- organization row for the foreign key (the insert is ON CONFLICT DO NOTHING,
-- so it records a first start only if none is recorded yet). Ordinary lock
-- contention there simply waits, bounded by the 10 s lock timeout; only an
-- actual deadlock is broken by PostgreSQL's deadlock detection aborting one
-- side. Either way the migration is atomic: if it fails it changes nothing and
-- is retried on restart.
--
-- The table is locked before the pre-flight count, so no writer can add an
-- unknown or `pending` value between the count, the repair and the CHECK. Reads
-- and writes on orchestration_tasks wait until this migration commits.
--
-- Fails closed: if a status is neither a task status nor the legacy `pending`,
-- the migration stops and changes nothing. The error gives only the table, the
-- column, the number of rows and the number of distinct values; stored text is
-- never printed. The CHANGELOG pre-flight query lists the values.
--
-- Repairs `pending` (the column default since migration 004) to `backlog` and
-- makes `backlog` the SQL default. Any constraint with this name is dropped
-- right after the lock, before the pre-flight and the repair (a same-name
-- constraint of another definition could otherwise reject the repair), and the
-- CHECK is re-added at the end, so its definition is exact; it is added NOT
-- VALID and validated in 113. Timeouts are SET LOCAL (#1468).

SET LOCAL lock_timeout = '10s';
SET LOCAL statement_timeout = '60s';

LOCK TABLE orchestration_tasks IN ACCESS EXCLUSIVE MODE;

ALTER TABLE orchestration_tasks DROP CONSTRAINT IF EXISTS orchestration_tasks_status_check;

DO $$
DECLARE
    bad_rows bigint;
    bad_values bigint;
    repaired bigint;
BEGIN
    SELECT count(*), count(DISTINCT status) INTO bad_rows, bad_values FROM orchestration_tasks
        WHERE status NOT IN ('backlog', 'queued', 'working', 'blocked', 'completed', 'failed', 'canceled', 'pending');
    IF bad_rows > 0 THEN
        RAISE EXCEPTION '110: orchestration_tasks.status has % row(s) with % distinct value(s) outside the task statuses; nothing was changed. List them with the pre-flight query in the CHANGELOG (#1409), repair them, then restart.',
            bad_rows, bad_values;
    END IF;

    UPDATE orchestration_tasks SET status = 'backlog' WHERE status = 'pending';
    GET DIAGNOSTICS repaired = ROW_COUNT;
    RAISE NOTICE '110: moved % orchestration_tasks row(s) from pending to backlog', repaired;
END $$;

ALTER TABLE orchestration_tasks ALTER COLUMN status SET DEFAULT 'backlog';

ALTER TABLE orchestration_tasks
    ADD CONSTRAINT orchestration_tasks_status_check
    CHECK (status IN ('backlog', 'queued', 'working', 'blocked', 'completed', 'failed', 'canceled')) NOT VALID;

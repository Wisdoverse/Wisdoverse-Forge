-- 110: the database guarantees the task, participant and job status vocabularies (#1409).
--
-- Vocabularies (each CHECK below must list exactly these words):
--   orchestration_tasks.status  `TaskStatus::ALL` in rust/crates/core/src/types.rs
--   participants.status         `ParticipantStatus::ALL` in rust/crates/core/src/types.rs
--   job_queue.status            the words rust/crates/jobs/src/queue.rs writes
--                               (completed jobs are deleted, not stored)
--
-- Fails closed: a stored value outside a vocabulary stops the migration with the
-- row count and up to 10 distinct values, and nothing is changed. The one known
-- legacy task value, `pending` (the column default since migration 004), is
-- repaired to `backlog`, and the default becomes `backlog`.
--
-- The three tables are locked before the pre-flight count, so no writer can add
-- an unknown or `pending` value between the count, the repair and the CHECK; the
-- lock is released at commit. The CHECKs are added NOT VALID and validated in
-- migration 111, after this lock is gone. Timeouts are SET LOCAL only (#1468).
-- Idempotent: re-running it on a clean database changes nothing.

SET LOCAL lock_timeout = '10s';
SET LOCAL statement_timeout = '60s';

LOCK TABLE orchestration_tasks, participants, job_queue IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    bad_count bigint;
    bad_values text;
BEGIN
    SELECT count(*) INTO bad_count FROM orchestration_tasks
        WHERE status NOT IN ('backlog', 'queued', 'working', 'blocked', 'completed', 'failed', 'canceled', 'pending');
    IF bad_count > 0 THEN
        SELECT string_agg(quote_literal(status), ', ' ORDER BY status) INTO bad_values
            FROM (SELECT DISTINCT status FROM orchestration_tasks
                  WHERE status NOT IN ('backlog', 'queued', 'working', 'blocked', 'completed', 'failed', 'canceled', 'pending')
                  ORDER BY status LIMIT 10) s;
        RAISE EXCEPTION '110: % orchestration_tasks row(s) have a status outside backlog, queued, working, blocked, completed, failed, canceled, pending (values, at most 10: %). Repair them, then restart.',
            bad_count, bad_values;
    END IF;

    SELECT count(*) INTO bad_count FROM participants
        WHERE status NOT IN ('available', 'busy', 'offline');
    IF bad_count > 0 THEN
        SELECT string_agg(quote_literal(status), ', ' ORDER BY status) INTO bad_values
            FROM (SELECT DISTINCT status FROM participants
                  WHERE status NOT IN ('available', 'busy', 'offline')
                  ORDER BY status LIMIT 10) s;
        RAISE EXCEPTION '110: % participants row(s) have a status outside available, busy, offline (values, at most 10: %). Repair them, then restart.',
            bad_count, bad_values;
    END IF;

    SELECT count(*) INTO bad_count FROM job_queue
        WHERE status NOT IN ('pending', 'running', 'dead');
    IF bad_count > 0 THEN
        SELECT string_agg(quote_literal(status), ', ' ORDER BY status) INTO bad_values
            FROM (SELECT DISTINCT status FROM job_queue
                  WHERE status NOT IN ('pending', 'running', 'dead')
                  ORDER BY status LIMIT 10) s;
        RAISE EXCEPTION '110: % job_queue row(s) have a status outside pending, running, dead (values, at most 10: %). Repair them, then restart.',
            bad_count, bad_values;
    END IF;
END $$;

DO $$
DECLARE
    repaired bigint;
BEGIN
    UPDATE orchestration_tasks SET status = 'backlog' WHERE status = 'pending';
    GET DIAGNOSTICS repaired = ROW_COUNT;
    RAISE NOTICE '110: moved % orchestration_tasks row(s) from pending to backlog', repaired;
END $$;

ALTER TABLE orchestration_tasks ALTER COLUMN status SET DEFAULT 'backlog';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'orchestration_tasks_status_check' AND conrelid = 'orchestration_tasks'::regclass
    ) THEN
        ALTER TABLE orchestration_tasks
            ADD CONSTRAINT orchestration_tasks_status_check
            CHECK (status IN ('backlog', 'queued', 'working', 'blocked', 'completed', 'failed', 'canceled')) NOT VALID;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'participants_status_check' AND conrelid = 'participants'::regclass
    ) THEN
        ALTER TABLE participants
            ADD CONSTRAINT participants_status_check
            CHECK (status IN ('available', 'busy', 'offline')) NOT VALID;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'job_queue_status_check' AND conrelid = 'job_queue'::regclass
    ) THEN
        ALTER TABLE job_queue
            ADD CONSTRAINT job_queue_status_check
            CHECK (status IN ('pending', 'running', 'dead')) NOT VALID;
    END IF;
END $$;

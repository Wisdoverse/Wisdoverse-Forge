-- 113: validate the status CHECKs that 110-112 added NOT VALID (#1409).
--
-- VALIDATE CONSTRAINT takes SHARE UPDATE EXCLUSIVE, which does not conflict
-- with ordinary reads or writes (SELECT, INSERT, UPDATE, DELETE), so the
-- tables stay usable while each one is scanned; it waits only for other
-- schema changes, VACUUM or index builds. Holding several such locks cannot
-- deadlock with ordinary traffic.
--
-- An ordinary transactional migration, not single-statement `-- no-transaction`
-- files: migrations 062-064 leave session-level timeouts (10 s lock, 30 s
-- statement) on the migration connection (#1468), which a no-transaction file
-- cannot reset, so a long validation scan would be aborted. SET LOCAL lifts the
-- statement limit for this transaction only.

SET LOCAL lock_timeout = '10s';
SET LOCAL statement_timeout = 0;

ALTER TABLE orchestration_tasks VALIDATE CONSTRAINT orchestration_tasks_status_check;
ALTER TABLE participants VALIDATE CONSTRAINT participants_status_check;
ALTER TABLE job_queue VALIDATE CONSTRAINT job_queue_status_check;

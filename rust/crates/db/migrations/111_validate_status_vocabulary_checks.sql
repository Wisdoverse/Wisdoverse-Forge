-- 111: validate the status CHECKs that 110 added NOT VALID (#1409).
--
-- An ordinary transactional migration, not single-statement `-- no-transaction`
-- files: migrations 062-064 leave session-level timeouts (10 s lock, 30 s
-- statement) on the migration connection (#1468), which a no-transaction file
-- cannot reset, so a long validation scan would be aborted. SET LOCAL lifts the
-- statement limit for this transaction only. VALIDATE CONSTRAINT takes SHARE
-- UPDATE EXCLUSIVE, so reads and writes continue while it scans.

SET LOCAL lock_timeout = '10s';
SET LOCAL statement_timeout = 0;

ALTER TABLE orchestration_tasks VALIDATE CONSTRAINT orchestration_tasks_status_check;
ALTER TABLE participants VALIDATE CONSTRAINT participants_status_check;
ALTER TABLE job_queue VALIDATE CONSTRAINT job_queue_status_check;

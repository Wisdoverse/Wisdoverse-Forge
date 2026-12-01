-- no-transaction
-- Match the completion query's folded UUID spellings using the dependency
-- reason so the index can also serve queries with a bound task status.
CREATE INDEX CONCURRENTLY idx_orch_tasks_waiting_dependency_ids
    ON orchestration_tasks USING gin ((lower((params->'dependency_ids')::text COLLATE "C")::jsonb))
    WHERE blocked_reason = 'waiting_dependency'
      AND assigned_agent_id IS NULL
      AND NOT requires_approval;

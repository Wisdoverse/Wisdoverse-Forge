-- Keep the current permanent PR Bridge failure with its task after queue acknowledgment.
ALTER TABLE orchestration_tasks
    ADD COLUMN pr_bridge_failure JSONB,
    ADD CONSTRAINT orchestration_tasks_pr_bridge_failure_bounded CHECK (
        pr_bridge_failure IS NULL OR (
            jsonb_typeof(pr_bridge_failure) = 'object'
            AND pr_bridge_failure - ARRAY['code', 'message', 'attempts', 'limit'] = '{}'::jsonb
            AND jsonb_typeof(pr_bridge_failure->'code') = 'string'
            AND octet_length(pr_bridge_failure->>'code') BETWEEN 1 AND 64
            AND jsonb_typeof(pr_bridge_failure->'message') = 'string'
            AND octet_length(pr_bridge_failure->>'message') BETWEEN 1 AND 240
            AND jsonb_typeof(pr_bridge_failure->'attempts') = 'number'
            AND (pr_bridge_failure->>'attempts')::integer >= 0
            AND jsonb_typeof(pr_bridge_failure->'limit') = 'number'
            AND (pr_bridge_failure->>'limit')::integer > 0
        ) IS TRUE
    );

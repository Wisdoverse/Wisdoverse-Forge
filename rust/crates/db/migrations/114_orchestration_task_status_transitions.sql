-- Changed statuses follow TaskStatus::can_move_to in rust/crates/core/src/types.rs.
-- Inspect the final row even if a BEFORE trigger changes status indirectly.
SET LOCAL lock_timeout = '10s';

CREATE FUNCTION public.check_orchestration_task_status_transition()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT (CASE OLD.status
        WHEN 'backlog' THEN NEW.status IN ('queued', 'canceled')
        WHEN 'queued' THEN NEW.status IN ('backlog', 'working', 'blocked', 'canceled')
        WHEN 'working' THEN NEW.status IN ('blocked', 'completed', 'failed')
        WHEN 'blocked' THEN NEW.status IN ('backlog', 'queued', 'working', 'completed', 'canceled')
        WHEN 'failed' THEN NEW.status IN ('backlog', 'blocked')
        WHEN 'canceled' THEN NEW.status IN ('backlog', 'blocked')
        ELSE FALSE
    END) THEN
        RAISE EXCEPTION 'Invalid orchestration task status transition'
            USING ERRCODE = '23514',
                  CONSTRAINT = 'orchestration_tasks_status_transition_check',
                  SCHEMA = 'public',
                  TABLE = 'orchestration_tasks';
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER orchestration_tasks_status_transition_check
    AFTER UPDATE ON public.orchestration_tasks
    FOR EACH ROW
    WHEN (OLD.status IS DISTINCT FROM NEW.status)
    EXECUTE FUNCTION public.check_orchestration_task_status_transition();

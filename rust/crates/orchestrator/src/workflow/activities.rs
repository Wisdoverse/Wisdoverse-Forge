use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use agentforge_core::ws_protocol::{ServerMessage, WorkflowNodeStatusPayload, WorkflowStatusPayload};
use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use temporalio_macros::activities;
use temporalio_sdk::ApplicationFailure;
use temporalio_sdk::activities::{ActivityContext, ActivityError};

use crate::mcp::client::{CreateSessionArgs, OutboundMcp};
use crate::realtime::{Broadcaster, Event};

use super::model::{NodeStatus, WorkflowStatus};
use super::store::Store;

#[derive(Clone)]
pub struct WorkflowActivities {
    mcp: Arc<dyn OutboundMcp>,
    store: Arc<dyn Store>,
    broadcaster: Option<Arc<Broadcaster>>,
}

impl WorkflowActivities {
    pub fn new(mcp: Arc<dyn OutboundMcp>, store: Arc<dyn Store>, broadcaster: Option<Arc<Broadcaster>>) -> Self {
        Self { mcp, store, broadcaster }
    }
}

#[activities]
impl WorkflowActivities {
    #[activity(name = "ExecuteAgentTask")]
    pub async fn execute_agent_task(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: ExecuteAgentTaskInput,
    ) -> Result<ExecuteAgentTaskOutput, ActivityError> {
        let mut input = input;
        input.workflow_id = node_workflow_id(std::mem::take(&mut input.workflow_id), &ctx);
        self.log_node_status_err(
            &input.node_id,
            self.store.update_node_status(&input.node_id, NodeStatus::Running, None, None).await,
        );
        self.emit_node_status(
            &input.org_id,
            &input.workflow_id,
            &input.node_id,
            &input.node_name,
            NodeStatus::Running,
            None,
        );

        let project_id = config_string(input.config.as_ref(), "projectId").unwrap_or_default();
        let cli_tool = config_string(input.config.as_ref(), "cliTool").unwrap_or_else(|| "claude".to_string());
        let prompt = config_string(input.config.as_ref(), "prompt").unwrap_or_else(|| input.node_name.clone());

        let session = match self
            .mcp
            .session_create(CreateSessionArgs {
                org_id: input.org_id.clone(),
                project_id,
                cli_tool,
                name: Some(input.node_name.clone()),
            })
            .await
        {
            Ok(session) => session,
            Err(err) => {
                let err_msg = format!("session create failed: {err}");
                self.log_node_status_err(
                    &input.node_id,
                    self.store
                        .update_node_status(&input.node_id, NodeStatus::Failed, Some(err_msg.clone()), None)
                        .await,
                );
                self.emit_node_status(
                    &input.org_id,
                    &input.workflow_id,
                    &input.node_id,
                    &input.node_name,
                    NodeStatus::Failed,
                    Some(&err_msg),
                );
                return Err(anyhow!(err_msg).into());
            }
        };

        if let Err(err) =
            self.mcp.session_prompt(&input.org_id, &session.workspace_id, session.session_id(), &prompt).await
        {
            let err_msg = format!("session prompt failed: {err}");
            self.log_node_status_err(
                &input.node_id,
                self.store.update_node_status(&input.node_id, NodeStatus::Failed, Some(err_msg.clone()), None).await,
            );
            self.emit_node_status(
                &input.org_id,
                &input.workflow_id,
                &input.node_id,
                &input.node_name,
                NodeStatus::Failed,
                Some(&err_msg),
            );
            return Err(anyhow!(err_msg).into());
        }

        const MAX_CONSECUTIVE_FAILURES: usize = 10;
        let mut consecutive_failures = 0usize;

        let started_at = tokio::time::Instant::now();
        let deadline_secs = agent_task_max_duration_secs(input.config.as_ref());
        let mut deadline =
            AgentTaskPollDeadline { limit: deadline_secs, warnings: DeadlineWarnings::new(deadline_secs) };
        // Distinct unrecognized status strings already warned about, so a
        // protocol drift logs once rather than every 5s poll.
        let mut warned_statuses: std::collections::HashSet<String> = std::collections::HashSet::new();

        loop {
            let _ = ctx.record_heartbeat(()).await;
            tokio::select! {
                _ = ctx.cancelled() => return Err(ActivityError::cancelled()),
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }

            let elapsed_secs = started_at.elapsed().as_secs();
            let poll = deadline
                .poll(
                    elapsed_secs,
                    |warn_50, warn_90| {
                        if warn_50 {
                            tracing::warn!(
                                node_id = %input.node_id,
                                elapsed_secs,
                                deadline_secs,
                                "agent task running — 50% of max duration elapsed"
                            );
                            self.emit_node_status(
                                &input.org_id,
                                &input.workflow_id,
                                &input.node_id,
                                &input.node_name,
                                NodeStatus::Running,
                                Some("agent_task_deadline_50pct"),
                            );
                        }
                        if warn_90 {
                            tracing::warn!(
                                node_id = %input.node_id,
                                elapsed_secs,
                                deadline_secs,
                                "agent task running — 90% of max duration elapsed"
                            );
                            self.emit_node_status(
                                &input.org_id,
                                &input.workflow_id,
                                &input.node_id,
                                &input.node_name,
                                NodeStatus::Running,
                                Some("agent_task_deadline_90pct"),
                            );
                        }
                    },
                    || self.mcp.session_status(&input.org_id, &session.workspace_id, session.session_id()),
                )
                .await;
            let response = match poll {
                Ok(response) => response,
                Err((err_msg, error)) => {
                    self.log_node_status_err(
                        &input.node_id,
                        self.store
                            .update_node_status(&input.node_id, NodeStatus::Failed, Some(err_msg.clone()), None)
                            .await,
                    );
                    self.emit_node_status(
                        &input.org_id,
                        &input.workflow_id,
                        &input.node_id,
                        &input.node_name,
                        NodeStatus::Failed,
                        Some(&err_msg),
                    );
                    return Err(error);
                }
            };
            let status = match response {
                Ok(status) => {
                    consecutive_failures = 0;
                    status
                }
                Err(err) => {
                    consecutive_failures += 1;
                    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        let err_msg =
                            format!("status polling failed {} consecutive times: {}", consecutive_failures, err);
                        self.log_node_status_err(
                            &input.node_id,
                            self.store
                                .update_node_status(&input.node_id, NodeStatus::Failed, Some(err_msg.clone()), None)
                                .await,
                        );
                        self.emit_node_status(
                            &input.org_id,
                            &input.workflow_id,
                            &input.node_id,
                            &input.node_name,
                            NodeStatus::Failed,
                            Some(&err_msg),
                        );
                        return Err(anyhow!(err_msg).into());
                    }
                    continue;
                }
            };

            match status.status.as_str() {
                "idle" | "completed" => {
                    let output = json!({
                        "sessionId": session.session_id(),
                        "status": status.status,
                    });
                    self.log_node_status_err(
                        &input.node_id,
                        self.store
                            .update_node_status(&input.node_id, NodeStatus::Completed, None, Some(output.clone()))
                            .await,
                    );
                    self.emit_node_status(
                        &input.org_id,
                        &input.workflow_id,
                        &input.node_id,
                        &input.node_name,
                        NodeStatus::Completed,
                        None,
                    );
                    return Ok(ExecuteAgentTaskOutput {
                        session_id: session.session_id().to_string(),
                        status: status.status,
                    });
                }
                "error" | "failed" => {
                    let err_msg = format!("agent session ended with status: {}", status.status);
                    self.log_node_status_err(
                        &input.node_id,
                        self.store
                            .update_node_status(&input.node_id, NodeStatus::Failed, Some(err_msg.clone()), None)
                            .await,
                    );
                    self.emit_node_status(
                        &input.org_id,
                        &input.workflow_id,
                        &input.node_id,
                        &input.node_name,
                        NodeStatus::Failed,
                        Some(&err_msg),
                    );
                    return Err(anyhow!(err_msg).into());
                }
                other => {
                    // Recognized in-progress states keep polling silently. A
                    // status outside both the terminal and in-progress sets is a
                    // possible `session_status` protocol drift — warn once per
                    // distinct string so it surfaces without spamming each tick.
                    if !KNOWN_IN_PROGRESS_STATUSES.contains(&other) && warned_statuses.insert(other.to_string()) {
                        tracing::warn!(
                            node_id = %input.node_id,
                            session_status = %other,
                            "agent session reported an unrecognized status; continuing to poll (possible session_status protocol drift)"
                        );
                    }
                }
            }
        }
    }

    #[activity(name = "WaitForHumanReview")]
    pub async fn wait_for_human_review(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: HumanReviewInput,
    ) -> Result<HumanReviewOutput, ActivityError> {
        let mut input = input;
        input.workflow_id = node_workflow_id(std::mem::take(&mut input.workflow_id), &ctx);
        self.log_node_status_err(
            &input.node_id,
            self.store.update_node_status(&input.node_id, NodeStatus::Running, None, None).await,
        );
        self.emit_node_status(
            &input.org_id,
            &input.workflow_id,
            &input.node_id,
            &input.node_name,
            NodeStatus::Running,
            None,
        );

        let started_at = tokio::time::Instant::now();
        // Defensive floor: callers derive the deadline via `human_review_timeout_secs`
        // (min 60s), but the activity must not fire both escalations on tick 1 if a
        // 0 ever reaches the struct boundary.
        let deadline_secs = input.timeout_secs.max(60);
        let mut warnings = DeadlineWarnings::new(deadline_secs);

        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return Err(ActivityError::cancelled()),
                _ = ticker.tick() => {
                    let _ = ctx.record_heartbeat(()).await;

                    let elapsed_secs = started_at.elapsed().as_secs();

                    let (warn_50, warn_90) = warnings.take_due(elapsed_secs);
                    if warn_50 {
                        tracing::warn!(
                            node_id = %input.node_id,
                            elapsed_secs,
                            deadline_secs,
                            "human review pending — 50% of deadline elapsed"
                        );
                        self.emit_node_status(&input.org_id, &input.workflow_id,
                            &input.node_id,
                            &input.node_name,
                            NodeStatus::Running,
                            Some("review_deadline_50pct"),
                        );
                    }

                    if warn_90 {
                        tracing::warn!(
                            node_id = %input.node_id,
                            elapsed_secs,
                            deadline_secs,
                            "human review pending — 90% of deadline elapsed"
                        );
                        self.emit_node_status(&input.org_id, &input.workflow_id,
                            &input.node_id,
                            &input.node_name,
                            NodeStatus::Running,
                            Some("review_deadline_90pct"),
                        );
                    }
                }
            }
        }
    }

    #[activity(name = "EvaluateGate")]
    pub async fn evaluate_gate(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: GateInput,
    ) -> Result<GateOutput, ActivityError> {
        let mut input = input;
        input.workflow_id = node_workflow_id(std::mem::take(&mut input.workflow_id), &ctx);
        self.log_node_status_err(
            &input.node_id,
            self.store.update_node_status(&input.node_id, NodeStatus::Running, None, None).await,
        );
        self.emit_node_status(
            &input.org_id,
            &input.workflow_id,
            &input.node_id,
            &input.node_name,
            NodeStatus::Running,
            None,
        );

        let condition = config_string(input.config.as_ref(), "condition");
        let evaluation = evaluate_gate_condition(condition.as_deref(), &input.dep_results);
        if evaluation.passed {
            let output = json!({
                "passed": true,
                "reason": evaluation.reason,
            });
            self.log_node_status_err(
                &input.node_id,
                self.store.update_node_status(&input.node_id, NodeStatus::Completed, None, Some(output.clone())).await,
            );
            self.emit_node_status(
                &input.org_id,
                &input.workflow_id,
                &input.node_id,
                &input.node_name,
                NodeStatus::Completed,
                None,
            );
            return Ok(GateOutput { passed: true, reason: evaluation.reason });
        }

        if evaluation.invalid {
            self.log_node_status_err(
                &input.node_id,
                self.store
                    .update_node_status(&input.node_id, NodeStatus::Failed, Some(evaluation.reason.clone()), None)
                    .await,
            );
            self.emit_node_status(
                &input.org_id,
                &input.workflow_id,
                &input.node_id,
                &input.node_name,
                NodeStatus::Failed,
                Some(&evaluation.reason),
            );
            return Err(anyhow!(evaluation.reason).into());
        }

        self.log_node_status_err(
            &input.node_id,
            self.store
                .update_node_status(&input.node_id, NodeStatus::Failed, Some(evaluation.reason.clone()), None)
                .await,
        );
        self.emit_node_status(
            &input.org_id,
            &input.workflow_id,
            &input.node_id,
            &input.node_name,
            NodeStatus::Failed,
            Some(&evaluation.reason),
        );
        Ok(GateOutput { passed: false, reason: evaluation.reason })
    }

    #[activity(name = "FinalizeWorkflowStatus")]
    pub async fn finalize_workflow_status(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: FinalizeWorkflowStatusInput,
    ) -> Result<(), ActivityError> {
        let scheduling_run_id = ctx.info().workflow_execution.as_ref().map(|execution| execution.run_id().to_string());
        // Only for pre-#1352 inputs scheduled by a continued run: one bounded
        // describe of the scheduling run yields the first run of its chain.
        let resolve_first_run = || async {
            match ctx.workflow_handle::<super::temporal::OrchestratorWorkflowRun>() {
                Some(handle) => super::temporal::first_run_id_of(&handle).await,
                None => None,
            }
        };
        let applied = finalize_status(self.store.as_ref(), &input, scheduling_run_id.as_deref(), resolve_first_run)
            .await
            .map_err(|err| ActivityError::from(anyhow!(err.to_string())))?;
        if !applied {
            tracing::info!(
                workflow_id = %input.workflow_id,
                org_id = %input.org_id,
                status = input.status.as_str(),
                "finalizer skipped: the workflow records a different run, or the finalizing run is unknown"
            );
            return Ok(());
        }
        self.emit_workflow_status(&input.org_id, &input.workflow_id, input.status);
        Ok(())
    }
}

/// The finalizer's status write, fenced by execution identity (#1352) so a
/// late finalizer of an earlier run cannot overwrite a re-run. The row records
/// the first run of its chain; the write applies only to a run of that chain
/// (the rule in [`crate::workflow::belongs_to_recorded_chain`]).
///
/// - The input carries the chain's first run id: compare that.
/// - Inputs scheduled before #1352 lack it. The scheduling run is compared
///   first (it is the first run unless the chain continued); if that does not
///   match, `resolve_first_run` asks Temporal once for the scheduling run's
///   first run id and that is compared.
/// - When no identity can be established nothing is written; the reconciler
///   repairs the row from the closed execution.
///
/// Returns whether the status was written.
pub(crate) async fn finalize_status<F, Fut>(
    store: &dyn Store,
    input: &FinalizeWorkflowStatusInput,
    scheduling_run_id: Option<&str>,
    resolve_first_run: F,
) -> super::errors::Result<bool>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let write = |run_id: String| async move {
        store.update_status_for_run(&input.workflow_id, &input.org_id, &run_id, input.status).await
    };
    if let Some(first_run_id) = input.first_execution_run_id.clone().filter(|id| !id.is_empty()) {
        return write(first_run_id).await;
    }
    let Some(scheduling_run_id) = scheduling_run_id.filter(|id| !id.is_empty()) else {
        warn_no_identity(input);
        return Ok(false);
    };
    if write(scheduling_run_id.to_string()).await? {
        return Ok(true);
    }
    match resolve_first_run().await {
        Some(first_run_id) if first_run_id != scheduling_run_id => write(first_run_id).await,
        Some(_) => Ok(false),
        None => {
            warn_no_identity(input);
            Ok(false)
        }
    }
}

fn warn_no_identity(input: &FinalizeWorkflowStatusInput) {
    tracing::warn!(
        workflow_id = %input.workflow_id,
        org_id = %input.org_id,
        "finalizer could not establish its execution chain; status not written, the reconciler will repair it"
    );
}

/// The platform workflow id for a node activity. Inputs scheduled before #1366
/// lack it; the Temporal execution that scheduled the activity names it (as
/// #1352 recovers an old finalizer's run from its scheduling run).
fn node_workflow_id(input_workflow_id: String, ctx: &ActivityContext) -> String {
    let scheduling = ctx.info().workflow_execution.as_ref().map(|execution| execution.workflow_id().to_string());
    resolve_node_workflow_id(input_workflow_id, scheduling.as_deref())
}

fn resolve_node_workflow_id(input_workflow_id: String, scheduling_temporal_id: Option<&str>) -> String {
    if !input_workflow_id.is_empty() {
        return input_workflow_id;
    }
    scheduling_temporal_id.and_then(super::temporal::platform_workflow_id).map(str::to_string).unwrap_or_default()
}

impl WorkflowActivities {
    fn log_node_status_err(&self, node_id: &str, result: super::errors::Result<()>) {
        if let Err(err) = result {
            tracing::error!(%node_id, error = %err, "failed to persist workflow node status");
        }
    }

    fn emit_node_status(
        &self,
        org_id: &str,
        workflow_id: &str,
        node_id: &str,
        node_name: &str,
        status: NodeStatus,
        detail: Option<&str>,
    ) {
        if let Some(b) = &self.broadcaster {
            b.broadcast(Event::from_frame(&ServerMessage::WorkflowNodeStatus {
                org_id: org_id.to_string(),
                payload: WorkflowNodeStatusPayload {
                    workflow_id: workflow_id.to_string(),
                    node_id: node_id.to_string(),
                    node_name: node_name.to_string(),
                    status: status.as_str().to_string(),
                    detail: detail.map(str::to_string),
                },
            }));
        }
    }

    fn emit_workflow_status(&self, org_id: &str, workflow_id: &str, status: WorkflowStatus) {
        if let Some(b) = &self.broadcaster {
            b.broadcast(Event::from_frame(&ServerMessage::WorkflowStatus {
                org_id: org_id.to_string(),
                payload: WorkflowStatusPayload {
                    workflow_id: workflow_id.to_string(),
                    status: status.as_str().to_string(),
                },
            }));
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteAgentTaskInput {
    pub node_id: String,
    pub node_name: String,
    pub config: Option<Value>,
    pub org_id: String,
    /// The platform workflow id, carried on `workflow:node_status`. Absent in
    /// inputs scheduled before #1366.
    #[serde(default)]
    pub workflow_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteAgentTaskOutput {
    pub session_id: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanReviewInput {
    pub node_id: String,
    pub node_name: String,
    pub config: Option<Value>,
    pub timeout_secs: u64,
    pub org_id: String,
    /// The platform workflow id, carried on `workflow:node_status`. Absent in
    /// inputs scheduled before #1366.
    #[serde(default)]
    pub workflow_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanReviewOutput {
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateInput {
    pub node_id: String,
    pub node_name: String,
    pub config: Option<Value>,
    pub dep_results: HashMap<String, NodeStatus>,
    pub org_id: String,
    /// The platform workflow id, carried on `workflow:node_status`. Absent in
    /// inputs scheduled before #1366.
    #[serde(default)]
    pub workflow_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateOutput {
    pub passed: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalizeWorkflowStatusInput {
    pub workflow_id: String,
    pub org_id: String,
    pub status: WorkflowStatus,
    /// First run of the finalizing execution chain (the run id recorded at
    /// start). Absent only for executions scheduled before #1352.
    #[serde(default)]
    pub first_execution_run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEvaluation {
    pub passed: bool,
    pub reason: String,
    pub invalid: bool,
}

pub fn evaluate_gate_condition(condition: Option<&str>, dep_results: &HashMap<String, NodeStatus>) -> GateEvaluation {
    match condition.unwrap_or("all_success") {
        "all_success" => {
            for (name, status) in dep_results {
                if *status != NodeStatus::Completed {
                    return GateEvaluation {
                        passed: false,
                        reason: format!(
                            "dependency \"{}\" has status \"{}\" (expected completed)",
                            name,
                            status.as_str()
                        ),
                        invalid: false,
                    };
                }
            }
            GateEvaluation {
                passed: true,
                reason: "all dependencies completed successfully".to_string(),
                invalid: false,
            }
        }
        "any_success" => {
            for (name, status) in dep_results {
                if *status == NodeStatus::Completed {
                    return GateEvaluation {
                        passed: true,
                        reason: format!("dependency \"{}\" completed successfully", name),
                        invalid: false,
                    };
                }
            }
            GateEvaluation {
                passed: false,
                reason: "no dependencies completed successfully".to_string(),
                invalid: false,
            }
        }
        other => {
            GateEvaluation { passed: false, reason: format!("unknown gate condition: \"{}\"", other), invalid: true }
        }
    }
}

fn config_string(config: Option<&Value>, key: &str) -> Option<String> {
    config.and_then(|config| config.get(key)).and_then(Value::as_str).map(ToString::to_string)
}

/// Default in-activity deadline for an agent task: 25 minutes, deliberately
/// below the 30-minute Temporal `start_to_close` so a wedged session fails with
/// a clear diagnostic before the hard timeout burns the whole attempt (F042).
const DEFAULT_AGENT_TASK_MAX_DURATION_SECS: u64 = 25 * 60;

// The in-activity default must stay below the 30-min Temporal start_to_close
// (temporal.rs `standard_activity_options`) so this guard fires first.
const _: () = assert!(DEFAULT_AGENT_TASK_MAX_DURATION_SECS < 30 * 60);

/// Session statuses that mean "still working, keep polling". `idle`/`completed`
/// (success) and `error`/`failed` (failure) are terminal and handled
/// explicitly; anything outside both sets is treated as possible protocol drift
/// and warned about once. Kept broad to match the sidecar/MCP status vocabulary.
const KNOWN_IN_PROGRESS_STATUSES: &[&str] = &["running", "pending", "starting", "working", "active", "busy", "created"];

/// Build a NON-retryable Temporal activity error. The default `From<anyhow>`
/// conversion produces a *retryable* application failure, which under the
/// 3-attempt `standard_activity_options` retry policy would re-run the whole
/// activity. Use this for terminal conditions (e.g. the agent-task deadline)
/// that must fail closed without another attempt.
fn non_retryable_activity_error(type_name: &'static str, source: anyhow::Error) -> ActivityError {
    ActivityError::application(
        ApplicationFailure::builder(source).type_name(type_name.to_owned()).non_retryable(true).build(),
    )
}

struct DeadlineWarnings {
    first: Option<u64>,
    second: Option<u64>,
}

impl DeadlineWarnings {
    fn new(limit: u64) -> Self {
        Self { first: Some(limit / 2), second: Some(limit - limit.div_ceil(10)) }
    }

    fn take_due(&mut self, elapsed: u64) -> (bool, bool) {
        let first = self.first.take_if(|threshold| elapsed >= *threshold).is_some();
        let second = self.second.take_if(|threshold| elapsed >= *threshold).is_some();
        (first, second)
    }
}

struct AgentTaskPollDeadline {
    limit: u64,
    warnings: DeadlineWarnings,
}

impl AgentTaskPollDeadline {
    async fn poll<T, F: Future<Output = T>>(
        &mut self,
        elapsed_secs: u64,
        warn: impl FnOnce(bool, bool),
        fetch_status: impl FnOnce() -> F,
    ) -> Result<T, (String, ActivityError)> {
        if elapsed_secs >= self.limit {
            let message = format!("agent task exceeded max duration of {}s", self.limit);
            let error = non_retryable_activity_error("AgentTaskDeadlineExceeded", anyhow!(message.clone()));
            return Err((message, error));
        }
        let (warn_50, warn_90) = self.warnings.take_due(elapsed_secs);
        warn(warn_50, warn_90);
        Ok(fetch_status().await)
    }
}

/// Resolve the agent-task in-activity deadline (seconds) from the node config
/// key `agentTaskMaxDurationSecs`, clamped to a 60s floor, defaulting to
/// [`DEFAULT_AGENT_TASK_MAX_DURATION_SECS`]. Mirrors `human_review_timeout_secs`.
fn agent_task_max_duration_secs(config: Option<&Value>) -> u64 {
    config
        .and_then(|config| config.get("agentTaskMaxDurationSecs"))
        .and_then(Value::as_u64)
        .map(|secs| secs.max(60))
        .unwrap_or(DEFAULT_AGENT_TASK_MAX_DURATION_SECS)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use async_trait::async_trait;

    use crate::mcp::client::{CreateSessionArgs, CreateSessionResult, OutboundMcp, SessionStatusResult};
    use crate::realtime::Broadcaster;

    use super::super::repository::MemoryStore;
    use super::*;

    struct SuccessfulMcp {
        session_id: String,
    }

    #[async_trait]
    impl OutboundMcp for SuccessfulMcp {
        async fn session_create(&self, args: CreateSessionArgs) -> anyhow::Result<CreateSessionResult> {
            Ok(CreateSessionResult {
                agent_id: self.session_id.clone(),
                status: "created".to_string(),
                name: args.name.unwrap_or_else(|| self.session_id.clone()),
                workspace_id: "test-workspace".to_string(),
            })
        }

        async fn session_prompt(
            &self,
            _org_id: &str,
            _workspace_id: &str,
            _agent_id: &str,
            _prompt: &str,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn session_destroy(&self, _org_id: &str, _workspace_id: &str, _agent_id: &str) -> anyhow::Result<()> {
            Ok(())
        }

        async fn session_status(
            &self,
            _org_id: &str,
            _workspace_id: &str,
            _agent_id: &str,
        ) -> anyhow::Result<SessionStatusResult> {
            Ok(SessionStatusResult { agent_id: self.session_id.clone(), status: "idle".to_string() })
        }
    }

    fn make_activities(broadcaster: Option<Arc<Broadcaster>>) -> WorkflowActivities {
        let mcp: Arc<dyn OutboundMcp> = Arc::new(SuccessfulMcp { session_id: "test-session".to_string() });
        let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
        WorkflowActivities::new(mcp, store, broadcaster)
    }

    #[test]
    fn emit_node_status_none_broadcaster_no_panic() {
        let activities = make_activities(None);
        // Must not panic when broadcaster is None.
        activities.emit_node_status("org-1", "wf-1", "node-1", "Node A", NodeStatus::Running, None);
        activities.emit_node_status("org-1", "wf-1", "node-1", "Node A", NodeStatus::Failed, Some("err"));
    }

    #[test]
    fn emit_node_status_with_broadcaster_sends_event() {
        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx) = broadcaster.subscribe("org-1");
        let activities = make_activities(Some(broadcaster));

        activities.emit_node_status("org-1", "wf-1", "node-42", "My Node", NodeStatus::Completed, None);

        let event = rx.try_recv().expect("expected an event on the channel");
        assert_eq!(event.kind, "workflow:node_status");
        assert_eq!(event.org_id, "org-1");
        assert_eq!(event.payload["nodeId"], "node-42");
        assert_eq!(event.payload["nodeName"], "My Node");
        assert_eq!(event.payload["status"], "completed");
        assert_eq!(event.payload["workflowId"], "wf-1");
    }

    /// A node activity scheduled before #1366 has no `workflowId` in its input;
    /// the scheduling execution's Temporal id supplies it, so the frame carries it.
    #[test]
    fn old_format_node_input_recovers_workflow_id_from_scheduling_execution() {
        let old: ExecuteAgentTaskInput =
            serde_json::from_value(json!({"nodeId": "node-1", "nodeName": "Build", "config": null, "orgId": "org-1"}))
                .unwrap();
        assert_eq!(old.workflow_id, "");
        let workflow_id =
            resolve_node_workflow_id(old.workflow_id, Some(&super::super::temporal::temporal_workflow_id("wf-7")));
        assert_eq!(workflow_id, "wf-7");

        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx) = broadcaster.subscribe("org-1");
        make_activities(Some(broadcaster)).emit_node_status(
            "org-1",
            &workflow_id,
            &old.node_id,
            &old.node_name,
            NodeStatus::Running,
            None,
        );
        assert_eq!(rx.try_recv().expect("node status frame").payload["workflowId"], "wf-7");

        // A current input keeps its own id; an unknown execution leaves it empty.
        assert_eq!(resolve_node_workflow_id("wf-1".into(), Some("orchestrator-wf-2")), "wf-1");
        assert_eq!(resolve_node_workflow_id(String::new(), Some("other-wf")), "");
        assert_eq!(resolve_node_workflow_id(String::new(), None), "");
    }

    /// The relayed orchestrator frames are exactly the golden fixtures the
    /// browser decoder is tested against.
    #[test]
    fn emitted_workflow_frames_equal_golden_fixtures() {
        const ORG: &str = "00000000-0000-0000-0000-000000000051";
        const WORKFLOW: &str = "00000000-0000-0000-0000-000000000052";
        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx) = broadcaster.subscribe(ORG);
        let activities = make_activities(Some(broadcaster));

        activities.emit_node_status(
            ORG,
            WORKFLOW,
            "00000000-0000-0000-0000-000000000053",
            "Run tests",
            NodeStatus::Failed,
            Some("dependency failed"),
        );
        activities.emit_workflow_status(ORG, WORKFLOW, WorkflowStatus::Failed);

        for fixture in [
            include_str!("../../../../../tests/fixtures/ws-protocol/workflow_node_status.json"),
            include_str!("../../../../../tests/fixtures/ws-protocol/workflow_status.json"),
        ] {
            let event = rx.try_recv().expect("expected a relayed workflow frame");
            let fixture: Value = serde_json::from_str(fixture).unwrap();
            assert_eq!(serde_json::to_value(&event).unwrap(), fixture);
        }
    }

    #[test]
    fn prop_contract_drift_workflow_subscribers_receive_ordered_transitions() {
        let org_id = "org-1";
        let broadcaster = Arc::new(Broadcaster::new());
        let (_, first) = broadcaster.subscribe(org_id);
        let (_, second) = broadcaster.subscribe(org_id);
        let activities = make_activities(Some(broadcaster));
        let mut expected = Vec::new();

        for (workflow_id, workflow_status, workflow_wire_status, node_status, node_wire_status, detail) in [
            ("wf-1", WorkflowStatus::Completed, "completed", NodeStatus::Completed, "completed", None),
            ("wf-2", WorkflowStatus::Failed, "failed", NodeStatus::Failed, "failed", Some("build failed")),
        ] {
            for (node_id, node_name, terminal, terminal_wire, terminal_detail) in [
                ("node-1", "Prepare", NodeStatus::Completed, "completed", None),
                ("node-2", "Build", node_status, node_wire_status, detail),
            ] {
                for (status, wire_status, detail) in
                    [(NodeStatus::Running, "running", None), (terminal, terminal_wire, terminal_detail)]
                {
                    activities.emit_node_status(org_id, workflow_id, node_id, node_name, status, detail);
                    expected.push(json!({
                        "type": "workflow:node_status",
                        "orgId": "org-1",
                        "payload": {
                            "workflowId": workflow_id,
                            "nodeId": node_id,
                            "nodeName": node_name,
                            "status": wire_status,
                            "detail": detail,
                        }
                    }));
                }
            }

            activities.emit_workflow_status(org_id, workflow_id, workflow_status);
            expected.push(json!({
                "type": "workflow:status",
                "orgId": "org-1",
                "payload": {"workflowId": workflow_id, "status": workflow_wire_status}
            }));
        }

        for mut subscriber in [first, second] {
            for frame in &expected {
                let event = subscriber.try_recv().expect("expected the next workflow status frame");
                assert_eq!(&serde_json::to_value(event).unwrap(), frame);
            }
            assert!(matches!(subscriber.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
        }
    }

    #[test]
    fn emit_node_status_detail_is_included_when_some() {
        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx) = broadcaster.subscribe("org-1");
        let activities = make_activities(Some(broadcaster));

        activities.emit_node_status("org-1", "wf-1", "node-1", "Gate", NodeStatus::Failed, Some("dep failed"));

        let event = rx.try_recv().expect("expected an event");
        assert_eq!(event.payload["detail"], "dep failed");
    }

    #[test]
    fn emit_node_status_not_delivered_to_other_org() {
        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx_other) = broadcaster.subscribe("org-other");
        let activities = make_activities(Some(broadcaster));

        activities.emit_node_status("org-1", "wf-1", "node-1", "Node", NodeStatus::Running, None);

        assert!(rx_other.try_recv().is_err(), "event should not be delivered to a different org");
    }

    #[test]
    fn emit_workflow_status_none_broadcaster_no_panic() {
        let activities = make_activities(None);
        activities.emit_workflow_status("org-1", "wf-1", WorkflowStatus::Completed);
    }

    #[test]
    fn emit_workflow_status_with_broadcaster_sends_event() {
        let broadcaster = Arc::new(Broadcaster::new());
        let (_client_id, mut rx) = broadcaster.subscribe("org-1");
        let activities = make_activities(Some(broadcaster));

        activities.emit_workflow_status("org-1", "wf-99", WorkflowStatus::Failed);

        let event = rx.try_recv().expect("expected a workflow:status event");
        assert_eq!(event.kind, "workflow:status");
        assert_eq!(event.org_id, "org-1");
        assert_eq!(event.payload["workflowId"], "wf-99");
        assert_eq!(event.payload["status"], "failed");
    }

    #[test]
    fn evaluate_gate_condition_all_success_passes() {
        let mut dep_results = HashMap::new();
        dep_results.insert("a".to_string(), NodeStatus::Completed);
        dep_results.insert("b".to_string(), NodeStatus::Completed);
        let eval = evaluate_gate_condition(Some("all_success"), &dep_results);
        assert!(eval.passed);
        assert!(!eval.invalid);
    }

    #[test]
    fn evaluate_gate_condition_any_success_passes() {
        let mut dep_results = HashMap::new();
        dep_results.insert("a".to_string(), NodeStatus::Failed);
        dep_results.insert("b".to_string(), NodeStatus::Completed);
        let eval = evaluate_gate_condition(Some("any_success"), &dep_results);
        assert!(eval.passed);
    }

    #[test]
    fn evaluate_gate_condition_unknown_is_invalid() {
        let dep_results = HashMap::new();
        let eval = evaluate_gate_condition(Some("unknown_condition"), &dep_results);
        assert!(!eval.passed);
        assert!(eval.invalid);
    }

    #[test]
    fn agent_task_max_duration_defaults_when_unset() {
        assert_eq!(agent_task_max_duration_secs(None), DEFAULT_AGENT_TASK_MAX_DURATION_SECS);
        let empty = serde_json::json!({});
        assert_eq!(agent_task_max_duration_secs(Some(&empty)), DEFAULT_AGENT_TASK_MAX_DURATION_SECS);
    }

    #[test]
    fn agent_task_max_duration_reads_configured_value() {
        let cfg = serde_json::json!({ "agentTaskMaxDurationSecs": 600 });
        assert_eq!(agent_task_max_duration_secs(Some(&cfg)), 600);
    }

    #[test]
    fn agent_task_max_duration_clamps_to_floor() {
        let cfg = serde_json::json!({ "agentTaskMaxDurationSecs": 5 });
        assert_eq!(agent_task_max_duration_secs(Some(&cfg)), 60);
    }

    #[test]
    fn agent_task_max_duration_ignores_non_numeric() {
        let cfg = serde_json::json!({ "agentTaskMaxDurationSecs": "soon" });
        assert_eq!(agent_task_max_duration_secs(Some(&cfg)), DEFAULT_AGENT_TASK_MAX_DURATION_SECS);
    }

    #[tokio::test]
    async fn prop_concurrency_timing_agent_task_deadline_precedes_poll() {
        use std::cell::{Cell, RefCell};

        for (configured, limit, half, near) in
            [(Some(1), 60, 30, 54), (Some(61), 61, 30, 54), (Some(100), 100, 50, 90), (None, 1500, 750, 1350)]
        {
            let config = configured.map(|seconds| json!({"agentTaskMaxDurationSecs": seconds}));
            let actual_limit = agent_task_max_duration_secs(config.as_ref());
            assert_eq!(actual_limit, limit);
            for trace in [
                vec![
                    (half - 1, Some((false, false))),
                    (half, Some((true, false))),
                    (half, Some((false, false))),
                    (near - 1, Some((false, false))),
                    (near, Some((false, true))),
                    (near, Some((false, false))),
                    (limit - 1, Some((false, false))),
                    (limit, None),
                    (limit + 1, None),
                ],
                vec![(near, Some((true, true))), (limit, None)],
                vec![(limit + 1, None)],
            ] {
                let mut deadline =
                    AgentTaskPollDeadline { limit: actual_limit, warnings: DeadlineWarnings::new(actual_limit) };
                for (elapsed, expected) in trace {
                    let calls = Cell::new(0);
                    let warnings = RefCell::new(Vec::new());
                    let result = deadline
                        .poll(
                            elapsed,
                            |half, near| warnings.borrow_mut().push((half, near)),
                            || {
                                calls.set(calls.get() + 1);
                                std::future::ready("running")
                            },
                        )
                        .await;
                    match expected {
                        Some(warning) => {
                            assert_eq!(result.unwrap(), "running");
                            assert_eq!(calls.get(), 1);
                            assert_eq!(warnings.into_inner(), [warning]);
                        }
                        None => {
                            let (message, error) = result.unwrap_err();
                            assert_eq!(message, format!("agent task exceeded max duration of {limit}s"));
                            let ActivityError::Application(failure) = error else {
                                panic!("expected application failure, got {error:?}");
                            };
                            assert!(failure.is_non_retryable());
                            assert_eq!(failure.type_name(), Some("AgentTaskDeadlineExceeded"));
                            assert_eq!(calls.get(), 0);
                            assert!(warnings.into_inner().is_empty());
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn prop_concurrency_timing_workflow_warning_thresholds_cover_u64() {
        let multiplication_limit = u64::MAX / 9;
        let durations =
            (60..70).chain((multiplication_limit - 1)..=(multiplication_limit + 10)).chain((u64::MAX - 9)..=u64::MAX);
        for duration in durations {
            let threshold = (u128::from(duration) * 9 / 10) as u64;
            let mut review_warnings = DeadlineWarnings::new(duration);
            let mut agent = AgentTaskPollDeadline { limit: duration, warnings: DeadlineWarnings::new(duration) };

            for (elapsed, expected) in [
                (0, (false, false)),
                (threshold - 1, (true, false)),
                (threshold, (false, true)),
                (threshold, (false, false)),
            ] {
                assert_eq!(
                    review_warnings.take_due(elapsed),
                    expected,
                    "review duration {duration}, elapsed {elapsed}"
                );
                let mut agent_warnings = None;
                agent
                    .poll(elapsed, |first, second| agent_warnings = Some((first, second)), || std::future::ready(()))
                    .await
                    .unwrap();
                assert_eq!(agent_warnings, Some(expected), "agent duration {duration}, elapsed {elapsed}");
            }
        }
    }

    #[test]
    fn in_progress_set_excludes_terminal_and_drift_statuses() {
        for s in ["running", "pending", "starting", "working", "active", "busy", "created"] {
            assert!(KNOWN_IN_PROGRESS_STATUSES.contains(&s), "{s} should be treated as in-progress");
        }
        // Terminal states are handled explicitly (not in the in-progress set), and
        // an unknown string is drift — both fall outside, so a drift string warns.
        for s in ["idle", "completed", "error", "failed", "totally_unknown"] {
            assert!(!KNOWN_IN_PROGRESS_STATUSES.contains(&s), "{s} must not be in the in-progress set");
        }
    }

    // ---- #1352: finalizer fencing for inputs scheduled before the upgrade ----

    async fn store_recording(run_id: &str) -> (MemoryStore, String) {
        let store = MemoryStore::new();
        let mut workflow = crate::workflow::Workflow {
            id: String::new(),
            name: "wf".into(),
            description: String::new(),
            status: WorkflowStatus::Running,
            org_id: "org-a".into(),
            created_by: "user".into(),
            temporal_workflow_id: None,
            temporal_run_id: None,
            temporal_namespace_id: None,
            status_cause: None,
            execution_missing_since: None,
            execution_checked_at: None,
            execution_observation: None,
            reconciled_at: None,
            state_version: 0,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        store.create(&mut workflow, &mut Vec::new()).await.unwrap();
        store.set_temporal_ids(&workflow.id, "org-a", "orchestrator-x".into(), run_id.into(), None).await.unwrap();
        (store, workflow.id)
    }

    fn old_format_input(workflow_id: &str) -> FinalizeWorkflowStatusInput {
        // Exactly what a finalizer scheduled before #1352 carries.
        serde_json::from_value(json!({"workflowId": workflow_id, "orgId": "org-a", "status": "completed"}))
            .expect("old-format input deserializes")
    }

    #[tokio::test]
    async fn old_format_finalizer_uses_the_scheduling_run_and_cannot_overwrite_a_rerun() {
        let (store, id) = store_recording("run-2").await;
        let input = old_format_input(&id);
        assert!(input.first_execution_run_id.is_none());

        // run-1 is an earlier chain: Temporal names run-1 as its own first run.
        let applied =
            finalize_status(&store, &input, Some("run-1"), || async { Some("run-1".to_string()) }).await.unwrap();
        assert!(!applied, "a finalizer scheduled by the earlier run must be fenced out");
        assert_eq!(store.get_by_id(&id, "org-a").await.unwrap().status, WorkflowStatus::Running);

        let applied = finalize_status(&store, &input, Some("run-2"), no_lookup).await.unwrap();
        assert!(applied);
        assert_eq!(store.get_by_id(&id, "org-a").await.unwrap().status, WorkflowStatus::Completed);
    }

    #[tokio::test]
    async fn old_format_finalizer_without_any_identity_writes_nothing() {
        let (store, id) = store_recording("run-1").await;
        let applied = finalize_status(&store, &old_format_input(&id), None, no_lookup).await.unwrap();
        assert!(!applied);
        assert_eq!(store.get_by_id(&id, "org-a").await.unwrap().status, WorkflowStatus::Running);
    }

    async fn no_lookup() -> Option<String> {
        panic!("no Temporal lookup expected here")
    }

    #[tokio::test]
    async fn old_format_finalizer_scheduled_by_a_continued_run_writes_the_status() {
        // Chain A -> B: the row records A, the finalizer was scheduled by B.
        let (store, id) = store_recording("run-a").await;
        let applied =
            finalize_status(&store, &old_format_input(&id), Some("run-b"), || async { Some("run-a".to_string()) })
                .await
                .unwrap();
        assert!(applied, "B belongs to the recorded chain A");
        assert_eq!(store.get_by_id(&id, "org-a").await.unwrap().status, WorkflowStatus::Completed);
    }

    #[tokio::test]
    async fn old_format_finalizer_of_another_chain_or_unresolved_writes_nothing() {
        let (store, id) = store_recording("run-a").await;
        let other_chain =
            finalize_status(&store, &old_format_input(&id), Some("run-y"), || async { Some("run-x".to_string()) })
                .await
                .unwrap();
        assert!(!other_chain, "a run of a different chain is fenced out");
        let unresolved =
            finalize_status(&store, &old_format_input(&id), Some("run-b"), || async { None }).await.unwrap();
        assert!(!unresolved, "no write when the chain cannot be established");
        assert_eq!(store.get_by_id(&id, "org-a").await.unwrap().status, WorkflowStatus::Running);
    }
}

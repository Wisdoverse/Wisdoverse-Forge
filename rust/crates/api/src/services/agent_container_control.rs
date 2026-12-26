//! Agent container control service.
//!
//! Owns the Docker-backed start/stop application flow for container CLI agents:
//! stale reference reconciliation, workspace directory preparation, runtime
//! credential injection, container metadata persistence, orchestration
//! participant updates, and best-effort NATS connection revocation.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use agentforge_core::{AgentId, AppConfig, AppError, AppResult, CliToolKind, RuntimeKind, TenantScope};
use agentforge_db::entities::Agent;
use agentforge_platform::{
    ContainerConfig, ContainerInfo, ContainerState, DockerClient, LocalImageIdentity, Mount, PlatformError,
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::domain::agent::{
    AgentContainerEnvInput, AgentContainerEnvPolicy, AgentContainerImageIdentity, AgentContainerImagePolicy,
    AgentContainerRuntimePolicy, AgentContainerStartOutcome, AgentContainerStopOutcome, ContainerAgent,
};
use crate::domain::context::{ContextFeature, ContextFeatureFlags};
use crate::domain::dependency_error::log_dependency_failure;
use crate::repositories::agent::AgentRepository;
use crate::repositories::orchestration::{OrchestrationTaskRepository, ParticipantRepository};
use crate::services::admin::PlatformAdminAuthority;
use crate::services::agent::AgentService;
use crate::services::agent_container_credentials::AgentContainerCredentialService;
use crate::services::agent_workspace::{
    AgentWorkspaceService, CONTAINER_WORKSPACE_ROOT, WorkspaceMountScope, ensure_agent_working_directory,
    ensure_shared_workspace_directory, host_path_for_container_cwd, resolve_agent_workspace_paths,
    workspace_root_from_env,
};
use crate::services::auth_callout::AuthCalloutService;
use crate::services::container_image_config::{
    capture_container_image_identity, configured_cli_images, configured_container_network, image_verification_failure,
    recorded_image_trust_is_acceptable,
};
use crate::services::orchestration::OrchestrationService;

pub(crate) struct AgentContainerControlSettings {
    pub(crate) workspace_root: String,
    pub(crate) container_network: String,
    pub(crate) nats_container_url: Option<String>,
    pub(crate) nats_agent_url: Option<String>,
    pub(crate) nats_url: Option<String>,
    pub(crate) container_server_url: Option<String>,
    pub(crate) codex_default_model: String,
    pub(crate) context_injection_enabled: bool,
    pub(crate) cli_images: HashMap<String, String>,
}

impl AgentContainerControlSettings {
    pub(crate) fn from_runtime(
        workspace_root: String,
        config: &AppConfig,
        context_features: ContextFeatureFlags,
    ) -> Self {
        Self {
            workspace_root,
            container_network: configured_container_network(),
            nats_container_url: config.nats_container_url.clone(),
            nats_agent_url: config.nats_agent_url.clone(),
            nats_url: config.nats_url.clone(),
            container_server_url: config.container_server_url.clone(),
            codex_default_model: config.codex_default_model.clone(),
            context_injection_enabled: context_features.enabled(ContextFeature::Injection),
            cli_images: configured_cli_images(),
        }
    }

    fn nats_base_url(&self) -> Option<String> {
        AgentContainerEnvPolicy::pick_container_nats_base_url(
            self.nats_container_url.as_deref(),
            self.nats_agent_url.as_deref(),
            self.nats_url.as_deref(),
        )
    }
}

pub(crate) struct AgentContainerControlService {
    pool: PgPool,
    agents: AgentService,
    orchestration: OrchestrationService,
    credentials: AgentContainerCredentialService,
    workspaces: AgentWorkspaceService,
    docker: Option<Arc<DockerClient>>,
    auth_callout: Option<Arc<AuthCalloutService>>,
    settings: AgentContainerControlSettings,
}

/// Proof that the caller owns the per-Agent lifecycle advisory lock. Only this
/// module can construct it, so Docker-mutating bodies cannot be called bare.
struct LifecycleGuard;

enum ContainerAdmissionError {
    Unavailable(AppError),
    Rejected(AppError),
}

impl From<PlatformError> for ContainerAdmissionError {
    fn from(error: PlatformError) -> Self {
        match error {
            PlatformError::SecurityViolation(_) => Self::Rejected(
                AgentContainerRuntimePolicy::lifecycle_action_refused(
                    "verify security for",
                    "container security requirements are not met",
                )
                .into(),
            ),
            _ => Self::inspection_unavailable(),
        }
    }
}

impl ContainerAdmissionError {
    fn inspection_unavailable() -> Self {
        Self::Unavailable(
            AgentContainerRuntimePolicy::lifecycle_action_refused(
                "verify security for",
                "security inspection is temporarily unavailable; try again",
            )
            .into(),
        )
    }

    fn image_verification(error: AppError) -> Self {
        // These safe codes come from the image policy and verifier boundary.
        // Other failures do not prove that the image violates the policy.
        match image_verification_failure(&error).0 {
            "image_signature_untrusted" | "image_registry_source_ambiguous" | "image_host_local_not_allowed" => {
                Self::Rejected(error)
            }
            _ => Self::Unavailable(error),
        }
    }

    fn should_quarantine(&self) -> bool {
        matches!(self, Self::Rejected(_))
    }

    fn into_app_error(self) -> AppError {
        match self {
            Self::Unavailable(error) | Self::Rejected(error) => error,
        }
    }
}

pub(crate) enum AgentContainerReplaceOutcome {
    Respawned,
    RespawnFailed(AppError),
    StillRunning,
    Unconfirmed,
    StopFailed(AppError),
}

/// One signature-verified immutable image identity captured while the caller
/// holds the tool-wide image mutation advisory lock. Every Agent in one roll
/// receives this exact content id; mutable tags are never resolved per Agent.
#[derive(Clone)]
pub(crate) struct VerifiedRollImage {
    tool: CliToolKind,
    configured_source: String,
    identity: LocalImageIdentity,
    evidence: AgentContainerImageIdentity,
}

impl AgentContainerControlService {
    pub(crate) fn from_runtime(
        pool: PgPool,
        config: &AppConfig,
        context_features: ContextFeatureFlags,
        encryption_key: Option<[u8; 32]>,
        docker: Option<Arc<DockerClient>>,
        auth_callout: Option<Arc<AuthCalloutService>>,
    ) -> Self {
        Self::new(
            pool.clone(),
            AgentRepository::new(pool.clone()),
            OrchestrationTaskRepository::new(pool.clone()),
            ParticipantRepository::new(pool.clone()),
            AgentContainerCredentialService::from_pool_and_app_config(pool.clone(), encryption_key, config),
            AgentWorkspaceService::from_pool(pool.clone()),
            docker,
            auth_callout,
            AgentContainerControlSettings::from_runtime(workspace_root_from_env(), config, context_features),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pool: PgPool,
        agents: AgentRepository,
        orchestration_tasks: OrchestrationTaskRepository,
        participants: ParticipantRepository,
        credentials: AgentContainerCredentialService,
        workspaces: AgentWorkspaceService,
        docker: Option<Arc<DockerClient>>,
        auth_callout: Option<Arc<AuthCalloutService>>,
        settings: AgentContainerControlSettings,
    ) -> Self {
        Self {
            pool,
            agents: AgentService::new(agents),
            orchestration: OrchestrationService::new(orchestration_tasks, participants),
            credentials,
            workspaces,
            docker,
            auth_callout,
            settings,
        }
    }

    pub(crate) async fn start(&self, scope: &TenantScope, agent_id: AgentId) -> AppResult<AgentContainerStartOutcome> {
        self.agents.authorize_action(scope, agent_id, "edit").await?;
        let Some((tx, guard)) = self.admit_idle_lifecycle(scope, agent_id).await? else {
            return Err(AgentContainerRuntimePolicy::lifecycle_blocked_by_active_work().into());
        };
        let result = self.start_locked(scope, agent_id, &guard).await;
        let outcome = finish_lifecycle(tx, result).await?;
        self.register_started_agent_participant_best_effort(scope, agent_id).await;
        Ok(outcome)
    }

    async fn start_locked(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        _guard: &LifecycleGuard,
    ) -> AppResult<AgentContainerStartOutcome> {
        let docker = self.docker.as_ref().ok_or_else(AgentContainerRuntimePolicy::control_docker_unavailable)?;
        // Typestate check: reject host_cli/api agents before any Docker I/O.
        let aggregate = self.agents.find_aggregate(scope, agent_id.as_uuid()).await?;
        let kind = aggregate.runtime_kind();
        ContainerAgent::try_from(aggregate).map_err(|r| {
            metrics::counter!(
                "agents_lifecycle_rejected_total",
                "runtime_kind" => kind.as_str(),
                "action" => "start"
            )
            .increment(1);
            r.into_app_error("Start")
        })?;
        // Load the full Agent entity for the data-rich container provisioning path.
        // AgentAggregate only carries identity columns; cli_tool/model/cwd/name
        // come from the full row.
        let agent = self.agents.get(scope, agent_id).await?;

        if let Some(container_id) = &agent.container_id {
            match docker.inspect_container(container_id).await {
                Ok(info)
                    if info.status == ContainerState::Running
                        && agent.hmac_secret.is_some()
                        && agent.nats_connect_password.is_some() =>
                {
                    if let Err(err) = self.ensure_container_admission(scope, &agent, container_id, &info).await {
                        if err.should_quarantine() {
                            self.quarantine_unverified_container(scope, agent_id, container_id).await;
                        }
                        return Err(err.into_app_error());
                    }
                    return Ok(AgentContainerStartOutcome::already_running(container_id));
                }
                Ok(info) => {
                    tracing::info!(
                        agent_id = %agent_id,
                        container_id = %container_id,
                        status = ?info.status,
                        "agent container is not running; replacing it"
                    );
                    remove_container_for_replacement(docker, container_id).await?;
                    if !self.agents.clear_container(scope, agent_id, container_id).await? {
                        return Err(AgentContainerRuntimePolicy::container_changed_during_lifecycle().into());
                    }
                    self.mark_participant_offline_best_effort(scope, agent_id).await;
                }
                Err(err) if err.is_not_found() => {
                    tracing::warn!(
                        agent_id = %agent_id,
                        container_id = %container_id,
                        "agent container reference is stale; creating a replacement"
                    );
                    log_dependency_failure("docker", "inspect stale agent container", &err);
                    if !self.agents.clear_container(scope, agent_id, container_id).await? {
                        return Err(AgentContainerRuntimePolicy::container_changed_during_lifecycle().into());
                    }
                    self.mark_participant_offline_best_effort(scope, agent_id).await;
                }
                Err(err) => {
                    return Err(AgentContainerRuntimePolicy::lifecycle_action_unavailable("inspect", err).into());
                }
            }
        }

        let image = AgentContainerImagePolicy::resolve_configured_for_start(
            agent.cli_tool.as_deref(),
            agent.model.as_deref(),
            &self.settings.cli_images,
        )?;
        let cli_tool = AgentContainerRuntimePolicy::cli_tool(agent.cli_tool.as_deref(), agent.model.as_deref())?;
        let identity = docker
            .local_image_identity(&image)
            .await
            .map_err(|err| AgentContainerRuntimePolicy::lifecycle_action_unavailable("inspect image for", err))?
            .ok_or_else(|| {
                AgentContainerRuntimePolicy::create_container_failed(
                    &image,
                    agent.cli_tool.as_deref(),
                    true,
                    "image not found",
                )
            })?;
        let image_evidence = capture_container_image_identity(cli_tool, &image, &identity).await?;
        let container_name = format!("agentforge-agent-{}", agent_id.as_uuid());
        let hmac_secret = Uuid::new_v4().to_string();
        let nats_connect_password = Uuid::new_v4().to_string();
        let workspace_paths = self.prepare_workspace(scope, &agent).await?;
        let workspace_host_path = workspace_paths.host_projects_root.to_string_lossy().into_owned();
        let nats_base_url = self.settings.nats_base_url();
        let mut env = AgentContainerEnvPolicy::build(AgentContainerEnvInput {
            agent_id: agent_id.as_uuid(),
            org_id: scope.org_id().as_uuid(),
            cli_tool: agent.cli_tool.as_deref(),
            cli_model: agent.model.as_deref(),
            codex_default_model: Some(self.settings.codex_default_model.as_str()),
            nats_base_url: nats_base_url.as_deref(),
            nats_connect_password: &nats_connect_password,
            container_server_url: self.settings.container_server_url.as_deref(),
            workspace_host_path: Some(&workspace_host_path),
            hmac_secret: &hmac_secret,
            context_injection_enabled: self.settings.context_injection_enabled,
        });
        let mut mounts: Vec<Mount> =
            vec![Mount { source: workspace_host_path, target: CONTAINER_WORKSPACE_ROOT.to_string(), read_only: false }];

        // Fail closed before Docker create or participant registration when
        // the selected Container CLI has no usable runtime credentials.
        self.credentials
            .inject_runtime_credentials(
                scope,
                agent_id.as_uuid(),
                agent.cli_tool.as_deref(),
                &container_name,
                &mut env,
                &mut mounts,
            )
            .await?;

        let mut labels = HashMap::from([
            ("agentforge.agent_id".to_string(), agent_id.as_uuid().to_string()),
            ("agentforge.org_id".to_string(), scope.org_id().as_uuid().to_string()),
            ("agentforge.image.source".to_string(), image_evidence.source.clone()),
            ("agentforge.image.id".to_string(), identity.id.clone()),
        ]);
        if let Some(digest) = &identity.manifest_digest {
            labels.insert("agentforge.image.digest".to_string(), digest.clone());
        }

        let config = ContainerConfig {
            // Create by immutable content id, never by the mutable configured
            // tag checked above. This closes the inspect -> re-tag -> create
            // race without a global Docker lock.
            image: identity.id.clone(),
            name: Some(container_name),
            working_dir: Some(workspace_paths.container_cwd),
            env,
            labels,
            resources: Default::default(),
            network: Some(self.settings.container_network.clone()),
            mounts,
            privileged: false,
            host_pid: false,
            tty: true,
            open_stdin: true,
            attach_stdin: true,
            attach_stdout: true,
            attach_stderr: true,
        };

        let container_id = docker.create_container(config).await.map_err(|err| {
            AgentContainerRuntimePolicy::create_container_failed(
                &image,
                agent.cli_tool.as_deref(),
                err.is_missing_image(),
                err,
            )
        })?;

        let created = docker.inspect_container(&container_id).await;
        if !matches!(&created, Ok(info) if info.image_id == identity.id) {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(
                    container_id = %container_id,
                    "failed to remove container after image identity verification failed"
                );
                log_dependency_failure("docker", "remove agent container after identity mismatch", cleanup_err);
            }
            match created {
                Ok(info) => tracing::error!(
                    container_id = %container_id,
                    expected_image_id = %identity.id,
                    actual_image_id = %info.image_id,
                    "created agent container image identity mismatch"
                ),
                Err(err) => {
                    tracing::error!(
                        container_id = %container_id,
                        expected_image_id = %identity.id,
                        "could not verify created agent container image identity"
                    );
                    log_dependency_failure("docker", "inspect created agent container", err);
                }
            }
            return Err(AgentContainerRuntimePolicy::image_identity_unavailable(&image).into());
        }

        let image_evidence = image_evidence.to_value()?;
        if let Err(err) = self
            .agents
            .set_container(scope, agent_id, &container_id, &hmac_secret, &nats_connect_password, &image_evidence)
            .await
        {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(container_id = %container_id, "failed to clean up container after DB persist failure");
                log_dependency_failure("docker", "remove agent container after DB persist failure", cleanup_err);
            }
            return Err(err);
        }

        if let Err(err) = docker.start_container(&container_id).await {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(container_id = %container_id, "failed to clean up container after start failure");
                log_dependency_failure("docker", "remove agent container after start failure", cleanup_err);
            }
            match self.agents.clear_container(scope, agent_id, &container_id).await {
                Ok(true) => {}
                Ok(false) => tracing::info!(
                    agent_id = %agent_id,
                    container_id = %container_id,
                    "container metadata already changed after start failure"
                ),
                Err(clear_err) => tracing::warn!(
                    error = ?clear_err,
                    agent_id = %agent_id,
                    "failed to clear container metadata after start failure"
                ),
            }
            return Err(AgentContainerRuntimePolicy::start_container_failed(err).into());
        }

        Ok(AgentContainerStartOutcome::started(container_id))
    }

    pub(crate) async fn stop(&self, scope: &TenantScope, agent_id: AgentId) -> AppResult<()> {
        match self.stop_with_outcome(scope, agent_id).await? {
            AgentContainerStopOutcome::Stopped => Ok(()),
            AgentContainerStopOutcome::StillRunning => {
                Err(AgentContainerRuntimePolicy::container_still_running_after_stop().into())
            }
            AgentContainerStopOutcome::Unconfirmed => {
                Err(AgentContainerRuntimePolicy::stop_post_condition_unverified().into())
            }
        }
    }

    /// Atomically stop and recreate an idle Agent while holding the same
    /// lifecycle lock used by task admission. `None` means work became active
    /// before the lock was acquired.
    pub(crate) async fn replace_if_idle(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
    ) -> AppResult<Option<AgentContainerReplaceOutcome>> {
        self.agents.authorize_action(scope, agent_id, "edit").await?;
        let Some((tx, guard)) = self.admit_idle_lifecycle(scope, agent_id).await? else {
            return Ok(None);
        };
        let outcome = match self.stop_with_outcome_locked(scope, agent_id, &guard).await {
            Ok(AgentContainerStopOutcome::Stopped) => match self.start_locked(scope, agent_id, &guard).await {
                Ok(_) => AgentContainerReplaceOutcome::Respawned,
                Err(err) => AgentContainerReplaceOutcome::RespawnFailed(err),
            },
            Ok(AgentContainerStopOutcome::StillRunning) => AgentContainerReplaceOutcome::StillRunning,
            Ok(AgentContainerStopOutcome::Unconfirmed) => AgentContainerReplaceOutcome::Unconfirmed,
            Err(err) => AgentContainerReplaceOutcome::StopFailed(err),
        };
        tx.commit().await?;
        if matches!(outcome, AgentContainerReplaceOutcome::Respawned) {
            self.register_started_agent_participant_best_effort(scope, agent_id).await;
        }
        Ok(Some(outcome))
    }

    /// Resolve and verify the roll target exactly once while the caller holds
    /// the tool-wide image mutation advisory lock.
    pub(crate) async fn snapshot_verified_roll_image(
        &self,
        _authority: &PlatformAdminAuthority,
        tool: CliToolKind,
    ) -> AppResult<VerifiedRollImage> {
        let docker = self.docker.as_ref().ok_or_else(AgentContainerRuntimePolicy::control_docker_unavailable)?;
        let configured_source = AgentContainerImagePolicy::resolve_configured_for_start(
            Some(tool.as_str()),
            None,
            &self.settings.cli_images,
        )?;
        let identity = docker
            .local_image_identity(&configured_source)
            .await
            .map_err(|err| AgentContainerRuntimePolicy::lifecycle_action_unavailable("inspect image for", err))?
            .ok_or_else(|| {
                AgentContainerRuntimePolicy::create_container_failed(
                    &configured_source,
                    Some(tool.as_str()),
                    true,
                    "image not found",
                )
            })?;
        let evidence = capture_container_image_identity(tool, &configured_source, &identity).await?;
        Ok(VerifiedRollImage { tool, configured_source, identity, evidence })
    }

    /// Sealed cross-tenant roll primitive. The platform-admin proof is required
    /// by the type system; the authoritative Agent is re-read only after its
    /// lifecycle lock is held, and no caller-fabricated TenantScope is used.
    pub(crate) async fn replace_if_idle_as_platform_admin(
        &self,
        authority: &PlatformAdminAuthority,
        agent_id: AgentId,
        image: &VerifiedRollImage,
    ) -> AppResult<Option<AgentContainerReplaceOutcome>> {
        let mut tx = self.pool.begin().await?;
        agentforge_db::lock_agent_lifecycle_in_tx(&mut tx, agent_id.as_uuid()).await?;
        let agent = AgentRepository::find_by_id_as_platform_admin_in_tx(&mut tx, agent_id).await?;
        if agent.runtime_kind != RuntimeKind::Container
            || AgentContainerRuntimePolicy::cli_tool(agent.cli_tool.as_deref(), agent.model.as_deref())? != image.tool
        {
            tx.commit().await?;
            return Err(AgentContainerRuntimePolicy::roll_target_changed().into());
        }
        let idle = agentforge_db::agent_work_admission_is_idle_in_tx(
            &mut tx,
            agent.organization_id.as_uuid(),
            agent_id.as_uuid(),
        )
        .await?
        .unwrap_or(false);
        if !idle {
            tx.commit().await?;
            return Ok(None);
        }

        let Some(expected_container_id) = agent.container_id.as_deref() else {
            tx.commit().await?;
            return Err(AgentContainerRuntimePolicy::container_changed_during_lifecycle().into());
        };
        let guard = LifecycleGuard;
        let outcome = match self.stop_and_remove_container_locked(agent_id, expected_container_id, &guard).await {
            Ok(AgentContainerStopOutcome::Stopped) => {
                if !AgentRepository::clear_container_as_platform_admin_in_tx(
                    &mut tx,
                    agent_id,
                    agent.organization_id.as_uuid(),
                    expected_container_id,
                )
                .await?
                {
                    AgentContainerReplaceOutcome::StopFailed(
                        AgentContainerRuntimePolicy::container_changed_during_lifecycle().into(),
                    )
                } else {
                    // Revoke the old generation before the replacement sidecar
                    // can authenticate with its newly rotated credentials.
                    self.revoke_agent_connection(agent_id.as_uuid()).await;
                    match self.start_stopped_as_platform_admin_locked(&mut tx, authority, &agent, image, &guard).await {
                        Ok(_) => AgentContainerReplaceOutcome::Respawned,
                        Err(err) => AgentContainerReplaceOutcome::RespawnFailed(err),
                    }
                }
            }
            Ok(AgentContainerStopOutcome::StillRunning) => AgentContainerReplaceOutcome::StillRunning,
            Ok(AgentContainerStopOutcome::Unconfirmed) => AgentContainerReplaceOutcome::Unconfirmed,
            Err(err) => AgentContainerReplaceOutcome::StopFailed(err),
        };

        // A failed respawn intentionally commits the confirmed stop/clear so
        // operators see a truthful stopped Agent instead of a stale container.
        tx.commit().await?;
        Ok(Some(outcome))
    }

    async fn start_stopped_as_platform_admin_locked(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        authority: &PlatformAdminAuthority,
        agent: &Agent,
        image: &VerifiedRollImage,
        _guard: &LifecycleGuard,
    ) -> AppResult<AgentContainerStartOutcome> {
        let docker = self.docker.as_ref().ok_or_else(AgentContainerRuntimePolicy::control_docker_unavailable)?;
        let agent_id = agent.id;
        let container_name = format!("agentforge-agent-{}", agent_id.as_uuid());
        let hmac_secret = Uuid::new_v4().to_string();
        let nats_connect_password = Uuid::new_v4().to_string();
        let workspace_paths = self.prepare_workspace_for_agent(agent.organization_id.as_uuid(), agent).await?;
        let workspace_host_path = workspace_paths.host_projects_root.to_string_lossy().into_owned();
        let nats_base_url = self.settings.nats_base_url();
        let mut env = AgentContainerEnvPolicy::build(AgentContainerEnvInput {
            agent_id: agent_id.as_uuid(),
            org_id: agent.organization_id.as_uuid(),
            cli_tool: agent.cli_tool.as_deref(),
            cli_model: agent.model.as_deref(),
            codex_default_model: Some(self.settings.codex_default_model.as_str()),
            nats_base_url: nats_base_url.as_deref(),
            nats_connect_password: &nats_connect_password,
            container_server_url: self.settings.container_server_url.as_deref(),
            workspace_host_path: Some(&workspace_host_path),
            hmac_secret: &hmac_secret,
            context_injection_enabled: self.settings.context_injection_enabled,
        });
        let mut mounts =
            vec![Mount { source: workspace_host_path, target: CONTAINER_WORKSPACE_ROOT.to_string(), read_only: false }];
        self.credentials
            .inject_runtime_credentials_as_platform_admin(authority, agent, &container_name, &mut env, &mut mounts)
            .await?;

        let mut labels = HashMap::from([
            ("agentforge.agent_id".to_string(), agent_id.as_uuid().to_string()),
            ("agentforge.org_id".to_string(), agent.organization_id.as_uuid().to_string()),
            ("agentforge.image.source".to_string(), image.evidence.source.clone()),
            ("agentforge.image.id".to_string(), image.identity.id.clone()),
        ]);
        if let Some(digest) = &image.identity.manifest_digest {
            labels.insert("agentforge.image.digest".to_string(), digest.clone());
        }
        let config = ContainerConfig {
            image: image.identity.id.clone(),
            name: Some(container_name),
            working_dir: Some(workspace_paths.container_cwd),
            env,
            labels,
            resources: Default::default(),
            network: Some(self.settings.container_network.clone()),
            mounts,
            privileged: false,
            host_pid: false,
            tty: true,
            open_stdin: true,
            attach_stdin: true,
            attach_stdout: true,
            attach_stderr: true,
        };
        let container_id = docker.create_container(config).await.map_err(|err| {
            AgentContainerRuntimePolicy::create_container_failed(
                &image.configured_source,
                agent.cli_tool.as_deref(),
                err.is_missing_image(),
                err,
            )
        })?;
        let created = docker.inspect_container(&container_id).await;
        if !matches!(&created, Ok(info) if info.image_id == image.identity.id) {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(%container_id, "failed to remove roll container after image identity mismatch");
                log_dependency_failure("docker", "remove roll container after identity mismatch", cleanup_err);
            }
            return Err(AgentContainerRuntimePolicy::image_identity_unavailable(&image.configured_source).into());
        }
        let evidence = image.evidence.to_value()?;
        if !AgentRepository::set_container_as_platform_admin_in_tx(
            tx,
            agent_id,
            agent.organization_id.as_uuid(),
            &container_id,
            &hmac_secret,
            &nats_connect_password,
            &evidence,
        )
        .await?
        {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(%container_id, "failed to clean up roll container after DB CAS failure");
                log_dependency_failure("docker", "remove roll container after DB CAS failure", cleanup_err);
            }
            return Err(AgentContainerRuntimePolicy::container_changed_during_lifecycle().into());
        }
        if let Err(err) = docker.start_container(&container_id).await {
            if let Err(cleanup_err) = docker.remove_container(&container_id, true).await {
                tracing::warn!(%container_id, "failed to clean up roll container after start failure");
                log_dependency_failure("docker", "remove roll container after start failure", cleanup_err);
            }
            let _ = AgentRepository::clear_container_as_platform_admin_in_tx(
                tx,
                agent_id,
                agent.organization_id.as_uuid(),
                &container_id,
            )
            .await;
            return Err(AgentContainerRuntimePolicy::start_container_failed(err).into());
        }
        Ok(AgentContainerStartOutcome::started(container_id))
    }

    pub(crate) async fn replace(&self, scope: &TenantScope, agent_id: AgentId) -> AppResult<()> {
        match self.replace_if_idle(scope, agent_id).await? {
            None => Err(AgentContainerRuntimePolicy::lifecycle_blocked_by_active_work().into()),
            Some(AgentContainerReplaceOutcome::Respawned) => Ok(()),
            Some(AgentContainerReplaceOutcome::RespawnFailed(err) | AgentContainerReplaceOutcome::StopFailed(err)) => {
                Err(err)
            }
            Some(AgentContainerReplaceOutcome::StillRunning) => {
                Err(AgentContainerRuntimePolicy::container_still_running_after_stop().into())
            }
            Some(AgentContainerReplaceOutcome::Unconfirmed) => {
                Err(AgentContainerRuntimePolicy::stop_post_condition_unverified().into())
            }
        }
    }

    /// Stop and remove an agent's container, idempotently and with a verified
    /// post-condition, then reconcile the DB row to match reality.
    ///
    /// FAANG-grade rollout safety: the previous implementation chained
    /// `stop_container` → `remove_container` → `clear_container` with `?`, so
    /// the first error aborted and left `agents.container_id` advertising a
    /// container that might be gone, half-removed, or still running. Here each
    /// Docker mutation is idempotent (a `NotFound`/404 means the desired
    /// post-condition — the container's absence — already holds), each gets one
    /// bounded retry to absorb transient daemon hiccups, and a final `inspect`
    /// confirms the real state. The DB row is cleared whenever the container is
    /// confirmed absent (including "already gone"); it is left untouched only
    /// when the container is confirmed still running or its state is
    /// unverifiable, in which case the reconcile backstop converges it later.
    pub(crate) async fn stop_with_outcome(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
    ) -> AppResult<AgentContainerStopOutcome> {
        self.agents.authorize_action(scope, agent_id, "edit").await?;
        let Some((tx, guard)) = self.admit_idle_lifecycle(scope, agent_id).await? else {
            return Err(AgentContainerRuntimePolicy::lifecycle_blocked_by_active_work().into());
        };
        let result = self.stop_with_outcome_locked(scope, agent_id, &guard).await;
        finish_lifecycle(tx, result).await
    }

    async fn stop_with_outcome_locked(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        guard: &LifecycleGuard,
    ) -> AppResult<AgentContainerStopOutcome> {
        let aggregate = self.agents.find_aggregate(scope, agent_id.as_uuid()).await?;
        let kind = aggregate.runtime_kind();
        let container = ContainerAgent::try_from(aggregate).map_err(|r| {
            metrics::counter!(
                "agents_lifecycle_rejected_total",
                "runtime_kind" => kind.as_str(),
                "action" => "stop"
            )
            .increment(1);
            r.into_app_error("Stop")
        })?;
        let inner = container.inner();

        // No container reference: nothing to stop. The row is already in the
        // desired post-condition; only converge the external side effects.
        let Some(container_id) = inner.container_id.as_deref() else {
            self.mark_participant_offline_best_effort(scope, agent_id).await;
            self.revoke_agent_connection(agent_id.as_uuid()).await;
            return Ok(AgentContainerStopOutcome::Stopped);
        };
        let outcome = self.stop_and_remove_container_locked(agent_id, container_id, guard).await?;

        // Step 4: reconcile the DB only when the container is confirmed absent.
        if outcome == AgentContainerStopOutcome::Stopped {
            self.reconcile_stopped_agent(scope, agent_id, container_id).await?;
        }
        Ok(outcome)
    }

    async fn stop_and_remove_container_locked(
        &self,
        agent_id: AgentId,
        container_id: &str,
        _guard: &LifecycleGuard,
    ) -> AppResult<AgentContainerStopOutcome> {
        let docker = self.docker.as_ref().ok_or_else(AgentContainerRuntimePolicy::control_docker_unavailable)?;
        idempotent_container_op(|| docker.stop_container(container_id, 30)).await;
        let container_name = format!("agentforge-agent-{}", agent_id.as_uuid());
        self.credentials.cleanup_oauth_mount_best_effort(agent_id.as_uuid(), &container_name).await;
        idempotent_container_op(|| docker.remove_container(container_id, true)).await;

        Ok(match docker.inspect_container(container_id).await {
            Err(err) if err.is_not_found() => AgentContainerStopOutcome::Stopped,
            Ok(info) => {
                tracing::warn!(
                    agent_id = %agent_id,
                    container_id,
                    status = ?info.status,
                    "agent container still present after stop+remove; leaving DB row for reconciliation"
                );
                AgentContainerStopOutcome::StillRunning
            }
            Err(err) => {
                tracing::warn!(
                    agent_id = %agent_id,
                    container_id,
                    "could not verify agent container stopped; leaving DB row for reconciliation"
                );
                log_dependency_failure("docker", "inspect agent container after stop", &err);
                AgentContainerStopOutcome::Unconfirmed
            }
        })
    }

    /// Reconcile backstop primitive: if `container_id` is absent from Docker,
    /// clear the agent's stale reference and mark it offline; returns `true` when
    /// it reconciled. A still-present container, an inspect error (transient
    /// daemon issue — try again next sweep), or no Docker runtime all leave the
    /// row untouched and return `false`. This converges rows left behind by an
    /// `Unconfirmed`/`StillRunning` stop once the container actually goes away.
    pub(crate) async fn reconcile_agent_if_container_absent(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        container_id: &str,
    ) -> AppResult<bool> {
        let mut tx = self.pool.begin().await?;
        agentforge_db::lock_agent_lifecycle_in_tx(&mut tx, agent_id.as_uuid()).await?;
        let guard = LifecycleGuard;
        let result =
            self.reconcile_agent_if_container_absent_locked(&mut tx, scope, agent_id, container_id, &guard).await;
        finish_lifecycle(tx, result).await
    }

    async fn reconcile_agent_if_container_absent_locked(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &TenantScope,
        agent_id: AgentId,
        container_id: &str,
        _guard: &LifecycleGuard,
    ) -> AppResult<bool> {
        let Some(docker) = self.docker.as_ref() else { return Ok(false) };
        match docker.inspect_container(container_id).await {
            Err(err) if err.is_not_found() => {
                let reconciled = self.reconcile_stopped_agent(scope, agent_id, container_id).await?;
                if !reconciled {
                    return Ok(false);
                }
                tracing::info!(
                    agent_id = %agent_id,
                    container_id = %container_id,
                    "reconcile: cleared stale container reference for a vanished container"
                );
                Ok(true)
            }
            Ok(info) => {
                let agent = self.agents.get(scope, agent_id).await?;
                match self.ensure_container_admission(scope, &agent, container_id, &info).await {
                    Ok(updated) => Ok(updated),
                    Err(err) => {
                        if err.should_quarantine() {
                            OrchestrationTaskRepository::invalidate_active_work_for_quarantine_in_tx(
                                tx, scope, agent_id,
                            )
                            .await?;
                            self.quarantine_unverified_container(scope, agent_id, container_id).await;
                        }
                        Err(err.into_app_error())
                    }
                }
            }
            Err(err) => {
                // Docker text goes only through the redacted helper (warn level) (#1323).
                log_dependency_failure("docker", "reconcile: inspect agent container", &err);
                tracing::debug!(
                    agent_id = %agent_id,
                    container_id = %container_id,
                    "reconcile: inspect failed; leaving reference for the next sweep"
                );
                Ok(false)
            }
        }
    }

    /// Drive the DB + side-effect cleanup for an agent whose container is gone:
    /// clear the container reference, mark the participant offline, and revoke
    /// the agent's connection. Idempotent — safe to call from both the stop path
    /// and the reconcile backstop.
    async fn reconcile_stopped_agent(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        expected_container_id: &str,
    ) -> AppResult<bool> {
        if !self.agents.clear_container(scope, agent_id, expected_container_id).await? {
            return Ok(false);
        }
        self.mark_participant_offline_best_effort(scope, agent_id).await;
        self.revoke_agent_connection(agent_id.as_uuid()).await;
        Ok(true)
    }

    async fn ensure_container_admission(
        &self,
        scope: &TenantScope,
        agent: &Agent,
        expected_container_id: &str,
        container: &ContainerInfo,
    ) -> Result<bool, ContainerAdmissionError> {
        if agent.container_id.as_deref() != Some(expected_container_id) {
            return Ok(false);
        }
        let docker = self.docker.as_ref().ok_or_else(ContainerAdmissionError::inspection_unavailable)?;
        docker.validate_container_security(expected_container_id).await.map_err(ContainerAdmissionError::from)?;
        self.ensure_container_image_identity(scope, agent, expected_container_id, container).await
    }

    async fn ensure_container_image_identity(
        &self,
        scope: &TenantScope,
        agent: &Agent,
        expected_container_id: &str,
        container: &ContainerInfo,
    ) -> Result<bool, ContainerAdmissionError> {
        if agent.container_id.as_deref() != Some(expected_container_id) {
            return Ok(false);
        }
        let cli_tool = AgentContainerRuntimePolicy::cli_tool(agent.cli_tool.as_deref(), agent.model.as_deref())
            .map_err(ContainerAdmissionError::Rejected)?;
        let recorded_identity = agent.container_image_identity.as_ref();
        let recorded_image_matches =
            recorded_identity.and_then(|identity| identity.get("imageId")).and_then(serde_json::Value::as_str)
                == Some(container.image_id.as_str());
        let recorded_trust =
            recorded_identity.and_then(|identity| identity.get("trust")).and_then(serde_json::Value::as_str);
        if recorded_image_matches && recorded_image_trust_is_acceptable(cli_tool, recorded_trust) {
            return Ok(false);
        }

        let docker = self.docker.as_ref().ok_or_else(ContainerAdmissionError::inspection_unavailable)?;
        let configured_image = AgentContainerImagePolicy::resolve_configured_for_start(
            agent.cli_tool.as_deref(),
            agent.model.as_deref(),
            &self.settings.cli_images,
        )
        .map_err(ContainerAdmissionError::Rejected)?;
        let identity = docker
            .local_image_identity_for_source(&container.image_id, &configured_image)
            .await
            .map_err(|_| ContainerAdmissionError::inspection_unavailable())?
            .ok_or_else(|| {
                ContainerAdmissionError::Rejected(
                    AgentContainerRuntimePolicy::image_identity_unavailable(&configured_image).into(),
                )
            })?;
        if identity.id != container.image_id {
            return Err(ContainerAdmissionError::Rejected(
                AgentContainerRuntimePolicy::image_identity_unavailable(&configured_image).into(),
            ));
        }
        let evidence = capture_container_image_identity(cli_tool, &configured_image, &identity)
            .await
            .map_err(ContainerAdmissionError::image_verification)?;
        let evidence = evidence.to_value().map_err(|_| ContainerAdmissionError::inspection_unavailable())?;
        self.agents
            .set_container_image_identity(scope, agent.id, expected_container_id, &evidence)
            .await
            .map_err(|_| ContainerAdmissionError::inspection_unavailable())
    }

    async fn quarantine_unverified_container(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        expected_container_id: &str,
    ) {
        let Some(docker) = self.docker.as_ref() else { return };
        idempotent_container_op(|| docker.stop_container(expected_container_id, 30)).await;
        idempotent_container_op(|| docker.remove_container(expected_container_id, true)).await;

        if docker.inspect_container(expected_container_id).await.is_err_and(|err| err.is_not_found()) {
            if let Err(err) = self.reconcile_stopped_agent(scope, agent_id, expected_container_id).await {
                tracing::error!(error = ?err, %agent_id, "failed to clear quarantined Agent container metadata");
            }
            return;
        }

        match self.agents.quarantine_container(scope, agent_id, expected_container_id).await {
            Ok(true) => {
                self.mark_participant_offline_best_effort(scope, agent_id).await;
                self.revoke_agent_connection(agent_id.as_uuid()).await;
            }
            Ok(false) => {}
            Err(err) => tracing::error!(error = ?err, %agent_id, "failed to revoke unverified Agent container"),
        }
    }

    /// Stop a container Agent before deleting its row, while preserving the
    /// same no-active-work admission used by every other lifecycle mutation.
    pub(crate) async fn delete(&self, scope: &TenantScope, agent_id: AgentId) -> AppResult<()> {
        // Authorize before any Docker side effect.
        self.agents.require_owner(scope, agent_id).await?;
        let Some((tx, guard)) = self.admit_idle_lifecycle(scope, agent_id).await? else {
            return Err(AgentContainerRuntimePolicy::lifecycle_blocked_by_active_work().into());
        };
        let runtime_kind = self.agents.find_aggregate(scope, agent_id.as_uuid()).await?.runtime_kind();
        let result = if runtime_kind == RuntimeKind::Container {
            match self.stop_with_outcome_locked(scope, agent_id, &guard).await? {
                AgentContainerStopOutcome::Stopped => self.agents.delete(scope, agent_id).await,
                AgentContainerStopOutcome::StillRunning => {
                    Err(AgentContainerRuntimePolicy::container_still_running_after_stop().into())
                }
                AgentContainerStopOutcome::Unconfirmed => {
                    Err(AgentContainerRuntimePolicy::stop_post_condition_unverified().into())
                }
            }
        } else {
            self.agents.delete(scope, agent_id).await
        };
        let result = finish_lifecycle(tx, result).await;
        if result.is_ok() && runtime_kind != RuntimeKind::Container {
            self.revoke_agent_connection(agent_id.as_uuid()).await;
        }
        result
    }

    /// Cross-tenant deletion primitive for the already-authorized platform
    /// admin route. It never fabricates a tenant scope: the authoritative Agent
    /// row is re-read only after the lifecycle lock is held.
    pub(crate) async fn delete_as_platform_admin(
        &self,
        _authority: &PlatformAdminAuthority,
        agent_id: AgentId,
    ) -> AppResult<()> {
        let mut tx = self.pool.begin().await?;
        agentforge_db::lock_agent_lifecycle_in_tx(&mut tx, agent_id.as_uuid()).await?;
        let agent = AgentRepository::find_by_id_as_platform_admin_in_tx(&mut tx, agent_id).await?;
        let idle = agentforge_db::agent_work_admission_is_idle_in_tx(
            &mut tx,
            agent.organization_id.as_uuid(),
            agent_id.as_uuid(),
        )
        .await?
        .unwrap_or(false);
        if !idle {
            tx.commit().await?;
            return Err(AgentContainerRuntimePolicy::lifecycle_blocked_by_active_work().into());
        }

        let guard = LifecycleGuard;
        let expected_container_id = agent.container_id.clone();
        let result: AppResult<()> = async {
            if let Some(container_id) = expected_container_id.as_deref() {
                match self.stop_and_remove_container_locked(agent_id, container_id, &guard).await? {
                    AgentContainerStopOutcome::Stopped => {}
                    AgentContainerStopOutcome::StillRunning => {
                        return Err(AgentContainerRuntimePolicy::container_still_running_after_stop().into());
                    }
                    AgentContainerStopOutcome::Unconfirmed => {
                        return Err(AgentContainerRuntimePolicy::stop_post_condition_unverified().into());
                    }
                }
            }
            if !AgentRepository::delete_as_platform_admin_in_tx(&mut tx, agent_id, expected_container_id.as_deref())
                .await?
            {
                return Err(AgentContainerRuntimePolicy::container_changed_during_lifecycle().into());
            }
            Ok(())
        }
        .await;
        let result = finish_lifecycle(tx, result).await;
        if result.is_ok() {
            self.revoke_agent_connection(agent_id.as_uuid()).await;
        }
        result
    }

    async fn admit_idle_lifecycle(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
    ) -> AppResult<Option<(Transaction<'_, Postgres>, LifecycleGuard)>> {
        let mut tx = self.pool.begin().await?;
        agentforge_db::lock_agent_lifecycle_in_tx(&mut tx, agent_id.as_uuid()).await?;
        if !AgentRepository::lifecycle_is_idle_in_tx(&mut tx, scope, agent_id).await? {
            tx.commit().await?;
            return Ok(None);
        }
        Ok(Some((tx, LifecycleGuard)))
    }

    async fn prepare_workspace(
        &self,
        scope: &TenantScope,
        agent: &Agent,
    ) -> AppResult<crate::services::agent_workspace::AgentWorkspacePaths> {
        self.prepare_workspace_for_agent(scope.org_id().as_uuid(), agent).await
    }

    async fn prepare_workspace_for_agent(
        &self,
        organization_id: Uuid,
        agent: &Agent,
    ) -> AppResult<crate::services::agent_workspace::AgentWorkspacePaths> {
        let workspace_scope =
            WorkspaceMountScope { org_id: organization_id, workspace_id: agent.workspace_id.as_uuid() };
        self.workspaces.ensure_workspace_belongs_to_org(workspace_scope.org_id, workspace_scope.workspace_id).await?;
        let workspace_paths =
            resolve_agent_workspace_paths(&self.settings.workspace_root, workspace_scope, agent.cwd.as_deref())?;
        let workspace_root = Path::new(&self.settings.workspace_root);
        ensure_shared_workspace_directory(workspace_root, &workspace_paths.host_projects_root).map_err(|err| {
            AgentContainerRuntimePolicy::prepare_workspace_failed(workspace_paths.host_projects_root.display(), err)
        })?;
        let container_cwd_host_path =
            host_path_for_container_cwd(&workspace_paths.host_projects_root, &workspace_paths.container_cwd)?;
        ensure_agent_working_directory(workspace_root, &container_cwd_host_path).map_err(|err| {
            AgentContainerRuntimePolicy::prepare_working_directory_failed(container_cwd_host_path.display(), err)
        })?;
        Ok(workspace_paths)
    }

    async fn mark_participant_offline_best_effort(&self, scope: &TenantScope, agent_id: AgentId) {
        if let Err(err) = self.orchestration.mark_participant_offline(scope, agent_id).await {
            tracing::warn!(error = ?err, %agent_id, "failed to mark participant offline");
        }
    }

    async fn register_started_agent_participant_best_effort(&self, scope: &TenantScope, agent_id: AgentId) {
        let agent = match self.agents.get(scope, agent_id).await {
            Ok(agent) => agent,
            Err(err) => {
                tracing::warn!(error = ?err, %agent_id, "started Agent before post-commit participant lookup completed");
                return;
            }
        };
        if let Err(err) = self.register_started_agent_participant(scope, &agent).await {
            tracing::warn!(
                error = ?err,
                agent_id = %agent.id,
                "started agent container before participant registration completed"
            );
        }
    }

    async fn register_started_agent_participant(&self, scope: &TenantScope, agent: &Agent) -> AppResult<()> {
        let fallback_name = format!("agent-{}", &agent.id.as_uuid().to_string()[..8]);
        let name =
            agent.name.as_deref().map(str::trim).filter(|name| !name.is_empty()).unwrap_or(fallback_name.as_str());
        let capabilities: Vec<String> = agent.cli_tool.clone().into_iter().collect();

        self.orchestration.register_participant(scope, agent.id, name, &capabilities).await?;
        self.orchestration.participant_heartbeat(scope, agent.id).await?;
        Ok(())
    }

    async fn revoke_agent_connection(&self, agent_id: Uuid) {
        match self.auth_callout.as_ref() {
            Some(callout) => callout.revoke(agent_id).await,
            None => tracing::info!(
                %agent_id,
                "stop_agent: auth callout disabled — revocation falls back to JWT TTL (dev profile or NATS unconfigured)"
            ),
        }
    }
}

async fn finish_lifecycle<T>(tx: Transaction<'_, Postgres>, result: AppResult<T>) -> AppResult<T> {
    match (tx.commit().await, result) {
        (Ok(()), result) => result,
        (Err(commit_err), Ok(_)) => Err(commit_err.into()),
        (Err(commit_err), Err(operation_err)) => {
            tracing::warn!(error = %commit_err, "failed to release Agent lifecycle transaction after operation error");
            Err(operation_err)
        }
    }
}

/// Run an idempotent Docker container mutation whose desired post-condition is
/// "the container is absent". A `NotFound`/404 is treated as success (the
/// post-condition already holds), and a transient daemon error gets one bounded
/// retry after a short backoff. Errors are intentionally not propagated: the
/// caller verifies the real state with a follow-up `inspect`, so a swallowed
/// error here cannot mask an unconverged state — it only avoids aborting the
/// stop sequence midway (the original non-atomic bug).
async fn idempotent_container_op<F, Fut>(mut op: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), agentforge_platform::PlatformError>>,
{
    match op().await {
        Ok(()) => {}
        Err(err) if err.is_not_found() => {}
        Err(first) => {
            tracing::warn!("transient docker error during stop; retrying once");
            log_dependency_failure("docker", "stop or remove agent container", &first);
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            match op().await {
                Ok(()) => {}
                Err(err) if err.is_not_found() => {}
                Err(second) => {
                    tracing::warn!(
                        "docker op still failing after retry; the post-condition inspect decides the outcome"
                    );
                    log_dependency_failure("docker", "stop or remove agent container (retry)", &second);
                }
            }
        }
    }
}

async fn remove_container_for_replacement(docker: &DockerClient, container_id: &str) -> AppResult<()> {
    idempotent_container_op(|| docker.stop_container(container_id, 30)).await;
    idempotent_container_op(|| docker.remove_container(container_id, true)).await;
    match docker.inspect_container(container_id).await {
        Err(err) if err.is_not_found() => Ok(()),
        Ok(_) => Err(AgentContainerRuntimePolicy::container_still_running_after_stop().into()),
        Err(err) => Err(AgentContainerRuntimePolicy::lifecycle_action_unavailable("confirm removal of", err).into()),
    }
}

#[cfg(test)]
mod tests {
    use sqlx::Acquire;

    use super::*;

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_idempotency_dedup_verified_stop_converges(pool: PgPool) {
        use crate::test_support::{seed_cli_agent, seed_provider_agent, test_app_config};
        use bollard::{API_DEFAULT_VERSION, Docker};
        use httpmock::Method::{DELETE, GET, POST};
        use httpmock::MockServer;

        let owner = seed_provider_agent(&pool, "openai", "gpt-4o").await;
        let oauth = tempfile::tempdir().unwrap();
        let mut config = test_app_config("postgres://localhost/agentforge_test");
        config.oauth_mount_dir = Some(oauth.path().to_str().unwrap().to_owned());
        let server = MockServer::start_async().await;
        let docker =
            DockerClient::from_bollard(Docker::connect_with_http(&server.base_url(), 5, API_DEFAULT_VERSION).unwrap());
        let service = AgentContainerControlService::from_runtime(
            pool.clone(),
            &config,
            ContextFeatureFlags::default(),
            None,
            Some(Arc::new(docker)),
            None,
        );

        for (operation_status, inspect_status, cleared) in
            [(404, 404, true), (204, 404, true), (204, 503, false), (204, 200, false)]
        {
            let case = format!("stop/remove={operation_status}, inspect={inspect_status}");
            let id = seed_cli_agent(&pool, owner.org_id.as_uuid(), owner.user_id.as_uuid(), "claude").await;
            let container = format!("stop-fixture-{}", id.as_uuid());
            sqlx::query("UPDATE agents SET container_id = $1 WHERE id = $2")
                .bind(&container)
                .bind(id.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
            let read_row = || {
                sqlx::query_as::<_, (Option<String>, String)>(
                    "SELECT container_id, status::text FROM agents WHERE id = $1",
                )
                .bind(id.as_uuid())
                .fetch_one(&pool)
            };
            let original = read_row().await.unwrap();

            let mut calls = Vec::new();
            for (method, suffix, status) in
                [(POST, "/stop", operation_status), (DELETE, "", operation_status), (GET, "/json", inspect_status)]
            {
                let path = format!(r"/containers/{container}{suffix}$");
                let body = match status {
                    204 => "",
                    200 => r#"{"State":{"Status":"running","Running":true}}"#,
                    _ => r#"{"message":"fixture response"}"#,
                };
                calls.push(
                    server
                        .mock_async(|when, then| {
                            when.method(method).path_matches(path);
                            then.status(status).header("content-type", "application/json").body(body);
                        })
                        .await,
                );
            }

            let result = service.stop(&owner.scope, id).await;
            assert_eq!(result.is_ok(), cleared, "{case}: {result:?}");
            if let Err(error) = result {
                let reason = if inspect_status == 200 {
                    "container is still running"
                } else {
                    "could not confirm container stopped"
                };
                assert!(error.to_string().contains(reason), "{case}: {error}");
            }
            let expected = if cleared { (None, "offline".to_owned()) } else { original };
            assert_eq!(read_row().await.unwrap(), expected, "{case}");
            for call in calls {
                call.assert_calls_async(1).await;
                call.delete_async().await;
            }
            if cleared {
                let any_call = server
                    .mock_async(|when, then| {
                        when.any_request();
                        then.status(503);
                    })
                    .await;
                service.stop(&owner.scope, id).await.expect("repeat stop");
                assert_eq!(read_row().await.unwrap(), expected, "{case} after repeat stop");
                any_call.assert_calls_async(0).await;
                any_call.delete_async().await;
            }
        }
    }

    #[test]
    fn runtime_admission_errors_quarantine_only_verified_rejections_and_hide_details() {
        let rejected = ContainerAdmissionError::from(PlatformError::SecurityViolation("private host path".to_owned()));
        assert!(rejected.should_quarantine());
        assert!(!rejected.into_app_error().to_string().contains("private host path"));
        for status_code in [404, 503] {
            let unavailable = ContainerAdmissionError::from(PlatformError::Docker(
                bollard::errors::Error::DockerResponseServerError {
                    status_code,
                    message: "private daemon detail".to_owned(),
                },
            ));
            assert!(!unavailable.should_quarantine());
            assert!(!unavailable.into_app_error().to_string().contains("private daemon detail"));
        }
        for (code, rejected) in [
            ("image_verifier_missing", false),
            ("image_verifier_start_failed", false),
            ("image_verification_timeout", false),
            ("image_registry_auth_failed", false),
            ("image_registry_unreachable", false),
            ("image_signature_verification_failed", false),
            ("unknown_verification_failure", false),
            ("image_signature_untrusted", true),
            ("image_registry_source_ambiguous", true),
            ("image_host_local_not_allowed", true),
        ] {
            let error: AppError = AgentContainerImagePolicy::verification_failed(code, "Check runtime health").into();
            let message = error.to_string();
            let admission = ContainerAdmissionError::image_verification(error);
            assert_eq!(admission.should_quarantine(), rejected, "{code}");
            assert_eq!(admission.into_app_error().to_string(), message, "safe recovery guidance must remain visible");
        }
    }

    #[test]
    fn control_settings_keep_runtime_urls_optional() {
        let settings = AgentContainerControlSettings {
            workspace_root: "/tmp/workspaces".to_string(),
            container_network: "isolated-agents".to_string(),
            nats_container_url: None,
            nats_agent_url: None,
            nats_url: None,
            container_server_url: None,
            codex_default_model: "gpt-5.5".to_string(),
            context_injection_enabled: true,
            cli_images: HashMap::new(),
        };

        assert!(
            AgentContainerEnvPolicy::pick_container_nats_base_url(
                settings.nats_container_url.as_deref(),
                settings.nats_agent_url.as_deref(),
                settings.nats_url.as_deref()
            )
            .is_none()
        );
    }

    #[test]
    fn prop_contract_drift_container_runtime_selects_dedicated_broker() {
        use crate::test_support::test_app_config;

        let mut config = test_app_config("postgres://localhost/agentforge_test");
        let dedicated = "container-broker.example.com:4222";
        let agent = "agent-broker.example.com:4223";
        let backend = "backend-broker.example.com:4224";
        for (has_dedicated, has_agent, has_backend, expected) in [
            (false, false, false, None),
            (false, false, true, Some(backend)),
            (false, true, false, Some(agent)),
            (false, true, true, Some(agent)),
            (true, false, false, Some(dedicated)),
            (true, false, true, Some(dedicated)),
            (true, true, false, Some(dedicated)),
            (true, true, true, Some(dedicated)),
        ] {
            config.nats_container_url = has_dedicated.then(|| format!("nats://{dedicated}"));
            config.nats_agent_url = has_agent.then(|| format!("nats://{agent}"));
            config.nats_url = has_backend.then(|| format!("nats://{backend}"));
            let settings = AgentContainerControlSettings::from_runtime(
                "/tmp/workspaces".to_string(),
                &config,
                ContextFeatureFlags::default(),
            );
            let nats_base_url = settings.nats_base_url();
            let nats_connect_password = Uuid::new_v4().to_string();
            let hmac_secret = Uuid::new_v4().to_string();
            let env = AgentContainerEnvPolicy::build(AgentContainerEnvInput {
                agent_id: Uuid::nil(),
                org_id: Uuid::nil(),
                cli_tool: None,
                cli_model: None,
                codex_default_model: None,
                nats_base_url: nats_base_url.as_deref(),
                nats_connect_password: &nats_connect_password,
                container_server_url: None,
                workspace_host_path: None,
                hmac_secret: &hmac_secret,
                context_injection_enabled: false,
            });
            for name in ["AGENTFORGE_NATS_URL=", "NATS_URL="] {
                let urls: Vec<_> = env.iter().filter_map(|entry| entry.strip_prefix(name)).collect();
                let case = (has_dedicated, has_agent, has_backend);
                assert_eq!(urls.len(), usize::from(expected.is_some()), "{name} in {case:?}");
                if let Some(expected) = expected {
                    assert_eq!(
                        urls[0].rsplit_once('@').map(|(_, endpoint)| endpoint),
                        Some(expected),
                        "{name} in {case:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn quarantine_invalidates_current_delivery_before_container_removal() {
        let sql = crate::repositories::orchestration::INVALIDATE_ACTIVE_WORK_FOR_QUARANTINE_SQL;
        assert!(sql.contains("status = 'working'"));
        assert!(sql.contains("last_assignment_id = NULL"));
        assert!(sql.contains("published_at IS NULL"));
        assert!(sql.contains("finished_at = COALESCE"));
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn post_start_sweep_can_reacquire_lifecycle_only_after_finish_commit(pool: PgPool) {
        let agent_id = Uuid::new_v4();
        let mut holder = pool.acquire().await.unwrap();
        let mut observer = pool.acquire().await.unwrap();
        let mut lifecycle = holder.begin().await.unwrap();
        agentforge_db::lock_agent_lifecycle_in_tx(&mut lifecycle, agent_id).await.unwrap();

        let transaction_id: String =
            sqlx::query_scalar("SELECT pg_current_xact_id()::text").fetch_one(&mut *lifecycle).await.unwrap();
        let try_lifecycle_lock = || {
            sqlx::query_scalar::<_, bool>(
                "SELECT pg_try_advisory_xact_lock(hashtextextended('agent-lifecycle:' || $1::text, 0))",
            )
            .bind(agent_id)
        };
        assert!(
            !try_lifecycle_lock().fetch_one(&mut *observer).await.unwrap(),
            "the Agent lifecycle transaction must hold the expected lock"
        );

        finish_lifecycle(lifecycle, Ok(())).await.unwrap();
        assert!(
            try_lifecycle_lock().fetch_one(&mut *observer).await.unwrap(),
            "the observer must acquire the Agent lifecycle lock after finish_lifecycle"
        );
        let outcome: String = sqlx::query_scalar("SELECT pg_xact_status($1::text::xid8)")
            .bind(transaction_id)
            .fetch_one(&mut *observer)
            .await
            .unwrap();
        assert_eq!(outcome, "committed", "finish_lifecycle must commit the holder transaction");
    }
}

//! Wisdoverse Forge Platform — Docker container orchestration and security policy.
//!
//! Manages the full container lifecycle for agent execution:
//! - **types**: Container configuration, resource limits, mount specifications
//! - **security**: Policy validation (forbidden mounts, capabilities, resource limits)
//! - **docker**: Bollard-based Docker client with dev/prod connection modes
//! - **container**: Create, start, stop, remove, inspect containers
//! - **clone_runtime**: Ephemeral git-clone container runtime (project-git-clone)

pub mod clone_runtime;
pub mod container;
pub mod docker;
pub mod image;
pub mod security;
pub mod types;

pub use clone_runtime::{
    CLONE_EGRESS_NETWORK, CLONE_LABEL_KEY, CLONE_MAX_BYTES_ENV, CloneContainerConfig, CloneContainerState,
    CloneContainerSummary, CloneDockerBackend, CloneRunOutcome, CloneRunSpec, CloneRuntime, CloneSecretRoot,
    DEFAULT_CLONE_MAX_BYTES, LiveCloneDockerBackend, NetworkInspectInfo, RawStderr, SecretBytes,
};
pub use container::PlatformError;
pub use docker::DockerClient;
pub use image::{LocalImage, LocalImageIdentity, RemoveOutcome, verify_image_signature};
pub use security::{SecurityViolation, validate_security};
pub use types::*;

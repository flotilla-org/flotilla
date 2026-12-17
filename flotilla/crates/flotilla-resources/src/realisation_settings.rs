//! Realisation settings, held as code constants rather than stored.

use crate::DockerImagePullPolicy;

/// Where a Docker vessel's checkout is mounted, and its working directory.
pub const DOCKER_WORKSPACE: &str = "/workspace";

pub const DOCKER_PULL_POLICY: DockerImagePullPolicy = DockerImagePullPolicy::Always;

/// The image architecture cloud sandboxes run: drydock's guests are linux/amd64.
pub const CLOUD_SANDBOX_ARCHITECTURE: &str = "amd64";

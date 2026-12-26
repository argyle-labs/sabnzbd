//! sabnzbd service backend — SABnzbd usenet client.
//!
//! Implements `ServiceBackend` so the generic `service.*` tools
//! (deploy/backup/restore/configure/status/connect/sync) drive sabnzbd, plus
//! the `sabnzbd.*` tools in [`tools`]. The only orca dep is
//! `plugin-toolkit`. Modeled on the nfs StorageBackend. See orca/docs/PLUGIN-PROGRAM.md.
#![allow(clippy::disallowed_types)]

pub mod client;
pub mod execute;
pub mod incomplete;
pub mod servers;
pub mod tools;
pub mod warnings;

use plugin_toolkit::service::{Runtime, ServiceBackend};

/// sabnzbd backend. Holds only the provider name; per-instance endpoint/creds
/// come from the instance id and `Routes` the generic `service.*` tools hand each op.
#[derive(Debug, Clone)]
pub struct SabnzbdBackend {
    provider: &'static str,
}

impl SabnzbdBackend {
    pub fn new(provider: &'static str) -> Self {
        Self { provider }
    }
}

impl ServiceBackend for SabnzbdBackend {
    fn provider(&self) -> &str {
        self.provider
    }

    /// Runtimes sabnzbd can be placed on. `service.deploy` hands the
    /// `workload_spec` to a matching deploy target — this backend never
    /// drives pct/docker itself (that mechanic lives in the deploy-target domain).
    fn runtimes(&self) -> Vec<Runtime> {
        vec![Runtime::Docker, Runtime::Podman, Runtime::Lxc, Runtime::Vm]
    }

    fn default_port(&self) -> u16 {
        8080
    }

    /// In-workload paths holding config/data. This is ALL sabnzbd declares for
    /// backup — the generic pluggable backup (tar for containers/LXC, PBS for
    /// Proxmox guests when available) snapshots these. No backup/restore code
    /// here; those are inherited from ServiceBackend's defaults.
    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_provider() {
        let b = SabnzbdBackend::new("sabnzbd");
        assert_eq!(b.provider(), "sabnzbd");
    }
}

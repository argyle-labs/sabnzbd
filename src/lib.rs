#![allow(clippy::disallowed_types)]

pub mod client;
pub mod diagnostics;
pub mod download;
pub mod incomplete;
pub mod instance;
pub mod servers;
pub mod warnings;

use plugin_toolkit::service::{Runtime, ServiceBackend};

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

    fn runtimes(&self) -> Vec<Runtime> {
        vec![Runtime::Docker, Runtime::Podman, Runtime::Lxc, Runtime::Vm]
    }

    fn default_port(&self) -> u16 {
        8080
    }

    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

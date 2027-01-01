use std::collections::BTreeMap;

use plugin_toolkit::anyhow::{Result, anyhow};
use plugin_toolkit::contract::config::OrcaEnv;
use plugin_toolkit::instances::{InstanceConfig, PluginInstance, instances};
use plugin_toolkit::secrets::get_required;
use plugin_toolkit::tool_manifest::minimal_ctx;
use serde::Deserialize;

use crate::client::SabClient;

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct SabnzbdInstance {
    pub base_url: String,
    #[serde(default)]
    pub connection_limits: BTreeMap<String, u32>,
    #[serde(default)]
    pub network_prefixes: Vec<String>,
    #[serde(default)]
    pub special_chars_ok: Vec<String>,
    #[serde(default)]
    pub config_base: Option<String>,
}

impl SabnzbdInstance {
    pub fn base(&self) -> &str {
        self.config_base
            .as_deref()
            .unwrap_or(crate::incomplete::DEFAULT_BASE)
    }
}

impl InstanceConfig for SabnzbdInstance {
    const PLUGIN: &'static str = "sabnzbd";
}

pub fn enabled() -> Result<Vec<PluginInstance<SabnzbdInstance>>> {
    let mut ctx = minimal_ctx(OrcaEnv::default());
    ctx.set_plugin_principal(SabnzbdInstance::PLUGIN);
    let mut all: Vec<_> = instances::<SabnzbdInstance>(&ctx)?
        .into_iter()
        .filter(|i| i.enabled)
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(all)
}

pub fn connect_to(instance: &PluginInstance<SabnzbdInstance>) -> Result<SabClient> {
    let decl = instance
        .secrets
        .get("api_key")
        .ok_or_else(|| anyhow!("instance `{}` has no `api_key` secret", instance.name))?;
    let key = get_required(&decl.path.to_string())?;
    Ok(SabClient::new(
        &instance.config.base_url,
        key.expose_secret(),
    ))
}

pub fn first() -> Result<(PluginInstance<SabnzbdInstance>, SabClient)> {
    let instance = enabled()?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no enabled sabnzbd instance"))?;
    let client = connect_to(&instance)?;
    Ok((instance, client))
}

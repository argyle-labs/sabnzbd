use plugin_toolkit::contract::BoxFuture;
use plugin_toolkit::contract::diagnostics::{
    DiagnoseArgs, DiagnosticsProvider, Finding, FindingKind, Severity,
};
use plugin_toolkit::contract::{ManualSteps, Remediation};
use plugin_toolkit::instances::PluginInstance;
use plugin_toolkit::prelude::*;
use plugin_toolkit::serde_json::json;

use crate::client::SabClient;
use crate::instance::{self, SabnzbdInstance};
use crate::{incomplete, servers, warnings};

const SOURCE: &str = "sabnzbd";
const OVER_LIMIT: &str = "sabnzbd.servers.over_limit";
const OBSERVED_CAP: &str = "sabnzbd.servers.observed_cap";
const INCOMPLETE: &str = "sabnzbd.incomplete.placement";
const WARNING: &str = "sabnzbd.warning";
const UNREACHABLE: &str = "sabnzbd.unreachable";

#[derive(Debug, Clone, Copy)]
pub struct SabDiagnostics;

fn finding(kind: &str, subject: String, severity: Severity, cause: String) -> Finding {
    Finding {
        source: SOURCE.to_string(),
        kind: kind.into(),
        subject,
        severity,
        cause,
        detail: String::new(),
        remediation: Vec::new(),
    }
}

pub fn server_findings(
    instance: &str,
    statuses: &[servers::ServerStatus],
    probes: &[servers::ServerProbe],
) -> Vec<Finding> {
    let over = statuses.iter().filter(|s| s.over_limit).map(|s| {
        let mut f = finding(
            OVER_LIMIT,
            format!("{instance}/{}", s.name),
            Severity::Warn,
            format!(
                "{} uses {} connections, over its account limit of {}",
                s.name,
                s.connections,
                s.limit.unwrap_or_default()
            ),
        );
        f.detail = format!("{} too-many-connections warnings", s.limit_warnings);
        f.remediation = vec![Remediation::Automatic {
            tool: "sabnzbd.servers.sync".to_string(),
            args: json!({ "instance": instance }).into(),
        }];
        f
    });
    let capped = probes.iter().filter_map(|p| {
        let cap = p.observed_cap?;
        let mut f = finding(
            OBSERVED_CAP,
            format!("{instance}/{}", p.name),
            Severity::Warn,
            format!(
                "{} holds {} of {} connections before the provider refuses more",
                p.name, cap, p.configured
            ),
        );
        f.detail = p.error.clone();
        f.remediation = vec![
            ManualSteps::new("the provider's account limit is unknown to orca")
                .step(
                    "Declare the limit",
                    format!(
                        "set connection_limits.{} = {cap} on the sabnzbd instance `{instance}`",
                        p.name
                    ),
                )
                .into(),
        ];
        Some(f)
    });
    over.chain(capped).collect()
}

pub fn incomplete_finding(
    instance: &str,
    status: &incomplete::IncompleteStatus,
) -> Option<Finding> {
    let problem = status.problem.clone()?;
    let mut f = finding(INCOMPLETE, instance.to_string(), Severity::Warn, problem);
    f.remediation = vec![
        ManualSteps::new("incomplete downloads belong on local disk")
            .step(
                "Move the incomplete dir",
                "set the download paths with an incomplete dir on local disk",
            )
            .into(),
    ];
    Some(f)
}

pub fn warning_findings(
    instance: &str,
    classified: &[warnings::ClassifiedWarning],
) -> Vec<Finding> {
    classified
        .iter()
        .filter(|w| w.actionable && w.class != "connection-limit")
        .map(|w| {
            finding(
                WARNING,
                format!("{instance}/{}", w.class),
                Severity::Info,
                w.text.clone(),
            )
        })
        .collect()
}

async fn diagnose_instance(
    inst: &PluginInstance<SabnzbdInstance>,
    c: &SabClient,
) -> Result<Vec<Finding>> {
    let cfg = &inst.config;
    let server_cfg = c.get_config("servers").await?;
    let raw = c.warnings().await?;
    let scrubbed: Vec<String> = raw.iter().map(|w| c.scrub(w)).collect();
    let status = c.api("status", &[]).await?;
    let mut out = server_findings(
        &inst.name,
        &servers::assess(&server_cfg, &cfg.connection_limits, &scrubbed),
        &servers::probe(&status, &server_cfg),
    );
    let dirs = c.config_dirs().await?;
    out.extend(incomplete_finding(
        &inst.name,
        &incomplete::assess(&dirs, cfg.base(), &cfg.network_prefixes),
    ));
    let classified: Vec<_> = scrubbed
        .iter()
        .map(|w| warnings::classify(w, &cfg.special_chars_ok))
        .collect();
    out.extend(warning_findings(&inst.name, &classified));
    Ok(out)
}

async fn diagnose() -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for inst in instance::enabled()? {
        let result = match instance::connect_to(&inst) {
            Ok(c) => diagnose_instance(&inst, &c)
                .await
                .map_err(|e| c.scrub(&format!("{e:#}"))),
            Err(e) => Err(format!("{e:#}")),
        };
        match result {
            Ok(found) => out.extend(found),
            Err(cause) => out.push(finding(
                UNREACHABLE,
                inst.name.clone(),
                Severity::Crit,
                cause,
            )),
        }
    }
    Ok(out)
}

impl DiagnosticsProvider for SabDiagnostics {
    fn name(&self) -> &str {
        SOURCE
    }

    fn kinds(&self) -> Vec<FindingKind> {
        [OVER_LIMIT, OBSERVED_CAP, INCOMPLETE, WARNING, UNREACHABLE]
            .into_iter()
            .map(FindingKind::from)
            .collect()
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        Box::pin(diagnose())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn an_over_limit_server_offers_the_sync_repair() {
        let cfg = json!([{"name": "eweka", "host": "news.eweka.nl", "connections": 30}]);
        let limits = BTreeMap::from([("eweka".to_string(), 20)]);
        let f = server_findings("sab", &servers::assess(&cfg, &limits, &[]), &[]);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].subject, "sab/eweka");
        assert!(
            matches!(&f[0].remediation[0], Remediation::Automatic { tool, .. } if tool == "sabnzbd.servers.sync")
        );
    }

    #[test]
    fn local_incomplete_dirs_raise_nothing() {
        let ok = incomplete::assess(
            &incomplete::Dirs {
                download_dir: "/incomplete".into(),
                complete_dir: "/downloads/complete".into(),
            },
            "/config",
            &["/downloads".into()],
        );
        assert!(incomplete_finding("sab", &ok).is_none());
    }

    #[test]
    fn verified_special_char_warnings_are_dropped() {
        let w = warnings::classify(
            "/downloads/x is not writable with special character filenames",
            &["/downloads".into()],
        );
        assert!(warning_findings("sab", &[w]).is_empty());
    }
}

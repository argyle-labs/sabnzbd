use std::collections::BTreeMap;

use plugin_toolkit::prelude::*;
use plugin_toolkit::serde_json::Value;

use crate::client::SabClient;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub host: String,
    pub connections: u32,
    pub limit: Option<u32>,
    pub over_limit: bool,
    pub limit_warnings: usize,
}

pub(crate) fn as_u32(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

pub(crate) fn is_limit_warning(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("too many connections") || t.contains("connection limit")
}

fn names_host(text: &str, host: &str) -> bool {
    !host.is_empty()
        && text
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | ':')))
            .map(|t| t.trim_end_matches(['.', ':']))
            .any(|t| {
                let (h, port) = t.split_once(':').unwrap_or((t, ""));
                h.eq_ignore_ascii_case(host) && port.chars().all(|ch| ch.is_ascii_digit())
            })
}

pub fn assess(
    servers: &Value,
    limits: &BTreeMap<String, u32>,
    warnings: &[String],
) -> Vec<ServerStatus> {
    servers
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let name = s.get("name")?.as_str()?.to_string();
            let host = s
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let connections = s.get("connections").and_then(as_u32).unwrap_or(0);
            let limit = limits.get(&name).or_else(|| limits.get(&host)).copied();
            let limit_warnings = warnings
                .iter()
                .filter(|w| is_limit_warning(w) && names_host(w, &host))
                .count();
            Some(ServerStatus {
                over_limit: limit.is_some_and(|l| connections > l),
                name,
                host,
                connections,
                limit,
                limit_warnings,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProbe {
    pub name: String,
    pub host: String,
    pub configured: u32,
    pub active: u32,
    pub error: String,
    pub limit_error: bool,
    pub observed_cap: Option<u32>,
}

fn configured_server<'a>(servers: &'a Value, servername: &str) -> Option<&'a Value> {
    let field = |s: &'a Value, k: &str| s.get(k).and_then(Value::as_str).unwrap_or("");
    let all = servers.as_array()?;
    ["displayname", "name", "host"].iter().find_map(|k| {
        all.iter()
            .find(|s| !field(s, k).is_empty() && field(s, k).eq_ignore_ascii_case(servername))
    })
}

pub fn probe(status: &Value, servers: &Value) -> Vec<ServerProbe> {
    status
        .pointer("/status/servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let servername = s.get("servername")?.as_str()?;
            let cfg = configured_server(servers, servername);
            let cfg_str = |k: &str| cfg.and_then(|c| c.get(k)).and_then(Value::as_str);
            let name = cfg_str("name").unwrap_or(servername).to_string();
            let host = cfg_str("host").unwrap_or("").to_string();
            let configured = s.get("servertotalconn").and_then(as_u32).unwrap_or(0);
            let active = s.get("serveractiveconn").and_then(as_u32).unwrap_or(0);
            let error = s
                .get("servererror")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let limit_error = is_limit_warning(&error);
            Some(ServerProbe {
                observed_cap: (limit_error && active > 0 && active < configured).then_some(active),
                name,
                host,
                configured,
                active,
                error,
                limit_error,
            })
        })
        .collect()
}

#[orca::object(eq)]
pub struct ConnectionChange {
    pub name: String,
    pub host: String,
    pub from: u32,
    pub to: u32,
}

#[orca::object]
pub struct ServersSyncOutput {
    pub changes: Vec<ConnectionChange>,
    pub refusals: Vec<String>,
    pub changed: bool,
    pub dry_run: bool,
}

#[orca::object(args)]
pub struct ServersSyncArgs {
    #[orca(default)]
    pub instance: Option<String>,
}

#[orca::tool(
    id = "01a267fa-eb5e-7d98-8339-23c2b1597e4a",
    description = "Lower each server's connections to the instance's declared connection limit; reads the servers back and fails unless each took it.",
    domain = "sabnzbd",
    verb = "servers.sync",
    role = "admin"
)]
async fn sabnzbd_servers_sync(args: ServersSyncArgs, ctx: &ToolCtx) -> Result<ServersSyncOutput> {
    require_admin("sabnzbd.servers.sync", ctx)?;
    let inst = crate::instance::enabled()?
        .into_iter()
        .find(|i| args.instance.as_deref().is_none_or(|n| n == i.name))
        .ok_or_else(|| anyhow!("no enabled sabnzbd instance matches"))?;
    let c = crate::instance::connect_to(&inst)?;
    let limits: Vec<(String, u32)> = inst.config.connection_limits.clone().into_iter().collect();
    servers_sync(&c, &limits, ctx.dry_run()).await
}

fn plan_servers(
    statuses: &[ServerStatus],
    limits: &[(String, u32)],
) -> (Vec<ConnectionChange>, Vec<String>) {
    let changes = statuses
        .iter()
        .filter(|s| s.over_limit)
        .filter_map(|s| {
            Some(ConnectionChange {
                name: s.name.clone(),
                host: s.host.clone(),
                from: s.connections,
                to: s.limit?,
            })
        })
        .collect();
    let lookup = |k: &str| -> Vec<u32> {
        limits
            .iter()
            .filter(|(key, _)| key == k)
            .map(|(_, n)| *n)
            .collect()
    };
    let mut refusals: Vec<String> = limits
        .iter()
        .filter(|(k, _)| !statuses.iter().any(|s| &s.name == k || &s.host == k))
        .map(|(k, _)| format!("limit `{k}` matches no configured server name or host"))
        .collect();
    let mut keys: Vec<&str> = limits.iter().map(|(k, _)| k.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    for k in keys {
        let mut ns = lookup(k);
        ns.dedup();
        if ns.len() > 1 {
            refusals.push(format!("limit `{k}` is given more than once: {ns:?}"));
        }
    }
    for s in statuses {
        let (by_name, by_host) = (lookup(&s.name), lookup(&s.host));
        if let (Some(a), Some(b)) = (by_name.first(), by_host.first())
            && a != b
            && s.name != s.host
        {
            refusals.push(format!(
                "server `{}` is limited to {a} by name and {b} by host `{}`",
                s.name, s.host
            ));
        }
    }
    (changes, refusals)
}

async fn servers_sync(
    c: &SabClient,
    limits: &[(String, u32)],
    dry_run: bool,
) -> Result<ServersSyncOutput> {
    let before = c.get_config("servers").await?;
    let limit_map: BTreeMap<String, u32> = limits.iter().cloned().collect();
    let (changes, refusals) = plan_servers(&assess(&before, &limit_map, &[]), limits);
    if dry_run {
        return Ok(ServersSyncOutput {
            changes,
            refusals,
            changed: false,
            dry_run,
        });
    }
    if !refusals.is_empty() {
        bail!("sabnzbd.servers.sync refused: {}", refusals.join("; "));
    }
    if changes.is_empty() {
        return Ok(ServersSyncOutput {
            changes,
            refusals,
            changed: false,
            dry_run,
        });
    }
    let mut written = Vec::new();
    let mut problems = Vec::new();
    for ch in &changes {
        match c.set_server_connections(&ch.name, ch.to).await {
            Ok(()) => written.push(ch.name.clone()),
            Err(e) => problems.push(format!("{}: {e}", ch.name)),
        }
    }
    match c.get_config("servers").await {
        Err(e) => problems.push(format!("read-back failed: {e}")),
        Ok(after) => {
            let known = crate::client::server_names(&before);
            let added: Vec<String> = crate::client::server_names(&after)
                .into_iter()
                .filter(|n| !known.contains(n))
                .collect();
            if !added.is_empty() {
                problems.push(format!(
                    "servers appeared that were not there before: {added:?}"
                ));
            }
            for ch in changes.iter().filter(|ch| written.contains(&ch.name)) {
                let now = after
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|s| s.get("name").and_then(Value::as_str) == Some(ch.name.as_str()));
                match now.and_then(|s| s.get("connections")).and_then(as_u32) {
                    Some(n) if n == ch.to => {}
                    Some(n) => problems.push(format!(
                        "{}: reads back {n} connections, wrote {}",
                        ch.name, ch.to
                    )),
                    None => {
                        problems.push(format!("{}: missing or unreadable on read-back", ch.name))
                    }
                }
            }
        }
    }
    if !problems.is_empty() {
        bail!(
            "sabnzbd.servers.sync incomplete (written: {written:?}): {}",
            problems.join("; ")
        );
    }
    Ok(ServersSyncOutput {
        changes,
        refusals,
        changed: true,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::serde_json::json;

    #[test]
    fn flags_servers_over_their_declared_limit() {
        let servers = json!([
            {"name": "eweka", "host": "news.eweka.nl", "connections": 30},
            {"name": "nh", "host": "news.newshosting.com", "connections": "60"}
        ]);
        let limits = BTreeMap::from([("news.eweka.nl".to_string(), 20), ("nh".to_string(), 60)]);
        let warnings = vec![
            "Too many connections to server news.eweka.nl [502 Too many connections]".to_string(),
            "unrelated".to_string(),
        ];
        let r = assess(&servers, &limits, &warnings);
        assert_eq!(
            (r[0].limit, r[0].over_limit, r[0].limit_warnings),
            (Some(20), true, 1)
        );
        assert_eq!(
            (r[1].connections, r[1].over_limit, r[1].limit_warnings),
            (60, false, 0)
        );
    }

    #[test]
    fn only_connection_limit_texts_count_as_limit_warnings() {
        assert!(is_limit_warning("Too many connections to server x"));
        assert!(is_limit_warning("server x [502 Connection limit reached]"));
        assert!(!is_limit_warning("Article 5021 missing from server x"));
        assert!(!is_limit_warning("server x [502 Bad Gateway]"));
        assert!(!is_limit_warning("server x [502 connection reset]"));
    }

    #[test]
    fn hosts_match_as_whole_tokens() {
        let h = "news.eweka.nl";
        assert!(names_host("Too many connections to NEWS.EWEKA.NL:563.", h));
        assert!(names_host("server news.eweka.nl [502]", h));
        assert!(!names_host("server xnews.eweka.nl [502]", h));
        assert!(!names_host("server news.eweka.nl.evil [502]", h));
        assert!(!names_host("server news.eweka.nl:abc", h));
        assert!(!names_host("anything", ""));
    }

    #[test]
    fn oversized_connection_counts_do_not_wrap() {
        assert_eq!(as_u32(&json!(4_294_967_296u64)), None);
        assert_eq!(as_u32(&json!(" 20 ")), Some(20));
    }

    #[test]
    fn conflicting_name_and_host_limits_are_refused() {
        let servers = json!([{"name": "eweka", "host": "news.eweka.nl", "connections": 30}]);
        let limits = vec![
            ("eweka".to_string(), 20),
            ("news.eweka.nl".to_string(), 10),
            ("ghost".to_string(), 5),
        ];
        let map: BTreeMap<String, u32> = limits.iter().cloned().collect();
        let (changes, refusals) = plan_servers(&assess(&servers, &map, &[]), &limits);
        assert_eq!(changes.len(), 1);
        assert_eq!(refusals.len(), 2, "{refusals:?}");
    }

    #[test]
    fn probe_reports_an_observed_cap_only_under_a_limit_error() {
        let status = json!({"status": {"servers": [
            {"servername": "Eweka", "servertotalconn": 30, "serveractiveconn": 20,
             "servererror": "502 Too many connections"},
            {"servername": "nh", "servertotalconn": "60", "serveractiveconn": 60, "servererror": ""},
            {"servername": "idle", "servertotalconn": 8, "serveractiveconn": 0,
             "servererror": "Too many connections"}
        ]}});
        let servers = json!([
            {"name": "news.eweka.nl", "displayname": "Eweka", "host": "news.eweka.nl"},
            {"name": "nh", "displayname": "", "host": "news.newshosting.com"}
        ]);
        let p = probe(&status, &servers);
        assert_eq!((p[0].limit_error, p[0].observed_cap), (true, Some(20)));
        assert_eq!(
            (p[0].name.as_str(), p[0].host.as_str()),
            ("news.eweka.nl", "news.eweka.nl")
        );
        assert_eq!(
            (p[1].name.as_str(), p[1].host.as_str()),
            ("nh", "news.newshosting.com")
        );
        assert_eq!((p[2].name.as_str(), p[2].host.as_str()), ("idle", ""));
        assert_eq!(
            (p[1].configured, p[1].active, p[1].observed_cap),
            (60, 60, None)
        );
        assert_eq!((p[2].limit_error, p[2].observed_cap), (true, None));
        assert!(probe(&json!({}), &servers).is_empty());
    }
}

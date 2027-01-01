use plugin_toolkit::contract::BoxFuture;
use plugin_toolkit::contract::download::{
    CategoryRef, Download, DownloadCategory, DownloadDraft, DownloadHost, DownloadPaths,
    DownloadRemoval, DownloadState, QueueQuery,
};
use plugin_toolkit::contract::paging::Page;
use plugin_toolkit::prelude::*;
use plugin_toolkit::serde_json::Value;

use crate::incomplete;
use crate::instance;

const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy)]
pub struct SabDownloads;

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn optional(v: &Value, key: &str) -> Option<String> {
    Some(text(v, key)).filter(|s| !s.is_empty() && s != "*")
}

fn mib_bytes(v: &Value, key: &str) -> u64 {
    let mib = v
        .get(key)
        .and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().parse().ok()))
        .unwrap_or(0.0);
    format!("{:.0}", (mib * MIB).max(0.0)).parse().unwrap_or(0)
}

pub fn state(status: &str) -> DownloadState {
    match status.to_ascii_lowercase().as_str() {
        "downloading" | "fetching" | "grabbing" => DownloadState::Downloading,
        "paused" => DownloadState::Paused,
        "completed" => DownloadState::Completed,
        "failed" => DownloadState::Failed,
        "queued" | "idle" | "propagating" => DownloadState::Queued,
        _ => DownloadState::Processing,
    }
}

pub fn queue_slot(slot: &Value) -> Download {
    Download {
        download_id: text(slot, "nzo_id"),
        name: text(slot, "filename"),
        state: state(&text(slot, "status")),
        category: optional(slot, "cat"),
        size_bytes: mib_bytes(slot, "mb"),
        remaining_bytes: mib_bytes(slot, "mbleft"),
        save_path: None,
        error: None,
    }
}

pub fn history_slot(slot: &Value) -> Download {
    let state = state(&text(slot, "status"));
    Download {
        download_id: text(slot, "nzo_id"),
        name: text(slot, "name"),
        state,
        category: optional(slot, "category"),
        size_bytes: slot.get("bytes").and_then(Value::as_u64).unwrap_or(0),
        remaining_bytes: 0,
        save_path: optional(slot, "storage"),
        error: optional(slot, "fail_message").filter(|_| state == DownloadState::Failed),
    }
}

fn slots<'a>(v: &'a Value, section: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(&format!("/{section}/slots"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn category(v: &Value) -> Option<DownloadCategory> {
    let name = text(v, "name");
    (!name.is_empty() && name != "*").then(|| DownloadCategory {
        save_path: optional(v, "dir"),
        name,
    })
}

async fn list_queue(query: QueueQuery) -> Result<Page<Download>> {
    let (_, c) = instance::first()?;
    let mut params: Vec<(&str, &str)> = Vec::new();
    if let Some(s) = query.search.as_deref() {
        params.push(("search", s));
    }
    if let Some(cat) = query.category.as_deref() {
        params.push(("cat", cat));
    }
    let want = (query.page.start_offset() + query.page.effective_limit()).to_string();
    let queue = c
        .api("queue", &[params.as_slice(), &[("limit", &want)]].concat())
        .await?;
    let history = c
        .api(
            "history",
            &[params.as_slice(), &[("limit", &want)]].concat(),
        )
        .await?;
    let all: Vec<Download> = slots(&queue, "queue")
        .map(queue_slot)
        .chain(slots(&history, "history").map(history_slot))
        .collect();
    Ok(Page::from_slice(all, &query.page))
}

async fn add_download(draft: DownloadDraft) -> Result<Download> {
    if draft.save_path.is_some() {
        bail!("sabnzbd places downloads by category; set the category's save path instead");
    }
    let (_, c) = instance::first()?;
    let mut params = vec![("name", draft.source.as_str())];
    if let Some(cat) = draft.category.as_deref() {
        params.push(("cat", cat));
    }
    if draft.paused {
        params.push(("priority", "-2"));
    }
    let reply = c.api("addurl", &params).await?;
    let id = reply
        .pointer("/nzo_ids/0")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("sabnzbd addurl returned no nzo id"))?;
    Ok(Download {
        download_id: id.to_string(),
        name: draft.source,
        state: if draft.paused {
            DownloadState::Paused
        } else {
            DownloadState::Queued
        },
        category: draft.category,
        size_bytes: 0,
        remaining_bytes: 0,
        save_path: None,
        error: None,
    })
}

async fn remove_download(removal: DownloadRemoval) -> Result<()> {
    let (_, c) = instance::first()?;
    let del_files = if removal.delete_data { "1" } else { "0" };
    let id = removal.download_id.as_str();
    for mode in ["queue", "history"] {
        c.api(
            mode,
            &[("name", "delete"), ("value", id), ("del_files", del_files)],
        )
        .await?;
    }
    Ok(())
}

async fn list_categories() -> Result<Vec<DownloadCategory>> {
    let (_, c) = instance::first()?;
    let cats = c.get_config("categories").await?;
    Ok(cats
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(category)
        .collect())
}

async fn set_category(cat: DownloadCategory) -> Result<DownloadCategory> {
    let (_, c) = instance::first()?;
    let dir = cat.save_path.clone().unwrap_or_default();
    c.set_config("categories", Some(&cat.name), &[("dir", &dir)])
        .await?;
    Ok(cat)
}

async fn delete_category(cat: CategoryRef) -> Result<()> {
    let (_, c) = instance::first()?;
    c.delete_config("categories", &cat.name).await
}

fn to_paths(status: &incomplete::IncompleteStatus) -> DownloadPaths {
    DownloadPaths {
        complete: status.complete_dir.clone().into(),
        incomplete: Some(status.download_dir.clone().into()),
    }
}

async fn paths() -> Result<DownloadPaths> {
    let (inst, c) = instance::first()?;
    let dirs = c.config_dirs().await?;
    Ok(to_paths(&incomplete::assess(
        &dirs,
        inst.config.base(),
        &inst.config.network_prefixes,
    )))
}

pub fn plan_paths(
    paths: &DownloadPaths,
    base: &str,
    network_prefixes: &[String],
) -> Result<incomplete::Dirs> {
    let dirs = incomplete::Dirs {
        download_dir: paths
            .incomplete
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        complete_dir: paths.complete.display().to_string(),
    };
    if let Some(problem) = incomplete::assess(&dirs, base, network_prefixes).problem {
        bail!("refused: {problem}");
    }
    Ok(dirs)
}

async fn set_paths(paths: DownloadPaths) -> Result<DownloadPaths> {
    let (inst, c) = instance::first()?;
    let dirs = plan_paths(&paths, inst.config.base(), &inst.config.network_prefixes)?;
    c.set_config(
        "misc",
        None,
        &[
            ("download_dir", &dirs.download_dir),
            ("complete_dir", &dirs.complete_dir),
        ],
    )
    .await?;
    let after = c.config_dirs().await?;
    if after != dirs {
        bail!("sabnzbd did not take the new paths: reads back {after:?}");
    }
    Ok(to_paths(&incomplete::assess(
        &after,
        inst.config.base(),
        &inst.config.network_prefixes,
    )))
}

impl DownloadHost for SabDownloads {
    fn name(&self) -> &str {
        "sabnzbd"
    }

    fn list_queue(&self, query: QueueQuery) -> BoxFuture<'_, Result<Page<Download>>> {
        Box::pin(list_queue(query))
    }

    fn add_download(&self, draft: DownloadDraft) -> BoxFuture<'_, Result<Download>> {
        Box::pin(add_download(draft))
    }

    fn remove_download(&self, removal: DownloadRemoval) -> BoxFuture<'_, Result<()>> {
        Box::pin(remove_download(removal))
    }

    fn list_categories(&self) -> BoxFuture<'_, Result<Vec<DownloadCategory>>> {
        Box::pin(list_categories())
    }

    fn set_category(&self, category: DownloadCategory) -> BoxFuture<'_, Result<DownloadCategory>> {
        Box::pin(set_category(category))
    }

    fn delete_category(&self, category: CategoryRef) -> BoxFuture<'_, Result<()>> {
        Box::pin(delete_category(category))
    }

    fn paths(&self) -> BoxFuture<'_, Result<DownloadPaths>> {
        Box::pin(paths())
    }

    fn set_paths(&self, paths: DownloadPaths) -> BoxFuture<'_, Result<DownloadPaths>> {
        Box::pin(set_paths(paths))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::serde_json::json;

    #[test]
    fn queue_slots_map_sizes_and_states() {
        let d = queue_slot(&json!({
            "nzo_id": "SABnzbd_nzo_1", "filename": "a", "status": "Downloading",
            "cat": "*", "mb": "2", "mbleft": 1.0
        }));
        assert_eq!(d.state, DownloadState::Downloading);
        assert_eq!(
            (d.size_bytes, d.remaining_bytes),
            (2 * 1024 * 1024, 1024 * 1024)
        );
        assert_eq!(d.category, None);
    }

    #[test]
    fn failed_history_carries_its_message() {
        let d = history_slot(&json!({
            "nzo_id": "n", "name": "b", "status": "Failed", "category": "tv",
            "bytes": 10, "storage": "/done/b", "fail_message": "crc"
        }));
        assert_eq!(d.error.as_deref(), Some("crc"));
        assert_eq!(d.category.as_deref(), Some("tv"));
        assert_eq!(state("Extracting"), DownloadState::Processing);
    }

    #[test]
    fn set_paths_refuses_an_incomplete_dir_on_a_network_mount() {
        let p = DownloadPaths {
            complete: "/downloads/complete".into(),
            incomplete: Some("/downloads/incomplete".into()),
        };
        assert!(plan_paths(&p, "/config", &["/downloads".into()]).is_err());
        let ok = DownloadPaths {
            incomplete: Some("/incomplete".into()),
            ..p
        };
        assert!(plan_paths(&ok, "/config", &["/downloads".into()]).is_ok());
    }
}

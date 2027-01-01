pub const DEFAULT_BASE: &str = "/config";
pub const DEFAULT_DOWNLOAD_DIR: &str = "Downloads/incomplete";
pub const DEFAULT_COMPLETE_DIR: &str = "Downloads/complete";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub download_dir: String,
    pub complete_dir: String,
}

fn normalize(path: &str) -> Option<Vec<&str>> {
    if !path.starts_with('/') {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    Some(out)
}

fn under(path: &str, prefix: &str) -> bool {
    match (normalize(path), normalize(prefix)) {
        (Some(p), Some(pre)) => p.starts_with(&pre),
        _ => false,
    }
}

pub fn resolve(dir: &str, base: &str) -> String {
    let joined = if dir.starts_with('/') {
        dir.to_string()
    } else {
        format!("{}/{dir}", base.trim_end_matches('/'))
    };
    match normalize(&joined) {
        Some(c) => format!("/{}", c.join("/")),
        None => joined,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncompleteStatus {
    pub download_dir: String,
    pub complete_dir: String,
    pub ok: bool,
    pub problem: Option<String>,
}

pub fn assess(dirs: &Dirs, base: &str, network_prefixes: &[String]) -> IncompleteStatus {
    let or_default = |v: &str, d: &'static str| {
        if v.trim().is_empty() {
            d.to_string()
        } else {
            v.to_string()
        }
    };
    let dl = resolve(&or_default(&dirs.download_dir, DEFAULT_DOWNLOAD_DIR), base);
    let complete = resolve(&or_default(&dirs.complete_dir, DEFAULT_COMPLETE_DIR), base);
    let problem = if let Some(net) = network_prefixes.iter().find(|n| under(&dl, n)) {
        Some(format!("download_dir {dl} is on network mount {net}"))
    } else if under(&dl, &complete) {
        Some(format!(
            "download_dir {dl} is inside complete_dir {complete}"
        ))
    } else {
        None
    };
    IncompleteStatus {
        ok: problem.is_none(),
        problem,
        download_dir: dl,
        complete_dir: complete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_on_network_mount_is_flagged() {
        let dirs = Dirs {
            download_dir: "/downloads/incomplete".into(),
            complete_dir: "/downloads/complete".into(),
        };
        let s = assess(&dirs, DEFAULT_BASE, &["/downloads".into()]);
        assert!(s.problem.unwrap().contains("network mount /downloads"));
    }

    #[test]
    fn local_incomplete_is_ok() {
        let dirs = Dirs {
            download_dir: "/incomplete".into(),
            complete_dir: "/downloads/complete".into(),
        };
        assert!(assess(&dirs, DEFAULT_BASE, &["/downloads".into()]).ok);
    }

    #[test]
    fn relative_dirs_resolve_against_one_base_before_comparing() {
        let dirs = Dirs {
            download_dir: "Downloads/complete/tmp".into(),
            complete_dir: "Downloads/complete".into(),
        };
        let s = assess(&dirs, "/config", &[]);
        assert_eq!(s.download_dir, "/config/Downloads/complete/tmp");
        assert!(
            s.problem
                .unwrap()
                .contains("inside complete_dir /config/Downloads/complete")
        );
        let s = assess(&dirs, "/mnt/share/sab", &["/mnt/share".into()]);
        assert!(s.problem.unwrap().contains("network mount"));
    }

    #[test]
    fn lookalike_and_dotted_paths_compare_by_component() {
        let look = Dirs {
            download_dir: "/downloads2/inc".into(),
            ..Dirs::default()
        };
        assert!(assess(&look, DEFAULT_BASE, &["/downloads".into()]).ok);
        let dotted = Dirs {
            download_dir: "/local/../downloads//inc".into(),
            ..Dirs::default()
        };
        assert!(!assess(&dotted, DEFAULT_BASE, &["/downloads".into()]).ok);
    }

    #[test]
    fn unset_dirs_take_sabnzbds_defaults() {
        let s = assess(&Dirs::default(), "/config", &[]);
        assert_eq!(s.download_dir, "/config/Downloads/incomplete");
        assert_eq!(s.complete_dir, "/config/Downloads/complete");
        assert!(s.ok);
        let s = assess(&Dirs::default(), "/mnt/share/sab", &["/mnt/share".into()]);
        assert!(s.problem.unwrap().contains("network mount"));
    }
}

use super::*;

#[derive(Debug, Deserialize)]
pub struct FsListQuery {
    pub path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_git_repo: bool,
}

pub(crate) fn selected_folder(
    state: &AppState,
    raw: &str,
) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    selected_under(state.auth.workspace_root.as_deref(), raw)
}

fn selected_under(root: Option<&Path>, raw: &str) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let Some(root) = root else {
        return Ok(expand_user_path(raw));
    };
    let path = workspace_path(raw, root);
    let path = normalize_path(&path)
        .ok()
        .filter(|p| p.starts_with(root) && p.is_dir())
        .ok_or_else(|| {
            err_resp(
                StatusCode::FORBIDDEN,
                "Choose a folder in the shared workspace.",
            )
        })?;
    Ok(path)
}

pub(crate) fn workspace_path(raw: &str, root: &Path) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        root.to_path_buf()
    } else if let Some(sub) = raw.strip_prefix("~/") {
        root.join(sub)
    } else {
        PathBuf::from(raw)
    }
}

pub async fn list_fs(
    State(state): State<AppState>,
    Query(q): Query<FsListQuery>,
) -> ApiResult<Value> {
    scan_folders(
        state.auth.workspace_root.clone(),
        q.path.unwrap_or_default(),
    )
    .await
}

async fn scan_folders(workspace_root: Option<PathBuf>, path: String) -> ApiResult<Value> {
    // Drive and directory probes can block on a disconnected volume even
    // after the browser has closed the picker and abandoned its request.
    tokio::task::spawn_blocking(move || read_folders(workspace_root, path))
        .await
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

fn read_folders(workspace_root: Option<PathBuf>, path: String) -> ApiResult<Value> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let raw = path.trim().to_string();
    if raw.is_empty()
        && let Some(root) = &workspace_root
    {
        return Ok(Json(
            json!({"root":root, "current":"", "parent":null, "entries":[{"name":"Shared workspace", "path":root,
            "is_dir":true,"is_git_repo":root.join(".git").exists()}]}),
        ));
    }
    if raw.is_empty() {
        let mut entries: Vec<FsEntry> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        let mut push_root = |label: String, p: PathBuf| {
            if !p.is_dir() {
                return;
            }
            let norm = normalize_path(&p).unwrap_or(p);
            let clean = dunce::simplified(&norm).to_string_lossy().into_owned();
            let key = clean.to_lowercase();
            if seen.insert(key) {
                entries.push(FsEntry {
                    name: label,
                    path: clean,
                    is_dir: true,
                    is_git_repo: norm.join(".git").exists(),
                });
            }
        };

        let home_clean = dunce::simplified(&home).to_string_lossy().into_owned();
        push_root(format!("Home ({home_clean})"), home.clone());

        if let Some(desktop) = dirs::desktop_dir() {
            push_root("Desktop".into(), desktop);
        }
        if let Some(docs) = dirs::document_dir() {
            push_root("Documents".into(), docs);
        }
        for sub in ["repos", "projects", "code", "workspace", "dev", "src"] {
            let candidate = home.join(sub);
            if candidate.is_dir() {
                push_root(format!("~/{sub}"), candidate);
            }
        }

        #[cfg(windows)]
        {
            for letter in b'C'..=b'Z' {
                let drive = format!("{}:\\", letter as char);
                let p = Path::new(&drive);
                if p.exists() {
                    let key = drive.to_lowercase();
                    if seen.insert(key) {
                        entries.push(FsEntry {
                            name: format!("Drive ({})", &drive[..2]),
                            path: drive,
                            is_dir: true,
                            is_git_repo: false,
                        });
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            if seen.insert("/".into()) {
                entries.push(FsEntry {
                    name: "/".into(),
                    path: "/".into(),
                    is_dir: true,
                    is_git_repo: false,
                });
            }
        }

        return Ok(Json(json!({
            "current": "",
            "parent": null,
            "entries": entries
        })));
    }

    let dir = selected_under(workspace_root.as_deref(), &raw)?;
    if !dir.is_dir() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("not a directory: {}", dir.display()),
        ));
    }

    let norm = normalize_path(&dir).unwrap_or(dir);
    let parent = norm
        .parent()
        .filter(|p| workspace_root.as_ref().is_none_or(|r| p.starts_with(r)))
        .map(|p| dunce::simplified(p).to_string_lossy().into_owned());

    let mut entries = Vec::new();
    let Ok(rd) = std::fs::read_dir(&norm) else {
        return Err(err_resp(StatusCode::FORBIDDEN, "cannot read directory"));
    };
    for entry in rd.flatten().take(400) {
        let p = entry.path();
        if !p.is_dir()
            || workspace_root
                .as_ref()
                .is_some_and(|r| !is_path_within(&p, r))
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            && !matches!(
                name.as_str(),
                ".meta-harness" | ".agents" | ".claude" | ".codex" | ".gemini"
            )
        {
            continue;
        }
        let clean = dunce::simplified(&p).to_string_lossy().into_owned();
        entries.push(FsEntry {
            name,
            path: clean,
            is_dir: true,
            is_git_repo: p.join(".git").exists(),
        });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());

    Ok(Json(json!({
        "root": workspace_root,
        "current": dunce::simplified(&norm).to_string_lossy(),
        "parent": parent,
        "entries": entries,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_request_yields_while_filesystem_work_is_queued() {
        // Queue the listing behind a controlled blocking job. No network drive,
        // sleep or assumption about the speed of the host filesystem is needed.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_path(temp.path()).unwrap();
        runtime.block_on(async {
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, wait) = tokio::sync::oneshot::channel::<()>();
            let busy = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                let _ = wait.blocking_recv();
            });
            ready.await.unwrap();
            let scan = scan_folders(Some(root.clone()), "~".into());
            tokio::pin!(scan);
            tokio::select! {
                biased;
                _ = &mut scan => panic!("Folder access ran on the request thread"),
                () = std::future::ready(()) => {}
            }
            release.send(()).unwrap();
            busy.await.unwrap();
            let Json(list) = scan.await.unwrap();
            assert_eq!(list["current"], json!(root));
        });
    }

    #[tokio::test]
    async fn shared_directory_lists_only_visible_children_and_blocks_outside_paths() {
        let temp = tempfile::tempdir().unwrap();
        let parent = normalize_path(temp.path()).unwrap();
        let root = parent.join("shared");
        for name in ["visible", ".git", ".claude", ".hidden"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::create_dir_all(root.join("visible/.git")).unwrap();
        let Json(initial) = scan_folders(Some(root.clone()), String::new())
            .await
            .unwrap();
        assert_eq!(initial["entries"].as_array().unwrap().len(), 1);
        assert_eq!(initial["entries"][0]["path"], json!(root));
        let Json(list) = scan_folders(Some(root.clone()), "~".into()).await.unwrap();
        assert!(list["parent"].is_null());
        assert_eq!(list["entries"].as_array().unwrap().len(), 2);
        assert_eq!(list["entries"][0]["name"], ".claude");
        assert_eq!(list["entries"][1]["name"], "visible");
        assert_eq!(list["entries"][1]["is_git_repo"], true);
        let (status, _) = scan_folders(Some(root), parent.to_string_lossy().into_owned())
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

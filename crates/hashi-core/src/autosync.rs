//! WinSCP-style AutoSync ("Keep Remote Directory up to Date").
//!
//! Recursively watches a local directory using `notify` (inotify on Linux, FSEvents on macOS,
//! ReadDirectoryChangesW on Windows), debounces rapid editor saves, ignores VCS/temp files,
//! and automatically uploads modified/created files to the matching remote path via [`TransferManager`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::client::{ensure_remote_dir, RemoteClient, PART_SUFFIX};
use crate::model::{HashiError, Result, TransferStatus};
use crate::transfer::TransferManager;

#[derive(Debug, Clone)]
pub struct AutoSyncConfig {
    pub local_dir: PathBuf,
    pub remote_dir: String,
    pub debounce_ms: u64,
    pub ignore_patterns: Vec<String>,
    pub propagate_deletes: bool,
}

impl AutoSyncConfig {
    pub fn new(local_dir: PathBuf, remote_dir: String) -> Self {
        Self {
            local_dir,
            remote_dir,
            debounce_ms: 350,
            ignore_patterns: default_ignore_patterns(),
            propagate_deletes: false,
        }
    }
}

pub fn default_ignore_patterns() -> Vec<String> {
    vec![
        ".git".into(),
        "target".into(),
        "node_modules".into(),
        ".DS_Store".into(),
        "Thumbs.db".into(),
        ".swp".into(),
        ".swo".into(),
        ".tmp".into(),
        "~".into(),
        PART_SUFFIX.into(),
    ]
}

#[derive(Debug, Clone)]
pub enum AutoSyncEvent {
    Started {
        local_dir: String,
        remote_dir: String,
    },
    SyncedFile {
        relative_path: String,
        remote_path: String,
    },
    DeletedRemote {
        relative_path: String,
    },
    Error(String),
    Stopped,
}

/// Handle to a running AutoSync watcher. Dropping or calling [`AutoSyncHandle::stop`] cleanly shuts it down.
pub struct AutoSyncHandle {
    stop_flag: Arc<AtomicBool>,
    _watcher: RecommendedWatcher,
}

impl AutoSyncHandle {
    /// Starts watching `config.local_dir` and uploading changes to `config.remote_dir`.
    pub fn start(
        config: AutoSyncConfig,
        client: Arc<dyn RemoteClient>,
        transfer_mgr: Arc<TransferManager>,
        event_tx: mpsc::UnboundedSender<AutoSyncEvent>,
    ) -> Result<Self> {
        let local_root = std::fs::canonicalize(&config.local_dir)
            .unwrap_or_else(|_| config.local_dir.clone());
        if !local_root.is_dir() {
            return Err(HashiError::Connection(format!(
                "AutoSync-Ordner existiert nicht: {}",
                local_root.display()
            )));
        }

        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<Event>();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(ev) = res {
                let _ = raw_tx.send(ev);
            }
        })
        .map_err(|e| HashiError::Connection(format!("Dateisystem-Watcher Fehler: {e}")))?;

        watcher
            .watch(&local_root, RecursiveMode::Recursive)
            .map_err(|e| HashiError::Connection(format!("Ordner überwachen fehlgeschlagen: {e}")))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);

        let _ = event_tx.send(AutoSyncEvent::Started {
            local_dir: local_root.to_string_lossy().into_owned(),
            remote_dir: config.remote_dir.clone(),
        });

        tokio::spawn(async move {
            let debounce = Duration::from_millis(config.debounce_ms.max(100));
            let mut pending_uploads: HashMap<PathBuf, Instant> = HashMap::new();
            let mut pending_deletes: HashMap<PathBuf, Instant> = HashMap::new();
            let reported = Arc::new(Mutex::new(HashSet::new()));
            let mut created_remote_dirs: HashSet<String> = HashSet::new();
            let mut tick = tokio::time::interval(Duration::from_millis(120));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }

                tokio::select! {
                    maybe_ev = raw_rx.recv() => {
                        let Some(ev) = maybe_ev else { break; };
                        let now = Instant::now();
                        let appeared = matches!(
                            ev.kind,
                            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
                        );
                        match ev.kind {
                            EventKind::Create(_) | EventKind::Modify(_) => {
                                for path in ev.paths {
                                    if should_ignore(&local_root, &path, &config.ignore_patterns) {
                                        continue;
                                    }
                                    // A folder that was moved or copied here may only be
                                    // announced itself, not its contents. Other changes to a
                                    // folder say nothing about the files in it.
                                    let files = if !path.is_dir() {
                                        vec![path]
                                    } else if appeared {
                                        files_below(&path, |p| {
                                            should_ignore(&local_root, p, &config.ignore_patterns)
                                        })
                                    } else {
                                        continue;
                                    };
                                    for file in files {
                                        pending_deletes.remove(&file);
                                        pending_uploads.insert(file, now);
                                    }
                                }
                            }
                            EventKind::Remove(_) if config.propagate_deletes => {
                                for path in ev.paths {
                                    if should_ignore(&local_root, &path, &config.ignore_patterns) {
                                        continue;
                                    }
                                    pending_uploads.remove(&path);
                                    pending_deletes.insert(path, now);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ = tick.tick() => {
                        let now = Instant::now();

                        // Flush debounced uploads
                        let ready_uploads: Vec<PathBuf> = pending_uploads
                            .iter()
                            .filter(|(_, ts)| now.duration_since(**ts) >= debounce)
                            .map(|(p, _)| p.clone())
                            .collect();

                        for path in ready_uploads {
                            pending_uploads.remove(&path);
                            if !path.is_file() {
                                continue;
                            }
                            let Some((rel, remote_path)) =
                                map_to_remote_path(&local_root, &path, &config.remote_dir)
                            else {
                                continue;
                            };

                            // Ensure the remote folder exists
                            if let Some(parent_remote) = remote_parent_dir(&remote_path)
                                && !created_remote_dirs.contains(&parent_remote)
                            {
                                if let Err(e) = ensure_remote_dir(client.as_ref(), &parent_remote).await {
                                    let _ = event_tx.send(AutoSyncEvent::Error(format!(
                                        "AutoSync: Ordner für {rel} fehlt: {e}"
                                    )));
                                    continue;
                                }
                                created_remote_dirs.insert(parent_remote);
                            }

                            let id = transfer_mgr.enqueue_upload(
                                Arc::clone(&client),
                                path,
                                remote_path.clone(),
                            );
                            if !reported.lock().unwrap().insert(id) {
                                continue; // merged into an upload that is already watched
                            }
                            let done = transfer_mgr.completion(id);
                            let (event_tx, reported) = (event_tx.clone(), Arc::clone(&reported));
                            tokio::spawn(async move {
                                let status = done.await;
                                reported.lock().unwrap().remove(&id);
                                let _ = match status {
                                    Ok(TransferStatus::Completed) => {
                                        event_tx.send(AutoSyncEvent::SyncedFile {
                                            relative_path: rel,
                                            remote_path,
                                        })
                                    }
                                    Ok(TransferStatus::Failed(err)) => event_tx.send(
                                        AutoSyncEvent::Error(format!("AutoSync: {rel}: {err}")),
                                    ),
                                    _ => Ok(()),
                                };
                            });
                        }

                        // Flush debounced deletes (only when propagate_deletes is enabled)
                        if config.propagate_deletes {
                            let ready_deletes: Vec<PathBuf> = pending_deletes
                                .iter()
                                .filter(|(_, ts)| now.duration_since(**ts) >= debounce)
                                .map(|(p, _)| p.clone())
                                .collect();
                            for path in ready_deletes {
                                pending_deletes.remove(&path);
                                if path.exists() {
                                    continue;
                                }
                                if let Some((rel, remote_path)) =
                                    map_to_remote_path(&local_root, &path, &config.remote_dir)
                                {
                                    match client.remove_file(&remote_path).await {
                                        Ok(()) => {
                                            let _ = event_tx.send(AutoSyncEvent::DeletedRemote {
                                                relative_path: rel,
                                            });
                                        }
                                        Err(e) => {
                                            let _ = event_tx.send(AutoSyncEvent::Error(format!(
                                                "Remote löschen fehlgeschlagen ({rel}): {e}"
                                            )));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let _ = event_tx.send(AutoSyncEvent::Stopped);
        });

        Ok(Self {
            stop_flag,
            _watcher: watcher,
        })
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl Drop for AutoSyncHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// All files in `dir` and its subfolders, except ignored ones. Links to folders are not followed.
fn files_below(dir: &Path, ignore: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type() {
                _ if ignore(&path) => {}
                Ok(kind) if kind.is_dir() => dirs.push(path),
                Ok(_) => files.push(path),
                Err(_) => {}
            }
        }
    }
    files
}

fn remote_parent_dir(remote_path: &str) -> Option<String> {
    let trimmed = remote_path.trim_end_matches('/');
    let idx = trimmed.rfind('/')?;
    if idx == 0 {
        Some("/".to_string())
    } else {
        Some(trimmed[..idx].to_string())
    }
}

/// Maps a local path inside `local_root` to `(relative_posix_path, full_remote_path)`.
pub fn map_to_remote_path(
    local_root: &Path,
    local_file: &Path,
    remote_root: &str,
) -> Option<(String, String)> {
    let rel = local_file.strip_prefix(local_root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let rel_posix = parts.join("/");
    let base = remote_root.trim_end_matches('/');
    let full = if base.is_empty() {
        format!("/{rel_posix}")
    } else {
        format!("{base}/{rel_posix}")
    };
    Some((rel_posix, full))
}

/// Checks whether a changed path matches any ignored directory/suffix pattern.
pub fn should_ignore(local_root: &Path, path: &Path, patterns: &[String]) -> bool {
    let rel = path.strip_prefix(local_root).unwrap_or(path);
    for comp in rel.components() {
        if let std::path::Component::Normal(os) = comp {
            let s = os.to_string_lossy();
            for pat in patterns {
                if pat.starts_with('.') && pat.len() > 1 && s.ends_with(pat.as_str()) {
                    return true;
                }
                if pat == "~" && s.ends_with('~') {
                    return true;
                }
                if s == pat.as_str() {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_nested_local_paths_to_remote_posix_paths() {
        let root = Path::new("/home/user/site");
        let file = Path::new("/home/user/site/src/styles/main.css");
        let (rel, remote) = map_to_remote_path(root, file, "/var/www/html").unwrap();
        assert_eq!(rel, "src/styles/main.css");
        assert_eq!(remote, "/var/www/html/src/styles/main.css");

        let (_, remote_root) = map_to_remote_path(root, file, "/").unwrap();
        assert_eq!(remote_root, "/src/styles/main.css");
    }

    #[test]
    fn ignores_vcs_build_and_temp_files() {
        let root = Path::new("/proj");
        let pats = default_ignore_patterns();
        assert!(should_ignore(root, Path::new("/proj/.git/HEAD"), &pats));
        assert!(should_ignore(root, Path::new("/proj/node_modules/a/b.js"), &pats));
        assert!(should_ignore(root, Path::new("/proj/src/index.html.swp"), &pats));
        assert!(should_ignore(root, Path::new("/proj/notes.txt~"), &pats));
        assert!(!should_ignore(root, Path::new("/proj/src/app.rs"), &pats));
    }
}

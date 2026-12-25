//! Works out which files a transfer of a file or folder consists of, before anything is written.
//!
//! Splitting this from the transfer itself lets the user decide about files that would be
//! overwritten.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use uuid::Uuid;

use crate::client::{RemoteClient, ensure_remote_dir, join_remote_path};
use crate::local_fs::safe_join;
use crate::model::{FileEntry, HashiError, Result, TransferDirection};
use crate::transfer::TransferManager;

/// Guards against directory structures that never end.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub local: PathBuf,
    pub remote: String,
    pub size: u64,
    /// The target already exists and would be replaced.
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPlan {
    pub direction: TransferDirection,
    pub files: Vec<PlannedFile>,
    /// Folders to create, parents first.
    pub remote_dirs: Vec<String>,
    pub local_dirs: Vec<PathBuf>,
    /// Entries that can't be transferred, such as links to folders.
    pub skipped: Vec<String>,
}

impl TransferPlan {
    fn new(direction: TransferDirection) -> Self {
        Self {
            direction,
            files: Vec::new(),
            remote_dirs: Vec::new(),
            local_dirs: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// Names of the files that would be replaced.
    pub fn conflicts(&self) -> Vec<&str> {
        self.files
            .iter()
            .filter(|f| f.exists)
            .map(|f| f.remote.rsplit('/').next().unwrap_or(&f.remote))
            .collect()
    }

    /// Creates the folders and queues the files. Existing targets are only replaced with
    /// `overwrite`.
    pub async fn execute(
        self,
        client: &Arc<dyn RemoteClient>,
        transfers: &TransferManager,
        overwrite: bool,
    ) -> Result<Vec<Uuid>> {
        for dir in &self.remote_dirs {
            ensure_remote_dir(client.as_ref(), dir).await?;
        }
        for dir in &self.local_dirs {
            tokio::fs::create_dir_all(dir).await?;
        }
        Ok(self
            .files
            .into_iter()
            .filter(|f| overwrite || !f.exists)
            .map(|f| match self.direction {
                TransferDirection::Upload => {
                    transfers.enqueue_upload(client.clone(), f.local, f.remote)
                }
                TransferDirection::Download => {
                    transfers.enqueue_download(client.clone(), f.remote, f.local, f.size)
                }
            })
            .collect())
    }
}

/// Plans the upload of `local`, a file or folder, into `remote_dir`.
pub async fn plan_upload(
    client: &dyn RemoteClient,
    local: &Path,
    remote_dir: &str,
) -> Result<TransferPlan> {
    let mut plan = TransferPlan::new(TransferDirection::Upload);
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| HashiError::Protocol("Der Dateiname ist nicht übertragbar".into()))?;
    let remote = join_remote_path(remote_dir, name);
    let target = client.stat(&remote).await?;
    let meta = tokio::fs::metadata(local).await?;

    if !meta.is_dir() {
        if target.is_some_and(|t| t.is_dir) {
            return Err(HashiError::Protocol(format!(
                "{name} ist auf dem Server ein Ordner"
            )));
        }
        plan.files.push(PlannedFile {
            local: local.to_path_buf(),
            remote,
            size: meta.len(),
            exists: target.is_some(),
        });
        return Ok(plan);
    }
    if target.is_some_and(|t| !t.is_dir) {
        return Err(HashiError::Protocol(format!(
            "{name} ist auf dem Server eine Datei"
        )));
    }

    let mut pending = vec![(local.to_path_buf(), remote, target.is_some(), 0)];
    while let Some((dir, remote, remote_exists, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            plan.skipped.push(dir.display().to_string());
            continue;
        }
        // Whether each name in the remote folder is a folder.
        let existing: HashMap<String, bool> = if remote_exists {
            let entries = client.list_dir(&remote).await?;
            entries.into_iter().map(|e| (e.name, e.is_dir)).collect()
        } else {
            HashMap::new()
        };
        plan.remote_dirs.push(remote.clone());

        let mut entries = tokio::fs::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let is_link = entry.file_type().await.is_ok_and(|t| t.is_symlink());
            let (name, meta) = match (entry.file_name().into_string(), tokio::fs::metadata(&path).await) {
                (Ok(name), Ok(meta)) => (name, meta),
                _ => {
                    plan.skipped.push(path.display().to_string());
                    continue;
                }
            };
            let target = join_remote_path(&remote, &name);
            let target_is_dir = existing.get(&name).copied();
            if meta.is_dir() && !is_link && target_is_dir != Some(false) {
                pending.push((path, target, target_is_dir.is_some(), depth + 1));
            } else if meta.is_file() && target_is_dir != Some(true) {
                plan.files.push(PlannedFile {
                    local: path,
                    remote: target,
                    size: meta.len(),
                    exists: target_is_dir.is_some(),
                });
            } else {
                plan.skipped.push(path.display().to_string());
            }
        }
    }
    Ok(plan)
}

/// Plans the download of `entry`, a file or folder, into `local_dir`.
pub async fn plan_download(
    client: &dyn RemoteClient,
    entry: &FileEntry,
    local_dir: &Path,
) -> Result<TransferPlan> {
    let mut plan = TransferPlan::new(TransferDirection::Download);
    let local = safe_join(local_dir, &entry.name)?;
    let local_is_dir = std::fs::metadata(&local).ok().map(|m| m.is_dir());

    if !entry.is_dir {
        if local_is_dir == Some(true) {
            return Err(HashiError::Protocol(format!(
                "{} ist lokal ein Ordner",
                entry.name
            )));
        }
        plan.files.push(PlannedFile {
            exists: std::fs::symlink_metadata(&local).is_ok(),
            local,
            remote: entry.path.clone(),
            size: entry.size,
        });
        return Ok(plan);
    }
    if local_is_dir == Some(false) {
        return Err(HashiError::Protocol(format!(
            "{} ist lokal eine Datei",
            entry.name
        )));
    }

    let mut pending = vec![(entry.path.clone(), local, 0)];
    while let Some((remote, local, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            plan.skipped.push(remote);
            continue;
        }
        plan.local_dirs.push(local.clone());
        for entry in client.list_dir(&remote).await? {
            let Ok(target) = safe_join(&local, &entry.name) else {
                plan.skipped.push(entry.path);
                continue;
            };
            let local_is_dir = std::fs::metadata(&target).ok().map(|m| m.is_dir());
            if entry.is_dir && !entry.is_symlink && local_is_dir != Some(false) {
                pending.push((entry.path, target, depth + 1));
            } else if !entry.is_dir && local_is_dir != Some(true) {
                plan.files.push(PlannedFile {
                    exists: std::fs::symlink_metadata(&target).is_ok(),
                    local: target,
                    remote: entry.path,
                    size: entry.size,
                });
            } else {
                plan.skipped.push(entry.path);
            }
        }
    }
    Ok(plan)
}

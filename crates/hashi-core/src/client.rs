use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::ftp::FtpClient;
use crate::model::{
    ConnectionProfile, FileEntry, HashiError, Protocol, RemoteStat, Result, SessionInfo,
};
use crate::profiles::KnownHostsStore;
use crate::sftp::SftpClient;

/// Reports `(transferred_bytes, total_bytes)` during a file transfer.
pub type ProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Cooperative cancellation flag shared with an in-flight transfer.
pub type CancelFlag = Arc<AtomicBool>;

/// Limit for establishing a connection. Waiting for an agent approval is not part of it.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// A transfer that moves no data for this long has lost its connection.
pub(crate) const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Suffix of the temporary files transfers write to before they replace the target.
pub const PART_SUFFIX: &str = ".hashi-part";

/// Protocol-agnostic remote file client implemented by SFTP, FTP, and FTPS backends.
#[async_trait]
pub trait RemoteClient: Send + Sync {
    fn session_info(&self) -> SessionInfo;
    /// The directory the server puts the user in after login.
    async fn initial_dir(&self) -> Result<String>;
    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>>;
    /// Describes `path`, following symlinks for `is_dir`. `None` when it doesn't exist.
    async fn stat(&self, path: &str) -> Result<Option<RemoteStat>>;
    async fn mkdir(&self, path: &str) -> Result<()>;
    async fn rename(&self, from: &str, to: &str) -> Result<()>;
    async fn remove_file(&self, path: &str) -> Result<()>;
    async fn remove_dir(&self, path: &str) -> Result<()>;
    async fn chmod(&self, path: &str, mode: u32) -> Result<()>;
    /// Writes straight to `remote_path`, truncating it. Use [`RemoteClient::upload_file`].
    async fn write_remote(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64>;
    /// Reads straight into `local_path`, truncating it. Use [`RemoteClient::download_file`].
    async fn read_remote(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64>;
    async fn ping_ms(&self) -> Result<u32>;
    async fn disconnect(&self) -> Result<()>;

    /// Uploads to a temporary file next to the target and swaps it in once it is complete, so an
    /// aborted transfer never leaves a truncated file behind.
    ///
    /// Targets that a swap would alter (symlinks, files of another owner, directories that take
    /// no new files) are written in place instead.
    async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        if !tokio::fs::metadata(local_path).await?.is_file() {
            return Err(HashiError::Protocol(format!(
                "{} ist keine Datei",
                local_path.display()
            )));
        }
        let target = self.stat(remote_path).await?;
        if target.is_some_and(|t| t.is_dir) {
            return Err(HashiError::Protocol(format!(
                "{remote_path} ist auf dem Server ein Ordner"
            )));
        }

        if !target.is_some_and(|t| t.is_symlink) {
            let part = part_path(remote_path);
            match self
                .write_remote(local_path, &part, progress.clone(), cancel.clone())
                .await
            {
                Ok(bytes) => {
                    if replace_remote(self, &part, remote_path, target).await.is_ok() {
                        return Ok(bytes);
                    }
                    let _ = self.remove_file(&part).await;
                }
                Err(err) => {
                    let _ = self.remove_file(&part).await;
                    // Only a refusal by the server is worth a second attempt in place.
                    if !matches!(err, HashiError::Protocol(_)) {
                        return Err(err);
                    }
                }
            }
        }

        let result = self
            .write_remote(local_path, remote_path, progress, cancel)
            .await;
        if result.is_err() && target.is_none() {
            let _ = self.remove_file(remote_path).await;
        }
        result
    }

    /// Downloads to a temporary file next to the target and renames it once it is complete.
    async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        if local_path.is_dir() {
            return Err(HashiError::Protocol(format!(
                "{} ist lokal ein Ordner",
                local_path.display()
            )));
        }
        if let Some(parent) = local_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Write through a local symlink instead of replacing it.
        let target = tokio::fs::canonicalize(local_path)
            .await
            .unwrap_or_else(|_| local_path.to_path_buf());
        let name = target
            .file_name()
            .ok_or_else(|| HashiError::Protocol("Ungültiger Zielpfad".into()))?
            .to_string_lossy();
        let part = target.with_file_name(part_name(&name));

        let result = async {
            let bytes = self
                .read_remote(remote_path, &part, progress, cancel)
                .await?;
            if let Ok(meta) = tokio::fs::metadata(&target).await {
                let _ = tokio::fs::set_permissions(&part, meta.permissions()).await;
            }
            tokio::fs::rename(&part, &target).await?;
            Ok(bytes)
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result
    }
}

/// Moves the finished `part` onto `target`, keeping the old file until the new one is in place.
async fn replace_remote<C: RemoteClient + ?Sized>(
    client: &C,
    part: &str,
    target: &str,
    old: Option<RemoteStat>,
) -> Result<()> {
    let Some(old) = old else {
        return client.rename(part, target).await;
    };
    if old.owner.is_some() {
        let new_owner = client.stat(part).await?.and_then(|s| s.owner);
        if new_owner != old.owner {
            return Err(HashiError::Protocol("Besitzer würde sich ändern".into()));
        }
    }
    if let Some(mode) = old.mode {
        client.chmod(part, mode).await?;
    }
    // Most FTP servers replace the target; SFTP v3 refuses, so the old file steps aside first.
    if client.rename(part, target).await.is_ok() {
        return Ok(());
    }
    let backup = part_path(target);
    client.rename(target, &backup).await?;
    if let Err(err) = client.rename(part, target).await {
        let _ = client.rename(&backup, target).await;
        return Err(err);
    }
    let _ = client.remove_file(&backup).await;
    Ok(())
}

fn part_name(name: &str) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    // Leave room for the affixes: file systems cap names at 255 bytes.
    let mut end = name.len().min(200);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!(".{}.{}{PART_SUFFIX}", &name[..end], &id[..8])
}

fn part_path(remote_path: &str) -> String {
    match remote_path.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/{}", part_name(name)),
        None => part_name(remote_path),
    }
}

pub(crate) fn join_remote_path(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// Awaits one step of a transfer, giving up when it is cancelled or stops making progress.
pub(crate) async fn transfer_step<T>(
    cancel: &CancelFlag,
    step: impl Future<Output = std::io::Result<T>>,
) -> Result<T> {
    let cancelled = async {
        while !cancel.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(HashiError::Cancelled);
    }
    tokio::select! {
        biased;
        result = step => Ok(result?),
        () = cancelled => Err(HashiError::Cancelled),
        () = tokio::time::sleep(STALL_TIMEOUT) => {
            Err(HashiError::Connection("Zeitüberschreitung bei der Übertragung".into()))
        }
    }
}

/// Bounds a connection step so an unreachable host can't hang forever.
pub(crate) async fn connect_step<T>(step: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(CONNECT_TIMEOUT, step)
        .await
        .unwrap_or_else(|_| {
            Err(HashiError::Connection(
                "Zeitüberschreitung beim Verbinden".into(),
            ))
        })
}

/// Creates `path` and its missing parents.
pub async fn ensure_remote_dir(client: &dyn RemoteClient, path: &str) -> Result<()> {
    let mut missing = Vec::new();
    let mut current = path.trim_end_matches('/');
    while !current.is_empty() {
        match client.stat(current).await? {
            Some(stat) if stat.is_dir => break,
            Some(_) => {
                return Err(HashiError::Protocol(format!("{current} ist kein Ordner")));
            }
            None => missing.push(current),
        }
        current = current.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    for dir in missing.into_iter().rev() {
        if let Err(err) = client.mkdir(dir).await {
            // Another transfer may have created it in the meantime.
            if !client.stat(dir).await?.is_some_and(|s| s.is_dir) {
                return Err(err);
            }
        }
    }
    Ok(())
}

/// Deletes a remote file, or a directory with everything in it. Symlinks are never followed.
pub async fn remove_remote(client: &dyn RemoteClient, path: &str, is_real_dir: bool) -> Result<()> {
    if !is_real_dir {
        return client.remove_file(path).await;
    }
    let mut to_scan = vec![path.to_string()];
    let mut dirs = Vec::new();
    while let Some(dir) = to_scan.pop() {
        for entry in client.list_dir(&dir).await? {
            if entry.is_dir && !entry.is_symlink {
                to_scan.push(entry.path);
            } else {
                client.remove_file(&entry.path).await?;
            }
        }
        dirs.push(dir);
    }
    for dir in dirs.into_iter().rev() {
        client.remove_dir(&dir).await?;
    }
    Ok(())
}

/// Connects to a remote server using the protocol specified in `profile`.
///
/// An SFTP server whose key isn't in `known_hosts` is refused with
/// [`HashiError::UntrustedHostKey`]; trust the reported fingerprint there and connect again.
pub async fn connect(
    profile: &ConnectionProfile,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
) -> Result<Arc<dyn RemoteClient>> {
    Ok(match profile.protocol {
        Protocol::Sftp => Arc::new(SftpClient::connect(profile, known_hosts).await?),
        Protocol::Ftp => Arc::new(FtpClient::connect(profile, false).await?),
        Protocol::Ftps => Arc::new(FtpClient::connect(profile, true).await?),
    })
}

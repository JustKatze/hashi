use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::ftp::FtpClient;
use crate::model::{ConnectionProfile, FileEntry, Protocol, Result, SessionInfo};
use crate::profiles::KnownHostsStore;
use crate::sftp::SftpClient;

/// Reports `(transferred_bytes, total_bytes)` during a file transfer.
pub type ProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Cooperative cancellation flag shared with an in-flight transfer.
pub type CancelFlag = Arc<AtomicBool>;

/// Protocol-agnostic remote file client implemented by SFTP, FTP, and FTPS backends.
#[async_trait]
pub trait RemoteClient: Send + Sync {
    fn session_info(&self) -> SessionInfo;
    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>>;
    async fn mkdir(&self, path: &str) -> Result<()>;
    async fn rename(&self, from: &str, to: &str) -> Result<()>;
    async fn remove_file(&self, path: &str) -> Result<()>;
    async fn remove_dir(&self, path: &str) -> Result<()>;
    async fn chmod(&self, path: &str, mode: u32) -> Result<()>;
    async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64>;
    async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64>;
    async fn ping_ms(&self) -> Result<u32>;
    async fn disconnect(&self) -> Result<()>;
}

/// Connects to a remote server using the protocol specified in `profile`.
pub async fn connect(
    profile: &ConnectionProfile,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
    trust_unknown: bool,
) -> Result<Arc<dyn RemoteClient>> {
    match profile.protocol {
        Protocol::Sftp => {
            let client = SftpClient::connect(profile, known_hosts, trust_unknown).await?;
            Ok(Arc::new(client))
        }
        Protocol::Ftp => {
            let client = FtpClient::connect(profile, false).await?;
            Ok(Arc::new(client))
        }
        Protocol::Ftps => {
            let client = FtpClient::connect(profile, true).await?;
            Ok(Arc::new(client))
        }
    }
}

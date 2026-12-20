use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use russh::client::{self, Handle, Handler};
use russh::Disconnect;
use russh::keys::{load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileAttributes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::client::{CancelFlag, ProgressCallback, RemoteClient};
use crate::local_fs::{expand_path, home_dir};
use crate::model::{
    format_permissions, AuthMethod, ConnectionProfile, FileEntry, HashiError, Result, SessionInfo,
};
use crate::profiles::{HostKeyTrust, KnownHostsStore};

const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct VerifiedKey {
    algorithm: String,
    fingerprint: String,
    trusted: bool,
}

#[derive(Debug, Clone)]
struct RejectedKey {
    algorithm: String,
    fingerprint: String,
}

struct HashiSshHandler {
    host: String,
    port: u16,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
    trust_unknown: bool,
    verified_key: Arc<Mutex<Option<VerifiedKey>>>,
    rejected_key: Arc<Mutex<Option<RejectedKey>>>,
}

impl Handler for HashiSshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> std::result::Result<bool, Self::Error> {
        let algorithm = server_public_key.algorithm().to_string();
        let fingerprint = server_public_key.fingerprint(HashAlg::Sha256).to_string();

        let mut store = self.known_hosts.lock().await;
        match store.check(&self.host, self.port, &fingerprint) {
            HostKeyTrust::Trusted => {
                *self.verified_key.lock().await = Some(VerifiedKey {
                    algorithm,
                    fingerprint,
                    trusted: true,
                });
                Ok(true)
            }
            HostKeyTrust::Unknown => {
                if self.trust_unknown {
                    if let Err(err) = store.trust(&self.host, self.port, fingerprint.clone()) {
                        tracing::warn!("Failed to persist known host: {err}");
                    }
                    *self.verified_key.lock().await = Some(VerifiedKey {
                        algorithm,
                        fingerprint,
                        trusted: true,
                    });
                    Ok(true)
                } else {
                    *self.rejected_key.lock().await = Some(RejectedKey {
                        algorithm,
                        fingerprint,
                    });
                    Ok(false)
                }
            }
            HostKeyTrust::Mismatch { .. } => {
                if self.trust_unknown {
                    if let Err(err) = store.trust(&self.host, self.port, fingerprint.clone()) {
                        tracing::warn!("Failed to update known host: {err}");
                    }
                    *self.verified_key.lock().await = Some(VerifiedKey {
                        algorithm,
                        fingerprint,
                        trusted: true,
                    });
                    Ok(true)
                } else {
                    *self.rejected_key.lock().await = Some(RejectedKey {
                        algorithm,
                        fingerprint,
                    });
                    Ok(false)
                }
            }
        }
    }
}

/// Pure-Rust SFTP client backed by `russh` and `russh-sftp`.
pub struct SftpClient {
    ssh: Arc<Mutex<Handle<HashiSshHandler>>>,
    sftp: Arc<SftpSession>,
    session: SessionInfo,
}

impl SftpClient {
    pub async fn connect(
        profile: &ConnectionProfile,
        known_hosts: Arc<Mutex<KnownHostsStore>>,
        trust_unknown: bool,
    ) -> Result<Self> {
        let mut config = client::Config::default();
        config.inactivity_timeout = Some(Duration::from_secs(60));
        config.keepalive_interval = Some(Duration::from_secs(30));

        let verified_key = Arc::new(Mutex::new(None));
        let rejected_key = Arc::new(Mutex::new(None));

        let handler = HashiSshHandler {
            host: profile.host.clone(),
            port: profile.port,
            known_hosts,
            trust_unknown,
            verified_key: verified_key.clone(),
            rejected_key: rejected_key.clone(),
        };

        let addr = (profile.host.as_str(), profile.port);
        let connect_start = Instant::now();
        let mut handle = match client::connect(Arc::new(config), addr, handler).await {
            Ok(h) => h,
            Err(err) => {
                if let Some(rejected) = rejected_key.lock().await.take() {
                    return Err(HashiError::UntrustedHostKey {
                        host: profile.host.clone(),
                        port: profile.port,
                        algorithm: rejected.algorithm,
                        fingerprint: rejected.fingerprint,
                    });
                }
                return Err(HashiError::Connection(err.to_string()));
            }
        };
        let latency_ms = connect_start.elapsed().as_millis() as u32;

        // Authenticate according to the configured method.
        let authed = match &profile.auth {
            AuthMethod::KeyFile { path, passphrase } => {
                let resolved = resolve_key_path(path);
                let key_pair = load_secret_key(&resolved, passphrase.as_deref())
                    .map_err(|e| HashiError::Auth(format!("Failed to load key {path}: {e}")))?;
                let best_hash = handle
                    .best_supported_rsa_hash()
                    .await
                    .ok()
                    .flatten()
                    .flatten();
                let key_with_hash = PrivateKeyWithHashAlg::new(Arc::new(key_pair), best_hash);
                handle
                    .authenticate_publickey(&profile.username, key_with_hash)
                    .await
                    .map_err(|e| HashiError::Auth(e.to_string()))?
                    .success()
            }
            AuthMethod::Password(password) => handle
                .authenticate_password(&profile.username, password)
                .await
                .map_err(|e| HashiError::Auth(e.to_string()))?
                .success(),
            AuthMethod::Agent {
                source,
                key_fingerprint,
                ..
            } => {
                let source = source.clone();
                let key_fingerprint = key_fingerprint.clone();
                let mut agent = crate::agent::connect_agent(&source).await?;
                let identities = agent.request_identities().await.map_err(|e| {
                    HashiError::Auth(format!(
                        "Konnte Keys von {} nicht abrufen: {e}",
                        source.label()
                    ))
                })?;

                if identities.is_empty() {
                    return Err(HashiError::Auth(format!(
                        "Keine SSH-Keys in {} gefunden",
                        source.label()
                    )));
                }

                let best_hash = handle
                    .best_supported_rsa_hash()
                    .await
                    .ok()
                    .flatten()
                    .flatten();

                let candidates: Vec<PublicKey> = if let Some(target_fp) = key_fingerprint {
                    let matched: Vec<PublicKey> = identities
                        .into_iter()
                        .filter(|k| k.fingerprint(HashAlg::Sha256).to_string() == target_fp)
                        .collect();
                    if matched.is_empty() {
                        return Err(HashiError::Auth(format!(
                            "Ausgewählter Key ({target_fp}) nicht in {} gefunden",
                            source.label()
                        )));
                    }
                    matched
                } else {
                    identities
                };

                let mut accepted = false;
                for key in candidates {
                    let res = handle
                        .authenticate_publickey_with(&profile.username, key, best_hash, &mut agent)
                        .await
                        .map_err(|e| {
                            HashiError::Auth(format!(
                                "Signatur über {} fehlgeschlagen: {e}",
                                source.label()
                            ))
                        })?;
                    if res.success() {
                        accepted = true;
                        break;
                    }
                }
                accepted
            }
        };

        if !authed {
            return Err(HashiError::Auth("Authentication rejected by server".to_string()));
        }

        // Open SFTP subsystem channel.
        let channel = handle
            .channel_open_session()
            .await
            .map_err(|e| HashiError::Protocol(format!("SSH channel error: {e}")))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| HashiError::Protocol(format!("SFTP subsystem error: {e}")))?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| HashiError::Protocol(format!("SFTP init error: {e}")))?;

        let key_info = verified_key.lock().await.clone();
        let (cipher, fingerprint, host_key_trusted) = match key_info {
            Some(k) => (k.algorithm, k.fingerprint, k.trusted),
            None => ("ssh".to_string(), String::new(), false),
        };

        let session = SessionInfo {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            protocol: profile.protocol,
            host: profile.host.clone(),
            port: profile.port,
            cipher,
            fingerprint,
            host_key_trusted,
            connected_at: Utc::now(),
            latency_ms: Some(latency_ms),
        };

        Ok(Self {
            ssh: Arc::new(Mutex::new(handle)),
            sftp: Arc::new(sftp),
            session,
        })
    }
}

#[async_trait]
impl RemoteClient for SftpClient {
    fn session_info(&self) -> SessionInfo {
        self.session.clone()
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>> {
        let dir = self
            .sftp
            .read_dir(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        let mut entries = Vec::new();
        for item in dir {
            let name = item.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let attrs = item.metadata();
            let is_dir = attrs.is_dir();
            let is_symlink = attrs.is_symlink();
            let size = if is_dir { 0 } else { attrs.len() };
            let modified = attrs
                .mtime
                .and_then(|ts| DateTime::<Utc>::from_timestamp(ts as i64, 0));
            let mode = attrs.permissions.map(|p| p & 0o777);
            let permissions = mode.map(|m| format_permissions(m, is_dir));
            let full_path = join_remote_path(path, &name);

            entries.push(FileEntry {
                name,
                path: full_path,
                is_dir,
                is_symlink,
                size,
                modified,
                permissions,
                mode,
            });
        }

        Ok(entries)
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        self.sftp
            .create_dir(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.sftp
            .rename(from, to)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        self.sftp
            .remove_file(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        self.sftp
            .remove_dir(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode & 0o777);
        self.sftp
            .set_metadata(path, attrs)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        let mut local = tokio::fs::File::open(local_path).await?;
        let total = local.metadata().await?.len();

        let mut remote = self
            .sftp
            .create(remote_path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = remote.shutdown().await;
                return Err(HashiError::Cancelled);
            }
            let n = local.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            remote.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }

        remote.flush().await?;
        remote.shutdown().await?;
        Ok(transferred)
    }

    async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        let total = self
            .sftp
            .metadata(remote_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let mut remote = self
            .sftp
            .open(remote_path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let mut local = tokio::fs::File::create(local_path).await?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = local.shutdown().await;
                return Err(HashiError::Cancelled);
            }
            let n = remote.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }

        local.flush().await?;
        local.shutdown().await?;
        Ok(transferred)
    }

    async fn ping_ms(&self) -> Result<u32> {
        let start = Instant::now();
        self.sftp
            .canonicalize(".")
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;
        Ok(start.elapsed().as_millis() as u32)
    }

    async fn disconnect(&self) -> Result<()> {
        let _ = self.sftp.close().await;
        let handle = self.ssh.lock().await;
        let _ = handle
            .disconnect(Disconnect::ByApplication, "Hashi disconnect", "en")
            .await;
        Ok(())
    }
}

fn resolve_key_path(raw: &str) -> PathBuf {
    let expanded = expand_path(raw);
    if expanded.exists() || expanded.is_absolute() {
        return expanded;
    }
    let ssh_candidate = home_dir().join(".ssh").join(raw);
    if ssh_candidate.exists() {
        ssh_candidate
    } else {
        expanded
    }
}

fn join_remote_path(dir: &str, name: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        format!("/{name}")
    } else {
        format!("{trimmed}/{name}")
    }
}

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use russh::client::{self, Handle, Handler};
use russh::Disconnect;
use russh::keys::{load_secret_key, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::client::{
    connect_step, join_remote_path, transfer_step, CancelFlag, ProgressCallback, RemoteClient,
};
use crate::local_fs::{expand_path, home_dir, is_plain_name};
use crate::model::{
    format_permissions, AuthMethod, ConnectionProfile, FileEntry, HashiError, RemoteStat, Result,
    SessionInfo,
};
use crate::profiles::{HostKeyTrust, KnownHostsStore};

const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct VerifiedKey {
    algorithm: String,
    fingerprint: String,
}

#[derive(Debug, Clone)]
struct RejectedKey {
    algorithm: String,
    fingerprint: String,
    previously_known: Option<String>,
}

struct HashiSshHandler {
    host: String,
    port: u16,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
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

        let trust = self
            .known_hosts
            .lock()
            .await
            .check(&self.host, self.port, &fingerprint);
        let previously_known = match trust {
            HostKeyTrust::Trusted => {
                *self.verified_key.lock().await = Some(VerifiedKey {
                    algorithm,
                    fingerprint,
                });
                return Ok(true);
            }
            HostKeyTrust::Unknown => None,
            HostKeyTrust::Mismatch { previous } => Some(previous),
        };
        *self.rejected_key.lock().await = Some(RejectedKey {
            algorithm,
            fingerprint,
            previously_known,
        });
        Ok(false)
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
    ) -> Result<Self> {
        // Read the key first: a missing passphrase needs no connection.
        let key_file = match &profile.auth {
            AuthMethod::KeyFile { path, passphrase } => {
                Some(load_key(path, passphrase.as_deref())?)
            }
            _ => None,
        };

        let config = client::Config {
            inactivity_timeout: Some(Duration::from_secs(60)),
            keepalive_interval: Some(Duration::from_secs(15)),
            ..Default::default()
        };

        let verified_key = Arc::new(Mutex::new(None));
        let rejected_key = Arc::new(Mutex::new(None));

        let handler = HashiSshHandler {
            host: profile.host.clone(),
            port: profile.port,
            known_hosts,
            verified_key: verified_key.clone(),
            rejected_key: rejected_key.clone(),
        };

        let addr = (profile.host.as_str(), profile.port);
        let connect_start = Instant::now();
        let connecting = connect_step(async {
            client::connect(Arc::new(config), addr, handler)
                .await
                .map_err(|e| HashiError::Connection(e.to_string()))
        });
        let mut handle = match connecting.await {
            Ok(h) => h,
            Err(err) => {
                if let Some(rejected) = rejected_key.lock().await.take() {
                    return Err(HashiError::UntrustedHostKey {
                        host: profile.host.clone(),
                        port: profile.port,
                        algorithm: rejected.algorithm,
                        fingerprint: rejected.fingerprint,
                        previously_known: rejected.previously_known,
                    });
                }
                return Err(err);
            }
        };
        let latency_ms = connect_start.elapsed().as_millis() as u32;

        // Authenticate according to the configured method.
        let authed = match &profile.auth {
            AuthMethod::KeyFile { .. } => {
                let key_pair = key_file.expect("loaded above for this method");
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
            return Err(HashiError::Auth(
                "Anmeldung vom Server abgelehnt".to_string(),
            ));
        }

        // Open SFTP subsystem channel.
        let sftp = connect_step(async {
            let channel = handle
                .channel_open_session()
                .await
                .map_err(|e| HashiError::Protocol(format!("SSH channel error: {e}")))?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| HashiError::Protocol(format!("SFTP subsystem error: {e}")))?;
            let config = russh_sftp::client::Config {
                request_timeout_secs: 30,
                ..Default::default()
            };
            SftpSession::new_with_config(channel.into_stream(), config)
                .await
                .map_err(|e| HashiError::Protocol(format!("SFTP init error: {e}")))
        })
        .await?;

        let key_info = verified_key.lock().await.clone();
        let (cipher, fingerprint, host_key_trusted) = match key_info {
            Some(k) => (k.algorithm, k.fingerprint, true),
            None => ("ssh".to_string(), String::new(), false),
        };

        let session = SessionInfo {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            protocol: profile.protocol,
            host: profile.host.clone(),
            port: profile.port,
            username: profile.username.clone(),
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

    async fn initial_dir(&self) -> Result<String> {
        self.sftp.canonicalize(".").await.map_err(sftp_error)
    }

    async fn stat(&self, path: &str) -> Result<Option<RemoteStat>> {
        let link = match self.sftp.symlink_metadata(path).await {
            Ok(attrs) => attrs,
            Err(err) if is_not_found(&err) => return Ok(None),
            Err(err) => return Err(sftp_error(err)),
        };
        let is_symlink = link.is_symlink();
        let attrs = if is_symlink {
            self.sftp.metadata(path).await.unwrap_or(link)
        } else {
            link
        };
        Ok(Some(RemoteStat {
            is_dir: attrs.is_dir(),
            is_symlink,
            size: attrs.len(),
            mode: attrs.permissions.map(|p| p & 0o7777),
            owner: attrs.uid.zip(attrs.gid),
        }))
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>> {
        let dir = self
            .sftp
            .read_dir(path)
            .await
            .map_err(sftp_error)?;

        let mut found = Vec::new();
        let mut links = JoinSet::new();
        for item in dir {
            let name = item.file_name();
            if !is_plain_name(&name) {
                tracing::warn!("Server sent an invalid file name: {name:?}");
                continue;
            }
            let full_path = join_remote_path(path, &name);
            let attrs = item.metadata();
            let is_symlink = attrs.is_symlink();
            if is_symlink {
                // Describe the target, so linked directories can be opened.
                let (index, sftp, link) = (found.len(), self.sftp.clone(), full_path.clone());
                links.spawn(async move { (index, sftp.metadata(link).await) });
            }
            found.push((name, full_path, is_symlink, attrs));
        }
        while let Some(Ok((index, target))) = links.join_next().await {
            // A dangling link keeps its own attributes and shows as a file.
            if let Ok(target) = target {
                found[index].3 = target;
            }
        }

        Ok(found
            .into_iter()
            .map(|(name, path, is_symlink, attrs)| {
                let is_dir = attrs.is_dir();
                let mode = attrs.permissions.map(|p| p & 0o777);
                FileEntry {
                    name,
                    path,
                    is_dir,
                    is_symlink,
                    size: if is_dir { 0 } else { attrs.len() },
                    modified: attrs
                        .mtime
                        .and_then(|ts| DateTime::<Utc>::from_timestamp(ts as i64, 0)),
                    permissions: mode.map(|m| format_permissions(m, is_dir)),
                    mode,
                }
            })
            .collect())
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        self.sftp
            .create_dir(path)
            .await
            .map_err(sftp_error)
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.sftp
            .rename(from, to)
            .await
            .map_err(sftp_error)
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        self.sftp
            .remove_file(path)
            .await
            .map_err(sftp_error)
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        self.sftp
            .remove_dir(path)
            .await
            .map_err(sftp_error)
    }

    async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode & 0o7777);
        self.sftp
            .set_metadata(path, attrs)
            .await
            .map_err(sftp_error)
    }

    async fn write_remote(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        let mut local = tokio::fs::File::open(local_path).await?;
        let total = local.metadata().await?.len();
        let mut remote = self.sftp.create(remote_path).await.map_err(sftp_error)?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);
        loop {
            let n = transfer_step(&cancel, local.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            transfer_step(&cancel, remote.write_all(&buf[..n])).await?;
            transferred += n as u64;
            progress(transferred, total);
        }
        transfer_step(&cancel, remote.flush()).await?;
        transfer_step(&cancel, remote.shutdown()).await?;
        Ok(transferred)
    }

    async fn read_remote(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        let mut remote = self.sftp.open(remote_path).await.map_err(sftp_error)?;
        let total = self.sftp.metadata(remote_path).await.map_or(0, |m| m.len());
        let mut local = tokio::fs::File::create(local_path).await?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);
        loop {
            let n = transfer_step(&cancel, remote.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }
        local.flush().await?;
        Ok(transferred)
    }

    async fn ping_ms(&self) -> Result<u32> {
        let start = Instant::now();
        self.sftp
            .canonicalize(".")
            .await
            .map_err(sftp_error)?;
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

fn load_key(path: &str, passphrase: Option<&str>) -> Result<PrivateKey> {
    load_secret_key(resolve_key_path(path), passphrase).map_err(|err| match err {
        russh::keys::Error::KeyIsEncrypted => HashiError::PassphraseRequired {
            path: path.to_string(),
            wrong: false,
        },
        russh::keys::Error::IO(err) => {
            HashiError::Auth(format!("Schlüssel {path} nicht lesbar: {err}"))
        }
        // The key itself was readable, so the passphrase must be what failed.
        _ if passphrase.is_some() => HashiError::PassphraseRequired {
            path: path.to_string(),
            wrong: true,
        },
        err => HashiError::Auth(format!("Schlüssel {path} nicht lesbar: {err}")),
    })
}

fn is_not_found(err: &russh_sftp::client::error::Error) -> bool {
    matches!(err, russh_sftp::client::error::Error::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

/// Refusals by the server are protocol errors; everything else means the connection failed.
fn sftp_error(err: russh_sftp::client::error::Error) -> HashiError {
    match err {
        russh_sftp::client::error::Error::Status(_) => HashiError::Protocol(err.to_string()),
        err => HashiError::Connection(err.to_string()),
    }
}

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rustls::{ClientConfig, RootCertStore};
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::client::{CancelFlag, ProgressCallback, RemoteClient};
use crate::model::{
    AuthMethod, ConnectionProfile, FileEntry, HashiError, Result, SessionInfo,
};

const CHUNK_SIZE: usize = 64 * 1024;

/// Pure-Rust FTP and explicit FTPS client backed by `suppaftp` and `rustls`.
pub struct FtpClient {
    stream: Arc<Mutex<AsyncRustlsFtpStream>>,
    session: SessionInfo,
}

impl FtpClient {
    pub async fn connect(profile: &ConnectionProfile, use_ftps: bool) -> Result<Self> {
        let addr = format!("{}:{}", profile.host, profile.port);
        let connect_start = Instant::now();

        let mut ftp = AsyncRustlsFtpStream::connect(&addr)
            .await
            .map_err(|e| HashiError::Connection(e.to_string()))?;

        let cipher = if use_ftps {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let tls_cfg = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| HashiError::Connection(format!("TLS config error: {e}")))?
                .with_root_certificates(roots)
                .with_no_client_auth();
            let tls_connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
            let connector = AsyncRustlsConnector::from(tls_connector);
            ftp = ftp
                .into_secure(connector, &profile.host)
                .await
                .map_err(|e| HashiError::Connection(format!("FTPS handshake failed: {e}")))?;
            "TLS (rustls)".to_string()
        } else {
            "Plaintext".to_string()
        };

        let password = match &profile.auth {
            AuthMethod::Password(pw) => pw.as_str(),
            AuthMethod::KeyFile { .. } | AuthMethod::Agent { .. } => {
                return Err(HashiError::Auth(
                    "FTP/FTPS requires password authentication".to_string(),
                ));
            }
        };

        let username = if profile.username.is_empty() {
            "anonymous"
        } else {
            profile.username.as_str()
        };

        ftp.login(username, password)
            .await
            .map_err(|e| HashiError::Auth(e.to_string()))?;

        let _ = ftp
            .transfer_type(suppaftp::types::FileType::Binary)
            .await;

        let latency_ms = connect_start.elapsed().as_millis() as u32;
        let session = SessionInfo {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            protocol: profile.protocol,
            host: profile.host.clone(),
            port: profile.port,
            cipher,
            fingerprint: if use_ftps {
                "WebPKI".to_string()
            } else {
                String::new()
            },
            host_key_trusted: use_ftps,
            connected_at: Utc::now(),
            latency_ms: Some(latency_ms),
        };

        Ok(Self {
            stream: Arc::new(Mutex::new(ftp)),
            session,
        })
    }
}

#[async_trait]
impl RemoteClient for FtpClient {
    fn session_info(&self) -> SessionInfo {
        self.session.clone()
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>> {
        let mut ftp = self.stream.lock().await;
        // Prefer LIST for broad compatibility; try parsing as Unix LIST or MLSD.
        let lines = ftp
            .list(Some(path))
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        let mut entries = Vec::new();
        for line in lines {
            if let Some(entry) = parse_mlsd_line(path, &line).or_else(|| parse_list_line(path, &line))
            {
                if entry.name != "." && entry.name != ".." {
                    entries.push(entry);
                }
            }
        }
        Ok(entries)
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        ftp.mkdir(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        ftp.rename(from, to)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        ftp.rm(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        ftp.rmdir(path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))
    }

    async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        let cmd = format!("CHMOD {:o} {path}", mode & 0o777);
        ftp.site(cmd)
            .await
            .map(|_| ())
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

        let mut ftp = self.stream.lock().await;
        let mut data_stream = ftp
            .put_with_stream(remote_path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = ftp.finalize_put_stream(data_stream).await;
                return Err(HashiError::Cancelled);
            }
            let n = local.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            data_stream.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }

        ftp.finalize_put_stream(data_stream)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;
        Ok(transferred)
    }

    async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let mut local = tokio::fs::File::create(local_path).await?;

        let mut ftp = self.stream.lock().await;
        let total = ftp.size(remote_path).await.unwrap_or(0) as u64;
        let mut data_stream = ftp
            .retr_as_stream(remote_path)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = ftp.finalize_retr_stream(data_stream).await;
                return Err(HashiError::Cancelled);
            }
            let n = data_stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }

        local.flush().await?;
        ftp.finalize_retr_stream(data_stream)
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;
        Ok(transferred)
    }

    async fn ping_ms(&self) -> Result<u32> {
        let mut ftp = self.stream.lock().await;
        let start = Instant::now();
        ftp.noop()
            .await
            .map_err(|e| HashiError::Protocol(e.to_string()))?;
        Ok(start.elapsed().as_millis() as u32)
    }

    async fn disconnect(&self) -> Result<()> {
        let mut ftp = self.stream.lock().await;
        let _ = ftp.quit().await;
        Ok(())
    }
}

/// Parses an FTP `LIST` line (Unix `ls -l` style) into a [`FileEntry`].
pub fn parse_list_line(dir: &str, line: &str) -> Option<FileEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with("total ") {
        return None;
    }

    // Expected: perms links owner group size month day time_or_year name...
    let mut parts = trimmed.split_whitespace();
    let perms = parts.next()?;
    if perms.len() < 10 {
        return None;
    }
    let first = perms.chars().next()?;
    let is_dir = first == 'd';
    let is_symlink = first == 'l';
    if !matches!(first, '-' | 'd' | 'l' | 'b' | 'c' | 'p' | 's') {
        return None;
    }

    let _links = parts.next()?;
    let _owner = parts.next()?;
    let _group = parts.next()?;
    let size: u64 = parts.next()?.parse().unwrap_or(0);
    let month = parts.next()?;
    let day = parts.next()?;
    let time_or_year = parts.next()?;

    let rest: Vec<&str> = parts.collect();
    if rest.is_empty() {
        return None;
    }
    let raw_name = rest.join(" ");
    let name = if is_symlink {
        raw_name
            .split(" -> ")
            .next()
            .unwrap_or(&raw_name)
            .to_string()
    } else {
        raw_name
    };

    let mode = parse_unix_perm_mode(&perms[1..10]);
    let modified = parse_unix_list_date(month, day, time_or_year);
    let path = join_remote_path(dir, &name);

    Some(FileEntry {
        name,
        path,
        is_dir,
        is_symlink,
        size: if is_dir { 0 } else { size },
        modified,
        permissions: Some(perms[..10].to_string()),
        mode,
    })
}

/// Parses an FTP `MLSD` fact line (e.g. `type=file;size=123;modify=20261220153000; foo.txt`).
pub fn parse_mlsd_line(dir: &str, line: &str) -> Option<FileEntry> {
    let (facts_str, name) = line.trim_end().split_once(' ')?;
    if !facts_str.contains('=') {
        return None;
    }
    let name = name.trim();
    if name.is_empty() {
        return None;
    }

    let mut is_dir = false;
    let mut is_symlink = false;
    let mut size = 0u64;
    let mut modified = None;
    let mut mode = None;

    for fact in facts_str.split(';').filter(|f| !f.is_empty()) {
        if let Some((k, v)) = fact.split_once('=') {
            match k.to_ascii_lowercase().as_str() {
                "type" => match v.to_ascii_lowercase().as_str() {
                    "dir" | "cdir" | "pdir" => is_dir = true,
                    "os.unix=symlink" => is_symlink = true,
                    _ => {}
                },
                "size" => size = v.parse().unwrap_or(0),
                "modify" => modified = parse_mlsd_time(v),
                "unix.mode" => mode = u32::from_str_radix(v, 8).ok().map(|m| m & 0o777),
                _ => {}
            }
        }
    }

    let permissions = mode.map(|m| crate::model::format_permissions(m, is_dir));
    let path = join_remote_path(dir, name);

    Some(FileEntry {
        name: name.to_string(),
        path,
        is_dir,
        is_symlink,
        size: if is_dir { 0 } else { size },
        modified,
        permissions,
        mode,
    })
}

fn parse_unix_perm_mode(rwx: &str) -> Option<u32> {
    let bytes = rwx.as_bytes();
    if bytes.len() < 9 {
        return None;
    }
    let mut mode = 0u32;
    for (idx, bit) in [
        0o400, 0o200, 0o100, 0o040, 0o020, 0o010, 0o004, 0o002, 0o001,
    ]
    .iter()
    .enumerate()
    {
        if bytes[idx] != b'-' {
            mode |= bit;
        }
    }
    Some(mode)
}

fn parse_unix_list_date(month: &str, day: &str, time_or_year: &str) -> Option<DateTime<Utc>> {
    let m = match month.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let d: u32 = day.parse().ok()?;
    if time_or_year.contains(':') {
        let mut hm = time_or_year.split(':');
        let hour: u32 = hm.next()?.parse().ok()?;
        let min: u32 = hm.next()?.parse().ok()?;
        let year = Utc::now().format("%Y").to_string().parse::<i32>().ok()?;
        let date = NaiveDate::from_ymd_opt(year, m, d)?;
        let time = NaiveTime::from_hms_opt(hour, min, 0)?;
        Some(DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDateTime::new(date, time),
            Utc,
        ))
    } else {
        let year: i32 = time_or_year.parse().ok()?;
        let date = NaiveDate::from_ymd_opt(year, m, d)?;
        let time = NaiveTime::from_hms_opt(0, 0, 0)?;
        Some(DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDateTime::new(date, time),
            Utc,
        ))
    }
}

fn parse_mlsd_time(val: &str) -> Option<DateTime<Utc>> {
    if val.len() < 14 {
        return None;
    }
    let dt = NaiveDateTime::parse_from_str(&val[..14], "%Y%m%d%H%M%S").ok()?;
    Some(DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
}

fn join_remote_path(dir: &str, name: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        format!("/{name}")
    } else {
        format!("{trimmed}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_unix_list_entries() {
        let dir_line = "drwxr-xr-x 2 deploy www 4096 Dec 20 14:30 assets";
        let entry = parse_list_line("/var/www", dir_line).unwrap();
        assert_eq!(entry.name, "assets");
        assert_eq!(entry.path, "/var/www/assets");
        assert!(entry.is_dir);
        assert_eq!(entry.mode, Some(0o755));

        let file_line = "-rw-r--r-- 1 deploy www 2048 Dec 20 2025 index.html";
        let entry = parse_list_line("/var/www", file_line).unwrap();
        assert_eq!(entry.name, "index.html");
        assert!(!entry.is_dir);
        assert_eq!(entry.size, 2048);
        assert_eq!(entry.mode, Some(0o644));
        assert!(entry.modified.is_some());
    }

    #[test]
    fn parse_mlsd_entries() {
        let line = "type=file;size=512;modify=20261220153000;unix.mode=0644; app.js";
        let entry = parse_mlsd_line("/", line).unwrap();
        assert_eq!(entry.name, "app.js");
        assert_eq!(entry.path, "/app.js");
        assert!(!entry.is_dir);
        assert_eq!(entry.size, 512);
        assert_eq!(entry.mode, Some(0o644));
        assert!(entry.modified.is_some());
    }
}

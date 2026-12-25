use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rustls::{ClientConfig, RootCertStore};
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream};
use suppaftp::{FtpError, FtpResult, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, Notify};

use crate::client::{
    connect_step, join_remote_path, transfer_step, CancelFlag, ProgressCallback, RemoteClient,
    STALL_TIMEOUT,
};
use crate::local_fs::is_plain_name;
use crate::model::{
    AuthMethod, ConnectionProfile, FileEntry, HashiError, RemoteStat, Result, SessionInfo,
};

const CHUNK_SIZE: usize = 64 * 1024;

/// Each symlink in a listing costs a round trip to resolve; beyond this they stay files.
const MAX_LINK_PROBES: usize = 64;

/// A logged-in control connection.
type Session = AsyncRustlsFtpStream;

/// Everything needed to open another connection to the same server.
struct Login {
    host: String,
    port: u16,
    username: String,
    password: String,
    use_ftps: bool,
}

impl Login {
    async fn open(&self) -> Result<Session> {
        connect_step(async {
            let mut ftp = Session::connect((self.host.as_str(), self.port))
                .await
                .map_err(|e| HashiError::Connection(e.to_string()))?;

            if self.use_ftps {
                let mut roots = RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                // Deprecated for lacking post-quantum key exchange; the alternative, aws-lc, would
                // add a C toolchain to the build.
                #[allow(deprecated)]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let tls_cfg = ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .map_err(|e| HashiError::Connection(format!("TLS config error: {e}")))?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let connector =
                    AsyncRustlsConnector::from(tokio_rustls::TlsConnector::from(Arc::new(tls_cfg)));
                ftp = ftp
                    .into_secure(connector, &self.host)
                    .await
                    .map_err(|e| HashiError::Connection(format!("FTPS handshake failed: {e}")))?;
            }

            ftp.login(self.username.as_str(), self.password.as_str())
                .await
                .map_err(|e| match e {
                    FtpError::UnexpectedResponse(_) => HashiError::Auth(e.to_string()),
                    e => HashiError::Connection(e.to_string()),
                })?;
            ftp.transfer_type(suppaftp::types::FileType::Binary)
                .await
                .map_err(ftp_error)?;
            Ok(ftp)
        })
        .await
    }
}

/// Connections used for transfers. FTP carries one command at a time per connection, so every
/// parallel transfer needs its own.
#[derive(Default)]
struct Pool {
    idle: Vec<Session>,
    in_use: usize,
}

/// Pure-Rust FTP and explicit FTPS client backed by `suppaftp` and `rustls`.
pub struct FtpClient {
    login: Login,
    /// Reserved for browsing, so listing a directory never waits for a transfer. `None` after a
    /// failure that may have left the connection out of step; the next command reconnects.
    control: Mutex<Option<Session>>,
    pool: std::sync::Mutex<Pool>,
    released: Notify,
    session: SessionInfo,
}

/// Counts a transfer connection as used until it is dropped, even if the transfer is aborted.
struct Lease<'a>(&'a FtpClient);

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.0.pool.lock().unwrap().in_use -= 1;
        self.0.released.notify_waiters();
    }
}

impl FtpClient {
    pub async fn connect(profile: &ConnectionProfile, use_ftps: bool) -> Result<Self> {
        let AuthMethod::Password(password) = &profile.auth else {
            return Err(HashiError::Auth(
                "FTP/FTPS benötigt eine Anmeldung mit Passwort".to_string(),
            ));
        };
        let login = Login {
            host: profile.host.clone(),
            port: profile.port,
            username: if profile.username.is_empty() {
                "anonymous".to_string()
            } else {
                profile.username.clone()
            },
            password: password.clone(),
            use_ftps,
        };

        let connect_start = Instant::now();
        let control = login.open().await?;
        let latency_ms = connect_start.elapsed().as_millis() as u32;

        let session = SessionInfo {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            protocol: profile.protocol,
            host: profile.host.clone(),
            port: profile.port,
            username: login.username.clone(),
            cipher: if use_ftps { "TLS (rustls)" } else { "Plaintext" }.to_string(),
            fingerprint: if use_ftps { "WebPKI" } else { "" }.to_string(),
            host_key_trusted: use_ftps,
            connected_at: Utc::now(),
            latency_ms: Some(latency_ms),
        };

        Ok(Self {
            login,
            control: Mutex::new(Some(control)),
            pool: std::sync::Mutex::default(),
            released: Notify::new(),
            session,
        })
    }

    /// Runs `command` on the browsing connection, reconnecting first if it was lost.
    async fn with_control<T>(
        &self,
        command: impl AsyncFnOnce(&mut Session) -> FtpResult<T>,
    ) -> Result<T> {
        let mut slot = self.control.lock().await;
        // Taken out while in use: if this call is cancelled or fails halfway, the connection is
        // dropped instead of answering the next command with a stale reply.
        let mut ftp = match slot.take() {
            Some(ftp) => ftp,
            None => self.login.open().await?,
        };
        let result = tokio::time::timeout(STALL_TIMEOUT, command(&mut ftp))
            .await
            .map_err(|_| HashiError::Connection("Zeitüberschreitung".into()))?;
        if result.is_ok() || matches!(&result, Err(FtpError::UnexpectedResponse(r)) if r.status != Status::NotAvailable)
        {
            *slot = Some(ftp);
        }
        result.map_err(ftp_error)
    }

    /// Takes an idle transfer connection or opens one. If the server allows no more connections,
    /// waits for a running transfer to finish.
    async fn transfer_session(&self, cancel: &CancelFlag) -> Result<(Session, Lease<'_>)> {
        loop {
            let (idle, others) = {
                let mut pool = self.pool.lock().unwrap();
                pool.in_use += 1;
                (pool.idle.pop(), pool.in_use > 1)
            };
            let lease = Lease(self);
            if let Some(mut ftp) = idle {
                // The server may have closed it in the meantime.
                let alive = tokio::time::timeout(Duration::from_secs(5), ftp.noop()).await;
                if matches!(alive, Ok(Ok(()))) {
                    return Ok((ftp, lease));
                }
                continue;
            }
            match self.login.open().await {
                Ok(ftp) => return Ok((ftp, lease)),
                Err(err) if !others => return Err(err),
                Err(err) => tracing::debug!("No further FTP connection: {err}"),
            }
            // Returning our own lease wakes `released`, so start waiting only after that.
            drop(lease);
            let next = self.released.notified();
            transfer_step(cancel, async {
                tokio::select! {
                    () = next => {}
                    () = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                Ok(())
            })
            .await?;
        }
    }

    fn release(&self, ftp: Session) {
        self.pool.lock().unwrap().idle.push(ftp);
    }
}

#[async_trait]
impl RemoteClient for FtpClient {
    fn session_info(&self) -> SessionInfo {
        self.session.clone()
    }

    async fn initial_dir(&self) -> Result<String> {
        self.with_control(async |ftp| ftp.pwd().await).await
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<FileEntry>> {
        check_path(path)?;
        let mut slot = self.control.lock().await;
        let mut ftp = match slot.take() {
            Some(ftp) => ftp,
            None => self.login.open().await?,
        };
        // A failed LIST leaves `suppaftp` believing the data connection is still open, so the
        // connection only goes back on success.
        let lines = tokio::time::timeout(STALL_TIMEOUT, ftp.list(Some(path)))
            .await
            .map_err(|_| HashiError::Connection("Zeitüberschreitung".into()))?
            .map_err(ftp_error)?;

        let mut entries: Vec<FileEntry> = lines
            .iter()
            .filter_map(|line| parse_mlsd_line(path, line).or_else(|| parse_list_line(path, line)))
            .filter(|entry| is_plain_name(&entry.name))
            .collect();

        // LIST doesn't say what a link points to; entering it does. Paths are always absolute, so
        // the working directory doesn't matter afterwards.
        for entry in entries.iter_mut().filter(|e| e.is_symlink).take(MAX_LINK_PROBES) {
            match ftp.cwd(&entry.path).await {
                Ok(()) => entry.is_dir = true,
                Err(FtpError::UnexpectedResponse(_)) => {}
                Err(err) => return Err(ftp_error(err)),
            }
        }
        *slot = Some(ftp);
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<Option<RemoteStat>> {
        check_path(path)?;
        let (dir, name) = match path.trim_end_matches('/').rsplit_once('/') {
            Some((dir, name)) => (if dir.is_empty() { "/" } else { dir }, name),
            None => {
                // The root itself.
                return Ok(Some(RemoteStat {
                    is_dir: true,
                    is_symlink: false,
                    size: 0,
                    mode: None,
                    owner: None,
                }));
            }
        };
        // MLST is one round trip but optional, and doesn't report links reliably; only trust it
        // to say that something is missing or a directory.
        if let Ok(line) = self
            .with_control(async |ftp| ftp.mlst(Some(path)).await)
            .await
            && let Some(entry) = parse_mlsd_line(dir, &line)
            && entry.is_dir
        {
            return Ok(Some(remote_stat(&entry)));
        }
        let siblings = match self.list_dir(dir).await {
            Ok(siblings) => siblings,
            Err(HashiError::Protocol(_)) => return Ok(None),
            Err(err) => return Err(err),
        };
        Ok(siblings.iter().find(|e| e.name == name).map(remote_stat))
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        check_path(path)?;
        self.with_control(async |ftp| ftp.mkdir(path).await).await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        check_path(from)?;
        check_path(to)?;
        self.with_control(async |ftp| ftp.rename(from, to).await)
            .await
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        check_path(path)?;
        self.with_control(async |ftp| ftp.rm(path).await).await
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        check_path(path)?;
        self.with_control(async |ftp| ftp.rmdir(path).await).await
    }

    async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        check_path(path)?;
        let cmd = format!("CHMOD {:o} {path}", mode & 0o777);
        self.with_control(async |ftp| ftp.site(cmd).await.map(|_| ()))
            .await
    }

    async fn write_remote(
        &self,
        local_path: &Path,
        remote_path: &str,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        check_path(remote_path)?;
        let mut local = tokio::fs::File::open(local_path).await?;
        let total = local.metadata().await?.len();

        // On any error below the connection is dropped, which also aborts the transfer.
        let (mut ftp, _lease) = self.transfer_session(&cancel).await?;
        let mut data = ftp_step(&cancel, ftp.put_with_stream(remote_path)).await?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);
        loop {
            let n = transfer_step(&cancel, local.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            transfer_step(&cancel, data.write_all(&buf[..n])).await?;
            transferred += n as u64;
            progress(transferred, total);
        }
        ftp_step(&cancel, ftp.finalize_put_stream(data)).await?;
        self.release(ftp);
        Ok(transferred)
    }

    async fn read_remote(
        &self,
        remote_path: &str,
        local_path: &Path,
        progress: ProgressCallback,
        cancel: CancelFlag,
    ) -> Result<u64> {
        check_path(remote_path)?;
        let (mut ftp, _lease) = self.transfer_session(&cancel).await?;
        // SIZE is optional.
        let total = ftp_step(&cancel, ftp.size(remote_path)).await.unwrap_or(0) as u64;
        let mut data = ftp_step(&cancel, ftp.retr_as_stream(remote_path)).await?;
        let mut local = tokio::fs::File::create(local_path).await?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        progress(0, total);
        loop {
            let n = transfer_step(&cancel, data.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            local.write_all(&buf[..n]).await?;
            transferred += n as u64;
            progress(transferred, total);
        }
        local.flush().await?;
        // Reports an aborted transfer, which on the data connection looks like a normal end.
        ftp_step(&cancel, ftp.finalize_retr_stream(data)).await?;
        self.release(ftp);
        Ok(transferred)
    }

    async fn ping_ms(&self) -> Result<u32> {
        let start = Instant::now();
        self.with_control(async |ftp| ftp.noop().await).await?;
        Ok(start.elapsed().as_millis() as u32)
    }

    async fn disconnect(&self) -> Result<()> {
        let control = self.control.lock().await.take();
        let idle = std::mem::take(&mut self.pool.lock().unwrap().idle);
        for mut ftp in control.into_iter().chain(idle) {
            let _ = tokio::time::timeout(Duration::from_secs(2), ftp.quit()).await;
        }
        Ok(())
    }
}

/// [`transfer_step`] for commands on a transfer connection.
async fn ftp_step<T>(
    cancel: &CancelFlag,
    command: impl Future<Output = FtpResult<T>>,
) -> Result<T> {
    transfer_step(cancel, async { Ok(command.await) })
        .await?
        .map_err(ftp_error)
}

/// Refusals by the server are protocol errors; everything else means the connection failed.
fn ftp_error(err: FtpError) -> HashiError {
    match err {
        FtpError::UnexpectedResponse(ref r) if r.status != Status::NotAvailable => {
            HashiError::Protocol(err.to_string().trim_end().to_string())
        }
        err => HashiError::Connection(err.to_string()),
    }
}

/// A line break in a path would end the command and start another one.
fn check_path(path: &str) -> Result<()> {
    if path.contains(['\r', '\n', '\0']) {
        return Err(HashiError::Protocol(format!("Unzulässiger Pfad: {path:?}")));
    }
    Ok(())
}

fn remote_stat(entry: &FileEntry) -> RemoteStat {
    RemoteStat {
        is_dir: entry.is_dir,
        is_symlink: entry.is_symlink,
        size: entry.size,
        mode: entry.mode,
        owner: None,
    }
}

/// Parses an FTP `LIST` line (Unix `ls -l` style) into a [`FileEntry`].
pub fn parse_list_line(dir: &str, line: &str) -> Option<FileEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with("total ") {
        return None;
    }

    // Expected: perms links owner group size month day time_or_year name...
    let mut rest = trimmed;
    let mut next_field = || {
        let end = rest.find(char::is_whitespace)?;
        let (field, tail) = rest.split_at(end);
        rest = tail.trim_start();
        Some(field)
    };
    let perms = next_field()?;
    if perms.len() < 10 {
        return None;
    }
    let first = perms.chars().next()?;
    let is_dir = first == 'd';
    let is_symlink = first == 'l';
    if !matches!(first, '-' | 'd' | 'l' | 'b' | 'c' | 'p' | 's') {
        return None;
    }

    let _links = next_field()?;
    let _owner = next_field()?;
    let _group = next_field()?;
    let size: u64 = next_field()?.parse().unwrap_or(0);
    let month = next_field()?;
    let day = next_field()?;
    let time_or_year = next_field()?;

    // The name is everything that's left, including repeated spaces.
    let raw_name = rest;
    if raw_name.is_empty() {
        return None;
    }
    let name = if is_symlink {
        raw_name
            .split(" -> ")
            .next()
            .unwrap_or(raw_name)
            .to_string()
    } else {
        raw_name.to_string()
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
        // Without a year the date is within the last months, so a future one is from last year.
        let today = Utc::now().date_naive();
        let mut date = NaiveDate::from_ymd_opt(today.year(), m, d)?;
        if date > today + chrono::Days::new(1) {
            date = NaiveDate::from_ymd_opt(today.year() - 1, m, d)?;
        }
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

        let spaced = "-rw-r--r-- 1 deploy www 1 Dec 20 2025 two  spaces.txt";
        assert_eq!(parse_list_line("/", spaced).unwrap().name, "two  spaces.txt");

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

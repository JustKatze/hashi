use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum HashiError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Connection failed: {0}")]
    Connection(String),
    #[error("Authentication failed: {0}")]
    Auth(String),
    /// The server key is unknown, or (`previously_known` is set) differs from the trusted one.
    #[error("Host key not trusted: {fingerprint}")]
    UntrustedHostKey {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        previously_known: Option<String>,
    },
    /// The key file is encrypted. `wrong` is set when a supplied passphrase did not unlock it.
    #[error("Passphrase required for {path}")]
    PassphraseRequired { path: String, wrong: bool },
    #[error("Protocol error: {0}")]
    Protocol(String),
    #[error("Not connected")]
    NotConnected,
    #[error("Transfer cancelled")]
    Cancelled,
    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, HashiError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    Sftp,
    Ftp,
    Ftps,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Protocol::Sftp, Protocol::Ftp, Protocol::Ftps];

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Sftp => "SFTP",
            Protocol::Ftp => "FTP",
            Protocol::Ftps => "FTPS",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Sftp => 22,
            Protocol::Ftp => 21,
            Protocol::Ftps => 21,
        }
    }

    pub fn from_label(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "FTP" => Protocol::Ftp,
            "FTPS" => Protocol::Ftps,
            _ => Protocol::Sftp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentSource {
    /// Automatically probe 1Password, Bitwarden, and System SSH agent.
    Auto,
    /// 1Password built-in SSH agent (macOS, Linux, Windows).
    OnePassword,
    /// Bitwarden Desktop built-in SSH agent (macOS, Linux, Windows).
    Bitwarden,
    /// System SSH agent (`SSH_AUTH_SOCK` on Unix, OpenSSH Named Pipe on Windows).
    System,
    /// Explicit Unix socket path or Windows named pipe.
    Custom(String),
}

impl AgentSource {
    pub fn label(&self) -> &str {
        match self {
            AgentSource::Auto => "Auto-Agent",
            AgentSource::OnePassword => "1Password",
            AgentSource::Bitwarden => "Bitwarden",
            AgentSource::System => "SSH-Agent",
            AgentSource::Custom(p) => p.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentKeyInfo {
    pub source: AgentSource,
    pub comment: String,
    pub algorithm: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMethod {
    KeyFile {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    Password(String),
    Agent {
        source: AgentSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_fingerprint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_label: Option<String>,
    },
}

impl Default for AuthMethod {
    fn default() -> Self {
        AuthMethod::KeyFile {
            path: "id_ed25519".to_string(),
            passphrase: None,
        }
    }
}

impl AuthMethod {
    pub fn display_label(&self) -> String {
        match self {
            AuthMethod::KeyFile { path, .. } => {
                std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path)
                    .to_string()
            }
            AuthMethod::Password(_) => "Passwort".to_string(),
            AuthMethod::Agent {
                source, key_label, ..
            } => match key_label {
                Some(label) if !label.is_empty() => format!("{}: {}", source.label(), label),
                _ => source.label().to_string(),
            },
        }
    }
}

impl AuthMethod {
    /// The same method without passwords or passphrases, as it may be written to disk.
    pub fn without_secrets(&self) -> Self {
        match self {
            AuthMethod::KeyFile { path, .. } => AuthMethod::KeyFile {
                path: path.clone(),
                passphrase: None,
            },
            AuthMethod::Password(_) => AuthMethod::Password(String::new()),
            agent @ AuthMethod::Agent { .. } => agent.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionStatus {
    Connected,
    Connecting,
    Warning,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    #[serde(default)]
    pub default_remote_path: Option<String>,
    #[serde(default)]
    pub default_local_path: Option<String>,
}

impl ConnectionProfile {
    pub fn new(name: impl Into<String>, protocol: Protocol, host: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            protocol,
            host: host.into(),
            port: protocol.default_port(),
            username: String::new(),
            auth: AuthMethod::default(),
            default_remote_path: None,
            default_local_path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub permissions: Option<String>,
    pub mode: Option<u32>,
}

/// What a remote path currently is; `None` from [`crate::RemoteClient::stat`] means it is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteStat {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mode: Option<u32>,
    /// `(uid, gid)` when the protocol reports numeric owners (SFTP).
    pub owner: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Name,
    Size,
    Modified,
    Permissions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub fn toggle(self) -> Self {
        match self {
            SortOrder::Asc => SortOrder::Desc,
            SortOrder::Desc => SortOrder::Asc,
        }
    }
}

pub fn sort_entries(entries: &mut [FileEntry], field: SortField, order: SortOrder) {
    entries.sort_by(|a, b| {
        // Directories always come first
        match (a.is_dir, b.is_dir) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        let cmp = match field {
            SortField::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortField::Size => a.size.cmp(&b.size),
            SortField::Modified => a.modified.cmp(&b.modified),
            SortField::Permissions => a.permissions.cmp(&b.permissions),
        };
        match order {
            SortOrder::Asc => cmp,
            SortOrder::Desc => cmp.reverse(),
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStatus {
    Queued,
    Running,
    Paused,
    Completed,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferItem {
    pub id: Uuid,
    pub file_name: String,
    pub local_path: String,
    pub remote_path: String,
    pub direction: TransferDirection,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub speed_bps: u64,
    pub status: TransferStatus,
}

impl TransferItem {
    pub fn progress_fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            if matches!(self.status, TransferStatus::Completed) {
                1.0
            } else {
                0.0
            }
        } else {
            (self.transferred_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }

    pub fn progress_percent(&self) -> u8 {
        (self.progress_fraction() * 100.0).round() as u8
    }

    pub fn display_route(&self) -> String {
        let local_parent = parent_display(&self.local_path);
        let remote_parent = parent_display(&self.remote_path);
        match self.direction {
            TransferDirection::Upload => format!("{local_parent}  →  {remote_parent}"),
            TransferDirection::Download => format!("{remote_parent}  →  {local_parent}"),
        }
    }
}

fn parent_display(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if let Some(idx) = trimmed.rfind('/') {
        if idx == 0 {
            "/".to_string()
        } else {
            trimmed[..idx].to_string()
        }
    } else {
        path.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub profile_id: String,
    pub profile_name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub cipher: String,
    pub fingerprint: String,
    pub host_key_trusted: bool,
    pub connected_at: DateTime<Utc>,
    pub latency_ms: Option<u32>,
}

impl SessionInfo {
    /// Identifies the account on the server, so work can't resume against another one.
    pub fn endpoint(&self) -> String {
        format!(
            "{}://{}@{}:{}",
            self.protocol.label(),
            self.username,
            self.host.to_ascii_lowercase(),
            self.port
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    pub previously_known: Option<String>,
}

/// Format bytes in German locale style matching the Hashi design (`51,7 MB`, `2 KB`, `14 KB`).
pub fn format_size_de(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB).replace('.', ",")
    } else if b >= MB {
        let val = b / MB;
        if val >= 100.0 {
            format!("{:.0} MB", val)
        } else {
            format!("{:.1} MB", val).replace('.', ",")
        }
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).round())
    } else {
        format!("{bytes} B")
    }
}

/// Format transfer speed in German locale style (`4,2 MB/s`, `11,8 MB/s`, `420 KB/s`).
pub fn format_speed_de(bps: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bps as f64;
    if b >= GB {
        format!("{:.1} GB/s", b / GB).replace('.', ",")
    } else if b >= MB {
        format!("{:.1} MB/s", b / MB).replace('.', ",")
    } else if b >= KB {
        format!("{:.0} KB/s", b / KB)
    } else {
        format!("{bps} B/s")
    }
}

/// Format timestamp as `DD.MM.YY` (e.g. `20.12.26`).
pub fn format_date_de(dt: Option<DateTime<Utc>>) -> String {
    match dt {
        Some(t) => t.with_timezone(&Local).format("%d.%m.%y").to_string(),
        None => "—".to_string(),
    }
}

/// Format duration as `HH:MM:SS` (e.g. `01:24:07`).
pub fn format_duration_hms(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Format POSIX mode bits into `drwxr-xr-x` / `-rw-r--r--`.
pub fn format_permissions(mode: u32, is_dir: bool) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

/// Shorten a SHA256 fingerprint for compact display (`SHA256:9f..a2`).
pub fn short_fingerprint(fp: &str) -> String {
    let body = fp.strip_prefix("SHA256:").unwrap_or(fp);
    if body.len() <= 8 {
        format!("SHA256:{body}")
    } else {
        format!("SHA256:{}..{}", &body[..2], &body[body.len() - 2..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_labels_and_ports() {
        assert_eq!(Protocol::Sftp.default_port(), 22);
        assert_eq!(Protocol::Ftp.default_port(), 21);
        assert_eq!(Protocol::Ftps.default_port(), 21);
        assert_eq!(Protocol::from_label("ftps"), Protocol::Ftps);
        assert_eq!(Protocol::from_label("FTP"), Protocol::Ftp);
        assert_eq!(Protocol::from_label("unknown"), Protocol::Sftp);
    }

    #[test]
    fn format_helpers() {
        assert_eq!(format_size_de(512), "512 B");
        assert_eq!(format_size_de(2048), "2 KB");
        assert_eq!(format_size_de(54_211_379), "51,7 MB");
        assert_eq!(format_speed_de(4_404_019), "4,2 MB/s");
        assert_eq!(format_duration_hms(5047), "01:24:07");
        assert_eq!(format_permissions(0o755, true), "drwxr-xr-x");
        assert_eq!(format_permissions(0o644, false), "-rw-r--r--");
        assert_eq!(short_fingerprint("SHA256:9f8e7d6c5b4a2"), "SHA256:9f..a2");
    }

    #[test]
    fn sort_entries_dirs_first() {
        let mut entries = vec![
            FileEntry {
                name: "zeta.txt".into(),
                path: "/zeta.txt".into(),
                is_dir: false,
                is_symlink: false,
                size: 100,
                modified: None,
                permissions: None,
                mode: None,
            },
            FileEntry {
                name: "alpha".into(),
                path: "/alpha".into(),
                is_dir: true,
                is_symlink: false,
                size: 0,
                modified: None,
                permissions: None,
                mode: None,
            },
            FileEntry {
                name: "beta.txt".into(),
                path: "/beta.txt".into(),
                is_dir: false,
                is_symlink: false,
                size: 20,
                modified: None,
                permissions: None,
                mode: None,
            },
        ];

        sort_entries(&mut entries, SortField::Name, SortOrder::Asc);
        assert_eq!(entries[0].name, "alpha");
        assert_eq!(entries[1].name, "beta.txt");
        assert_eq!(entries[2].name, "zeta.txt");

        sort_entries(&mut entries, SortField::Size, SortOrder::Desc);
        assert_eq!(entries[0].name, "alpha");
        assert_eq!(entries[1].name, "zeta.txt");
        assert_eq!(entries[2].name, "beta.txt");
    }

    #[test]
    fn transfer_item_progress_and_route() {
        let item = TransferItem {
            id: Uuid::new_v4(),
            file_name: "app.tar.gz".into(),
            local_path: "/home/dev/Projekte/app.tar.gz".into(),
            remote_path: "/var/www/app.tar.gz".into(),
            direction: TransferDirection::Upload,
            total_bytes: 200,
            transferred_bytes: 50,
            speed_bps: 1024,
            status: TransferStatus::Running,
        };
        assert_eq!(item.progress_percent(), 25);
        assert_eq!(item.display_route(), "/home/dev/Projekte  →  /var/www");
    }
}

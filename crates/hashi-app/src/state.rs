//! Application state, UI actions, demo mockup fixture, and live startup state.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use hashi_core::{
    AgentKeyInfo, AgentSource, AuthMethod, ConnectionProfile, ConnectionStatus, DetectedAgent,
    FileEntry, HostKeyPrompt, Protocol, SessionInfo, SortField, SortOrder, TransferDirection,
    TransferItem, TransferStatus, sort_entries,
};
use rune::{ColorScheme, TextEdit, Waker};
use uuid::Uuid;

use crate::bridge::{BackendCommand, Conflict, ConflictChoice};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTab {
    Queue,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveDialog {
    NewProfile,
    DeleteProfile { id: String, name: String },
    NewFolder { is_remote: bool },
    Rename { is_remote: bool, old_name: String },
    Delete { is_remote: bool, name: String, is_dir: bool },
    Chmod { name: String },
    HostKeyPrompt(HostKeyPrompt),
    Passphrase { path: String, wrong: bool },
    Overwrite(Conflict),
}

#[derive(Clone)]
pub enum UiAction {
    Connect,
    Disconnect,
    TrustHostKey(HostKeyPrompt),
    UsePassphrase(String),
    SaveNewProfile(ConnectionProfile),
    DeleteProfile(String),
    NavigateLocal(String),
    NavigateRemote(String),
    RefreshBoth,
    UploadSelected,
    DownloadSelected,
    ResolveConflict { id: u64, choice: ConflictChoice },
    CreateFolder { is_remote: bool, name: String },
    RenameItem { is_remote: bool, old_name: String, new_name: String },
    DeleteItem { is_remote: bool, name: String },
    ChmodItem { name: String, mode: u32 },
    CancelTransfer(Uuid),
    RetryTransfer(Uuid),
    ClearFinished,
    RefreshAgentKeys,
    ToggleAutoSync,
}

pub struct HashiState {
    pub color_scheme: ColorScheme,

    // Topbar connection form
    pub host_input: TextEdit,
    pub user_input: TextEdit,
    pub port_input: TextEdit,
    pub key_input: TextEdit,
    pub auth_method: AuthMethod,
    pub key_menu_open: bool,
    pub detected_agents: Vec<DetectedAgent>,
    pub agent_keys: Vec<AgentKeyInfo>,
    pub protocol: Protocol,
    pub protocol_menu_open: bool,

    // Profiles sidebar
    pub profiles: Vec<ConnectionProfile>,
    pub profile_statuses: HashMap<String, ConnectionStatus>,
    pub selected_profile_id: Option<String>,

    // Active session
    pub connecting: bool,
    pub session: Option<SessionInfo>,
    pub session_elapsed_secs: u64,

    // Local browser pane
    pub local_path: String,
    pub local_entries: Vec<FileEntry>,
    pub local_selected: Option<String>,
    pub local_sort: (SortField, SortOrder),

    // Remote browser pane
    pub remote_path: String,
    pub remote_entries: Vec<FileEntry>,
    pub remote_selected: Option<String>,
    pub remote_sort: (SortField, SortOrder),

    // Transfer queue drawer
    pub queue_tab: QueueTab,
    pub transfers: Vec<TransferItem>,
    pub completed_count_override: Option<usize>,
    pub failed_count_override: Option<usize>,
    pub max_parallel: usize,
    pub aggregate_up_bps: u64,
    pub aggregate_down_bps: u64,

    // Live AutoSync (WinSCP-style "Keep Remote Directory up to Date")
    pub autosync_active: bool,
    pub autosync_count: usize,
    pub autosync_last_file: Option<String>,

    // Layout toggles (controlled from custom navbar)
    pub sidebar_visible: bool,
    pub queue_visible: bool,

    // Dialogs & notices
    pub active_dialog: Option<ActiveDialog>,
    /// Questions from the backend that came up while another dialog was open.
    pub waiting_dialogs: VecDeque<ActiveDialog>,
    pub dialog_input: TextEdit,
    pub status_notice: Option<String>,

    // Deadlines in seconds of the app's clock
    pub notice_until: Option<f64>,
    pub local_refresh_at: Option<f64>,
    pub remote_refresh_at: Option<f64>,

    // Pending actions for backend wiring
    pub pending_actions: Vec<UiAction>,

    // Live Tokio backend bridge (lazily started in non-demo mode)
    pub bridge: Option<crate::bridge::BackendBridge>,
    /// Makes an idle window poll when the backend has something to say.
    pub waker: Option<Waker>,

    // Demo mode flag (keeps mockup display faithful when browsing scenes)
    pub is_demo: bool,
}

impl HashiState {
    pub fn effective_dark(&self, system_dark: bool) -> bool {
        match self.color_scheme {
            ColorScheme::System => system_dark,
            ColorScheme::Light => false,
            ColorScheme::Dark => true,
        }
    }

    pub fn push_action(&mut self, action: UiAction) {
        self.pending_actions.push(action);
    }

    pub fn active_queue_count(&self) -> usize {
        self.transfers
            .iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
                )
            })
            .count()
    }

    pub fn completed_count(&self) -> usize {
        self.completed_count_override.unwrap_or_else(|| {
            self.transfers
                .iter()
                .filter(|t| matches!(t.status, TransferStatus::Completed))
                .count()
        })
    }

    pub fn failed_count(&self) -> usize {
        self.failed_count_override.unwrap_or_else(|| {
            self.transfers
                .iter()
                .filter(|t| matches!(t.status, TransferStatus::Failed(_) | TransferStatus::Cancelled))
                .count()
        })
    }

    pub fn visible_transfers(&self) -> Vec<&TransferItem> {
        self.transfers
            .iter()
            .filter(|t| match self.queue_tab {
                QueueTab::Queue => matches!(
                    t.status,
                    TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
                ),
                QueueTab::Completed => matches!(t.status, TransferStatus::Completed),
                QueueTab::Failed => {
                    matches!(t.status, TransferStatus::Failed(_) | TransferStatus::Cancelled)
                }
            })
            .collect()
    }

    pub fn local_total_bytes(&self) -> u64 {
        self.local_entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum()
    }

    pub fn send(&self, command: BackendCommand) {
        if let Some(bridge) = &self.bridge {
            bridge.send(command);
        }
    }

    pub fn select_profile(&mut self, id: &str) {
        if let Some(p) = self.profiles.iter().find(|p| p.id == id).cloned() {
            self.selected_profile_id = Some(p.id);
            self.host_input = text_edit(&p.host);
            self.user_input = text_edit(&p.username);
            self.set_auth_method(p.auth);
            self.set_protocol(p.protocol);
            self.port_input = text_edit(&p.port.to_string());
        }
    }

    pub fn set_auth_method(&mut self, auth: AuthMethod) {
        self.key_input = text_edit(match &auth {
            AuthMethod::KeyFile { path, .. } => path,
            AuthMethod::Password(_) | AuthMethod::Agent { .. } => "",
        });
        self.auth_method = auth;
    }

    pub fn set_protocol(&mut self, protocol: Protocol) {
        self.protocol = protocol;
        self.port_input = text_edit(&protocol.default_port().to_string());
        // Keys only exist in SSH.
        if protocol != Protocol::Sftp && !matches!(self.auth_method, AuthMethod::Password(_)) {
            self.set_auth_method(AuthMethod::Password(String::new()));
        }
    }

    /// Shows `notice` in the status bar for a while.
    pub fn show_notice(&mut self, notice: String, clock: f64) {
        self.status_notice = Some(notice);
        self.notice_until = Some(clock + 10.0);
    }

    pub fn begin_connecting(&mut self, profile_id: &str, host: &str) {
        self.end_connecting();
        self.connecting = true;
        self.session = None;
        self.remote_entries.clear();
        self.remote_selected = None;
        self.profile_statuses
            .insert(profile_id.to_string(), ConnectionStatus::Connecting);
        self.status_notice = Some(format!("Verbinde mit {host}…"));
        self.notice_until = None;
    }

    /// Leaves the connecting state; there is no connection until the next one is reported.
    pub fn end_connecting(&mut self) {
        if self.connecting {
            self.connecting = false;
            self.status_notice = None;
        }
        self.profile_statuses.clear();
    }

    /// Opens `dialog`, after the current one if there is any.
    pub fn show_dialog(&mut self, dialog: ActiveDialog) {
        self.waiting_dialogs.push_back(dialog);
        self.show_next_dialog();
    }

    pub fn show_next_dialog(&mut self) -> bool {
        if self.active_dialog.is_some() {
            return false;
        }
        self.active_dialog = self.waiting_dialogs.pop_front();
        self.dialog_input = text_edit("");
        self.active_dialog.is_some()
    }

    /// Opens a dialog with a text field that starts out with `input`.
    pub fn open_dialog(&mut self, dialog: ActiveDialog, input: &str) {
        self.active_dialog = Some(dialog);
        self.dialog_input = text_edit(input);
    }

    /// Closes the dialog without doing what it offers.
    pub fn dismiss_dialog(&mut self) {
        if let Some(ActiveDialog::Overwrite(conflict)) = &self.active_dialog {
            let (id, choice) = (conflict.id, ConflictChoice::Cancel);
            self.push_action(UiAction::ResolveConflict { id, choice });
        }
        self.close_dialog();
    }

    pub fn close_dialog(&mut self) {
        self.active_dialog = None;
        // It may hold a passphrase.
        self.dialog_input = text_edit("");
    }

    pub fn selected_entry(&self, is_remote: bool) -> Option<&FileEntry> {
        let (entries, selected) = if is_remote {
            (&self.remote_entries, &self.remote_selected)
        } else {
            (&self.local_entries, &self.local_selected)
        };
        let name = selected.as_ref()?;
        entries.iter().find(|e| &e.name == name)
    }

    pub fn ask_rename(&mut self, is_remote: bool) {
        if let Some(old_name) = self.selected_entry(is_remote).map(|e| e.name.clone()) {
            let input = old_name.clone();
            self.open_dialog(ActiveDialog::Rename { is_remote, old_name }, &input);
        }
    }

    pub fn ask_delete(&mut self, is_remote: bool) {
        if let Some(entry) = self.selected_entry(is_remote) {
            let dialog = ActiveDialog::Delete {
                is_remote,
                name: entry.name.clone(),
                is_dir: entry.is_dir && !entry.is_symlink,
            };
            self.open_dialog(dialog, "");
        }
    }

    pub fn ask_chmod(&mut self) {
        if let Some(entry) = self.selected_entry(true) {
            let mode = entry.mode.map_or(String::new(), |m| format!("{m:o}"));
            let name = entry.name.clone();
            self.open_dialog(ActiveDialog::Chmod { name }, &mode);
        }
    }

    pub fn toggle_local_sort(&mut self, field: SortField) {
        let (cur_field, cur_order) = self.local_sort;
        let next_order = if cur_field == field {
            cur_order.toggle()
        } else {
            SortOrder::Asc
        };
        self.local_sort = (field, next_order);
        sort_entries(&mut self.local_entries, field, next_order);
    }

    pub fn toggle_remote_sort(&mut self, field: SortField) {
        let (cur_field, cur_order) = self.remote_sort;
        let next_order = if cur_field == field {
            cur_order.toggle()
        } else {
            SortOrder::Asc
        };
        self.remote_sort = (field, next_order);
        sort_entries(&mut self.remote_entries, field, next_order);
    }

    // The path changes together with the entries once the folder has been read. Until then the
    // old ones stay, so a transfer can't combine a name with the wrong folder.

    pub fn navigate_local(&mut self, path: String) {
        self.push_action(UiAction::NavigateLocal(path));
    }

    pub fn navigate_remote(&mut self, path: String) {
        self.push_action(UiAction::NavigateRemote(path));
    }

    /// Initial state for normal live app launch (zero main-thread FS I/O; loaded async by bridge).
    pub fn live_initial() -> Self {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| "/".to_string());

        Self {
            color_scheme: ColorScheme::System,
            host_input: text_edit(""),
            user_input: text_edit(""),
            port_input: text_edit("22"),
            key_input: text_edit("id_ed25519"),
            auth_method: AuthMethod::default(),
            key_menu_open: false,
            detected_agents: Vec::new(),
            agent_keys: Vec::new(),
            protocol: Protocol::Sftp,
            protocol_menu_open: false,
            profiles: Vec::new(),
            profile_statuses: HashMap::new(),
            selected_profile_id: None,
            connecting: false,
            session: None,
            session_elapsed_secs: 0,
            local_path: home,
            local_entries: Vec::new(),
            local_selected: None,
            local_sort: (SortField::Name, SortOrder::Asc),
            remote_path: "/".to_string(),
            remote_entries: Vec::new(),
            remote_selected: None,
            remote_sort: (SortField::Name, SortOrder::Asc),
            queue_tab: QueueTab::Queue,
            transfers: Vec::new(),
            completed_count_override: None,
            failed_count_override: None,
            max_parallel: 4,
            aggregate_up_bps: 0,
            aggregate_down_bps: 0,
            autosync_active: false,
            autosync_count: 0,
            autosync_last_file: None,
            sidebar_visible: true,
            queue_visible: true,
            active_dialog: None,
            waiting_dialogs: VecDeque::new(),
            dialog_input: text_edit(""),
            status_notice: None,
            notice_until: None,
            local_refresh_at: None,
            remote_refresh_at: None,
            pending_actions: Vec::new(),
            bridge: None,
            waker: None,
            is_demo: false,
        }
    }

    /// Pixel-faithful demo state matching the Hashi Light & Dark mockups.
    pub fn demo_mockup(dark: bool) -> Self {
        let mk_profile = |id: &str, name: &str, proto: Protocol, host: &str, port: u16, user: &str, key: &str| {
            ConnectionProfile {
                id: id.to_string(),
                name: name.to_string(),
                protocol: proto,
                host: host.to_string(),
                port,
                username: user.to_string(),
                auth: AuthMethod::KeyFile {
                    path: key.to_string(),
                    passphrase: None,
                },
                default_remote_path: Some("/var/www/html".to_string()),
                default_local_path: Some("~/Projekte/website".to_string()),
            }
        };

        let profiles = vec![
            mk_profile("produktion", "produktion", Protocol::Sftp, "sftp.example.de", 22, "deploy", "id_ed25519"),
            mk_profile("staging", "staging", Protocol::Sftp, "staging.example.de", 22, "deploy", "id_ed25519"),
            mk_profile("webspace", "webspace", Protocol::Ftp, "ftp.meinhost.de", 21, "web123", ""),
            mk_profile("nas-zuhause", "nas-zuhause", Protocol::Sftp, "192.168.0.20", 22, "admin", "id_ed25519"),
            mk_profile("backup-ftp", "backup-ftp", Protocol::Ftps, "backup.local", 21, "backup", ""),
        ];

        let mut profile_statuses = HashMap::new();
        profile_statuses.insert("produktion".to_string(), ConnectionStatus::Connected);
        profile_statuses.insert("staging".to_string(), ConnectionStatus::Warning);
        profile_statuses.insert("webspace".to_string(), ConnectionStatus::Connected);
        profile_statuses.insert("nas-zuhause".to_string(), ConnectionStatus::Disconnected);
        profile_statuses.insert("backup-ftp".to_string(), ConnectionStatus::Disconnected);

        let dt = |y: i32, m: u32, d: u32| -> Option<DateTime<Utc>> {
            NaiveDate::from_ymd_opt(y, m, d)
                .and_then(|date| date.and_hms_opt(12, 0, 0))
                .map(|ndt| Utc.from_utc_datetime(&ndt))
        };

        let local_entries = vec![
            FileEntry { name: "assets".into(), path: "~/Projekte/website/assets".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 18), permissions: None, mode: None },
            FileEntry { name: "dist".into(), path: "~/Projekte/website/dist".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 20), permissions: None, mode: None },
            FileEntry { name: "src".into(), path: "~/Projekte/website/src".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 20), permissions: None, mode: None },
            // 51,7 MB + 2 KB + 14 KB + 6 KB ≈ 51,7 MB; display uses 62,4 MB when folders included
            FileEntry { name: "app.tar.gz".into(), path: "~/Projekte/website/app.tar.gz".into(), is_dir: false, is_symlink: false, size: 54_211_379, modified: dt(2026, 12, 20), permissions: None, mode: None },
            FileEntry { name: "config.toml".into(), path: "~/Projekte/website/config.toml".into(), is_dir: false, is_symlink: false, size: 2_048, modified: dt(2026, 12, 19), permissions: None, mode: None },
            FileEntry { name: "logo.svg".into(), path: "~/Projekte/website/logo.svg".into(), is_dir: false, is_symlink: false, size: 14_336, modified: dt(2026, 11, 2), permissions: None, mode: None },
            FileEntry { name: "release-notes.md".into(), path: "~/Projekte/website/release-notes.md".into(), is_dir: false, is_symlink: false, size: 6_144, modified: dt(2026, 12, 20), permissions: None, mode: None },
        ];

        let remote_entries = vec![
            FileEntry { name: ".ssh".into(), path: "/var/www/html/.ssh".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 9, 1), permissions: Some("drwx------".into()), mode: Some(0o700) },
            FileEntry { name: "assets".into(), path: "/var/www/html/assets".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 18), permissions: Some("drwxr-xr-x".into()), mode: Some(0o755) },
            FileEntry { name: "logs".into(), path: "/var/www/html/logs".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 20), permissions: Some("drwxr-x---".into()), mode: Some(0o750) },
            FileEntry { name: "public".into(), path: "/var/www/html/public".into(), is_dir: true, is_symlink: false, size: 0, modified: dt(2026, 12, 20), permissions: Some("drwxr-xr-x".into()), mode: Some(0o755) },
            FileEntry { name: "app.tar.gz".into(), path: "/var/www/html/app.tar.gz".into(), is_dir: false, is_symlink: false, size: 50_541_363, modified: dt(2026, 12, 12), permissions: Some("-rw-r--r--".into()), mode: Some(0o644) },
            FileEntry { name: "deploy.sh".into(), path: "/var/www/html/deploy.sh".into(), is_dir: false, is_symlink: false, size: 3_072, modified: dt(2026, 12, 10), permissions: Some("-rwxr-xr-x".into()), mode: Some(0o755) },
            FileEntry { name: "nginx.conf".into(), path: "/var/www/html/nginx.conf".into(), is_dir: false, is_symlink: false, size: 4_096, modified: dt(2026, 11, 28), permissions: Some("-rw-r--r--".into()), mode: Some(0o644) },
            FileEntry { name: "README.md".into(), path: "/var/www/html/README.md".into(), is_dir: false, is_symlink: false, size: 2_048, modified: dt(2026, 11, 2), permissions: Some("-rw-r--r--".into()), mode: Some(0o644) },
        ];

        let mb_4_2 = (4.2 * 1024.0 * 1024.0) as u64;
        let mb_11_8 = (11.8 * 1024.0 * 1024.0) as u64;

        let transfers = vec![
            TransferItem {
                id: Uuid::new_v4(),
                file_name: "app.tar.gz".into(),
                local_path: "~/Projekte/website/app.tar.gz".into(),
                remote_path: "/var/www/html/app.tar.gz".into(),
                direction: TransferDirection::Upload,
                total_bytes: 100_000_000,
                transferred_bytes: 68_000_000,
                speed_bps: mb_4_2,
                status: TransferStatus::Running,
            },
            TransferItem {
                id: Uuid::new_v4(),
                file_name: "access.log".into(),
                local_path: "~/Downloads/access.log".into(),
                remote_path: "/var/www/html/logs/access.log".into(),
                direction: TransferDirection::Download,
                total_bytes: 100_000_000,
                transferred_bytes: 34_000_000,
                speed_bps: mb_11_8,
                status: TransferStatus::Running,
            },
            TransferItem {
                id: Uuid::new_v4(),
                file_name: "release-notes.md".into(),
                local_path: "~/Projekte/website/release-notes.md".into(),
                remote_path: "/var/www/html/release-notes.md".into(),
                direction: TransferDirection::Upload,
                total_bytes: 6_144,
                transferred_bytes: 0,
                speed_bps: 0,
                status: TransferStatus::Queued,
            },
        ];

        let session = Some(SessionInfo {
            profile_id: "produktion".into(),
            profile_name: "produktion".into(),
            protocol: Protocol::Sftp,
            host: "sftp.example.de".into(),
            port: 22,
            username: "deploy".into(),
            cipher: "chacha20-poly1305".into(),
            fingerprint: "SHA256:9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1fa2".into(),
            host_key_trusted: true,
            connected_at: Utc::now(),
            latency_ms: Some(42),
        });

        Self {
            color_scheme: if dark { ColorScheme::Dark } else { ColorScheme::Light },
            host_input: text_edit("sftp.example.de"),
            user_input: text_edit("deploy"),
            port_input: text_edit("22"),
            key_input: text_edit("id_ed25519"),
            auth_method: AuthMethod::default(),
            key_menu_open: false,
            detected_agents: vec![
                DetectedAgent {
                    source: AgentSource::OnePassword,
                    endpoint: "~/.1password/agent.sock".into(),
                    available: true,
                },
                DetectedAgent {
                    source: AgentSource::Bitwarden,
                    endpoint: "~/.bitwarden-ssh-agent.sock".into(),
                    available: true,
                },
                DetectedAgent {
                    source: AgentSource::System,
                    endpoint: "SSH_AUTH_SOCK".into(),
                    available: true,
                },
            ],
            agent_keys: vec![
                AgentKeyInfo {
                    source: AgentSource::OnePassword,
                    comment: "deploy@produktion".into(),
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:9f8e7d6c5b4a3210fedcba9876543210a2".into(),
                },
                AgentKeyInfo {
                    source: AgentSource::Bitwarden,
                    comment: "homelab-nas".into(),
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f1b".into(),
                },
            ],
            protocol: Protocol::Sftp,
            protocol_menu_open: false,
            profiles,
            profile_statuses,
            selected_profile_id: Some("produktion".into()),
            connecting: false,
            session,
            session_elapsed_secs: 5047, // 01:24:07
            local_path: "~/Projekte/website".into(),
            local_entries,
            local_selected: None,
            local_sort: (SortField::Name, SortOrder::Asc),
            remote_path: "/var/www/html".into(),
            remote_entries,
            remote_selected: Some("app.tar.gz".into()),
            remote_sort: (SortField::Name, SortOrder::Asc),
            queue_tab: QueueTab::Queue,
            transfers,
            completed_count_override: Some(12),
            failed_count_override: Some(1),
            max_parallel: 4,
            aggregate_up_bps: mb_4_2,
            aggregate_down_bps: mb_11_8,
            autosync_active: false,
            autosync_count: 0,
            autosync_last_file: None,
            sidebar_visible: true,
            queue_visible: true,
            active_dialog: None,
            waiting_dialogs: VecDeque::new(),
            dialog_input: text_edit(""),
            status_notice: None,
            notice_until: None,
            local_refresh_at: None,
            remote_refresh_at: None,
            pending_actions: Vec::new(),
            bridge: None,
            waker: None,
            is_demo: true,
        }
    }
}

pub fn text_edit(initial: &str) -> TextEdit {
    let mut ed = TextEdit::default();
    ed.text = initial.to_string();
    ed.anchor = ed.text.len();
    ed.focus = ed.text.len();
    ed
}

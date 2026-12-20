//! Async Tokio backend bridge connecting Rune's UI state (`HashiState`) to `hashi-core`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hashi_core::{
    AgentKeyInfo, AuthMethod, AutoSyncConfig, AutoSyncEvent, AutoSyncHandle, ConnectionProfile,
    ConnectionStatus, DetectedAgent, FileEntry, HashiError, HostKeyPrompt, KnownHostsStore,
    ProfileStore, RemoteClient, SessionInfo, TransferEvent, TransferItem, TransferManager,
    local_fs, sort_entries,
};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::state::{ActiveDialog, HashiState, UiAction};

#[derive(Debug)]
pub enum BackendCommand {
    LoadInitial,
    Connect {
        profile: ConnectionProfile,
        trust_unknown: bool,
    },
    Disconnect,
    SaveProfile(ConnectionProfile),
    ListLocal(String),
    ListRemote(String),
    RefreshBoth {
        local_path: String,
        remote_path: String,
    },
    Upload {
        local_path: PathBuf,
        remote_path: String,
    },
    Download {
        remote_path: String,
        local_path: PathBuf,
        total_bytes: u64,
    },
    CreateFolder {
        is_remote: bool,
        path: String,
    },
    Rename {
        is_remote: bool,
        from: String,
        to: String,
    },
    Delete {
        is_remote: bool,
        path: String,
        is_dir: bool,
    },
    Chmod {
        remote_path: String,
        mode: u32,
    },
    TrustHostKey {
        prompt: HostKeyPrompt,
        profile: ConnectionProfile,
    },
    CancelTransfer(Uuid),
    RetryTransfer(Uuid),
    LoadAgentKeys,
    ToggleAutoSync {
        local_path: String,
        remote_path: String,
    },
}

#[derive(Debug)]
pub enum BackendEvent {
    ProfilesLoaded(Vec<ConnectionProfile>),
    LocalListed {
        path: String,
        entries: Vec<FileEntry>,
    },
    Connected {
        session: SessionInfo,
        remote_path: String,
        entries: Vec<FileEntry>,
    },
    Disconnected,
    RemoteListed {
        path: String,
        entries: Vec<FileEntry>,
    },
    HostKeyPrompt(HostKeyPrompt),
    TransfersUpdated {
        items: Vec<TransferItem>,
        up_bps: u64,
        down_bps: u64,
    },
    LatencyUpdated(u32),
    AgentKeysLoaded {
        agents: Vec<DetectedAgent>,
        keys: Vec<AgentKeyInfo>,
    },
    AutoSyncChanged {
        active: bool,
        synced_count: usize,
        last_file: Option<String>,
    },
    Notice(String),
}

pub struct BackendBridge {
    _rt: tokio::runtime::Runtime,
    cmd_tx: mpsc::UnboundedSender<BackendCommand>,
    evt_rx: mpsc::UnboundedReceiver<BackendEvent>,
}

impl BackendBridge {
    pub fn start(max_parallel: usize) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("hashi-backend")
            .build()?;

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel();

        rt.spawn(run_worker(cmd_rx, evt_tx, max_parallel));
        let _ = cmd_tx.send(BackendCommand::LoadInitial);

        Ok(Self {
            _rt: rt,
            cmd_tx,
            evt_rx,
        })
    }

    pub fn send(&self, cmd: BackendCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&mut self) -> Option<BackendEvent> {
        self.evt_rx.try_recv().ok()
    }
}

async fn run_worker(
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    evt_tx: mpsc::UnboundedSender<BackendEvent>,
    max_parallel: usize,
) {
    let profile_store = ProfileStore::new();
    let known_hosts = Arc::new(Mutex::new(KnownHostsStore::new()));
    let mut client: Option<Arc<dyn RemoteClient>> = None;
    let mut autosync: Option<AutoSyncHandle> = None;
    let autosync_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let (sync_tx, mut sync_rx) = mpsc::unbounded_channel::<AutoSyncEvent>();
    let evt_tx_sync = evt_tx.clone();
    let sync_count_bg = Arc::clone(&autosync_count);
    tokio::spawn(async move {
        while let Some(ev) = sync_rx.recv().await {
            match ev {
                AutoSyncEvent::Started { .. } => {
                    sync_count_bg.store(0, std::sync::atomic::Ordering::Relaxed);
                    let _ = evt_tx_sync.send(BackendEvent::AutoSyncChanged {
                        active: true,
                        synced_count: 0,
                        last_file: None,
                    });
                }
                AutoSyncEvent::SyncedFile { relative_path, .. } => {
                    let count = sync_count_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let _ = evt_tx_sync.send(BackendEvent::AutoSyncChanged {
                        active: true,
                        synced_count: count,
                        last_file: Some(relative_path),
                    });
                }
                AutoSyncEvent::DeletedRemote { relative_path } => {
                    let count = sync_count_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let _ = evt_tx_sync.send(BackendEvent::AutoSyncChanged {
                        active: true,
                        synced_count: count,
                        last_file: Some(format!("− {relative_path}")),
                    });
                }
                AutoSyncEvent::Error(msg) => {
                    let _ = evt_tx_sync.send(BackendEvent::Notice(msg));
                }
                AutoSyncEvent::Stopped => {
                    let _ = evt_tx_sync.send(BackendEvent::AutoSyncChanged {
                        active: false,
                        synced_count: sync_count_bg.load(std::sync::atomic::Ordering::Relaxed),
                        last_file: None,
                    });
                }
            }
        }
    });

    let (xfer_tx, mut xfer_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let transfer_mgr = TransferManager::new(max_parallel);
    transfer_mgr.set_event_sender(xfer_tx);
    let transfer_mgr = Arc::new(transfer_mgr);

    // Forward TransferManager events to the UI
    let evt_tx_xfer = evt_tx.clone();
    let mgr_xfer = Arc::clone(&transfer_mgr);
    tokio::spawn(async move {
        while xfer_rx.recv().await.is_some() {
            let items = mgr_xfer.snapshot();
            let (up_bps, down_bps) = mgr_xfer.aggregate_speeds();
            let _ = evt_tx_xfer.send(BackendEvent::TransfersUpdated {
                items,
                up_bps,
                down_bps,
            });
        }
    });

    let mut ping_interval = tokio::time::interval(Duration::from_secs(15));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                if let Some(ref c) = client {
                    let c = Arc::clone(c);
                    let tx = evt_tx.clone();
                    tokio::spawn(async move {
                        if let Ok(ms) = c.ping_ms().await {
                            let _ = tx.send(BackendEvent::LatencyUpdated(ms));
                        }
                    });
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break; };
                match cmd {
                    BackendCommand::LoadInitial => {
                        match profile_store.load() {
                            Ok(profiles) => {
                                let _ = evt_tx.send(BackendEvent::ProfilesLoaded(profiles));
                            }
                            Err(e) => {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Profile konnten nicht geladen werden: {e}")));
                            }
                        }
                        let home = local_fs::home_dir();
                        if let Ok(entries) = local_fs::list_dir(&home) {
                            let _ = evt_tx.send(BackendEvent::LocalListed {
                                path: local_fs::display_path(&home),
                                entries,
                            });
                        }
                        let (agents, keys) = hashi_core::list_all_available_keys().await;
                        let _ = evt_tx.send(BackendEvent::AgentKeysLoaded { agents, keys });
                    }

                    BackendCommand::LoadAgentKeys => {
                        let (agents, keys) = hashi_core::list_all_available_keys().await;
                        let _ = evt_tx.send(BackendEvent::AgentKeysLoaded { agents, keys });
                    }

                    BackendCommand::SaveProfile(profile) => {
                        match profile_store.upsert(profile) {
                            Ok(profiles) => {
                                let _ = evt_tx.send(BackendEvent::ProfilesLoaded(profiles));
                            }
                            Err(e) => {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Profil speichern fehlgeschlagen: {e}")));
                            }
                        }
                    }

                    BackendCommand::Connect { profile, trust_unknown } => {
                        if let Some(old) = client.take() {
                            let _ = old.disconnect().await;
                        }
                        match hashi_core::connect(&profile, Arc::clone(&known_hosts), trust_unknown).await {
                            Ok(new_client) => {
                                let session = new_client.session_info();
                                let initial_path = profile
                                    .default_remote_path
                                    .clone()
                                    .unwrap_or_else(|| "/".to_string());
                                let entries = match new_client.list_dir(&initial_path).await {
                                    Ok(e) => e,
                                    Err(e) => {
                                        let _ = evt_tx.send(BackendEvent::Notice(format!("Verzeichnis lesen fehlgeschlagen: {e}")));
                                        Vec::new()
                                    }
                                };
                                client = Some(new_client);
                                let _ = evt_tx.send(BackendEvent::Connected {
                                    session,
                                    remote_path: initial_path,
                                    entries,
                                });
                            }
                            Err(HashiError::UntrustedHostKey { host, port, algorithm, fingerprint }) => {
                                let _ = evt_tx.send(BackendEvent::HostKeyPrompt(HostKeyPrompt {
                                    host,
                                    port,
                                    algorithm,
                                    fingerprint,
                                    previously_known: None,
                                }));
                            }
                            Err(e) => {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Verbindung fehlgeschlagen: {e}")));
                                let _ = evt_tx.send(BackendEvent::Disconnected);
                            }
                        }
                    }

                    BackendCommand::TrustHostKey { prompt, profile } => {
                        {
                            let mut kh = known_hosts.lock().await;
                            let _ = kh.trust(&prompt.host, prompt.port, prompt.fingerprint.clone());
                        }
                        match hashi_core::connect(&profile, Arc::clone(&known_hosts), true).await {
                            Ok(new_client) => {
                                let session = new_client.session_info();
                                let initial_path = profile
                                    .default_remote_path
                                    .clone()
                                    .unwrap_or_else(|| "/".to_string());
                                let entries = new_client.list_dir(&initial_path).await.unwrap_or_default();
                                client = Some(new_client);
                                let _ = evt_tx.send(BackendEvent::Connected {
                                    session,
                                    remote_path: initial_path,
                                    entries,
                                });
                            }
                            Err(e) => {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Verbindung fehlgeschlagen: {e}")));
                            }
                        }
                    }

                    BackendCommand::Disconnect => {
                        if let Some(handle) = autosync.take() {
                            handle.stop();
                        }
                        if let Some(old) = client.take() {
                            let _ = old.disconnect().await;
                        }
                        let _ = evt_tx.send(BackendEvent::Disconnected);
                    }

                    BackendCommand::ListLocal(path) => {
                        let expanded = local_fs::expand_path(&path);
                        match local_fs::list_dir(&expanded) {
                            Ok(entries) => {
                                let _ = evt_tx.send(BackendEvent::LocalListed {
                                    path: local_fs::display_path(&expanded),
                                    entries,
                                });
                            }
                            Err(e) => {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Lokales Verzeichnis: {e}")));
                            }
                        }
                    }

                    BackendCommand::ListRemote(path) => {
                        if let Some(ref c) = client {
                            match c.list_dir(&path).await {
                                Ok(entries) => {
                                    let _ = evt_tx.send(BackendEvent::RemoteListed { path, entries });
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(BackendEvent::Notice(format!("Remote-Verzeichnis: {e}")));
                                }
                            }
                        }
                    }

                    BackendCommand::RefreshBoth { local_path, remote_path } => {
                        let expanded = local_fs::expand_path(&local_path);
                        if let Ok(entries) = local_fs::list_dir(&expanded) {
                            let _ = evt_tx.send(BackendEvent::LocalListed {
                                path: local_fs::display_path(&expanded),
                                entries,
                            });
                        }
                        if let Some(ref c) = client
                            && let Ok(entries) = c.list_dir(&remote_path).await
                        {
                            let _ = evt_tx.send(BackendEvent::RemoteListed {
                                path: remote_path,
                                entries,
                            });
                        }
                    }

                    BackendCommand::Upload { local_path, remote_path } => {
                        if let Some(ref c) = client {
                            let _ = transfer_mgr
                                .enqueue_upload(Arc::clone(c), local_path, remote_path);
                        } else {
                            let _ = evt_tx.send(BackendEvent::Notice("Nicht verbunden".into()));
                        }
                    }

                    BackendCommand::Download { remote_path, local_path, total_bytes } => {
                        if let Some(ref c) = client {
                            let _ = transfer_mgr
                                .enqueue_download(Arc::clone(c), remote_path, local_path, total_bytes);
                        } else {
                            let _ = evt_tx.send(BackendEvent::Notice("Nicht verbunden".into()));
                        }
                    }

                    BackendCommand::CreateFolder { is_remote, path } => {
                        if is_remote {
                            if let Some(ref c) = client
                                && let Err(e) = c.mkdir(&path).await
                            {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Ordner erstellen: {e}")));
                            }
                        } else if let Err(e) = local_fs::create_dir(&local_fs::expand_path(&path)) {
                            let _ = evt_tx.send(BackendEvent::Notice(format!("Ordner erstellen: {e}")));
                        }
                    }

                    BackendCommand::Rename { is_remote, from, to } => {
                        if is_remote {
                            if let Some(ref c) = client
                                && let Err(e) = c.rename(&from, &to).await
                            {
                                let _ = evt_tx.send(BackendEvent::Notice(format!("Umbenennen: {e}")));
                            }
                        } else if let Err(e) = local_fs::rename(
                            &local_fs::expand_path(&from),
                            &local_fs::expand_path(&to),
                        ) {
                            let _ = evt_tx.send(BackendEvent::Notice(format!("Umbenennen: {e}")));
                        }
                    }

                    BackendCommand::Delete { is_remote, path, is_dir } => {
                        if is_remote {
                            if let Some(ref c) = client {
                                let res = if is_dir {
                                    c.remove_dir(&path).await
                                } else {
                                    c.remove_file(&path).await
                                };
                                if let Err(e) = res {
                                    let _ = evt_tx.send(BackendEvent::Notice(format!("Löschen: {e}")));
                                }
                            }
                        } else if let Err(e) = local_fs::delete_path(&local_fs::expand_path(&path)) {
                            let _ = evt_tx.send(BackendEvent::Notice(format!("Löschen: {e}")));
                        }
                    }

                    BackendCommand::Chmod { remote_path, mode } => {
                        if let Some(ref c) = client
                            && let Err(e) = c.chmod(&remote_path, mode).await
                        {
                            let _ = evt_tx.send(BackendEvent::Notice(format!("Chmod: {e}")));
                        }
                    }

                    BackendCommand::CancelTransfer(id) => {
                        transfer_mgr.cancel(id);
                    }

                    BackendCommand::RetryTransfer(id) => {
                        if let Some(ref c) = client {
                            let _ = transfer_mgr.retry(id, Arc::clone(c));
                        }
                    }

                    BackendCommand::ToggleAutoSync {
                        local_path,
                        remote_path,
                    } => {
                        if let Some(handle) = autosync.take() {
                            handle.stop();
                        } else if let Some(ref c) = client {
                            let cfg = AutoSyncConfig::new(
                                local_fs::expand_path(&local_path),
                                remote_path,
                            );
                            match AutoSyncHandle::start(
                                cfg,
                                Arc::clone(c),
                                Arc::clone(&transfer_mgr),
                                sync_tx.clone(),
                            ) {
                                Ok(handle) => {
                                    autosync = Some(handle);
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(BackendEvent::Notice(format!(
                                        "AutoSync konnte nicht gestartet werden: {e}"
                                    )));
                                }
                            }
                        } else {
                            let _ = evt_tx.send(BackendEvent::Notice(
                                "AutoSync benötigt eine aktive Server-Verbindung".into(),
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// Build a `ConnectionProfile` from the current topbar inputs (merged with selected profile if any).
fn profile_from_state(s: &HashiState) -> ConnectionProfile {
    let host = s.host_input.text.trim().to_string();
    let port = s
        .port_input
        .text
        .trim()
        .parse::<u16>()
        .unwrap_or_else(|_| s.protocol.default_port());
    let username = s.user_input.text.trim().to_string();
    let key_text = s.key_input.text.trim().to_string();

    let auth = match &s.auth_method {
        AuthMethod::KeyFile { passphrase, .. } => AuthMethod::KeyFile {
            path: key_text,
            passphrase: passphrase.clone(),
        },
        AuthMethod::Password(_) => AuthMethod::Password(key_text),
        AuthMethod::Agent {
            source,
            key_fingerprint,
            key_label,
        } => AuthMethod::Agent {
            source: source.clone(),
            key_fingerprint: key_fingerprint.clone(),
            key_label: key_label.clone(),
        },
    };

    let name = s
        .selected_profile_id
        .as_deref()
        .and_then(|id| s.profiles.iter().find(|p| p.id == id))
        .filter(|p| p.host == host)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| {
            if host.is_empty() {
                "verbindung".to_string()
            } else {
                host.clone()
            }
        });

    let id = s
        .selected_profile_id
        .clone()
        .unwrap_or_else(|| name.clone());

    ConnectionProfile {
        id,
        name,
        protocol: s.protocol,
        host,
        port,
        username,
        auth,
        default_remote_path: None,
        default_local_path: None,
    }
}

fn join_remote(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Rune `AppSpec::poll` hook: dispatches queued `UiAction`s and applies incoming `BackendEvent`s.
pub fn poll_backend(s: &mut HashiState, _dt: f64, _tx: &mut rune::Tx) -> bool {
    if s.is_demo {
        return false;
    }

    // Lazily start Tokio bridge on first live poll
    if s.bridge.is_none() {
        if let Ok(bridge) = BackendBridge::start(s.max_parallel) {
            s.bridge = Some(bridge);
        } else {
            return false;
        }
    }

    let mut dirty = false;

    // 1. Dispatch pending UI actions
    let actions: Vec<UiAction> = s.pending_actions.drain(..).collect();
    for action in actions {
        match action {
            UiAction::Connect => {
                let profile = profile_from_state(s);
                if profile.host.is_empty() {
                    s.status_notice = Some("Bitte Host eingeben".into());
                    dirty = true;
                } else {
                    s.profile_statuses
                        .insert(profile.id.clone(), ConnectionStatus::Connecting);
                    s.status_notice = Some(format!("Verbinde mit {}…", profile.host));
                    if let Some(ref b) = s.bridge {
                        b.send(BackendCommand::Connect {
                            profile,
                            trust_unknown: false,
                        });
                    }
                    dirty = true;
                }
            }
            UiAction::Disconnect => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::Disconnect);
                }
            }
            UiAction::SelectProfile(_id) => {
                // Already populated form fields in state.select_profile
            }
            UiAction::SaveNewProfile(profile) => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::SaveProfile(profile));
                }
            }
            UiAction::NavigateLocal(path) => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::ListLocal(path));
                }
            }
            UiAction::NavigateRemote(path) => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::ListRemote(path));
                }
            }
            UiAction::RefreshBoth => {
                let lp = s.local_path.clone();
                let rp = s.remote_path.clone();
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::RefreshBoth {
                        local_path: lp,
                        remote_path: rp,
                    });
                }
            }
            UiAction::UploadSelected => {
                if let Some(name) = s.local_selected.clone() {
                    let local_dir = local_fs::expand_path(&s.local_path);
                    let local_file = local_dir.join(&name);
                    let remote_file = join_remote(&s.remote_path, &name);
                    if let Some(ref b) = s.bridge {
                        b.send(BackendCommand::Upload {
                            local_path: local_file,
                            remote_path: remote_file,
                        });
                    }
                }
            }
            UiAction::DownloadSelected => {
                if let Some(name) = s.remote_selected.clone() {
                    let total_bytes = s
                        .remote_entries
                        .iter()
                        .find(|e| e.name == name)
                        .map(|e| e.size)
                        .unwrap_or(0);
                    let remote_file = join_remote(&s.remote_path, &name);
                    let local_dir = local_fs::expand_path(&s.local_path);
                    let local_file = local_dir.join(&name);
                    if let Some(ref b) = s.bridge {
                        b.send(BackendCommand::Download {
                            remote_path: remote_file,
                            local_path: local_file,
                            total_bytes,
                        });
                    }
                }
            }
            UiAction::CreateFolder { is_remote, name } => {
                let full = if is_remote {
                    join_remote(&s.remote_path, &name)
                } else {
                    local_fs::expand_path(&s.local_path)
                        .join(&name)
                        .to_string_lossy()
                        .into_owned()
                };
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::CreateFolder { is_remote, path: full });
                    b.send(BackendCommand::RefreshBoth {
                        local_path: s.local_path.clone(),
                        remote_path: s.remote_path.clone(),
                    });
                }
            }
            UiAction::RenameItem {
                is_remote,
                old_name,
                new_name,
            } => {
                let (from, to) = if is_remote {
                    (
                        join_remote(&s.remote_path, &old_name),
                        join_remote(&s.remote_path, &new_name),
                    )
                } else {
                    let base = local_fs::expand_path(&s.local_path);
                    (
                        base.join(&old_name).to_string_lossy().into_owned(),
                        base.join(&new_name).to_string_lossy().into_owned(),
                    )
                };
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::Rename { is_remote, from, to });
                    b.send(BackendCommand::RefreshBoth {
                        local_path: s.local_path.clone(),
                        remote_path: s.remote_path.clone(),
                    });
                }
            }
            UiAction::DeleteSelected { is_remote } => {
                let selected = if is_remote {
                    s.remote_selected.clone()
                } else {
                    s.local_selected.clone()
                };
                if let Some(name) = selected {
                    let is_dir = if is_remote {
                        s.remote_entries
                            .iter()
                            .find(|e| e.name == name)
                            .is_some_and(|e| e.is_dir)
                    } else {
                        s.local_entries
                            .iter()
                            .find(|e| e.name == name)
                            .is_some_and(|e| e.is_dir)
                    };
                    let full = if is_remote {
                        join_remote(&s.remote_path, &name)
                    } else {
                        local_fs::expand_path(&s.local_path)
                            .join(&name)
                            .to_string_lossy()
                            .into_owned()
                    };
                    if let Some(ref b) = s.bridge {
                        b.send(BackendCommand::Delete {
                            is_remote,
                            path: full,
                            is_dir,
                        });
                        b.send(BackendCommand::RefreshBoth {
                            local_path: s.local_path.clone(),
                            remote_path: s.remote_path.clone(),
                        });
                    }
                }
            }
            UiAction::ChmodItem { name, mode } => {
                let remote_path = join_remote(&s.remote_path, &name);
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::Chmod { remote_path, mode });
                    b.send(BackendCommand::ListRemote(s.remote_path.clone()));
                }
            }
            UiAction::TrustHostKey(prompt) => {
                let profile = profile_from_state(s);
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::TrustHostKey { prompt, profile });
                }
            }
            UiAction::CancelTransfer(id) => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::CancelTransfer(id));
                }
            }
            UiAction::RetryTransfer(id) => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::RetryTransfer(id));
                }
            }
            UiAction::RefreshAgentKeys => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::LoadAgentKeys);
                }
            }
            UiAction::ToggleAutoSync => {
                if let Some(ref b) = s.bridge {
                    b.send(BackendCommand::ToggleAutoSync {
                        local_path: s.local_path.clone(),
                        remote_path: s.remote_path.clone(),
                    });
                }
            }
        }
    }

    // 2. Drain incoming backend events
    let mut events = Vec::new();
    if let Some(ref mut b) = s.bridge {
        while let Some(ev) = b.try_recv() {
            events.push(ev);
        }
    }

    for ev in events {
        dirty = true;
        match ev {
            BackendEvent::ProfilesLoaded(profiles) => {
                s.profiles = profiles;
            }
            BackendEvent::LocalListed { path, mut entries } => {
                sort_entries(&mut entries, s.local_sort.0, s.local_sort.1);
                s.local_path = path;
                s.local_entries = entries;
            }
            BackendEvent::Connected {
                session,
                remote_path,
                mut entries,
            } => {
                sort_entries(&mut entries, s.remote_sort.0, s.remote_sort.1);
                s.profile_statuses
                    .insert(session.profile_id.clone(), ConnectionStatus::Connected);
                s.session_elapsed_secs = 0;
                s.session = Some(session);
                s.remote_path = remote_path;
                s.remote_entries = entries;
                s.status_notice = None;
            }
            BackendEvent::Disconnected => {
                if let Some(ref sess) = s.session {
                    s.profile_statuses
                        .insert(sess.profile_id.clone(), ConnectionStatus::Disconnected);
                }
                s.session = None;
                s.remote_entries.clear();
                s.remote_selected = None;
            }
            BackendEvent::RemoteListed { path, mut entries } => {
                sort_entries(&mut entries, s.remote_sort.0, s.remote_sort.1);
                s.remote_path = path;
                s.remote_entries = entries;
            }
            BackendEvent::HostKeyPrompt(prompt) => {
                s.active_dialog = Some(ActiveDialog::HostKeyPrompt(prompt));
            }
            BackendEvent::TransfersUpdated {
                items,
                up_bps,
                down_bps,
            } => {
                s.transfers = items;
                s.aggregate_up_bps = up_bps;
                s.aggregate_down_bps = down_bps;
            }
            BackendEvent::LatencyUpdated(ms) => {
                if let Some(ref mut sess) = s.session {
                    sess.latency_ms = Some(ms);
                }
            }
            BackendEvent::AgentKeysLoaded { agents, keys } => {
                s.detected_agents = agents;
                s.agent_keys = keys;
            }
            BackendEvent::AutoSyncChanged {
                active,
                synced_count,
                last_file,
            } => {
                s.autosync_active = active;
                s.autosync_count = synced_count;
                s.autosync_last_file = last_file;
            }
            BackendEvent::Notice(msg) => {
                s.status_notice = Some(msg);
            }
        }
    }

    // 3. Update live session clock once per second
    if let Some(ref sess) = s.session {
        let elapsed = (chrono::Utc::now() - sess.connected_at).num_seconds().max(0) as u64;
        if elapsed != s.session_elapsed_secs {
            s.session_elapsed_secs = elapsed;
            dirty = true;
        }
    }

    dirty
}

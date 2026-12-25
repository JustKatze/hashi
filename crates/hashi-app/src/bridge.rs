//! Async Tokio backend bridge connecting Rune's UI state (`HashiState`) to `hashi-core`.
//!
//! The worker only dispatches: everything that talks to a server or the disk runs in its own
//! task, so a slow server never keeps the user from cancelling or browsing elsewhere.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hashi_core::{
    AgentKeyInfo, AuthMethod, AutoSyncConfig, AutoSyncEvent, AutoSyncHandle, ConnectionProfile,
    ConnectionStatus, DetectedAgent, FileEntry, HashiError, HostKeyPrompt, KnownHostsStore,
    ProfileStore, Protocol, RemoteClient, SessionInfo, TransferDirection, TransferEvent,
    TransferItem, TransferManager, TransferPlan, TransferStatus, local_fs, sort_entries,
};
use rune::Waker;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::state::{ActiveDialog, HashiState, UiAction};

const PING_INTERVAL: Duration = Duration::from_secs(15);
const PING_TIMEOUT: Duration = Duration::from_secs(20);
/// Seconds between a finished transfer and the refresh of the pane, which then covers all
/// transfers that finished in the meantime.
const REFRESH_DELAY: f64 = 0.5;

/// Files that a transfer would overwrite, waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub id: u64,
    pub direction: TransferDirection,
    /// The first few names.
    pub names: Vec<String>,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Overwrite,
    Skip,
    Cancel,
}

/// A change to one file or folder.
#[derive(Debug)]
pub enum FileOp {
    CreateFolder(String),
    Rename { from: String, to: String },
    Delete { path: String, is_real_dir: bool },
    Chmod { path: String, mode: u32 },
}

pub enum BackendCommand {
    LoadInitial,
    LoadAgentKeys,
    Connect(ConnectionProfile),
    Disconnect,
    TrustHostKey(HostKeyPrompt),
    UsePassphrase(String),
    SaveProfile(ConnectionProfile),
    DeleteProfile(String),
    /// Shows a folder. With `refresh`, only if the user hasn't gone elsewhere in the meantime.
    ListLocal { path: String, refresh: bool },
    ListRemote { path: String, refresh: bool },
    Upload { local_path: PathBuf, remote_dir: String },
    Download { entry: FileEntry, local_dir: PathBuf },
    ResolveConflict { id: u64, choice: ConflictChoice },
    LocalOp { op: FileOp, dir: String },
    RemoteOp { op: FileOp, dir: String },
    CancelTransfer(Uuid),
    RetryTransfer(Uuid),
    ClearFinished,
    ToggleAutoSync { local_path: String, remote_path: String },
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
    PassphraseRequired {
        path: String,
        wrong: bool,
    },
    Conflict(Conflict),
    TransfersUpdated {
        items: Vec<TransferItem>,
        up_bps: u64,
        down_bps: u64,
    },
    /// Transfers added files, so the panes may be out of date.
    FilesChanged {
        local: bool,
        remote: bool,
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

/// Sends events to the UI and wakes it, since an idle window doesn't poll.
#[derive(Clone)]
struct Events {
    tx: mpsc::UnboundedSender<BackendEvent>,
    waker: Option<Waker>,
}

impl Events {
    fn send(&self, event: BackendEvent) {
        if self.tx.send(event).is_ok()
            && let Some(wake) = &self.waker
        {
            wake();
        }
    }

    fn notice(&self, message: impl Into<String>) {
        self.send(BackendEvent::Notice(message.into()));
    }
}

pub struct BackendBridge {
    _rt: tokio::runtime::Runtime,
    cmd_tx: mpsc::UnboundedSender<BackendCommand>,
    evt_rx: mpsc::UnboundedReceiver<BackendEvent>,
}

impl BackendBridge {
    pub fn start(max_parallel: usize, waker: Option<Waker>) -> std::io::Result<Self> {
        Self::start_with(max_parallel, waker, ProfileStore::new(), KnownHostsStore::new())
    }

    fn start_with(
        max_parallel: usize,
        waker: Option<Waker>,
        profiles: ProfileStore,
        known_hosts: KnownHostsStore,
    ) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("hashi-backend")
            .build()?;

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (tx, evt_rx) = mpsc::unbounded_channel();
        let events = Events { tx, waker };

        rt.spawn(async move {
            Worker::new(events, max_parallel, profiles, known_hosts)
                .run(cmd_rx)
                .await;
        });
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

/// Results that background tasks hand back to the worker. `session` tells whether they still
/// concern the current connection.
enum Internal {
    Connected {
        session: u64,
        result: Result<Connection, HashiError>,
    },
    Lost {
        session: u64,
    },
    Planned {
        session: u64,
        plan: TransferPlan,
    },
}

struct Connection {
    client: Arc<dyn RemoteClient>,
    path: String,
    entries: Vec<FileEntry>,
}

struct Worker {
    events: Events,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: mpsc::UnboundedReceiver<Internal>,
    profiles: ProfileStore,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
    transfers: Arc<TransferManager>,
    /// Counts connection attempts.
    session: u64,
    /// The profile being connected, for another attempt once the user answered a question.
    profile: Option<ConnectionProfile>,
    connecting: Option<JoinHandle<()>>,
    client: Option<Arc<dyn RemoteClient>>,
    pinger: Option<JoinHandle<()>>,
    autosync: Option<(AutoSyncHandle, JoinHandle<()>)>,
    /// Counts navigations, so the answer to an older one can't replace a newer one.
    local_visit: Arc<AtomicU64>,
    remote_visit: Arc<AtomicU64>,
    conflicts: HashMap<u64, TransferPlan>,
    next_conflict: u64,
}

impl Worker {
    fn new(
        events: Events,
        max_parallel: usize,
        profiles: ProfileStore,
        known_hosts: KnownHostsStore,
    ) -> Self {
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let transfers = Arc::new(TransferManager::new(max_parallel));
        tokio::spawn(forward_transfers(transfers.clone(), events.clone()));
        Self {
            events,
            internal_tx,
            internal_rx,
            profiles,
            known_hosts: Arc::new(Mutex::new(known_hosts)),
            transfers,
            session: 0,
            profile: None,
            connecting: None,
            client: None,
            pinger: None,
            autosync: None,
            local_visit: Arc::default(),
            remote_visit: Arc::default(),
            conflicts: HashMap::new(),
            next_conflict: 0,
        }
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<BackendCommand>) {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle(command).await,
                    None => break,
                },
                Some(internal) = self.internal_rx.recv() => self.handle_internal(internal),
            }
        }
    }

    async fn handle(&mut self, command: BackendCommand) {
        match command {
            BackendCommand::LoadInitial => {
                match self.profiles.load() {
                    Ok(profiles) => self.events.send(BackendEvent::ProfilesLoaded(profiles)),
                    Err(e) => self
                        .events
                        .notice(format!("Profile konnten nicht geladen werden: {e}")),
                }
                self.list_local("~".into(), false);
                self.load_agent_keys();
            }
            BackendCommand::LoadAgentKeys => self.load_agent_keys(),

            BackendCommand::Connect(profile) => self.connect(profile),
            BackendCommand::Disconnect => {
                self.close_session();
                self.events.send(BackendEvent::Disconnected);
            }
            BackendCommand::TrustHostKey(prompt) => {
                let trusted = self.known_hosts.lock().await.trust(
                    &prompt.host,
                    prompt.port,
                    prompt.fingerprint,
                );
                if let Err(e) = trusted {
                    self.events
                        .notice(format!("Host-Schlüssel nicht gespeichert: {e}"));
                }
                // The new attempt accepts exactly the fingerprint the user has confirmed.
                if let Some(profile) = self.profile.take() {
                    self.connect(profile);
                }
            }
            BackendCommand::UsePassphrase(entered) => {
                if let Some(mut profile) = self.profile.take() {
                    if let AuthMethod::KeyFile { passphrase, .. } = &mut profile.auth {
                        *passphrase = Some(entered);
                    }
                    self.connect(profile);
                }
            }

            BackendCommand::SaveProfile(profile) => {
                let result = self.profiles.upsert(profile);
                self.show_profiles(result, "Profil speichern fehlgeschlagen");
            }
            BackendCommand::DeleteProfile(id) => {
                let result = self.profiles.remove(&id);
                self.show_profiles(result, "Profil löschen fehlgeschlagen");
            }

            BackendCommand::ListLocal { path, refresh } => self.list_local(path, refresh),
            BackendCommand::ListRemote { path, refresh } => self.list_remote(path, refresh),
            BackendCommand::LocalOp { op, dir } => {
                self.show_local(dir, true, move || match op {
                    FileOp::CreateFolder(path) => {
                        local_fs::create_dir(&local_fs::expand_path(&path))
                    }
                    FileOp::Rename { from, to } => {
                        let to = local_fs::expand_path(&to);
                        if to.symlink_metadata().is_ok() {
                            return Err(already_exists(&to.to_string_lossy()));
                        }
                        local_fs::rename(&local_fs::expand_path(&from), &to)
                    }
                    FileOp::Delete { path, .. } => {
                        local_fs::delete_path(&local_fs::expand_path(&path))
                    }
                    FileOp::Chmod { .. } => Ok(()),
                });
            }
            BackendCommand::RemoteOp { op, dir } => {
                self.show_remote(dir, true, async move |client| match op {
                    FileOp::CreateFolder(path) => client.mkdir(&path).await,
                    FileOp::Rename { from, to } => {
                        if client.stat(&to).await?.is_some() {
                            return Err(already_exists(&to));
                        }
                        client.rename(&from, &to).await
                    }
                    FileOp::Delete { path, is_real_dir } => {
                        hashi_core::remove_remote(client.as_ref(), &path, is_real_dir).await
                    }
                    FileOp::Chmod { path, mode } => client.chmod(&path, mode).await,
                });
            }

            BackendCommand::Upload {
                local_path,
                remote_dir,
            } => self.plan(async move |client| {
                hashi_core::plan_upload(client.as_ref(), &local_path, &remote_dir).await
            }),
            BackendCommand::Download { entry, local_dir } => self.plan(async move |client| {
                hashi_core::plan_download(client.as_ref(), &entry, &local_dir).await
            }),
            BackendCommand::ResolveConflict { id, choice } => {
                if let Some(plan) = self.conflicts.remove(&id)
                    && choice != ConflictChoice::Cancel
                {
                    self.execute(plan, choice == ConflictChoice::Overwrite);
                }
            }

            BackendCommand::CancelTransfer(id) => {
                self.transfers.cancel(id);
            }
            BackendCommand::RetryTransfer(id) => {
                let retried = self
                    .client
                    .as_ref()
                    .is_some_and(|c| self.transfers.retry(id, c.clone()));
                if !retried {
                    self.events.notice(
                        "Wiederholen geht nur, wenn derselbe Server mit demselben Benutzer verbunden ist",
                    );
                }
            }
            BackendCommand::ClearFinished => self.transfers.clear_completed(),

            BackendCommand::ToggleAutoSync {
                local_path,
                remote_path,
            } => self.toggle_autosync(local_path, remote_path),
        }
    }

    fn handle_internal(&mut self, internal: Internal) {
        match internal {
            Internal::Connected { session, result } if session == self.session => {
                self.connecting = None;
                match result {
                    Ok(connection) => self.connected(connection),
                    Err(err) => self.connect_failed(err),
                }
            }
            Internal::Lost { session } if session == self.session && self.client.is_some() => {
                self.end_session();
                self.events.send(BackendEvent::Disconnected);
                self.events.notice("Die Verbindung zum Server ist abgebrochen");
            }
            Internal::Planned { session, plan } if session == self.session => {
                if !plan.skipped.is_empty() {
                    self.events.notice(format!(
                        "{} nicht übertragbare Einträge übersprungen (z. B. {})",
                        plan.skipped.len(),
                        plan.skipped[0]
                    ));
                }
                let conflicts = plan.conflicts();
                if conflicts.is_empty() {
                    self.execute(plan, false);
                    return;
                }
                self.next_conflict += 1;
                self.events.send(BackendEvent::Conflict(Conflict {
                    id: self.next_conflict,
                    direction: plan.direction,
                    names: conflicts.iter().take(5).map(|n| n.to_string()).collect(),
                    total: conflicts.len(),
                }));
                self.conflicts.insert(self.next_conflict, plan);
            }
            // Belongs to a connection the user has left.
            Internal::Connected { .. } | Internal::Lost { .. } | Internal::Planned { .. } => {}
        }
    }

    fn connect(&mut self, profile: ConnectionProfile) {
        self.close_session();
        let session = self.session;
        self.profile = Some(profile.clone());
        let known_hosts = self.known_hosts.clone();
        let (internal, events) = (self.internal_tx.clone(), self.events.clone());
        self.connecting = Some(tokio::spawn(async move {
            let result = open_connection(&profile, known_hosts, &events).await;
            let _ = internal.send(Internal::Connected { session, result });
        }));
    }

    fn connected(&mut self, connection: Connection) {
        self.profile = None;
        let client = connection.client;
        self.events.send(BackendEvent::Connected {
            session: client.session_info(),
            remote_path: connection.path,
            entries: connection.entries,
        });

        let (session, pinged) = (self.session, client.clone());
        let (internal, events) = (self.internal_tx.clone(), self.events.clone());
        self.pinger = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(PING_INTERVAL).await;
                // One failure may be a hiccup, so ask again before giving up.
                let mut latency = ping(&pinged).await;
                if latency.is_none() {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    latency = ping(&pinged).await;
                }
                match latency {
                    Some(ms) => events.send(BackendEvent::LatencyUpdated(ms)),
                    None => {
                        let _ = internal.send(Internal::Lost { session });
                        return;
                    }
                }
            }
        }));
        self.client = Some(client);
    }

    fn connect_failed(&mut self, err: HashiError) {
        // The questions keep `self.profile`, the answer starts the next attempt.
        match err {
            HashiError::UntrustedHostKey {
                host,
                port,
                algorithm,
                fingerprint,
                previously_known,
            } => self.events.send(BackendEvent::HostKeyPrompt(HostKeyPrompt {
                host,
                port,
                algorithm,
                fingerprint,
                previously_known,
            })),
            HashiError::PassphraseRequired { path, wrong } => self
                .events
                .send(BackendEvent::PassphraseRequired { path, wrong }),
            err => {
                self.profile = None;
                self.events.send(BackendEvent::Disconnected);
                self.events
                    .notice(format!("Verbindung fehlgeschlagen: {err}"));
            }
        }
    }

    /// Leaves the current server on the user's request; running transfers are cancelled.
    fn close_session(&mut self) {
        if self.client.is_some() {
            self.transfers.cancel_active();
        }
        self.end_session();
    }

    fn end_session(&mut self) {
        self.session += 1;
        self.remote_visit.fetch_add(1, Ordering::SeqCst);
        self.profile = None;
        self.conflicts.clear();
        self.stop_autosync();
        for task in self.connecting.take().into_iter().chain(self.pinger.take()) {
            task.abort();
        }
        if let Some(client) = self.client.take() {
            let transfers = self.transfers.clone();
            tokio::spawn(async move {
                // Cancelled uploads still remove their temporary files.
                transfers.idle(Duration::from_secs(3)).await;
                let _ = tokio::time::timeout(PING_TIMEOUT, client.disconnect()).await;
            });
        }
    }

    fn show_profiles(&self, result: hashi_core::Result<Vec<ConnectionProfile>>, failure: &str) {
        match result {
            Ok(profiles) => self.events.send(BackendEvent::ProfilesLoaded(profiles)),
            Err(e) => self.events.notice(format!("{failure}: {e}")),
        }
    }

    fn load_agent_keys(&self) {
        let events = self.events.clone();
        tokio::spawn(async move {
            let (agents, keys) = hashi_core::list_all_available_keys().await;
            events.send(BackendEvent::AgentKeysLoaded { agents, keys });
        });
    }

    fn list_local(&self, path: String, refresh: bool) {
        self.show_local(path, refresh, || Ok(()));
    }

    fn list_remote(&self, path: String, refresh: bool) {
        self.show_remote(path, refresh, async |_| Ok(()));
    }

    /// Runs `op`, then shows the local folder `dir`.
    fn show_local(
        &self,
        dir: String,
        refresh: bool,
        op: impl FnOnce() -> hashi_core::Result<()> + Send + 'static,
    ) {
        let visit = Visit::new(&self.local_visit, refresh);
        let events = self.events.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = op() {
                events.notice(e.to_string());
            }
            let dir = local_fs::expand_path(&dir);
            match local_fs::list_dir(&dir) {
                Ok(entries) if visit.is_current() => events.send(BackendEvent::LocalListed {
                    path: local_fs::display_path(&dir),
                    entries,
                }),
                Ok(_) => {}
                Err(e) => events.notice(format!("Lokales Verzeichnis: {e}")),
            }
        });
    }

    /// Runs `op`, then shows the remote folder `dir`.
    fn show_remote<F: Future<Output = hashi_core::Result<()>> + Send>(
        &self,
        dir: String,
        refresh: bool,
        op: impl FnOnce(Arc<dyn RemoteClient>) -> F + Send + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            self.events.notice("Nicht verbunden");
            return;
        };
        let visit = Visit::new(&self.remote_visit, refresh);
        let events = self.events.clone();
        tokio::spawn(async move {
            if let Err(e) = op(client.clone()).await {
                events.notice(e.to_string());
            }
            let listed = client.list_dir(&dir).await;
            if !visit.is_current() {
                return;
            }
            match listed {
                Ok(entries) => events.send(BackendEvent::RemoteListed { path: dir, entries }),
                Err(e) => events.notice(format!("Remote-Verzeichnis: {e}")),
            }
        });
    }

    fn plan<F: Future<Output = hashi_core::Result<TransferPlan>> + Send>(
        &self,
        make: impl FnOnce(Arc<dyn RemoteClient>) -> F + Send + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            self.events.notice("Nicht verbunden");
            return;
        };
        let session = self.session;
        let (internal, events) = (self.internal_tx.clone(), self.events.clone());
        tokio::spawn(async move {
            match make(client).await {
                Ok(plan) => {
                    let _ = internal.send(Internal::Planned { session, plan });
                }
                Err(e) => events.notice(format!("Übertragung nicht möglich: {e}")),
            }
        });
    }

    fn execute(&self, plan: TransferPlan, overwrite: bool) {
        let Some(client) = self.client.clone() else {
            self.events.notice("Nicht verbunden");
            return;
        };
        let (transfers, events) = (self.transfers.clone(), self.events.clone());
        tokio::spawn(async move {
            let remote = plan.direction == TransferDirection::Upload;
            if let Err(e) = plan.execute(&client, &transfers, overwrite).await {
                events.notice(format!("Übertragung nicht möglich: {e}"));
            }
            events.send(BackendEvent::FilesChanged {
                local: !remote,
                remote,
            });
        });
    }

    fn toggle_autosync(&mut self, local_path: String, remote_path: String) {
        if self.stop_autosync() {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.events
                .notice("AutoSync benötigt eine aktive Server-Verbindung");
            return;
        };
        let config = AutoSyncConfig::new(local_fs::expand_path(&local_path), remote_path);
        let (tx, rx) = mpsc::unbounded_channel();
        // Registering a watch for every subfolder takes a while in large trees.
        let started = tokio::task::block_in_place(|| {
            AutoSyncHandle::start(config, client, self.transfers.clone(), tx)
        });
        match started {
            Ok(handle) => {
                let forwarder = tokio::spawn(forward_autosync(rx, self.events.clone()));
                self.autosync = Some((handle, forwarder));
            }
            Err(e) => self
                .events
                .notice(format!("AutoSync konnte nicht gestartet werden: {e}")),
        }
    }

    fn stop_autosync(&mut self) -> bool {
        let Some((handle, forwarder)) = self.autosync.take() else {
            return false;
        };
        forwarder.abort();
        drop(handle);
        self.events.send(BackendEvent::AutoSyncChanged {
            active: false,
            synced_count: 0,
            last_file: None,
        });
        true
    }
}

/// Remembers which navigation a listing belongs to.
struct Visit {
    counter: Arc<AtomicU64>,
    number: u64,
}

impl Visit {
    fn new(counter: &Arc<AtomicU64>, refresh: bool) -> Self {
        let number = if refresh {
            counter.load(Ordering::SeqCst)
        } else {
            counter.fetch_add(1, Ordering::SeqCst) + 1
        };
        Self {
            counter: counter.clone(),
            number,
        }
    }

    fn is_current(&self) -> bool {
        self.counter.load(Ordering::SeqCst) == self.number
    }
}

fn already_exists(path: &str) -> HashiError {
    HashiError::Protocol(format!("{path} existiert bereits"))
}

async fn open_connection(
    profile: &ConnectionProfile,
    known_hosts: Arc<Mutex<KnownHostsStore>>,
    events: &Events,
) -> Result<Connection, HashiError> {
    let client = hashi_core::connect(profile, known_hosts).await?;
    let path = match &profile.default_remote_path {
        Some(path) => path.clone(),
        None => client.initial_dir().await.unwrap_or_else(|_| "/".into()),
    };
    let entries = client.list_dir(&path).await.unwrap_or_else(|e| {
        events.notice(format!("Verzeichnis lesen fehlgeschlagen: {e}"));
        Vec::new()
    });
    Ok(Connection {
        client,
        path,
        entries,
    })
}

async fn ping(client: &Arc<dyn RemoteClient>) -> Option<u32> {
    tokio::time::timeout(PING_TIMEOUT, client.ping_ms())
        .await
        .ok()?
        .ok()
}

/// Passes the state of the queue to the UI, at most every 50 ms.
async fn forward_transfers(transfers: Arc<TransferManager>, events: Events) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    transfers.set_event_sender(tx);
    while let Some(first) = rx.recv().await {
        let (mut local, mut remote) = (false, false);
        let mut next = Some(first);
        while let Some(event) = next {
            if let TransferEvent::Updated(item) = event
                && item.status == TransferStatus::Completed
            {
                match item.direction {
                    TransferDirection::Upload => remote = true,
                    TransferDirection::Download => local = true,
                }
            }
            next = rx.try_recv().ok();
        }
        let (up_bps, down_bps) = transfers.aggregate_speeds();
        events.send(BackendEvent::TransfersUpdated {
            items: transfers.snapshot(),
            up_bps,
            down_bps,
        });
        if local || remote {
            events.send(BackendEvent::FilesChanged { local, remote });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn forward_autosync(mut rx: mpsc::UnboundedReceiver<AutoSyncEvent>, events: Events) {
    let mut synced_count = 0;
    while let Some(event) = rx.recv().await {
        let last_file = match event {
            AutoSyncEvent::Started { .. } => None,
            AutoSyncEvent::SyncedFile { relative_path, .. } => {
                synced_count += 1;
                Some(relative_path)
            }
            AutoSyncEvent::DeletedRemote { relative_path } => {
                synced_count += 1;
                Some(format!("− {relative_path}"))
            }
            AutoSyncEvent::Error(message) => {
                events.notice(message);
                continue;
            }
            AutoSyncEvent::Stopped => return,
        };
        events.send(BackendEvent::AutoSyncChanged {
            active: true,
            synced_count,
            last_file,
        });
    }
}

/// The login method as entered in the top bar.
pub fn current_auth(s: &HashiState) -> AuthMethod {
    let entered = s.key_input.text.clone();
    match &s.auth_method {
        AuthMethod::KeyFile { .. } => AuthMethod::KeyFile {
            path: entered.trim().to_string(),
            passphrase: None,
        },
        AuthMethod::Password(_) => AuthMethod::Password(entered),
        agent @ AuthMethod::Agent { .. } => agent.clone(),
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
    // Once the host is edited, this is no longer the saved profile.
    let saved = s
        .selected_profile_id
        .as_deref()
        .and_then(|id| s.profiles.iter().find(|p| p.id == id))
        .filter(|p| p.host == host);

    ConnectionProfile {
        id: saved.map_or_else(|| host.clone(), |p| p.id.clone()),
        name: saved.map_or_else(|| host.clone(), |p| p.name.clone()),
        protocol: s.protocol,
        port,
        username: s.user_input.text.trim().to_string(),
        auth: current_auth(s),
        default_remote_path: saved.and_then(|p| p.default_remote_path.clone()),
        default_local_path: saved.and_then(|p| p.default_local_path.clone()),
        host,
    }
}

fn join_remote(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// What is missing before connecting makes sense.
fn missing_input(profile: &ConnectionProfile) -> Option<&'static str> {
    let anonymous_ftp = profile.protocol != Protocol::Sftp
        && matches!(profile.username.as_str(), "" | "anonymous");
    match &profile.auth {
        _ if profile.host.is_empty() => Some("Bitte Host eingeben"),
        _ if profile.username.is_empty() && !anonymous_ftp => Some("Bitte Benutzer eingeben"),
        AuthMethod::Password(pw) if pw.is_empty() && !anonymous_ftp => {
            Some("Bitte Passwort eingeben")
        }
        _ => None,
    }
}

/// Turns a UI action into a backend command, or a notice when it can't be done.
fn command_for(s: &mut HashiState, action: UiAction) -> Result<Option<BackendCommand>, String> {
    let selected_entry = |s: &HashiState, is_remote: bool, name: &str| {
        let entries = if is_remote {
            &s.remote_entries
        } else {
            &s.local_entries
        };
        entries.iter().find(|e| e.name == name).cloned()
    };
    let path_of = |s: &HashiState, is_remote: bool, name: &str| {
        if is_remote {
            join_remote(&s.remote_path, name)
        } else {
            let dir = local_fs::expand_path(&s.local_path);
            dir.join(name).to_string_lossy().into_owned()
        }
    };
    let file_op = |s: &HashiState, is_remote: bool, op: FileOp| {
        if is_remote {
            let dir = s.remote_path.clone();
            BackendCommand::RemoteOp { op, dir }
        } else {
            let dir = s.local_path.clone();
            BackendCommand::LocalOp { op, dir }
        }
    };
    let check_name = |name: &str| match local_fs::is_plain_name(name) {
        true => Ok(()),
        false => Err(format!("„{name}“ ist kein gültiger Name")),
    };

    Ok(Some(match action {
        UiAction::Connect => {
            let profile = profile_from_state(s);
            if let Some(missing) = missing_input(&profile) {
                return Err(missing.into());
            }
            s.begin_connecting(&profile.id, &profile.host);
            BackendCommand::Connect(profile)
        }
        UiAction::Disconnect => BackendCommand::Disconnect,
        UiAction::TrustHostKey(prompt) => {
            let profile = profile_from_state(s);
            s.begin_connecting(&profile.id, &prompt.host);
            BackendCommand::TrustHostKey(prompt)
        }
        UiAction::UsePassphrase(passphrase) => {
            let profile = profile_from_state(s);
            s.begin_connecting(&profile.id, &profile.host);
            BackendCommand::UsePassphrase(passphrase)
        }
        UiAction::SaveNewProfile(profile) => BackendCommand::SaveProfile(profile),
        UiAction::DeleteProfile(id) => BackendCommand::DeleteProfile(id),
        UiAction::NavigateLocal(path) => BackendCommand::ListLocal {
            path,
            refresh: false,
        },
        UiAction::NavigateRemote(path) => BackendCommand::ListRemote {
            path,
            refresh: false,
        },
        UiAction::RefreshBoth => {
            s.local_refresh_at = Some(0.0);
            s.remote_refresh_at = Some(0.0);
            return Ok(None);
        }
        UiAction::UploadSelected => {
            let name = s.local_selected.clone().ok_or("Lokal ist nichts ausgewählt")?;
            BackendCommand::Upload {
                local_path: local_fs::expand_path(&s.local_path).join(name),
                remote_dir: s.remote_path.clone(),
            }
        }
        UiAction::DownloadSelected => {
            let name = s.remote_selected.as_deref();
            let entry = name.and_then(|name| selected_entry(s, true, name));
            BackendCommand::Download {
                entry: entry.ok_or("Auf dem Server ist nichts ausgewählt")?,
                local_dir: local_fs::expand_path(&s.local_path),
            }
        }
        UiAction::ResolveConflict { id, choice } => BackendCommand::ResolveConflict { id, choice },
        UiAction::CreateFolder { is_remote, name } => {
            check_name(&name)?;
            let path = path_of(s, is_remote, &name);
            file_op(s, is_remote, FileOp::CreateFolder(path))
        }
        UiAction::RenameItem {
            is_remote,
            old_name,
            new_name,
        } => {
            check_name(&new_name)?;
            let from = path_of(s, is_remote, &old_name);
            let to = path_of(s, is_remote, &new_name);
            file_op(s, is_remote, FileOp::Rename { from, to })
        }
        UiAction::DeleteItem { is_remote, name } => {
            let Some(entry) = selected_entry(s, is_remote, &name) else {
                return Ok(None);
            };
            let op = FileOp::Delete {
                path: path_of(s, is_remote, &name),
                is_real_dir: entry.is_dir && !entry.is_symlink,
            };
            file_op(s, is_remote, op)
        }
        UiAction::ChmodItem { name, mode } => {
            let path = path_of(s, true, &name);
            file_op(s, true, FileOp::Chmod { path, mode })
        }
        UiAction::CancelTransfer(id) => BackendCommand::CancelTransfer(id),
        UiAction::RetryTransfer(id) => BackendCommand::RetryTransfer(id),
        UiAction::ClearFinished => BackendCommand::ClearFinished,
        UiAction::RefreshAgentKeys => BackendCommand::LoadAgentKeys,
        UiAction::ToggleAutoSync => BackendCommand::ToggleAutoSync {
            local_path: s.local_path.clone(),
            remote_path: s.remote_path.clone(),
        },
    }))
}

fn apply_event(s: &mut HashiState, event: BackendEvent, clock: f64) {
    match event {
        BackendEvent::ProfilesLoaded(profiles) => {
            let selected = s.selected_profile_id.take();
            s.selected_profile_id = selected.filter(|id| profiles.iter().any(|p| &p.id == id));
            s.profiles = profiles;
        }
        BackendEvent::LocalListed { path, mut entries } => {
            sort_entries(&mut entries, s.local_sort.0, s.local_sort.1);
            let same = s.local_path == path;
            s.local_selected = s
                .local_selected
                .take()
                .filter(|name| same && entries.iter().any(|e| &e.name == name));
            s.local_path = path;
            s.local_entries = entries;
        }
        BackendEvent::RemoteListed { path, mut entries } => {
            sort_entries(&mut entries, s.remote_sort.0, s.remote_sort.1);
            let same = s.remote_path == path;
            s.remote_selected = s
                .remote_selected
                .take()
                .filter(|name| same && entries.iter().any(|e| &e.name == name));
            s.remote_path = path;
            s.remote_entries = entries;
        }
        BackendEvent::Connected {
            session,
            remote_path,
            mut entries,
        } => {
            sort_entries(&mut entries, s.remote_sort.0, s.remote_sort.1);
            s.end_connecting();
            s.profile_statuses
                .insert(session.profile_id.clone(), ConnectionStatus::Connected);
            s.session_elapsed_secs = 0;
            s.session = Some(session);
            s.remote_path = remote_path;
            s.remote_entries = entries;
            s.remote_selected = None;
        }
        BackendEvent::Disconnected => {
            s.end_connecting();
            s.session = None;
            s.remote_entries.clear();
            s.remote_selected = None;
        }
        BackendEvent::HostKeyPrompt(prompt) => {
            s.end_connecting();
            s.show_dialog(ActiveDialog::HostKeyPrompt(prompt));
        }
        BackendEvent::PassphraseRequired { path, wrong } => {
            s.end_connecting();
            s.show_dialog(ActiveDialog::Passphrase { path, wrong });
        }
        BackendEvent::Conflict(conflict) => s.show_dialog(ActiveDialog::Overwrite(conflict)),
        BackendEvent::TransfersUpdated {
            items,
            up_bps,
            down_bps,
        } => {
            s.transfers = items;
            s.aggregate_up_bps = up_bps;
            s.aggregate_down_bps = down_bps;
        }
        BackendEvent::FilesChanged { local, remote } => {
            if local {
                s.local_refresh_at.get_or_insert(clock + REFRESH_DELAY);
            }
            if remote {
                s.remote_refresh_at.get_or_insert(clock + REFRESH_DELAY);
            }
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
        BackendEvent::Notice(msg) => s.show_notice(msg, clock),
    }
}

/// Rune `AppSpec::poll` hook: dispatches queued `UiAction`s and applies incoming `BackendEvent`s.
/// `clock` is the time since the app started, in seconds.
pub fn poll_backend(s: &mut HashiState, clock: f64, tx: &mut rune::Tx) -> bool {
    if s.is_demo {
        return false;
    }

    // Lazily start Tokio bridge on first live poll
    if s.bridge.is_none() {
        match BackendBridge::start(s.max_parallel, s.waker.clone()) {
            Ok(bridge) => s.bridge = Some(bridge),
            Err(_) => return false,
        }
    }
    let mut dirty = false;

    // 1. Dispatch pending UI actions
    for action in std::mem::take(&mut s.pending_actions) {
        dirty = true;
        match command_for(s, action) {
            Ok(Some(command)) => s.send(command),
            Ok(None) => {}
            Err(notice) => s.show_notice(notice, clock),
        }
    }

    // 2. Drain incoming backend events
    while let Some(event) = s.bridge.as_mut().and_then(BackendBridge::try_recv) {
        dirty = true;
        apply_event(s, event, clock);
    }
    dirty |= s.show_next_dialog();

    // 3. Whatever is due by now
    if s.local_refresh_at.is_some_and(|at| at <= clock) {
        s.local_refresh_at = None;
        s.send(BackendCommand::ListLocal {
            path: s.local_path.clone(),
            refresh: true,
        });
    }
    if s.remote_refresh_at.is_some_and(|at| at <= clock) {
        s.remote_refresh_at = None;
        if s.session.is_some() {
            s.send(BackendCommand::ListRemote {
                path: s.remote_path.clone(),
                refresh: true,
            });
        }
    }
    if s.notice_until.is_some_and(|at| at <= clock) {
        s.notice_until = None;
        s.status_notice = None;
        dirty = true;
    }
    if let Some(ref sess) = s.session {
        let elapsed = (chrono::Utc::now() - sess.connected_at).num_seconds().max(0) as u64;
        if elapsed != s.session_elapsed_secs {
            s.session_elapsed_secs = elapsed;
            dirty = true;
        }
        tx.wake_after(Duration::from_secs(1));
    }
    for due in [s.local_refresh_at, s.remote_refresh_at, s.notice_until]
        .into_iter()
        .flatten()
    {
        tx.wake_at(due);
    }

    dirty
}

#[cfg(test)]
mod tests {
    //! Drives the real window contents against a real FTP server (see `hashi-core/tests`).

    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    use rune::{Key, KeyEvent, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::state::text_edit;

    struct App {
        rt: Runtime<HashiState>,
        last_frame: Instant,
        server: Child,
        dir: TempDir,
        port: u16,
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.server.kill();
            let _ = self.server.wait();
        }
    }

    impl App {
        fn start() -> Option<Self> {
            let available = Command::new("python3")
                .args(["-c", "import pyftpdlib"])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !available {
                assert!(
                    std::env::var_os("HASHI_REQUIRE_SERVERS").is_none(),
                    "pyftpdlib is not available"
                );
                eprintln!("skipped: pyftpdlib is not available");
                return None;
            }
            let dir = TempDir::new().unwrap();
            std::fs::create_dir(dir.path().join("remote")).unwrap();
            std::fs::create_dir(dir.path().join("local")).unwrap();
            let script = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../hashi-core/tests/ftp_server.py"
            );
            let mut server = Command::new("python3")
                .arg(script)
                .arg(dir.path().join("remote"))
                .arg("10")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(server.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            let port: u16 = line.trim().parse().unwrap();

            let mut state = HashiState::live_initial();
            state.bridge = Some(
                BackendBridge::start_with(
                    2,
                    None,
                    ProfileStore::with_path(dir.path().join("profiles.json")),
                    KnownHostsStore::with_path(dir.path().join("known_hosts.json")),
                )
                .unwrap(),
            );
            let env = rune::Env::new(false, 1.0);
            let mut rt = Runtime::new(state, crate::ui::view, (1280.0, 800.0), env);
            rt.poll = Some(poll_backend);

            let mut app = App {
                rt,
                last_frame: Instant::now(),
                server,
                dir,
                port,
            };
            app.until("the home folder", |s| s.local_path == "~");
            let local = app.dir.path().join("local").display().to_string();
            app.rt.state.navigate_local(local.clone());
            app.until("the local folder", |s| s.local_path == local);
            Some(app)
        }

        fn frame(&mut self) {
            let now = Instant::now();
            // Rune wants the time since the last frame.
            self.rt.frame((now - self.last_frame).as_secs_f64());
            self.last_frame = now;
        }

        fn until(&mut self, what: &str, done: impl Fn(&HashiState) -> bool) {
            let started = Instant::now();
            while !done(&self.rt.state) {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "waited for {what}; notice: {:?}",
                    self.rt.state.status_notice
                );
                std::thread::sleep(Duration::from_millis(10));
                self.frame();
            }
            self.frame();
        }

        fn click(&mut self, key: &str) {
            self.frame();
            let (x, y) = self
                .rt
                .find(key)
                .unwrap_or_else(|| panic!("no element {key}"));
            self.rt.pointer_down(x, y);
            self.rt.pointer_up(x, y);
            self.frame();
        }

        fn connect(&mut self) {
            self.rt.state.set_protocol(Protocol::Ftp);
            self.rt.state.host_input = text_edit("127.0.0.1");
            self.rt.state.port_input = text_edit(&self.port.to_string());
            self.rt.state.user_input = text_edit("deploy");
            self.rt.state.key_input = text_edit("secret");
            self.click("connect-btn");
            // A local server may already have answered.
            assert!(self.rt.state.connecting || self.rt.state.session.is_some());
            self.until("the connection", |s| s.session.is_some());
        }

        fn write(&self, path: &str, contents: &str) {
            std::fs::write(self.dir.path().join(path), contents).unwrap();
        }

        fn read(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.path().join(path)).ok()
        }

        fn refresh(&mut self) {
            self.rt.state.push_action(UiAction::RefreshBoth);
            self.frame();
        }
    }

    fn has(entries: &[FileEntry], name: &str) -> bool {
        entries.iter().any(|e| e.name == name)
    }

    #[test]
    fn files_are_transferred_and_managed_through_the_window() {
        let Some(mut app) = App::start() else { return };
        app.connect();
        assert_eq!(app.rt.state.remote_path, "/");

        // Upload, and the remote pane shows the new file by itself.
        app.write("local/a.txt", "one");
        app.refresh();
        app.until("a.txt", |s| has(&s.local_entries, "a.txt"));
        app.click("local-pane-row-0-a.txt");
        app.click("action-upload");
        app.until("the uploaded file", |s| has(&s.remote_entries, "a.txt"));
        assert_eq!(app.read("remote/a.txt").as_deref(), Some("one"));

        // Uploading again asks first; cancelling and skipping change nothing.
        app.write("local/a.txt", "two");
        for (button, expected) in [("cancel", "one"), ("skip", "one"), ("confirm", "two")] {
            app.click("action-upload");
            app.until("the question", |s| {
                matches!(s.active_dialog, Some(ActiveDialog::Overwrite(_)))
            });
            app.click(button);
            assert!(app.rt.state.active_dialog.is_none());
            app.until("the transfers", |s| s.active_queue_count() == 0);
            if button == "confirm" {
                app.until("the second upload", |s| s.completed_count() == 2);
            }
            assert_eq!(app.read("remote/a.txt").as_deref(), Some(expected), "{button}");
        }

        // Rename with F2, then delete with Delete and the confirmation.
        app.click("remote-pane-row-0-a.txt");
        app.rt.key(KeyEvent::from(Key::Function(2)));
        app.frame();
        assert_eq!(app.rt.state.dialog_input.text, "a.txt");
        app.rt.state.dialog_input = text_edit("b.txt");
        app.click("confirm");
        app.until("the new name", |s| has(&s.remote_entries, "b.txt"));

        app.click("remote-pane-row-0-b.txt");
        app.rt.key(KeyEvent::from(Key::Delete));
        app.frame();
        assert!(matches!(
            app.rt.state.active_dialog,
            Some(ActiveDialog::Delete { .. })
        ));
        app.click("cancel");
        assert!(app.read("remote/b.txt").is_some());
        app.click("remote-delete");
        app.click("confirm");
        app.until("the deletion", |s| s.remote_entries.is_empty());
        assert!(app.read("remote/b.txt").is_none());

        // A folder that can't be opened leaves path and entries as they were.
        app.write("remote/keep", "x");
        app.refresh();
        app.until("keep", |s| has(&s.remote_entries, "keep"));
        app.rt.state.navigate_remote("/nope".into());
        app.frame();
        app.until("the error", |s| s.status_notice.is_some());
        assert_eq!(app.rt.state.remote_path, "/");
        assert!(
            app.rt.find("status-notice").is_some(),
            "not shown: {:?}, connected: {}",
            app.rt.state.status_notice,
            app.rt.state.session.is_some()
        );

        app.click("connect-btn");
        app.until("the end of the session", |s| s.session.is_none());
        assert!(app.rt.state.remote_entries.is_empty());
    }

    #[test]
    fn an_unreachable_server_can_be_cancelled() {
        let Some(mut app) = App::start() else { return };
        // Accepts connections but never says anything.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        app.rt.state.set_protocol(Protocol::Ftp);
        app.rt.state.host_input = text_edit("127.0.0.1");
        app.rt.state.port_input = text_edit(&silent.local_addr().unwrap().port().to_string());
        app.click("connect-btn");
        assert!(app.rt.state.connecting);

        // Browsing locally still works meanwhile.
        app.rt.state.navigate_local("~".into());
        app.frame();
        app.until("the home folder", |s| s.local_path == "~");
        assert!(app.rt.state.connecting);

        app.click("connect-btn");
        app.until("the cancellation", |s| !s.connecting);
    }

    #[test]
    fn saved_profiles_keep_the_login_method_but_no_password() {
        let Some(mut app) = App::start() else { return };
        app.rt.state.set_protocol(Protocol::Ftp);
        app.rt.state.host_input = text_edit("ftp.example.com");
        app.rt.state.key_input = text_edit("secret");
        app.click("add-profile-btn");
        app.rt.state.dialog_input = text_edit("web");
        app.click("confirm");
        let stored = || std::fs::read_to_string(app.dir.path().join("profiles.json"));
        let started = Instant::now();
        while stored().is_err() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stored = stored().unwrap();
        assert!(stored.contains("Password"), "{stored}");
        assert!(!stored.contains("secret"), "{stored}");
    }
}

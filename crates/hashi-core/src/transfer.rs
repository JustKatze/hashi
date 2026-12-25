use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot, Semaphore};
use uuid::Uuid;

use crate::client::{CancelFlag, ProgressCallback, RemoteClient};
use crate::model::{HashiError, TransferDirection, TransferItem, TransferStatus};

/// Live notification emitted by [`TransferManager`] when queue state changes.
#[derive(Debug, Clone)]
pub enum TransferEvent {
    Updated(TransferItem),
    Removed(Uuid),
    Cleared,
}

/// Smallest pause between two progress events of one transfer.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

struct ManagerState {
    items: Vec<TransferItem>,
    /// The flag of each transfer's current attempt; also tells attempts apart after a retry.
    cancels: HashMap<Uuid, CancelFlag>,
    /// The server account of each transfer.
    endpoints: HashMap<Uuid, String>,
    /// Told how a transfer ended, once.
    waiters: HashMap<Uuid, Vec<oneshot::Sender<TransferStatus>>>,
    /// One lock per file being written, so two transfers never write to it at once.
    targets: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    events: Option<mpsc::UnboundedSender<TransferEvent>>,
}

/// Manages a bounded-concurrency queue of file uploads and downloads.
#[derive(Clone)]
pub struct TransferManager {
    semaphore: Arc<Semaphore>,
    max_parallel: usize,
    state: Arc<Mutex<ManagerState>>,
}

impl Default for TransferManager {
    fn default() -> Self {
        Self::new(4)
    }
}

impl TransferManager {
    pub fn new(max_parallel: usize) -> Self {
        let max_parallel = max_parallel.max(1);
        Self {
            semaphore: Arc::new(Semaphore::new(max_parallel)),
            max_parallel,
            state: Arc::new(Mutex::new(ManagerState {
                items: Vec::new(),
                cancels: HashMap::new(),
                endpoints: HashMap::new(),
                waiters: HashMap::new(),
                targets: HashMap::new(),
                events: None,
            })),
        }
    }

    pub fn max_parallel(&self) -> usize {
        self.max_parallel
    }

    /// Attaches an event channel that receives updates on queue changes and progress.
    pub fn set_event_sender(&self, tx: mpsc::UnboundedSender<TransferEvent>) {
        if let Ok(mut state) = self.state.lock() {
            state.events = Some(tx);
        }
    }

    /// Resolves once transfer `id` ends. An unknown `id` never resolves with a status.
    pub fn completion(&self, id: Uuid) -> oneshot::Receiver<TransferStatus> {
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        match state.items.iter().find(|i| i.id == id).map(|i| &i.status) {
            Some(status) if is_active(status) => state.waiters.entry(id).or_default().push(tx),
            Some(status) => {
                let _ = tx.send(status.clone());
            }
            None => {}
        }
        rx
    }

    /// Enqueues a file upload and schedules it on the Tokio runtime.
    ///
    /// An identical upload that hasn't started yet will send the file as it is by then, so its id
    /// is returned instead of queueing the same work twice.
    pub fn enqueue_upload(
        &self,
        client: Arc<dyn RemoteClient>,
        local_path: PathBuf,
        remote_path: String,
    ) -> Uuid {
        let file_name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("upload")
            .to_string();
        let total_bytes = std::fs::metadata(&local_path)
            .map(|m| m.len())
            .unwrap_or(0);

        self.enqueue(
            client,
            file_name,
            local_path.to_string_lossy().to_string(),
            remote_path,
            TransferDirection::Upload,
            total_bytes,
        )
    }

    /// Enqueues a file download and schedules it on the Tokio runtime.
    pub fn enqueue_download(
        &self,
        client: Arc<dyn RemoteClient>,
        remote_path: String,
        local_path: PathBuf,
        total_bytes: u64,
    ) -> Uuid {
        let file_name = remote_path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("download")
            .to_string();

        self.enqueue(
            client,
            file_name,
            local_path.to_string_lossy().to_string(),
            remote_path,
            TransferDirection::Download,
            total_bytes,
        )
    }

    fn enqueue(
        &self,
        client: Arc<dyn RemoteClient>,
        file_name: String,
        local_path: String,
        remote_path: String,
        direction: TransferDirection,
        total_bytes: u64,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let item = TransferItem {
            id,
            file_name,
            local_path,
            remote_path,
            direction,
            total_bytes,
            transferred_bytes: 0,
            speed_bps: 0,
            status: TransferStatus::Queued,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let endpoint = client.session_info().endpoint();

        {
            let mut state = self.state.lock().unwrap();
            if let Some(queued) = state.items.iter().find(|i| {
                i.status == TransferStatus::Queued
                    && state.endpoints.get(&i.id) == Some(&endpoint)
                    && i.direction == item.direction
                    && i.local_path == item.local_path
                    && i.remote_path == item.remote_path
            }) {
                return queued.id;
            }
            state.items.push(item.clone());
            state.cancels.insert(id, cancel.clone());
            state.endpoints.insert(id, endpoint);
            if let Some(tx) = &state.events {
                let _ = tx.send(TransferEvent::Updated(item.clone()));
            }
        }

        self.spawn_worker(id, client, cancel, item);
        id
    }

    /// Requests cancellation of an active or queued transfer.
    pub fn cancel(&self, id: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(item) = state
            .items
            .iter_mut()
            .find(|i| i.id == id && is_active(&i.status))
        else {
            return false;
        };
        item.status = TransferStatus::Cancelled;
        item.speed_bps = 0;
        let item = item.clone();
        if let Some(flag) = state.cancels.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
        state.finish(id, &TransferStatus::Cancelled);
        if let Some(tx) = &state.events {
            let _ = tx.send(TransferEvent::Updated(item));
        }
        true
    }

    /// Requests cancellation of everything that hasn't finished.
    pub fn cancel_active(&self) {
        let active: Vec<Uuid> = {
            let state = self.state.lock().unwrap();
            let active = state.items.iter().filter(|i| is_active(&i.status));
            active.map(|i| i.id).collect()
        };
        for id in active {
            self.cancel(id);
        }
    }

    /// Waits up to `grace` until no transfer is running, so cancelled ones can clean up.
    pub async fn idle(&self, grace: Duration) {
        // Every worker holds a permit until it is done.
        let all = self.semaphore.acquire_many(self.max_parallel as u32);
        let _ = tokio::time::timeout(grace, all).await;
    }

    /// Retries a failed or cancelled transfer. Refused if `client` is connected to another server
    /// or account than the transfer was started with.
    pub fn retry(&self, id: Uuid, client: Arc<dyn RemoteClient>) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let item = {
            let mut state = self.state.lock().unwrap();
            if state.endpoints.get(&id) != Some(&client.session_info().endpoint()) {
                return false;
            }
            let Some(item) = state.items.iter_mut().find(|i| i.id == id) else {
                return false;
            };
            if !matches!(
                item.status,
                TransferStatus::Failed(_) | TransferStatus::Cancelled
            ) {
                return false;
            }
            item.transferred_bytes = 0;
            item.speed_bps = 0;
            item.status = TransferStatus::Queued;
            let cloned = item.clone();
            state.cancels.insert(id, cancel.clone());
            if let Some(tx) = &state.events {
                let _ = tx.send(TransferEvent::Updated(cloned.clone()));
            }
            cloned
        };

        self.spawn_worker(id, client, cancel, item);
        true
    }

    /// Removes completed, failed, and cancelled items from the queue.
    pub fn clear_completed(&self) {
        let mut state = self.state.lock().unwrap();
        let active_ids: Vec<Uuid> = state
            .items
            .iter()
            .filter(|i| is_active(&i.status))
            .map(|i| i.id)
            .collect();
        state.items.retain(|i| active_ids.contains(&i.id));
        state.cancels.retain(|id, _| active_ids.contains(id));
        state.endpoints.retain(|id, _| active_ids.contains(id));
        if let Some(tx) = &state.events {
            let _ = tx.send(TransferEvent::Cleared);
        }
    }

    /// Returns a cloned snapshot of all transfers currently in the queue.
    pub fn snapshot(&self) -> Vec<TransferItem> {
        self.state.lock().unwrap().items.clone()
    }

    /// Returns aggregate `(upload_bps, download_bps)` across currently running transfers.
    pub fn aggregate_speeds(&self) -> (u64, u64) {
        let state = self.state.lock().unwrap();
        let mut up = 0u64;
        let mut down = 0u64;
        for item in &state.items {
            if matches!(item.status, TransferStatus::Running) {
                match item.direction {
                    TransferDirection::Upload => up += item.speed_bps,
                    TransferDirection::Download => down += item.speed_bps,
                }
            }
        }
        (up, down)
    }

    fn spawn_worker(
        &self,
        id: Uuid,
        client: Arc<dyn RemoteClient>,
        cancel: CancelFlag,
        item: TransferItem,
    ) {
        let semaphore = self.semaphore.clone();
        let state = self.state.clone();

        tokio::spawn(async move {
            // Wait for the target before taking a permit, or transfers to one busy file would
            // keep others from running.
            let target_key = target_key(client.as_ref(), &item);
            let target = {
                let mut st = state.lock().unwrap();
                st.targets.entry(target_key.clone()).or_default().clone()
            };
            {
                let _target = target.lock().await;
                let Ok(_permit) = semaphore.acquire().await else {
                    return;
                };
                run_transfer(&state, id, client.as_ref(), &cancel, &item).await;
            }

            let mut st = state.lock().unwrap();
            // The map and this task hold the last two references when nobody else waits.
            if Arc::strong_count(&target) <= 2 {
                st.targets.remove(&target_key);
            }
        });
    }
}

impl ManagerState {
    fn finish(&mut self, id: Uuid, status: &TransferStatus) {
        for waiter in self.waiters.remove(&id).unwrap_or_default() {
            let _ = waiter.send(status.clone());
        }
    }
}

fn is_active(status: &TransferStatus) -> bool {
    matches!(
        status,
        TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
    )
}

fn target_key(client: &dyn RemoteClient, item: &TransferItem) -> String {
    match item.direction {
        TransferDirection::Upload => {
            format!("{}{}", client.session_info().endpoint(), item.remote_path)
        }
        TransferDirection::Download => item.local_path.clone(),
    }
}

async fn run_transfer(
    state: &Arc<Mutex<ManagerState>>,
    id: Uuid,
    client: &dyn RemoteClient,
    cancel: &CancelFlag,
    item: &TransferItem,
) {
    // `cancel` already reported the state of a transfer that never started.
    let started_running = update_item(state, id, cancel, |entry| {
        entry.status = TransferStatus::Running;
    });
    if !started_running {
        return;
    }

    let started = Instant::now();
    let last_event = Mutex::new(None::<Instant>);
    let progress_state = state.clone();
    let progress_cancel = cancel.clone();
    let progress: ProgressCallback = Arc::new(move |done, total| {
        {
            let mut last = last_event.lock().unwrap();
            if done != total && last.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
                return;
            }
            *last = Some(Instant::now());
        }
        let elapsed = started.elapsed().as_secs_f64();
        let speed = if elapsed > 0.05 {
            (done as f64 / elapsed) as u64
        } else {
            0
        };
        update_item(&progress_state, id, &progress_cancel, |entry| {
            entry.transferred_bytes = done;
            if total > 0 {
                entry.total_bytes = total;
            }
            entry.speed_bps = speed;
        });
    });

    let local_path = PathBuf::from(&item.local_path);
    let result = match item.direction {
        TransferDirection::Upload => {
            client
                .upload_file(&local_path, &item.remote_path, progress, cancel.clone())
                .await
        }
        TransferDirection::Download => {
            client
                .download_file(&item.remote_path, &local_path, progress, cancel.clone())
                .await
        }
    };

    let status = match &result {
        Ok(_) => TransferStatus::Completed,
        Err(HashiError::Cancelled) => TransferStatus::Cancelled,
        Err(err) => TransferStatus::Failed(err.to_string()),
    };
    update_item(state, id, cancel, |entry| {
        if let Ok(bytes) = result {
            entry.transferred_bytes = bytes;
            entry.total_bytes = bytes;
        }
        entry.speed_bps = 0;
        entry.status = status.clone();
    });

    let mut st = state.lock().unwrap();
    if st.cancels.get(&id).is_some_and(|flag| Arc::ptr_eq(flag, cancel)) {
        st.cancels.remove(&id);
        st.finish(id, &status);
    }
}

/// Changes the item unless this attempt was cancelled or replaced by a retry, which own its
/// state from then on.
fn update_item(
    state: &Arc<Mutex<ManagerState>>,
    id: Uuid,
    attempt: &CancelFlag,
    mutate: impl FnOnce(&mut TransferItem),
) -> bool {
    let mut st = state.lock().unwrap();
    let current = st.cancels.get(&id).is_some_and(|flag| Arc::ptr_eq(flag, attempt));
    if !current || attempt.load(Ordering::Relaxed) {
        return false;
    }
    let Some(item) = st.items.iter_mut().find(|i| i.id == id) else {
        return false;
    };
    mutate(item);
    let item = item.clone();
    if let Some(tx) = &st.events {
        let _ = tx.send(TransferEvent::Updated(item));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileEntry, Protocol, RemoteStat, Result, SessionInfo};
    use async_trait::async_trait;
    use chrono::Utc;
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    #[derive(Default)]
    struct MockClient {
        should_fail: AtomicBool,
        running: AtomicUsize,
        most_running: AtomicUsize,
        uploads: AtomicUsize,
    }

    #[async_trait]
    impl RemoteClient for MockClient {
        fn session_info(&self) -> SessionInfo {
            SessionInfo {
                profile_id: "mock".into(),
                profile_name: "Mock".into(),
                protocol: Protocol::Sftp,
                host: "localhost".into(),
                port: 22,
                username: "deploy".into(),
                cipher: "mock".into(),
                fingerprint: "SHA256:mock".into(),
                host_key_trusted: true,
                connected_at: Utc::now(),
                latency_ms: Some(1),
            }
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<FileEntry>> {
            Ok(vec![])
        }
        async fn initial_dir(&self) -> Result<String> {
            Ok("/".into())
        }
        async fn stat(&self, _path: &str) -> Result<Option<RemoteStat>> {
            Ok(None)
        }
        async fn write_remote(
            &self,
            _local_path: &Path,
            _remote_path: &str,
            _progress: ProgressCallback,
            _cancel: CancelFlag,
        ) -> Result<u64> {
            unreachable!("uploads are mocked as a whole")
        }
        async fn read_remote(
            &self,
            _remote_path: &str,
            _local_path: &Path,
            _progress: ProgressCallback,
            _cancel: CancelFlag,
        ) -> Result<u64> {
            unreachable!("downloads are mocked as a whole")
        }
        async fn mkdir(&self, _path: &str) -> Result<()> {
            Ok(())
        }
        async fn rename(&self, _from: &str, _to: &str) -> Result<()> {
            Ok(())
        }
        async fn remove_file(&self, _path: &str) -> Result<()> {
            Ok(())
        }
        async fn remove_dir(&self, _path: &str) -> Result<()> {
            Ok(())
        }
        async fn chmod(&self, _path: &str, _mode: u32) -> Result<()> {
            Ok(())
        }
        async fn upload_file(
            &self,
            _local_path: &Path,
            _remote_path: &str,
            progress: ProgressCallback,
            cancel: CancelFlag,
        ) -> Result<u64> {
            if self.should_fail.load(Ordering::Relaxed) {
                return Err(HashiError::Connection("simulated error".into()));
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(HashiError::Cancelled);
            }
            let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_running.fetch_max(running, Ordering::SeqCst);
            self.uploads.fetch_add(1, Ordering::SeqCst);
            progress(50, 100);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            progress(100, 100);
            Ok(100)
        }
        async fn download_file(
            &self,
            _remote_path: &str,
            _local_path: &Path,
            progress: ProgressCallback,
            cancel: CancelFlag,
        ) -> Result<u64> {
            if cancel.load(Ordering::Relaxed) {
                return Err(HashiError::Cancelled);
            }
            progress(64, 64);
            Ok(64)
        }
        async fn ping_ms(&self) -> Result<u32> {
            Ok(1)
        }
        async fn disconnect(&self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn upload_download_and_clear() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("sample.bin");
        std::fs::write(&file, vec![0u8; 100]).unwrap();

        let mgr = TransferManager::new(2);
        let (tx, mut rx) = mpsc::unbounded_channel();
        mgr.set_event_sender(tx);

        let client: Arc<dyn RemoteClient> = Arc::new(MockClient::default());

        let up_id = mgr.enqueue_upload(client.clone(), file, "/remote/sample.bin".into());
        let dl_id = mgr.enqueue_download(
            client,
            "/remote/out.bin".into(),
            tmp.path().join("out.bin"),
            64,
        );

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let snap = mgr.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(
            snap.iter().find(|i| i.id == up_id).unwrap().status,
            TransferStatus::Completed
        );
        assert_eq!(
            snap.iter().find(|i| i.id == dl_id).unwrap().status,
            TransferStatus::Completed
        );
        assert!(rx.try_recv().is_ok());

        mgr.clear_completed();
        assert!(mgr.snapshot().is_empty());
    }

    #[tokio::test]
    async fn retry_failed_transfer() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("retry.bin");
        std::fs::write(&file, vec![1u8; 100]).unwrap();

        let mgr = TransferManager::new(2);
        let mock = Arc::new(MockClient {
            should_fail: AtomicBool::new(true),
            ..Default::default()
        });

        let id = mgr.enqueue_upload(mock.clone(), file, "/remote/retry.bin".into());
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        assert!(matches!(
            mgr.snapshot()[0].status,
            TransferStatus::Failed(_)
        ));

        mock.should_fail.store(false, Ordering::Relaxed);
        assert!(mgr.retry(id, mock));
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        assert_eq!(mgr.snapshot()[0].status, TransferStatus::Completed);
    }

    #[tokio::test]
    async fn uploads_to_one_file_never_overlap_and_queued_ones_merge() {
        let mgr = TransferManager::new(4);
        let mock = Arc::new(MockClient::default());
        let enqueue =
            || mgr.enqueue_upload(mock.clone(), "/tmp/site.css".into(), "/www/site.css".into());

        let first = enqueue();
        tokio::time::sleep(Duration::from_millis(3)).await; // now running
        let second = enqueue();
        let third = enqueue();
        assert_ne!(first, second, "a running upload may have read old contents already");
        assert_eq!(second, third, "a waiting upload covers later changes");

        assert_eq!(mgr.completion(second).await.unwrap(), TransferStatus::Completed);
        assert_eq!(mock.most_running.load(Ordering::SeqCst), 1);
        assert_eq!(mock.uploads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn retry_after_cancel_is_not_overwritten_by_the_old_attempt() {
        let mgr = TransferManager::new(1);
        let mock = Arc::new(MockClient::default());
        let blocker = mgr.enqueue_upload(mock.clone(), "/tmp/a".into(), "/a".into());
        let id = mgr.enqueue_upload(mock.clone(), "/tmp/b".into(), "/b".into());

        assert!(mgr.cancel(id));
        assert_eq!(mgr.completion(id).await.unwrap(), TransferStatus::Cancelled);
        assert!(mgr.retry(id, mock.clone()));

        assert_eq!(mgr.completion(blocker).await.unwrap(), TransferStatus::Completed);
        assert_eq!(mgr.completion(id).await.unwrap(), TransferStatus::Completed);
        assert_eq!(mock.uploads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancelling_everything_stops_queued_and_running_transfers() {
        let mgr = TransferManager::new(1);
        let mock = Arc::new(MockClient::default());
        for name in ["/a", "/b", "/c"] {
            mgr.enqueue_upload(mock.clone(), name.into(), name.into());
        }
        mgr.cancel_active();
        mgr.idle(Duration::from_secs(1)).await;
        assert!(mgr.snapshot().iter().all(|i| i.status == TransferStatus::Cancelled));
        assert_eq!(mock.running.load(Ordering::SeqCst), 0);
    }
}

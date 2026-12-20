use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{mpsc, Semaphore};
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

struct ManagerState {
    items: Vec<TransferItem>,
    cancels: HashMap<Uuid, CancelFlag>,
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

    /// Enqueues a file upload and schedules it on the Tokio runtime.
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

        {
            let mut state = self.state.lock().unwrap();
            state.items.push(item.clone());
            state.cancels.insert(id, cancel.clone());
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
        if let Some(flag) = state.cancels.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
        let mut updated = None;
        if let Some(item) = state.items.iter_mut().find(|i| i.id == id) {
            if matches!(
                item.status,
                TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
            ) {
                item.status = TransferStatus::Cancelled;
                item.speed_bps = 0;
                updated = Some(item.clone());
            }
        }
        if let (Some(tx), Some(item)) = (&state.events, updated) {
            let _ = tx.send(TransferEvent::Updated(item));
            return true;
        }
        false
    }

    /// Retries a failed or cancelled transfer using the provided client.
    pub fn retry(&self, id: Uuid, client: Arc<dyn RemoteClient>) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let item = {
            let mut state = self.state.lock().unwrap();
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
            .filter(|i| {
                matches!(
                    i.status,
                    TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
                )
            })
            .map(|i| i.id)
            .collect();
        state.items.retain(|i| active_ids.contains(&i.id));
        state.cancels.retain(|id, _| active_ids.contains(id));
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
            let Ok(_permit) = semaphore.acquire_owned().await else {
                return;
            };

            if cancel.load(Ordering::Relaxed) {
                update_item(&state, id, |entry| {
                    entry.status = TransferStatus::Cancelled;
                    entry.speed_bps = 0;
                });
                return;
            }

            update_item(&state, id, |entry| {
                entry.status = TransferStatus::Running;
            });

            let started = Instant::now();
            let state_for_progress = state.clone();
            let progress: ProgressCallback = Arc::new(move |done, total| {
                let elapsed = started.elapsed().as_secs_f64();
                let speed = if elapsed > 0.05 {
                    (done as f64 / elapsed) as u64
                } else {
                    0
                };
                update_item(&state_for_progress, id, |entry| {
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

            match result {
                Ok(bytes) => {
                    update_item(&state, id, |entry| {
                        entry.transferred_bytes = bytes;
                        if entry.total_bytes == 0 {
                            entry.total_bytes = bytes;
                        }
                        entry.speed_bps = 0;
                        entry.status = TransferStatus::Completed;
                    });
                }
                Err(HashiError::Cancelled) => {
                    update_item(&state, id, |entry| {
                        entry.speed_bps = 0;
                        entry.status = TransferStatus::Cancelled;
                    });
                }
                Err(err) => {
                    update_item(&state, id, |entry| {
                        entry.speed_bps = 0;
                        entry.status = TransferStatus::Failed(err.to_string());
                    });
                }
            }

            if let Ok(mut st) = state.lock() {
                st.cancels.remove(&id);
            }
        });
    }
}

fn update_item(
    state: &Arc<Mutex<ManagerState>>,
    id: Uuid,
    mutate: impl FnOnce(&mut TransferItem),
) {
    let mut st = state.lock().unwrap();
    let mut updated = None;
    if let Some(item) = st.items.iter_mut().find(|i| i.id == id) {
        mutate(item);
        updated = Some(item.clone());
    }
    if let (Some(tx), Some(item)) = (&st.events, updated) {
        let _ = tx.send(TransferEvent::Updated(item));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileEntry, Protocol, Result, SessionInfo};
    use async_trait::async_trait;
    use chrono::Utc;
    use std::path::Path;
    use tempfile::TempDir;

    struct MockClient {
        should_fail: AtomicBool,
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
            progress(50, 100);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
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

        let client: Arc<dyn RemoteClient> = Arc::new(MockClient {
            should_fail: AtomicBool::new(false),
        });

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
}

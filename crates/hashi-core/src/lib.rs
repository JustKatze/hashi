//! Hashi core library: protocols (SFTP/FTP/FTPS), local FS, bookmarks, and transfer queue.

pub mod agent;
pub mod autosync;
pub mod client;
pub mod ftp;
pub mod local_fs;
pub mod model;
pub mod profiles;
pub mod sftp;
pub mod transfer;

pub use agent::{detect_agents, list_agent_keys, list_all_available_keys, DetectedAgent};
pub use autosync::{AutoSyncConfig, AutoSyncEvent, AutoSyncHandle};
pub use client::{connect, CancelFlag, ProgressCallback, RemoteClient};
pub use model::*;
pub use profiles::{HostKeyTrust, KnownHostsStore, ProfileStore};
pub use transfer::{TransferEvent, TransferManager};

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::model::{ConnectionProfile, Result};

/// Trust evaluation result for a remote host's SSH public key fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyTrust {
    Trusted,
    Unknown,
    Mismatch { previous: String },
}

fn config_dir() -> PathBuf {
    ProjectDirs::from("io", "hashi", "hashi")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

/// Persistent store for saved connection profiles (`profiles.json`).
#[derive(Debug, Clone)]
pub struct ProfileStore {
    path: PathBuf,
}

impl Default for ProfileStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ProfileStore {
    pub fn new() -> Self {
        Self {
            path: config_dir().join("profiles.json"),
        }
    }

    pub fn with_path(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<ConnectionProfile>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&self.path)?;
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        let profiles = serde_json::from_str(&raw)?;
        Ok(profiles)
    }

    pub fn save(&self, profiles: &[ConnectionProfile]) -> Result<()> {
        ensure_parent_dir(&self.path)?;
        let json = serde_json::to_string_pretty(profiles)?;
        std::fs::write(&self.path, json)?;
        Ok(())
    }

    /// Inserts a new profile or updates an existing profile with the same `id`.
    pub fn upsert(&self, profile: ConnectionProfile) -> Result<Vec<ConnectionProfile>> {
        let mut profiles = self.load()?;
        if let Some(existing) = profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        } else {
            profiles.push(profile);
        }
        self.save(&profiles)?;
        Ok(profiles)
    }

    /// Removes the profile matching `id` and persists the updated list.
    pub fn remove(&self, id: &str) -> Result<Vec<ConnectionProfile>> {
        let mut profiles = self.load()?;
        profiles.retain(|p| p.id != id);
        self.save(&profiles)?;
        Ok(profiles)
    }
}

/// Persistent store mapping `host:port` to trusted `SHA256:...` host key fingerprints.
#[derive(Debug, Clone)]
pub struct KnownHostsStore {
    path: PathBuf,
    entries: HashMap<String, String>,
}

impl Default for KnownHostsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KnownHostsStore {
    pub fn new() -> Self {
        Self::with_path(config_dir().join("known_hosts.json"))
    }

    pub fn with_path(path: PathBuf) -> Self {
        let mut store = Self {
            path,
            entries: HashMap::new(),
        };
        let _ = store.load();
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&mut self) -> Result<()> {
        if !self.path.exists() {
            self.entries.clear();
            return Ok(());
        }
        let raw = std::fs::read_to_string(&self.path)?;
        if raw.trim().is_empty() {
            self.entries.clear();
            return Ok(());
        }
        self.entries = serde_json::from_str(&raw)?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        ensure_parent_dir(&self.path)?;
        let json = serde_json::to_string_pretty(&self.entries)?;
        std::fs::write(&self.path, json)?;
        Ok(())
    }

    pub fn check(&self, host: &str, port: u16, fp: &str) -> HostKeyTrust {
        let key = host_key(host, port);
        match self.entries.get(&key) {
            None => HostKeyTrust::Unknown,
            Some(existing) if existing == fp => HostKeyTrust::Trusted,
            Some(existing) => HostKeyTrust::Mismatch {
                previous: existing.clone(),
            },
        }
    }

    pub fn trust(&mut self, host: &str, port: u16, fp: String) -> Result<()> {
        self.entries.insert(host_key(host, port), fp);
        self.save()
    }

    pub fn remove(&mut self, host: &str, port: u16) -> Result<()> {
        self.entries.remove(&host_key(host, port));
        self.save()
    }
}

fn host_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim().to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AuthMethod, Protocol};
    use tempfile::TempDir;

    #[test]
    fn profile_store_crud() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_path(tmp.path().join("profiles.json"));
        assert!(store.load().unwrap().is_empty());

        let mut p1 = ConnectionProfile::new("Prod Web", Protocol::Sftp, "example.com");
        p1.username = "deploy".into();
        p1.auth = AuthMethod::Password("secret".into());

        let list = store.upsert(p1.clone()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(store.load().unwrap()[0].name, "Prod Web");

        p1.name = "Prod Web Updated".into();
        let list = store.upsert(p1.clone()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Prod Web Updated");

        let list = store.remove(&p1.id).unwrap();
        assert!(list.is_empty());
        assert!(store.load().unwrap().is_empty());
    }

    #[test]
    fn known_hosts_trust_and_mismatch() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("known_hosts.json");
        let mut store = KnownHostsStore::with_path(path.clone());

        assert_eq!(
            store.check("Example.COM", 22, "SHA256:abc123"),
            HostKeyTrust::Unknown
        );

        store
            .trust("example.com", 22, "SHA256:abc123".into())
            .unwrap();
        assert_eq!(
            store.check("EXAMPLE.COM", 22, "SHA256:abc123"),
            HostKeyTrust::Trusted
        );
        assert_eq!(
            store.check("example.com", 22, "SHA256:different"),
            HostKeyTrust::Mismatch {
                previous: "SHA256:abc123".into()
            }
        );

        // Reload from disk to verify persistence.
        let reloaded = KnownHostsStore::with_path(path);
        assert_eq!(
            reloaded.check("example.com", 22, "SHA256:abc123"),
            HostKeyTrust::Trusted
        );
    }
}

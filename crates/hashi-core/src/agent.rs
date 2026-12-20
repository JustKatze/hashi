//! Cross-platform SSH agent discovery & client for 1Password, Bitwarden, and System SSH agents.
//!
//! Private keys never leave 1Password or Bitwarden: Hashi communicates strictly over the
//! standard SSH agent protocol (Unix domain sockets on macOS/Linux, OpenSSH Named Pipe on Windows).

use std::path::PathBuf;

use russh::keys::agent::client::AgentClient;
use russh::keys::{HashAlg, PublicKey};

use crate::local_fs::{expand_path, home_dir};
use crate::model::{AgentKeyInfo, AgentSource, HashiError, Result};

#[cfg(unix)]
pub type PlatformAgentClient = AgentClient<tokio::net::UnixStream>;

#[cfg(windows)]
pub type PlatformAgentClient = AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedAgent {
    pub source: AgentSource,
    pub endpoint: String,
    pub available: bool,
}

/// Candidate socket/pipe paths for a given [`AgentSource`] on the current OS.
pub fn candidate_endpoints(source: &AgentSource) -> Vec<PathBuf> {
    let home = home_dir();
    match source {
        AgentSource::OnePassword => {
            #[cfg(target_os = "macos")]
            {
                vec![
                    home.join("Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"),
                    home.join(".1password/agent.sock"),
                ]
            }
            #[cfg(target_os = "linux")]
            {
                vec![
                    home.join(".1password/agent.sock"),
                    home.join(".var/app/com.1password.OnePassword/data/.1password/agent.sock"),
                    home.join("snap/1password/current/.1password/agent.sock"),
                ]
            }
            #[cfg(target_os = "windows")]
            {
                let _ = home;
                vec![PathBuf::from(r"\\.\pipe\openssh-ssh-agent")]
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
            {
                vec![home.join(".1password/agent.sock")]
            }
        }
        AgentSource::Bitwarden => {
            #[cfg(target_os = "macos")]
            {
                vec![
                    home.join("Library/Containers/com.bitwarden.desktop/Data/.bitwarden-ssh-agent.sock"),
                    home.join(".bitwarden-ssh-agent.sock"),
                ]
            }
            #[cfg(target_os = "linux")]
            {
                vec![
                    home.join(".bitwarden-ssh-agent.sock"),
                    home.join(".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock"),
                    home.join("snap/bitwarden/current/.bitwarden-ssh-agent.sock"),
                ]
            }
            #[cfg(target_os = "windows")]
            {
                let _ = home;
                vec![PathBuf::from(r"\\.\pipe\openssh-ssh-agent")]
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
            {
                vec![home.join(".bitwarden-ssh-agent.sock")]
            }
        }
        AgentSource::System => {
            #[cfg(unix)]
            {
                let _ = home;
                std::env::var("SSH_AUTH_SOCK")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| vec![PathBuf::from(s)])
                    .unwrap_or_default()
            }
            #[cfg(windows)]
            {
                let _ = home;
                vec![PathBuf::from(r"\\.\pipe\openssh-ssh-agent")]
            }
        }
        AgentSource::Custom(path) => {
            if path.trim().is_empty() {
                Vec::new()
            } else {
                vec![expand_path(path)]
            }
        }
        AgentSource::Auto => {
            let mut all = Vec::new();
            all.extend(candidate_endpoints(&AgentSource::OnePassword));
            all.extend(candidate_endpoints(&AgentSource::Bitwarden));
            all.extend(candidate_endpoints(&AgentSource::System));
            all
        }
    }
}

/// Checks which SSH agents (1Password, Bitwarden, System) have an active socket/pipe right now.
pub fn detect_agents() -> Vec<DetectedAgent> {
    [
        AgentSource::OnePassword,
        AgentSource::Bitwarden,
        AgentSource::System,
    ]
    .into_iter()
    .map(|source| {
        let candidates = candidate_endpoints(&source);
        let found = candidates.iter().find(|p| p.exists());
        DetectedAgent {
            source,
            endpoint: found
                .or_else(|| candidates.first())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            available: found.is_some(),
        }
    })
    .collect()
}

/// Connects to the requested SSH agent source.
pub async fn connect_agent(source: &AgentSource) -> Result<PlatformAgentClient> {
    let candidates = candidate_endpoints(source);
    if candidates.is_empty() {
        return Err(HashiError::Auth(format!(
            "Kein SSH-Agent-Socket für {} gefunden",
            source.label()
        )));
    }

    let mut last_err = None;
    for path in candidates {
        #[cfg(unix)]
        {
            if !path.exists() {
                continue;
            }
            match AgentClient::connect_uds(&path).await {
                Ok(client) => return Ok(client),
                Err(e) => last_err = Some(format!("{}: {e}", path.display())),
            }
        }
        #[cfg(windows)]
        {
            match AgentClient::connect_named_pipe(&path).await {
                Ok(client) => return Ok(client),
                Err(e) => last_err = Some(format!("{}: {e}", path.display())),
            }
        }
    }

    Err(HashiError::Auth(match last_err {
        Some(err) => format!("SSH-Agent ({}) nicht erreichbar: {err}", source.label()),
        None => format!(
            "SSH-Agent ({}) nicht aktiv. Bitte SSH-Agent in {} aktivieren.",
            source.label(),
            source.label()
        ),
    }))
}

/// Lists all public keys currently exposed by the given SSH agent source.
pub async fn list_agent_keys(source: &AgentSource) -> Result<Vec<AgentKeyInfo>> {
    let mut client = connect_agent(source).await?;
    let identities = client
        .request_identities()
        .await
        .map_err(|e| HashiError::Auth(format!("SSH-Agent ({}) Fehler: {e}", source.label())))?;

    Ok(identities
        .into_iter()
        .map(|key| public_key_to_info(source.clone(), &key))
        .collect())
}

/// Queries 1Password, Bitwarden, and System SSH agents and returns all discovered keys
/// (deduplicated by fingerprint so `SSH_AUTH_SOCK` pointing to 1Password/Bitwarden doesn't duplicate keys).
pub async fn list_all_available_keys() -> (Vec<DetectedAgent>, Vec<AgentKeyInfo>) {
    let agents = detect_agents();
    let mut keys = Vec::new();
    let mut seen_fingerprints = std::collections::HashSet::new();
    for agent in &agents {
        if !agent.available {
            continue;
        }
        if let Ok(found) = list_agent_keys(&agent.source).await {
            for key in found {
                if seen_fingerprints.insert(key.fingerprint.clone()) {
                    keys.push(key);
                }
            }
        }
    }
    (agents, keys)
}

pub fn public_key_to_info(source: AgentSource, key: &PublicKey) -> AgentKeyInfo {
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    let algorithm = key.algorithm().to_string();
    let comment = if key.comment().trim().is_empty() {
        format!("{algorithm} ({})", crate::model::short_fingerprint(&fingerprint))
    } else {
        key.comment().to_string()
    };
    AgentKeyInfo {
        source,
        comment,
        algorithm,
        fingerprint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_populated_for_1password_and_bitwarden() {
        let op = candidate_endpoints(&AgentSource::OnePassword);
        let bw = candidate_endpoints(&AgentSource::Bitwarden);
        assert!(!op.is_empty());
        assert!(!bw.is_empty());
        assert!(op
            .iter()
            .any(|p| p.to_string_lossy().contains("1password") || p.to_string_lossy().contains("openssh-ssh-agent")));
        assert!(bw
            .iter()
            .any(|p| p.to_string_lossy().contains("bitwarden") || p.to_string_lossy().contains("openssh-ssh-agent")));
    }

    #[test]
    fn custom_endpoint_expands_tilde() {
        let custom = candidate_endpoints(&AgentSource::Custom("~/.1password/agent.sock".into()));
        assert_eq!(custom.len(), 1);
        assert!(!custom[0].to_string_lossy().starts_with('~'));
    }

    #[test]
    fn detect_agents_returns_all_three_sources() {
        let detected = detect_agents();
        assert_eq!(detected.len(), 3);
        assert_eq!(detected[0].source, AgentSource::OnePassword);
        assert_eq!(detected[1].source, AgentSource::Bitwarden);
        assert_eq!(detected[2].source, AgentSource::System);
    }
}

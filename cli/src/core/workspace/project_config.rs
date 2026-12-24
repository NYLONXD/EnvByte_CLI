//! `.envbyte` - links a directory to a project.
//!
//! Holds no keys and no credentials. The project key is sealed on the server
//! and opened with the device identity, so losing this file costs you nothing
//! but the link itself.
//!
//! Nothing in it is trusted either: a `.envbyte` can arrive inside somebody
//! else's repository. `commands::context` checks the server it names against
//! the one this device is signed in to before anything is sent.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::core::{
    api::client::DEFAULT_SERVER, text::printable, workspace::paths::secure_atomic_write,
};

const CONFIG_FILE: &str = ".envbyte";

/// Where the hosted service lived before it moved. Nothing answers there now,
/// and folders linked before the move still name it.
const RETIRED_SERVER: &str = "https://greenbyte-cli.onrender.com";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    pub project_name: Option<String>,
    /// Project names are unique per owner, so the owner is part of the
    /// project's human-readable identity.
    #[serde(default)]
    pub owner_username: Option<String>,
    pub project_id: Option<String>,
    pub server_url: String,
    /// Last key version this checkout saw, for a friendlier status display.
    #[serde(default)]
    pub key_version: Option<i32>,
    /// The server commit each local `.env*` file was last pulled or pushed
    /// at. A push names it, so the server can refuse to overwrite a change
    /// this checkout never saw.
    #[serde(default)]
    pub synced_commits: BTreeMap<String, String>,
    /// The identity key fingerprint each member had when a project key was
    /// last sealed to them from here, by user ID. A different one later means
    /// a new device or a stolen account, and only a person can tell which.
    #[serde(default)]
    pub known_keys: BTreeMap<String, String>,
}

impl ProjectConfig {
    /// `owner/project`, the unambiguous way to name a project now that two
    /// accounts may each have one called `backend`.
    pub fn qualified_name(&self) -> String {
        match (&self.owner_username, &self.project_name) {
            (Some(owner), Some(name)) => printable(&format!("{owner}/{name}")),
            (None, Some(name)) => printable(name),
            _ => "unknown project".to_string(),
        }
    }

    /// The fingerprint this folder last knew a member by, if their key is a
    /// different one now.
    pub fn changed_key(&self, user_id: &str, fingerprint: &str) -> Option<&str> {
        self.known_keys
            .get(user_id)
            .map(String::as_str)
            .filter(|known| *known != fingerprint)
    }

    pub fn require_project_id(&self) -> Result<&str, String> {
        self.project_id
            .as_deref()
            .ok_or_else(|| "The local .envbyte file has no project ID.".to_string())
    }
}

pub fn config_path() -> PathBuf {
    Path::new(CONFIG_FILE).to_path_buf()
}

pub fn exists() -> bool {
    config_path().exists()
}

pub fn load() -> Result<ProjectConfig, String> {
    let path = config_path();
    if !path.exists() {
        return Err(
            "No .envbyte file found. Run `envbyte create <name>` or `envbyte init` first."
                .to_string(),
        );
    }
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("Could not read .envbyte: {e}"))?;
    parse(&raw)
}

fn parse(raw: &str) -> Result<ProjectConfig, String> {
    let mut config: ProjectConfig =
        serde_json::from_str(raw).map_err(|e| format!("Corrupt .envbyte file: {e}"))?;
    if config.server_url.trim_end_matches('/') == RETIRED_SERVER {
        config.server_url = DEFAULT_SERVER.to_string();
    }
    crate::core::api::client::validate_server_url(&config.server_url)?;
    Ok(config)
}

pub fn save(config: &ProjectConfig) -> Result<(), String> {
    let raw =
        serde_json::to_string_pretty(config).map_err(|e| format!("Serialization error: {e}"))?;
    secure_atomic_write(&config_path(), raw.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifies_names_by_owner() {
        let mut config = ProjectConfig {
            project_name: Some("backend".to_string()),
            owner_username: Some("alice".to_string()),
            ..Default::default()
        };
        assert_eq!(config.qualified_name(), "alice/backend");
        config.owner_username = None;
        assert_eq!(config.qualified_name(), "backend");
    }

    #[test]
    fn older_config_files_still_load_and_shed_their_tokens() {
        let raw = r#"{"project_name":"api","project_id":"id","server_url":"https://example.com",
                      "auth_token":"a","soft_token":"b","refresher_token":"c"}"#;
        let config = parse(raw).unwrap();
        assert_eq!(config.owner_username, None);
        assert_eq!(config.key_version, None);
        assert!(config.synced_commits.is_empty());
        assert_eq!(config.project_name.as_deref(), Some("api"));
        assert!(!serde_json::to_string(&config).unwrap().contains("token"));
    }

    #[test]
    fn notices_a_key_that_is_not_the_one_seen_before() {
        let config = ProjectConfig {
            known_keys: BTreeMap::from([("bob".to_string(), "aaaa".to_string())]),
            ..Default::default()
        };
        assert_eq!(config.changed_key("bob", "aaaa"), None);
        assert_eq!(config.changed_key("bob", "bbbb"), Some("aaaa"));
        assert_eq!(config.changed_key("carol", "bbbb"), None);
    }

    #[test]
    fn folders_linked_before_the_move_use_the_current_address() {
        let raw = r#"{"project_id":"id","server_url":"https://greenbyte-cli.onrender.com/"}"#;
        assert_eq!(parse(raw).unwrap().server_url, DEFAULT_SERVER);
    }
}

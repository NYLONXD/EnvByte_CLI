//! `~/.envbyte-auth` - the account session, shared by every project on this
//! machine.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::{api::client::server_url, workspace::paths::secure_atomic_write};

const AUTH_FILE: &str = ".envbyte-auth";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GlobalAuth {
    /// The server that issued this session, and the only one its tokens are
    /// ever sent to.
    ///
    /// A folder's `.envbyte` names a server as well, but that file can arrive
    /// inside somebody else's repository, so it never decides where
    /// credentials go. Absent from files written before 0.6.
    #[serde(default)]
    pub server: Option<String>,
    pub email: Option<String>,
    pub auth_token: Option<String>,
    pub user_id: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

impl GlobalAuth {
    pub fn is_signed_in(&self) -> bool {
        self.auth_token.is_some() || self.refresh_token.is_some()
    }

    /// The server this session belongs to. One stored before that was
    /// recorded is taken to belong to the server the user configured.
    pub fn issuer(&self) -> String {
        self.server.clone().unwrap_or_else(server_url)
    }
}

pub fn path() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(AUTH_FILE)
}

pub fn load() -> Result<GlobalAuth, String> {
    let path = path();
    if !path.exists() {
        return Ok(GlobalAuth::default());
    }
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("Could not read auth file: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("Corrupt auth file: {e}"))
}

pub fn save(auth: &GlobalAuth) -> Result<(), String> {
    let raw =
        serde_json::to_string_pretty(auth).map_err(|e| format!("Serialization error: {e}"))?;
    secure_atomic_write(&path(), raw.as_bytes())
}

pub fn clear() -> Result<(), String> {
    let path = path();
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("Could not remove {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_file_from_an_older_version_still_loads() {
        let raw = r#"{"email":"a@example.com","auth_token":"t","user_id":"u",
                      "refresh_token":"r","published_key_fingerprint":"ab12"}"#;
        let auth: GlobalAuth = serde_json::from_str(raw).unwrap();
        assert!(auth.is_signed_in());
        assert_eq!(auth.server, None);
    }

    #[test]
    fn a_session_belongs_to_the_server_that_issued_it() {
        let auth = GlobalAuth {
            server: Some("https://envbyte.example.com".to_string()),
            ..Default::default()
        };
        assert_eq!(auth.issuer(), "https://envbyte.example.com");
        assert!(!auth.is_signed_in());
    }
}

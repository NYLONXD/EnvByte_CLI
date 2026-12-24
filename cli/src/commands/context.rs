//! Resolving what a command needs before it can do anything.
//!
//! Most commands need the same three things: a project link, a live session,
//! and this device's identity. Gathering them in one place keeps that
//! boilerplate out of every command and makes the failure messages uniform.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

use crate::{
    core::{
        api::{
            accounts,
            client::{configured_server, normalize_server_url, DEFAULT_SERVER},
            keys, Session,
        },
        crypto::{
            identity::{self, Identity},
            keyring::Keyring,
        },
        workspace::{
            global_auth::{self, GlobalAuth},
            project_config::{self, ProjectConfig},
        },
    },
    ui,
};

const NOT_SIGNED_IN: &str = "Not logged in. Run `envbyte login` first.";

/// A command operating inside a linked project.
pub struct ProjectContext {
    pub config: ProjectConfig,
    pub project_id: String,
    pub session: Session,
    pub identity: Identity,
}

impl ProjectContext {
    /// Loads the project link, refreshes the session and loads the identity.
    pub async fn load() -> Result<Self, String> {
        let config = project_config::load()?;
        let project_id = config.require_project_id()?.to_string();
        let session = project_session(&config).await?;
        let identity = match identity::load()? {
            Some(identity) => identity,
            None => ensure_identity_published(&session).await?,
        };
        Ok(Self {
            config,
            project_id,
            session,
            identity,
        })
    }

    /// Fetches and opens every project key this member holds.
    pub async fn keyring(&self) -> Result<Keyring, String> {
        let grants = keys::grants(&self.session, &self.project_id).await?;
        Keyring::open(grants, &self.identity)
    }
}

/// A session with the server this folder's project lives on.
pub async fn project_session(config: &ProjectConfig) -> Result<Session, String> {
    session_with(&config.server_url, "this folder's .envbyte file").await
}

/// A session for commands about the account rather than one project: with
/// `ENVBYTE_SERVER` when it is set, otherwise wherever this device is signed
/// in. The folder it runs in has no say.
pub async fn account_session() -> Result<Session, String> {
    let server = match configured_server() {
        Some(server) => server,
        None => global_auth::load()?
            .server
            .unwrap_or_else(|| DEFAULT_SERVER.to_string()),
    };
    session_with(&server, "ENVBYTE_SERVER").await
}

/// Opens a session with `server`, which `named_by` asked for.
async fn session_with(server: &str, named_by: &str) -> Result<Session, String> {
    let auth = global_auth::load()?;
    if !auth.is_signed_in() {
        return Err(NOT_SIGNED_IN.to_string());
    }
    refuse_foreign_server(&auth, server, named_by)?;
    let token = access_token(auth, server).await?;
    Session::new(server, token)
}

/// Stops a session from reaching any server but the one that issued it.
///
/// Every command that sends a token goes through here. Without this check a
/// repository could ship a `.envbyte` naming its author's server, and running
/// `envbyte status` inside it would hand over the account.
fn refuse_foreign_server(auth: &GlobalAuth, server: &str, named_by: &str) -> Result<(), String> {
    let issuer = normalize_server_url(&auth.issuer())?;
    let target = normalize_server_url(server)?;
    if issuer == target {
        return Ok(());
    }
    Err(format!(
        "You are signed in to {issuer}, but {named_by} points at {target}. Nothing was sent \
         there.\n\
         If you do not know that address, do not use it: a .envbyte file that came with \
         someone else's code can point anywhere.\n\
         If it is your team's own server, sign in to it first: set ENVBYTE_SERVER={target} \
         and run `envbyte login`."
    ))
}

/// What a device can do with its account's projects.
pub enum DeviceIdentity {
    /// This device holds the key the account's projects are sealed to.
    Ready(Identity),
    /// The account's key is on another device.
    Elsewhere { published: String },
}

/// Compares this device's key with the one the account has published, creating
/// and publishing one only if the account has none yet.
///
/// A key is never replaced here. Doing that on sign-in used to lock people out
/// on their first computer the moment they signed in on a second one.
pub async fn device_identity(session: &Session) -> Result<DeviceIdentity, String> {
    let published = accounts::me(session).await?.public_key;
    let local = identity::load()?;
    match (local, published) {
        (Some(identity), Some(published)) if identity.public_key_base64() == published => {
            Ok(DeviceIdentity::Ready(identity))
        }
        (_, Some(published)) => Ok(DeviceIdentity::Elsewhere { published }),
        (local, None) => {
            let identity = match local {
                Some(identity) => identity,
                None => {
                    let identity = identity::create()?;
                    announce_new_identity(&identity);
                    identity
                }
            };
            accounts::publish_identity_key(session, &identity.public_key_base64()).await?;
            Ok(DeviceIdentity::Ready(identity))
        }
    }
}

/// This device's identity, for commands that cannot go on without it.
pub async fn ensure_identity_published(session: &Session) -> Result<Identity, String> {
    match device_identity(session).await? {
        DeviceIdentity::Ready(identity) => Ok(identity),
        DeviceIdentity::Elsewhere { published } => Err(format!(
            "Your account's identity key ({}) is on another computer, so this one cannot open \
             your projects yet.\n{KEY_ELSEWHERE_HELP}",
            identity::fingerprint_of(&published)?
        )),
    }
}

/// How to get a second computer working. Shown wherever the key is missing.
pub const KEY_ELSEWHERE_HELP: &str =
    "Bring it over: run `envbyte identity export` on that computer, then `envbyte identity \
     import` on this one.\n\
     If that computer is gone, `envbyte identity replace` makes a new key. An admin of each \
     project then has to run `envbyte rotate` to let you back in.";

fn announce_new_identity(identity: &Identity) {
    ui::step(&format!(
        "Created a device identity key ({})",
        identity.fingerprint()
    ));
    ui::note(&format!(
        "Stored in {}. Treat it like an SSH private key.",
        identity::identity_path().display()
    ));
    ui::note(
        "Keep a backup. If you lose it, only another member of a project can let you back in.",
    );
}

/// Returns a usable access token, renewing it when it is close to expiry.
/// `server` must already have passed `refuse_foreign_server`.
async fn access_token(auth: GlobalAuth, server: &str) -> Result<String, String> {
    if let Some(token) = auth.auth_token.as_ref() {
        if !expires_soon(token) {
            return Ok(token.clone());
        }
    }
    let Some(refresh_token) = auth.refresh_token.as_deref() else {
        return Err("Your sign-in has expired. Run `envbyte login`.".to_string());
    };
    let refreshed = match accounts::refresh(server, refresh_token).await {
        Ok(refreshed) => refreshed,
        Err(error) => {
            if let Some(token) = renewed_elsewhere(refresh_token).await {
                return Ok(token);
            }
            return Err(if error.contains("(401") {
                "Your sign-in has expired. Run `envbyte login`.".to_string()
            } else {
                error
            });
        }
    };
    global_auth::save(&GlobalAuth {
        server: Some(normalize_server_url(server)?),
        email: Some(refreshed.email),
        auth_token: Some(refreshed.token.clone()),
        user_id: Some(refreshed.user_id),
        refresh_token: refreshed.refresh_token,
    })?;
    Ok(refreshed.token)
}

/// A refresh token works once. When two commands start together the second one
/// is refused, but by then the first has saved a session that works for both.
async fn renewed_elsewhere(used: &str) -> Option<String> {
    for _ in 0..5 {
        let latest = global_auth::load().ok()?;
        if latest.refresh_token.as_deref() != Some(used) {
            return latest.auth_token.filter(|token| !expires_soon(token));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// Treats a token as expired two minutes early, so a long operation does not
/// fail halfway through.
fn expires_soon(token: &str) -> bool {
    let Some(payload) = token.split('.').nth(1) else {
        return true;
    };
    let Ok(decoded) = URL_SAFE_NO_PAD.decode(payload) else {
        return true;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&decoded) else {
        return true;
    };
    value["exp"]
        .as_i64()
        .is_none_or(|expires| expires <= chrono::Utc::now().timestamp() + 120)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_expiring_at(timestamp: i64) -> String {
        let claims = serde_json::json!({ "exp": timestamp });
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        format!("header.{payload}.signature")
    }

    fn signed_in_to(server: &str) -> GlobalAuth {
        GlobalAuth {
            server: Some(server.to_string()),
            auth_token: Some("token".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn a_session_is_never_sent_to_a_server_a_folder_picked() {
        let auth = signed_in_to("https://api.envbyte.trackedge.in");
        for foreign in [
            "https://evil.example",
            "https://api.envbyte.trackedge.in.evil.example",
            "https://api.envbyte.trackedge.in:8443",
            "https://api.envbyte.trackedge.in@evil.example",
            "http://localhost:3030",
        ] {
            assert!(
                refuse_foreign_server(&auth, foreign, "a test").is_err(),
                "would have sent the session to {foreign}"
            );
        }
        assert!(
            refuse_foreign_server(&auth, "https://api.envbyte.trackedge.in/", "a test").is_ok()
        );
    }

    #[test]
    fn a_self_hosted_session_works_with_its_own_server_only() {
        let auth = signed_in_to("https://envbyte.company.example");
        assert!(refuse_foreign_server(&auth, "https://envbyte.company.example", "a test").is_ok());
        assert!(refuse_foreign_server(&auth, DEFAULT_SERVER, "a test").is_err());
    }

    #[test]
    fn treats_expired_and_nearly_expired_tokens_as_stale() {
        let now = chrono::Utc::now().timestamp();
        assert!(expires_soon(&token_expiring_at(now - 1)));
        assert!(expires_soon(&token_expiring_at(now + 60)));
        assert!(!expires_soon(&token_expiring_at(now + 3600)));
    }

    #[test]
    fn treats_unreadable_tokens_as_stale() {
        for token in ["", "not-a-jwt", "a.b", "a.!!!.c"] {
            assert!(expires_soon(token), "accepted {token}");
        }
    }
}

//! Collaborator endpoints.

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::core::api::client::{describe_error, send, send_json, Session};

#[derive(Deserialize)]
pub struct Member {
    pub user_id: String,
    pub username: String,
    pub email: String,
    pub role: String,
    pub public_key: Option<String>,
    pub key_version: Option<i32>,
}

#[derive(Deserialize)]
pub struct Invitee {
    pub user_id: String,
    pub username: String,
    pub public_key: String,
}

#[derive(Serialize)]
struct LookupRequest<'a> {
    email: &'a str,
}

#[derive(Serialize)]
struct InviteRequest<'a> {
    email: &'a str,
    wrapped_key: &'a str,
    /// Which version of the project key was sealed.
    key_version: i32,
}

/// Someone who was invited and has not joined yet.
#[derive(Deserialize)]
pub struct PendingInvitation {
    pub user_id: String,
    pub username: String,
    pub email: String,
    pub invited_by: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

/// What a removal did. Servers older than 0.6 report none of it.
#[derive(Deserialize)]
pub struct Removal {
    /// They had not joined yet, and their invitation was taken back.
    #[serde(default)]
    pub invitation_revoked: bool,
    /// People they had invited, who can no longer join either.
    #[serde(default)]
    pub invitations_revoked: Vec<String>,
}

#[derive(Deserialize)]
pub struct InviteResult {
    #[serde(default = "default_ttl")]
    pub expires_in_hours: i64,
}

fn default_ttl() -> i64 {
    24
}

pub async fn list(session: &Session, project_id: &str) -> Result<Vec<Member>, String> {
    send_json(
        session.get(&format!("/projects/{project_id}/collaborators")),
        "Collaborator list",
    )
    .await
}

/// Resolves the identity key to seal the project key to, before inviting.
pub async fn lookup(session: &Session, project_id: &str, email: &str) -> Result<Invitee, String> {
    send_json(
        session
            .post(&format!("/projects/{project_id}/collaborators/lookup"))
            .json(&LookupRequest { email }),
        "Collaborator lookup",
    )
    .await
}

pub async fn invite(
    session: &Session,
    project_id: &str,
    email: &str,
    wrapped_key: &str,
    key_version: i32,
) -> Result<InviteResult, String> {
    send_json(
        session
            .post(&format!("/projects/{project_id}/collaborators"))
            .json(&InviteRequest {
                email,
                wrapped_key,
                key_version,
            }),
        "Collaborator invite",
    )
    .await
}

/// Invitations nobody has used yet. `None` for people who are not admins, and
/// on servers older than 0.6, which cannot list them.
pub async fn pending(
    session: &Session,
    project_id: &str,
) -> Result<Option<Vec<PendingInvitation>>, String> {
    let response = session
        .get(&format!("/projects/{project_id}/invitations"))
        .send()
        .await
        .map_err(|e| format!("Invitation list failed: {e}"))?;
    if matches!(
        response.status(),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ) {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(describe_error(response, "Invitation list").await);
    }
    response
        .json()
        .await
        .map(Some)
        .map_err(|e| format!("Invitation list returned an unexpected response: {e}"))
}

pub async fn remove(session: &Session, project_id: &str, user_id: &str) -> Result<Removal, String> {
    send_json(
        session.delete(&format!("/projects/{project_id}/collaborators/{user_id}")),
        "Collaborator removal",
    )
    .await
}

pub async fn change_role(
    session: &Session,
    project_id: &str,
    user_id: &str,
    role: &str,
) -> Result<(), String> {
    send(
        session
            .patch(&format!("/projects/{project_id}/collaborators/{user_id}"))
            .json(&serde_json::json!({ "role": role })),
        "Role change",
    )
    .await
}

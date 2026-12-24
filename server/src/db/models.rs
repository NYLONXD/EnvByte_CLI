use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, FromRow)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub password_hash: String,
    pub public_key: Option<String>,
    /// Counts password resets. Sessions from before the last one are over.
    pub session_epoch: i32,
}

#[derive(Debug, Serialize, FromRow)]
pub struct EnvFileResponse {
    pub filename: String,
    #[sqlx(rename = "encrypted_content")]
    pub content: String,
    pub key_version: i32,
    /// The commit this content was stored under. A client sends it back as
    /// `base_commit_id` when it pushes an edit of this version.
    pub commit_id: Uuid,
}

/// A project data key sealed to one member's identity public key.
#[derive(Debug, Serialize, FromRow)]
pub struct KeyGrant {
    pub key_version: i32,
    pub wrapped_key: String,
}

//! Wire shapes for the key endpoints.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize)]
pub struct RotateRequest {
    /// The new data key sealed once per remaining member. Must cover every
    /// current member exactly - a missing entry would lock a colleague out.
    pub grants: Vec<GrantInput>,
    /// Every environment file in the project, re-encrypted under the new key.
    /// Anything left behind would stay readable with the retired key.
    pub files: Vec<RotatedFile>,
}

#[derive(Deserialize)]
pub struct GrantInput {
    pub user_id: Uuid,
    pub wrapped_key: String,
}

#[derive(Deserialize)]
pub struct RotatedFile {
    pub filename: String,
    pub content: String,
    /// The commit the client decrypted to produce `content`. If the file has
    /// moved on since, the rotation is refused rather than silently undoing
    /// that push. Clients older than 0.5 omit it.
    #[serde(default)]
    pub base_commit_id: Option<Uuid>,
}

#[derive(Serialize)]
pub struct RotateResponse {
    pub key_version: i32,
    pub members_granted: usize,
    pub files_reencrypted: usize,
    pub grants_revoked: u64,
    /// People who were invited and had not joined. The key sealed for them is
    /// the one just retired, so they need a new invitation.
    pub invitations_revoked: Vec<String>,
    /// The commit each file now sits at, so the rotating client can carry its
    /// own checkout forward instead of conflicting with itself.
    pub files: Vec<RotatedCommit>,
}

#[derive(Serialize)]
pub struct RotatedCommit {
    pub filename: String,
    pub commit_id: Uuid,
}

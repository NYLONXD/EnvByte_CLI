//! How much of the server one account may fill.
//!
//! Every version ever pushed is kept, and sign-up is open. Without a limit a
//! single account could fill the disk, and then nobody could push or even
//! sign in.
//!
//! Projects count against their owner, whoever pushes to them.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::ApiError;

/// What a version takes up besides its content: its row, its index entries
/// and the audit event. Counting it stops a flood of tiny pushes too.
const VERSION_OVERHEAD: i64 = 1024;

/// How far a rotation may go over the limit, as a multiple of it. Shutting
/// someone out must not have to wait for a full project to be sorted out.
pub const ROTATION_ALLOWANCE: i64 = 2;

/// Refuses new versions with these lengths if the project's owner has no room
/// left for them.
pub async fn require_room(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    added: impl Iterator<Item = usize>,
    limit: i64,
) -> Result<(), ApiError> {
    let (owner_id, owner) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT o.id, o.username FROM projects p JOIN users o ON o.id = p.owner_id WHERE p.id = $1",
    )
    .bind(project_id)
    .fetch_one(&mut **transaction)
    .await?;
    take_turns(transaction, owner_id).await?;
    let used = sqlx::query_scalar::<_, i64>(
        "SELECT coalesce(sum(octet_length(v.encrypted_content) + $2), 0)::bigint
         FROM projects p
         JOIN env_files f ON f.project_id = p.id
         JOIN env_versions v ON v.env_file_id = f.id
         WHERE p.owner_id = $1",
    )
    .bind(owner_id)
    .bind(VERSION_OVERHEAD)
    .fetch_one(&mut **transaction)
    .await?;
    let added: i64 = added.map(|length| length as i64 + VERSION_OVERHEAD).sum();
    if used + added > limit {
        return Err(ApiError::Conflict(format!(
            "there is no room for this: projects owned by {owner} already use {} of the {} MB \
             this server allows. Every version ever pushed counts. Whoever runs the server can \
             raise ENVBYTE_MAX_STORAGE_MB",
            megabytes(used),
            limit / (1024 * 1024),
        )));
    }
    Ok(())
}

pub async fn require_another_project(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    limit: i64,
) -> Result<(), ApiError> {
    take_turns(transaction, owner_id).await?;
    let owned = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects WHERE owner_id = $1")
        .bind(owner_id)
        .fetch_one(&mut **transaction)
        .await?;
    if owned >= limit {
        return Err(ApiError::Conflict(format!(
            "you already own {owned} projects, the most this server allows one account"
        )));
    }
    Ok(())
}

/// Makes writes that count against one owner wait for each other until they
/// commit, so that two of them cannot both take the last of the space.
async fn take_turns(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(owner_id)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

fn megabytes(bytes: i64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

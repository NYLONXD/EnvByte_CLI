//! The project audit trail.
//!
//! Every feature that mutates membership or data records an event, so the
//! writer lives here rather than being copied into each one. Events are
//! append-only and must never carry secret material - only identifiers and
//! the shape of what changed.

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::error::ApiError;

/// Records an event inside a caller-owned transaction, so the audit entry
/// commits or rolls back together with the change it describes.
pub async fn record(
    transaction: &mut Transaction<'_, Postgres>,
    actor_id: Option<Uuid>,
    project_id: Option<Uuid>,
    action: &str,
    target_type: &str,
    target_id: Option<Uuid>,
    metadata: Value,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_events (id, actor_id, project_id, action, target_type, target_id, metadata)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::new_v4())
    .bind(actor_id)
    .bind(project_id)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(metadata)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Records an event on its own, for changes that are already a single
/// statement and need no surrounding transaction.
pub async fn record_now(
    pool: &PgPool,
    actor_id: Option<Uuid>,
    project_id: Option<Uuid>,
    action: &str,
    target_type: &str,
    target_id: Option<Uuid>,
    metadata: Value,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_events (id, actor_id, project_id, action, target_type, target_id, metadata)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::new_v4())
    .bind(actor_id)
    .bind(project_id)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records something an account did to itself in every project it belongs to,
/// where the admins it concerns will see it.
pub async fn record_in_every_project(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    action: &str,
    metadata: Value,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_events (id, actor_id, project_id, action, target_type, target_id, metadata)
         SELECT gen_random_uuid(), user_id, project_id, $2, 'user', user_id, $3
         FROM project_memberships WHERE user_id = $1",
    )
    .bind(user_id)
    .bind(action)
    .bind(metadata)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// The action recorded when someone downloads a project's files.
pub const PULLED: &str = "env.pulled";

/// Records that someone downloaded a project's files, once an hour at most: a
/// script may do it every few minutes.
///
/// A failure is only logged. Reading must keep working when writing does not,
/// such as on a database that has run out of space.
pub async fn record_pull(pool: &PgPool, user_id: Uuid, project_id: Uuid) {
    let recorded = sqlx::query(
        "INSERT INTO audit_events (id, actor_id, project_id, action, target_type, target_id)
         SELECT $1, $2, $3, $4, 'project', $3
         WHERE NOT EXISTS (
             SELECT 1 FROM audit_events
             WHERE project_id = $3 AND created_at > now() - interval '1 hour'
               AND actor_id = $2 AND action = $4
         )",
    )
    .bind(Uuid::new_v4())
    .bind(user_id)
    .bind(project_id)
    .bind(PULLED)
    .execute(pool)
    .await;
    if let Err(error) = recorded {
        tracing::error!(%error, %user_id, %project_id, "could not record a pull");
    }
}

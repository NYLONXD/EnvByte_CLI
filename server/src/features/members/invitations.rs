//! Invitations: sending them, listing the open ones, and taking them back.
//!
//! An open invitation is a way into the project, so there is at most one per
//! person, admins can see it, and removing someone closes theirs.

use axum::{
    extract::{Path, State},
    Json,
};
use chrono::{Duration, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    db::audit,
    error::ApiError,
    features::{
        accounts::validation::normalize_email,
        keys::wrapping::validate_wrapped_key,
        members::dto::{InviteRequest, PendingInvitation},
    },
    infra::email,
    security::{hash_token, permissions::require_admin, random_token, AuthUser},
    state::AppState,
};

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(request): Json<InviteRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_admin(&state.pool, project_id, user.id).await?;
    validate_wrapped_key(&request.wrapped_key)?;
    let email = normalize_email(&request.email)?;
    let invitee_id = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM users
         WHERE lower(email) = lower($1) AND email_verified_at IS NOT NULL",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| {
        ApiError::NotFound("the invited user must register before being added".to_string())
    })?;
    if invitee_id == user.id {
        return Err(ApiError::BadRequest(
            "you cannot invite yourself".to_string(),
        ));
    }
    if !state.accounts.invitations.take(user.id) {
        return Err(ApiError::too_many(
            "this account has sent too many invitations",
            state.accounts.invitations.window(),
        ));
    }
    let token = Zeroizing::new(random_token(32));
    let invitation_id = Uuid::new_v4();

    // The invitation and the key grant land together: an invitee who can join
    // but cannot decrypt is a worse outcome than a failed invite.
    let mut transaction = state.pool.begin().await?;
    let (project, key_version) = lock_project(&mut transaction, project_id).await?;
    if request
        .key_version
        .is_some_and(|sealed| sealed != key_version)
    {
        return Err(ApiError::Conflict(
            "the project key was rotated while this invitation was being prepared; invite them \
             again"
                .to_string(),
        ));
    }
    let already_member = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM project_memberships WHERE project_id = $1 AND user_id = $2)",
    )
    .bind(project_id)
    .bind(invitee_id)
    .fetch_one(&mut *transaction)
    .await?;
    if already_member {
        return Err(ApiError::Conflict(
            "user is already a project member".to_string(),
        ));
    }
    revoke_for(&mut transaction, project_id, invitee_id).await?;
    let inviter = sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO project_invitations
         (id, project_id, user_id, email, token_hash, invited_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(invitation_id)
    .bind(project_id)
    .bind(invitee_id)
    .bind(&email)
    .bind(hash_token(&token))
    .bind(user.id)
    .bind(Utc::now() + Duration::hours(state.config.invite_ttl_hours))
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO project_key_grants (id, project_id, user_id, key_version, wrapped_key, granted_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (project_id, user_id, key_version)
         DO UPDATE SET wrapped_key = EXCLUDED.wrapped_key, granted_by = EXCLUDED.granted_by",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(invitee_id)
    .bind(key_version)
    .bind(&request.wrapped_key)
    .bind(user.id)
    .execute(&mut *transaction)
    .await?;
    audit::record(
        &mut transaction,
        Some(user.id),
        Some(project_id),
        "collaborator.invited",
        "user",
        Some(invitee_id),
        serde_json::json!({ "email": email, "key_version": key_version }),
    )
    .await?;
    transaction.commit().await?;

    if let Err(error) = state
        .email
        .send_invitation(email::Invitation {
            recipient: &email,
            inviter: &inviter,
            project: &project,
            token: &token,
            cli_url: &state.config.public_cli_url,
            expires_in_hours: state.config.invite_ttl_hours,
        })
        .await
    {
        tracing::error!(%error, invitation_id = %invitation_id, "invitation delivery failed");
        let _ = sqlx::query("DELETE FROM project_invitations WHERE id = $1")
            .bind(invitation_id)
            .execute(&state.pool)
            .await;
        return Err(ApiError::Internal);
    }
    Ok(Json(
        serde_json::json!({ "ok": true, "expires_in_hours": state.config.invite_ttl_hours }),
    ))
}

/// Invitations that could still be used to join.
pub async fn pending(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<PendingInvitation>>, ApiError> {
    require_admin(&state.pool, project_id, user.id).await?;
    let invitations = sqlx::query_as::<_, PendingInvitation>(
        "SELECT i.user_id, u.username, i.email, b.username AS invited_by, i.created_at, i.expires_at
         FROM project_invitations i
         JOIN users u ON u.id = i.user_id
         JOIN users b ON b.id = i.invited_by
         WHERE i.project_id = $1 AND i.consumed_at IS NULL AND i.revoked_at IS NULL
           AND i.expires_at > now()
         ORDER BY i.created_at",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(invitations))
}

/// Makes everything that decides who is in a project take turns, and returns
/// its name and key version.
///
/// Taken before any other lock, by joining, inviting, removing and rotating
/// alike. Without it an invitation could be redeemed while it is being
/// revoked, and both would succeed.
pub async fn lock_project(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
) -> Result<(String, i32), ApiError> {
    sqlx::query_as::<_, (String, i32)>(
        "SELECT name, key_version FROM projects WHERE id = $1 FOR UPDATE",
    )
    .bind(project_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))
}

/// Closes every open invitation for one person. Returns how many there were.
pub async fn revoke_for(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<u64, ApiError> {
    let revoked = sqlx::query(
        "UPDATE project_invitations SET revoked_at = now()
         WHERE project_id = $1 AND user_id = $2 AND consumed_at IS NULL AND revoked_at IS NULL",
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&mut **transaction)
    .await?;
    Ok(revoked.rows_affected())
}

/// Closes the open invitations one person sent, or all of them if `sender` is
/// `None`. Returns the addresses that can no longer join.
pub async fn revoke_sent(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    sender: Option<Uuid>,
) -> Result<Vec<String>, ApiError> {
    let revoked = sqlx::query_as::<_, (String, bool)>(
        "UPDATE project_invitations SET revoked_at = now()
         WHERE project_id = $1 AND ($2::uuid IS NULL OR invited_by = $2)
           AND consumed_at IS NULL AND revoked_at IS NULL
         RETURNING email, expires_at > now()",
    )
    .bind(project_id)
    .bind(sender)
    .fetch_all(&mut **transaction)
    .await?;
    let mut still_open: Vec<String> = revoked
        .into_iter()
        .filter_map(|(email, open)| open.then_some(email))
        .collect();
    still_open.sort();
    still_open.dedup();
    Ok(still_open)
}

/// Deletes the sealed keys of everyone who is neither a member nor has an
/// open invitation. Returns how many there were.
pub async fn drop_stray_keys(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
) -> Result<u64, ApiError> {
    let dropped = sqlx::query(
        "DELETE FROM project_key_grants
         WHERE project_id = $1
           AND user_id NOT IN (SELECT user_id FROM project_memberships WHERE project_id = $1)
           AND user_id NOT IN (
               SELECT user_id FROM project_invitations
               WHERE project_id = $1 AND consumed_at IS NULL AND revoked_at IS NULL
                 AND expires_at > now()
           )",
    )
    .bind(project_id)
    .execute(&mut **transaction)
    .await?;
    Ok(dropped.rows_affected())
}

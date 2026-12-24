//! The signed-in account's own profile and identity key.

use axum::{extract::State, Json};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    db::{audit, models::User},
    error::ApiError,
    features::accounts::{
        credentials::verify_password,
        dto::{MeResponse, PublishKeyRequest},
        validation::validate_public_key,
    },
    security::AuthUser,
    state::AppState,
};

pub async fn me(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<MeResponse>, ApiError> {
    let record = sqlx::query_as::<_, User>(
        "SELECT id, username, email, password_hash, public_key, session_epoch FROM users
         WHERE id = $1",
    )
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    Ok(Json(MeResponse {
        id: record.id,
        username: record.username,
        email: record.email,
        public_key: record.public_key,
    }))
}

/// Publishes this account's X25519 identity public key.
///
/// The key is public by design - collaborators need it to seal a project key
/// for this account. That also makes replacing one the most valuable thing a
/// stolen session could do: the next rotation would seal every project to the
/// thief. So replacing takes the password, shows in the audit log of every
/// project the account is in, and is mailed to its owner.
///
/// Replacing it does not revoke existing grants, because those were sealed to
/// the previous key and only the holder of the matching secret can open them;
/// the next rotation seals to the new one.
pub async fn publish_key(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PublishKeyRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    validate_public_key(&request.public_key)?;
    let account = sqlx::query_as::<_, User>(
        "SELECT id, username, email, password_hash, public_key, session_epoch FROM users
         WHERE id = $1",
    )
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    if account.public_key.as_deref() == Some(request.public_key.as_str()) {
        return Ok(Json(serde_json::json!({ "ok": true, "changed": false })));
    }
    if account.public_key.is_some() {
        let Some(password) = request.password.map(Zeroizing::new) else {
            return Err(already_has_a_key());
        };
        let encoded = Some(account.password_hash);
        if !verify_password(&state, &account.email, password, encoded).await? {
            return Err(ApiError::BadRequest(
                "that is not your account's password".to_string(),
            ));
        }
    }

    let mut transaction = state.pool.begin().await?;
    // Only from the key that was just looked at: another device may have
    // published one in the meantime, and that would now need the password.
    let written = sqlx::query(
        "UPDATE users SET public_key = $1, public_key_updated_at = now(), updated_at = now()
         WHERE id = $2 AND public_key IS NOT DISTINCT FROM $3",
    )
    .bind(&request.public_key)
    .bind(user.id)
    .bind(&account.public_key)
    .execute(&mut *transaction)
    .await?
    .rows_affected();
    if written == 0 {
        return Err(already_has_a_key());
    }
    let action = match account.public_key {
        Some(_) => "identity.key_replaced",
        None => "identity.key_published",
    };
    audit::record_in_every_project(
        &mut transaction,
        user.id,
        action,
        serde_json::json!({
            "old_fingerprint": account.public_key.as_deref().map(fingerprint),
            "new_fingerprint": fingerprint(&request.public_key),
        }),
    )
    .await?;
    transaction.commit().await?;

    let replaced = account.public_key.is_some();
    if replaced {
        let fingerprint = fingerprint(&request.public_key);
        tokio::spawn(async move {
            if let Err(error) = state
                .email
                .send_key_replaced(&account.email, &fingerprint)
                .await
            {
                tracing::error!(%error, user_id = %user.id, "key replacement notice failed");
            }
        });
    }
    Ok(Json(serde_json::json!({
        "ok": true,
        "changed": true,
        "replaced_existing": replaced,
    })))
}

/// Written for people on 0.5 or older, whose client tries to replace the key
/// when they sign in on a second computer. This is all it shows them.
fn already_has_a_key() -> ApiError {
    ApiError::Conflict(
        "your account already has a different identity key, and it was not replaced. To use this \
         computer too, copy the file .envbyte-identity from the home folder of the computer you \
         already use into this one's. To replace the key instead, update Envbyte and run \
         `envbyte identity replace`"
            .to_string(),
    )
}

/// The short form people compare, exactly as the CLI shows it.
fn fingerprint(public_key: &str) -> String {
    let raw = BASE64.decode(public_key).unwrap_or_default();
    hex::encode(&Sha256::digest(raw)[..8])
        .as_bytes()
        .chunks(4)
        .map(String::from_utf8_lossy)
        .collect::<Vec<_>>()
        .join("-")
}

/// Resolves the identity key a project key must be sealed to.
///
/// Shared by the invite and rotation paths, which both need to fail loudly
/// rather than silently skip a member who has no key.
pub async fn require_public_key(pool: &sqlx::PgPool, user_id: Uuid) -> Result<String, ApiError> {
    sqlx::query_scalar::<_, Option<String>>("SELECT public_key FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .flatten()
        .ok_or_else(|| {
            ApiError::Conflict(
                "that account has not published an identity key yet; ask them to sign in once \
                 with an up-to-date CLI first"
                    .to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CLI has the same test. If the two ever disagree, an admin compares
    /// a fingerprint from the audit log with one no client will ever show.
    #[test]
    fn fingerprints_match_the_ones_the_cli_shows() {
        let key = BASE64.encode([7_u8; 32]);
        assert_eq!(fingerprint(&key), "4bb0-6f8e-4e3a-7715");
    }
}

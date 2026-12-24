//! Opaque bearer tokens: refresh sessions, invitations, one-time tokens.
//!
//! Only hashes are stored. A leaked database therefore yields nothing that can
//! be replayed against the API.

use chrono::{Duration, Utc};
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{config::Config, db::models::User, error::ApiError};

pub fn random_token(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    rand::thread_rng().fill_bytes(&mut value);
    hex::encode(value)
}

/// Domain-free SHA-256. The inputs are always full-entropy `random_token`
/// output, so a fast hash is enough to make the stored value unusable.
pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Starts a session for an account that has just proved who it is.
///
/// The account row is locked while the session is written. A password reset
/// landing at the same moment therefore either sees this session and ends it,
/// or has already moved the epoch on, and this is refused.
pub async fn issue_refresh_token(
    pool: &PgPool,
    user: &User,
    config: &Config,
) -> Result<Zeroizing<String>, ApiError> {
    let token = Zeroizing::new(random_token(32));
    let created = sqlx::query(
        "INSERT INTO refresh_sessions (id, user_id, token_hash, expires_at)
         SELECT $1, id, $2, $3 FROM users WHERE id = $4 AND session_epoch = $5 FOR SHARE",
    )
    .bind(Uuid::new_v4())
    .bind(hash_token(&token))
    .bind(Utc::now() + Duration::days(config.refresh_token_ttl_days))
    .bind(user.id)
    .bind(user.session_epoch)
    .execute(pool)
    .await?
    .rows_affected();
    if created == 0 {
        return Err(ApiError::Unauthorized);
    }
    Ok(token)
}

/// Exchanges a refresh token for a fresh one, revoking the presented token in
/// the same transaction so a captured token cannot be replayed.
pub async fn rotate_refresh_token(
    transaction: &mut Transaction<'_, Postgres>,
    raw_token: &str,
    config: &Config,
) -> Result<(User, Zeroizing<String>), ApiError> {
    // The account first and then the session, the order a password reset takes
    // them in. The other way round, the replacement could slip past a reset.
    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, email, password_hash, public_key, session_epoch FROM users
         WHERE id = (SELECT user_id FROM refresh_sessions WHERE token_hash = $1) FOR SHARE",
    )
    .bind(hash_token(raw_token))
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ApiError::Unauthorized)?;

    let claimed = sqlx::query(
        "UPDATE refresh_sessions SET revoked_at = now()
         WHERE token_hash = $1 AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(hash_token(raw_token))
    .execute(&mut **transaction)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Err(ApiError::Unauthorized);
    }

    let replacement = Zeroizing::new(random_token(32));
    sqlx::query(
        "INSERT INTO refresh_sessions (id, user_id, token_hash, expires_at) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(user.id)
    .bind(hash_token(&replacement))
    .bind(Utc::now() + Duration::days(config.refresh_token_ttl_days))
    .execute(&mut **transaction)
    .await?;
    Ok((user, replacement))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_and_hashes_are_stable() {
        let first = random_token(32);
        let second = random_token(32);
        assert_eq!(first.len(), 64);
        assert_ne!(first, second);
        assert_eq!(hash_token(&first), hash_token(&first));
        assert_ne!(hash_token(&first), hash_token(&second));
    }
}

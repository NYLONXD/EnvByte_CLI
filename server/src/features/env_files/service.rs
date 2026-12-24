//! Rules the environment-file handlers share: payload bounds, filename safety,
//! key-version and base-commit enforcement, and rollback.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{db::audit, error::ApiError, state::AppState};

/// Room for about 1.1 MB of plaintext, far more than any `.env` file needs.
pub const MAX_ENCRYPTED_CONTENT: usize = 2 * 1024 * 1024;

/// The largest push request: the content, and a little JSON around it.
pub const MAX_PUSH_BODY: usize = MAX_ENCRYPTED_CONTENT + 16 * 1024;

/// Rejects content encrypted under anything but the project's current data key.
///
/// After a rotation this is what stops a client that still holds the retired
/// key from writing a file the rest of the team can no longer read. The
/// project row stays share-locked until the caller commits, and a rotation
/// locks it exclusively, so no rotation can land between this check and the
/// write it guards.
pub async fn verify_key_version(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    presented: i32,
) -> Result<(), ApiError> {
    let expected = lock_key_version(transaction, project_id).await?;
    if presented != expected {
        return Err(ApiError::Conflict(format!(
            "this content was encrypted with project key version {presented}, but the project \
             is on version {expected}; pull again to pick up the current key before pushing"
        )));
    }
    Ok(())
}

/// Reads the project's current key version and keeps a rotation from changing
/// it until the caller commits.
async fn lock_key_version(
    transaction: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
) -> Result<i32, ApiError> {
    sqlx::query_scalar::<_, i32>("SELECT key_version FROM projects WHERE id = $1 FOR SHARE")
        .bind(project_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(|| ApiError::NotFound("project not found".to_string()))
}

/// Refuses a write edited from anything but the file's current commit, so a
/// device cannot overwrite a change it never saw. `None` on either side
/// means the file has no content yet.
pub fn require_current_base(base: Option<Uuid>, current: Option<Uuid>) -> Result<(), ApiError> {
    if base == current {
        return Ok(());
    }
    let message = if base.is_none() {
        "this file already exists on the server; pull it and merge your changes before pushing"
    } else {
        "this file has changed on the server since you last synced it; pull and merge before pushing"
    };
    Err(ApiError::Stale {
        message: message.to_string(),
        current_commit_id: current,
    })
}

/// Accepts only names that are plainly an environment file: `.env`, or `.env`
/// with a suffix, such as `.env.local`, `.env-staging` or `.env_test`.
///
/// Teammates write these files into their own folders, so the name matters as
/// much as the content. This leaves out paths, Envbyte's own `.envbyte`, the
/// `.envrc` that direnv runs as a script, and characters that a terminal or
/// Windows treats as something other than part of a name.
pub fn validate_filename(value: &str) -> Result<(), ApiError> {
    let suffix = value.strip_prefix(".env");
    let valid = value.len() <= 255
        && suffix.is_some_and(|suffix| {
            suffix.is_empty()
                || suffix.len() > 1
                    && suffix.starts_with(['.', '-', '_'])
                    && !suffix.ends_with('.')
                    && suffix
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        });
    if !valid {
        return Err(ApiError::BadRequest(
            "invalid environment filename; use .env or a name like .env.production".to_string(),
        ));
    }
    Ok(())
}

/// Commit messages are printed in teammates' terminals, where an escape
/// sequence could erase or fake the lines around it.
pub fn validate_message(value: &str) -> Result<(), ApiError> {
    if value.trim().is_empty() || value.len() > 500 {
        return Err(ApiError::BadRequest(
            "commit message must be 1-500 characters".to_string(),
        ));
    }
    if value
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(ApiError::BadRequest(
            "commit message must not contain control characters".to_string(),
        ));
    }
    Ok(())
}

pub async fn rollback_to_commit(
    state: &AppState,
    user_id: Uuid,
    project_id: Uuid,
    commit_id: Uuid,
) -> Result<(), ApiError> {
    crate::security::permissions::require_writer(&state.pool, project_id, user_id).await?;
    let row = sqlx::query_as::<_, (Uuid, Uuid, String, i32)>(
        "SELECT v.id, f.id, f.filename, v.key_version
         FROM env_versions v JOIN env_files f ON f.id = v.env_file_id
         WHERE v.commit_id = $1 AND f.project_id = $2",
    )
    .bind(commit_id)
    .bind(project_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::NotFound("commit not found in this project".to_string()))?;
    let (version_id, file_id, filename, key_version) = row;
    let mut transaction = state.pool.begin().await?;
    // Restoring it as it is would put the file back within reach of anyone
    // who only holds the retired key, which is what the rotation was for.
    // The client can restore it properly: decrypt it and push it again.
    let current_version = lock_key_version(&mut transaction, project_id).await?;
    if key_version != current_version {
        return Err(ApiError::Conflict(format!(
            "that version is still encrypted with project key {key_version}, which was retired \
             when the project moved to key {current_version}; update Envbyte, and its rollback \
             will encrypt it again with the current key"
        )));
    }
    sqlx::query("UPDATE env_files SET current_version_id = $1, updated_at = now() WHERE id = $2")
        .bind(version_id)
        .bind(file_id)
        .execute(&mut *transaction)
        .await?;
    audit::record(
        &mut transaction,
        Some(user_id),
        Some(project_id),
        "env.rolled_back",
        "env_version",
        Some(version_id),
        serde_json::json!({
            "filename": filename,
            "commit_id": commit_id,
            "key_version": key_version,
        }),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_current_commit_as_a_base() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        assert!(require_current_base(None, None).is_ok());
        assert!(require_current_base(Some(first), Some(first)).is_ok());
        assert!(matches!(
            require_current_base(Some(first), Some(second)),
            Err(ApiError::Stale { current_commit_id: Some(id), .. }) if id == second
        ));
        assert!(require_current_base(None, Some(first)).is_err());
        assert!(require_current_base(Some(first), None).is_err());
    }

    #[test]
    fn accepts_ordinary_environment_filenames() {
        for name in [
            ".env",
            ".env.production",
            ".env.production.local",
            ".env-staging",
            ".env_test",
            ".env.ci-2",
        ] {
            assert!(validate_filename(name).is_ok(), "refused {name}");
        }
    }

    #[test]
    fn refuses_filenames_that_could_do_harm() {
        for name in [
            "../.env",
            ".env/secret",
            ".env\\secret",
            "/etc/.env",
            "secrets.txt",
            "",
            ".envbyte",
            ".envbyte-logs",
            ".envrc",
            ".env.",
            ".env.local.",
            ".env.local ",
            ".env.x:stream",
            ".env.\u{1b}[2K",
            ".env.p\u{440}od",
        ] {
            assert!(validate_filename(name).is_err(), "accepted {name:?}");
        }
        assert!(validate_filename(&format!(".env.{}", "a".repeat(255))).is_err());
    }

    #[test]
    fn refuses_messages_a_terminal_would_act_on() {
        assert!(validate_message("rotate the DB password").is_ok());
        assert!(validate_message("first line\nsecond line").is_ok());
        assert!(validate_message("\u{92a}\u{93e}\u{938}\u{935}\u{930}\u{94d}\u{921}").is_ok());
        assert!(validate_message("done\u{1b}[1A\u{1b}[2K").is_err());
        assert!(validate_message("done\u{9b}2K").is_err());
        assert!(validate_message("  ").is_err());
        assert!(validate_message(&"a".repeat(501)).is_err());
    }
}

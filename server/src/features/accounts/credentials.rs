//! Checking a password, wherever an account has to prove itself with one.

use zeroize::Zeroizing;

use crate::{error::ApiError, state::AppState};

/// Checks `password` against `encoded`, the account's hash, or `None` when no
/// such account exists.
///
/// Failures count against the address they name, not where they come from, so
/// guessing from many machines gains nothing. Unknown addresses are counted
/// the same way, or the limit itself would tell which ones are registered.
pub async fn verify_password(
    state: &AppState,
    email: &str,
    password: Zeroizing<String>,
    encoded: Option<String>,
) -> Result<bool, ApiError> {
    let failures = &state.accounts.failed_logins;
    // Counted before checking, so attempts made at the same time cannot all
    // pass a limit that only one of them is under.
    if !failures.take(email.to_string()) {
        return Err(ApiError::too_many(
            "too many wrong passwords for this account (`envbyte reset-password` works at once)",
            failures.window(),
        ));
    }
    match state.passwords.verify(password, encoded).await {
        Ok(true) => {
            failures.reset(&email.to_string());
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(error) => {
            failures.give_back(&email.to_string());
            Err(error)
        }
    }
}

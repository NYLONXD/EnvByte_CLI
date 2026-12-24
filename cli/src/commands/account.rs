//! `envbyte register`, `verify`, `login`, `logout` and `reset-password`.

use colored::Colorize;
use zeroize::Zeroizing;

use crate::{
    commands::{
        context::{account_session, device_identity, DeviceIdentity, KEY_ELSEWHERE_HELP},
        identity::offer_import,
    },
    core::{
        api::{
            accounts::{self, LoginRequest, SignupRequest},
            client::{normalize_server_url, server_url},
            Session,
        },
        crypto::identity::fingerprint_of,
        text::printable,
        workspace::global_auth::{self, GlobalAuth},
    },
    ui,
};

pub async fn register() -> Result<(), String> {
    println!("{}", "Create your Envbyte account".bold());
    println!();

    let email = ui::prompt("Email: ")?;
    let username = ui::prompt("Username (no spaces): ")?;
    let password = Zeroizing::new(ui::prompt_password("Password: ")?);
    let confirmation = Zeroizing::new(ui::prompt_password("Confirm password: ")?);

    validate_email(&email)?;
    validate_username(&username)?;
    validate_password(&password)?;
    if password != confirmation {
        return Err("Passwords do not match.".to_string());
    }

    let server = server_url();
    let bar = ui::spinner("Registering...");
    let signup = accounts::signup(
        &server,
        SignupRequest {
            username: &username,
            email: &email,
            password: &password,
        },
    )
    .await;
    bar.finish_and_clear();
    let signup = signup.map_err(|error| {
        if error.contains("(409") {
            format!(
                "{error}\nThat email or username is taken. If it is yours and was never \
                 verified, run `envbyte verify` to get a new token."
            )
        } else {
            error
        }
    })?;

    if !signup.verification_required {
        return Err(
            "The server did not ask for email verification, which this CLI requires.".to_string(),
        );
    }
    ui::step(&format!(
        "A verification token was sent to {}",
        email.cyan()
    ));
    complete_verification(&server, &email).await?;
    ui::note("Account created. Colleagues can now seal project keys to you.");
    Ok(())
}

/// Sends a fresh verification token, for when the first one was lost or
/// expired, then finishes signing up.
pub async fn verify() -> Result<(), String> {
    println!("{}", "Verify your Envbyte email".bold());
    println!();

    let email = ui::prompt("Email: ")?;
    let password = Zeroizing::new(ui::prompt_password("Password: ")?);
    validate_email(&email)?;

    let server = server_url();
    let bar = ui::spinner("Requesting a new token...");
    let sent = accounts::resend_verification(&server, &email, &password).await;
    bar.finish_and_clear();
    sent?;

    ui::step(&format!(
        "If {} is registered and unverified, and the password matches, a new token is on its way.",
        email.cyan()
    ));
    ui::note("Tokens can be resent once a minute. Only the newest one works.");
    complete_verification(&server, &email).await
}

/// Reads the emailed token, verifies it, and signs this device in.
async fn complete_verification(server: &str, email: &str) -> Result<(), String> {
    let token = Zeroizing::new(ui::prompt("Verification token: ")?);

    let bar = ui::spinner("Verifying...");
    let auth = accounts::verify_email(server, email, &token).await;
    bar.finish_and_clear();
    let auth = auth?;

    store_session(server, &auth)?;
    let session = Session::new(server, auth.token)?;
    ui::success(&format!("Email verified; signed in as {}.", email.cyan()));
    settle_identity(&session).await
}

pub async fn login() -> Result<(), String> {
    println!("{}", "Sign in to Envbyte".bold());
    println!();

    let email = ui::prompt("Email: ")?;
    let password = Zeroizing::new(ui::prompt_password("Password: ")?);
    validate_email(&email)?;

    let server = server_url();
    let bar = ui::spinner("Authenticating...");
    let auth = accounts::login(
        &server,
        LoginRequest {
            email: &email,
            password: &password,
        },
    )
    .await;
    bar.finish_and_clear();
    let auth = auth.map_err(|error| {
        if error.contains("(401") {
            format!(
                "{error}\nCheck the email and password. If you never verified this \
                 account, run `envbyte verify`."
            )
        } else {
            error
        }
    })?;

    store_session(&server, &auth)?;
    let session = Session::new(&server, auth.token)?;
    ui::success(&format!("Signed in as {}.", email.cyan()));
    settle_identity(&session).await
}

/// Leaves this device with a usable identity key, or says how to get one.
///
/// A first device publishes a new key at once, so its owner can be invited
/// straight away. On a second one the key is somewhere else already, and
/// publishing another would lock them out of the first.
async fn settle_identity(session: &Session) -> Result<(), String> {
    match device_identity(session).await? {
        DeviceIdentity::Ready(identity) => {
            ui::field("Identity", &identity.fingerprint());
            Ok(())
        }
        DeviceIdentity::Elsewhere { published } => {
            println!();
            ui::warn(&format!(
                "Your account's identity key ({}) is on another computer.",
                fingerprint_of(&published)?
            ));
            ui::note("This one needs a copy of it to open your projects.");
            if offer_import(session, &published).await? {
                return Ok(());
            }
            println!("{KEY_ELSEWHERE_HELP}");
            Ok(())
        }
    }
}

pub async fn logout() -> Result<(), String> {
    let auth = global_auth::load()?;
    if let Some(refresh_token) = &auth.refresh_token {
        if let Err(error) = accounts::logout(&auth.issuer(), refresh_token).await {
            ui::warn(&format!("Could not revoke the remote session: {error}"));
        }
    }
    global_auth::clear()?;
    ui::success("Signed out.");
    ui::note("Your identity key and encrypted snapshots were kept.");
    Ok(())
}

pub async fn reset_password() -> Result<(), String> {
    let email = ui::prompt("Email: ")?;
    validate_email(&email)?;
    let server = server_url();

    accounts::forgot_password(&server, &email).await?;
    println!("If that account exists, a reset token has been sent.");

    let token = Zeroizing::new(ui::prompt("Reset token: ")?);
    let password = Zeroizing::new(ui::prompt_password("New password: ")?);
    let confirmation = Zeroizing::new(ui::prompt_password("Confirm new password: ")?);
    validate_password(&password)?;
    if password != confirmation {
        return Err("Passwords do not match.".to_string());
    }

    accounts::reset_password(&server, &email, &token, &password).await?;
    global_auth::clear()?;

    ui::success("Password changed.");
    ui::note("Run `envbyte login`. Your identity key and project access are unaffected.");
    Ok(())
}

/// Shows who this device is signed in as, and where.
pub async fn whoami() -> Result<(), String> {
    let session = account_session().await?;
    let profile = accounts::me(&session).await?;
    ui::field("Username", &printable(&profile.username));
    ui::field("Email", &printable(&profile.email));
    ui::field("Server", &session.server);
    match profile.public_key.as_deref() {
        Some(key) => ui::field("Identity", &fingerprint_of(key)?),
        None => ui::warn("No identity key published. Run `envbyte login` to publish one."),
    }
    Ok(())
}

/// Replaces whatever session was stored, so nothing about one account or
/// server carries over to the next.
fn store_session(server: &str, auth: &accounts::AuthResponse) -> Result<(), String> {
    global_auth::save(&GlobalAuth {
        server: Some(normalize_server_url(server)?),
        email: Some(auth.email.clone()),
        auth_token: Some(auth.token.clone()),
        user_id: Some(auth.user_id.clone()),
        refresh_token: auth.refresh_token.clone(),
    })
}

fn validate_email(email: &str) -> Result<(), String> {
    let (local, domain) = email
        .split_once('@')
        .ok_or("Enter a valid email address.")?;
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || email.chars().any(char::is_whitespace)
    {
        return Err("Enter a valid email address.".to_string());
    }
    Ok(())
}

fn validate_username(username: &str) -> Result<(), String> {
    if username.len() < 2
        || username.len() > 64
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(
            "Username must be 2-64 characters using letters, numbers, '-' or '_'.".to_string(),
        );
    }
    Ok(())
}

fn validate_password(password: &str) -> Result<(), String> {
    if password.len() < 12 {
        return Err("Password must contain at least 12 characters.".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_account_input() {
        assert!(validate_email("dev@example.com").is_ok());
        assert!(validate_email("nope").is_err());
        assert!(validate_username("dev_2").is_ok());
        assert!(validate_username("has space").is_err());
        assert!(validate_username("a").is_err());
        assert!(validate_password("twelve-chars").is_ok());
        assert!(validate_password("short").is_err());
    }
}

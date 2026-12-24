//! `envbyte identity` - inspect, move or replace this device's key.
//!
//! The identity key is what project keys are sealed to. It never leaves the
//! device unless the user deliberately exports it.

use std::path::PathBuf;

use colored::Colorize;
use zeroize::Zeroizing;

use crate::{
    commands::context::{account_session, ensure_identity_published},
    core::{
        api::{accounts, members, projects, Session},
        crypto::identity::{self, export_secret, fingerprint_of, Identity},
        text::printable,
    },
    ui,
};

/// Shows the key this device uses, and whether the account uses the same one.
pub async fn show() -> Result<(), String> {
    ui::heading("Device identity");
    let local = identity::load()?;
    match &local {
        Some(identity) => {
            ui::field("Fingerprint", &identity.fingerprint());
            ui::field("Public key", &identity.public_key_base64());
            ui::field("Stored in", &stored_in());
        }
        None => ui::note("This computer has no identity key."),
    }

    let session = match account_session().await {
        Ok(session) => session,
        Err(error) => {
            ui::note(&format!("Could not check your account's key: {error}"));
            return Ok(());
        }
    };
    let published = match accounts::me(&session).await {
        Ok(profile) => profile.public_key,
        Err(error) => {
            ui::warn(&format!("Could not check your account's key: {error}"));
            return Ok(());
        }
    };
    match (&local, published) {
        (Some(local), Some(published)) if local.public_key_base64() == published => {
            ui::step("Published - colleagues can seal project keys to this device.")
        }
        (_, Some(published)) => {
            ui::warn(&format!(
                "Your account uses a different key: {}",
                fingerprint_of(&published)?
            ));
            ui::note("If it is on another computer: `envbyte identity export` there, then");
            ui::note("`envbyte identity import` here. If you never set that key up yourself,");
            ui::note("someone else may have your account: run `envbyte reset-password`, then");
            ui::note("`envbyte identity replace`.");
        }
        (_, None) => {
            ui::warn("No key published for your account yet.");
            ui::note("Run `envbyte identity publish`.");
        }
    }
    Ok(())
}

/// Publishes this device's key for an account that has none.
pub async fn publish() -> Result<(), String> {
    let session = account_session().await?;
    let identity = ensure_identity_published(&session).await?;
    ui::success(&format!(
        "Your account uses this computer's key, {}.",
        identity.fingerprint()
    ));
    Ok(())
}

/// Prints the secret half, for moving to another machine.
pub async fn export() -> Result<(), String> {
    let identity = identity::load()?.ok_or("This computer has no identity key to export.")?;
    ui::warn("This prints a secret. Anyone holding it can read every project you can.");
    if !ui::confirm("Print the identity secret key?")? {
        println!("Aborted.");
        return Ok(());
    }
    let secret = export_secret(&identity);
    println!();
    println!("  {}", secret.as_str().cyan());
    println!();
    ui::note("On your other computer, run `envbyte identity import` and paste it.");
    Ok(())
}

/// Takes the key exported from another of the user's computers.
pub async fn import() -> Result<(), String> {
    refuse_environment_key()?;
    let session = account_session().await?;
    let published = accounts::me(&session).await?.public_key;
    let encoded = Zeroizing::new(ui::prompt_password(
        "Paste the key from `envbyte identity export` (it stays hidden): ",
    )?);
    let identity = identity::parse_secret(&encoded)?;
    match published {
        Some(published) => accept(&identity, &published),
        None => {
            let previous = identity::stage(&identity)?.activate()?;
            report_set_aside(previous);
            ensure_identity_published(&session).await?;
            report_ready(&identity);
            Ok(())
        }
    }
}

/// Offers to import the account's key while signing in on a second computer.
/// Returns whether this device is ready to use.
pub async fn offer_import(session: &Session, published: &str) -> Result<bool, String> {
    if identity::supplied_by_environment() || !ui::is_interactive() {
        return Ok(false);
    }
    println!();
    ui::note("On the other computer, run `envbyte identity export` and copy what it prints.");
    let encoded = Zeroizing::new(ui::prompt_password(
        "Paste it here (it stays hidden), or press Enter to do this later: ",
    )?);
    if encoded.trim().is_empty() {
        return Ok(false);
    }
    let accepted = identity::parse_secret(&encoded).and_then(|key| accept(&key, published));
    if let Err(error) = accepted {
        ui::warn(&error);
        return Ok(false);
    }
    // Confirms with the server that this device now speaks for the account.
    ensure_identity_published(session).await?;
    Ok(true)
}

/// Stores `identity` if it is the one the account has published.
fn accept(identity: &Identity, published: &str) -> Result<(), String> {
    if identity.public_key_base64() != published {
        return Err(format!(
            "That is a different key ({}). Your account uses {}. Nothing was changed.",
            identity.fingerprint(),
            fingerprint_of(published)?
        ));
    }
    let already_here = identity::load()
        .ok()
        .flatten()
        .is_some_and(|current| current.public_key_base64() == published);
    if !already_here {
        report_set_aside(identity::stage(identity)?.activate()?);
    }
    report_ready(identity);
    Ok(())
}

/// Replaces the account's identity key with a new one made here.
///
/// Existing project keys were sealed to the old key, so access has to be
/// re-granted by an admin afterwards. Saying so up front avoids a confusing
/// "you hold no key" the next time they pull.
pub async fn replace() -> Result<(), String> {
    refuse_environment_key()?;
    let session = account_session().await?;
    ui::warn("A new identity key cannot open the projects you have now.");
    ui::note("An admin of each one must run `envbyte rotate` before you can pull again.");
    ui::note("If your key is on another computer, use `envbyte identity import` instead.");
    let bar = ui::spinner("Checking your projects...");
    let stranded = held_by_nobody_else(&session).await;
    bar.finish_and_clear();
    let stranded = stranded?;
    if !stranded.is_empty() {
        ui::warn(&format!(
            "Nobody else can open these, so nobody could let you back in: {}",
            stranded.join(", ")
        ));
        ui::note("If this computer can still open them, run `envbyte pull` in each one first.");
    }
    if !ui::confirm("Replace your account's identity key?")? {
        println!("Aborted.");
        return Ok(());
    }
    let password = Zeroizing::new(ui::prompt_password("Your password: ")?);

    let replacement = Identity::generate();
    let staged = identity::stage(&replacement)?;
    let public_key = replacement.public_key_base64();
    if let Err(error) = accounts::replace_identity_key(&session, &public_key, &password).await {
        staged.discard();
        return Err(error);
    }
    report_set_aside(staged.activate()?);

    ui::success(&format!(
        "Identity replaced. New fingerprint {}.",
        replacement.fingerprint()
    ));
    ui::note("Ask an admin of each project to run `envbyte rotate`, and tell them this");
    ui::note("fingerprint: their Envbyte will warn them that your key changed.");
    Ok(())
}

/// The projects of this account whose key no other member holds. They become
/// unreadable for good when the account's identity key is replaced.
async fn held_by_nobody_else(session: &Session) -> Result<Vec<String>, String> {
    let me = accounts::me(session).await?.id;
    let mut names = Vec::new();
    // In a project owned by someone else, at least the owner has the key.
    let owned = projects::list(session)
        .await?
        .into_iter()
        .filter(|project| project.role == "owner");
    for project in owned {
        let roster = members::list(session, &project.id).await?;
        if !roster
            .iter()
            .any(|member| member.user_id != me && member.key_version.is_some())
        {
            names.push(printable(&project.name));
        }
    }
    Ok(names)
}

/// A file written while `ENVBYTE_IDENTITY_KEY` is set would be ignored.
fn refuse_environment_key() -> Result<(), String> {
    if identity::supplied_by_environment() {
        return Err(
            "ENVBYTE_IDENTITY_KEY is set, so Envbyte uses that key and ignores the one stored \
             on this computer. Unset it first."
                .to_string(),
        );
    }
    Ok(())
}

fn stored_in() -> String {
    if identity::supplied_by_environment() {
        "ENVBYTE_IDENTITY_KEY".to_string()
    } else {
        identity::identity_path().display().to_string()
    }
}

fn report_set_aside(previous: Option<PathBuf>) {
    if let Some(path) = previous {
        ui::note(&format!(
            "This computer's previous key was kept in {}.",
            path.display()
        ));
    }
}

fn report_ready(identity: &Identity) {
    ui::success(&format!(
        "This computer can open your projects (key {}).",
        identity.fingerprint()
    ));
}

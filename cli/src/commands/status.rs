//! `envbyte status` - what this directory is linked to and whether it works.

use colored::Colorize;

use crate::{
    commands::context::{account_session, project_session, KEY_ELSEWHERE_HELP},
    core::{
        api::{accounts, keys, projects, Session},
        crypto::{
            identity::{self, fingerprint_of, Identity},
            keyring::Keyring,
        },
        env_files::env_file_path,
        text::{printable, short_id},
        workspace::{commit_log, global_auth, project_config},
    },
    ui,
};

pub async fn show() -> Result<(), String> {
    ui::heading("Status");

    let config = project_config::exists()
        .then(project_config::load)
        .transpose()?;
    let session = match &config {
        Some(config) => project_session(config).await,
        None => account_session().await,
    };
    let identity = match identity::load() {
        Ok(identity) => identity,
        Err(error) => {
            ui::warn(&format!("Identity key unavailable: {error}"));
            None
        }
    };
    let session = report_account(session, identity.as_ref()).await;

    let Some(config) = config else {
        println!();
        ui::warn("No project linked in this directory.");
        ui::note("Run `envbyte create <name>` or `envbyte init`.");
        return Ok(());
    };

    println!();
    ui::field("Project", &config.qualified_name());
    if let Some(id) = &config.project_id {
        ui::field("ID", &printable(id));
    }
    ui::field("Server", &printable(&config.server_url));

    if let (Some(session), Some(project_id)) = (&session, config.project_id.as_deref()) {
        report_project_key(session, project_id, identity.as_ref()).await;
    }
    report_env_file();
    report_snapshots();
    Ok(())
}

/// Confirms the stored session still works, rather than just that a token file
/// exists, and that this computer holds the key the account uses.
async fn report_account(
    session: Result<Session, String>,
    identity: Option<&Identity>,
) -> Option<Session> {
    let session = match session {
        Ok(session) => session,
        Err(reason) => {
            let state = match global_auth::load() {
                Ok(auth) if auth.is_signed_in() => "not usable here",
                _ => "not signed in",
            };
            ui::field("Account", &state.red().to_string());
            ui::warn(&reason);
            report_identity(identity);
            return None;
        }
    };
    match accounts::me(&session).await {
        Ok(profile) => {
            ui::field(
                "Account",
                &format!(
                    "{} <{}>",
                    printable(&profile.username).cyan(),
                    printable(&profile.email)
                ),
            );
            report_identity(identity);
            report_published_key(identity, profile.public_key.as_deref());
            Some(session)
        }
        Err(error) => {
            let stored = global_auth::load().unwrap_or_default();
            ui::field(
                "Account",
                &printable(&stored.email.unwrap_or_else(|| "unknown".to_string())),
            );
            ui::warn(&format!("Could not check your account: {error}"));
            report_identity(identity);
            None
        }
    }
}

fn report_identity(identity: Option<&Identity>) {
    match identity {
        Some(identity) => ui::field("Identity", &identity.fingerprint()),
        None => ui::field("Identity", &"none on this computer".yellow().to_string()),
    }
}

fn report_published_key(identity: Option<&Identity>, published: Option<&str>) {
    let Some(published) = published else {
        ui::warn("No identity key published. Run `envbyte identity publish`.");
        return;
    };
    let mine = identity.map(Identity::public_key_base64);
    if mine.as_deref() != Some(published) {
        ui::warn(&format!(
            "Your account uses a different identity key: {}",
            fingerprint_of(published).unwrap_or_else(|_| "unreadable".to_string())
        ));
        println!("{KEY_ELSEWHERE_HELP}");
    }
}

/// Reports which project key versions this device can actually open - the
/// question that matters after a rotation.
async fn report_project_key(session: &Session, project_id: &str, identity: Option<&Identity>) {
    let Some(identity) = identity else {
        ui::field(
            "Project key",
            &"needs your identity key".yellow().to_string(),
        );
        return;
    };
    let held = match keys::grants(session, project_id).await {
        Ok(grants) => grants,
        Err(error) => {
            ui::field("Project key", &"unavailable".yellow().to_string());
            ui::note(&error);
            return;
        }
    };
    // Report what actually opens, not merely what was handed over.
    let keyring = match Keyring::open(held, identity) {
        Ok(keyring) => keyring,
        Err(error) => {
            ui::field("Project key", &"unreadable".red().to_string());
            ui::note(&error);
            ui::note("If you replaced your identity key, ask an admin to run `envbyte rotate`.");
            return;
        }
    };
    let versions: Vec<String> = keyring.versions().iter().map(i32::to_string).collect();
    let newest = keyring.current_version();

    match projects::current_key_version(session, project_id).await {
        Ok(current) if current == newest => {
            ui::field("Project key", &format!("v{current} (current)"));
        }
        Ok(current) => {
            ui::field(
                "Project key",
                &format!("v{newest} - project is on v{current}")
                    .yellow()
                    .to_string(),
            );
            ui::note("Ask an admin to run `envbyte rotate`, which seals the new key to you.");
        }
        Err(_) => ui::field("Project key", &format!("v{newest}")),
    }
    if versions.len() > 1 {
        ui::note(&format!(
            "Also holds versions {} for reading history.",
            versions.join(", ")
        ));
    }
}

fn report_env_file() {
    let path = env_file_path();
    if path.exists() {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        ui::field(".env", &format!("present ({size} bytes)"));
    } else {
        ui::field(
            ".env",
            &"not found (run `envbyte pull`)".yellow().to_string(),
        );
    }
}

fn report_snapshots() {
    let store = commit_log::load().unwrap_or_default();
    match store.commits.last() {
        None => ui::field("Snapshots", "none yet"),
        Some(latest) => ui::field(
            "Snapshots",
            &format!(
                "{} total, latest [{}] \"{}\"",
                store.commits.len(),
                short_id(&latest.id),
                printable(&latest.message)
            ),
        ),
    }
}

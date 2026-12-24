//! `envbyte add`, `members`, `remove` and `role`.

use colored::Colorize;

use crate::{
    commands::context::ProjectContext,
    core::{
        api::members,
        crypto::{identity::fingerprint_of, sealing},
        text::printable,
        workspace::project_config,
    },
    ui,
};

/// `envbyte add <email>` - invites a collaborator and seals the project key
/// to them in the same step.
///
/// This is the whole point of key wrapping: the colleague never has to be sent
/// a secret over chat, and the server never learns one either.
pub async fn add(email: String) -> Result<(), String> {
    validate_email(&email)?;
    let context = ProjectContext::load().await?;
    let keyring = context.keyring().await?;
    let (data_key, key_version) = keyring.current()?;

    let bar = ui::spinner("Looking up their identity key...");
    let invitee = members::lookup(&context.session, &context.project_id, &email).await;
    bar.finish_and_clear();
    let invitee = invitee?;

    // Show the fingerprint so it can be confirmed out of band if the project
    // warrants that level of care.
    let fingerprint = fingerprint_of(&invitee.public_key)?;
    ui::step(&format!(
        "{} identity key {}",
        printable(&invitee.username).cyan(),
        fingerprint.dimmed()
    ));
    if let Some(known) = context.config.changed_key(&invitee.user_id, &fingerprint) {
        ui::warn(&format!("Last time, their key was {}.", printable(known)));
        if !accept_changed_keys("Is the new key really theirs?")? {
            println!("Aborted. Nobody was invited.");
            return Ok(());
        }
    }

    let wrapped = sealing::seal(data_key, &invitee.public_key)?;
    let bar = ui::spinner("Sending the invitation...");
    let result = members::invite(
        &context.session,
        &context.project_id,
        &email,
        &wrapped,
        key_version,
    )
    .await;
    bar.finish_and_clear();
    let result = result?;

    let mut config = context.config.clone();
    config.known_keys.insert(invitee.user_id, fingerprint);
    project_config::save(&config)?;

    ui::success(&format!("Invited {}.", email.cyan()));
    ui::note(&format!(
        "Project key v{key_version} is sealed to their identity - nothing to share by hand."
    ));
    ui::note("They run `envbyte init` and paste the token from their email.");
    ui::note("Changed your mind? `envbyte members` lists them until they join.");
    ui::note(&format!(
        "The token expires in {} hours.",
        result.expires_in_hours
    ));
    Ok(())
}

pub async fn list() -> Result<(), String> {
    let context = ProjectContext::load().await?;
    let roster = members::list(&context.session, &context.project_id).await?;
    ui::heading(&format!("Members of {}", context.config.qualified_name()));
    let mut changed = false;
    for member in &roster {
        let fingerprint = member.public_key.as_deref().map(fingerprint_of);
        let key_state = match (fingerprint, member.key_version) {
            (None, _) => "no identity key".red().to_string(),
            (Some(Err(_)), _) => "unreadable identity key".red().to_string(),
            (Some(Ok(fingerprint)), _)
                if context
                    .config
                    .changed_key(&member.user_id, &fingerprint)
                    .is_some() =>
            {
                changed = true;
                "identity key changed".yellow().to_string()
            }
            (Some(Ok(_)), None) => "holds no project key".yellow().to_string(),
            (Some(Ok(_)), Some(version)) => format!("key v{version}").dimmed().to_string(),
        };
        println!(
            "  {:<16} {:<28} {:<8} {:<20} {}",
            printable(&member.username),
            printable(&member.email),
            printable(&member.role),
            key_state,
            printable(&member.user_id).dimmed()
        );
    }
    if changed {
        println!();
        ui::note("Someone whose identity key changed cannot open the project until an admin runs");
        ui::note("`envbyte rotate`. It shows both keys first, so you can check with them.");
    }
    list_invitations(&context).await
}

/// People who could still join. Admins see them, because an invitation that
/// was forgotten is a way into the project.
async fn list_invitations(context: &ProjectContext) -> Result<(), String> {
    let pending = members::pending(&context.session, &context.project_id).await?;
    let Some(pending) = pending.filter(|pending| !pending.is_empty()) else {
        return Ok(());
    };
    println!();
    ui::heading("Invited, not joined yet");
    for invitation in &pending {
        println!(
            "  {:<16} {:<28} by {:<16} until {}  {}",
            printable(&invitation.username),
            printable(&invitation.email),
            printable(&invitation.invited_by),
            invitation.expires_at.format("%Y-%m-%d %H:%M UTC"),
            printable(&invitation.user_id).dimmed()
        );
    }
    ui::note("Take one back with `envbyte remove <user-id>`.");
    Ok(())
}

/// `envbyte remove <user_id>` - revokes access, or takes back an invitation
/// that has not been used.
///
/// Removal deletes their sealed key on the server, but they may have kept the
/// one they already opened, so this always points at `rotate`.
pub async fn remove(user_id: String) -> Result<(), String> {
    uuid::Uuid::parse_str(&user_id).map_err(|_| "Invalid collaborator user ID.".to_string())?;
    if !ui::confirm(&format!("Remove collaborator {user_id}?"))? {
        println!("Aborted.");
        return Ok(());
    }
    let context = ProjectContext::load().await?;
    let removal = members::remove(&context.session, &context.project_id, &user_id).await?;

    if removal.invitation_revoked {
        ui::success("Invitation taken back.");
        ui::note("They never joined, so the project key does not need rotating.");
        return Ok(());
    }
    ui::success("Collaborator removed.");
    if !removal.invitations_revoked.is_empty() {
        ui::step(&format!(
            "Also closed the invitations they had sent: {}",
            printable(&removal.invitations_revoked.join(", "))
        ));
    }
    ui::warn("They may still hold the current project key.");
    ui::note("Run `envbyte rotate` now to retire it and re-encrypt every file.");
    Ok(())
}

/// Asks a person whether changed identity keys are genuine. Nothing the
/// server says can settle it, since the server is where the change came from.
pub fn accept_changed_keys(question: &str) -> Result<bool, String> {
    ui::note("That is normal after they replaced their key or lost a computer. It is also what");
    ui::note("a stolen account looks like. Ask them outside Envbyte: `envbyte identity` shows");
    ui::note("them their own fingerprint.");
    if !ui::is_interactive() {
        return Err(
            "Someone has to confirm a changed identity key. Run this in a terminal.".to_string(),
        );
    }
    ui::confirm(question)
}

pub async fn change_role(user_id: String, role: String) -> Result<(), String> {
    uuid::Uuid::parse_str(&user_id).map_err(|_| "Invalid collaborator user ID.".to_string())?;
    if !matches!(role.as_str(), "admin" | "member" | "viewer") {
        return Err("Role must be admin, member, or viewer.".to_string());
    }
    let context = ProjectContext::load().await?;
    members::change_role(&context.session, &context.project_id, &user_id, &role).await?;
    ui::success(&format!("Role updated to {}.", role.cyan()));
    Ok(())
}

fn validate_email(email: &str) -> Result<(), String> {
    let (local, domain) = email
        .split_once('@')
        .ok_or("Enter a valid collaborator email address.")?;
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || email.chars().any(char::is_whitespace)
    {
        return Err("Enter a valid collaborator email address.".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_collaborator_addresses() {
        assert!(validate_email("dev@example.com").is_ok());
        for value in [
            "",
            "no-at-sign",
            "spaces @example.com",
            "a@b",
            "@example.com",
        ] {
            assert!(validate_email(value).is_err(), "accepted {value}");
        }
    }
}

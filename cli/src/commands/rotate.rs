//! `envbyte rotate` - retire the project data key and issue a new one.
//!
//! This is what makes offboarding real. Removing a member deletes their sealed
//! copy on the server, but they may have kept the key they already opened;
//! only a rotation makes that copy worthless.
//!
//! The whole operation is prepared locally and applied in one server call, so
//! either every member gets the new key and every file moves to it, or nothing
//! changes at all.

use colored::Colorize;

use crate::{
    commands::{context::ProjectContext, members::accept_changed_keys},
    core::{
        api::{
            env,
            keys::{self, GrantInput, RotatedFile},
            members, projects,
        },
        crypto::{
            envelope, generate_data_key, identity::fingerprint_of, open_payload, sealing,
            EncryptedPayload,
        },
        device,
        text::printable,
    },
    ui,
};

/// A member as the server describes them, with the key to seal to.
struct Recipient {
    user_id: String,
    name: String,
    public_key: String,
    fingerprint: String,
    /// The fingerprint this folder knew them by, if it was another one.
    previously: Option<String>,
}

pub async fn rotate(assume_yes: bool) -> Result<(), String> {
    let context = ProjectContext::load().await?;
    let keyring = context.keyring().await?;

    let bar = ui::spinner("Gathering members and files...");
    let roster = members::list(&context.session, &context.project_id).await;
    let files = env::pull(&context.session, &context.project_id).await;
    let current_version =
        projects::current_key_version(&context.session, &context.project_id).await;
    bar.finish_and_clear();
    let (roster, files, current_version) = (roster?, files?, current_version?);

    // A member with no published identity key cannot be sealed to. Rotating
    // anyway would lock them out, so stop and name them.
    let mut recipients = Vec::with_capacity(roster.len());
    let mut unreachable = Vec::new();
    for member in roster {
        let name = printable(&format!(
            "{} <{}> ({})",
            member.username, member.email, member.role
        ));
        let Some(public_key) = member.public_key else {
            unreachable.push(printable(&member.username));
            continue;
        };
        let fingerprint = fingerprint_of(&public_key)?;
        recipients.push(Recipient {
            previously: context
                .config
                .changed_key(&member.user_id, &fingerprint)
                .map(printable),
            user_id: member.user_id,
            name,
            public_key,
            fingerprint,
        });
    }
    if !unreachable.is_empty() {
        return Err(format!(
            "These members have not published an identity key yet, so a new key cannot be sealed \
             to them: {}. Ask them to run `envbyte login` with an up-to-date CLI, then rotate.",
            unreachable.join(", ")
        ));
    }
    // The one key in the list that can be checked without asking anyone. If
    // it is wrong, the new project key would go to somebody else's instead.
    let mine = context.identity.public_key_base64();
    if !recipients
        .iter()
        .any(|recipient| recipient.public_key == mine)
    {
        return Err(
            "Your account's identity key is not the one on this computer, so this rotation would \
             lock you out here. Run `envbyte identity` to see both."
                .to_string(),
        );
    }

    let next_version = current_version + 1;
    ui::heading("Key rotation");
    ui::field("From", &format!("version {current_version}"));
    ui::field("To", &format!("version {next_version}"));
    ui::field(
        "Members",
        &format!("{} will receive the new key", recipients.len()),
    );
    ui::field("Files", &format!("{} will be re-encrypted", files.len()));
    for recipient in &recipients {
        ui::note(&format!("  {}  {}", recipient.fingerprint, recipient.name));
    }
    println!();
    if !confirm_changed_keys(&recipients, assume_yes)? {
        println!("Aborted. Nothing changed.");
        return Ok(());
    }
    ui::note("Anyone removed before this point loses access to everything pushed afterwards.");
    ui::note("Project history stays readable to current members.");
    println!();

    if !assume_yes && !ui::confirm("Rotate the project key now?")? {
        println!("Aborted. Nothing changed.");
        return Ok(());
    }

    // Decrypt every file with the keys we hold, then re-encrypt under the new
    // one. Doing this before the server call means a decryption failure costs
    // nothing.
    let new_key = generate_data_key();
    let mut reencrypted = Vec::with_capacity(files.len());
    for file in &files {
        let payload = EncryptedPayload {
            data: file.content.clone(),
        };
        let plaintext = open_payload(&keyring, &payload, device::get_device_mac().as_deref())
            .map_err(|error| {
                format!(
                    "Could not read {} before re-encrypting it: {error}",
                    printable(&file.filename)
                )
            })?;
        let encrypted = envelope::encrypt(&plaintext, &new_key, next_version)?;
        reencrypted.push(RotatedFile {
            filename: file.filename.clone(),
            content: encrypted.data,
            base_commit_id: file.commit_id.clone(),
        });
    }

    let mut grants = Vec::with_capacity(recipients.len());
    for recipient in &recipients {
        grants.push(GrantInput {
            user_id: recipient.user_id.clone(),
            wrapped_key: sealing::seal(&new_key, &recipient.public_key)?,
        });
    }

    let bar = ui::spinner("Applying rotation...");
    let result = keys::rotate(&context.session, &context.project_id, &grants, &reencrypted).await;
    bar.finish_and_clear();
    let result = result?;

    // A file this checkout was in sync with is still in sync: the rotation
    // re-encrypted it without changing a line.
    let mut config = context.config;
    config.key_version = Some(result.key_version);
    config.known_keys = recipients
        .into_iter()
        .map(|recipient| (recipient.user_id, recipient.fingerprint))
        .collect();
    for rotated in &result.files {
        let before = files
            .iter()
            .find(|file| file.filename == rotated.filename)
            .and_then(|file| file.commit_id.as_ref());
        if before.is_some() && config.synced_commits.get(&rotated.filename) == before {
            config
                .synced_commits
                .insert(rotated.filename.clone(), rotated.commit_id.clone());
        }
    }
    crate::core::workspace::project_config::save(&config)?;

    ui::success(&format!(
        "Project key rotated to version {}.",
        result.key_version.to_string().cyan()
    ));
    ui::field("Members granted", &result.members_granted.to_string());
    ui::field("Files re-encrypted", &result.files_reencrypted.to_string());
    if result.grants_revoked > 0 {
        ui::field("Stale keys revoked", &result.grants_revoked.to_string());
    }
    if !result.invitations_revoked.is_empty() {
        ui::warn(&format!(
            "Closed open invitations, which carried the old key: {}. Invite them again.",
            printable(&result.invitations_revoked.join(", "))
        ));
    }
    ui::note("Tell the team to run `envbyte pull` to pick up the new key.");
    Ok(())
}

/// Stops for identity keys that are not the ones this folder last sealed to.
///
/// The new project key is about to be handed to them. If a thief replaced a
/// member's key, this is the last moment to notice.
fn confirm_changed_keys(recipients: &[Recipient], assume_yes: bool) -> Result<bool, String> {
    let changed: Vec<&Recipient> = recipients
        .iter()
        .filter(|recipient| recipient.previously.is_some())
        .collect();
    if changed.is_empty() {
        return Ok(true);
    }
    for recipient in &changed {
        ui::warn(&format!(
            "The identity key of {} changed.",
            recipient.name.cyan()
        ));
        ui::note(&format!(
            "  was {}, now {}",
            recipient.previously.as_deref().unwrap_or_default(),
            recipient.fingerprint
        ));
    }
    if assume_yes {
        return Err(
            "Nothing was rotated: a changed identity key has to be confirmed by a person. Run \
             `envbyte rotate` without -y."
                .to_string(),
        );
    }
    let accepted = accept_changed_keys("Are these new keys really theirs?")?;
    println!();
    Ok(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipient(previously: Option<&str>) -> Recipient {
        Recipient {
            user_id: "id".to_string(),
            name: "bob <bob@example.com> (member)".to_string(),
            public_key: "key".to_string(),
            fingerprint: "bbbb".to_string(),
            previously: previously.map(String::from),
        }
    }

    #[test]
    fn a_script_cannot_seal_to_a_key_that_changed() {
        assert_eq!(confirm_changed_keys(&[recipient(None)], true), Ok(true));
        let error =
            confirm_changed_keys(&[recipient(None), recipient(Some("aaaa"))], true).unwrap_err();
        assert!(error.contains("without -y"), "{error}");
    }
}

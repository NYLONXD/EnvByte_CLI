//! `envbyte rollback` - restore a previous state, on the server or locally.

use colored::Colorize;

use crate::{
    commands::context::ProjectContext,
    core::{
        api::{
            env::{self, PushRequest, Pushed},
            projects,
        },
        crypto::{envelope, open_payload, EncryptedPayload},
        device,
        env_files::write_named_env_file,
        text::{printable, short_id},
        workspace::commit_log,
    },
    ui,
};

pub async fn rollback(address: Option<String>, local: Option<String>) -> Result<(), String> {
    match (address, local) {
        (Some(commit), None) => remote(commit).await,
        (None, Some(commit)) => offline(commit).await,
        (Some(_), Some(_)) => Err("Use either --address or --local, not both.".to_string()),
        (None, None) => Err(
            "Provide --address <id> to roll the server back, or --local <id> to restore from a \
             local snapshot."
                .to_string(),
        ),
    }
}

async fn remote(address: String) -> Result<(), String> {
    let context = ProjectContext::load().await?;
    let history = env::history(&context.session, &context.project_id).await?;
    let known = history.iter().map(|commit| commit.commit_id.as_str());
    let commit_id = resolve(&address, known)?;
    let short = short_id(&commit_id);
    let target = env::commit(&context.session, &context.project_id, &commit_id).await?;
    let current_version =
        projects::current_key_version(&context.session, &context.project_id).await?;

    if !ui::confirm(&format!(
        "Roll {} in {} back to commit {short}? This replaces the current server state",
        printable(&target.filename),
        context.config.qualified_name()
    ))? {
        println!("Aborted.");
        return Ok(());
    }

    if target.key_version == current_version {
        let bar = ui::spinner("Rolling back...");
        let result = projects::rollback(&context.session, &context.project_id, &commit_id).await;
        bar.finish_and_clear();
        result?;
    } else {
        restore_under_current_key(&context, target, &short).await?;
        ui::step(&format!(
            "Encrypted again, because the project has moved to key v{current_version} since"
        ));
    }

    ui::success(&format!("Rolled back to commit {}.", short.cyan()));
    ui::note("Run `envbyte pull` to sync your local .env.");
    Ok(())
}

/// Puts an old version back as a new push.
///
/// It is still encrypted with a key that has since been retired. Pointing the
/// file at it as it is would let everyone read it who was shut out by that
/// rotation and kept the old key.
async fn restore_under_current_key(
    context: &ProjectContext,
    target: env::RemoteFile,
    short: &str,
) -> Result<(), String> {
    let keyring = context.keyring().await?;
    let payload = EncryptedPayload {
        data: target.content,
    };
    let plaintext = open_payload(&keyring, &payload, device::get_device_mac().as_deref())?;
    let (data_key, key_version) = keyring.current()?;
    let encrypted = envelope::encrypt(&plaintext, data_key, key_version)?;

    let bar = ui::spinner("Rolling back...");
    let files = env::pull(&context.session, &context.project_id).await;
    let current = files.map(|files| {
        files
            .into_iter()
            .find(|file| file.filename == target.filename)
            .and_then(|file| file.commit_id)
    });
    let outcome = match &current {
        Ok(current) => {
            env::push(
                &context.session,
                &PushRequest {
                    project_id: &context.project_id,
                    commit_id: &uuid::Uuid::new_v4().to_string(),
                    filename: &target.filename,
                    content: &encrypted.data,
                    message: &format!("rollback to {short}"),
                    key_version,
                    base_commit_id: current.as_deref(),
                },
            )
            .await
        }
        Err(error) => Err(error.clone()),
    };
    bar.finish_and_clear();
    match outcome? {
        Pushed::Accepted(_) => Ok(()),
        Pushed::Stale => Err(format!(
            "{} changed on the server at the same moment. Nothing was rolled back; try again.",
            printable(&target.filename)
        )),
    }
}

/// Finds the one commit an ID or the start of one stands for. A full ID is
/// taken as it is: the history only reaches back so far.
fn resolve<'a>(address: &str, known: impl Iterator<Item = &'a str>) -> Result<String, String> {
    let address = address.trim().to_lowercase();
    if uuid::Uuid::parse_str(&address).is_ok() {
        return Ok(address);
    }
    let matches: Vec<&str> = known.filter(|id| id.starts_with(&address)).collect();
    match matches.as_slice() {
        _ if address.len() < 4 => {
            Err("Give at least the first 4 characters of a commit ID.".to_string())
        }
        [commit] => Ok(commit.to_string()),
        [] => Err(format!(
            "No commit starts with '{}'. `envbyte logs --remote` lists them.",
            printable(&address)
        )),
        _ => Err(format!(
            "More than one commit starts with '{}'. Give a few more characters.",
            printable(&address)
        )),
    }
}

async fn offline(prefix: String) -> Result<(), String> {
    let store = commit_log::load()?;
    let commit = store
        .commits
        .iter()
        .find(|commit| commit.id == prefix || commit.id.starts_with(&prefix))
        .ok_or_else(|| format!("No local snapshot with an ID starting '{prefix}'."))?;

    ui::heading("Restore local snapshot");
    ui::field("ID", &short_id(&commit.id));
    ui::field("Message", &printable(&commit.message));
    ui::field(
        "Taken",
        &commit.timestamp.format("%Y-%m-%d %H:%M UTC").to_string(),
    );

    let filename = commit
        .filename
        .clone()
        .unwrap_or_else(|| ".env".to_string());
    if !ui::confirm(&format!(
        "This overwrites your local {}. Continue?",
        printable(&filename)
    ))? {
        println!("Aborted.");
        return Ok(());
    }

    // Decrypting needs the project key, which means a live session - a local
    // snapshot is ciphertext, not a plaintext backup.
    let context = ProjectContext::load().await?;
    let keyring = context.keyring().await?;
    let plaintext = open_payload(
        &keyring,
        &EncryptedPayload {
            data: commit.env_snapshot.clone(),
        },
        device::get_device_mac().as_deref(),
    )?;
    write_named_env_file(&filename, &plaintext)?;

    ui::success(&format!(
        "{} restored from snapshot {}.",
        filename.cyan(),
        short_id(&commit.id).cyan()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "11112222-1111-4111-8111-111111111111";
    const SECOND: &str = "11113333-1111-4111-8111-111111111111";

    fn find(address: &str) -> Result<String, String> {
        resolve(address, [FIRST, SECOND].into_iter())
    }

    #[test]
    fn finds_a_commit_by_the_short_id_the_log_shows() {
        assert_eq!(find("11112222").as_deref(), Ok(FIRST));
        assert_eq!(find(" 11113 ").as_deref(), Ok(SECOND));
        assert_eq!(find(FIRST).as_deref(), Ok(FIRST));
    }

    #[test]
    fn a_full_id_works_even_when_the_log_no_longer_lists_it() {
        let older = "99999999-1111-4111-8111-111111111111";
        assert_eq!(find(older).as_deref(), Ok(older));
    }

    #[test]
    fn never_guesses_which_commit_was_meant() {
        assert!(find("1111").unwrap_err().contains("More than one"));
        assert!(find("2222").unwrap_err().contains("No commit"));
        for too_short in ["", "111"] {
            assert!(find(too_short).unwrap_err().contains("at least"));
        }
    }
}

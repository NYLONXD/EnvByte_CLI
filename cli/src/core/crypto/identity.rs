//! The account's X25519 identity key.
//!
//! This is the root of a member's access. Colleagues seal project data keys to
//! its public half, so nothing secret ever has to be sent over a side channel.
//! The secret half never leaves the device and is as sensitive as an SSH
//! private key.

use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

use crate::core::workspace::paths::secure_atomic_write;

const IDENTITY_FILE: &str = ".envbyte-identity";
/// Lets CI supply the key without a file on disk.
const IDENTITY_ENV: &str = "ENVBYTE_IDENTITY_KEY";

#[derive(Serialize, Deserialize)]
struct StoredIdentity {
    version: u8,
    algorithm: String,
    secret_key: String,
    public_key: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// A loaded identity. The secret is dropped from memory when this goes away.
pub struct Identity {
    secret: StaticSecret,
}

impl Identity {
    pub fn generate() -> Self {
        let mut bytes = [0_u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let secret = StaticSecret::from(bytes);
        bytes.zeroize();
        Self { secret }
    }

    pub fn secret(&self) -> &StaticSecret {
        &self.secret
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey::from(&self.secret)
    }

    pub fn public_key_base64(&self) -> String {
        BASE64.encode(self.public_key().as_bytes())
    }

    /// A short, stable label for the key, so two people can confirm over a
    /// call that they are looking at the same identity.
    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.public_key_base64()).unwrap_or_else(|_| "unknown".to_string())
    }
}

/// Derives the displayed fingerprint from an encoded public key.
pub fn fingerprint_of(public_key_base64: &str) -> Result<String, String> {
    let raw = BASE64
        .decode(public_key_base64)
        .map_err(|e| format!("Invalid public key: {e}"))?;
    let digest = Sha256::digest(&raw);
    let hex = hex::encode(&digest[..8]);
    Ok(hex
        .as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).to_string())
        .collect::<Vec<_>>()
        .join("-"))
}

const IDENTITY_FILE_ENV: &str = "ENVBYTE_IDENTITY_FILE";

/// Whether the identity lives somewhere other than the default location.
pub fn has_custom_path() -> bool {
    std::env::var_os(IDENTITY_FILE_ENV).is_some()
}

pub fn identity_path() -> PathBuf {
    if let Ok(custom) = std::env::var(IDENTITY_FILE_ENV) {
        return PathBuf::from(custom);
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(IDENTITY_FILE)
}

/// Loads this device's identity, if it has one.
///
/// It never creates one. A key made here and published would replace the one
/// the account already uses, which locks its owner out on their other computer.
pub fn load() -> Result<Option<Identity>, String> {
    if let Some(identity) = from_environment()? {
        return Ok(Some(identity));
    }
    read_file(&identity_path())
}

/// Creates and stores an identity, for an account that has none anywhere.
pub fn create() -> Result<Identity, String> {
    let identity = Identity::generate();
    stage(&identity)?.activate()?;
    Ok(identity)
}

/// Whether `ENVBYTE_IDENTITY_KEY` supplies the key, in which case the file on
/// disk is not used.
pub fn supplied_by_environment() -> bool {
    std::env::var_os(IDENTITY_ENV).is_some()
}

fn read_file(path: &Path) -> Result<Option<Identity>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?,
    );
    let stored: StoredIdentity = serde_json::from_str(&raw)
        .map_err(|e| format!("Corrupt identity file {}: {e}", path.display()))?;
    if stored.version != 1 || stored.algorithm != "X25519" {
        return Err(format!(
            "Unsupported identity format in {}. This CLI understands version 1 X25519 keys.",
            path.display()
        ));
    }
    decode_identity(&stored.secret_key).map(Some)
}

/// Reads an identity supplied through the environment, for CI runners that
/// hold the key in a secret store rather than on disk.
fn from_environment() -> Result<Option<Identity>, String> {
    match std::env::var(IDENTITY_ENV) {
        Ok(value) if value.trim().is_empty() => Err(format!("{IDENTITY_ENV} is set but empty.")),
        Ok(value) => Ok(Some(decode_identity(value.trim())?)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(e) => Err(format!("Could not read {IDENTITY_ENV}: {e}")),
    }
}

fn decode_identity(encoded: &str) -> Result<Identity, String> {
    let mut raw = Zeroizing::new(
        BASE64
            .decode(encoded)
            .map_err(|e| format!("Identity key is not valid base64: {e}"))?,
    );
    if raw.len() != 32 {
        return Err("Identity key must decode to exactly 32 bytes.".to_string());
    }
    let mut bytes = [0_u8; 32];
    bytes.copy_from_slice(&raw);
    raw.zeroize();
    let secret = StaticSecret::from(bytes);
    bytes.zeroize();
    Ok(Identity { secret })
}

/// Reads a key printed by `envbyte identity export`.
pub fn parse_secret(encoded: &str) -> Result<Identity, String> {
    decode_identity(encoded.trim())
}

/// A key that is safely on disk but not in use yet.
///
/// Replacing a key takes two steps, storing it here and publishing it, and
/// either can fail. Writing it first means a published key always exists on
/// disk; switching over last means a refused one never displaces the old key.
#[must_use]
pub struct StagedIdentity {
    staged: PathBuf,
    destination: PathBuf,
}

pub fn stage(identity: &Identity) -> Result<StagedIdentity, String> {
    stage_at(identity, identity_path())
}

fn stage_at(identity: &Identity, destination: PathBuf) -> Result<StagedIdentity, String> {
    let stored = StoredIdentity {
        version: 1,
        algorithm: "X25519".to_string(),
        secret_key: BASE64.encode(identity.secret.to_bytes()),
        public_key: identity.public_key_base64(),
        created_at: chrono::Utc::now(),
    };
    let raw = Zeroizing::new(
        serde_json::to_string_pretty(&stored)
            .map_err(|e| format!("Could not serialize identity: {e}"))?,
    );
    let staged = with_suffix(&destination, "new");
    // Left by a run that was cut off, possibly after publishing it.
    if staged.exists() {
        std::fs::rename(&staged, aside(&destination))
            .map_err(|e| format!("Could not move {} aside: {e}", staged.display()))?;
    }
    secure_atomic_write(&staged, raw.as_bytes())?;
    Ok(StagedIdentity {
        staged,
        destination,
    })
}

impl StagedIdentity {
    /// Makes this the device's key. A key already there is moved aside, never
    /// destroyed: projects may still be sealed to it, and there may be no
    /// other copy. Returns where it went.
    pub fn activate(self) -> Result<Option<PathBuf>, String> {
        let mut set_aside = None;
        if self.destination.exists() {
            let backup = aside(&self.destination);
            std::fs::rename(&self.destination, &backup).map_err(|e| {
                format!(
                    "Could not move the previous key out of the way: {e}. The new one is in {}.",
                    self.staged.display()
                )
            })?;
            set_aside = Some(backup);
        }
        std::fs::rename(&self.staged, &self.destination).map_err(|e| {
            format!(
                "Could not put the new key in place: {e}. It is in {}.",
                self.staged.display()
            )
        })?;
        Ok(set_aside)
    }

    /// Drops a key that was never published.
    pub fn discard(self) {
        let _ = std::fs::remove_file(&self.staged);
    }
}

/// A name for a key that is no longer in use.
fn aside(path: &Path) -> PathBuf {
    let time = chrono::Utc::now().format("%Y%m%d-%H%M%S%3f");
    with_suffix(path, &format!("old-{time}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// Exports the secret half, for copying an identity to another machine or into
/// a CI secret store. Callers must treat the result as a credential.
pub fn export_secret(identity: &Identity) -> Zeroizing<String> {
    Zeroizing::new(BASE64.encode(identity.secret.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// People compare these by eye, so the server and every version of the CLI
    /// must show the same key the same way. The server has the same test.
    #[test]
    fn a_fingerprint_never_changes_its_form() {
        let key = BASE64.encode([7u8; 32]);
        assert_eq!(fingerprint_of(&key).unwrap(), "4bb0-6f8e-4e3a-7715");
    }

    #[test]
    fn round_trips_through_its_encoded_form() {
        let identity = Identity::generate();
        let encoded = export_secret(&identity);
        let restored = decode_identity(&encoded).unwrap();
        assert_eq!(
            identity.public_key().as_bytes(),
            restored.public_key().as_bytes()
        );
    }

    fn scratch() -> PathBuf {
        let directory = std::env::temp_dir().join(format!("envbyte-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    #[test]
    fn a_replaced_key_is_kept_beside_the_new_one() {
        let directory = scratch();
        let path = directory.join("identity");
        let first = Identity::generate();
        assert_eq!(
            stage_at(&first, path.clone()).unwrap().activate().unwrap(),
            None
        );

        let second = Identity::generate();
        let backup = stage_at(&second, path.clone())
            .unwrap()
            .activate()
            .unwrap()
            .expect("the first key is set aside");
        let public = |path: &Path| read_file(path).unwrap().unwrap().public_key_base64();
        assert_eq!(public(&path), second.public_key_base64());
        assert_eq!(public(&backup), first.public_key_base64());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_refused_replacement_leaves_the_old_key_in_use() {
        let directory = scratch();
        let path = directory.join("identity");
        let original = Identity::generate();
        stage_at(&original, path.clone())
            .unwrap()
            .activate()
            .unwrap();
        stage_at(&Identity::generate(), path.clone())
            .unwrap()
            .discard();
        assert_eq!(
            read_file(&path).unwrap().unwrap().public_key_base64(),
            original.public_key_base64()
        );
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_missing_key_is_reported_not_created() {
        let directory = scratch();
        let path = directory.join("identity");
        assert!(read_file(&path).unwrap().is_none());
        assert!(!path.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_keys_of_the_wrong_length() {
        assert!(decode_identity(&BASE64.encode([1_u8; 16])).is_err());
        assert!(decode_identity("not base64!!").is_err());
    }

    #[test]
    fn fingerprints_are_stable_readable_and_distinct() {
        let first = Identity::generate();
        let second = Identity::generate();
        assert_eq!(first.fingerprint(), first.fingerprint());
        assert_ne!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.fingerprint().len(), 19); // 4 groups of 4 plus 3 dashes
    }

    #[test]
    fn generated_identities_differ() {
        let first = Identity::generate();
        let second = Identity::generate();
        assert_ne!(
            first.public_key().as_bytes(),
            second.public_key().as_bytes()
        );
    }
}

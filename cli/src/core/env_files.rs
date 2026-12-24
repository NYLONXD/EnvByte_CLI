//! Finding, reading, validating and writing the `.env*` files in the current directory.

use crate::core::text::printable;

pub const MAX_ENV_FILE_SIZE: u64 = 5 * 1024 * 1024;

/// The largest file that can be pushed. An encrypted file is nearly twice the
/// size of the original, and the server accepts up to 2 MiB of it.
const MAX_PUSH_SIZE: usize = 1_000_000;

/// Returns the path to the .env file in the current directory.
pub fn env_file_path() -> std::path::PathBuf {
    std::path::Path::new(".env").to_path_buf()
}

/// Reads the raw contents of the local .env file.
pub fn read_env_file() -> Result<String, String> {
    let path = env_file_path();
    if !path.exists() {
        return Err("No .env file found in the current directory.".to_string());
    }
    ensure_file_size(&path)?;
    std::fs::read_to_string(&path).map_err(|e| format!("Could not read .env: {}", e))
}

/// Writes content to the local .env file.
/// Validates and writes an environment filename without allowing path traversal.
pub fn write_named_env_file(filename: &str, content: &str) -> Result<(), String> {
    validate_env_filename(filename)?;
    if content.len() as u64 > MAX_ENV_FILE_SIZE {
        return Err(format!(
            "Refusing to write an environment file larger than {} MiB.",
            MAX_ENV_FILE_SIZE / 1024 / 1024
        ));
    }
    crate::core::workspace::paths::secure_atomic_write(
        std::path::Path::new(filename),
        content.as_bytes(),
    )
    .map_err(|e| format!("Could not write {filename}: {e}"))
}

/// Refuses names that are not safe to read or write here.
///
/// The name of a pulled file was chosen by whoever pushed it. It must not
/// reach another folder, replace Envbyte's own `.envbyte` files, or contain
/// what a terminal or Windows reads as more than a name.
pub fn validate_env_filename(filename: &str) -> Result<(), String> {
    let path = std::path::Path::new(filename);
    if !filename.starts_with(".env")
        || is_own_file(filename)
        || !filename
            .bytes()
            .all(|byte| (b' '..=b'~').contains(&byte) && !b"<>:\"/\\|?*".contains(&byte))
        || filename.ends_with(['.', ' '])
        || path.is_absolute()
        || path.components().count() != 1
    {
        return Err(format!(
            "Unsafe environment filename: {}",
            printable(filename)
        ));
    }
    Ok(())
}

/// Whether a name is plainly an environment file: `.env`, or `.env` with a
/// suffix, such as `.env.local`, `.env-staging` or `.env_test`. The server
/// accepts new files under these names only.
fn is_plain_env_name(filename: &str) -> bool {
    filename.strip_prefix(".env").is_some_and(|suffix| {
        suffix.is_empty()
            || suffix.len() > 1
                && suffix.starts_with(['.', '-', '_'])
                && !suffix.ends_with('.')
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
    })
}

/// `.envbyte` and `.envbyte-logs`, in any case: on Windows and macOS those
/// are the same files.
fn is_own_file(filename: &str) -> bool {
    filename.to_ascii_lowercase().starts_with(".envbyte")
}

pub fn ensure_pushable_size(filename: &str, content: &str) -> Result<(), String> {
    if content.len() > MAX_PUSH_SIZE {
        return Err(format!(
            "{filename} is too large to push ({} bytes). The limit is {MAX_PUSH_SIZE} bytes, \
             1 MB.",
            content.len()
        ));
    }
    Ok(())
}

pub fn ensure_file_size(path: &std::path::Path) -> Result<(), String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("Could not inspect {}: {e}", path.display()))?
        .len();
    if size > MAX_ENV_FILE_SIZE {
        return Err(format!(
            "{} is larger than the {} MiB safety limit.",
            path.display(),
            MAX_ENV_FILE_SIZE / 1024 / 1024
        ));
    }
    Ok(())
}

/// Scans the current directory for environment files (e.g. `.env`,
/// `.env.local`, `.env.production`). Returns a sorted list of file paths.
pub fn scan_env_files() -> Vec<std::path::PathBuf> {
    let mut results = Vec::new();
    if let Ok(entries) = std::fs::read_dir(".") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let is_regular_file = entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false);
            if is_plain_env_name(&name_str) && is_regular_file {
                results.push(entry.path());
            }
        }
    }
    results.sort();
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_safe_env_filenames() {
        for name in [".env", ".env.local", ".env-production", ".env_ci"] {
            assert!(validate_env_filename(name).is_ok(), "refused {name}");
            assert!(is_plain_env_name(name), "not offered: {name}");
        }
        // Still readable for teams that have them stored, but not offered.
        for name in [".envrc", ".env.old copy"] {
            assert!(validate_env_filename(name).is_ok(), "refused {name}");
            assert!(!is_plain_env_name(name), "offered: {name}");
        }
    }

    #[test]
    fn rejects_paths_and_unrelated_files() {
        for name in [
            "../.env",
            ".env/secret",
            ".env\\secret",
            "/tmp/.env",
            "secrets.txt",
            ".env.",
            ".env.local ",
            ".env:stream",
            ".env.\u{1b}[2K",
            ".env.\u{202e}cod",
        ] {
            assert!(validate_env_filename(name).is_err(), "accepted {name:?}");
            assert!(!is_plain_env_name(name), "offered: {name:?}");
        }
    }

    #[test]
    fn a_pull_can_never_replace_envbytes_own_files() {
        for name in [".envbyte", ".envbyte-logs", ".envByte", ".envBYTE-logs"] {
            assert!(validate_env_filename(name).is_err(), "accepted {name}");
            assert!(!is_plain_env_name(name), "offered: {name}");
        }
    }

    #[test]
    fn the_largest_push_fits_what_the_server_accepts() {
        use crate::core::crypto::{envelope, generate_data_key};
        let largest = "a".repeat(MAX_PUSH_SIZE);
        assert!(ensure_pushable_size(".env", &largest).is_ok());
        assert!(ensure_pushable_size(".env", &format!("{largest}a")).is_err());
        let encrypted = envelope::encrypt(&largest, &generate_data_key(), i32::MAX).unwrap();
        assert!(encrypted.data.len() <= 2 * 1024 * 1024);
    }
}

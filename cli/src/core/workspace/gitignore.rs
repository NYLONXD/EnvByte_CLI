//! Keeping secrets out of git.

use std::path::Path;

/// Everything Envbyte must keep out of version control.
const REQUIRED: [&str; 5] = [
    ".envbyte",
    ".envbyte-logs",
    ".env",
    ".env.*",
    "!.env.example",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Updated {
    /// Entries were missing and have been added.
    pub added: bool,
    /// The file was UTF-16, which git cannot read, and is UTF-8 now.
    pub converted: bool,
}

/// Adds whatever is missing to a `.gitignore`, keeping every line already
/// there. A file that cannot be read is an error, never an empty file: that
/// mistake used to replace the whole of it.
pub fn protect(path: &Path) -> Result<Updated, String> {
    let original = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("Could not read .gitignore: {error}")),
    };
    // Windows PowerShell 5 writes UTF-16 when output is redirected to a file.
    // Git skips such a file without a word, so the secrets it lists would be
    // committed.
    let decoded = decode_utf16(&original);
    let converted = decoded.is_some();
    let mut contents = decoded.unwrap_or(original);

    let mut added = false;
    for entry in REQUIRED {
        let present = contents
            .split(|byte| *byte == b'\n')
            .any(|line| line.trim_ascii() == entry.as_bytes());
        if !present {
            if contents.last().is_some_and(|byte| *byte != b'\n') {
                contents.push(b'\n');
            }
            contents.extend_from_slice(entry.as_bytes());
            contents.push(b'\n');
            added = true;
        }
    }
    if added || converted {
        std::fs::write(path, contents).map_err(|e| format!("Could not update .gitignore: {e}"))?;
    }
    Ok(Updated { added, converted })
}

/// The UTF-8 form of a file that starts with a UTF-16 byte-order mark.
fn decode_utf16(bytes: &[u8]) -> Option<Vec<u8>> {
    let (little_endian, body) = match bytes {
        [0xFF, 0xFE, body @ ..] => (true, body),
        [0xFE, 0xFF, body @ ..] => (false, body),
        _ => return None,
    };
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| {
            let pair = [pair[0], pair[1]];
            if little_endian {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        })
        .collect();
    String::from_utf16(&units).ok().map(String::into_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `protect` on a file with these contents and returns the result.
    fn protected(contents: Option<&[u8]>) -> (Updated, Vec<u8>) {
        let path = std::env::temp_dir().join(format!("envbyte-test-{}", uuid::Uuid::new_v4()));
        if let Some(contents) = contents {
            std::fs::write(&path, contents).unwrap();
        }
        let updated = protect(&path).unwrap();
        let written = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        (updated, written)
    }

    fn utf16_le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }

    #[test]
    fn creates_a_missing_file() {
        let (updated, written) = protected(None);
        assert!(updated.added && !updated.converted);
        assert_eq!(
            String::from_utf8(written).unwrap(),
            ".envbyte\n.envbyte-logs\n.env\n.env.*\n!.env.example\n"
        );
    }

    #[test]
    fn keeps_every_existing_line() {
        let (_, written) = protected(Some(b"node_modules/\r\n.env\r\nsecrets.json"));
        let text = String::from_utf8(written).unwrap();
        assert!(
            text.starts_with("node_modules/\r\n.env\r\nsecrets.json\n"),
            "{text:?}"
        );
        assert_eq!(text.matches(".env\r\n").count(), 1);
        assert!(text.contains(".envbyte-logs\n"));
    }

    #[test]
    fn a_utf16_file_is_converted_rather_than_wiped() {
        let (updated, written) = protected(Some(&utf16_le("node_modules/\r\n*.pem\r\n")));
        assert!(updated.added && updated.converted);
        let text = String::from_utf8(written).unwrap();
        assert!(text.starts_with("node_modules/\r\n*.pem\r\n"), "{text:?}");
        assert!(text.contains("\n.env\n"), "{text:?}");
    }

    #[test]
    fn a_file_in_another_encoding_keeps_its_bytes() {
        let latin1 = b"# caf\xe9\n*.key\n";
        let (_, written) = protected(Some(latin1));
        assert!(written.starts_with(latin1));
    }

    #[test]
    fn running_twice_changes_nothing() {
        let (_, once) = protected(Some(b"target/\n"));
        let (updated, twice) = protected(Some(&once));
        assert_eq!(once, twice);
        assert!(!updated.added && !updated.converted);
    }
}

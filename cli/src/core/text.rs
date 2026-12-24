//! Making text that other people wrote safe to print.

/// Replaces the characters that can change what a terminal shows.
///
/// Commit messages, filenames, account names and server errors all come from
/// somewhere else. Printed as they are, an escape sequence in one could erase
/// a line of the audit log, or draw a prompt that is not ours.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '\n' | '\r' | '\t' => ' ',
            // Direction overrides reorder the text around them. Zero-width
            // joiners are left alone: Hindi and emoji are spelled with them.
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}' => {
                char::REPLACEMENT_CHARACTER
            }
            other if other.is_control() => char::REPLACEMENT_CHARACTER,
            other => other,
        })
        .collect()
}

/// The first characters of an ID, which is how IDs are shown.
pub fn short_id(id: &str) -> String {
    printable(id).chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_ids_of_any_length() {
        assert_eq!(short_id("11111111-1111-4111"), "11111111");
        assert_eq!(short_id("abc"), "abc");
        assert_eq!(
            short_id("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}"),
            "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}"
        );
    }

    #[test]
    fn disarms_escape_sequences_and_fake_lines() {
        let hostile = "ok\u{1b}[2K\u{1b}[1A\nroot  owner\u{202e}txt\u{7}\u{9b}31m";
        let shown = printable(hostile);
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(!shown.contains('\u{202e}'), "{shown:?}");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for text in ["rotate DB password", "नमस्ते दुनिया", "क्‍ष", "👩‍💻 fix", "naïve"]
        {
            assert_eq!(printable(text), text);
        }
    }
}

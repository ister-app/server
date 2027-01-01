//! How client-supplied text is read: what counts as blank, what is trimmed, and how it is made
//! safe inside a LIKE pattern.

/// Only white space, or nothing. The no-break spaces are text, the four ASCII separators
/// (FS, GS, RS, US) are white space.
pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(|c| match c {
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => false,
        '\u{001C}'..='\u{001F}' => true,
        _ => c.is_whitespace(),
    })
}

/// Without the leading and trailing characters up to and including the space.
pub(crate) fn trim_ascii_control(text: &str) -> &str {
    text.trim_matches(|c: char| c <= ' ')
}

/// The text as a literal inside a LIKE pattern whose escape character is the backslash.
pub(crate) fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_is_white_space_only() {
        assert!(is_blank(""));
        assert!(is_blank(" \t\n"));
        assert!(!is_blank(" a "));
        assert!(!is_blank("\u{00A0}"));
    }

    #[test]
    fn like_wildcards_are_escaped() {
        assert_eq!(escape_like("50%_a\\b"), "50\\%\\_a\\\\b");
        assert_eq!(trim_ascii_control(" \t7\n"), "7");
    }
}

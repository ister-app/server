//! Text rules the stored data was written under, kept so that a name resolves to the same row.

/// What the Java server's `Character.isWhitespace` accepts: the Unicode space separators
/// without the non-breaking ones, plus the ASCII control separators.
pub(crate) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}' | ' ' | '\u{1680}'
            | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{205F}' | '\u{3000}'
    )
}

pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(is_whitespace)
}

/// Person identity: two spellings of one name resolve to one person row. "ABBA" and "Abba" are
/// the same artist, and so are "Alice DeeJay" and "ALICE  DEEJAY".
///
/// Mirrors the generated column `person_entity.name_normalized`
/// (`lower(btrim(regexp_replace(name, '\s+', ' ', 'g')))`).
pub fn normalize_person_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut in_run = false;
    for c in strip(name).chars() {
        // Runs of ASCII whitespace collapse; other spaces are kept as they are.
        if matches!(c, ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r') {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            in_run = false;
            out.push(c);
        }
    }
    out.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_name_normalize_alike() {
        assert_eq!(normalize_person_name("ABBA"), "abba");
        assert_eq!(normalize_person_name("  ALICE \t DEEJAY "), "alice deejay");
        assert_eq!(normalize_person_name("Alice DeeJay"), "alice deejay");
    }

    #[test]
    fn a_non_breaking_space_is_not_whitespace() {
        assert!(!is_whitespace('\u{00A0}'));
        assert!(is_blank(" \t\u{2003}"));
        assert_eq!(strip("\u{3000} a b \n"), "a b");
    }
}

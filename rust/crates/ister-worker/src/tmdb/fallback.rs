//! What to do when TMDB has no translation, and small rules shared by the detail mappings.
//!
//! TMDB has no "untranslated" signal: asked for a language it has no translation in, the
//! details simply echo the original title (a Japanese anime title for a Dutch request) with an
//! empty overview. That case is detected here so the English texts can be taken instead for
//! the requested language's row.

use crate::language;

pub const FALLBACK_LANGUAGE: &str = "en";

/// True when the localized title is just the original title echoed back for a language that
/// is neither the original nor the fallback language: there is no translation to keep.
pub fn needs_fallback(
    requested_language: Option<&str>,
    title: Option<&str>,
    original_title: Option<&str>,
    original_language: Option<&str>,
) -> bool {
    let (Some(requested_language), Some(title), Some(original_title)) = (requested_language, title, original_title)
    else {
        return false;
    };
    let requested = language::primary_subtag(requested_language);
    if requested.is_empty() || requested.eq_ignore_ascii_case(FALLBACK_LANGUAGE) {
        return false;
    }
    if original_language
        .is_some_and(|original| original.eq_ignore_ascii_case(&requested) || original.eq_ignore_ascii_case(FALLBACK_LANGUAGE))
    {
        // The echoed original already is the requested-language or the English title.
        return false;
    }
    title == original_title
}

/// The localized text, or the fallback when the localized one is missing or blank.
pub fn pick(localized: Option<String>, fallback: Option<String>) -> Option<String> {
    match localized {
        Some(text) if !text.trim().is_empty() => Some(text),
        _ => fallback,
    }
}

/// Joins the non-blank names of a TMDB list ("Action, Drama"); `None` when nothing remains.
pub(crate) fn join_non_blank<'a>(names: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    let joined = names.into_iter().flatten().filter(|name| !name.trim().is_empty()).collect::<Vec<_>>().join(", ");
    (!joined.is_empty()).then_some(joined)
}

pub(crate) fn blank_to_none(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|value| !value.is_empty()).map(str::to_string)
}

/// TMDB reports "no votes" and "no runtime" as 0; that is stored as unknown.
pub(crate) fn positive_or_none(value: Option<i32>) -> Option<i32> {
    value.filter(|value| *value > 0)
}

/// An average over zero votes says nothing.
pub(crate) fn with_votes<T>(vote_count: Option<i32>, vote_average: Option<T>) -> Option<T> {
    positive_or_none(vote_count).and(vote_average)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untranslated_title_for_another_language_needs_fallback() {
        assert!(needs_fallback(Some("nl"), Some("デスノート"), Some("デスノート"), Some("ja")));
        assert!(needs_fallback(Some("nl-NL"), Some("デスノート"), Some("デスノート"), Some("ja")));
    }

    #[test]
    fn translated_title_keeps_its_language() {
        assert!(!needs_fallback(Some("nl"), Some("Dodenboek"), Some("デスノート"), Some("ja")));
    }

    #[test]
    fn english_and_the_original_language_never_fall_back() {
        assert!(!needs_fallback(Some("en"), Some("Death Note"), Some("デスノート"), Some("ja")));
        assert!(!needs_fallback(Some("nl"), Some("Flikken"), Some("Flikken"), Some("nl")));
        assert!(!needs_fallback(Some("nl"), Some("Show"), Some("Show"), Some("en")));
    }

    #[test]
    fn missing_values_never_fall_back() {
        assert!(!needs_fallback(None, Some("a"), Some("a"), Some("ja")));
        assert!(!needs_fallback(Some("nl"), None, Some("a"), Some("ja")));
        assert!(!needs_fallback(Some("nl"), Some("a"), None, Some("ja")));
        assert!(!needs_fallback(Some(""), Some("a"), Some("a"), Some("ja")));
    }

    #[test]
    fn pick_prefers_the_localized_text_unless_blank() {
        let english = || Some("english".to_string());
        assert_eq!(pick(Some("lokaal".into()), english()).as_deref(), Some("lokaal"));
        assert_eq!(pick(Some("  ".into()), english()).as_deref(), Some("english"));
        assert_eq!(pick(None, english()).as_deref(), Some("english"));
    }

    #[test]
    fn the_field_rules_drop_what_says_nothing() {
        assert_eq!(join_non_blank([Some("Action"), None, Some(" "), Some("Drama")]).as_deref(), Some("Action, Drama"));
        assert_eq!(join_non_blank([Some(""), None]), None);
        assert_eq!(blank_to_none(Some("  x ")).as_deref(), Some("x"));
        assert_eq!(blank_to_none(Some("  ")), None);
        assert_eq!(positive_or_none(Some(0)), None);
        assert_eq!(positive_or_none(Some(45)), Some(45));
        assert_eq!(with_votes(Some(0), Some(7.5)), None);
        assert_eq!(with_votes(None, Some(7.5)), None);
        assert_eq!(with_votes(Some(3), Some(7.5)), Some(7.5));
    }
}

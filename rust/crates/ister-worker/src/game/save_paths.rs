//! Where a game keeps its saves, as the `save_paths` and `manifest_save_paths` columns of a
//! game hold it: a JSON array of `{"path": "<winAppData>/Game/Saves", "os": "windows"}`.
//!
//! A path uses the placeholders of the Ludusavi manifest (`<base>`, `<home>`, `<winAppData>`,
//! `<winLocalAppData>`, `<winDocuments>`, `<xdgData>`, `<xdgConfig>`, `<storeUserId>`, ...),
//! which the client expands on its own machine.

use serde::Deserialize;

/// One save location; `os` is `windows`, `linux`, `mac` or absent for any.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavePath {
    pub path: String,
    #[serde(default)]
    pub os: Option<String>,
}

impl SavePath {
    pub fn new(path: impl Into<String>, os: Option<&str>) -> Self {
        Self { path: path.into(), os: os.map(str::to_string) }
    }
}

/// The column value for a list of save locations. Every node of a cluster writes the same
/// bytes for the same list, so a comparison of the stored text tells whether anything changed.
pub fn to_json(paths: &[SavePath]) -> String {
    let mut json = String::from("[");
    for (index, save_path) in paths.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"path\":");
        write_string(&mut json, &save_path.path);
        json.push_str(",\"os\":");
        match &save_path.os {
            Some(os) => write_string(&mut json, os),
            None => json.push_str("null"),
        }
        json.push('}');
    }
    json.push(']');
    json
}

/// Reads a stored column. Nothing, blank or unreadable text gives an empty list: a damaged
/// column must not fail the request that only wanted to show the game.
pub fn from_json(json: Option<&str>) -> Vec<SavePath> {
    let Some(json) = json.filter(|json| !json.trim().is_empty()) else {
        return Vec::new();
    };
    // Only the first value counts; whatever follows it is not looked at.
    match serde_json::Deserializer::from_str(json).into_iter::<Option<Vec<SavePath>>>().next() {
        Some(Ok(Some(paths))) => paths,
        _ => Vec::new(),
    }
}

/// A JSON string with only what must be escaped escaped, control characters as `\u00XX` in
/// upper case.
fn write_string(json: &mut String, value: &str) {
    json.push('"');
    for c in value.chars() {
        match c {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            '\u{08}' => json.push_str("\\b"),
            '\t' => json.push_str("\\t"),
            '\n' => json.push_str("\\n"),
            '\u{0C}' => json.push_str("\\f"),
            '\r' => json.push_str("\\r"),
            c if c < ' ' => json.push_str(&format!("\\u{:04X}", c as u32)),
            c => json.push(c),
        }
    }
    json.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_path_then_os_and_a_null_for_any_os() {
        assert_eq!(to_json(&[]), "[]");
        assert_eq!(
            to_json(&[SavePath::new("<winAppData>/Game/Saves", Some("windows")), SavePath::new("<base>/saves", None)]),
            r#"[{"path":"<winAppData>/Game/Saves","os":"windows"},{"path":"<base>/saves","os":null}]"#
        );
    }

    #[test]
    fn escapes_only_what_json_demands() {
        assert_eq!(
            to_json(&[SavePath::new("C:\\Saves/\"Pokémon\"\n\u{1f}", None)]),
            "[{\"path\":\"C:\\\\Saves/\\\"Pokémon\\\"\\n\\u001F\",\"os\":null}]"
        );
    }

    #[test]
    fn reads_back_what_it_wrote() {
        let paths = vec![
            SavePath::new("<winAppData>/StardewValley/Saves", Some("windows")),
            SavePath::new("C:\\Saves/\"Pokémon\"\n\u{1f}", None),
        ];
        assert_eq!(from_json(Some(&to_json(&paths))), paths);
        assert_eq!(from_json(Some(r#"[{"path":"<base>/x"}]"#)), vec![SavePath::new("<base>/x", None)]);
    }

    #[test]
    fn nothing_blank_and_invalid_are_an_empty_list() {
        assert_eq!(from_json(None), vec![]);
        assert_eq!(from_json(Some("")), vec![]);
        assert_eq!(from_json(Some("   ")), vec![]);
        assert_eq!(from_json(Some("null")), vec![]);
        assert_eq!(from_json(Some("not json")), vec![]);
        assert_eq!(from_json(Some("{\"path\":\"x\"}")), vec![]);
        assert_eq!(from_json(Some(r#"[{"path":"x","os":null,"store":"steam"}]"#)), vec![]);
    }
}

//! A minimal parser for Valve's text KeyValues format ("VDF"), enough for Steam's
//! `appmanifest_<appid>.acf` and `libraryfolders.vdf`:
//!
//! ```text
//!   "AppState"
//!   {
//!       "appid"      "12345"
//!       "name"       "Some Game"
//!       "UserConfig" { "language" "english" }
//!   }
//! ```
//!
//! Values are strings or nested maps; keys keep their case. Backslash escapes (`\" \\ \n \t`)
//! inside quoted strings are decoded, `//` line comments are skipped, and unquoted tokens are
//! accepted too. Lookups are case-insensitive because Steam itself is.

use crate::text;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VdfError {
    #[error("Unterminated block in VDF document")]
    UnterminatedBlock,
    #[error("Unexpected '}}' at {0}")]
    UnexpectedClose(usize),
    #[error("Unexpected end of VDF document")]
    UnexpectedEnd,
    #[error("Unterminated string in VDF document")]
    UnterminatedString,
    #[error("Unexpected character '{0}' at {1}")]
    UnexpectedCharacter(char, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VdfValue {
    Text(String),
    Map(VdfMap),
}

/// Key → value in document order; a key that comes twice keeps its first place and its last value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VdfMap {
    entries: Vec<(String, VdfValue)>,
}

impl VdfMap {
    fn put(&mut self, key: String, value: VdfValue) {
        match self.entries.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key, value)),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &VdfValue)> {
        self.entries.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// The value under exactly this key (case-sensitive).
    pub fn get(&self, key: &str) -> Option<&VdfValue> {
        self.entries.iter().find(|(known, _)| known == key).map(|(_, value)| value)
    }

    /// The nested map under the first top-level key ("AppState", "libraryfolders"), or the map itself.
    pub fn body(&self) -> &VdfMap {
        match self.entries.as_slice() {
            [(_, VdfValue::Map(nested))] => nested,
            _ => self,
        }
    }

    /// A string value by case-insensitive key.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.entries.iter().find_map(|(known, value)| match value {
            VdfValue::Text(text) if text::eq_ignore_case(known, key) => Some(text.as_str()),
            _ => None,
        })
    }

    pub fn number(&self, key: &str) -> Option<i64> {
        text::strip(self.string(key)?).parse().ok()
    }

    /// A nested map by case-insensitive key.
    pub fn map(&self, key: &str) -> Option<&VdfMap> {
        self.entries.iter().find_map(|(known, value)| match value {
            VdfValue::Map(map) if text::eq_ignore_case(known, key) => Some(map),
            _ => None,
        })
    }
}

/// Parses a whole document into its (usually single) top-level key → value map.
pub fn parse(document: &str) -> Result<VdfMap, VdfError> {
    let mut parser = Parser { chars: document.chars().collect(), pos: 0 };
    let mut root = VdfMap::default();
    parser.read_pairs(&mut root, false)?;
    Ok(root)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn read_pairs(&mut self, into: &mut VdfMap, nested: bool) -> Result<(), VdfError> {
        loop {
            self.skip_whitespace_and_comments();
            let Some(c) = self.peek() else {
                return if nested { Err(VdfError::UnterminatedBlock) } else { Ok(()) };
            };
            if c == '}' {
                self.pos += 1;
                return if nested { Ok(()) } else { Err(VdfError::UnexpectedClose(self.pos)) };
            }
            let key = self.read_token()?;
            self.skip_whitespace_and_comments();
            if self.peek() == Some('{') {
                self.pos += 1;
                let mut child = VdfMap::default();
                self.read_pairs(&mut child, true)?;
                into.put(key, VdfValue::Map(child));
            } else {
                let value = self.read_token()?;
                into.put(key, VdfValue::Text(value));
            }
        }
    }

    fn read_token(&mut self) -> Result<String, VdfError> {
        let Some(first) = self.peek() else {
            return Err(VdfError::UnexpectedEnd);
        };
        if first == '"' {
            self.pos += 1;
            let mut out = String::new();
            while let Some(c) = self.peek() {
                self.pos += 1;
                if c == '"' {
                    return Ok(out);
                }
                match self.peek() {
                    Some(escaped) if c == '\\' => {
                        self.pos += 1;
                        out.push(match escaped {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                    }
                    _ => out.push(c),
                }
            }
            return Err(VdfError::UnterminatedString);
        }
        let start = self.pos;
        while let Some(c) = self.peek() {
            if text::is_whitespace(c) || matches!(c, '{' | '}' | '"') {
                break;
            }
            self.pos += 1;
        }
        if start == self.pos {
            return Err(VdfError::UnexpectedCharacter(first, self.pos));
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn skip_whitespace_and_comments(&mut self) {
        while let Some(c) = self.peek() {
            if text::is_whitespace(c) || c == '\u{FEFF}' {
                self.pos += 1;
            } else if c == '/' && self.chars.get(self.pos + 1) == Some(&'/') {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.pos += 1;
                }
            } else {
                return;
            }
        }
    }
}

//! String handling with the exact edges the path grammar was written against: which characters
//! count as blank, and what a split leaves behind. A directory name that differs by one
//! stripped character is another artist to every node that looks it up.

/// Blank the way the grammar's "strip" means it: Unicode space separators except the
/// non-breaking ones, the ASCII controls used as separators, and line/paragraph separators.
pub(crate) fn is_whitespace(c: char) -> bool {
    match c {
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => false,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}' => true,
        '\u{2028}' | '\u{2029}' => true,
        // Zs
        ' ' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{205F}' | '\u{3000}' => true,
        _ => false,
    }
}

/// Strips blanks ([`is_whitespace`]) from both ends.
pub(crate) fn strip(s: &str) -> &str {
    s.trim_matches(is_whitespace)
}

/// Strips everything up to and including the space character (all ASCII controls) from both ends.
pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

pub(crate) fn is_blank(s: &str) -> bool {
    s.chars().all(is_whitespace)
}

/// Splits on a literal separator and drops trailing empty parts, so `"a/b/"` is two parts and
/// `""` is one (the empty string itself).
pub(crate) fn split_dropping_trailing_empty<'a>(s: &'a str, separator: &str) -> Vec<&'a str> {
    let mut parts: Vec<&str> = s.split(separator).collect();
    while parts.len() > 1 && parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    parts
}

/// Case-insensitive equality of two names.
pub(crate) fn eq_ignore_case(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase() || a.to_uppercase() == b.to_uppercase()
}

/// The part after the last dot, or "" without one.
pub(crate) fn extension(file_name: &str) -> &str {
    file_name.rfind('.').map_or("", |dot| &file_name[dot + 1..])
}

/// The part before the last dot, or all of it without one.
pub(crate) fn without_extension(file_name: &str) -> &str {
    file_name.rfind('.').map_or(file_name, |dot| &file_name[..dot])
}

/// Whether the last segment of a path looks like a file name: it has a dot, and not as its first
/// character. Only a guess: "R.E.M." and "J.K. Rowling" are directories.
pub(crate) fn last_segment_has_extension(path: &str) -> bool {
    let name = path.rfind('/').map_or(path, |slash| &path[slash + 1..]);
    name.contains('.') && !name.starts_with('.')
}

/// An ASCII blank as the patterns of the grammar mean it.
pub(crate) const WS: &str = r"[ \t\n\x0B\x0C\r]";

/// A decimal number ("12", "1.5", "-3e2"), blanks around it ignored. Words that some parsers
/// read as numbers ("nan", "inf") are not numbers here.
pub(crate) fn parse_double(value: &str) -> Option<f64> {
    let value = trim(value);
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) {
        return None;
    }
    value.parse().ok()
}

/// Decodes the bytes of an XML or text file: UTF-8 (with or without a byte order mark), UTF-16
/// with one, or a single-byte Western encoding when the XML declaration names it.
pub(crate) fn decode_xml(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, u16::from_be_bytes);
    }
    match declared_encoding(bytes).as_deref() {
        Some("iso-8859-1" | "latin1" | "iso_8859-1" | "us-ascii") => Some(bytes.iter().map(|b| char::from(*b)).collect()),
        Some("windows-1252" | "cp1252") => Some(bytes.iter().map(|b| windows_1252(*b)).collect()),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]])).collect();
    String::from_utf16(&units).ok()
}

/// The `encoding="..."` of an XML declaration at the very start, lower-cased.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(200)];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let end = head.windows(2).position(|pair| pair == b"?>")?;
    let declaration = std::str::from_utf8(&head[..end]).ok()?;
    let after = &declaration[declaration.find("encoding")? + "encoding".len()..];
    let after = after.trim_start().strip_prefix('=')?.trim_start();
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let value = &after[1..];
    Some(value[..value.find(quote)?].to_ascii_lowercase())
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{02C6}',
        '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}', '\u{017D}', '\u{8F}', '\u{90}', '\u{2018}',
        '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}',
        '\u{203A}', '\u{0153}', '\u{9D}', '\u{017E}', '\u{0178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// The text of an element and everything below it, in document order.
pub(crate) fn text_content(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants().filter(roxmltree::Node::is_text).filter_map(|n| n.text()).collect()
}

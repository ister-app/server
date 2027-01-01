//! Reads a PlayStation `PARAM.SFO` (PSF format): a little-endian header, an index table and two
//! data tables. Only the string and integer entries matter here (`TITLE`, `TITLE_ID`,
//! `VERSION`, `CATEGORY`), so binary entries are left out.
//!
//! ```text
//!   0x00  magic "\0PSF"      0x04  version
//!   0x08  key table start    0x0C  data table start    0x10  entry count
//!   index entry (16 bytes): key offset u16, data format u16, data length u32, data max length u32, data offset u32
//!   formats: 0x0004 utf8 (not null terminated), 0x0204 utf8 null terminated, 0x0404 uint32
//! ```

const MAGIC: [u8; 4] = [0, b'P', b'S', b'F'];
const FORMAT_UTF8: u16 = 0x0004;
const FORMAT_UTF8_NUL: u16 = 0x0204;
const FORMAT_INT32: u16 = 0x0404;
const HEADER_SIZE: usize = 0x14;
const INDEX_ENTRY_SIZE: usize = 0x10;
const MAX_ENTRIES: i32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParamSfoError {
    #[error("PARAM.SFO too short: {0} bytes")]
    TooShort(usize),
    #[error("Not a PARAM.SFO (bad magic)")]
    BadMagic,
    #[error("PARAM.SFO header out of bounds")]
    HeaderOutOfBounds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SfoValue {
    String(String),
    /// An unsigned 32-bit value.
    Integer(u64),
}

/// The decoded entries of a `PARAM.SFO`, in the order of the file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParamSfo {
    entries: Vec<(String, SfoValue)>,
}

impl ParamSfo {
    pub fn parse(bytes: &[u8]) -> Result<Self, ParamSfoError> {
        if bytes.len() < HEADER_SIZE {
            return Err(ParamSfoError::TooShort(bytes.len()));
        }
        if bytes[..4] != MAGIC {
            return Err(ParamSfoError::BadMagic);
        }
        let key_table_start = int_at(bytes, 0x08);
        let data_table_start = int_at(bytes, 0x0C);
        let entries = int_at(bytes, 0x10);
        if !(0..=MAX_ENTRIES).contains(&entries)
            || key_table_start < HEADER_SIZE as i32
            || data_table_start < key_table_start
            || HEADER_SIZE + entries as usize * INDEX_ENTRY_SIZE > bytes.len()
        {
            return Err(ParamSfoError::HeaderOutOfBounds);
        }
        let mut result = Self::default();
        for i in 0..entries as usize {
            let entry = HEADER_SIZE + i * INDEX_ENTRY_SIZE;
            let key_offset = i32::from(short_at(bytes, entry));
            let format = short_at(bytes, entry + 2);
            let data_length = int_at(bytes, entry + 4);
            let data_offset = int_at(bytes, entry + 12);
            let key = read_key(bytes, key_table_start.wrapping_add(key_offset));
            // The offsets are signed 32-bit values in the format; one that wraps around is as
            // damaged as one that points past the end.
            let start = data_table_start.wrapping_add(data_offset);
            if key.is_empty() || start < 0 || data_length < 0 || start as usize + data_length as usize > bytes.len() {
                continue; // A damaged entry must not hide the readable ones.
            }
            let (start, length) = (start as usize, data_length as usize);
            if format == FORMAT_INT32 && length >= 4 {
                result.put(key, SfoValue::Integer(u64::from(int_at(bytes, start) as u32)));
            } else if format == FORMAT_UTF8 || format == FORMAT_UTF8_NUL {
                result.put(key, SfoValue::String(read_string(&bytes[start..start + length])));
            }
            // binary blobs and truncated ints are not needed
        }
        Ok(result)
    }

    /// A key that occurs twice keeps its first place and gets the last value.
    fn put(&mut self, key: String, value: SfoValue) {
        match self.entries.iter_mut().find(|(existing, _)| *existing == key) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key, value)),
        }
    }

    pub fn get(&self, key: &str) -> Option<&SfoValue> {
        self.entries.iter().find(|(existing, _)| existing == key).map(|(_, value)| value)
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &SfoValue)> {
        self.entries.iter().map(|(key, value)| (key.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// A string entry without the whitespace around it; `None` for an integer, a missing or an
    /// empty one.
    pub fn string(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(SfoValue::String(value)) => Some(strip(value)).filter(|value| !value.is_empty()),
            _ => None,
        }
    }

    /// The game's title: `TITLE` with its lines joined. Some discs break the name over two
    /// lines; an updated HDD (PSN) game carries its patch version on a line of its own
    /// (`"Uncharted: Drake's Fortune™\n1.02"`), which is no part of the name and is dropped.
    /// A bare number stays (`"Portal\n2"` is Portal 2).
    pub fn title(&self) -> Option<String> {
        let raw = self.string("TITLE")?;
        let mut lines: Vec<&str> = raw.split('\n').map(strip).filter(|line| !line.is_empty()).collect();
        while lines.len() > 1 && lines.last().is_some_and(|line| is_version_line(line)) {
            lines.pop();
        }
        let mut title = String::new();
        let mut in_whitespace = false;
        for c in lines.join(" ").chars() {
            if matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r') {
                in_whitespace = true;
            } else {
                if in_whitespace && !title.is_empty() {
                    title.push(' ');
                }
                in_whitespace = false;
                title.push(c);
            }
        }
        let title = strip(&title);
        (!title.is_empty()).then(|| title.to_string())
    }
}

/// `1.02`, `v1.0.3`: digits with at least one dotted group, optionally led by a `v`.
fn is_version_line(line: &str) -> bool {
    let mut groups = line.strip_prefix('v').unwrap_or(line).split('.');
    let all_digits = |group: &str| !group.is_empty() && group.bytes().all(|b| b.is_ascii_digit());
    let first = groups.next().is_some_and(all_digits);
    let mut rest = 0;
    for group in groups {
        if !all_digits(group) {
            return false;
        }
        rest += 1;
    }
    first && rest >= 1
}

/// The whitespace a title is trimmed of. A non-breaking space is not part of it: it stays.
fn strip(value: &str) -> &str {
    value.trim_matches(|c: char| {
        matches!(c, '\u{1C}'..='\u{1F}')
            || (c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}'))
    })
}

fn short_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn int_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

fn read_key(bytes: &[u8], offset: i32) -> String {
    if offset < 0 || offset as usize >= bytes.len() {
        return String::new();
    }
    bytes[offset as usize..]
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| if byte.is_ascii() { *byte as char } else { char::REPLACEMENT_CHARACTER })
        .collect()
}

fn read_string(data: &[u8]) -> String {
    let end = data.iter().position(|byte| *byte == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Value<'a> {
        Text(&'a str),
        Number(u32),
    }
    use Value::{Number, Text};

    /// Builds a PSF file the way the PS3 SDK lays it out: header, index, key table, data table.
    fn sfo(values: &[(&str, Value)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut index = Vec::new();
        for (key, value) in values {
            let key_offset = keys.len() as u16;
            keys.extend_from_slice(key.as_bytes());
            keys.push(0);
            let data_offset = data.len() as u32;
            let (format, length): (u16, u32) = match value {
                Number(number) => {
                    data.extend_from_slice(&number.to_le_bytes());
                    (0x0404, 4)
                }
                Text(text) => {
                    data.extend_from_slice(text.as_bytes());
                    data.push(0);
                    (0x0204, text.len() as u32 + 1)
                }
            };
            // Data entries are 4-byte aligned in real files.
            while data.len() % 4 != 0 {
                data.push(0);
            }
            index.extend_from_slice(&key_offset.to_le_bytes());
            index.extend_from_slice(&format.to_le_bytes());
            index.extend_from_slice(&length.to_le_bytes());
            index.extend_from_slice(&length.to_le_bytes());
            index.extend_from_slice(&data_offset.to_le_bytes());
        }
        let key_table_start = 0x14 + index.len() as u32;
        let data_table_start = key_table_start + keys.len() as u32;
        let mut out = vec![0, b'P', b'S', b'F'];
        out.extend_from_slice(&0x0101u32.to_le_bytes());
        out.extend_from_slice(&key_table_start.to_le_bytes());
        out.extend_from_slice(&data_table_start.to_le_bytes());
        out.extend_from_slice(&(values.len() as u32).to_le_bytes());
        out.extend_from_slice(&index);
        out.extend_from_slice(&keys);
        out.extend_from_slice(&data);
        out
    }

    fn title_of(title: &str) -> Option<String> {
        ParamSfo::parse(&sfo(&[("TITLE", Text(title))])).unwrap().title()
    }

    #[test]
    fn reads_strings_and_integers() {
        let sfo = sfo(&[("TITLE", Text("Demon's Souls")), ("TITLE_ID", Text("BLUS30443")), ("PARENTAL_LEVEL", Number(9))]);
        let entries = ParamSfo::parse(&sfo).unwrap();
        assert_eq!(entries.string("TITLE"), Some("Demon's Souls"));
        assert_eq!(entries.string("TITLE_ID"), Some("BLUS30443"));
        assert_eq!(entries.get("PARENTAL_LEVEL"), Some(&SfoValue::Integer(9)));
        assert_eq!(entries.string("PARENTAL_LEVEL"), None);
    }

    #[test]
    fn title_drops_the_patch_version_line_but_keeps_the_rest_of_the_name() {
        assert_eq!(title_of("Uncharted: Drake's Fortune™\n1.02").as_deref(), Some("Uncharted: Drake's Fortune™"));
        assert_eq!(title_of("Demon's\nSouls ").as_deref(), Some("Demon's Souls"), "a name over two lines is folded");
        assert_eq!(title_of("Portal\n2").as_deref(), Some("Portal 2"), "a bare number is part of the name");
        assert_eq!(title_of("1.02").as_deref(), Some("1.02"), "a title that is only a version stays");
        assert_eq!(ParamSfo::parse(&sfo(&[("TITLE_ID", Text("BLUS30443"))])).unwrap().title(), None);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(ParamSfo::parse(&[0; 8]), Err(ParamSfoError::TooShort(8)));
        assert_eq!(ParamSfo::parse(b"not a psf file at all"), Err(ParamSfoError::BadMagic));
    }

    #[test]
    fn keeps_the_order_of_the_file_and_an_integer_above_the_signed_range() {
        let sfo = sfo(&[("VERSION", Text("01.00")), ("ATTRIBUTE", Number(0xFFFF_FFFE)), ("CATEGORY", Text("DG"))]);
        let entries = ParamSfo::parse(&sfo).unwrap();
        assert_eq!(entries.entries().map(|(key, _)| key).collect::<Vec<_>>(), vec!["VERSION", "ATTRIBUTE", "CATEGORY"]);
        assert_eq!(entries.get("ATTRIBUTE"), Some(&SfoValue::Integer(4_294_967_294)));
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn a_damaged_entry_does_not_hide_the_readable_ones() {
        let mut bytes = sfo(&[("TITLE", Text("Demon's Souls")), ("TITLE_ID", Text("BLUS30443"))]);
        // The first entry's data offset now points far past the end of the file.
        bytes[0x14 + 12..0x14 + 16].copy_from_slice(&0x7FFF_FFF0u32.to_le_bytes());
        let entries = ParamSfo::parse(&bytes).unwrap();
        assert_eq!(entries.string("TITLE"), None);
        assert_eq!(entries.string("TITLE_ID"), Some("BLUS30443"));

        let mut header = sfo(&[("TITLE", Text("x"))]);
        header[0x10..0x14].copy_from_slice(&5000u32.to_le_bytes());
        assert_eq!(ParamSfo::parse(&header), Err(ParamSfoError::HeaderOutOfBounds));
    }

    #[test]
    fn version_lines() {
        assert!(is_version_line("1.02"));
        assert!(is_version_line("v1.0.3"));
        assert!(!is_version_line("2"));
        assert!(!is_version_line("1."));
        assert!(!is_version_line(".5"));
        assert!(!is_version_line("1.0b"));
        assert!(!is_version_line("V1.0"));
    }
}

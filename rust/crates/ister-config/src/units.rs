//! Durations and data sizes in the notations Spring Boot accepts.

use std::time::Duration;

/// `500ms`, `30s`, `5m`, `24h`, `30d`, ISO-8601 (`PT1H`, `P1DT2H`), or a bare number in `unit`.
pub fn parse_duration(text: &str, unit: Duration) -> Option<Duration> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(rest) = text.strip_prefix(['P', 'p']) {
        return parse_iso(rest);
    }
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let amount: u64 = text[..split].parse().ok()?;
    let nanos_per: u128 = match text[split..].trim().to_ascii_lowercase().as_str() {
        "" => unit.as_nanos(),
        "ns" => 1,
        "us" => 1_000,
        "ms" => 1_000_000,
        "s" => 1_000_000_000,
        "m" => 60 * 1_000_000_000,
        "h" => 3_600 * 1_000_000_000,
        "d" => 86_400 * 1_000_000_000,
        _ => return None,
    };
    let nanos = nanos_per.checked_mul(amount as u128)?;
    Some(Duration::new((nanos / 1_000_000_000) as u64, (nanos % 1_000_000_000) as u32))
}

fn parse_iso(rest: &str) -> Option<Duration> {
    let mut seconds = 0f64;
    let mut in_time = false;
    let mut number = String::new();
    let mut any = false;
    for c in rest.chars() {
        match c.to_ascii_uppercase() {
            'T' => in_time = true,
            d if d.is_ascii_digit() || d == '.' => number.push(d),
            designator => {
                let amount: f64 = number.parse().ok()?;
                number.clear();
                seconds += amount
                    * match (designator, in_time) {
                        ('D', false) => 86_400.0,
                        ('H', true) => 3_600.0,
                        ('M', true) => 60.0,
                        ('S', true) => 1.0,
                        _ => return None,
                    };
                any = true;
            }
        }
    }
    (any && number.is_empty()).then(|| Duration::from_secs_f64(seconds))
}

/// `512KB`, `16MB`, `5GB`, `1TB`, `10B`, or a bare number of bytes. Units are binary, as Spring's are.
pub fn parse_bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let amount: u64 = text[..split].parse().ok()?;
    let factor: u64 = match text[split..].trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "KB" => 1 << 10,
        "MB" => 1 << 20,
        "GB" => 1 << 30,
        "TB" => 1 << 40,
        _ => return None,
    };
    amount.checked_mul(factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn durations() {
        assert_eq!(parse_duration("2s", MS), Some(Duration::from_secs(2)));
        assert_eq!(parse_duration("24h", MS), Some(Duration::from_secs(86_400)));
        assert_eq!(parse_duration("30d", MS), Some(Duration::from_secs(30 * 86_400)));
        assert_eq!(parse_duration("10000", MS), Some(Duration::from_secs(10)));
        assert_eq!(parse_duration("8", Duration::from_secs(1)), Some(Duration::from_secs(8)));
        assert_eq!(parse_duration("PT10M", MS), Some(Duration::from_secs(600)));
        assert_eq!(parse_duration("PT0S", MS), Some(Duration::ZERO));
        assert_eq!(parse_duration("P1DT2H", MS), Some(Duration::from_secs(93_600)));
        assert_eq!(parse_duration("soon", MS), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_bytes("512KB"), Some(512 * 1024));
        assert_eq!(parse_bytes("20GB"), Some(20 << 30));
        assert_eq!(parse_bytes("2147483648"), Some(2_147_483_648));
        assert_eq!(parse_bytes("lots"), None);
    }
}

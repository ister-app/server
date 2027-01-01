//! Numbers written the way the Java server writes them.
//!
//! A playlist or an FFmpeg argument made here has to be the very text another node makes. Java
//! rounds `%.6f` half up on the shortest decimal that names the double, where Rust rounds the
//! exact binary value half to even: `0.0000005` is `0.000001` there and `0.000000` here.

/// `String.format(Locale.ROOT, "%.<decimals>f", value)`.
pub(crate) fn fixed(value: f64, decimals: usize) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).map(|d| d - b'0').collect();
    let digits = even_on_a_tie(value.abs(), digits, exponent);

    // The digits before the decimal point, then those behind it, without any rounding yet.
    let mut whole: Vec<u8> = Vec::new();
    let mut fraction: Vec<u8> = Vec::new();
    let point = exponent + 1;
    if point <= 0 {
        fraction.resize(point.unsigned_abs() as usize, 0);
        fraction.extend_from_slice(&digits);
    } else if (point as usize) >= digits.len() {
        whole.extend_from_slice(&digits);
        whole.resize(point as usize, 0);
    } else {
        whole.extend_from_slice(&digits[..point as usize]);
        fraction.extend_from_slice(&digits[point as usize..]);
    }
    if whole.is_empty() {
        whole.push(0);
    }

    let round_up = fraction.get(decimals).is_some_and(|d| *d >= 5);
    fraction.resize(decimals, 0);
    if round_up {
        let mut carry = true;
        for digit in fraction.iter_mut().rev().chain(whole.iter_mut().rev()) {
            if *digit == 9 {
                *digit = 0;
            } else {
                *digit += 1;
                carry = false;
                break;
            }
        }
        if carry {
            whole.insert(0, 1);
        }
    }

    let mut text = String::with_capacity(whole.len() + decimals + 2);
    if value.is_sign_negative() {
        text.push('-');
    }
    text.extend(whole.iter().map(|d| (b'0' + d) as char));
    if decimals > 0 {
        text.push('.');
        text.extend(fraction.iter().map(|d| (b'0' + d) as char));
    }
    text
}

/// The shortest digits that name `value`, where two such rows of digits lie equally far from
/// it: Java takes the one that ends even, and what `{:e}` takes is not said.
///
/// `digits` are those of `{:e}` and `value` is positive and finite.
fn even_on_a_tie(value: f64, digits: Vec<u8>, exponent: i64) -> Vec<u8> {
    let bits = value.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i64;
    let mantissa = if biased == 0 { bits & ((1 << 52) - 1) } else { (bits & ((1 << 52) - 1)) | (1 << 52) };
    if mantissa == 0 || digits.last().is_some_and(|last| last % 2 == 0) {
        return digits;
    }
    // The value is a whole number of 2^-places, so that many decimals write it out in full. A
    // tie is one digit past the shortest row, which is seventeen digits at most.
    let places = 1074.min(1075 - biased.max(1)) - i64::from(mantissa.trailing_zeros());
    if !(1..=17).contains(&places) {
        return digits;
    }
    let exact: Vec<u8> = format!("{value:.0$}", places as usize)
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|d| d - b'0')
        .skip_while(|d| *d == 0)
        .collect();
    if exact.len() != digits.len() + 1 || exact.last() != Some(&5) {
        return digits;
    }
    // The other row is the one below: the exact value cut off, where `digits` is that plus one.
    let below = exact[..digits.len()].to_vec();
    if below == digits {
        return digits;
    }
    let written: String = below.iter().map(|d| (b'0' + d) as char).collect();
    let names_it = format!("{}.{}e{exponent}", &written[..1], &written[1..]).parse::<f64>() == Ok(value);
    if names_it { below } else { digits }
}

#[cfg(test)]
mod tests {
    use super::fixed;

    #[test]
    fn of_two_shortest_rows_of_digits_the_even_one_is_taken() {
        // 1000000000000000.25 lies as far from ….2 as from ….3, and both name it.
        assert_eq!("1000000000000000.200", fixed(1e15 + 0.25, 3));
        assert_eq!("-1000000000000000.200000", fixed(-(1e15 + 0.25), 6));
        // 8388608.0009765625: ….000976562 and ….000976563.
        assert_eq!("8388608.000976562", fixed(8388608.0 + 1.0 / 1024.0, 9));
    }

    #[test]
    fn whole_and_fraction_are_padded() {
        assert_eq!("2.000000", fixed(2.0, 6));
        assert_eq!("10.000000", fixed(10.0, 6));
        assert_eq!("0.021333", fixed(1024.0 / 48000.0, 6));
        assert_eq!("120.500000", fixed(120.5, 6));
        assert_eq!("123456789.000000", fixed(123_456_789.0, 6));
        assert_eq!("0.000000", fixed(0.0, 6));
    }

    #[test]
    fn a_half_is_rounded_up_on_the_decimal_that_names_the_number() {
        assert_eq!("4.123457", fixed(4.1234567, 6));
        assert_eq!("0.000001", fixed(0.0000005, 6));
        assert_eq!("0.3", fixed(0.25, 1));
        assert_eq!("1.01", fixed(1.005, 2));
        assert_eq!("10.00", fixed(9.999, 2));
        assert_eq!("1", fixed(0.5, 0));
        assert_eq!("480", fixed(480.4, 0));
        assert_eq!("23.976", fixed(24000.0 / 1001.0, 3));
    }

    #[test]
    fn the_sign_stays_even_when_nothing_is_left_of_the_number() {
        assert_eq!("-0.021333", fixed(-1024.0 / 48000.0, 6));
        assert_eq!("-0.00", fixed(-0.001, 2));
        assert_eq!("NaN", fixed(f64::NAN, 6));
        assert_eq!("Infinity", fixed(f64::INFINITY, 1));
    }
}

//! Compares the language tag of an audio stream with the languages users prefer.
//!
//! The two sides speak different dialects of ISO 639: a stream carries whatever ffprobe read
//! from the container (`eng`, `nld`, sometimes `und` or nothing at all), while the player stores
//! ISO 639-1 tags (`en`, `nl`). Both are brought to three letters before they are compared.

use std::collections::BTreeSet;

/// Whether the stream's language is one of the preferred languages.
pub(super) fn matches(stream_language: Option<&str>, preferred_languages: &BTreeSet<String>) -> bool {
    let Some(stream) = normalize(stream_language) else { return false };
    preferred_languages.iter().any(|preferred| normalize(Some(preferred)).as_deref() == Some(stream.as_str()))
}

/// Three letters, lower case. A two-letter tag is widened; anything else is passed through
/// lower-cased, so a code that already has three letters compares as it is. An unknown or absent
/// language (`und`, empty) is `None`: it never matches a preference.
fn normalize(language: Option<&str>) -> Option<String> {
    let tag = language?.trim().to_lowercase();
    if tag.is_empty() || tag == "und" {
        return None;
    }
    if tag.len() == 2
        && let Ok(index) = TWO_TO_THREE.binary_search_by(|(two, _)| two.cmp(&tag.as_str()))
    {
        return Some(TWO_TO_THREE[index].1.to_string());
    }
    Some(tag)
}

/// ISO 639-1 to ISO 639-2/T, sorted by the two-letter code, with the three codes that were
/// renamed (`iw`, `in`, `ji`) still understood.
const TWO_TO_THREE: &[(&str, &str)] = &[
    ("aa", "aar"), ("ab", "abk"), ("ae", "ave"), ("af", "afr"), ("ak", "aka"), ("am", "amh"),
    ("an", "arg"), ("ar", "ara"), ("as", "asm"), ("av", "ava"), ("ay", "aym"), ("az", "aze"),
    ("ba", "bak"), ("be", "bel"), ("bg", "bul"), ("bi", "bis"), ("bm", "bam"), ("bn", "ben"),
    ("bo", "bod"), ("br", "bre"), ("bs", "bos"), ("ca", "cat"), ("ce", "che"), ("ch", "cha"),
    ("co", "cos"), ("cr", "cre"), ("cs", "ces"), ("cu", "chu"), ("cv", "chv"), ("cy", "cym"),
    ("da", "dan"), ("de", "deu"), ("dv", "div"), ("dz", "dzo"), ("ee", "ewe"), ("el", "ell"),
    ("en", "eng"), ("eo", "epo"), ("es", "spa"), ("et", "est"), ("eu", "eus"), ("fa", "fas"),
    ("ff", "ful"), ("fi", "fin"), ("fj", "fij"), ("fo", "fao"), ("fr", "fra"), ("fy", "fry"),
    ("ga", "gle"), ("gd", "gla"), ("gl", "glg"), ("gn", "grn"), ("gu", "guj"), ("gv", "glv"),
    ("ha", "hau"), ("he", "heb"), ("hi", "hin"), ("ho", "hmo"), ("hr", "hrv"), ("ht", "hat"),
    ("hu", "hun"), ("hy", "hye"), ("hz", "her"), ("ia", "ina"), ("id", "ind"), ("ie", "ile"),
    ("ig", "ibo"), ("ii", "iii"), ("ik", "ipk"), ("in", "ind"), ("io", "ido"), ("is", "isl"),
    ("it", "ita"), ("iu", "iku"), ("iw", "heb"), ("ja", "jpn"), ("ji", "yid"), ("jv", "jav"),
    ("ka", "kat"), ("kg", "kon"), ("ki", "kik"), ("kj", "kua"), ("kk", "kaz"), ("kl", "kal"),
    ("km", "khm"), ("kn", "kan"), ("ko", "kor"), ("kr", "kau"), ("ks", "kas"), ("ku", "kur"),
    ("kv", "kom"), ("kw", "cor"), ("ky", "kir"), ("la", "lat"), ("lb", "ltz"), ("lg", "lug"),
    ("li", "lim"), ("ln", "lin"), ("lo", "lao"), ("lt", "lit"), ("lu", "lub"), ("lv", "lav"),
    ("mg", "mlg"), ("mh", "mah"), ("mi", "mri"), ("mk", "mkd"), ("ml", "mal"), ("mn", "mon"),
    ("mr", "mar"), ("ms", "msa"), ("mt", "mlt"), ("my", "mya"), ("na", "nau"), ("nb", "nob"),
    ("nd", "nde"), ("ne", "nep"), ("ng", "ndo"), ("nl", "nld"), ("nn", "nno"), ("no", "nor"),
    ("nr", "nbl"), ("nv", "nav"), ("ny", "nya"), ("oc", "oci"), ("oj", "oji"), ("om", "orm"),
    ("or", "ori"), ("os", "oss"), ("pa", "pan"), ("pi", "pli"), ("pl", "pol"), ("ps", "pus"),
    ("pt", "por"), ("qu", "que"), ("rm", "roh"), ("rn", "run"), ("ro", "ron"), ("ru", "rus"),
    ("rw", "kin"), ("sa", "san"), ("sc", "srd"), ("sd", "snd"), ("se", "sme"), ("sg", "sag"),
    ("si", "sin"), ("sk", "slk"), ("sl", "slv"), ("sm", "smo"), ("sn", "sna"), ("so", "som"),
    ("sq", "sqi"), ("sr", "srp"), ("ss", "ssw"), ("st", "sot"), ("su", "sun"), ("sv", "swe"),
    ("sw", "swa"), ("ta", "tam"), ("te", "tel"), ("tg", "tgk"), ("th", "tha"), ("ti", "tir"),
    ("tk", "tuk"), ("tl", "tgl"), ("tn", "tsn"), ("to", "ton"), ("tr", "tur"), ("ts", "tso"),
    ("tt", "tat"), ("tw", "twi"), ("ty", "tah"), ("ug", "uig"), ("uk", "ukr"), ("ur", "urd"),
    ("uz", "uzb"), ("ve", "ven"), ("vi", "vie"), ("vo", "vol"), ("wa", "wln"), ("wo", "wol"),
    ("xh", "xho"), ("yi", "yid"), ("yo", "yor"), ("za", "zha"), ("zh", "zho"), ("zu", "zul"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn preferred(tags: &[&str]) -> BTreeSet<String> {
        tags.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn two_and_three_letter_tags_meet() {
        assert!(matches(Some("eng"), &preferred(&["nl", "en"])));
        assert!(matches(Some(" NLD "), &preferred(&["nl"])));
        assert!(matches(Some("de"), &preferred(&["deu"])));
        assert!(!matches(Some("fra"), &preferred(&["nl", "en"])));
    }

    #[test]
    fn an_unknown_language_matches_nothing() {
        assert!(!matches(None, &preferred(&["en"])));
        assert!(!matches(Some(""), &preferred(&["en"])));
        assert!(!matches(Some("und"), &preferred(&["und"])));
    }

    #[test]
    fn the_table_is_sorted_for_the_search() {
        assert!(TWO_TO_THREE.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }
}

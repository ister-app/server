//! Language tags as the providers and the database name them.
//!
//! TMDB, Wikipedia and the configuration use ISO 639-1 / BCP 47 tags (`en`, `nl-NL`); the
//! `language` columns hold ISO 639-3 (`eng`, `nld`).

/// The language subtag, lowercased: `nl` for `nl-NL`. Empty for a tag without one.
pub fn primary_subtag(tag: &str) -> String {
    let subtag = tag.split(['-', '_']).next().unwrap_or_default();
    let well_formed = (2..=8).contains(&subtag.len()) && subtag.chars().all(|c| c.is_ascii_alphabetic());
    if well_formed { subtag.to_ascii_lowercase() } else { String::new() }
}

/// The three-letter code of a tag (`eng` for `en`, `nld` for `nl-NL`). A three-letter subtag is
/// its own code; `None` for a two-letter code that does not exist and for a tag without a
/// language.
pub fn iso3(tag: &str) -> Option<String> {
    let language = primary_subtag(tag);
    match language.len() {
        2 => TWO_TO_THREE
            .binary_search_by(|(two, _)| two.cmp(&language.as_str()))
            .ok()
            .map(|index| TWO_TO_THREE[index].1.to_string()),
        3 => Some(language),
        _ => None,
    }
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

    #[test]
    fn two_letter_codes_become_their_three_letter_code() {
        assert_eq!(iso3("en").as_deref(), Some("eng"));
        assert_eq!(iso3("nl").as_deref(), Some("nld"));
        assert_eq!(iso3("nl-NL").as_deref(), Some("nld"));
        assert_eq!(iso3("de").as_deref(), Some("deu"));
        assert_eq!(iso3("ja").as_deref(), Some("jpn"));
    }

    #[test]
    fn unknown_and_empty_tags_have_no_code() {
        assert_eq!(iso3("xx"), None);
        assert_eq!(iso3(""), None);
        assert_eq!(iso3("fil").as_deref(), Some("fil"));
    }

    #[test]
    fn the_table_is_sorted_for_the_binary_search() {
        assert!(TWO_TO_THREE.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }
}

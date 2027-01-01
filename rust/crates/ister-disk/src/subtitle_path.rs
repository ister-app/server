//! What the path of a sidecar subtitle says: its language, and the media file it belongs to.

use std::sync::LazyLock;

use regex::Regex;

use crate::text;

static LANGUAGE_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s).*\.(.*)\.srt").expect("the subtitle pattern is a constant and compiles"));

/// A language tag that looks like one but names no known language ("xx", "forced").
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Couldn't find 3-letter language code for {0}")]
pub struct UnknownLanguage(pub String);

/// The 3-letter ISO 639 code of the language in a subtitle path:
/// `/mnt/shows/Show (2018)/Season 01/s01e01.nl.srt` → `nld`.
///
/// `Ok(None)` when the path has no `.<language>.srt` ending; `Ok(Some(""))` when what stands
/// there is no language tag at all.
pub fn lang_code_to_iso3(path: &str) -> Result<Option<String>, UnknownLanguage> {
    match LANGUAGE_CODE.captures(path) {
        Some(captures) => iso3_of_tag(text::trim(&captures[1])).map(Some),
        None => Ok(None),
    }
}

/// The ISO 639 3-letter code of a BCP 47 tag's language: the terminologic code of a 2-letter
/// language, a 3-letter language as it is.
fn iso3_of_tag(tag: &str) -> Result<String, UnknownLanguage> {
    let language = tag.split('-').next().unwrap_or("");
    if !(2..=8).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        // not a language tag: undetermined
        return Ok(String::new());
    }
    let language = language.to_ascii_lowercase();
    match language.len() {
        3 => Ok(language),
        2 => ISO_639_1_TO_3
            .iter()
            .find(|(two, _)| *two == language)
            .map(|(_, three)| (*three).to_owned())
            .ok_or(UnknownLanguage(language)),
        _ => Err(UnknownLanguage(language)),
    }
}

/// Whether a subtitle is the sidecar of a media file: its path holds the media file's path
/// without the extension. So these two belong together:
/// - `/mnt/shows/Show (2018)/Season 01/s01e01.en.srt`
/// - `/mnt/shows/Show (2018)/Season 01/s01e01.mkv`
pub fn media_file_and_subtitle_file_belong_together(media_file_path: &str, subtitle_file_path: &str) -> bool {
    subtitle_file_path.contains(remove_extension(media_file_path))
}

/// Without the last `.ext`; a dot that ends the string is no extension.
pub fn remove_extension(path: &str) -> &str {
    match path.rfind('.') {
        Some(dot) if dot + 1 < path.len() => &path[..dot],
        _ => path,
    }
}

/// ISO 639-1 → ISO 639-2/T, including the withdrawn codes still met in file names (iw, in, ji, mo).
const ISO_639_1_TO_3: [(&str, &str); 188] = [
    ("aa", "aar"), ("ab", "abk"), ("ae", "ave"), ("af", "afr"), ("ak", "aka"), ("am", "amh"), ("an", "arg"), ("ar", "ara"), ("as", "asm"), ("av", "ava"), ("ay", "aym"), ("az", "aze"), ("ba", "bak"), ("be", "bel"), ("bg", "bul"), ("bh", "bih"), ("bi", "bis"), ("bm", "bam"), ("bn", "ben"), ("bo", "bod"), ("br", "bre"), ("bs", "bos"), ("ca", "cat"), ("ce", "che"), ("ch", "cha"), ("co", "cos"), ("cr", "cre"), ("cs", "ces"), ("cu", "chu"), ("cv", "chv"), ("cy", "cym"), ("da", "dan"), ("de", "deu"), ("dv", "div"), ("dz", "dzo"), ("ee", "ewe"), ("el", "ell"), ("en", "eng"), ("eo", "epo"), ("es", "spa"), ("et", "est"), ("eu", "eus"), ("fa", "fas"), ("ff", "ful"), ("fi", "fin"), ("fj", "fij"), ("fo", "fao"), ("fr", "fra"), ("fy", "fry"), ("ga", "gle"), ("gd", "gla"), ("gl", "glg"), ("gn", "grn"), ("gu", "guj"), ("gv", "glv"), ("ha", "hau"), ("he", "heb"), ("hi", "hin"), ("ho", "hmo"), ("hr", "hrv"), ("ht", "hat"), ("hu", "hun"), ("hy", "hye"), ("hz", "her"), ("ia", "ina"), ("id", "ind"), ("ie", "ile"), ("ig", "ibo"), ("ii", "iii"), ("ik", "ipk"), ("in", "ind"), ("io", "ido"), ("is", "isl"), ("it", "ita"), ("iu", "iku"), ("iw", "heb"), ("ja", "jpn"), ("ji", "yid"), ("jv", "jav"), ("ka", "kat"), ("kg", "kon"), ("ki", "kik"), ("kj", "kua"), ("kk", "kaz"), ("kl", "kal"), ("km", "khm"), ("kn", "kan"), ("ko", "kor"), ("kr", "kau"), ("ks", "kas"), ("ku", "kur"), ("kv", "kom"), ("kw", "cor"), ("ky", "kir"), ("la", "lat"), ("lb", "ltz"), ("lg", "lug"), ("li", "lim"), ("ln", "lin"), ("lo", "lao"), ("lt", "lit"), ("lu", "lub"), ("lv", "lav"), ("mg", "mlg"), ("mh", "mah"), ("mi", "mri"), ("mk", "mkd"), ("ml", "mal"), ("mn", "mon"), ("mo", "mol"), ("mr", "mar"), ("ms", "msa"), ("mt", "mlt"), ("my", "mya"), ("na", "nau"), ("nb", "nob"), ("nd", "nde"), ("ne", "nep"), ("ng", "ndo"), ("nl", "nld"), ("nn", "nno"), ("no", "nor"), ("nr", "nbl"), ("nv", "nav"), ("ny", "nya"), ("oc", "oci"), ("oj", "oji"), ("om", "orm"), ("or", "ori"), ("os", "oss"), ("pa", "pan"), ("pi", "pli"), ("pl", "pol"), ("ps", "pus"), ("pt", "por"), ("qu", "que"), ("rm", "roh"), ("rn", "run"), ("ro", "ron"), ("ru", "rus"), ("rw", "kin"), ("sa", "san"), ("sc", "srd"), ("sd", "snd"), ("se", "sme"), ("sg", "sag"), ("si", "sin"), ("sk", "slk"), ("sl", "slv"), ("sm", "smo"), ("sn", "sna"), ("so", "som"), ("sq", "sqi"), ("sr", "srp"), ("ss", "ssw"), ("st", "sot"), ("su", "sun"), ("sv", "swe"), ("sw", "swa"), ("ta", "tam"), ("te", "tel"), ("tg", "tgk"), ("th", "tha"), ("ti", "tir"), ("tk", "tuk"), ("tl", "tgl"), ("tn", "tsn"), ("to", "ton"), ("tr", "tur"), ("ts", "tso"), ("tt", "tat"), ("tw", "twi"), ("ty", "tah"), ("ug", "uig"), ("uk", "ukr"), ("ur", "urd"), ("uz", "uzb"), ("ve", "ven"), ("vi", "vie"), ("vo", "vol"), ("wa", "wln"), ("wo", "wol"), ("xh", "xho"), ("yi", "yid"), ("yo", "yor"), ("za", "zha"), ("zh", "zho"), ("zu", "zul"),
];

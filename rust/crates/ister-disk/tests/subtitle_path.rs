use ister_disk::subtitle_path::{
    UnknownLanguage, lang_code_to_iso3, media_file_and_subtitle_file_belong_together, remove_extension,
};

fn iso3(path: &str) -> Option<String> {
    lang_code_to_iso3(path).unwrap()
}

#[test]
fn lang_code_to_iso3_test() {
    assert_eq!(Some("nld"), iso3("/mnt/shows/Show (2018)/Season 01/s01e01.nl.srt").as_deref());
    assert_eq!(Some("nld"), iso3("/mnt/shows/Show (2018)/Season 01/s01e01.NlD.srt").as_deref());
    assert_eq!(Some("fra"), iso3("/mnt/shows/Show (2018)/Season 01/s01e01.fr.srt").as_deref());
    assert_eq!(Some("fra"), iso3("/mnt/shows/Show (2018)/Season 01/s01e01.FRa.srt").as_deref());
}

#[test]
fn a_two_letter_code_that_is_no_language_is_an_error() {
    assert_eq!(
        Err(UnknownLanguage("xx".to_owned())),
        lang_code_to_iso3("/mnt/shows/Show (2018)/Season 01/s01e01.xx.srt")
    );
}

#[test]
fn media_file_and_subtitle_file_belong_together_test() {
    assert!(media_file_and_subtitle_file_belong_together(
        "/mnt/shows/Show (2018)/Season 01/s01e01.mkv",
        "/mnt/shows/Show (2018)/Season 01/s01e01.en.srt"
    ));
    assert!(!media_file_and_subtitle_file_belong_together(
        "/mnt/shows/Show (2018)/Season 01/s01e02.mkv",
        "/mnt/shows/Show (2018)/Season 01/s01e01.en.srt"
    ));
    assert!(!media_file_and_subtitle_file_belong_together(
        "/mnt/shows/Show 2 (2020)/Season 01/s01e01.mkv",
        "/mnt/shows/Show (2018)/Season 01/s01e01.en.srt"
    ));
}

#[test]
fn remove_extension_takes_the_last_one() {
    assert_eq!("/a/s01e01.en", remove_extension("/a/s01e01.en.srt"));
    assert_eq!("/a/noextension", remove_extension("/a/noextension"));
}

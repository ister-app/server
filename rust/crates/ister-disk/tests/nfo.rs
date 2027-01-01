use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use chrono::NaiveDate;
use ister_disk::nfo;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/nfo").join(name);
    fs::read(path).unwrap()
}

fn date(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month, day)
}

#[test]
fn parse_show_successful() {
    let subject = nfo::parse_show(&fixture("tvshow.nfo")).unwrap();
    assert_eq!(Some("Star Trek: Discovery"), subject.title.as_deref());
    assert_eq!(
        Some(
            "Follow the voyages of Starfleet on their missions to discover new worlds and new life forms, and one Starfleet officer who must learn that to truly understand all things alien, you must first understand yourself."
        ),
        subject.plot.as_deref()
    );
    assert_eq!(date(2017, 9, 24), subject.premiered);
    let tags: Vec<String> = ["roommate", "self-discovery", "group of friends", "sitcom", "searching for love"]
        .iter()
        .map(|tag| (*tag).to_owned())
        .collect();
    assert_eq!(Some(tags), subject.tags);
}

#[test]
fn nothing_to_read_yields_nothing_for_every_kind() {
    assert!(nfo::parse_show(&[]).is_none());
    assert!(nfo::parse_artist(&[]).is_none());
    assert!(nfo::parse_album(&[]).is_none());
    assert!(nfo::parse_movie(&[]).is_none());
    assert!(nfo::parse_episode(&[]).is_none());
}

#[test]
fn parse_episode_successful() {
    let subject = nfo::parse_episode(&fixture("episode.nfo")).unwrap();
    assert_eq!(Some("Filmed Before a Live Studio Audience"), subject.title.as_deref());
    assert_eq!(
        Some("Wanda and Vision struggle to conceal their powers during dinner with Vision\u{2019}s boss and his wife."),
        subject.plot.as_deref()
    );
    assert_eq!(date(2021, 1, 15), subject.aired);
}

#[test]
fn parse_artist_successful() {
    let subject = nfo::parse_artist(&fixture("artist.nfo")).unwrap();
    assert_eq!(Some("The Beatles"), subject.name.as_deref());
    assert_eq!(Some("Beatles, The"), subject.sortname.as_deref());
    assert_eq!(
        Some("The Beatles were an English rock band formed in Liverpool in 1960."),
        subject.biography.as_deref()
    );
    assert_eq!(Some("Rock"), subject.genre.as_deref());
    assert_eq!(Some("1960-1970"), subject.yearsactive.as_deref());
}

#[test]
fn parse_album_successful() {
    let subject = nfo::parse_album(&fixture("album.nfo")).unwrap();
    assert_eq!(Some("Abbey Road"), subject.title.as_deref());
    assert_eq!(Some("The eleventh studio album by the English rock band the Beatles."), subject.review.as_deref());
    assert_eq!(Some("Rock"), subject.genre.as_deref());
    assert_eq!(Some("Apple Records"), subject.label.as_deref());
    assert_eq!(1969, subject.year);
    assert_eq!(date(1969, 9, 26), subject.releasedate);
}

#[test]
fn parse_album_minimal() {
    let subject = nfo::parse_album(&fixture("album_minimal.nfo")).unwrap();
    assert_eq!(Some("Minimal Album"), subject.title.as_deref());
    assert_eq!(None, subject.review);
    assert_eq!(None, subject.releasedate);
    assert_eq!(0, subject.year);
    assert_eq!(None, subject.set_name);
    assert_eq!(None, subject.language);
}

/// A book library album.nfo: the set element carries the series, language is an Ister extension.
#[test]
fn parse_album_with_set_and_language() {
    let subject = nfo::parse_album(&fixture("album_book.nfo")).unwrap();
    assert_eq!(Some("Broederband - De indringers"), subject.title.as_deref());
    assert_eq!(Some("Broederband"), subject.set_name.as_deref());
    assert_eq!(Some("nl"), subject.language.as_deref());
    assert!(subject.review.unwrap().starts_with("Broederband 2 - Hal"));
    assert_eq!(2013, subject.year);
}

#[test]
fn parse_movie_successful() {
    let subject = nfo::parse_movie(&fixture("movie.nfo")).unwrap();
    assert_eq!(Some("Inception"), subject.title.as_deref());
    assert!(subject.plot.unwrap().starts_with("A thief who steals corporate secrets"));
    assert_eq!(date(2010, 7, 16), subject.premiered);
}

#[test]
fn malformed_xml_yields_empty_for_every_kind() {
    assert!(nfo::parse_show(b"<tvshow><title>Unclosed").is_none());
    assert!(nfo::parse_episode(b"not xml at all").is_none());
    assert!(nfo::parse_movie(b"<movie><title>Half</movie>").is_none());
    assert!(nfo::parse_artist(b"").is_none());
    assert!(nfo::parse_album(b"<album><title>Unclosed").is_none());
}

#[test]
fn an_nfo_of_another_kind_is_not_mistaken_for_the_one_asked_for() {
    // a movie.nfo handed to the show parser: the root element does not match
    assert!(nfo::parse_show(b"<movie><title>Inception</title></movie>").is_none());
    assert!(nfo::parse_album(b"<artist><name>The Beatles</name></artist>").is_none());
}

#[test]
fn every_kind_is_parsed_from_a_path_too() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, content: &str| {
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        path
    };
    let show = write("tvshow.nfo", "<tvshow><title>Dark</title></tvshow>");
    let episode = write("episode.nfo", "<episodedetails><title>Secrets</title></episodedetails>");
    let movie = write("movie.nfo", "<movie><title>Heat</title></movie>");
    let artist = write("artist.nfo", "<artist><name>Air</name></artist>");
    let album = write("album.nfo", "<album><title>Moon Safari</title><year>1998</year></album>");

    assert_eq!(Some("Dark"), nfo::parse_file(&show, nfo::parse_show).unwrap().unwrap().title.as_deref());
    assert_eq!(Some("Secrets"), nfo::parse_file(&episode, nfo::parse_episode).unwrap().unwrap().title.as_deref());
    assert_eq!(Some("Heat"), nfo::parse_file(&movie, nfo::parse_movie).unwrap().unwrap().title.as_deref());
    assert_eq!(Some("Air"), nfo::parse_file(&artist, nfo::parse_artist).unwrap().unwrap().name.as_deref());
    let parsed_album = nfo::parse_file(&album, nfo::parse_album).unwrap().unwrap();
    assert_eq!(Some("Moon Safari"), parsed_album.title.as_deref());
    assert_eq!(1998, parsed_album.year);
}

#[test]
fn a_malformed_file_yields_empty_but_a_missing_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.nfo");
    fs::write(&broken, "<movie><title>Half").unwrap();
    let missing = dir.path().join("missing.nfo");

    assert!(nfo::parse_file(&broken, nfo::parse_movie).unwrap().is_none());
    assert!(nfo::parse_file(&broken, nfo::parse_show).unwrap().is_none());
    assert_eq!(ErrorKind::NotFound, nfo::parse_file(&missing, nfo::parse_show).unwrap_err().kind());
    assert_eq!(ErrorKind::NotFound, nfo::parse_file(&missing, nfo::parse_episode).unwrap_err().kind());
    assert_eq!(ErrorKind::NotFound, nfo::parse_file(&missing, nfo::parse_movie).unwrap_err().kind());
    assert_eq!(ErrorKind::NotFound, nfo::parse_file(&missing, nfo::parse_artist).unwrap_err().kind());
    assert_eq!(ErrorKind::NotFound, nfo::parse_file(&missing, nfo::parse_album).unwrap_err().kind());
}

#[test]
fn a_date_is_an_iso_date_or_nothing() {
    let premiered = |value: &str| {
        nfo::parse_show(format!("<tvshow><premiered>{value}</premiered></tvshow>").as_bytes()).unwrap().premiered
    };
    assert_eq!(date(2017, 9, 24), premiered("2017-09-24"));
    assert_eq!(None, premiered("24-09-2017"));
    assert_eq!(None, premiered("2017-02-30"));
    assert_eq!(None, premiered(""));
}

// ---- the position of a book in its series ----

#[test]
fn parses_the_index_from_the_review_opening() {
    let index = nfo::series_index(
        Some("Broederband"),
        Some("Broederband - De indringers"),
        Some("Broederband 2 - Hal en de andere jonge krijgers gaan op zoek. Vanaf ca. 10 jaar."),
    );
    assert_eq!(Some(2.0), index);
}

#[test]
fn the_title_wins_over_the_review() {
    let index =
        nfo::series_index(Some("Broederband"), Some("Broederband 3 - De jagers"), Some("Broederband 2 - iets anders."));
    assert_eq!(Some(3.0), index);
}

#[test]
fn parses_index_variants() {
    for (review, expected) in [
        ("Broederband 2,5 – Tussendeel", 2.5), // decimal comma, en dash
        ("Broederband 2.5: Tussendeel", 2.5),  // decimal dot, colon separator
        ("broederband 7 — De Caldera", 7.0),   // case-insensitive, em dash
        ("  Broederband 9 - De jacht", 9.0),   // leading whitespace
    ] {
        assert_eq!(Some(expected), nfo::series_index(Some("Broederband"), None, Some(review)), "{review}");
    }
}

#[test]
fn does_not_match() {
    for review in [
        "Hal en de Broederband 2 - gaan op zoek",             // series mentioned mid-text, anchored so no match
        "Broederband 2 zonder separator",                     // no separator after the number
        "Broederband 2013 - een jaartal is geen volgnummer", // four digits never match
        "Broederband - De indringers",                        // no number at all
    ] {
        assert_eq!(None, nfo::series_index(Some("Broederband"), None, Some(review)), "{review}");
    }
}

#[test]
fn handles_diacritics_in_the_series_name() {
    let index = nfo::series_index(Some("Onder één vlag"), None, Some("ONDER ÉÉN VLAG 4 - Het vervolg."));
    assert_eq!(Some(4.0), index);
}

#[test]
fn a_series_name_with_regex_metacharacters_is_quoted() {
    let index = nfo::series_index(Some("Wat (nu)?"), None, Some("Wat (nu)? 2 - Het vervolg."));
    assert_eq!(Some(2.0), index);
}

#[test]
fn null_and_blank_inputs_yield_empty() {
    assert_eq!(None, nfo::series_index(None, Some("titel"), Some("review")));
    assert_eq!(None, nfo::series_index(Some("  "), Some("titel"), Some("review")));
    assert_eq!(None, nfo::series_index(Some("Broederband"), None, None));
    assert_eq!(None, nfo::series_index(Some("Broederband"), Some(" "), Some("")));
}

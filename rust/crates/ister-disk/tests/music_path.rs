use ister_disk::scanner::MusicPathObject;
use ister_disk::{DirType, FileType};

const ROOT: &str = "/music";

#[test]
fn artist_directory() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("The Beatles"), subject.artist_name.as_deref());
    assert_eq!(0, subject.artist_year);
}

#[test]
fn artist_directory_with_dots_in_name_is_not_mistaken_for_a_file() {
    let subject = MusicPathObject::parse(ROOT, "/music/R.E.M.", true);
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("R.E.M."), subject.artist_name.as_deref());
}

#[test]
fn album_directory_with_dots_in_name_is_not_mistaken_for_a_file() {
    let subject = MusicPathObject::parse(ROOT, "/music/R.E.M./Vol. 2 (1992)", true);
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("R.E.M."), subject.artist_name.as_deref());
    assert_eq!(Some("Vol. 2"), subject.album_name.as_deref());
    assert_eq!(1992, subject.album_year);
}

#[test]
fn track_under_artist_with_dots_in_name() {
    let subject = MusicPathObject::guess(ROOT, "/music/R.E.M./Automatic for the People/01 - Drive.flac");
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(Some("R.E.M."), subject.artist_name.as_deref());
    assert_eq!(Some("Automatic for the People"), subject.album_name.as_deref());
    assert_eq!(1, subject.track_number);
}

#[test]
fn artist_directory_with_year() {
    let subject = MusicPathObject::guess(ROOT, "/music/Ariana Grande (1993)");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(Some("Ariana Grande"), subject.artist_name.as_deref());
    assert_eq!(1993, subject.artist_year);
}

/// A format is not part of the name, on either side of the year; any other addition is.
#[test]
fn format_of_an_album_directory() {
    for (directory, name, year) in [
        ("Wolves - Howling (2015) [FLAC]", "Howling", 2015),
        ("Howling (2015) [flac]", "Howling", 2015),
        ("Howling [FLAC] (2015)", "Howling", 2015),
        ("Howling [FLAC]", "Howling", 0),
        ("Howling (2015) [Live]", "Howling (2015) [Live]", 0),
    ] {
        let subject = MusicPathObject::parse(ROOT, &format!("/music/Wolves/{directory}"), true);
        assert_eq!(Some(name), subject.album_name.as_deref(), "{directory}");
        assert_eq!(year, subject.album_year, "{directory}");
    }
}

#[test]
fn album_directory_under_artist_with_year_strips_both_years() {
    let subject = MusicPathObject::guess(ROOT, "/music/Ariana Grande (1993)/Sweetener (2018)");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(Some("Ariana Grande"), subject.artist_name.as_deref());
    assert_eq!(1993, subject.artist_year);
    assert_eq!(Some("Sweetener"), subject.album_name.as_deref());
    assert_eq!(2018, subject.album_year);
}

#[test]
fn album_directory_with_year() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("The Beatles"), subject.artist_name.as_deref());
    assert_eq!(Some("Abbey Road"), subject.album_name.as_deref());
    assert_eq!(1969, subject.album_year);
}

#[test]
fn album_directory_without_year() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(Some("Abbey Road"), subject.album_name.as_deref());
    assert_eq!(0, subject.album_year);
}

#[test]
fn audio_file_in_album_directory() {
    for (path, disc, track) in [
        ("/music/The Beatles/Abbey Road (1969)/01 - Come Together.flac", 1, 1),
        ("/music/The Beatles/Abbey Road (1969)/02 - Something.mp3", 1, 2),
        ("/music/The Beatles/Abbey Road (1969)/11 - The End.wav", 1, 11),
    ] {
        let subject = MusicPathObject::guess(ROOT, path);
        assert_eq!(DirType::Album, subject.dir_type);
        assert_eq!(FileType::Audio, subject.file_type);
        assert_eq!(Some("The Beatles"), subject.artist_name.as_deref());
        assert_eq!(Some("Abbey Road"), subject.album_name.as_deref());
        assert_eq!(1969, subject.album_year);
        assert_eq!(disc, subject.disc_number);
        assert_eq!(track, subject.track_number);
    }
}

#[test]
fn audio_file_various_extensions() {
    for path in [
        "/music/Artist/Album/01 - Track.ogg",
        "/music/Artist/Album/02 - Track.aac",
        "/music/Artist/Album/03 - Track.m4a",
        "/music/Artist/Album/04 - Track.opus",
        "/music/Artist/Album/05 - Track.wma",
    ] {
        assert_eq!(FileType::Audio, MusicPathObject::guess(ROOT, path).file_type, "{path}");
    }
}

#[test]
fn a_number_no_disc_holds_is_the_title() {
    for (file, disc, track) in
        [("15-405.flac", 1, 15), ("10-500 Miles.flac", 1, 10), ("1-99 - Last.flac", 1, 99), ("2-01 - Again.flac", 2, 1)]
    {
        let subject = MusicPathObject::guess(ROOT, &format!("/music/Artist/Album/{file}"));
        assert_eq!(disc, subject.disc_number, "{file}");
        assert_eq!(track, subject.track_number, "{file}");
    }
}

#[test]
fn disc_number_once_the_tags_told_the_track() {
    for (file, tag_track, disc) in [
        ("03-7 rings.flac", 3, 1),
        ("15-405.flac", 15, 1),
        ("2-01 - Again.flac", 1, 2),
        ("2-02 - Again.flac", 2, 2),
        ("01 - Moon.flac", 1, 1),
        ("Moon.flac", 4, 1),
    ] {
        assert_eq!(
            disc,
            MusicPathObject::disc_number_for_track(&format!("/music/Artist/Album/{file}"), tag_track),
            "{file}"
        );
    }
}

#[test]
fn multi_disc_track() {
    let subject = MusicPathObject::guess(ROOT, "/music/Artist/Album/1-01 - Track.flac");
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(1, subject.disc_number);
    assert_eq!(1, subject.track_number);
}

#[test]
fn artist_nfo_file() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/artist.nfo");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::Nfo, subject.file_type);
    assert_eq!(Some("The Beatles"), subject.artist_name.as_deref());
}

#[test]
fn album_nfo_file() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/album.nfo");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::Nfo, subject.file_type);
    assert_eq!(Some("Abbey Road"), subject.album_name.as_deref());
}

#[test]
fn other_nfo_file_in_album_is_ignored() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/info.nfo");
    assert_eq!(FileType::None, subject.file_type);
}

#[test]
fn artist_image_file() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/artist.jpg");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::Image, subject.file_type);
}

#[test]
fn folder_image_for_artist() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/folder.jpg");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::Image, subject.file_type);
}

#[test]
fn cover_image_in_album_directory() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/cover.jpg");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::Image, subject.file_type);
}

#[test]
fn folder_image_in_album_directory() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/folder.png");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::Image, subject.file_type);
}

#[test]
fn unknown_file_in_album_directory_is_ignored() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/readme.txt");
    assert_eq!(FileType::None, subject.file_type);
}

#[test]
fn audio_file_directly_in_single_folder() {
    // Flat layout: {root}/{AlbumName (year)}/NN - Track.flac, no separate artist folder.
    let subject = MusicPathObject::guess(ROOT, "/music/Grease_ Soundtrack (1991)/01-Grease.flac");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(Some("Grease_ Soundtrack"), subject.album_name.as_deref());
    assert_eq!(1991, subject.album_year);
    assert_eq!(1, subject.track_number);
    assert_eq!(1, subject.disc_number);
    assert!(subject.flat_album_structure);
}

#[test]
fn track_number_parsed_in_flat_structure() {
    for (path, expected) in [
        ("/music/Grease_ Soundtrack (1991)/01-Grease.flac", 1),
        ("/music/Grease_ Soundtrack (1991)/02-Summer Nights.flac", 2),
        ("/music/Grease_ Soundtrack (1991)/03-Hopelessly Devoted to You.flac", 3),
    ] {
        let subject = MusicPathObject::guess(ROOT, path);
        assert_eq!(FileType::Audio, subject.file_type);
        assert_eq!(expected, subject.track_number);
        assert!(subject.flat_album_structure);
    }
}

#[test]
fn normal_structure_is_not_flat_album_structure() {
    let subject = MusicPathObject::guess(ROOT, "/music/The Beatles/Abbey Road (1969)/01 - Come Together.flac");
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(1, subject.track_number);
    assert!(!subject.flat_album_structure);
}

#[test]
fn track_number_from_last_segment_after_dash() {
    for (path, disc, track) in [
        ("/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 01 Bring out Your Dead.flac", 1, 1),
        ("/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 02 You and Me.flac", 1, 2),
        ("/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 10 Fisher Lass.flac", 1, 10),
    ] {
        let subject = MusicPathObject::guess(ROOT, path);
        assert_eq!(FileType::Audio, subject.file_type);
        assert_eq!(disc, subject.disc_number);
        assert_eq!(track, subject.track_number);
    }
}

#[test]
fn path_outside_library_root_is_none() {
    let subject = MusicPathObject::guess(ROOT, "/other/Artist/Album/track.mp3");
    assert_eq!(DirType::None, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
}

#[test]
fn library_root_with_trailing_slash() {
    let subject = MusicPathObject::guess("/music/", "/music/The Beatles");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(Some("The Beatles"), subject.artist_name.as_deref());
}

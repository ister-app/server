//! The media tree of the black-box suite (`contract/harness/media.py`), read by the scanners:
//! what they make of each path is what `contract/golden/scan.json` shows a scan to yield.

use ister_disk::scanner::scanners::{self, Found, ImageOwner, ScannerKind};
use ister_disk::scanner::should_descend;
use ister_disk::{GameForm, GamePlatform, ImageType, LibraryType, PhotoKind, ScanDirectory};

fn dir(path: &str, library_type: LibraryType) -> ScanDirectory {
    ScanDirectory::new(path, Some(library_type))
}

/// Whether the walk gets to the file at all: no folder on the way is pruned.
fn reached(directory: &ScanDirectory, path: &str) -> bool {
    let mut end = directory.path.len();
    while let Some(slash) = path[end + 1..].find('/') {
        end += 1 + slash;
        if !should_descend(directory, &path[..end]) {
            return false;
        }
    }
    true
}

/// What a scan makes of a file: nothing when the walk never gets there or no scanner wants it.
fn scan(directory: &ScanDirectory, relative: &str) -> Vec<(ScannerKind, Option<Found>)> {
    let path = format!("{}/{relative}", directory.path);
    if !reached(directory, &path) {
        return Vec::new();
    }
    scanners::analyzable_by(directory, &path, true, 10)
        .into_iter()
        .map(|scanner| (scanner, scanner.find(directory, &path)))
        .collect()
}

fn one(directory: &ScanDirectory, relative: &str) -> Found {
    let mut found = scan(directory, relative);
    assert_eq!(1, found.len(), "{relative}: {found:?}");
    found.remove(0).1.unwrap_or_else(|| panic!("{relative}: nothing found"))
}

fn ignored(directory: &ScanDirectory, relative: &str) {
    assert!(scan(directory, relative).is_empty(), "{relative}");
}

#[test]
fn movies() {
    let movies = dir("/media/movies", LibraryType::Movie);
    for (file, name, year) in [
        ("Aurora (2024).mkv", "Aurora", 2024),
        ("Loud (2023).mkv", "Loud", 2023),
        ("Patience (2020).mkv", "Patience", 2020),
        ("2001 A Space (1968).mp4", "2001 A Space", 1968),
        ("Aliën één (1986)-REMUX.mkv", "Aliën één", 1986),
    ] {
        assert_eq!(Found::Movie { name: name.to_owned(), year }, one(&movies, file), "{file}");
    }
    ignored(&movies, "No Year.mkv");
    ignored(&movies, ".hidden (2000)/Hidden (2000).mkv");
    ignored(&movies, "Notes (2020).txt");
}

/// The golden file lists "Half (Light) (1999)" as a film in its own folder.
#[test]
fn a_movie_in_its_own_folder() {
    let movies = dir("/media/movies", LibraryType::Movie);
    assert_eq!(
        Found::Movie { name: "Half (Light)".to_owned(), year: 1999 },
        one(&movies, "Half (Light) (1999)/Half (Light) (1999).mkv")
    );
}

#[test]
fn shows() {
    let shows = dir("/media/shows", LibraryType::Show);
    let episodes = |show: &str, year: i32, season: i32, episodes: &[i32]| Found::Episodes {
        show: show.to_owned(),
        year,
        season,
        episodes: episodes.to_vec(),
    };
    for (file, season, numbers) in [
        ("Harbour (2015)/Season 01/s01e01.mkv", 1, &[1][..]),
        ("Harbour (2015)/Season 01/s01e02.mkv", 1, &[2]),
        ("Harbour (2015)/Season 01/s01e03-e04.mkv", 1, &[3, 4]),
        ("Harbour (2015)/Season 01/s01e06-1080p.mkv", 1, &[6]),
        ("Harbour (2015)/Season 02/Harbour S02E01 720p.mkv", 2, &[1]),
        ("Harbour (2015)/Season 00/s00e01.mkv", 0, &[1]),
    ] {
        assert_eq!(episodes("Harbour", 2015, season, numbers), one(&shows, file), "{file}");
    }
    assert_eq!(episodes("Harbour", 2020, 1, &[1]), one(&shows, "Harbour (2020)/Season 1/S1E1.mkv"));
    ignored(&shows, "Harbour (2015)/Season 01/bonus.mkv");
    ignored(&shows, "Yearless/Season 01/s01e01.mkv");

    assert_eq!(
        vec![ScannerKind::Subtitle],
        scan(&shows, "Harbour (2015)/Season 01/s01e01.nl.srt").into_iter().map(|(scanner, _)| scanner).collect::<Vec<_>>()
    );
    for (file, image_type) in
        [("Harbour (2015)/cover.jpg", ImageType::Cover), ("Harbour (2015)/background.jpg", ImageType::Background)]
    {
        match one(&shows, file) {
            Found::Image(image) => {
                assert_eq!(image_type, image.image_type);
                assert_eq!(ImageOwner::Show { name: "Harbour".to_owned(), year: 2015 }, image.owner);
            }
            other => panic!("{file}: {other:?}"),
        }
    }
}

#[test]
fn music() {
    let music = dir("/media/music", LibraryType::Music);
    let track = |file: &str| match one(&music, file) {
        Found::Track(track) => track,
        other => panic!("{file}: {other:?}"),
    };
    for (file, disc, number) in [("01 - Moon.mp3", 1, 1), ("02. Den.mp3", 1, 2), ("2-01 - Again.mp3", 2, 1)] {
        let found = track(&format!("Wolves (2001)/Wolves - Howling (2015) [FLAC]/{file}"));
        assert_eq!(("Wolves", 2001), (found.album.artist.name.as_str(), found.album.artist.year), "{file}");
        assert_eq!(("Howling", 2015), (found.album.name.as_str(), found.album.year), "{file}");
        assert_eq!((disc, number), (found.disc_number, found.track_number), "{file}");
    }

    let stand = track("R.E.M./Green/Wolves - 07 - Stand.mp3");
    assert_eq!("R.E.M.", stand.album.artist.name);
    assert_eq!(("Green", 0), (stand.album.name.as_str(), stand.album.year));
    assert_eq!((1, 7), (stand.disc_number, stand.track_number));

    // The artist of a loose album comes from the album_artist tag ("Nobody"), not from here.
    let loose = track("Loose Single (2020)/01 Loose.mp3");
    assert!(loose.album.flat_album_structure);
    assert_eq!(("Loose Single", 2020), (loose.album.name.as_str(), loose.album.year));
    assert_eq!((1, 1), (loose.disc_number, loose.track_number));

    match one(&music, "Wolves (2001)/Wolves - Howling (2015) [FLAC]/cover.jpg") {
        Found::Image(image) => {
            assert_eq!(ImageType::Cover, image.image_type);
            assert!(matches!(image.owner, ImageOwner::Album(album) if album.name == "Howling" && album.year == 2015));
        }
        other => panic!("{other:?}"),
    }
    // A file directly in the artist folder carries the artist's name but not the folder's year.
    match one(&music, "Wolves (2001)/artist.jpg") {
        Found::Image(image) => {
            assert!(matches!(image.owner, ImageOwner::Person(person) if person.name == "Wolves" && person.year == 0))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn books() {
    let books = dir("/media/books", LibraryType::Book);
    match one(&books, "J.K. Heron (1965)/Night Flight (2015).epub") {
        Found::Epub { book } => {
            assert_eq!(("J.K. Heron", 1965), (book.author.name.as_str(), book.author.year));
            assert_eq!(("Night Flight", 2015), (book.name.as_str(), book.year));
        }
        other => panic!("{other:?}"),
    }
    // The read-aloud edition names no year; that it is the same book is the lookup's to decide.
    match one(&books, "J.K. Heron (1965)/Night Flight (karaoke).epub") {
        Found::Epub { book } => assert_eq!(("Night Flight", 0), (book.name.as_str(), book.year)),
        other => panic!("{other:?}"),
    }
    for (file, number) in [("000_Dusk.mp3", 0), ("001_Dawn.mp3", 1)] {
        match one(&books, &format!("J.K. Heron (1965)/Night Flight (2015)/{file}")) {
            Found::Chapter { book, chapter_number } => {
                assert_eq!(("Night Flight", 2015), (book.name.as_str(), book.year));
                assert_eq!(number, chapter_number);
            }
            other => panic!("{other:?}"),
        }
    }
    match one(&books, "Mole/Below.epub") {
        Found::Epub { book } => {
            assert_eq!(("Mole", 0), (book.author.name.as_str(), book.author.year));
            assert_eq!(("Below", 0), (book.name.as_str(), book.year));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn comics() {
    let comics = dir("/media/comics", LibraryType::Comic);
    for (file, series, start_year, name, number) in [
        ("Dr. Heron (1998)/Volume 1.cbz", "Dr. Heron", 1998, "Volume 1", 1.0),
        ("Dr. Heron (1998)/Vol 2 - The Marsh.cbz", "Dr. Heron", 1998, "Vol 2 - The Marsh", 2.0),
        ("Dr. Heron (1998)/drheron_vol3-1.cbz", "Dr. Heron", 1998, "drheron_vol3", 3.0),
        ("Lynx/Issue 8.cbz", "Lynx", 0, "Issue 8", 8.0),
        ("Lynx/something#12.cbz", "Lynx", 0, "something#12", 12.0),
    ] {
        match one(&comics, file) {
            Found::ComicVolume(volume) => {
                assert_eq!((series, start_year), (volume.series.name.as_str(), volume.series.start_year), "{file}");
                assert_eq!(name, volume.volume_name, "{file}");
                assert_eq!(Some(number), volume.volume_number, "{file}");
            }
            other => panic!("{file}: {other:?}"),
        }
    }
    match one(&comics, "Lynx/cover.jpg") {
        Found::Image(image) => {
            assert_eq!(ImageType::Cover, image.image_type);
            assert!(matches!(image.owner, ImageOwner::Series(series) if series.name == "Lynx"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn games() {
    let games = dir("/media/games", LibraryType::Game);
    for (file, platform, name, year, form, entry) in [
        ("n64/Star Road (1996)/Star Road.z64", GamePlatform::N64, "Star Road", 1996, GameForm::Rom, true),
        ("psx/Two Discs/Two Discs.cue", GamePlatform::Psx, "Two Discs", 0, GameForm::Rom, true),
        ("psx/Two Discs/Two Discs.bin", GamePlatform::Psx, "Two Discs", 0, GameForm::Rom, false),
        ("pc/Portable (2010)/Portable.zip", GamePlatform::Pc, "Portable", 2010, GameForm::PcPortableZip, true),
        ("linux/Penguin (2003)/setup_penguin.sh", GamePlatform::Linux, "Penguin", 2003, GameForm::PcLinuxInstaller, true),
    ] {
        match one(&games, file) {
            Found::GameFile { game, form: found_form, entry_file } => {
                assert_eq!((platform, name, year), (game.platform, game.name.as_str(), game.path_year), "{file}");
                assert_eq!((form, entry), (found_form, entry_file), "{file}");
            }
            other => panic!("{file}: {other:?}"),
        }
    }
    match one(&games, "ps3/Folder Game (2009)/PS3_GAME/PARAM.SFO") {
        Found::FolderGame(folder) => {
            assert_eq!((GamePlatform::Ps3, "Folder Game", 2009), (folder.game.platform, folder.game.name.as_str(), folder.game.path_year));
            assert_eq!(GameForm::Ps3Folder, folder.form);
            assert_eq!(Some("PS3_GAME/USRDIR/EBOOT.BIN"), folder.ps3_entry_path.as_deref());
            assert_eq!("/media/games/ps3/Folder Game (2009)", folder.root_path);
        }
        other => panic!("{other:?}"),
    }
    match one(&games, "steam/Valve Thing (2015)/appmanifest_12345.acf") {
        Found::FolderGame(folder) => {
            assert_eq!(GameForm::Steam, folder.form);
            assert_eq!(Some(12345), folder.steam_app_id);
        }
        other => panic!("{other:?}"),
    }
    ignored(&games, "ps3/Folder Game (2009)/PS3_GAME/USRDIR/EBOOT.BIN");
    ignored(&games, "steam/Valve Thing (2015)/ValveThing/game.bin");
    ignored(&games, "unknown/Nothing/nothing.rom");
    match one(&games, "n64/Star Road (1996)/cover.jpg") {
        Found::Image(image) => assert!(matches!(image.owner, ImageOwner::Game(game) if game.name == "Star Road")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn photos() {
    let photos = dir("/media/photos", LibraryType::Photo);
    for (file, root, kind) in [
        ("anna/2024/IMG_20240501_120000.jpg", "anna", PhotoKind::Image),
        ("anna/2024/IMG_20240502_120000.jpg", "anna", PhotoKind::Image),
        ("anna/VID_20240503_120000.mp4", "anna", PhotoKind::Video),
        ("bob/PXL_20230101_101010.jpg", "bob", PhotoKind::Image),
        ("family/20220303_101010.jpg", "family", PhotoKind::Image),
        ("family/20220303_101010.mov", "family", PhotoKind::Video),
    ] {
        match one(&photos, file) {
            Found::Photo(photo) => {
                assert_eq!(root, photo.root_name, "{file}");
                assert_eq!(kind, photo.kind, "{file}");
                assert!(photo.taken_at_from_file_name.is_some(), "{file}");
            }
            other => panic!("{file}: {other:?}"),
        }
    }
    ignored(&photos, "anna/notes.txt");
}

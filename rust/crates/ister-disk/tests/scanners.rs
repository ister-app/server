//! What each scanner wants and what it reads from a path. The row-writing half of the scanners
//! is not here; these are the lookups it would do.

use chrono::NaiveDate;
use ister_disk::scanner::scanners::{
    self, AlbumIdentity, BookIdentity, ComicFollowUp, Found, FoundFolderGame, FoundTrack, GameIdentity, ImageOwner,
    PersonIdentity, ScannerKind, SeriesIdentity,
};
use ister_disk::{GameForm, GamePlatform, ImageType, LibraryType, PathFileType, PhotoKind, ScanDirectory};

fn dir(path: &str, library_type: LibraryType) -> ScanDirectory {
    ScanDirectory::new(path, Some(library_type))
}

fn no_library(path: &str) -> ScanDirectory {
    ScanDirectory::new(path, None)
}

fn person(name: &str, year: i32) -> PersonIdentity {
    PersonIdentity { name: name.to_owned(), year }
}

// ========== audio ==========

#[test]
fn audio_analyzable_by_path() {
    assert!(ScannerKind::Audio.analyzable_by_path("/music/Artist/Album/01 - Track.flac", true, 1000));
    assert!(!ScannerKind::Audio.analyzable_by_path("/music/Artist/Album/", false, 0));
}

#[test]
fn audio_analyzable_in_a_directory() {
    let music = dir("/music", LibraryType::Music);
    let audio = ScannerKind::Audio;
    assert!(!audio.analyzable_in(&music, "/music/Artist/Album/", false, 0));
    assert!(!audio.analyzable_in(&no_library("/music"), "/music/Artist/Album/01.flac", true, 0));
    assert!(!audio.analyzable_in(&dir("/movies", LibraryType::Movie), "/movies/Movie/movie.mp4", true, 0));
    assert!(audio.analyzable_in(&music, "/music/Artist/Album/01 - Track.flac", true, 0));
    assert!(!audio.analyzable_in(&music, "/music/Artist/artist.nfo", true, 0));
    assert!(!audio.analyzable_in(&music, "/music/Artist/artist.jpg", true, 0));
}

#[test]
fn audio_finds_the_track_of_an_album() {
    let found = ScannerKind::Audio.find(&dir("/music", LibraryType::Music), "/music/Artist/Album (2024)/01 - Track.flac");
    assert_eq!(
        Some(Found::Track(FoundTrack {
            album: AlbumIdentity {
                artist: person("Artist", 0),
                name: "Album".to_owned(),
                year: 2024,
                flat_album_structure: false,
            },
            track_number: 1,
            disc_number: 1,
        })),
        found
    );
}

#[test]
fn audio_finds_nothing_for_a_non_audio_path() {
    assert_eq!(None, ScannerKind::Audio.find(&dir("/music", LibraryType::Music), "/music/Artist/artist.nfo"));
}

/// Without a separate artist folder the path only knows the album; the album's name stands in
/// for the artist until the `album_artist` tag is read.
#[test]
fn audio_in_a_flat_album_falls_back_to_the_album_name_as_artist() {
    let found = ScannerKind::Audio.find(&dir("/music", LibraryType::Music), "/music/Album (2024)/01 - Track.flac");
    assert_eq!(
        Some(Found::Track(FoundTrack {
            album: AlbumIdentity {
                artist: person("Album", 0),
                name: "Album".to_owned(),
                year: 2024,
                flat_album_structure: true,
            },
            track_number: 1,
            disc_number: 1,
        })),
        found
    );
}

#[test]
fn audio_in_a_book_library_is_a_chapter() {
    let books = dir("/books", LibraryType::Book);
    assert!(ScannerKind::Audio.analyzable_in(&books, "/books/Author/Book/001_Chapter.mp3", true, 0));
    assert!(!ScannerKind::Audio.analyzable_in(&books, "/books/Author/Book.epub", true, 0));
    assert_eq!(
        Some(Found::Chapter {
            book: BookIdentity { author: person("Author", 0), name: "Book".to_owned(), year: 0 },
            chapter_number: 1,
        }),
        ScannerKind::Audio.find(&books, "/books/Author/Book/001_Chapter.mp3")
    );
    assert_eq!(None, ScannerKind::Audio.find(&books, "/books/Author/Book/cover.jpg"));
}

// ========== epub ==========

const EPUB_PATH: &str = "/books/Author/Book (2020).epub";

#[test]
fn epub_analyzable() {
    let epub = ScannerKind::Epub;
    assert!(epub.analyzable_by_path(EPUB_PATH, true, 1000));
    assert!(!epub.analyzable_by_path("/books/Author/Book/001_Chapter.mp3", true, 1000));
    assert!(!epub.analyzable_by_path("/books/Author", false, 0));

    let books = dir("/books", LibraryType::Book);
    assert!(epub.analyzable_in(&books, EPUB_PATH, true, 0));
    assert!(!epub.analyzable_in(&books, EPUB_PATH, false, 0));
    assert!(!epub.analyzable_in(&no_library("/books"), EPUB_PATH, true, 0));
    assert!(!epub.analyzable_in(&dir("/books", LibraryType::Music), EPUB_PATH, true, 0));
    assert!(!epub.analyzable_in(&books, "/books/Author/Book/001_Chapter.mp3", true, 0));
}

#[test]
fn epub_finds_its_book() {
    let books = dir("/books", LibraryType::Book);
    assert_eq!(
        Some(Found::Epub { book: BookIdentity { author: person("Author", 0), name: "Book".to_owned(), year: 2020 } }),
        ScannerKind::Epub.find(&books, EPUB_PATH)
    );
    assert_eq!(None, ScannerKind::Epub.find(&books, "/books/Author/Book/cover.jpg"));
}

// ========== nfo, subtitles ==========

#[test]
fn nfo_analyzable() {
    let nfo = ScannerKind::Nfo;
    assert!(nfo.analyzable_by_path("/disk/shows/SHOW (2024)/tvshow.nfo", true, 0));
    assert!(!nfo.analyzable_by_path("/disk/shows/SHOW (2024)/tvshowWithWrongName.nfo", true, 0));
    assert!(nfo.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.nfo", true, 0));
    assert!(!nfo.analyzable_by_path("/disk/shows/Show (2024)/Season 01/tvshow.nfo", true, 0));
    assert!(!nfo.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.nfo", false, 0));
    assert!(!nfo.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.mkv", true, 0));
}

#[test]
fn nfo_and_subtitles_are_rows_by_path() {
    let directory = no_library("/");
    assert_eq!(Some(Found::OtherPathFile(PathFileType::Nfo)), ScannerKind::Nfo.find(&directory, "/path"));
    assert_eq!(
        Some(Found::OtherPathFile(PathFileType::Subtitle)),
        ScannerKind::Subtitle.find(&directory, "/disk/shows/Show (2024)/Season 01/s01e01.nl.srt")
    );
}

#[test]
fn subtitle_analyzable() {
    let subtitle = ScannerKind::Subtitle;
    assert!(subtitle.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.nl.srt", true, 0));
    assert!(!subtitle.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.mkv", true, 0));
    assert!(!subtitle.analyzable_by_path("/disk/shows/Show (2024)/Season 01/s01e01.nl.srt", false, 0));
    assert!(!subtitle.analyzable_by_path("/disk/shows/Show (2024)/tvshow.srt", true, 0));
}

// ========== media files ==========

#[test]
fn media_file_analyzable() {
    let media = ScannerKind::MediaFile;
    assert!(media.analyzable_by_path("/disk/movies/Movie (2024).mkv", true, 0));
    assert!(media.analyzable_by_path("/disk/shows/Show (2024)/s01e01.mkv", true, 0));
    assert!(media.analyzable_by_path("/disk/shows/SHOW (2024)/s01e01.mkv", true, 0));
    assert!(media.analyzable_by_path("/disk/shows/Show (2024)/s02E03.mkv", true, 0));
    assert!(!media.analyzable_by_path("/disk/shows/Show (2024)/s01e01.png", true, 0));
}

#[test]
fn media_file_finds_its_episode_or_movie() {
    let directory = dir("/disk/shows", LibraryType::Show);
    assert_eq!(
        Some(Found::Episodes { show: "Show".to_owned(), year: 2024, season: 1, episodes: vec![1] }),
        ScannerKind::MediaFile.find(&directory, "/disk/shows/Show (2024)/Season 01/s01e01.mkv")
    );
    assert_eq!(
        Some(Found::Movie { name: "Movie".to_owned(), year: 2024 }),
        ScannerKind::MediaFile.find(&directory, "/disk/movies/Movie (2024).mkv")
    );
}

#[test]
fn media_file_of_several_episodes_names_them_all() {
    assert_eq!(
        Some(Found::Episodes { show: "Show".to_owned(), year: 2024, season: 4, episodes: vec![6, 7] }),
        ScannerKind::MediaFile
            .find(&dir("/disk/shows", LibraryType::Show), "/disk/shows/Show (2024)/Season 04/s04e06-e07.mkv")
    );
}

// ========== images ==========

#[test]
fn image_analyzable() {
    let image = ScannerKind::Image;
    assert!(image.analyzable_by_path("/disk/show/Show (2024)/background.jpg", true, 0));
    assert!(image.analyzable_by_path("/disk/show/Show (2024)/cover.png", true, 0));
    assert!(image.analyzable_by_path("/disk/show/Show (2024)/Season 01/cover.jpg", true, 0));
    assert!(image.analyzable_by_path("/disk/show/Show (2024)/Season 01/background.png", true, 0));
    assert!(image.analyzable_by_path("/disk/show/Show (2024)/Season 01/s01e01.jpg", true, 0));

    assert!(!image.analyzable_by_path("/disk/show/Show (2024)/s01e01.mkv", true, 0));
    assert!(!image.analyzable_by_path("/disk/show/Show (2024)/background.jpg", false, 0));
    assert!(!image.analyzable_by_path("/disk/show/Show (2024)/tvshow.nfo", true, 0));
}

#[test]
fn image_analyzable_in_a_directory() {
    let image = ScannerKind::Image;
    assert!(!image.analyzable_in(&dir("/disk/show", LibraryType::Show), "/disk/show/background.jpg", false, 0));

    let music = dir("/music", LibraryType::Music);
    assert!(image.analyzable_in(&music, "/music/The Beatles/background.jpg", true, 0));
    assert!(!image.analyzable_in(&music, "/music/The Beatles/artist.nfo", true, 0));

    let shows = dir("/shows", LibraryType::Show);
    assert!(image.analyzable_in(&shows, "/shows/Show (2024)/background.jpg", true, 0));
    assert!(!image.analyzable_in(&shows, "/shows/Show (2024)/s01e01.mkv", true, 0));
}

fn image(directory: &ScanDirectory, path: &str) -> (ImageType, ImageOwner) {
    match ScannerKind::Image.find(directory, path) {
        Some(Found::Image(image)) => {
            assert_eq!(format!("file://{path}"), image.source_uri);
            (image.image_type, image.owner)
        }
        other => panic!("no image for {path}: {other:?}"),
    }
}

#[test]
fn image_of_a_show_a_season_an_episode_and_a_movie() {
    let directory = no_library("/disk/show");
    assert_eq!(
        (ImageType::Background, ImageOwner::Show { name: "Show".to_owned(), year: 2024 }),
        image(&directory, "/disk/show/Show (2024)/background.jpg")
    );
    assert_eq!(
        (ImageType::Background, ImageOwner::Season { show: "Show".to_owned(), year: 2024, season: 1 }),
        image(&directory, "/disk/show/Show (2024)/Season 01/background.jpg")
    );
    assert_eq!(
        (ImageType::Background, ImageOwner::Episode { show: "Show".to_owned(), year: 2024, season: 1, episode: 1 }),
        image(&directory, "/disk/show/Show (2024)/Season 01/s01e01-thumb.jpg")
    );
    assert_eq!(
        (ImageType::Background, ImageOwner::Movie { name: "Movie".to_owned(), year: 2024 }),
        image(&directory, "/disk/movies/Movie (2024)-thumb.jpg")
    );
    assert_eq!(None, ScannerKind::Image.find(&directory, "/disk/show/Show (2024)/Season 01/s01e01.mkv"));
}

#[test]
fn image_type_follows_the_file_name() {
    let directory = no_library("/disk/show");
    assert_eq!(ImageType::Cover, image(&directory, "/disk/show/Show (2024)/cover.png").0);
    assert_eq!(ImageType::Cover, image(&directory, "/disk/show/Show (2024)/poster.jpg").0);
    // Background wins in a mixed name.
    assert_eq!(ImageType::Background, image(&directory, "/disk/show/Show (2024)/cover-thumb.jpg").0);
}

#[test]
fn image_in_a_music_library_belongs_to_the_artist_or_the_album() {
    let music = dir("/music", LibraryType::Music);
    assert_eq!(
        (ImageType::Cover, ImageOwner::Person(person("The Beatles", 0))),
        image(&music, "/music/The Beatles/artist.jpg")
    );
    assert_eq!(
        (ImageType::Background, ImageOwner::Person(person("The Beatles", 0))),
        image(&music, "/music/The Beatles/background.jpg")
    );
    // Never a show or a movie: the video grammar is not asked in a music library.
    match image(&music, "/music/Various Artists/Qmusic Top 500 (2017)/cover.jpg").1 {
        ImageOwner::Album(album) => {
            assert_eq!("Qmusic Top 500", album.name);
            assert_eq!(2017, album.year);
            assert_eq!(person("Various Artists", 0), album.artist);
        }
        other => panic!("not an album: {other:?}"),
    }
    assert_eq!(
        ImageOwner::Album(AlbumIdentity {
            artist: person("The Beatles", 0),
            name: "Abbey Road".to_owned(),
            year: 1969,
            flat_album_structure: false,
        }),
        image(&music, "/music/The Beatles/Abbey Road (1969)/cover.jpg").1
    );
    match image(&music, "/music/Grease_ Soundtrack (1991)/cover.jpg").1 {
        ImageOwner::Album(album) => {
            assert_eq!("Grease_ Soundtrack", album.name);
            assert_eq!(1991, album.year);
            assert!(album.flat_album_structure);
        }
        other => panic!("not an album: {other:?}"),
    }
}

#[test]
fn sibling_audio_is_told_by_its_extension() {
    assert!(scanners::is_sibling_audio("/music/Soundtrack (2024)/01 - Track.flac"));
    assert!(scanners::is_sibling_audio("/music/Soundtrack (2024)/01 - Track.MP3"));
    assert!(!scanners::is_sibling_audio("/music/Soundtrack (2024)/cover.jpg"));
}

// ========== comics ==========

#[test]
fn comic_volume_of_a_series() {
    let comics = dir("/comics", LibraryType::Comic);
    let comic = ScannerKind::Comic;
    assert!(comic.analyzable_in(&comics, "/comics/Attack on Titan (2009)/attackontitan_vol27.pdf", true, 0));
    assert!(!comic.analyzable_in(&comics, "/comics/stray_vol1.pdf", true, 0));
    assert!(!comic.analyzable_in(&dir("/comics", LibraryType::Book), "/comics/Series/vol1.cbz", true, 0));
    match comic.find(&comics, "/comics/Attack on Titan (2009)/attackontitan_vol27.pdf") {
        Some(Found::ComicVolume(volume)) => {
            assert_eq!(SeriesIdentity { name: "Attack on Titan".to_owned(), start_year: 2009 }, volume.series);
            assert_eq!("attackontitan_vol27", volume.volume_name);
            assert_eq!(Some(27.0), volume.volume_number);
            assert_eq!("Volume 27", volume.volume_title);
            assert_eq!(ComicFollowUp::ComicFileFound, volume.follow_up);
        }
        other => panic!("no volume: {other:?}"),
    }
    match comic.find(&comics, "/comics/Fairy Tail/fairytail_vol12.epub") {
        Some(Found::ComicVolume(volume)) => assert_eq!(ComicFollowUp::EpubFileFound, volume.follow_up),
        other => panic!("no volume: {other:?}"),
    }
}

// ========== games ==========

const GAMES: &str = "/games";
const ROM_PATH: &str = "/games/n64/Super Mario 64 (1996)/Super Mario 64.z64";
const CUE_PATH: &str = "/games/psx/Crash Bandicoot (1996)/Crash Bandicoot.cue";
const BIN_PATH: &str = "/games/psx/Crash Bandicoot (1996)/Crash Bandicoot.bin";
const PS3_ROOT: &str = "/games/ps3/Demon's Souls (2009)";
const PS3_MARKER: &str = "/games/ps3/Demon's Souls (2009)/PS3_GAME/PARAM.SFO";
const STEAM_ROOT: &str = "/games/steam/Half-Life 2 (2004)";
const STEAM_MARKER: &str = "/games/steam/Half-Life 2 (2004)/appmanifest_220.acf";

fn games() -> ScanDirectory {
    dir(GAMES, LibraryType::Game)
}

fn game(platform: GamePlatform, name: &str, path_year: i32) -> GameIdentity {
    GameIdentity { platform, name: name.to_owned(), path_year }
}

#[test]
fn game_is_never_analyzable_by_path_alone() {
    assert!(!ScannerKind::Game.analyzable_by_path(ROM_PATH, true, 1000));
    assert!(!ScannerKind::Game.analyzable_by_path(PS3_MARKER, true, 1000));
}

#[test]
fn game_analyzable_in_a_game_library() {
    let scanner = ScannerKind::Game;
    let games = games();
    assert!(scanner.analyzable_in(&games, ROM_PATH, true, 0));
    assert!(scanner.analyzable_in(&games, BIN_PATH, true, 0));
    assert!(scanner.analyzable_in(&games, "/games/pc/Doom (1993)/Doom.zip", true, 0));
    assert!(scanner.analyzable_in(&games, "/games/linux/Stardew Valley/setup_stardew.sh", true, 0));
    assert!(scanner.analyzable_in(&games, "/games/linux/Stardew Valley/stardew.tar.xz", true, 0));
    assert!(scanner.analyzable_in(&games, PS3_MARKER, true, 0));
    assert!(scanner.analyzable_in(&games, "/games/ps3/Demon's Souls (2009)/BLUS30443/PS3_GAME/PARAM.SFO", true, 0));
    assert!(scanner.analyzable_in(&games, STEAM_MARKER, true, 0));

    assert!(!scanner.analyzable_in(&games, PS3_ROOT, false, 0));
    assert!(!scanner.analyzable_in(&games, "/games/n64", false, 0));
    assert!(!scanner.analyzable_in(&no_library(GAMES), ROM_PATH, true, 0));
    assert!(!scanner.analyzable_in(&dir(GAMES, LibraryType::Movie), ROM_PATH, true, 0));

    assert!(!scanner.analyzable_in(&games, "/games/n64/Super Mario 64 (1996)/cover.jpg", true, 0));
    assert!(!scanner.analyzable_in(&games, "/games/ps3/Demon's Souls (2009)/PS3_GAME/USRDIR/EBOOT.BIN", true, 0));
    assert!(!scanner.analyzable_in(&games, &format!("{STEAM_ROOT}/hl2/hl2.exe"), true, 0));

    assert!(!scanner.analyzable_in(&games, "/games/n64/loose.z64", true, 0));
    assert!(!scanner.analyzable_in(&games, "/games/README.txt", true, 0));
    assert!(!scanner.analyzable_in(&games, "/games/atari/Pong/pong.bin", true, 0));
    assert!(!scanner.analyzable_in(&games, "/other/n64/Super Mario 64 (1996)/Super Mario 64.z64", true, 0));
    assert!(!scanner.analyzable_in(&games, "/games/n64/Game/deeper/game.z64", true, 0));
}

#[test]
fn a_game_library_asks_the_game_scanner() {
    let games = games();
    assert_eq!(vec![ScannerKind::Game], scanners::analyzable_by(&games, ROM_PATH, true, 10));
    assert_eq!(vec![ScannerKind::Game], scanners::analyzable_by(&games, PS3_MARKER, true, 10));
    assert!(scanners::analyzable_by(&games, &format!("{PS3_ROOT}/PS3_GAME/USRDIR/EBOOT.BIN"), true, 10).is_empty());
}

#[test]
fn game_files_of_the_single_file_forms() {
    let games = games();
    let scanner = ScannerKind::Game;
    assert_eq!(None, scanner.find(&games, "/games/n64/Super Mario 64 (1996)/cover.jpg"));
    assert_eq!(
        Some(Found::GameFile { game: game(GamePlatform::N64, "Super Mario 64", 1996), form: GameForm::Rom, entry_file: true }),
        scanner.find(&games, ROM_PATH)
    );
    assert_eq!(
        Some(Found::GameFile {
            game: game(GamePlatform::Psx, "Crash Bandicoot", 1996),
            form: GameForm::Rom,
            entry_file: true
        }),
        scanner.find(&games, CUE_PATH)
    );
    assert_eq!(
        Some(Found::GameFile {
            game: game(GamePlatform::Psx, "Crash Bandicoot", 1996),
            form: GameForm::Rom,
            entry_file: false
        }),
        scanner.find(&games, BIN_PATH)
    );
    assert_eq!(
        Some(Found::GameFile { game: game(GamePlatform::Pc, "Doom", 1993), form: GameForm::PcPortableZip, entry_file: true }),
        scanner.find(&games, "/games/pc/Doom (1993)/Doom.zip")
    );
    assert_eq!(
        Some(Found::GameFile {
            game: game(GamePlatform::Linux, "Stardew Valley", 0),
            form: GameForm::PcLinuxInstaller,
            entry_file: true
        }),
        scanner.find(&games, "/games/linux/Stardew Valley/setup_stardew.sh")
    );
    assert_eq!(
        Some(Found::GameFile {
            game: game(GamePlatform::Linux, "Celeste", 0),
            form: GameForm::PcLinuxPortable,
            entry_file: true
        }),
        scanner.find(&games, "/games/linux/Celeste/celeste.tar.xz")
    );
}

#[test]
fn a_ps3_game_is_its_folder() {
    let games = games();
    assert_eq!(
        Some(Found::FolderGame(FoundFolderGame {
            game: game(GamePlatform::Ps3, "Demon's Souls", 2009),
            form: GameForm::Ps3Folder,
            root_path: PS3_ROOT.to_owned(),
            steam_app_id: None,
            ps3_entry_path: Some("PS3_GAME/USRDIR/EBOOT.BIN".to_owned()),
        })),
        ScannerKind::Game.find(&games, PS3_MARKER)
    );
    // A wrapper folder is kept in the entry path.
    match ScannerKind::Game.find(&games, &format!("{PS3_ROOT}/BLUS30443/PS3_GAME/PARAM.SFO")) {
        Some(Found::FolderGame(folder)) => {
            assert_eq!(PS3_ROOT, folder.root_path);
            assert_eq!(Some("BLUS30443/PS3_GAME/USRDIR/EBOOT.BIN"), folder.ps3_entry_path.as_deref());
        }
        other => panic!("no folder game: {other:?}"),
    }
}

#[test]
fn a_steam_game_is_its_folder_with_the_app_id_of_the_manifest_name() {
    assert_eq!(
        Some(Found::FolderGame(FoundFolderGame {
            game: game(GamePlatform::Steam, "Half-Life 2", 2004),
            form: GameForm::Steam,
            root_path: STEAM_ROOT.to_owned(),
            steam_app_id: Some(220),
            ps3_entry_path: None,
        })),
        ScannerKind::Game.find(&games(), STEAM_MARKER)
    );
}

// ========== photos ==========

const PHOTOS: &str = "/photos";

#[test]
fn a_non_empty_regular_file_with_a_photo_or_video_extension_is_analyzable() {
    let photo = ScannerKind::Photo;
    assert!(photo.analyzable_by_path("/photos/anna/a.JPG", true, 10));
    assert!(photo.analyzable_by_path("/photos/anna/clip.mov", true, 10));
    assert!(photo.analyzable_by_path("/photos/anna/raw.dng", true, 10));

    assert!(!photo.analyzable_by_path("/photos/anna/a.jpg", false, 10));
    assert!(!photo.analyzable_by_path("/photos/anna/a.jpg", true, 0));
    assert!(!photo.analyzable_by_path("/photos/anna/notes.txt", true, 10));
    assert!(!photo.analyzable_by_path("/photos/anna/.a.jpg", true, 10));
    assert!(!photo.analyzable_by_path("/photos/anna/noextension", true, 10));
}

#[test]
fn only_a_photo_library_makes_a_picture_a_photo() {
    let photo = ScannerKind::Photo;
    let photos = dir(PHOTOS, LibraryType::Photo);
    assert!(photo.analyzable_in(&photos, "/photos/anna/a.jpg", true, 0));
    assert!(!photo.analyzable_in(&photos, "/photos/anna/a.jpg", false, 0));
    assert!(!photo.analyzable_in(&photos, "/photos/anna/a.nfo", true, 0));
    assert!(!photo.analyzable_in(&dir(PHOTOS, LibraryType::Movie), "/photos/anna/a.jpg", true, 0));
    assert!(!photo.analyzable_in(&no_library(PHOTOS), "/photos/anna/a.jpg", true, 0));
}

fn photo(path: &str) -> scanners::FoundPhoto {
    match ScannerKind::Photo.find(&dir(PHOTOS, LibraryType::Photo), path) {
        Some(Found::Photo(photo)) => photo,
        other => panic!("no photo for {path}: {other:?}"),
    }
}

#[test]
fn a_file_that_is_no_photo_is_not_registered() {
    assert_eq!(None, ScannerKind::Photo.find(&dir(PHOTOS, LibraryType::Photo), "/photos/anna/notes.txt"));
}

#[test]
fn a_new_image_is_registered_from_its_path() {
    let found = photo("/photos/anna/2024/05/IMG_20240501_123456.jpg");
    assert_eq!("anna", found.root_name);
    assert_eq!("anna/2024/05", found.folder);
    assert_eq!("IMG_20240501_123456.jpg", found.file_name);
    assert_eq!(PhotoKind::Image, found.kind);
    assert_eq!("image/jpeg", found.mime_type);
    assert_eq!(
        NaiveDate::from_ymd_opt(2024, 5, 1).and_then(|date| date.and_hms_opt(12, 34, 56)),
        found.taken_at_from_file_name
    );
}

#[test]
fn without_a_date_in_the_name_there_is_no_shot_date_in_the_path() {
    let found = photo("/photos/anna/holiday.png");
    assert_eq!(None, found.taken_at_from_file_name);
    assert_eq!("image/png", found.mime_type);
}

#[test]
fn a_file_loose_in_the_directory_root_belongs_to_the_nameless_root() {
    let found = photo("/photos/loose.jpg");
    assert_eq!("", found.root_name);
    assert_eq!("", found.folder);
}

#[test]
fn a_file_in_an_albums_folder_is_put_in_that_album() {
    let found = photo("/photos/albums/Summer 2024/a.jpg");
    assert_eq!("albums/Summer 2024", found.root_name);
    assert_eq!("albums/Summer 2024", found.folder);
}

#[test]
fn a_video_is_a_video() {
    let found = photo("/photos/anna/clip.mp4");
    assert_eq!(PhotoKind::Video, found.kind);
    assert_eq!("video/mp4", found.mime_type);
}

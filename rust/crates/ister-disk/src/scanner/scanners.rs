//! The scanners, and the one place that knows which of them look at a library type and how each
//! is asked whether it wants a file. The scan walk, the `FILE_SCAN_REQUESTED` handler and the
//! upload preview all go through here, so "will this file be picked up" has a single answer.
//!
//! A scanner has two halves. [`ScannerKind::analyzable`] is "is this file mine", and
//! [`ScannerKind::find`] reads from the path what the file belongs to: the movie, the episodes,
//! the album, the game. Looking those up, creating what is missing and queueing the follow-up
//! event is done with a [`Found`] in hand, by the code that has the database.

use chrono::NaiveDateTime;

use super::{BookPathObject, ComicPathObject, GamePathObject, MusicPathObject, PathObject};
use crate::path_strings;
use crate::photos::paths as photo_paths;
use crate::types::{
    DirType, FileType, GameForm, GamePlatform, ImageType, LibraryType, PathFileType, PhotoKind, ScanDirectory,
};

// Must cover every name the path parsers accept (the *_IMAGE_NAMES of the music, book, comic
// and game grammars), or an accepted file is silently dropped as UNKNOWN. BACKGROUND is matched
// first, so e.g. "cover-thumb" becomes a BACKGROUND.
const BACKGROUND_FILE_NAMES: [&str; 2] = ["background", "thumb"];
const COVER_FILE_NAMES: [&str; 4] = ["cover", "folder", "poster", "artist"];
/// What counts as audio next to an image, for the album its sibling tracks are on.
pub const SIBLING_AUDIO_EXTENSIONS: [&str; 8] = ["mp3", "flac", "aac", "opus", "ogg", "wav", "m4a", "wma"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScannerKind {
    MediaFile,
    Image,
    Nfo,
    Subtitle,
    Audio,
    Epub,
    Comic,
    Game,
    Photo,
}

/// The scanners of a library type, in the order they are asked.
pub fn for_library(library_type: Option<LibraryType>) -> &'static [ScannerKind] {
    use ScannerKind::*;
    match library_type {
        Some(LibraryType::Music) => &[Audio, Image, Nfo],
        Some(LibraryType::Book) => &[Epub, Audio, Image, Nfo],
        Some(LibraryType::Comic) => &[Comic, Image],
        Some(LibraryType::Game) => &[Game, Image],
        // Only the photo scanner: a jpg here is a photo, never artwork, and a video is a
        // photo-library video, never a movie.
        Some(LibraryType::Photo) => &[Photo],
        _ => &[MediaFile, Image, Nfo, Subtitle],
    }
}

/// Music, book, comic, game and photo paths are parsed relative to the library root, so their
/// scanners need the directory.
pub fn directory_scoped(library_type: Option<LibraryType>) -> bool {
    matches!(
        library_type,
        Some(LibraryType::Music | LibraryType::Book | LibraryType::Comic | LibraryType::Game | LibraryType::Photo)
    )
}

/// The scanners that will pick this file up; empty means the scan ignores it.
pub fn analyzable_by(directory: &ScanDirectory, path: &str, regular_file: bool, size: i64) -> Vec<ScannerKind> {
    for_library(directory.library_type)
        .iter()
        .copied()
        .filter(|scanner| scanner.analyzable(directory, path, regular_file, size))
        .collect()
}

impl ScannerKind {
    /// Whether this scanner wants the file, in this directory.
    pub fn analyzable(self, directory: &ScanDirectory, path: &str, regular_file: bool, size: i64) -> bool {
        if !directory_scoped(directory.library_type) {
            return self.analyzable_by_path(path, regular_file, size);
        }
        match self {
            ScannerKind::Audio
            | ScannerKind::Epub
            | ScannerKind::Comic
            | ScannerKind::Game
            | ScannerKind::Photo
            | ScannerKind::Image
            | ScannerKind::Nfo => self.analyzable_in(directory, path, regular_file, size),
            ScannerKind::MediaFile | ScannerKind::Subtitle => self.analyzable_by_path(path, regular_file, size),
        }
    }

    /// The decision from the absolute path alone: the one that counts in a movie or show library.
    pub fn analyzable_by_path(self, path: &str, regular_file: bool, size: i64) -> bool {
        match self {
            ScannerKind::MediaFile => {
                let object = PathObject::parse(path);
                regular_file
                    && matches!(object.dir_type, DirType::Episode | DirType::Movie)
                    && object.file_type == FileType::Media
            }
            ScannerKind::Image => regular_file && PathObject::parse(path).file_type == FileType::Image,
            ScannerKind::Nfo => {
                let object = PathObject::parse(path);
                let show_correct = object.dir_type == DirType::Show && path_strings::file_name(path) == "tvshow.nfo";
                let episode_correct = object.dir_type == DirType::Episode && object.file_type == FileType::Nfo;
                regular_file && object.file_type == FileType::Nfo && (show_correct ^ episode_correct)
            }
            ScannerKind::Subtitle => {
                let object = PathObject::parse(path);
                regular_file && object.dir_type == DirType::Episode && object.file_type == FileType::Subtitle
            }
            ScannerKind::Audio => regular_file,
            ScannerKind::Epub => regular_file && path.to_lowercase().ends_with(".epub"),
            ScannerKind::Comic => {
                let lower = path.to_lowercase();
                regular_file && (lower.ends_with(".cbz") || lower.ends_with(".pdf") || lower.ends_with(".epub"))
            }
            // Games are only parsed relative to a GAME library root.
            ScannerKind::Game => false,
            ScannerKind::Photo => regular_file && size > 0 && photo_paths::kind_of(path).is_some(),
        }
    }

    /// The decision relative to the library root, for the scanners whose grammar starts there.
    /// The media file and subtitle scanners have none and answer from the path alone.
    pub fn analyzable_in(self, directory: &ScanDirectory, path: &str, regular_file: bool, size: i64) -> bool {
        if !regular_file {
            return false;
        }
        let root = directory.path.as_str();
        let library_type = directory.library_type;
        match self {
            ScannerKind::Audio => match library_type {
                Some(LibraryType::Music) => MusicPathObject::guess(root, path).file_type == FileType::Audio,
                Some(LibraryType::Book) => BookPathObject::guess(root, path).file_type == FileType::Audio,
                _ => false,
            },
            ScannerKind::Epub => {
                library_type == Some(LibraryType::Book) && BookPathObject::guess(root, path).file_type == FileType::Epub
            }
            ScannerKind::Comic => {
                library_type == Some(LibraryType::Comic)
                    && ComicPathObject::guess(root, path).file_type == FileType::Comic
            }
            ScannerKind::Game => {
                library_type == Some(LibraryType::Game)
                    && matches!(
                        GamePathObject::parse(root, path, false).file_type,
                        FileType::Game | FileType::GameMarker
                    )
            }
            ScannerKind::Photo => library_type == Some(LibraryType::Photo) && photo_paths::kind_of(path).is_some(),
            ScannerKind::Image => match library_type {
                Some(LibraryType::Music) => MusicPathObject::guess(root, path).file_type == FileType::Image,
                Some(LibraryType::Book) => BookPathObject::guess(root, path).file_type == FileType::Image,
                Some(LibraryType::Comic) => ComicPathObject::guess(root, path).file_type == FileType::Image,
                Some(LibraryType::Game) => GamePathObject::parse(root, path, false).file_type == FileType::Image,
                _ => self.analyzable_by_path(path, regular_file, size),
            },
            ScannerKind::Nfo => match library_type {
                Some(LibraryType::Music) => MusicPathObject::guess(root, path).file_type == FileType::Nfo,
                Some(LibraryType::Book) => BookPathObject::guess(root, path).file_type == FileType::Nfo,
                _ => self.analyzable_by_path(path, regular_file, size),
            },
            ScannerKind::MediaFile | ScannerKind::Subtitle => self.analyzable_by_path(path, regular_file, size),
        }
    }

    /// What the file is and belongs to, read from its path; `None` when this scanner makes
    /// nothing of it (it then writes nothing either).
    pub fn find(self, directory: &ScanDirectory, path: &str) -> Option<Found> {
        match self {
            ScannerKind::MediaFile => find_media_file(path),
            ScannerKind::Image => find_image(directory, path).map(Found::Image),
            ScannerKind::Nfo => Some(Found::OtherPathFile(PathFileType::Nfo)),
            ScannerKind::Subtitle => Some(Found::OtherPathFile(PathFileType::Subtitle)),
            ScannerKind::Audio => find_audio(directory, path),
            ScannerKind::Epub => find_epub(directory, path),
            ScannerKind::Comic => find_comic(directory, path),
            ScannerKind::Game => find_game(directory, path),
            ScannerKind::Photo => find_photo(directory, path).map(Found::Photo),
        }
    }
}

/// What a scanner read from a path: the identity of the things to look up or create, and what
/// the file is to them.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// A media file of a movie.
    Movie { name: String, year: i32 },
    /// A media file of one or more consecutive episodes. The media file points at the first;
    /// with more than one, every episode gets a link row with its part number.
    Episodes { show: String, year: i32, season: i32, episodes: Vec<i32> },
    Image(FoundImage),
    /// An NFO or subtitle file: a row by path, what it says is read by its handler.
    OtherPathFile(PathFileType),
    /// A track of an album.
    Track(FoundTrack),
    /// A chapter of an audiobook.
    Chapter { book: BookIdentity, chapter_number: i32 },
    /// An epub of a book.
    Epub { book: BookIdentity },
    ComicVolume(FoundComicVolume),
    /// One file of a single-file game: the ROM, its companions, an archive or installer.
    GameFile { game: GameIdentity, form: GameForm, entry_file: bool },
    /// The marker of a folder-form game; the game is its folder, not its files.
    FolderGame(FoundFolderGame),
    Photo(FoundPhoto),
}

/// A person by the name and the year of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonIdentity {
    pub name: String,
    /// 0 when the directory names none.
    pub year: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumIdentity {
    /// The artist of the path. For [`AlbumIdentity::flat_album_structure`] this is only the
    /// fallback: the first path segment is the album there, and the artist is the primary
    /// artist ([`super::artist_tag::primary`]) of the file's `album_artist` tag when it has one.
    pub artist: PersonIdentity,
    pub name: String,
    pub year: i32,
    pub flat_album_structure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookIdentity {
    pub author: PersonIdentity,
    pub name: String,
    pub year: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesIdentity {
    pub name: String,
    pub start_year: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameIdentity {
    pub platform: GamePlatform,
    pub name: String,
    pub path_year: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundTrack {
    pub album: AlbumIdentity,
    /// 0 when the file name holds none; the tags correct it.
    pub track_number: i32,
    pub disc_number: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundComicVolume {
    pub series: SeriesIdentity,
    /// The volume's identity within the series: all formats of one volume share it.
    pub volume_name: String,
    pub volume_number: Option<f64>,
    pub volume_title: String,
    /// An epub volume goes through the epub pipeline, cbz and pdf through the comic one.
    pub follow_up: ComicFollowUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComicFollowUp {
    EpubFileFound,
    ComicFileFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFolderGame {
    pub game: GameIdentity,
    pub form: GameForm,
    /// The game folder: what the game row's `root_path` becomes.
    pub root_path: String,
    /// Steam: the app id of the manifest's file name, for a manifest that names none itself.
    pub steam_app_id: Option<i64>,
    /// PS3: the launch file relative to the game folder.
    pub ps3_entry_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundImage {
    pub image_type: ImageType,
    /// `file://` + path, also for an S3 uri.
    pub source_uri: String,
    pub owner: ImageOwner,
}

/// What an image is artwork of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageOwner {
    /// Stored without an owner.
    None,
    Show { name: String, year: i32 },
    Season { show: String, year: i32, season: i32 },
    Episode { show: String, year: i32, season: i32, episode: i32 },
    Movie { name: String, year: i32 },
    Person(PersonIdentity),
    /// The album its sibling audio files are already on wins over this identity (an album row
    /// from before names came from the path carries a name no scanner can derive again); this is
    /// the fallback when those are not scanned yet.
    Album(AlbumIdentity),
    Book(BookIdentity),
    Series(SeriesIdentity),
    Game(GameIdentity),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPhoto {
    pub kind: PhotoKind,
    /// The photo root: the first folder, `albums/<name>`, or "" for a loose file.
    pub root_name: String,
    /// The folder relative to the directory root; "" at the root.
    pub folder: String,
    pub file_name: String,
    pub mime_type: &'static str,
    /// The provisional shot date when the file name holds one; the modification time otherwise.
    pub taken_at_from_file_name: Option<NaiveDateTime>,
}

fn find_media_file(path: &str) -> Option<Found> {
    let object = PathObject::parse(path);
    let name = object.name.clone()?;
    match object.dir_type {
        DirType::Episode => {
            Some(Found::Episodes { show: name, year: object.year, season: object.season, episodes: object.episodes() })
        }
        DirType::Movie => Some(Found::Movie { name, year: object.year }),
        _ => None,
    }
}

/// The type an image's file name stands for. Case-sensitive, unlike the grammars that accept
/// the file: "Cover.jpg" is accepted there and UNKNOWN here.
pub fn image_type(path: &str) -> ImageType {
    let file_name = path_strings::file_name(path);
    let name = match file_name.rfind('.') {
        // only an extension that has something after the dot is one
        Some(dot) if dot + 1 < file_name.len() => &file_name[..dot],
        _ => file_name,
    };
    if BACKGROUND_FILE_NAMES.iter().any(|n| name.contains(n)) {
        ImageType::Background
    } else if COVER_FILE_NAMES.iter().any(|n| name.contains(n)) {
        ImageType::Cover
    } else {
        ImageType::Unknown
    }
}

/// Whether a path names an audio file, as the image scanner looks for the tracks next to a cover.
pub fn is_sibling_audio(path: &str) -> bool {
    let name = path.to_lowercase();
    SIBLING_AUDIO_EXTENSIONS.iter().any(|ext| name.strip_suffix(ext).is_some_and(|stem| stem.ends_with('.')))
}

fn find_image(directory: &ScanDirectory, path: &str) -> Option<FoundImage> {
    let image_type = image_type(path);
    if image_type == ImageType::Unknown {
        return None;
    }
    let root = directory.path.as_str();
    // The video grammar is only asked in a video library: it would read a music folder name
    // ("Qmusic Top 500 ...") as a show and leave an orphan show in the MUSIC library.
    let owner = match directory.library_type {
        Some(LibraryType::Music) => music_image_owner(&MusicPathObject::guess(root, path)),
        Some(LibraryType::Book) => book_image_owner(&BookPathObject::guess(root, path)),
        Some(LibraryType::Comic) => {
            let comic = ComicPathObject::guess(root, path);
            match (comic.dir_type, comic.series_name) {
                (DirType::Series, Some(name)) => {
                    ImageOwner::Series(SeriesIdentity { name, start_year: comic.start_year })
                }
                _ => ImageOwner::None,
            }
        }
        Some(LibraryType::Game) => {
            let game = GamePathObject::parse(root, path, false);
            game_identity(&game).map_or(ImageOwner::None, ImageOwner::Game)
        }
        _ => video_image_owner(&PathObject::parse(path)),
    };
    Some(FoundImage { image_type, source_uri: format!("file://{path}"), owner })
}

fn video_image_owner(object: &PathObject) -> ImageOwner {
    let Some(name) = object.name.clone() else {
        return ImageOwner::None;
    };
    let year = object.year;
    match object.dir_type {
        DirType::Show => ImageOwner::Show { name, year },
        DirType::Season => ImageOwner::Season { show: name, year, season: object.season },
        DirType::Episode => ImageOwner::Episode { show: name, year, season: object.season, episode: object.episode },
        DirType::Movie => ImageOwner::Movie { name, year },
        _ => ImageOwner::None,
    }
}

fn music_image_owner(music: &MusicPathObject) -> ImageOwner {
    if !matches!(music.dir_type, DirType::Artist | DirType::Album) {
        return ImageOwner::None;
    }
    let Some(artist) = music.artist_name.clone().map(|name| PersonIdentity { name, year: music.artist_year }) else {
        return ImageOwner::None;
    };
    if music.dir_type == DirType::Artist && !music.flat_album_structure {
        return ImageOwner::Person(artist);
    }
    match album_identity(music) {
        Some(album) => ImageOwner::Album(album),
        None => ImageOwner::None,
    }
}

fn album_identity(music: &MusicPathObject) -> Option<AlbumIdentity> {
    Some(AlbumIdentity {
        artist: PersonIdentity { name: music.artist_name.clone()?, year: music.artist_year },
        name: music.album_name.clone()?,
        year: music.album_year,
        flat_album_structure: music.flat_album_structure,
    })
}

fn book_image_owner(book: &BookPathObject) -> ImageOwner {
    match book.dir_type {
        DirType::Artist => match author_identity(book) {
            Some(author) => ImageOwner::Person(author),
            None => ImageOwner::None,
        },
        DirType::Album => book_identity(book).map_or(ImageOwner::None, ImageOwner::Book),
        _ => ImageOwner::None,
    }
}

fn author_identity(book: &BookPathObject) -> Option<PersonIdentity> {
    Some(PersonIdentity { name: book.author_name.clone()?, year: book.author_year })
}

fn book_identity(book: &BookPathObject) -> Option<BookIdentity> {
    Some(BookIdentity { author: author_identity(book)?, name: book.book_name.clone()?, year: book.book_year })
}

fn game_identity(game: &GamePathObject) -> Option<GameIdentity> {
    Some(GameIdentity { platform: game.platform?, name: game.game_name.clone()?, path_year: game.path_year })
}

fn find_audio(directory: &ScanDirectory, path: &str) -> Option<Found> {
    let root = directory.path.as_str();
    if directory.library_type == Some(LibraryType::Book) {
        // Book-library audio files are audiobook chapters: author and book come from the path,
        // the chapter number from the leading digits of the file name.
        let book = BookPathObject::guess(root, path);
        if book.file_type != FileType::Audio {
            return None;
        }
        return Some(Found::Chapter { book: book_identity(&book)?, chapter_number: book.chapter_number });
    }
    let music = MusicPathObject::guess(root, path);
    if music.file_type != FileType::Audio {
        return None;
    }
    Some(Found::Track(FoundTrack {
        album: album_identity(&music)?,
        track_number: music.track_number,
        disc_number: music.disc_number,
    }))
}

fn find_epub(directory: &ScanDirectory, path: &str) -> Option<Found> {
    let book = BookPathObject::guess(&directory.path, path);
    if book.file_type != FileType::Epub {
        return None;
    }
    Some(Found::Epub { book: book_identity(&book)? })
}

fn find_comic(directory: &ScanDirectory, path: &str) -> Option<Found> {
    let comic = ComicPathObject::guess(&directory.path, path);
    if comic.file_type != FileType::Comic {
        return None;
    }
    Some(Found::ComicVolume(FoundComicVolume {
        series: SeriesIdentity { name: comic.series_name?, start_year: comic.start_year },
        volume_name: comic.volume_name?,
        volume_number: comic.volume_number,
        volume_title: comic.volume_title?,
        follow_up: if comic.extension.as_deref() == Some("epub") {
            ComicFollowUp::EpubFileFound
        } else {
            ComicFollowUp::ComicFileFound
        },
    }))
}

fn find_game(directory: &ScanDirectory, path: &str) -> Option<Found> {
    let game_path = GamePathObject::parse(&directory.path, path, false);
    let game = game_identity(&game_path)?;
    let form = game_path.form?;
    match game_path.file_type {
        FileType::Game => Some(Found::GameFile { game, form, entry_file: game_path.entry_file }),
        FileType::GameMarker => Some(Found::FolderGame(FoundFolderGame {
            game,
            form,
            root_path: game_path.game_root_path.clone()?,
            steam_app_id: game_path.steam_app_id,
            ps3_entry_path: game_path.ps3_entry_path(),
        })),
        _ => None,
    }
}

fn find_photo(directory: &ScanDirectory, path: &str) -> Option<FoundPhoto> {
    let kind = photo_paths::kind_of(path)?;
    let relative = photo_paths::relative(&directory.path, path);
    Some(FoundPhoto {
        kind,
        root_name: photo_paths::root_name_of(relative),
        folder: photo_paths::folder_of(relative).to_owned(),
        file_name: photo_paths::file_name_of(path).to_owned(),
        mime_type: photo_paths::mime_type_of(path),
        taken_at_from_file_name: photo_paths::taken_at_from_file_name(path),
    })
}

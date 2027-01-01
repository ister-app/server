//! The events the worker sends on: the `*_FOUND` events its maintenance flows dispatch again,
//! and the `IMAGE_FOUND` of a downloaded image.
//!
//! One place for the routing decisions (every node, one node, one directory), which are easy
//! to get wrong per call site. The messages are collected in an [`Outbox`]: the caller
//! publishes them once the transaction that made them true has committed.

use ister_core::messaging::Outbox;
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::{
    AlbumFoundData, AudioFileFoundData, BookFoundData, ComicFileFoundData, ComicSeriesFoundData, EpisodeFoundData,
    EpubFileFoundData, GameFoundData, ImageFoundData, MovieFoundData, NfoFileFoundData, PersonFoundData,
    ShowFoundData,
};
use uuid::Uuid;

pub fn show_found(outbox: &mut Outbox, show_id: Uuid) {
    let data = ShowFoundData { event_type: Some(EventType::ShowFound), show_id: Some(show_id), ..Default::default() };
    outbox.push(EventType::ShowFound, &data);
}

pub fn episode_found(outbox: &mut Outbox, episode_id: Uuid) {
    let data = EpisodeFoundData {
        event_type: Some(EventType::EpisodeFound),
        episode_id: Some(episode_id),
        ..Default::default()
    };
    outbox.push(EventType::EpisodeFound, &data);
}

pub fn movie_found(outbox: &mut Outbox, movie_id: Uuid) {
    let data =
        MovieFoundData { event_type: Some(EventType::MovieFound), movie_id: Some(movie_id), ..Default::default() };
    outbox.push(EventType::MovieFound, &data);
}

/// To every node: reaches the enrichment from MusicBrainz, Open Library and Wikipedia.
pub fn person_found_global(outbox: &mut Outbox, person_id: Uuid) {
    outbox.push(EventType::PersonFound, &person_found(person_id));
}

/// To one node: reaches the handler there that reads `artist.nfo` and the folder's artwork again.
pub fn person_found_to_node(outbox: &mut Outbox, person_id: Uuid, node_name: &str) {
    outbox.push_scoped(EventType::PersonFound, node_name, &person_found(person_id));
}

fn person_found(person_id: Uuid) -> PersonFoundData {
    PersonFoundData { event_type: Some(EventType::PersonFound), person_id: Some(person_id), ..Default::default() }
}

/// To every node: reaches the MusicBrainz and cover lookup.
pub fn album_found_global(outbox: &mut Outbox, album_id: Uuid) {
    outbox.push(EventType::AlbumFound, &album_found(album_id));
}

/// To one node: reaches the handler there that reads `album.nfo` and the folder's artwork again.
pub fn album_found_to_node(outbox: &mut Outbox, album_id: Uuid, node_name: &str) {
    outbox.push_scoped(EventType::AlbumFound, node_name, &album_found(album_id));
}

fn album_found(album_id: Uuid) -> AlbumFoundData {
    AlbumFoundData { event_type: Some(EventType::AlbumFound), album_id: Some(album_id), ..Default::default() }
}

pub fn book_found(outbox: &mut Outbox, book_id: Uuid) {
    let data = BookFoundData { event_type: Some(EventType::BookFound), book_id: Some(book_id), ..Default::default() };
    outbox.push(EventType::BookFound, &data);
}

/// Runs the game enrichment again (PARAM.SFO, save paths, Steam artwork).
pub fn game_found(outbox: &mut Outbox, game_id: Uuid) {
    let data = GameFoundData { event_type: Some(EventType::GameFound), game_id: Some(game_id), ..Default::default() };
    outbox.push(EventType::GameFound, &data);
}

pub fn comic_series_found(outbox: &mut Outbox, series_id: Uuid) {
    let data = ComicSeriesFoundData {
        event_type: Some(EventType::ComicSeriesFound),
        series_id: Some(series_id),
        ..Default::default()
    };
    outbox.push(EventType::ComicSeriesFound, &data);
}

/// An audio file of a track or of an audiobook chapter, as its media file row has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFile<'a> {
    pub directory_id: Option<Uuid>,
    pub track_id: Option<Uuid>,
    pub chapter_id: Option<Uuid>,
    pub path: &'a str,
}

pub fn audio_file_found(outbox: &mut Outbox, file: &AudioFile<'_>, directory_name: &str) {
    let data = AudioFileFoundData {
        event_type: Some(EventType::AudioFileFound),
        directory_entity_uuid: file.directory_id,
        track_entity_uuid: file.track_id,
        chapter_entity_uuid: file.chapter_id,
        path: Some(file.path.to_string()),
        ..Default::default()
    };
    outbox.push_scoped(EventType::AudioFileFound, directory_name, &data);
}

/// The directory a file lies in: its queue is named after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryRef<'a> {
    pub id: Uuid,
    pub name: &'a str,
}

/// A book's or comic volume's file, as its media file row has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BookFile<'a> {
    pub media_file_id: Uuid,
    pub path: &'a str,
}

pub fn epub_file_found(outbox: &mut Outbox, directory: DirectoryRef<'_>, book_id: Uuid, file: BookFile<'_>) {
    let data = EpubFileFoundData {
        event_type: Some(EventType::EpubFileFound),
        directory_entity_uuid: Some(directory.id),
        book_entity_uuid: Some(book_id),
        media_file_entity_uuid: Some(file.media_file_id),
        path: Some(file.path.to_string()),
        ..Default::default()
    };
    outbox.push_scoped(EventType::EpubFileFound, directory.name, &data);
}

pub fn comic_file_found(outbox: &mut Outbox, directory: DirectoryRef<'_>, book_id: Uuid, file: BookFile<'_>) {
    let data = ComicFileFoundData {
        event_type: Some(EventType::ComicFileFound),
        directory_entity_uuid: Some(directory.id),
        book_entity_uuid: Some(book_id),
        media_file_entity_uuid: Some(file.media_file_id),
        path: Some(file.path.to_string()),
        ..Default::default()
    };
    outbox.push_scoped(EventType::ComicFileFound, directory.name, &data);
}

/// A comic volume's file goes to the epub parser or to the one for cbz and pdf, by its extension.
pub fn comic_volume_file_found(outbox: &mut Outbox, directory: DirectoryRef<'_>, volume_id: Uuid, file: BookFile<'_>) {
    if file.path.to_lowercase().ends_with(".epub") {
        epub_file_found(outbox, directory, volume_id, file);
    } else {
        comic_file_found(outbox, directory, volume_id, file);
    }
}

pub fn nfo_file_found(outbox: &mut Outbox, directory: DirectoryRef<'_>, path: &str) {
    let data = NfoFileFoundData {
        event_type: Some(EventType::NfoFileFound),
        directory_entity_uuid: Some(directory.id),
        path: Some(path.to_string()),
        ..Default::default()
    };
    outbox.push_scoped(EventType::NfoFileFound, directory.name, &data);
}

/// The one item a downloaded image belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOwner {
    Movie(Uuid),
    Show(Uuid),
    Episode(Uuid),
    Person(Uuid),
    Album(Uuid),
    Book(Uuid),
    Podcast(Uuid),
    /// A comic series (a Wikipedia thumbnail).
    Series(Uuid),
    /// A game (PS3 `ICON0.PNG`, a provider's cover).
    Game(Uuid),
}

/// An image that was written into the cache store, to be registered by the node that has that
/// cache directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImage<'a> {
    pub cache_directory: DirectoryRef<'a>,
    /// The stored path, as the cache store returned it.
    pub path: &'a str,
    pub image_type: ImageType,
    pub language: Option<&'a str>,
    pub source_uri: Option<&'a str>,
    pub owner: ImageOwner,
}

/// Routed by the name of the cache directory, which is what the `IMAGE_FOUND` queues are named
/// after; the node's name names a queue nobody reads.
pub fn image_found(outbox: &mut Outbox, image: &StoredImage<'_>) {
    let mut data = ImageFoundData {
        event_type: Some(EventType::ImageFound),
        directory_entity_id: Some(image.cache_directory.id),
        path: Some(image.path.to_string()),
        image_type: Some(image.image_type),
        language: image.language.map(str::to_string),
        source_uri: image.source_uri.map(str::to_string),
        ..Default::default()
    };
    match image.owner {
        ImageOwner::Movie(id) => data.movie_entity_id = Some(id),
        ImageOwner::Show(id) => data.show_entity_id = Some(id),
        ImageOwner::Episode(id) => data.episode_entity_id = Some(id),
        ImageOwner::Person(id) => data.person_entity_id = Some(id),
        ImageOwner::Album(id) => data.album_entity_id = Some(id),
        ImageOwner::Book(id) => data.book_entity_id = Some(id),
        ImageOwner::Podcast(id) => data.podcast_entity_id = Some(id),
        ImageOwner::Series(id) => data.series_entity_id = Some(id),
        ImageOwner::Game(id) => data.game_entity_id = Some(id),
    }
    outbox.push_scoped(EventType::ImageFound, image.cache_directory.name, &data);
}

#[cfg(test)]
mod tests {
    use ister_wire::WireMessage;

    use super::*;

    /// The one message in the outbox: its queue, and its body read back.
    fn sent<T: WireMessage>(outbox: &Outbox) -> (&str, T) {
        let messages = outbox.messages();
        assert_eq!(messages.len(), 1, "exactly one message is sent");
        assert_eq!(messages[0].type_id, T::TYPE_ID);
        (messages[0].queue.as_str(), T::from_body(&messages[0].body).unwrap())
    }

    fn books() -> (Uuid, DirectoryRef<'static>) {
        let id = Uuid::new_v4();
        (id, DirectoryRef { id, name: "books-1" })
    }

    #[test]
    fn show_found_sends_global_show_event() {
        let (mut outbox, show_id) = (Outbox::new(), Uuid::new_v4());
        show_found(&mut outbox, show_id);
        let (queue, data) = sent::<ShowFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ShowFound");
        assert_eq!(data.event_type, Some(EventType::ShowFound));
        assert_eq!(data.show_id, Some(show_id));
    }

    #[test]
    fn episode_found_sends_global_episode_event() {
        let (mut outbox, episode_id) = (Outbox::new(), Uuid::new_v4());
        episode_found(&mut outbox, episode_id);
        let (queue, data) = sent::<EpisodeFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.EpisodeFound");
        assert_eq!(data.event_type, Some(EventType::EpisodeFound));
        assert_eq!(data.episode_id, Some(episode_id));
    }

    #[test]
    fn movie_found_sends_global_movie_event() {
        let (mut outbox, movie_id) = (Outbox::new(), Uuid::new_v4());
        movie_found(&mut outbox, movie_id);
        let (queue, data) = sent::<MovieFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.MovieFound");
        assert_eq!(data.event_type, Some(EventType::MovieFound));
        assert_eq!(data.movie_id, Some(movie_id));
    }

    #[test]
    fn person_found_global_uses_the_unscoped_queue() {
        let (mut outbox, person_id) = (Outbox::new(), Uuid::new_v4());
        person_found_global(&mut outbox, person_id);
        let (queue, data) = sent::<PersonFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.PersonFound");
        assert_eq!(data.event_type, Some(EventType::PersonFound));
        assert_eq!(data.person_id, Some(person_id));
    }

    #[test]
    fn person_found_to_node_routes_to_that_node() {
        let (mut outbox, person_id) = (Outbox::new(), Uuid::new_v4());
        person_found_to_node(&mut outbox, person_id, "node-b");
        let (queue, data) = sent::<PersonFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.PersonFound.node-b");
        assert_eq!(data.event_type, Some(EventType::PersonFound));
        assert_eq!(data.person_id, Some(person_id));
    }

    #[test]
    fn album_found_global_uses_the_unscoped_queue() {
        let (mut outbox, album_id) = (Outbox::new(), Uuid::new_v4());
        album_found_global(&mut outbox, album_id);
        let (queue, data) = sent::<AlbumFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.AlbumFound");
        assert_eq!(data.event_type, Some(EventType::AlbumFound));
        assert_eq!(data.album_id, Some(album_id));
    }

    #[test]
    fn album_found_to_node_routes_to_that_node() {
        let (mut outbox, album_id) = (Outbox::new(), Uuid::new_v4());
        album_found_to_node(&mut outbox, album_id, "node-c");
        let (queue, data) = sent::<AlbumFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.AlbumFound.node-c");
        assert_eq!(data.event_type, Some(EventType::AlbumFound));
        assert_eq!(data.album_id, Some(album_id));
    }

    #[test]
    fn book_found_sends_global_book_event() {
        let (mut outbox, book_id) = (Outbox::new(), Uuid::new_v4());
        book_found(&mut outbox, book_id);
        let (queue, data) = sent::<BookFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.BookFound");
        assert_eq!(data.event_type, Some(EventType::BookFound));
        assert_eq!(data.book_id, Some(book_id));
    }

    #[test]
    fn game_found_sends_global_game_event() {
        let (mut outbox, game_id) = (Outbox::new(), Uuid::new_v4());
        game_found(&mut outbox, game_id);
        let (queue, data) = sent::<GameFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.GameFound");
        assert_eq!(data.event_type, Some(EventType::GameFound));
        assert_eq!(data.game_id, Some(game_id));
    }

    #[test]
    fn comic_series_found_sends_global_series_event() {
        let (mut outbox, series_id) = (Outbox::new(), Uuid::new_v4());
        comic_series_found(&mut outbox, series_id);
        let (queue, data) = sent::<ComicSeriesFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ComicSeriesFound");
        assert_eq!(data.event_type, Some(EventType::ComicSeriesFound));
        assert_eq!(data.series_id, Some(series_id));
    }

    #[test]
    fn audio_file_found_carries_track_and_routes_to_the_directory() {
        let (directory_id, _) = books();
        let track_id = Uuid::new_v4();
        let file = AudioFile {
            directory_id: Some(directory_id),
            track_id: Some(track_id),
            chapter_id: None,
            path: "/music/Artist/Album/01.flac",
        };
        let mut outbox = Outbox::new();

        audio_file_found(&mut outbox, &file, "music-1");

        let (queue, data) = sent::<AudioFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.AudioFileFound.music-1");
        assert_eq!(data.event_type, Some(EventType::AudioFileFound));
        assert_eq!(data.directory_entity_uuid, Some(directory_id));
        assert_eq!(data.track_entity_uuid, Some(track_id));
        assert_eq!(data.chapter_entity_uuid, None);
        assert_eq!(data.path.as_deref(), Some("/music/Artist/Album/01.flac"));
    }

    #[test]
    fn audio_file_found_carries_chapter_for_audiobooks() {
        let (directory_id, directory) = books();
        let chapter_id = Uuid::new_v4();
        let file = AudioFile {
            directory_id: Some(directory_id),
            track_id: None,
            chapter_id: Some(chapter_id),
            path: "/books/Author/Book/001_Chapter.mp3",
        };
        let mut outbox = Outbox::new();

        audio_file_found(&mut outbox, &file, directory.name);

        let (queue, data) = sent::<AudioFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.AudioFileFound.books-1");
        assert_eq!(data.chapter_entity_uuid, Some(chapter_id));
        assert_eq!(data.track_entity_uuid, None);
    }

    #[test]
    fn epub_file_found_is_directory_scoped() {
        let (directory_id, directory) = books();
        let (book_id, media_file_id) = (Uuid::new_v4(), Uuid::new_v4());
        let mut outbox = Outbox::new();

        epub_file_found(&mut outbox, directory, book_id, BookFile { media_file_id, path: "/books/Author/Book.epub" });

        let (queue, data) = sent::<EpubFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.EpubFileFound.books-1");
        assert_eq!(data.event_type, Some(EventType::EpubFileFound));
        assert_eq!(data.directory_entity_uuid, Some(directory_id));
        assert_eq!(data.book_entity_uuid, Some(book_id));
        assert_eq!(data.media_file_entity_uuid, Some(media_file_id));
        assert_eq!(data.path.as_deref(), Some("/books/Author/Book.epub"));
    }

    #[test]
    fn comic_file_found_is_directory_scoped() {
        let (directory_id, directory) = books();
        let (volume_id, media_file_id) = (Uuid::new_v4(), Uuid::new_v4());
        let mut outbox = Outbox::new();

        comic_file_found(&mut outbox, directory, volume_id, BookFile { media_file_id, path: "/comics/Series/Vol 1.cbz" });

        let (queue, data) = sent::<ComicFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ComicFileFound.books-1");
        assert_eq!(data.event_type, Some(EventType::ComicFileFound));
        assert_eq!(data.directory_entity_uuid, Some(directory_id));
        assert_eq!(data.book_entity_uuid, Some(volume_id));
        assert_eq!(data.media_file_entity_uuid, Some(media_file_id));
        assert_eq!(data.path.as_deref(), Some("/comics/Series/Vol 1.cbz"));
    }

    #[test]
    fn comic_volume_file_found_routes_epubs_to_the_epub_parser_case_insensitively() {
        let (_, directory) = books();
        let (volume_id, media_file_id) = (Uuid::new_v4(), Uuid::new_v4());
        let mut outbox = Outbox::new();

        comic_volume_file_found(&mut outbox, directory, volume_id, BookFile { media_file_id, path: "/comics/Series/Vol 1.EPUB" });

        let (queue, data) = sent::<EpubFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.EpubFileFound.books-1");
        assert_eq!(data.book_entity_uuid, Some(volume_id));
        assert_eq!(data.media_file_entity_uuid, Some(media_file_id));
    }

    #[test]
    fn comic_volume_file_found_routes_archives_and_pdfs_to_the_comic_parser() {
        let (_, directory) = books();
        let (volume_id, media_file_id) = (Uuid::new_v4(), Uuid::new_v4());
        let mut outbox = Outbox::new();

        comic_volume_file_found(&mut outbox, directory, volume_id, BookFile { media_file_id, path: "/comics/Series/Vol 2.pdf" });

        let (queue, data) = sent::<ComicFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ComicFileFound.books-1");
        assert_eq!(data.book_entity_uuid, Some(volume_id));
        assert_eq!(data.path.as_deref(), Some("/comics/Series/Vol 2.pdf"));
    }

    #[test]
    fn nfo_file_found_is_directory_scoped() {
        let (directory_id, directory) = books();
        let mut outbox = Outbox::new();

        nfo_file_found(&mut outbox, directory, "/music/Artist/artist.nfo");

        let (queue, data) = sent::<NfoFileFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.NfoFileFound.books-1");
        assert_eq!(data.event_type, Some(EventType::NfoFileFound));
        assert_eq!(data.directory_entity_uuid, Some(directory_id));
        assert_eq!(data.path.as_deref(), Some("/music/Artist/artist.nfo"));
    }

    fn stored(owner: ImageOwner, image_type: ImageType, language: &'static str) -> (Uuid, StoredImage<'static>) {
        let cache_id = Uuid::new_v4();
        let image = StoredImage {
            cache_directory: DirectoryRef { id: cache_id, name: "cache" },
            path: "/cache/img.jpg",
            image_type,
            language: Some(language),
            source_uri: Some("TMDB://img.jpg"),
            owner,
        };
        (cache_id, image)
    }

    /// `IMAGE_FOUND` is routed by the name of the cache directory, not by the node's name.
    #[test]
    fn image_found_for_a_movie() {
        let movie_id = Uuid::new_v4();
        let (cache_id, image) = stored(ImageOwner::Movie(movie_id), ImageType::Background, "en");
        let mut outbox = Outbox::new();

        image_found(&mut outbox, &image);

        let (queue, data) = sent::<ImageFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ImageFound.cache");
        assert_eq!(data.event_type, Some(EventType::ImageFound));
        assert_eq!(data.directory_entity_id, Some(cache_id));
        assert_eq!(data.path.as_deref(), Some("/cache/img.jpg"));
        assert_eq!(data.image_type, Some(ImageType::Background));
        assert_eq!(data.language.as_deref(), Some("en"));
        assert_eq!(data.source_uri.as_deref(), Some("TMDB://img.jpg"));
        assert_eq!(data.movie_entity_id, Some(movie_id));
        assert_eq!(data.show_entity_id, None);
        assert_eq!(data.episode_entity_id, None);
    }

    #[test]
    fn image_found_for_a_show() {
        let show_id = Uuid::new_v4();
        let (_, image) = stored(ImageOwner::Show(show_id), ImageType::Cover, "nl");
        let mut outbox = Outbox::new();

        image_found(&mut outbox, &image);

        let (queue, data) = sent::<ImageFoundData>(&outbox);
        assert_eq!(queue, "app.ister.server.ImageFound.cache");
        assert_eq!(data.show_entity_id, Some(show_id));
        assert_eq!(data.movie_entity_id, None);
        assert_eq!(data.episode_entity_id, None);
    }

    #[test]
    fn image_found_for_an_episode() {
        let episode_id = Uuid::new_v4();
        let (_, image) = stored(ImageOwner::Episode(episode_id), ImageType::Background, "en");
        let mut outbox = Outbox::new();

        image_found(&mut outbox, &image);

        let (_, data) = sent::<ImageFoundData>(&outbox);
        assert_eq!(data.episode_entity_id, Some(episode_id));
        assert_eq!(data.movie_entity_id, None);
        assert_eq!(data.show_entity_id, None);
    }

    #[test]
    fn image_found_names_exactly_one_owner() {
        let id = Uuid::new_v4();
        for owner in [
            ImageOwner::Person(id),
            ImageOwner::Album(id),
            ImageOwner::Book(id),
            ImageOwner::Podcast(id),
            ImageOwner::Series(id),
            ImageOwner::Game(id),
        ] {
            let (_, image) = stored(owner, ImageType::Cover, "en");
            let mut outbox = Outbox::new();
            image_found(&mut outbox, &image);
            let (_, data) = sent::<ImageFoundData>(&outbox);
            let owners = [
                data.movie_entity_id,
                data.show_entity_id,
                data.episode_entity_id,
                data.season_entity_id,
                data.person_entity_id,
                data.album_entity_id,
                data.book_entity_id,
                data.podcast_entity_id,
                data.series_entity_id,
                data.game_entity_id,
            ];
            assert_eq!(owners.iter().flatten().count(), 1, "{owner:?}");
        }
    }
}

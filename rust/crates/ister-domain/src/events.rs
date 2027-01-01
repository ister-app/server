//! The events a change to the data gives rise to, and when they leave.
//!
//! A service that changes rows does not publish: a consumer could then read the queue before
//! the transaction that wrote the row commits, and find nothing. It adds its events to an
//! [`Outbox`]; whoever opened the transaction publishes the outbox after the commit and drops
//! it after a rollback.

use ister_core::messaging::MessageSender;
use ister_db::rows::{Directory, MediaFile};
use ister_wire::EventType;
use ister_wire::enums::{SearchEntityType, SearchIndexAction};
use ister_wire::messages::{
    AlbumFoundData, AudioFileFoundData, BookFoundData, ComicFileFoundData, ComicSeriesFoundData, EpisodeFoundData,
    EpubFileFoundData, GameFoundData, MediaFileFoundData, MovieFoundData, PersonFoundData, SearchIndexRequestedData,
    SearchReindexRequestedData, ShowFoundData, TranscodeRequestedData,
};
use sqlx::PgConnection;
use uuid::Uuid;

/// A message this crate sends.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    MovieFound(MovieFoundData),
    ShowFound(ShowFoundData),
    EpisodeFound(EpisodeFoundData),
    PersonFound(PersonFoundData),
    AlbumFound(AlbumFoundData),
    BookFound(BookFoundData),
    ComicSeriesFound(ComicSeriesFoundData),
    GameFound(GameFoundData),
    SearchIndexRequested(SearchIndexRequestedData),
    SearchReindexRequested(SearchReindexRequestedData),
    AudioFileFound(AudioFileFoundData),
    EpubFileFound(EpubFileFoundData),
    ComicFileFound(ComicFileFoundData),
    MediaFileFound(MediaFileFoundData),
    TranscodeRequested(Box<TranscodeRequestedData>),
}

/// A message and the queue it goes to.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub queue: String,
    pub message: Message,
}

impl Event {
    fn global(event: EventType, message: Message) -> Self {
        Self { queue: queue_base(event).to_string(), message }
    }

    /// For the queue of one directory or node.
    fn scoped(event: EventType, suffix: &str, message: Message) -> Self {
        Self { queue: format!("{}.{suffix}", queue_base(event)), message }
    }

    pub async fn publish(&self, sender: &MessageSender) -> anyhow::Result<()> {
        let queue = self.queue.as_str();
        match &self.message {
            Message::MovieFound(data) => sender.send_to_queue(queue, data).await,
            Message::ShowFound(data) => sender.send_to_queue(queue, data).await,
            Message::EpisodeFound(data) => sender.send_to_queue(queue, data).await,
            Message::PersonFound(data) => sender.send_to_queue(queue, data).await,
            Message::AlbumFound(data) => sender.send_to_queue(queue, data).await,
            Message::BookFound(data) => sender.send_to_queue(queue, data).await,
            Message::ComicSeriesFound(data) => sender.send_to_queue(queue, data).await,
            Message::GameFound(data) => sender.send_to_queue(queue, data).await,
            Message::SearchIndexRequested(data) => sender.send_to_queue(queue, data).await,
            Message::SearchReindexRequested(data) => sender.send_to_queue(queue, data).await,
            Message::AudioFileFound(data) => sender.send_to_queue(queue, data).await,
            Message::EpubFileFound(data) => sender.send_to_queue(queue, data).await,
            Message::ComicFileFound(data) => sender.send_to_queue(queue, data).await,
            Message::MediaFileFound(data) => sender.send_to_queue(queue, data).await,
            Message::TranscodeRequested(data) => sender.send_to_queue(queue, data.as_ref()).await,
        }
    }
}

fn queue_base(event: EventType) -> &'static str {
    event.queue_base().expect("only events that have a queue are sent from here")
}

/// The events of one unit of work, in the order they were raised.
#[derive(Debug, Default)]
pub struct Outbox {
    events: Vec<Event>,
}

impl Outbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Takes the events out, for a caller that publishes them its own way.
    pub fn take(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub fn push(&mut self, event: Event) {
        self.events.push(event);
    }

    /// Sends everything, in order. Call it after the commit. Stops at the first failure: what
    /// was not sent stays in the outbox.
    pub async fn publish(&mut self, sender: &MessageSender) -> anyhow::Result<()> {
        while let Some(event) = self.events.first() {
            event.publish(sender).await?;
            self.events.remove(0);
        }
        Ok(())
    }

    pub fn movie_found(&mut self, movie_id: Uuid) {
        self.push(Event::global(
            EventType::MovieFound,
            Message::MovieFound(MovieFoundData {
                event_type: Some(EventType::MovieFound),
                movie_id: Some(movie_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Movie, movie_id);
    }

    pub fn show_found(&mut self, show_id: Uuid) {
        self.push(Event::global(
            EventType::ShowFound,
            Message::ShowFound(ShowFoundData {
                event_type: Some(EventType::ShowFound),
                show_id: Some(show_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Show, show_id);
    }

    pub fn episode_found(&mut self, episode_id: Uuid) {
        self.push(Event::global(
            EventType::EpisodeFound,
            Message::EpisodeFound(EpisodeFoundData {
                event_type: Some(EventType::EpisodeFound),
                episode_id: Some(episode_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Episode, episode_id);
    }

    pub fn person_found(&mut self, person_id: Uuid) {
        self.push(Event::global(
            EventType::PersonFound,
            Message::PersonFound(PersonFoundData {
                event_type: Some(EventType::PersonFound),
                person_id: Some(person_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Person, person_id);
    }

    pub fn album_found(&mut self, album_id: Uuid) {
        self.push(Event::global(
            EventType::AlbumFound,
            Message::AlbumFound(AlbumFoundData {
                event_type: Some(EventType::AlbumFound),
                album_id: Some(album_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Album, album_id);
    }

    pub fn book_found(&mut self, book_id: Uuid) {
        self.push(Event::global(
            EventType::BookFound,
            Message::BookFound(BookFoundData {
                event_type: Some(EventType::BookFound),
                book_id: Some(book_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Book, book_id);
    }

    /// A comic series is not searchable by itself, so this is the one "found" without an index event.
    pub fn comic_series_found(&mut self, series_id: Uuid) {
        self.push(Event::global(
            EventType::ComicSeriesFound,
            Message::ComicSeriesFound(ComicSeriesFoundData {
                event_type: Some(EventType::ComicSeriesFound),
                series_id: Some(series_id),
                ..Default::default()
            }),
        ));
    }

    /// A new or changed game: the worker reads PARAM.SFO / the Steam manifest and looks up save paths.
    pub fn game_found(&mut self, game_id: Uuid) {
        self.push(Event::global(
            EventType::GameFound,
            Message::GameFound(GameFoundData {
                event_type: Some(EventType::GameFound),
                game_id: Some(game_id),
                ..Default::default()
            }),
        ));
        self.search_index(SearchEntityType::Game, game_id);
    }

    pub fn search_index(&mut self, entity_type: SearchEntityType, entity_id: Uuid) {
        self.search(entity_type, entity_id, SearchIndexAction::Upsert);
    }

    /// Whatever deletes a searchable row says so here.
    pub fn search_delete(&mut self, entity_type: SearchEntityType, entity_id: Uuid) {
        self.search(entity_type, entity_id, SearchIndexAction::Delete);
    }

    fn search(&mut self, entity_type: SearchEntityType, entity_id: Uuid, action: SearchIndexAction) {
        self.push(Event::global(
            EventType::SearchIndexRequested,
            Message::SearchIndexRequested(SearchIndexRequestedData {
                event_type: Some(EventType::SearchIndexRequested),
                entity_type: Some(entity_type),
                entity_id: Some(entity_id),
                action: Some(action),
                ..Default::default()
            }),
        ));
    }

    pub fn search_reindex(&mut self) {
        self.push(Event::global(
            EventType::SearchReindexRequested,
            Message::SearchReindexRequested(SearchReindexRequestedData {
                event_type: Some(EventType::SearchReindexRequested),
                ..Default::default()
            }),
        ));
    }

    /// A background transcode, on the queue of the directory the file is in.
    pub fn transcode_requested(&mut self, data: TranscodeRequestedData, directory_name: &str) {
        self.push(Event::scoped(
            EventType::TranscodeRequested,
            directory_name,
            Message::TranscodeRequested(Box::new(data)),
        ));
    }
}

/// Whether the file has an analysis event of its own. A game file is covered by its game's
/// `GAME_FOUND`, a downloaded podcast episode by its download.
pub fn has_analysis_event(media_file: &MediaFile) -> bool {
    media_file.game_entity_id.is_none() && media_file.podcast_episode_entity_id.is_none()
}

/// The analysis event of a media file that already has its row: what the scanner publishes when
/// it first registers the file, rebuilt from the row. Which event that is depends on what the
/// file is: audio (track or audiobook chapter), an epub, a comic archive, or video.
pub async fn analysis_event(
    conn: &mut PgConnection,
    directory: &Directory,
    media_file: &MediaFile,
) -> sqlx::Result<Event> {
    let path = Some(media_file.path.clone());
    if media_file.track_entity_id.is_some() || media_file.chapter_entity_id.is_some() {
        let data = AudioFileFoundData {
            event_type: Some(EventType::AudioFileFound),
            directory_entity_uuid: Some(media_file.directory_entity_id),
            track_entity_uuid: media_file.track_entity_id,
            chapter_entity_uuid: media_file.chapter_entity_id,
            path,
            ..Default::default()
        };
        return Ok(Event::scoped(EventType::AudioFileFound, &directory.name, Message::AudioFileFound(data)));
    }
    if let Some(book_id) = media_file.book_entity_id {
        let library_type: Option<String> =
            sqlx::query_scalar("select library_type from library_entity where id = $1")
                .bind(directory.library_entity_id)
                .fetch_optional(&mut *conn)
                .await?;
        let comic_archive =
            library_type.as_deref() == Some("COMIC") && !media_file.path.to_lowercase().ends_with(".epub");
        if comic_archive {
            let data = ComicFileFoundData {
                event_type: Some(EventType::ComicFileFound),
                directory_entity_uuid: Some(directory.id),
                book_entity_uuid: Some(book_id),
                media_file_entity_uuid: Some(media_file.id),
                path,
                ..Default::default()
            };
            return Ok(Event::scoped(EventType::ComicFileFound, &directory.name, Message::ComicFileFound(data)));
        }
        let data = EpubFileFoundData {
            event_type: Some(EventType::EpubFileFound),
            directory_entity_uuid: Some(directory.id),
            book_entity_uuid: Some(book_id),
            media_file_entity_uuid: Some(media_file.id),
            path,
            ..Default::default()
        };
        return Ok(Event::scoped(EventType::EpubFileFound, &directory.name, Message::EpubFileFound(data)));
    }
    let episode_ids: Vec<Uuid> = sqlx::query_scalar(
        "select episode_entity_id from media_file_episode_entity where media_file_entity_id = $1 order by part_number",
    )
    .bind(media_file.id)
    .fetch_all(&mut *conn)
    .await?;
    let data = MediaFileFoundData {
        event_type: Some(EventType::MediaFileFound),
        directory_entity_uuid: Some(directory.id),
        episode_entity_uuid: media_file.episode_entity_id,
        episode_entity_uui_ds: (!episode_ids.is_empty()).then_some(episode_ids),
        movie_entity_uuid: media_file.movie_entity_id,
        path,
        ..Default::default()
    };
    Ok(Event::scoped(EventType::MediaFileFound, &directory.name, Message::MediaFileFound(data)))
}

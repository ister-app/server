//! An audio file is read: streams, duration, tags, credits, cover. Against the real schema, and
//! for every way through the handler at least once with the real ffprobe on a generated file.

mod audio_support;
mod common;

use audio_support as support;
use chrono::NaiveDate;
use common::world::{World, has_ffmpeg};
use ister_core::messaging::Handler;
use ister_db::rows::{Album, MediaFile, Person, Track};
use ister_disk::audio::{Analysis, AudioFileFoundHandler, StreamInfo, probe};
use ister_disk::store::{DirectoryContext, NewImage, insert_image};
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType, SearchIndexAction, SubtitleFormat};
use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData, TranscodeRequestedData};
use uuid::Uuid;

const TWO_IDS: &str = "c44e9c22-ef82-4a77-9bcd-af6c958446d6;b5d6b4f5-0000-4a77-9bcd-af6c958446d6";

/// A track of an album in a music directory, with the row of its file.
struct Music {
    ctx: DirectoryContext,
    artist: Person,
    album: Album,
    track: Track,
    file: MediaFile,
}

impl Music {
    /// `<music-dir>/<relative>` as track `number` of disc `disc` of `album` (`year`) by `artist`.
    async fn create(world: &World, artist: &str, album: &str, year: i32, number: i32, disc: i32, relative: &str) -> Self {
        let ctx = support::directory(world, "MUSIC", "music-dir").await;
        let artist = support::person(world, Some(support::library_id(&ctx)), artist, None).await;
        Self::of_artist(world, ctx, artist, album, year, number, disc, relative).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn of_artist(
        world: &World,
        ctx: DirectoryContext,
        artist: Person,
        album: &str,
        year: i32,
        number: i32,
        disc: i32,
        relative: &str,
    ) -> Self {
        let album = support::album(world, &artist, album, year).await;
        let track = support::track(world, &artist, &album, number, disc).await;
        let file = support::media_file(world, &ctx, relative, Some(track.id), None).await;
        Self { ctx, artist, album, track, file }
    }

    /// Track 1 of "Album" (2024) by "Artist", at `Artist/Album (2024)/01 - Track.flac`.
    async fn plain(world: &World) -> Self {
        Self::create(world, "Artist", "Album", 2024, 1, 1, "Artist/Album (2024)/01 - Track.flac").await
    }

    /// Track 1 of the compilation "VICTORiOUS 2.0" (2012) by `album_artist`.
    async fn compilation(world: &World, album_artist: &str) -> Self {
        let relative = format!("{album_artist}/VICTORiOUS 2.0 (2012)/01 - Take A Hint.flac");
        Self::create(world, album_artist, "VICTORiOUS 2.0", 2012, 1, 1, &relative).await
    }

    fn library(&self) -> Uuid {
        support::library_id(&self.ctx)
    }

    fn message(&self) -> ister_wire::messages::AudioFileFoundData {
        support::message(&self.ctx, &self.file, Some(self.track.id), None)
    }

    /// Runs the handler as if the file carried these tags.
    async fn handle_tags(&self, world: &World, tags: &[(&str, &str)]) {
        handler(world).handle_analyzed(&self.message(), &support::tagged(tags)).await.unwrap();
    }

    /// Runs the handler as if the file carried this artist tag, and returns the credits of the track.
    async fn handle_artist_tag(&self, world: &World, artist_tag: &str) -> Vec<(Uuid, String, i32)> {
        self.handle_tags(world, &[("track", "1"), ("disc", "1"), ("title", "Take A Hint"), ("artist", artist_tag)]).await;
        support::credits(world, self.track.id).await
    }

    async fn track_artist(&self, world: &World) -> Uuid {
        support::track_by_id(world, self.track.id).await.unwrap().person_entity_id
    }
}

fn handler(world: &World) -> AudioFileFoundHandler {
    AudioFileFoundHandler::new(world.deps.clone())
}

fn source_uri(file: &MediaFile) -> Option<String> {
    Some(format!("file://{}", file.path))
}

fn first_of(year: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, 1, 1)
}

fn primary(person: &Person) -> (Uuid, String, i32) {
    (person.id, "PRIMARY".to_string(), 0)
}

fn featured(person: &Person, position: i32) -> (Uuid, String, i32) {
    (person.id, "FEATURED".to_string(), position)
}

#[tokio::test]
async fn handles_audio_file_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(handler(&world).handles(), EventType::AudioFileFound);
    world.close().await;
}

#[tokio::test]
async fn the_streams_and_the_duration_of_the_real_file_are_stored() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::plain(&world).await;
    support::write_audio(&music.file.path, &[("title", "My Track"), ("comment", "Nice song")]);
    // A row of an earlier look at the file, under an index the file does not have.
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
         values ($1, now(), now(), $2, 7, 'mp3', 'AUDIO', 0, 0, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(music.file.id)
    .bind(&music.file.path)
    .execute(world.pool())
    .await
    .unwrap();

    handler(&world).handle(music.message()).await.unwrap();

    assert_eq!(support::media_file_by_id(&world, music.file.id).await.duration_in_milliseconds, Some(1000));
    let streams: Vec<(Option<i32>, String, String, i32, i32, String)> = sqlx::query_as(
        "select stream_index, codec_name, codec_type, width, height, path from media_file_stream_entity
         where media_file_entity_id = $1",
    )
    .bind(music.file.id)
    .fetch_all(world.pool())
    .await
    .unwrap();
    assert_eq!(streams, [(Some(0), "flac".to_string(), "AUDIO".to_string(), 0, 0, music.file.path.clone())]);

    // The tags of the real file: title and comment, no date and no genre.
    assert_eq!(
        support::texts(&world, "track_entity_id", music.track.id).await,
        [(
            Some("My Track".to_string()),
            Some("Nice song".to_string()),
            None,
            None,
            source_uri(&music.file),
            Some("LOCAL_FILE".to_string())
        )]
    );
    // Nothing in the tags names an album, a date or a genre: the album gets no text.
    assert!(support::texts(&world, "album_entity_id", music.album.id).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_second_look_at_the_file_keeps_one_row_per_stream_and_one_text() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::plain(&world).await;
    support::write_audio(&music.file.path, &[("title", "My Track")]);
    handler(&world).handle(music.message()).await.unwrap();
    let first = support::media_file_by_id(&world, music.file.id).await;
    handler(&world).handle(music.message()).await.unwrap();

    assert_eq!(world.count("media_file_stream_entity").await, 1);
    assert_eq!(support::texts(&world, "track_entity_id", music.track.id).await.len(), 1);
    // An unchanged duration is not written again.
    assert_eq!(support::media_file_by_id(&world, music.file.id).await.date_updated, first.date_updated);
    world.close().await;
}

#[tokio::test]
async fn a_file_without_a_row_is_left_alone() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let message = ister_wire::messages::AudioFileFoundData {
        event_type: Some(EventType::AudioFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        track_entity_uuid: Some(Uuid::new_v4()),
        path: Some(format!("{}/Artist/Album/01 - Track.flac", ctx.directory.path)),
        ..Default::default()
    };
    // No row, so the file is never opened: it does not even exist.
    handler(&world).handle(message).await.unwrap();
    assert!(world.sent().is_empty());
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn the_streams_of_the_analysis_become_rows() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    let stream = StreamInfo {
        index: 0,
        codec_name: "flac".into(),
        codec_type: "AUDIO",
        language: Some("eng".into()),
        title: Some("Stereo".into()),
        width: 0,
        height: 0,
    };
    let analysis = Analysis { streams: vec![stream], duration_ms: 180_000, ..Analysis::default() };
    handler(&world).handle_analyzed(&music.message(), &analysis).await.unwrap();

    let row: (Option<i32>, String, String, Option<String>, Option<String>) = sqlx::query_as(
        "select stream_index, codec_name, codec_type, language, title from media_file_stream_entity
         where media_file_entity_id = $1",
    )
    .bind(music.file.id)
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(row, (Some(0), "flac".into(), "AUDIO".into(), Some("eng".into()), Some("Stereo".into())));
    assert_eq!(support::media_file_by_id(&world, music.file.id).await.duration_in_milliseconds, Some(180_000));
    // Tags that were not read change nothing.
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn the_tags_become_the_text_of_the_track() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    music.handle_tags(&world, &[("title", "My Track"), ("comment", "Nice song")]).await;

    assert_eq!(
        support::texts(&world, "track_entity_id", music.track.id).await,
        [(
            Some("My Track".to_string()),
            Some("Nice song".to_string()),
            None,
            None,
            source_uri(&music.file),
            Some("LOCAL_FILE".to_string())
        )]
    );
    let indexed: Vec<SearchIndexRequestedData> = world.sent().iter().filter_map(|m| m.as_message()).collect();
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].entity_type, Some(SearchEntityType::Track));
    assert_eq!(indexed[0].entity_id, Some(music.track.id));
    assert_eq!(indexed[0].action, Some(SearchIndexAction::Upsert));
    world.close().await;
}

#[tokio::test]
async fn a_message_without_a_track_writes_no_text() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    let message = support::message(&music.ctx, &music.file, None, None);
    handler(&world).handle_analyzed(&message, &support::tagged(&[("title", "My Track")])).await.unwrap();
    assert_eq!(world.count("metadata_entity").await, 0);
    assert_eq!(world.count("track_credit_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn the_file_name_is_the_title_of_a_file_without_a_title_tag() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    music.handle_tags(&world, &[]).await;
    // "01 - Track.flac": the extension and the leading number go.
    let texts = support::texts(&world, "track_entity_id", music.track.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("Track"));
    assert_eq!(texts[0].4, source_uri(&music.file));
    world.close().await;
}

#[tokio::test]
async fn tags_never_change_who_the_album_or_the_artist_is() {
    let Some(world) = World::create().await else { return };
    let music =
        Music::create(&world, "FolderArtist", "FolderAlbum", 0, 1, 1, "FolderArtist/FolderAlbum/01 - Track.flac").await;
    music.handle_tags(&world, &[("title", "Track Title"), ("album", "Tag Album (2010)"), ("date", "2010")]).await;

    // The scanners find an album by the name and year of its folder; tags must not move it.
    let album: (String, i32, Uuid, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("select name, release_year, person_entity_id, date_updated from album_entity where id = $1")
            .bind(music.album.id)
            .fetch_one(world.pool())
            .await
            .unwrap();
    assert_eq!(album, ("FolderAlbum".to_string(), 0, music.artist.id, music.album.date_updated));
    assert_eq!(support::person_by_id(&world, music.artist.id).await.name, "FolderArtist");
    assert_eq!(world.count("album_entity").await, 1);

    // What the tags say lands in the texts instead: one row for the track, one for the album.
    let track_texts = support::texts(&world, "track_entity_id", music.track.id).await;
    assert_eq!(track_texts.len(), 1);
    assert_eq!(track_texts[0].0.as_deref(), Some("Track Title"));
    assert_eq!(
        support::texts(&world, "album_entity_id", music.album.id).await,
        [(
            Some("Tag Album (2010)".to_string()),
            None,
            first_of(2010),
            None,
            source_uri(&music.file),
            Some("LOCAL_FILE".to_string())
        )]
    );
    let indexed: Vec<_> = world
        .sent()
        .iter()
        .filter_map(|m| m.as_message::<SearchIndexRequestedData>())
        .map(|m| (m.entity_type, m.entity_id))
        .collect();
    assert_eq!(
        indexed,
        [(Some(SearchEntityType::Track), Some(music.track.id)), (Some(SearchEntityType::Album), Some(music.album.id))]
    );
    world.close().await;
}

#[tokio::test]
async fn an_album_that_has_text_keeps_it() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 0, 1, 1, "Artist/Album/01 - Track.flac").await;
    support::insert_text(&world, "album_entity_id", music.album.id, "Album", None).await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Track Title"), ("date", "2010")]).await;

    // Only the track's own text is written; the album has one.
    let track_texts = support::texts(&world, "track_entity_id", music.track.id).await;
    assert_eq!(track_texts.len(), 1);
    assert_eq!(track_texts[0].0.as_deref(), Some("Track Title"));
    assert_eq!(track_texts[0].2, first_of(2010));
    let album_texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(album_texts.len(), 1);
    assert_eq!((album_texts[0].0.as_deref(), album_texts[0].2), (Some("Album"), None));
    world.close().await;
}

#[tokio::test]
async fn the_track_number_of_the_tag_corrects_that_of_the_path() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 2024, 0, 1, "Artist/Album (2024)/Bring out Your Dead.flac").await;
    music.handle_tags(&world, &[("track", "1"), ("title", "Bring out Your Dead")]).await;

    // The file is re-pointed at the track the tag says it is, and its text follows it there.
    let file = support::media_file_by_id(&world, music.file.id).await;
    let correct = support::track_by_id(&world, file.track_entity_id.unwrap()).await.unwrap();
    assert_ne!(correct.id, music.track.id);
    assert_eq!((correct.number, correct.disc_number), (1, 1));
    assert_eq!((correct.album_entity_id, correct.person_entity_id), (music.album.id, music.artist.id));
    let texts = support::texts(&world, "track_entity_id", correct.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("Bring out Your Dead"));
    // No file is the numberless track any more.
    assert!(support::track_by_id(&world, music.track.id).await.is_none());
    world.close().await;
}

#[tokio::test]
async fn a_track_another_file_still_is_stays_when_this_file_leaves_it() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 2024, 2, 1, "Artist/Album (2024)/02 - One.flac").await;
    support::media_file(&world, &music.ctx, "Artist/Album (2024)/02 - Other.flac", Some(music.track.id), None).await;
    music.handle_tags(&world, &[("track", "5"), ("disc", "1"), ("title", "One")]).await;

    assert!(support::track_by_id(&world, music.track.id).await.is_some());
    let file = support::media_file_by_id(&world, music.file.id).await;
    assert_eq!(support::track_by_id(&world, file.track_entity_id.unwrap()).await.unwrap().number, 5);
    world.close().await;
}

#[tokio::test]
async fn the_artist_tag_names_the_performer_of_the_track() {
    let Some(world) = World::create().await else { return };
    let music =
        Music::create(&world, "Various Artists", "Album", 2017, 1, 1, "Various Artists/Album (2017)/01 - X.flac").await;
    music
        .handle_tags(
            &world,
            &[("track", "1"), ("disc", "1"), ("title", "SUBEME LA RADIO"), ("artist", "Enrique Iglesias")],
        )
        .await;

    // The performer of the tag replaces the album artist of the path on the track.
    let performer = support::person_named(&world, "Enrique Iglesias").await.unwrap();
    assert_eq!(performer.library_entity_id, Some(music.library()));
    assert_eq!(music.track_artist(&world).await, performer.id);
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&performer)]);
    // The album keeps its own artist: that is how the cover and NFO scanners find it.
    let album_artist: Uuid = sqlx::query_scalar("select person_entity_id from album_entity where id = $1")
        .bind(music.album.id)
        .fetch_one(world.pool())
        .await
        .unwrap();
    assert_eq!(album_artist, music.artist.id);
    // A new artist is announced, so that its own texts and portrait are looked up.
    assert!(world.sent().iter().any(|m| m.queue == "app.ister.server.PersonFound"));
    world.close().await;
}

#[tokio::test]
async fn the_primary_artist_and_the_featured_guest_of_the_real_file_are_credited() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music =
        Music::create(&world, "Various Artists", "Album", 2003, 1, 1, "Various Artists/Album (2003)/01 - Breathe.mp3").await;
    support::write_audio(
        &music.file.path,
        &[("track", "1"), ("disc", "1"), ("title", "Breathe"), ("artist", "Blu Cantrell ft. Sean Paul")],
    );
    handler(&world).handle(music.message()).await.unwrap();

    // The guest never becomes the track artist, but is credited next to the primary one.
    let blu = support::person_named(&world, "Blu Cantrell").await.unwrap();
    let sean = support::person_named(&world, "Sean Paul").await.unwrap();
    assert_eq!(music.track_artist(&world).await, blu.id);
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&blu), featured(&sean, 1)]);
    assert!(support::person_named(&world, "Blu Cantrell ft. Sean Paul").await.is_none());
    world.close().await;
}

#[tokio::test]
async fn stale_credits_are_rewritten_instead_of_doubled() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Anouk", "Album", 2024, 1, 1, "Anouk/Album (2024)/01 - Nobody's Wife.flac").await;
    let wrong = support::person(&world, Some(music.library()), "Typo Artist", None).await;
    support::insert_credit(&world, music.track.id, music.artist.id, "PRIMARY", 0).await;
    support::insert_credit(&world, music.track.id, wrong.id, "FEATURED", 1).await;
    let tags = [("track", "1"), ("disc", "1"), ("title", "Nobody's Wife"), ("artist", "Anouk")];
    music.handle_tags(&world, &tags).await;

    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist)]);
    // And once more: the same tag leaves the same single row.
    music.handle_tags(&world, &tags).await;
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist)]);
    assert_eq!(world.count("track_credit_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_credit_that_changes_place_is_updated() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Anouk", "Album", 2024, 1, 1, "Anouk/Album (2024)/01 - Duet.flac").await;
    let guest = support::person(&world, Some(music.library()), "Guest", None).await;
    // Once credited the other way round.
    support::insert_credit(&world, music.track.id, guest.id, "PRIMARY", 0).await;
    support::insert_credit(&world, music.track.id, music.artist.id, "FEATURED", 1).await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Duet"), ("artist", "Anouk feat. Guest")]).await;

    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist), featured(&guest, 1)]);
    assert_eq!(world.count("track_credit_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn the_track_artist_stays_when_the_tag_names_it_or_is_missing() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Track Title"), ("artist", "Artist")]).await;

    let track = support::track_by_id(&world, music.track.id).await.unwrap();
    assert_eq!(track.person_entity_id, music.artist.id);
    assert_eq!(track.date_updated, music.track.date_updated);
    assert_eq!(world.count("person_entity").await, 1);
    assert!(!world.sent().iter().any(|m| m.queue == "app.ister.server.PersonFound"));

    // Without an artist tag the credits are not touched either.
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Track Title")]).await;
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist)]);
    assert_eq!(world.count("person_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_blank_artist_tag_is_ignored() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Track Title"), ("artist", "   ")]).await;
    assert_eq!(music.track_artist(&world).await, music.artist.id);
    assert_eq!(world.count("person_entity").await, 1);
    assert_eq!(world.count("track_credit_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn the_hls_output_of_the_file_is_deleted() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    let hls = world.tmp.path().join("tmp").join(music.file.id.to_string());
    std::fs::create_dir_all(hls.join("nested")).unwrap();
    std::fs::write(hls.join("segment.ts"), "fake ts content").unwrap();
    std::fs::write(hls.join("nested").join("more.ts"), "fake").unwrap();
    let other = world.tmp.path().join("tmp").join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&other).unwrap();

    let message = support::message(&music.ctx, &music.file, None, None);
    handler(&world).handle_analyzed(&message, &Analysis::default()).await.unwrap();
    assert!(!hls.exists());
    assert!(other.exists());
    world.close().await;
}

/// An audiobook chapter `Author/Book/001_Chapter.mp3` with the row of its file.
async fn chapter_file(world: &World) -> (DirectoryContext, ister_db::rows::Book, ister_db::rows::Chapter, MediaFile) {
    let ctx = support::directory(world, "BOOK", "books-dir").await;
    let author = support::person(world, Some(support::library_id(&ctx)), "Author", None).await;
    let book = support::book(world, &author, "Book").await;
    let chapter = support::chapter(world, &author, &book, 1).await;
    let file = support::media_file(world, &ctx, "Author/Book/001_Chapter.mp3", None, Some(chapter.id)).await;
    (ctx, book, chapter, file)
}

#[tokio::test]
async fn the_title_tag_of_the_real_file_is_the_title_of_the_chapter() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let (ctx, _book, chapter, file) = chapter_file(&world).await;
    support::write_audio(&file.path, &[("title", "Chapter One"), ("track", "9"), ("album", "Book"), ("artist", "Author")]);
    handler(&world).handle(support::message(&ctx, &file, None, Some(chapter.id))).await.unwrap();

    assert_eq!(
        support::texts(&world, "chapter_entity_id", chapter.id).await,
        [(Some("Chapter One".to_string()), None, None, None, source_uri(&file), Some("LOCAL_FILE".to_string()))]
    );
    // A chapter keeps the number of its path, and nothing but its title is taken from the tags.
    assert_eq!(world.count("metadata_entity").await, 1);
    assert_eq!(world.count("chapter_entity").await, 1);
    let number: i32 =
        sqlx::query_scalar("select number from chapter_entity where id = $1").bind(chapter.id).fetch_one(world.pool()).await.unwrap();
    assert_eq!(number, 1);
    world.close().await;
}

#[tokio::test]
async fn the_title_of_a_chapter_is_replaced_and_falls_back_to_the_file_name() {
    let Some(world) = World::create().await else { return };
    let (ctx, _book, chapter, file) = chapter_file(&world).await;
    let message = support::message(&ctx, &file, None, Some(chapter.id));
    handler(&world).handle_analyzed(&message, &support::tagged(&[("title", "Chapter One")])).await.unwrap();
    handler(&world).handle_analyzed(&message, &support::tagged(&[])).await.unwrap();
    let texts = support::texts(&world, "chapter_entity_id", chapter.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("001_Chapter"));
    world.close().await;
}

#[tokio::test]
async fn a_chapter_that_is_gone_gets_no_text() {
    let Some(world) = World::create().await else { return };
    let (ctx, _book, _chapter, file) = chapter_file(&world).await;
    let message = support::message(&ctx, &file, None, Some(Uuid::new_v4()));
    handler(&world).handle_analyzed(&message, &support::tagged(&[("title", "Chapter One")])).await.unwrap();
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn a_track_that_is_gone_gets_no_text() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    let message = support::message(&music.ctx, &music.file, Some(Uuid::new_v4()), None);
    handler(&world).handle_analyzed(&message, &support::tagged(&[("title", "My Track"), ("album", "Album")])).await.unwrap();
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

fn image_found(world: &World) -> Vec<(String, ImageFoundData)> {
    world.sent().into_iter().filter_map(|m| m.as_message().map(|data| (m.queue, data))).collect()
}

#[tokio::test]
async fn the_picture_in_the_real_file_becomes_the_cover_of_its_album() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::create(&world, "Artist", "Album", 2024, 1, 1, "Artist/Album (2024)/01 - Track.mp3").await;
    support::write_audio_with_cover(&music.file.path);
    handler(&world).handle(support::message(&music.ctx, &music.file, None, None)).await.unwrap();

    let sent = image_found(&world);
    assert_eq!(sent.len(), 1);
    let (queue, data) = &sent[0];
    assert_eq!(queue, "app.ister.server.ImageFound.test-node-cache-directory");
    assert_eq!(data.event_type, Some(EventType::ImageFound));
    assert_eq!(data.directory_entity_id, Some(world.cache.id));
    assert_eq!(data.album_entity_id, Some(music.album.id));
    assert_eq!(data.book_entity_id, None);
    assert_eq!(data.image_type, Some(ImageType::Cover));
    assert_eq!(data.source_uri, source_uri(&music.file));
    let cover = format!("{}/album-covers/{}/cover.jpg", world.cache.path, music.album.id);
    assert_eq!(data.path.as_deref(), Some(cover.as_str()));
    // A JPEG, and nothing left behind in the tmp directory.
    assert_eq!(std::fs::read(&cover).unwrap()[..2], [0xFF, 0xD8]);
    let left: Vec<_> = std::fs::read_dir(world.tmp.path().join("tmp")).unwrap().collect();
    assert!(left.is_empty());
    // The picture is not a stream of the file.
    let codecs: Vec<String> = sqlx::query_scalar("select codec_name from media_file_stream_entity")
        .fetch_all(world.pool())
        .await
        .unwrap();
    assert_eq!(codecs, ["mp3"]);
    world.close().await;
}

#[tokio::test]
async fn an_album_that_has_artwork_keeps_it() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::create(&world, "Artist", "Album", 2024, 1, 1, "Artist/Album (2024)/01 - Track.mp3").await;
    support::write_audio_with_cover(&music.file.path);
    let mut conn = world.pool().acquire().await.unwrap();
    let image = NewImage {
        directory_id: world.cache.id,
        path: "/cache/cover.jpg",
        album_id: Some(music.album.id),
        ..Default::default()
    };
    insert_image(&mut conn, &image).await.unwrap();
    drop(conn);
    handler(&world).handle(support::message(&music.ctx, &music.file, None, None)).await.unwrap();

    assert!(image_found(&world).is_empty());
    assert!(!std::path::Path::new(&world.cache.path).join("album-covers").exists());
    world.close().await;
}

#[tokio::test]
async fn the_picture_in_a_chapter_file_becomes_the_cover_of_its_book() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let (ctx, book, _chapter, file) = chapter_file(&world).await;
    support::write_audio_with_cover(&file.path);
    handler(&world).handle(support::message(&ctx, &file, None, None)).await.unwrap();

    let sent = image_found(&world);
    assert_eq!(sent.len(), 1);
    let (queue, data) = &sent[0];
    assert_eq!(queue, "app.ister.server.ImageFound.test-node-cache-directory");
    assert_eq!(data.book_entity_id, Some(book.id));
    assert_eq!(data.album_entity_id, None);
    assert_eq!(data.path, Some(format!("{}/book-covers/{}/cover.jpg", world.cache.path, book.id)));
    world.close().await;
}

#[tokio::test]
async fn a_picture_that_cannot_be_read_is_no_cover_and_no_failure() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::plain(&world).await;
    // The file has no picture, whatever the analysis claims: ffmpeg finds nothing to write.
    support::write_audio(&music.file.path, &[]);
    let analysis = Analysis { attached_picture: true, duration_ms: 1000, ..Analysis::default() };
    handler(&world).handle_analyzed(&support::message(&music.ctx, &music.file, None, None), &analysis).await.unwrap();

    assert!(image_found(&world).is_empty());
    let left: Vec<_> = std::fs::read_dir(world.tmp.path().join("tmp")).unwrap().collect();
    assert!(left.is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_file_of_neither_an_album_nor_a_book_has_no_cover_to_give() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let file = support::media_file(&world, &ctx, "loose.mp3", None, None).await;
    let analysis = Analysis { attached_picture: true, duration_ms: 1000, ..Analysis::default() };
    handler(&world).handle_analyzed(&support::message(&ctx, &file, None, None), &analysis).await.unwrap();
    assert!(image_found(&world).is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_file_without_any_number_gets_its_place_among_the_files_of_the_album() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 2024, 0, 1, "Artist/Album (2024)/Some Track.flac").await;
    music.handle_tags(&world, &[("title", "Some Track")]).await;

    // The file is the first of the album, so it becomes track 1 and the numberless track goes.
    let file = support::media_file_by_id(&world, music.file.id).await;
    let correct = support::track_by_id(&world, file.track_entity_id.unwrap()).await.unwrap();
    assert_eq!((correct.number, correct.disc_number), (1, 1));
    assert!(support::track_by_id(&world, music.track.id).await.is_none());
    let deleted: Vec<_> = world
        .sent()
        .iter()
        .filter_map(|m| m.as_message::<SearchIndexRequestedData>())
        .filter(|m| m.action == Some(SearchIndexAction::Delete))
        .map(|m| (m.entity_type, m.entity_id))
        .collect();
    assert_eq!(deleted, [(Some(SearchEntityType::Track), Some(music.track.id))]);
    world.close().await;
}

#[tokio::test]
async fn the_place_of_a_numberless_file_follows_the_order_of_the_paths() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 2024, 0, 1, "Artist/Album (2024)/B side.flac").await;
    let first = support::track(&world, &music.artist, &music.album, 1, 1).await;
    support::media_file(&world, &music.ctx, "Artist/Album (2024)/A side.flac", Some(first.id), None).await;
    music.handle_tags(&world, &[]).await;

    let file = support::media_file_by_id(&world, music.file.id).await;
    assert_eq!(support::track_by_id(&world, file.track_entity_id.unwrap()).await.unwrap().number, 2);
    world.close().await;
}

#[tokio::test]
async fn the_playlists_of_the_file_are_asked_for() {
    let Some(world) = World::create().await else { return };
    let music = Music::plain(&world).await;
    let message = support::message(&music.ctx, &music.file, None, None);
    handler(&world).handle_analyzed(&message, &Analysis { duration_ms: 1000, ..Analysis::default() }).await.unwrap();

    // Playlists only, so that the first play finds them; no pass is started.
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.TranscodeRequested.music-dir");
    let data: TranscodeRequestedData = sent[0].as_message().unwrap();
    assert_eq!(data.event_type, Some(EventType::TranscodeRequested));
    assert_eq!(data.media_file_id, Some(music.file.id));
    assert_eq!(data.direct, Some(true));
    assert_eq!(data.transcode, Some(true));
    assert_eq!(data.subtitle_format, Some(SubtitleFormat::Webvtt));
    assert_eq!(data.pre_transcode, None);
    world.close().await;
}

#[tokio::test]
async fn a_loose_single_in_the_artist_folder_does_not_title_the_folder() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Artist", 0, 1, 1, "Artist/01 - Numb.mp3").await;
    music
        .handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Numb"), ("album", "Numb"), ("date", "2018")])
        .await;

    // The container album holds every loose single of the artist, so the album tag of one of
    // them must not title it: only the track's own text is written.
    let texts = support::texts(&world, "track_entity_id", music.track.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("Numb"));
    assert!(support::texts(&world, "album_entity_id", music.album.id).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_flat_album_whose_tag_names_the_folder_gets_its_real_title() {
    let Some(world) = World::create().await else { return };
    let relative = "200 KM_H In The Wrong Lane/01 - A Simple Motion.mp3";
    let music = Music::create(&world, "t.A.T.u.", "200 KM_H In The Wrong Lane", 0, 1, 1, relative).await;
    music
        .handle_tags(
            &world,
            &[
                ("track", "1"),
                ("disc", "1"),
                ("title", "A Simple Motion"),
                ("album", "200 KM/H In The Wrong Lane"),
                ("date", "2003"),
            ],
        )
        .await;

    // The tag names the folder, only with the "/" a folder cannot hold: it is the real title.
    let texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("200 KM/H In The Wrong Lane"));
    assert_eq!(world.count("metadata_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn album_text_left_by_a_file_that_is_gone_is_replaced() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 0, 1, 1, "Artist/Album/01 - Track.flac").await;
    support::insert_text(&world, "album_entity_id", music.album.id, "Numb", Some("file:///music/Artist/01 - Numb.mp3"))
        .await;
    let tags = [("track", "1"), ("disc", "1"), ("title", "Track Title"), ("album", "Album"), ("date", "2010")];
    music.handle_tags(&world, &tags).await;

    // The row named the album after a track that no longer lives in it: replaced, not kept.
    let texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("Album"));
    assert_eq!(texts[0].4, source_uri(&music.file));

    // The row of a file that is still in the album stays, whatever a sibling's tags say.
    let sibling = support::track(&world, &music.artist, &music.album, 2, 1).await;
    let other = support::media_file(&world, &music.ctx, "Artist/Album/02 - Other.flac", Some(sibling.id), None).await;
    let message = support::message(&music.ctx, &other, Some(sibling.id), None);
    let other_tags = [("track", "2"), ("disc", "1"), ("title", "Other"), ("album", "Another Name")];
    handler(&world).handle_analyzed(&message, &support::tagged(&other_tags)).await.unwrap();
    let texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("Album"));
    world.close().await;
}

#[tokio::test]
async fn album_text_of_a_provider_is_never_replaced_by_tags() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 0, 1, 1, "Artist/Album/01 - Track.flac").await;
    support::insert_text(&world, "album_entity_id", music.album.id, "From MusicBrainz", Some("musicbrainz://x")).await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "T"), ("album", "Album")]).await;
    let texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.as_deref(), Some("From MusicBrainz"));
    world.close().await;
}

#[tokio::test]
async fn a_file_in_s3_records_its_uri_as_the_source() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let ctx = world.s3_directory("music-s3", &library, "music").await;
    let artist = support::person(&world, Some(library.id), "Artist", None).await;
    let music =
        Music::of_artist(&world, ctx, artist, "Album", 0, 1, 1, "Artist/Album/01 - Track.flac").await;
    assert_eq!(music.file.path, "s3://media/music/Artist/Album/01 - Track.flac");
    // Text a file of the album left that is no longer there, in S3 as well.
    support::insert_text(&world, "album_entity_id", music.album.id, "Old", Some("s3://media/music/Artist/Album/00 - Gone.flac"))
        .await;
    music.handle_tags(&world, &[("track", "1"), ("disc", "1"), ("title", "Track Title"), ("album", "Album")]).await;

    let uri = Some(music.file.path.clone());
    let track_texts = support::texts(&world, "track_entity_id", music.track.id).await;
    assert_eq!((track_texts[0].0.as_deref(), &track_texts[0].4, &track_texts[0].5), (Some("Track Title"), &uri, &None));
    let album_texts = support::texts(&world, "album_entity_id", music.album.id).await;
    assert_eq!(album_texts.len(), 1);
    assert_eq!((album_texts[0].0.as_deref(), &album_texts[0].4), (Some("Album"), &uri));
    assert!(world.sent().iter().any(|m| m.queue == "app.ister.server.TranscodeRequested.music-s3"));
    world.close().await;
}

#[tokio::test]
async fn a_duet_is_split_when_both_singers_are_known() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Victorious Cast").await;
    let victoria = support::person(&world, Some(music.library()), "Victoria Justice", None).await;
    // Known from the cast of a film only: no library yet.
    let elizabeth = support::person(&world, None, "Elizabeth Gillies", None).await;

    let credits = music.handle_artist_tag(&world, "Victoria Justice & Elizabeth Gillies").await;
    assert_eq!(music.track_artist(&world).await, victoria.id);
    assert_eq!(credits, [primary(&victoria), featured(&elizabeth, 1)]);
    assert!(support::person_named(&world, "Victoria Justice & Elizabeth Gillies").await.is_none());
    // Singing on a track of this library makes her an artist of it.
    assert_eq!(support::person_by_id(&world, elizabeth.id).await.library_entity_id, Some(music.library()));
    world.close().await;
}

#[tokio::test]
async fn a_band_whose_second_half_is_nobody_stays_whole() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Various Artists").await;
    support::person(&world, Some(music.library()), "Mumford", None).await;

    let credits = music.handle_artist_tag(&world, "Mumford & Sons").await;
    let band = support::person_named(&world, "Mumford & Sons").await.unwrap();
    assert_eq!(music.track_artist(&world).await, band.id);
    assert_eq!(credits, [primary(&band)]);
    assert!(support::person_named(&world, "Sons").await.is_none());
    world.close().await;
}

#[tokio::test]
async fn an_act_that_has_albums_stays_whole() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Various Artists").await;
    let act = support::person(&world, Some(music.library()), "Selena Gomez & The Scene", None).await;
    support::album(&world, &act, "A Year Without Rain", 2010).await;
    // Both halves are known people too, which would otherwise make it a duet.
    support::person(&world, Some(music.library()), "Selena Gomez", None).await;
    support::person(&world, Some(music.library()), "The Scene", None).await;

    let credits = music.handle_artist_tag(&world, "Selena Gomez & The Scene").await;
    assert_eq!(music.track_artist(&world).await, act.id);
    assert_eq!(credits, [primary(&act)]);
    world.close().await;
}

#[tokio::test]
async fn a_known_name_without_albums_is_a_duet_of_known_people() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Various Artists").await;
    support::person(&world, Some(music.library()), "Selena Gomez & The Scene", None).await;
    let selena = support::person(&world, Some(music.library()), "Selena Gomez", None).await;
    let scene = support::person(&world, Some(music.library()), "The Scene", None).await;

    let credits = music.handle_artist_tag(&world, "Selena Gomez & The Scene").await;
    assert_eq!(credits, [primary(&selena), featured(&scene, 1)]);
    world.close().await;
}

#[tokio::test]
async fn a_guest_whose_musicbrainz_id_is_in_the_tags_is_credited() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Mumford & Sons").await;
    music
        .handle_tags(
            &world,
            &[
                ("track", "1"),
                ("title", "Rubber Band Man"),
                ("ARTIST", "Mumford & Sons with Hozier"),
                ("MUSICBRAINZ_ARTISTID", TWO_IDS),
            ],
        )
        .await;

    // Two ids, and "with" is the only place the credit can be cut in two: Hozier is believed
    // although the server never heard of him.
    let hozier = support::person_named(&world, "Hozier").await.unwrap();
    assert_eq!(music.track_artist(&world).await, music.artist.id);
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist), featured(&hozier, 1)]);
    world.close().await;
}

#[tokio::test]
async fn the_artists_tag_of_the_real_file_lists_who_is_credited() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::compilation(&world, "Mumford & Sons").await;
    support::write_audio(
        &music.file.path,
        &[
            ("track", "1"),
            ("title", "Rubber Band Man"),
            ("artist", "Mumford & Sons with Hozier"),
            ("ARTISTS", "Mumford & Sons;Hozier"),
            ("MUSICBRAINZ_ARTISTID", TWO_IDS),
        ],
    );
    handler(&world).handle(music.message()).await.unwrap();

    let hozier = support::person_named(&world, "Hozier").await.unwrap();
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist), featured(&hozier, 1)]);
    world.close().await;
}

#[tokio::test]
async fn the_reading_whose_artists_are_known_is_chosen() {
    let Some(world) = World::create().await else { return };
    let music = Music::compilation(&world, "Tyler, The Creator").await;
    let kali = support::person(&world, Some(music.library()), "Kali Uchis", None).await;
    music
        .handle_tags(
            &world,
            &[
                ("track", "1"),
                ("title", "See You Again"),
                ("ARTIST", "Tyler, The Creator & Kali Uchis"),
                ("MUSICBRAINZ_ARTISTID", TWO_IDS),
            ],
        )
        .await;

    // "Tyler" + "The Creator & Kali Uchis" is the other way to read two artists into it.
    assert_eq!(support::credits(&world, music.track.id).await, [primary(&music.artist), featured(&kali, 1)]);
    assert_eq!(world.count("person_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn a_disc_that_was_the_track_number_is_taken_back() {
    let Some(world) = World::create().await else { return };
    // "03-7 rings" was read as disc 3, track 7.
    let music = Music::create(&world, "Artist", "Album", 2024, 7, 3, "Artist/Album (2024)/03-7 rings.flac").await;
    music.handle_tags(&world, &[("track", "3"), ("title", "7 rings"), ("ARTIST", "Artist")]).await;

    let file = support::media_file_by_id(&world, music.file.id).await;
    let right = support::track_by_id(&world, file.track_entity_id.unwrap()).await.unwrap();
    assert_eq!((right.number, right.disc_number), (3, 1));
    assert_eq!(support::credits(&world, right.id).await, [primary(&music.artist)]);
    assert!(support::track_by_id(&world, music.track.id).await.is_none());
    world.close().await;
}

#[tokio::test]
async fn what_a_user_did_with_a_track_follows_its_file_to_the_right_number() {
    let Some(world) = World::create().await else { return };
    let music = Music::create(&world, "Artist", "Album", 2024, 0, 1, "Artist/Album (2024)/Song.flac").await;
    let user = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, email)
         values ($1, now(), now(), 'u1', 'User', 'user@example.org')",
    )
    .bind(user)
    .execute(world.pool())
    .await
    .unwrap();
    sqlx::query(
        "insert into rating_entity (id, date_created, date_updated, user_entity_id, track_entity_id, value)
         values ($1, now(), now(), $2, $3, 5)",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(music.track.id)
    .execute(world.pool())
    .await
    .unwrap();
    music.handle_tags(&world, &[("track", "4"), ("disc", "1"), ("title", "Song")]).await;

    let file = support::media_file_by_id(&world, music.file.id).await;
    let rated: Uuid = sqlx::query_scalar("select track_entity_id from rating_entity where user_entity_id = $1")
        .bind(user)
        .fetch_one(world.pool())
        .await
        .unwrap();
    assert_eq!(Some(rated), file.track_entity_id);
    world.close().await;
}

#[tokio::test]
async fn a_file_whose_streams_tell_no_duration_is_decoded_to_find_it() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let path = world.tmp.path().join("tone.flac");
    support::write_audio(path.to_str().unwrap(), &[]);
    let duration = probe::duration_by_decoding(&world.deps.ffmpeg, path.to_str().unwrap()).await.unwrap();
    assert_eq!(duration, 1000);
    assert!(probe::duration_by_decoding(&world.deps.ffmpeg, "/nowhere/at/all.flac").await.is_err());
    world.close().await;
}

#[tokio::test]
async fn a_file_that_cannot_be_opened_fails_and_may_be_tried_again() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let music = Music::plain(&world).await;
    // The row is there, the file is not.
    let error = handler(&world).handle(music.message()).await.unwrap_err();
    assert!(error.is_retryable());
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

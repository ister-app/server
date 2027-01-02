//! What each scanner writes for a file it wants: the rows of what the path names, the row of the
//! file itself, and the event that has the file read.
//!
//! A scanner stops at a row that is already there, so a rescan never reads an unchanged file
//! again. Each scanner runs in a transaction of its own and its events leave after the commit;
//! whatever has to be read from the file or the storage is read before the transaction opens.

use chrono::{DateTime, Local, Utc};
use futures_util::TryStreamExt;
use ister_core::HandlerError;
use ister_db::rows::{Game, MediaFile, OtherPathFile, PhotoAsset, PhotoRoot};
use ister_domain::scanner as rows;
use ister_storage::{ObjectRef, ObjectStoreRegistry};
use ister_wire::EventType;
use ister_wire::messages::{
    AudioFileFoundData, ComicFileFoundData, DetectSegmentsData, EpubFileFoundData, ImageFoundData,
    MediaFileFoundData, NfoFileFoundData, PhotoFileFoundData, SubtitleFileFoundData,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::DiskDeps;
use crate::events::Events;
use crate::games::{self, SteamManifest, TreeStats};
use crate::path_strings;
use crate::scanner::scanners::{
    AlbumIdentity, BookIdentity, ComicFollowUp, Found, FoundComicVolume, FoundFolderGame, FoundImage, FoundPhoto,
    FoundTrack, GameIdentity, ImageOwner, ScannerKind, is_sibling_audio,
};
use crate::scanner::artist_tag;
use crate::store::{self, DirectoryContext, NewImage, NewMediaFile};
use crate::types::{GameForm, PathFileType, PhotoKind};
use crate::{ffprobe, text};

/// The version of the intro/outro detector; a file whose stored version is lower is offered to
/// it again.
pub const SEGMENT_DETECTOR_VERSION: i32 = 4;

/// Has one scanner register one file, and sends what that gives rise to.
pub async fn analyze(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    scanner: ScannerKind,
    path: &str,
    size: i64,
) -> Result<(), HandlerError> {
    let found = scanner.find(&ctx.scan, path);
    match (scanner, found) {
        (ScannerKind::MediaFile, Some(found @ (Found::Movie { .. } | Found::Episodes { .. }))) => {
            media_file(deps, ctx, path, size, found).await
        }
        (ScannerKind::MediaFile, _) => Err(HandlerError::permanent("Only EPISODE or MOVIE is supported")),
        (_, Some(Found::Image(image))) => self::image(deps, ctx, path, image).await,
        (_, Some(Found::OtherPathFile(kind))) => other_path_file(deps, ctx, path, kind).await,
        (_, Some(Found::Track(track))) => self::track(deps, ctx, path, size, track).await,
        (_, Some(Found::Chapter { book, chapter_number })) => chapter(deps, ctx, path, size, book, chapter_number).await,
        (_, Some(Found::Epub { book })) => epub(deps, ctx, path, size, book).await,
        (_, Some(Found::ComicVolume(volume))) => comic_volume(deps, ctx, path, size, volume).await,
        (_, Some(Found::GameFile { game, form, entry_file })) => {
            game_file(deps, ctx, path, size, game, form, entry_file).await
        }
        (_, Some(Found::FolderGame(game))) => folder_game(deps, ctx, path, game).await,
        (_, Some(Found::Photo(_))) => register_photo(deps, ctx, path, size, None).await.map(|_| ()),
        (_, Some(Found::Movie { .. } | Found::Episodes { .. })) | (_, None) => Ok(()),
    }
}

async fn media_file(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    found: Found,
) -> Result<(), HandlerError> {
    let library_id = ctx.library_id()?;
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let mut episodes = Vec::new();
    let mut movie_id = None;
    match found {
        Found::Episodes { show, year, season, episodes: numbers } => {
            for number in numbers {
                let episode =
                    rows::get_or_create_episode(&mut tx, events.domain(), library_id, &show, year, season, number)
                        .await?;
                episodes.push(episode);
            }
        }
        Found::Movie { name, year } => {
            movie_id = Some(rows::get_or_create_movie(&mut tx, events.domain(), library_id, &name, year).await?.id);
        }
        _ => {}
    }
    // The media file points at the first episode of the file; the others of a multi-episode
    // file are linked through media_file_episode_entity.
    let episode_id = episodes.first().map(|episode| episode.id);
    let season_id = episodes.first().map(|episode| episode.season_entity_id);
    let episode_ids: Vec<Uuid> = episodes.iter().map(|episode| episode.id).collect();
    let found_event = |episode_ids: Option<Vec<Uuid>>, movie_id: Option<Uuid>, video_format_only: bool| {
        MediaFileFoundData {
            event_type: Some(EventType::MediaFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            episode_entity_uuid: episode_id,
            episode_entity_uui_ds: episode_ids,
            movie_entity_uuid: movie_id,
            path: Some(path.to_string()),
            video_format_only,
            ..Default::default()
        }
    };
    let all_or_none = (!episode_ids.is_empty()).then(|| episode_ids.clone());
    let directory_name = ctx.directory.name.as_str();
    match store::find_media_file(&mut tx, ctx.directory.id, path).await? {
        None => {
            let file = NewMediaFile { directory_id: ctx.directory.id, path, size, movie_id, episode_id, ..Default::default() };
            let file = store::insert_media_file(&mut tx, &file).await?;
            create_episode_links(&mut tx, file.id, &episode_ids).await?;
            events.push_scoped(EventType::MediaFileFound, directory_name, &found_event(all_or_none, movie_id, false));
        }
        // One backfill per file per rescan, in this order, for files from before a feature.
        // Each is idempotent, so a few rescans converge without flooding the analysis.
        Some(file) => {
            let state = &deps.scan_state;
            if episode_ids.len() > 1 && !has_episode_links(&mut tx, file.id).await? {
                tracing::info!("Backfilling multi-episode links for {path}");
                create_episode_links(&mut tx, file.id, &episode_ids).await?;
                events.push_scoped(
                    EventType::MediaFileFound,
                    directory_name,
                    &found_event(Some(episode_ids.clone()), None, false),
                );
            } else if deps.scan.crop_detect_backfill
                && !state.crop_detect().contains(file.id)
                && has_video_stream_without(&mut tx, file.id, "crop_width").await?
            {
                // Null crop columns mean detection never ran: "no bars" is stored as the full frame.
                state.crop_detect().first(file.id);
                tracing::info!("Detecting baked-in black bars for {path}");
                events.push_scoped(EventType::MediaFileFound, directory_name, &found_event(all_or_none, movie_id, false));
            } else if deps.scan.video_format_backfill
                && !state.video_format().contains(file.id)
                && has_video_stream_without(&mut tx, file.id, "pix_fmt").await?
            {
                // A null pixel format was never read: what ffprobe cannot tell is stored as "unknown".
                state.video_format().first(file.id);
                tracing::info!("Reading the video format of {path}");
                events.push_scoped(EventType::MediaFileFound, directory_name, &found_event(all_or_none, movie_id, true));
            } else if let Some(season_id) = season_id.filter(|_| {
                deps.scan.segment_detect_backfill && needs_segment_detect(&file)
            }) && state.segment_detect().first(season_id)
            {
                // Once per season: the detection covers the other episodes of the season itself.
                tracing::info!("Detecting intro/outro segments for the season of {path}");
                let data = DetectSegmentsData {
                    event_type: Some(EventType::DetectSegments),
                    season_entity_uuid: Some(season_id),
                    directory_entity_uuid: Some(ctx.directory.id),
                    ..Default::default()
                };
                events.push_scoped(EventType::DetectSegments, directory_name, &data);
            }
        }
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// Whether intro/outro detection, at the current version, never ran for an analyzed file. A file
/// that was not analyzed yet gets its detection from the analysis.
fn needs_segment_detect(file: &MediaFile) -> bool {
    file.duration_in_milliseconds.unwrap_or(0) > 0
        && file.segment_detector_version.is_none_or(|version| version < SEGMENT_DETECTOR_VERSION)
}

async fn has_episode_links(conn: &mut PgConnection, media_file_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists(select 1 from media_file_episode_entity where media_file_entity_id = $1)")
        .bind(media_file_id)
        .fetch_one(conn)
        .await
}

/// Whether the file has a video stream one of whose later-added columns was never written.
async fn has_video_stream_without(conn: &mut PgConnection, media_file_id: Uuid, column: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(ister_db::sql(format!(
        "select exists(select 1 from media_file_stream_entity
                       where media_file_entity_id = $1 and codec_type = 'VIDEO' and width > 0 and {column} is null)"
    )))
    .bind(media_file_id)
    .fetch_one(conn)
    .await
}

async fn create_episode_links(conn: &mut PgConnection, media_file_id: Uuid, episode_ids: &[Uuid]) -> sqlx::Result<()> {
    if episode_ids.len() < 2 {
        return Ok(());
    }
    for (part, episode_id) in episode_ids.iter().enumerate() {
        sqlx::query(
            "insert into media_file_episode_entity
               (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
                start_in_milliseconds, duration_in_milliseconds)
             values ($1, $2, $2, $3, $4, $5, 0, 0)",
        )
        .bind(Uuid::new_v4())
        .bind(Utc::now())
        .bind(media_file_id)
        .bind(episode_id)
        .bind(part as i32)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn image(deps: &DiskDeps, ctx: &DirectoryContext, path: &str, found: FoundImage) -> Result<(), HandlerError> {
    let directory_id = ctx.directory.id;
    {
        let mut conn = deps.pool.acquire().await?;
        if store::find_image(&mut conn, directory_id, path).await?.is_some() {
            return Ok(());
        }
    }
    // The album of a cover is the album its sibling audio files are already on, not the one
    // its own folder name spells out: an album row from before names came from the path carries
    // a name no scanner can derive again. Only when the audio was not scanned yet does the path
    // decide, the way the audio scanner will for the same files.
    let mut sibling_album = None;
    let mut album_artist = None;
    if let ImageOwner::Album(album) = &found.owner {
        let siblings = match path_strings::parent(path) {
            Some(folder) => sibling_audio(deps, ctx, folder).await,
            None => Vec::new(),
        };
        sibling_album = album_of(deps, directory_id, &siblings).await?;
        if sibling_album.is_none() && album.flat_album_structure {
            album_artist = match siblings.first() {
                Some(audio) => album_artist_tag(deps, ctx, audio).await,
                None => None,
            };
        }
    }

    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    if store::find_image(&mut tx, directory_id, path).await?.is_some() {
        return Ok(());
    }
    let mut new = NewImage {
        directory_id,
        path,
        image_type: Some(found.image_type),
        source_uri: Some(&found.source_uri),
        ..Default::default()
    };
    match found.owner {
        ImageOwner::None => {}
        ImageOwner::Show { ref name, year } => {
            let library_id = ctx.library_id()?;
            new.show_id = Some(rows::get_or_create_show(&mut tx, events.domain(), library_id, name, year).await?.id);
        }
        ImageOwner::Season { ref show, year, season } => {
            let library_id = ctx.library_id()?;
            new.season_id =
                Some(rows::get_or_create_season(&mut tx, events.domain(), library_id, show, year, season).await?.id);
        }
        ImageOwner::Episode { ref show, year, season, episode } => {
            let library_id = ctx.library_id()?;
            let row =
                rows::get_or_create_episode(&mut tx, events.domain(), library_id, show, year, season, episode).await?;
            new.episode_id = Some(row.id);
        }
        ImageOwner::Movie { ref name, year } => {
            let library_id = ctx.library_id()?;
            new.movie_id = Some(rows::get_or_create_movie(&mut tx, events.domain(), library_id, name, year).await?.id);
        }
        ImageOwner::Person(ref person) => {
            let library_id = ctx.library_id()?;
            let row =
                rows::get_or_create_person(&mut tx, events.domain(), library_id, &person.name, person.year).await?;
            new.person_id = Some(row.id);
        }
        ImageOwner::Album(ref album) => {
            new.album_id = Some(match sibling_album {
                Some(album_id) => album_id,
                None => {
                    let artist = album_artist.as_deref().unwrap_or(&album.artist.name);
                    album_row(&mut tx, &mut events, ctx, album, artist).await?.1
                }
            });
        }
        ImageOwner::Book(ref book) => new.book_id = Some(book_row(&mut tx, &mut events, ctx, book).await?.1),
        ImageOwner::Series(ref series) => {
            let library_id = ctx.library_id()?;
            let row = rows::get_or_create_comic_series(
                &mut tx,
                events.domain(),
                library_id,
                &series.name,
                series.start_year,
            )
            .await?;
            new.series_id = Some(row.id);
        }
        ImageOwner::Game(ref game) => new.game_id = Some(game_row(&mut tx, &mut events, ctx, game, None).await?.id),
    }
    let row = store::insert_image(&mut tx, &new).await?;
    let data = ImageFoundData {
        event_type: Some(EventType::ImageFound),
        directory_entity_id: Some(row.directory_entity_id),
        path: Some(row.path),
        image_type: Some(store::wire_image_type(found.image_type)),
        language: row.language,
        source_uri: row.source_uri,
        movie_entity_id: row.movie_entity_id,
        show_entity_id: row.show_entity_id,
        episode_entity_id: row.episode_entity_id,
        season_entity_id: row.season_entity_id,
        person_entity_id: row.person_entity_id,
        album_entity_id: row.album_entity_id,
        book_entity_id: row.book_entity_id,
        series_entity_id: row.series_entity_id,
        podcast_entity_id: row.podcast_entity_id,
        game_entity_id: row.game_entity_id,
        ..Default::default()
    };
    events.push_scoped(EventType::ImageFound, &ctx.directory.name, &data);
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// The artist and the album of an identity read from a path; `artist_name` is the artist the
/// album goes by (the one of the path, or of the `album_artist` tag for a flat album).
async fn album_row(
    conn: &mut PgConnection,
    events: &mut Events,
    ctx: &DirectoryContext,
    album: &AlbumIdentity,
    artist_name: &str,
) -> Result<(Uuid, Uuid), HandlerError> {
    let library_id = ctx.library_id()?;
    let artist =
        rows::get_or_create_person(&mut *conn, events.domain(), library_id, artist_name, album.artist.year).await?;
    let row = rows::get_or_create_album(conn, events.domain(), library_id, artist.id, &album.name, album.year).await?;
    Ok((artist.id, row.id))
}

/// The author and the book of an identity read from a path.
async fn book_row(
    conn: &mut PgConnection,
    events: &mut Events,
    ctx: &DirectoryContext,
    book: &BookIdentity,
) -> Result<(Uuid, Uuid), HandlerError> {
    let library_id = ctx.library_id()?;
    let author =
        rows::get_or_create_person(&mut *conn, events.domain(), library_id, &book.author.name, book.author.year)
            .await?;
    let row = rows::get_or_create_book(conn, events.domain(), library_id, author.id, &book.name, book.year).await?;
    Ok((author.id, row.id))
}

async fn game_row(
    conn: &mut PgConnection,
    events: &mut Events,
    ctx: &DirectoryContext,
    game: &GameIdentity,
    form: Option<GameForm>,
) -> Result<Game, HandlerError> {
    let platform = ister_domain::enums::GamePlatform::parse(game.platform.as_str())
        .ok_or_else(|| HandlerError::permanent(format!("unknown game platform {}", game.platform)))?;
    let form = form.and_then(|form| ister_domain::enums::GameForm::parse(form.as_str()));
    Ok(rows::get_or_create_game(conn, events.domain(), ctx.library_id()?, platform, &game.name, game.path_year, form)
        .await?)
}

/// The audio files next to an image, as full paths or uris. Nothing when the folder cannot be listed.
async fn sibling_audio(deps: &DiskDeps, ctx: &DirectoryContext, folder: &str) -> Vec<String> {
    if ctx.is_s3() {
        let listed = async {
            let store = deps.registry.for_directory(&ctx.directory)?;
            let prefix = format!("{}/", ObjectRef::parse(folder)?.key);
            let listing = store.list_shallow(&prefix).await?;
            Ok::<_, ister_storage::StorageError>(
                listing.objects.iter().map(|object| store.uri(&object.key)).filter(|uri| is_sibling_audio(uri)).collect(),
            )
        };
        return listed.await.unwrap_or_else(|error| {
            tracing::warn!("Could not list {folder}: {error}");
            Vec::new()
        });
    }
    let mut files = Vec::new();
    match tokio::fs::read_dir(folder).await {
        Ok(mut entries) => {
            while let Ok(Some(entry)) = entries.next_entry().await {
                if let Some(file) = entry.path().to_str().filter(|file| is_sibling_audio(file)) {
                    files.push(ister_storage::path_strings::portable(file).into_owned());
                }
            }
        }
        Err(error) => tracing::warn!("Could not list directory {folder}: {error}"),
    }
    files
}

/// The album the first of these audio files that has a track is on.
async fn album_of(deps: &DiskDeps, directory_id: Uuid, audio_files: &[String]) -> sqlx::Result<Option<Uuid>> {
    for file in audio_files {
        let album: Option<Uuid> = sqlx::query_scalar(
            "select t.album_entity_id from media_file_entity m join track_entity t on t.id = m.track_entity_id
             where m.directory_entity_id = $1 and m.path = $2",
        )
        .bind(directory_id)
        .bind(file)
        .fetch_optional(&deps.pool)
        .await?;
        if album.is_some() {
            return Ok(album);
        }
    }
    Ok(None)
}

/// The primary artist of the `album_artist` tag of an audio file; an album artist carries no
/// guests ("X feat. Y" is the album of X). `None` when the file has none or cannot be read.
async fn album_artist_tag(deps: &DiskDeps, ctx: &DirectoryContext, audio_path: &str) -> Option<String> {
    let input = if ctx.is_s3() {
        // A short-lived presigned URL: ffprobe reads the object itself.
        let presigned = async {
            let store = deps.registry.for_directory(&ctx.directory)?;
            store.presign_get(&ObjectStoreRegistry::key_of(audio_path)?, std::time::Duration::from_secs(600)).await
        };
        match presigned.await {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!("Could not read album_artist from {audio_path}: {error}");
                return None;
            }
        }
    } else {
        audio_path.to_string()
    };
    match ffprobe::probe(&deps.ffmpeg, &["-show_format"], &input).await {
        Ok(document) => {
            let tag = ffprobe::format_tag(&document, "album_artist")
                .or_else(|| ffprobe::format_tag(&document, "ALBUM_ARTIST"))
                .filter(|tag| !text::is_blank(tag));
            artist_tag::primary(tag)
        }
        Err(error) => {
            tracing::warn!("Could not read album_artist tag from {audio_path}: {error}");
            None
        }
    }
}

async fn find_other_path_file(
    conn: &mut PgConnection,
    directory_id: Uuid,
    path: &str,
) -> sqlx::Result<Option<OtherPathFile>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from other_path_file_entity where directory_entity_id = $1 and path = $2",
        OtherPathFile::COLUMNS
    )))
    .bind(directory_id)
    .bind(path)
    .fetch_optional(conn)
    .await
}

async fn other_path_file(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    kind: PathFileType,
) -> Result<(), HandlerError> {
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let announce = match find_other_path_file(&mut tx, ctx.directory.id, path).await? {
        None => {
            sqlx::query(
                "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
                 values ($1, $2, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(ctx.directory.id)
            .bind(path)
            .bind(kind.as_str())
            .execute(&mut *tx)
            .await?;
            true
        }
        // A subtitle that is known but belongs to no media file yet (it lost the race against
        // the media file's scan and analysis) gets another go at every rescan.
        Some(existing) => kind == PathFileType::Subtitle && existing.media_file_stream_entity_id.is_none(),
    };
    if announce {
        let directory_entity_uuid = Some(ctx.directory.id);
        let path = Some(path.to_string());
        if kind == PathFileType::Nfo {
            let data = NfoFileFoundData {
                event_type: Some(EventType::NfoFileFound),
                directory_entity_uuid,
                path,
                ..Default::default()
            };
            events.push_scoped(EventType::NfoFileFound, &ctx.directory.name, &data);
        } else {
            let data = SubtitleFileFoundData {
                event_type: Some(EventType::SubtitleFileFound),
                directory_entity_uuid,
                path,
                ..Default::default()
            };
            events.push_scoped(EventType::SubtitleFileFound, &ctx.directory.name, &data);
        }
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

async fn track(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    found: FoundTrack,
) -> Result<(), HandlerError> {
    // A flat album has no artist folder: the artist is the one of the file's album_artist tag.
    let tagged_artist =
        if found.album.flat_album_structure { album_artist_tag(deps, ctx, path).await } else { None };
    let artist_name = tagged_artist.as_deref().unwrap_or(&found.album.artist.name);

    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let (artist_id, album_id) = album_row(&mut tx, &mut events, ctx, &found.album, artist_name).await?;
    let track = rows::get_or_create_track(
        &mut tx,
        events.domain(),
        artist_id,
        album_id,
        found.track_number,
        found.disc_number,
    )
    .await?;
    let mut event = AudioFileFoundData {
        event_type: Some(EventType::AudioFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        track_entity_uuid: Some(track.id),
        path: Some(path.to_string()),
        ..Default::default()
    };
    let announce = match store::find_media_file(&mut tx, ctx.directory.id, path).await? {
        None => {
            let file =
                NewMediaFile { directory_id: ctx.directory.id, path, size, track_id: Some(track.id), ..Default::default() };
            store::insert_media_file(&mut tx, &file).await?;
            true
        }
        Some(existing) if existing.track_entity_id != Some(track.id) => {
            tracing::warn!(
                "Fixing wrong track association for {path}: was track {:?}, now track {} ({})",
                existing.track_entity_id,
                track.number,
                track.id
            );
            relink(&mut tx, existing.id, "track_entity_id", track.id).await?;
            event.chapter_entity_uuid = existing.chapter_entity_id;
            true
        }
        Some(_) => false,
    };
    if announce {
        events.push_scoped(EventType::AudioFileFound, &ctx.directory.name, &event);
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// Points a media file at another owner.
async fn relink(conn: &mut PgConnection, media_file_id: Uuid, column: &str, owner_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!(
        "update media_file_entity set {column} = $2, date_updated = $3 where id = $1"
    )))
    .bind(media_file_id)
    .bind(owner_id)
    .bind(Utc::now())
    .execute(conn)
    .await?;
    Ok(())
}

/// An audio file of a book library is a chapter of an audiobook; the chapter number may be
/// zero-based, only the order matters.
async fn chapter(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    book: BookIdentity,
    chapter_number: i32,
) -> Result<(), HandlerError> {
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let (author_id, book_id) = book_row(&mut tx, &mut events, ctx, &book).await?;
    let chapter = rows::get_or_create_chapter(&mut tx, author_id, book_id, chapter_number).await?;
    let mut event = AudioFileFoundData {
        event_type: Some(EventType::AudioFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        chapter_entity_uuid: Some(chapter.id),
        path: Some(path.to_string()),
        ..Default::default()
    };
    let announce = match store::find_media_file(&mut tx, ctx.directory.id, path).await? {
        None => {
            let file = NewMediaFile {
                directory_id: ctx.directory.id,
                path,
                size,
                chapter_id: Some(chapter.id),
                ..Default::default()
            };
            store::insert_media_file(&mut tx, &file).await?;
            true
        }
        Some(existing) if existing.chapter_entity_id != Some(chapter.id) => {
            tracing::warn!("Fixing wrong chapter association for {path}: now chapter {} ({})", chapter.number, chapter.id);
            relink(&mut tx, existing.id, "chapter_entity_id", chapter.id).await?;
            event.track_entity_uuid = existing.track_entity_id;
            true
        }
        Some(_) => false,
    };
    if announce {
        events.push_scoped(EventType::AudioFileFound, &ctx.directory.name, &event);
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// Attaches a file to a book (or comic volume); `None` when it was attached to it already.
async fn attach_to_book(
    conn: &mut PgConnection,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    book_id: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    match store::find_media_file(&mut *conn, ctx.directory.id, path).await? {
        None => {
            let file =
                NewMediaFile { directory_id: ctx.directory.id, path, size, book_id: Some(book_id), ..Default::default() };
            Ok(Some(store::insert_media_file(conn, &file).await?.id))
        }
        Some(existing) if existing.book_entity_id != Some(book_id) => {
            tracing::warn!("Fixing wrong book association for {path}: now book {book_id}");
            relink(conn, existing.id, "book_entity_id", book_id).await?;
            Ok(Some(existing.id))
        }
        Some(_) => Ok(None),
    }
}

fn epub_event(ctx: &DirectoryContext, book_id: Uuid, media_file_id: Uuid, path: &str) -> EpubFileFoundData {
    EpubFileFoundData {
        event_type: Some(EventType::EpubFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        book_entity_uuid: Some(book_id),
        media_file_entity_uuid: Some(media_file_id),
        path: Some(path.to_string()),
        ..Default::default()
    }
}

async fn epub(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    book: BookIdentity,
) -> Result<(), HandlerError> {
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let (_, book_id) = book_row(&mut tx, &mut events, ctx, &book).await?;
    if let Some(media_file_id) = attach_to_book(&mut tx, ctx, path, size, book_id).await? {
        let data = epub_event(ctx, book_id, media_file_id, path);
        events.push_scoped(EventType::EpubFileFound, &ctx.directory.name, &data);
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// All formats of one volume (same base name) arrive at one volume row. An epub volume is read
/// by the epub pipeline, cbz and pdf by the comic one.
async fn comic_volume(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    found: FoundComicVolume,
) -> Result<(), HandlerError> {
    let library_id = ctx.library_id()?;
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let series = rows::get_or_create_comic_series(
        &mut tx,
        events.domain(),
        library_id,
        &found.series.name,
        found.series.start_year,
    )
    .await?;
    let volume = rows::get_or_create_comic_volume(
        &mut tx,
        events.domain(),
        library_id,
        series.id,
        &found.volume_name,
        0,
        found.volume_number,
        Some(&found.volume_title),
    )
    .await?;
    if let Some(media_file_id) = attach_to_book(&mut tx, ctx, path, size, volume.id).await? {
        match found.follow_up {
            ComicFollowUp::EpubFileFound => {
                let data = epub_event(ctx, volume.id, media_file_id, path);
                events.push_scoped(EventType::EpubFileFound, &ctx.directory.name, &data);
            }
            ComicFollowUp::ComicFileFound => {
                let data = ComicFileFoundData {
                    event_type: Some(EventType::ComicFileFound),
                    directory_entity_uuid: Some(ctx.directory.id),
                    book_entity_uuid: Some(volume.id),
                    media_file_entity_uuid: Some(media_file_id),
                    path: Some(path.to_string()),
                    ..Default::default()
                };
                events.push_scoped(EventType::ComicFileFound, &ctx.directory.name, &data);
            }
        }
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// One file of a single-file game. The game's size and file count follow its attached files.
async fn game_file(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    identity: GameIdentity,
    form: GameForm,
    entry_file: bool,
) -> Result<(), HandlerError> {
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let game = game_row(&mut tx, &mut events, ctx, &identity, Some(form)).await?;
    match store::find_media_file(&mut tx, ctx.directory.id, path).await? {
        None => {
            let file = NewMediaFile {
                directory_id: ctx.directory.id,
                path,
                size,
                game_id: Some(game.id),
                game_companion: !entry_file,
                ..Default::default()
            };
            store::insert_media_file(&mut tx, &file).await?;
        }
        Some(existing) => {
            let other_game = existing.game_entity_id != Some(game.id);
            if other_game {
                tracing::warn!("Fixing wrong game association for {path}: now game {} ({})", game.name, game.id);
            }
            if other_game || existing.game_entry_file != entry_file || existing.size != size {
                sqlx::query(
                    "update media_file_entity set game_entity_id = $2, game_entry_file = $3, size = $4, date_updated = $5
                     where id = $1",
                )
                .bind(existing.id)
                .bind(game.id)
                .bind(entry_file)
                .bind(size)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    let (total_bytes, file_count): (i64, i64) = sqlx::query_as(
        "select coalesce(sum(size), 0)::bigint, count(*) from media_file_entity where game_entity_id = $1",
    )
    .bind(game.id)
    .fetch_one(&mut *tx)
    .await?;
    let file_count = i32::try_from(file_count).unwrap_or(i32::MAX);
    // The form of the game is that of the file it is launched by.
    let form_text = if entry_file { form.as_str() } else { game.form.as_str() };
    if game.size_bytes != total_bytes || game.file_count != file_count || game.form != form_text {
        sqlx::query("update game_entity set size_bytes = $2, file_count = $3, form = $4, date_updated = $5 where id = $1")
            .bind(game.id)
            .bind(total_bytes)
            .bind(file_count)
            .bind(form_text)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// A game that is a folder (PS3, Steam), recognised by its marker file: one game row with its
/// folder, size and file count, never a row per file.
async fn folder_game(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    marker_path: &str,
    found: FoundFolderGame,
) -> Result<(), HandlerError> {
    let steam = if found.form == GameForm::Steam {
        // An unreadable manifest or a missing install folder is logged; it is not a game yet.
        match read_steam_manifest(deps, ctx, marker_path, &found).await {
            Some(manifest) => Some(manifest),
            None => return Ok(()),
        }
    } else {
        None
    };
    let tree_root = match &steam {
        Some(manifest) => format!("{}/{}", found.root_path, manifest.install_dir),
        None => found.root_path.clone(),
    };
    let stats = match tree_stats(deps, ctx, &tree_root).await {
        Ok(stats) => Some(stats),
        Err(error) => {
            tracing::warn!("Could not size game folder {}: {error}", found.root_path);
            None
        }
    };

    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    let game = game_row(&mut tx, &mut events, ctx, &found.game, Some(found.form)).await?;
    let stats = stats.unwrap_or(TreeStats { total_bytes: game.size_bytes, file_count: game.file_count });
    let mut changed = game.form != found.form.as_str()
        || game.directory_entity_id.is_none()
        || game.root_path.as_deref() != Some(found.root_path.as_str())
        || game.size_bytes != stats.total_bytes
        || game.file_count != stats.file_count;
    let mut title = game.title.clone();
    let entry_path = match &steam {
        Some(manifest) => {
            changed |= game.steam_app_id != Some(manifest.app_id)
                || game.steam_install_dir.as_deref() != Some(manifest.install_dir.as_str())
                || game.steam_build_id != manifest.build_id;
            if title.is_none()
                && let Some(name) = manifest.name.as_deref().filter(|name| !text::is_blank(name))
            {
                title = Some(name.to_string());
                changed = true;
            }
            None
        }
        None => {
            changed |= game.entry_path != found.ps3_entry_path;
            found.ps3_entry_path.clone()
        }
    };
    let steam_app_id = steam.as_ref().map(|manifest| manifest.app_id).or(game.steam_app_id);
    let steam_install_dir =
        steam.as_ref().map(|manifest| manifest.install_dir.clone()).or_else(|| game.steam_install_dir.clone());
    let steam_build_id = match &steam {
        Some(manifest) => manifest.build_id,
        None => game.steam_build_id,
    };
    if changed || game.directory_entity_id != Some(ctx.directory.id) || game.entry_path != entry_path {
        sqlx::query(
            "update game_entity set form = $2, directory_entity_id = $3, root_path = $4, size_bytes = $5,
                    file_count = $6, entry_path = $7, title = $8, steam_app_id = $9, steam_install_dir = $10,
                    steam_build_id = $11, date_updated = $12
             where id = $1",
        )
        .bind(game.id)
        .bind(found.form.as_str())
        .bind(ctx.directory.id)
        .bind(&found.root_path)
        .bind(stats.total_bytes)
        .bind(stats.file_count)
        .bind(&entry_path)
        .bind(&title)
        .bind(steam_app_id)
        .bind(&steam_install_dir)
        .bind(steam_build_id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    }
    if changed {
        // A changed tree (a re-upload, a new build) has the marker and the save locations read
        // again; the first creation already asked for that.
        events.domain().game_found(game.id);
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

/// The manifest next to the install folder; both must be there for the game to count.
async fn read_steam_manifest(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    marker_path: &str,
    found: &FoundFolderGame,
) -> Option<SteamManifest> {
    let document = match read_text(deps, ctx, marker_path).await {
        Ok(document) => document,
        Err(error) => {
            tracing::warn!("Unreadable Steam manifest {marker_path}: {error}");
            return None;
        }
    };
    let Some(manifest) = games::steam_manifest(&document, found.steam_app_id) else {
        tracing::warn!("Steam manifest {marker_path} has no usable appid/installdir; skipping");
        return None;
    };
    if !is_non_empty_directory(deps, ctx, &found.root_path, &manifest.install_dir).await {
        tracing::warn!(
            "Steam manifest {marker_path} names install folder '{}' which is missing next to it; skipping",
            manifest.install_dir
        );
        return None;
    }
    Some(manifest)
}

async fn read_text(deps: &DiskDeps, ctx: &DirectoryContext, path: &str) -> anyhow::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut body = deps.files.open(&ctx.directory, path).await?;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `root_path/relative` is a folder; on S3, one that holds at least one object.
async fn is_non_empty_directory(deps: &DiskDeps, ctx: &DirectoryContext, root_path: &str, relative: &str) -> bool {
    if !ctx.is_s3() {
        let (root_path, relative) = (root_path.to_string(), relative.to_string());
        return tokio::task::spawn_blocking(move || games::is_local_directory(&root_path, &relative))
            .await
            .unwrap_or(false);
    }
    let listed = async {
        let store = deps.registry.for_directory(&ctx.directory)?;
        let prefix = format!("{}/{relative}/", ObjectRef::parse(root_path)?.key);
        store.list_shallow(&prefix).await
    };
    match listed.await {
        Ok(listing) => !listing.objects.is_empty() || !listing.child_prefixes.is_empty(),
        Err(error) => {
            tracing::warn!("Could not list {root_path}/{relative}: {error}");
            false
        }
    }
}

/// The size and the number of files of a game folder.
pub async fn tree_stats(deps: &DiskDeps, ctx: &DirectoryContext, root_path: &str) -> anyhow::Result<TreeStats> {
    if !ctx.is_s3() {
        let root_path = root_path.to_string();
        let files = tokio::task::spawn_blocking(move || games::list_local(&root_path)).await??;
        return Ok(games::stats(&files));
    }
    let store = deps.registry.for_directory(&ctx.directory)?;
    let prefix = format!("{}/", ObjectRef::parse(root_path)?.key);
    let objects: Vec<_> = store.list(&prefix).try_collect().await?;
    let files = games::tree_from_objects(
        &prefix,
        objects.into_iter().map(|object| {
            let size = i64::try_from(object.size).unwrap_or(i64::MAX);
            (object.key, size, object.last_modified.unwrap_or_default())
        }),
    );
    Ok(games::stats(&files))
}

/// Registers one file of a photo library and queues its processing. The one way a photo row
/// comes to be: the scan calls it, and so does a finished upload, which knows who sent the
/// file. A known, fully read file is left alone; a known file that was never read is queued
/// again. `None` when the path is no photo library file.
///
/// The row is made from the path and the file's attributes only, with the date in the file name
/// or else the modification time as a provisional shot date. A video also gets a media file
/// row and the regular analysis, which is all that streaming needs.
pub async fn register_photo(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    uploaded_by_user_id: Option<Uuid>,
) -> Result<Option<PhotoAsset>, HandlerError> {
    let Some(Found::Photo(found)) = ScannerKind::Photo.find(&ctx.scan, path) else {
        return Ok(None);
    };
    let directory_id = ctx.directory.id;
    let existing = {
        let mut conn = deps.pool.acquire().await?;
        find_photo_asset(&mut conn, directory_id, path).await?
    };
    if let Some(existing) = existing {
        if !existing.processed {
            deps.publisher.publish(photo_events(ctx, existing.id, path, found.kind)).await?;
        }
        return Ok(Some(existing));
    }
    let modified = match deps.files.stat(&ctx.directory, path).await {
        Ok(stat) => stat.and_then(|stat| stat.last_modified).unwrap_or_else(Utc::now),
        Err(error) => {
            tracing::debug!("Cannot stat {path}: {error}");
            Utc::now()
        }
    };

    let mut tx = deps.pool.begin().await?;
    let root = photo_root(&mut tx, directory_id, &found.root_name).await?;
    let asset = insert_photo_asset(&mut tx, directory_id, path, size, &found, &root, modified, uploaded_by_user_id).await?;
    if let Some(album_id) = root.photo_album_entity_id {
        // A file in an album's folder is in that album, however it got there.
        sqlx::query(
            "insert into photo_album_asset_entity
               (id, date_created, date_updated, photo_album_entity_id, photo_asset_entity_id, added_by_user_entity_id)
             values (gen_random_uuid(), now(), now(), $1, $2, $3)
             on conflict (photo_album_entity_id, photo_asset_entity_id) do nothing",
        )
        .bind(album_id)
        .bind(asset.id)
        .bind(uploaded_by_user_id)
        .execute(&mut *tx)
        .await?;
    }
    if found.kind == PhotoKind::Video && store::find_media_file(&mut tx, directory_id, path).await?.is_none() {
        let file = NewMediaFile { directory_id, path, size, photo_asset_id: Some(asset.id), ..Default::default() };
        store::insert_media_file(&mut tx, &file).await?;
    }
    tx.commit().await?;
    deps.publisher.publish(photo_events(ctx, asset.id, path, found.kind)).await?;
    Ok(Some(asset))
}

fn photo_events(ctx: &DirectoryContext, asset_id: Uuid, path: &str, kind: PhotoKind) -> Events {
    let mut events = Events::new();
    if kind == PhotoKind::Video {
        let data = MediaFileFoundData {
            event_type: Some(EventType::MediaFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            path: Some(path.to_string()),
            ..Default::default()
        };
        events.push_scoped(EventType::MediaFileFound, &ctx.directory.name, &data);
    }
    let data = PhotoFileFoundData {
        event_type: Some(EventType::PhotoFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        photo_asset_entity_uuid: Some(asset_id),
        path: Some(path.to_string()),
        ..Default::default()
    };
    events.push_scoped(EventType::PhotoFileFound, &ctx.directory.name, &data);
    events
}

pub async fn find_photo_asset(
    conn: &mut PgConnection,
    directory_id: Uuid,
    path: &str,
) -> sqlx::Result<Option<PhotoAsset>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_asset_entity where directory_entity_id = $1 and path = $2",
        PhotoAsset::COLUMNS
    )))
    .bind(directory_id)
    .bind(path)
    .fetch_optional(conn)
    .await
}

/// The root row of a folder, made without an owner when the scan meets the folder for the first
/// time; an admin hands it to a user. Two files of one new folder may get here at once.
pub async fn photo_root(conn: &mut PgConnection, directory_id: Uuid, name: &str) -> sqlx::Result<PhotoRoot> {
    let select = format!(
        "select {} from photo_root_entity where directory_entity_id = $1 and name = $2",
        PhotoRoot::COLUMNS
    );
    let existing: Option<PhotoRoot> =
        sqlx::query_as(ister_db::sql(select.clone())).bind(directory_id).bind(name).fetch_optional(&mut *conn).await?;
    if let Some(root) = existing {
        return Ok(root);
    }
    sqlx::query(
        "insert into photo_root_entity (id, date_created, date_updated, directory_entity_id, name, visible_to_all)
         values (gen_random_uuid(), now(), now(), $1, $2, false)
         on conflict (directory_entity_id, name) do nothing",
    )
    .bind(directory_id)
    .bind(name)
    .execute(&mut *conn)
    .await?;
    sqlx::query_as(ister_db::sql(select)).bind(directory_id).bind(name).fetch_one(conn).await
}

#[allow(clippy::too_many_arguments)]
async fn insert_photo_asset(
    conn: &mut PgConnection,
    directory_id: Uuid,
    path: &str,
    size: i64,
    found: &FoundPhoto,
    root: &PhotoRoot,
    modified: DateTime<Utc>,
    uploaded_by_user_id: Option<Uuid>,
) -> sqlx::Result<PhotoAsset> {
    let taken_at = found.taken_at_from_file_name.unwrap_or_else(|| modified.with_timezone(&Local).naive_local());
    sqlx::query_as(ister_db::sql(format!(
        "insert into photo_asset_entity
           (id, date_created, date_updated, directory_entity_id, path, file_last_modified_time,
            photo_root_entity_id, folder, file_name, kind, size, mime_type, taken_at,
            uploaded_by_user_entity_id, purge_requested, processed)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, false, false) returning {}",
        PhotoAsset::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(directory_id)
    .bind(path)
    .bind(modified)
    .bind(root.id)
    .bind(&found.folder)
    .bind(&found.file_name)
    .bind(found.kind.as_str())
    .bind(size)
    .bind(found.mime_type)
    .bind(taken_at)
    .bind(uploaded_by_user_id)
    .fetch_one(conn)
    .await
}

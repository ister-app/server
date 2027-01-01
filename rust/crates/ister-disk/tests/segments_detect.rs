//! Detection of a season: "episodes" of synthetic audio that share an intro melody and a
//! credits melody around middles of their own, decoded by the real ffmpeg.

mod common;
mod segments_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::world::{World, has_ffmpeg};
use ister_core::messaging::Handler;
use ister_db::rows::{MediaFile, MediaFileSegment};
use ister_disk::scan::SEGMENT_DETECTOR_VERSION;
use ister_disk::segments::DetectSegmentsHandler;
use ister_disk::segments::chunk::{self, EpisodeSlice, SEGMENT_DETECTION_LOCK_NAMESPACE};
use ister_disk::segments::matcher::Segment;
use ister_disk::segments::pcm::{AudioPcmReader, PcmSource};
use ister_disk::store::{self, DirectoryContext, NewMediaFile};
use ister_wire::EventType;
use ister_wire::messages::DetectSegmentsData;
use segments_support::{concat, melody, write_wav};
use uuid::Uuid;

const INTRO_MS: i64 = 30_000;
const MIDDLE_MS: i64 = 320_000;
const OUTRO_MS: i64 = 25_000;
const EPISODE_MS: i64 = INTRO_MS + MIDDLE_MS + OUTRO_MS;
/// The middle of the shorter episodes of the tests that need more of them.
const SHORT_MIDDLE_MS: i64 = 100_000;
const SHORT_EPISODE_MS: i64 = INTRO_MS + SHORT_MIDDLE_MS + OUTRO_MS;

/// The real reader, counting how often it is asked.
struct Counting {
    reader: AudioPcmReader,
    reads: AtomicUsize,
}

#[async_trait]
impl PcmSource for Counting {
    async fn read_mono_pcm(&self, input: &str, offset_ms: i64, duration_ms: i64) -> Vec<i16> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.reader.read_mono_pcm(input, offset_ms, duration_ms).await
    }
}

struct Season {
    world: World,
    ctx: DirectoryContext,
    show_id: Uuid,
    season_id: Uuid,
    episodes: Vec<Uuid>,
    files: Vec<MediaFile>,
    source: Arc<Counting>,
}

impl Season {
    /// A season without episodes yet, in a directory `disk1`.
    async fn create() -> Option<Self> {
        if !has_ffmpeg() {
            return None;
        }
        let world = World::create().await?;
        let ctx = world.library_directory("SHOW", "disk1").await;
        let show_id = Uuid::new_v4();
        sqlx::query(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, 'Show', 2020)",
        )
        .bind(show_id)
        .bind(ctx.library.as_ref().unwrap().id)
        .execute(world.pool())
        .await
        .unwrap();
        let season_id = Uuid::new_v4();
        sqlx::query(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ($1, now(), now(), $2, 1)",
        )
        .bind(season_id)
        .bind(show_id)
        .execute(world.pool())
        .await
        .unwrap();
        let source = Arc::new(Counting {
            reader: AudioPcmReader::new(&common::world::ffmpeg_dir()),
            reads: AtomicUsize::new(0),
        });
        Some(Self { world, ctx, show_id, season_id, episodes: Vec::new(), files: Vec::new(), source })
    }

    /// The season of the reference scenario: three episodes of 375 s.
    async fn of_three() -> Option<Self> {
        let mut season = Self::create().await?;
        for index in 0..3 {
            season.add_episode(Some(&episode_audio(index, MIDDLE_MS)), EPISODE_MS).await;
        }
        Some(season)
    }

    async fn episode(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(id)
        .bind(self.show_id)
        .bind(self.season_id)
        .bind(self.episodes.len() as i32 + 1)
        .execute(self.world.pool())
        .await
        .unwrap();
        self.episodes.push(id);
        id
    }

    /// An analyzed file `<n>.wav` with this audio (no file on disk without audio).
    async fn file(&mut self, episode_id: Uuid, audio: Option<&[i16]>, duration_ms: i64) -> MediaFile {
        let path = format!("{}/show/{}.wav", self.ctx.directory.path, self.files.len());
        if let Some(audio) = audio {
            write_wav(std::path::Path::new(&path), audio);
        }
        let mut conn = self.world.pool().acquire().await.unwrap();
        let new = NewMediaFile {
            directory_id: self.ctx.directory.id,
            path: &path,
            size: 1,
            episode_id: Some(episode_id),
            ..Default::default()
        };
        let file = store::insert_media_file(&mut conn, &new).await.unwrap();
        sqlx::query("update media_file_entity set duration_in_milliseconds = $2 where id = $1")
            .bind(file.id)
            .bind(duration_ms)
            .execute(&mut *conn)
            .await
            .unwrap();
        self.files.push(file.clone());
        file
    }

    async fn add_episode(&mut self, audio: Option<&[i16]>, duration_ms: i64) -> MediaFile {
        let episode_id = self.episode().await;
        self.file(episode_id, audio, duration_ms).await
    }

    fn handler(&self, chunk_size: usize) -> DetectSegmentsHandler {
        DetectSegmentsHandler::with_source(self.world.deps.clone(), self.source.clone()).with_chunk_size(chunk_size)
    }

    fn event(&self) -> DetectSegmentsData {
        DetectSegmentsData {
            event_type: Some(EventType::DetectSegments),
            season_entity_uuid: Some(self.season_id),
            directory_entity_uuid: Some(self.ctx.directory.id),
            ..Default::default()
        }
    }

    async fn version_of(&self, file: &MediaFile) -> Option<i32> {
        sqlx::query_scalar("select segment_detector_version from media_file_entity where id = $1")
            .bind(file.id)
            .fetch_one(self.world.pool())
            .await
            .unwrap()
    }

    async fn stamp(&self, file: &MediaFile) {
        sqlx::query("update media_file_entity set segment_detector_version = $2 where id = $1")
            .bind(file.id)
            .bind(SEGMENT_DETECTOR_VERSION)
            .execute(self.world.pool())
            .await
            .unwrap();
    }

    async fn segments_of(&self, file: &MediaFile) -> Vec<MediaFileSegment> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from media_file_segment_entity where media_file_entity_id = $1 order by start_in_milliseconds",
            MediaFileSegment::COLUMNS
        )))
        .bind(file.id)
        .fetch_all(self.world.pool())
        .await
        .unwrap()
    }

    async fn insert_intro(&self, file: &MediaFile) {
        sqlx::query(
            "insert into media_file_segment_entity
               (id, date_created, date_updated, media_file_entity_id, type, start_in_milliseconds, end_in_milliseconds)
             values ($1, now(), now(), $2, 'INTRO', 0, $3)",
        )
        .bind(Uuid::new_v4())
        .bind(file.id)
        .bind(INTRO_MS)
        .execute(self.world.pool())
        .await
        .unwrap();
    }

    fn reads(&self) -> usize {
        self.source.reads.load(Ordering::SeqCst)
    }

    /// The successors that were sent since the last call.
    fn successors(&self) -> Vec<(String, DetectSegmentsData)> {
        self.world.sent().into_iter().map(|sent| (sent.queue.clone(), sent.as_message().unwrap())).collect()
    }

    /// Whether the season can be claimed right now, the way a transaction claims it.
    async fn is_free(&self) -> bool {
        let mut tx = self.world.pool().begin().await.unwrap();
        sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
            .bind(SEGMENT_DETECTION_LOCK_NAMESPACE)
            .bind(self.season_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    }
}

fn episode_audio(episode: i64, middle_ms: i64) -> Vec<i16> {
    concat(&[&melody(INTRO_MS, 1), &melody(middle_ms, 100 + episode), &melody(OUTRO_MS, 2)])
}

fn of_type<'a>(rows: &'a [MediaFileSegment], kind: &str) -> Vec<&'a MediaFileSegment> {
    rows.iter().filter(|row| row.r#type == kind).collect()
}

fn slice(media_file_id: Uuid, multi_episode: bool, start: i64, end: i64) -> EpisodeSlice {
    EpisodeSlice {
        media_file_id,
        path: "/x".to_string(),
        detector_version: None,
        episode_id: Uuid::new_v4(),
        multi_episode,
        slice_start_ms: start,
        slice_end_ms: end,
    }
}

const QUEUE: &str = "app.ister.server.DetectSegments.disk1";

#[tokio::test]
async fn detects_the_shared_intro_and_outro_and_stamps_the_version() {
    let Some(season) = Season::of_three().await else { return };

    season.handler(10).handle(season.event()).await.unwrap();

    for file in &season.files {
        let rows = season.segments_of(file).await;
        assert_eq!(rows.len(), 2, "{rows:?}");
        let intro = of_type(&rows, "INTRO")[0];
        assert_eq!(intro.start_in_milliseconds, 0);
        assert!((intro.end_in_milliseconds - INTRO_MS).abs() <= 2_000, "intro end was {}", intro.end_in_milliseconds);
        let outro = of_type(&rows, "OUTRO")[0];
        assert!(
            (outro.start_in_milliseconds - (INTRO_MS + MIDDLE_MS)).abs() <= 2_000,
            "outro start was {}",
            outro.start_in_milliseconds
        );
        assert!(outro.end_in_milliseconds <= EPISODE_MS);
        // A file with one episode carries no episode to tell its segments apart.
        assert!(rows.iter().all(|row| row.episode_entity_id.is_none()));
        assert_eq!(season.version_of(file).await, Some(SEGMENT_DETECTOR_VERSION));
    }
    // Everything fitted in one chunk. The chain still ends with one sweep: an episode that was
    // analyzed while the season was claimed had its own message dropped, and only a chunk that
    // starts after it can see it.
    let successors = season.successors();
    assert_eq!(successors, [(QUEUE.to_string(), season.event())]);
    assert!(season.is_free().await, "the claim on the season ends with the chunk");

    // That sweep finds a complete season: no audio work, no rows touched, no further message.
    let reads = season.reads();
    season.handler(10).handle(season.event()).await.unwrap();
    assert_eq!(season.reads(), reads);
    assert!(season.successors().is_empty());
    assert_eq!(season.world.count("media_file_segment_entity").await, 6);
    season.world.close().await;
}

#[tokio::test]
async fn a_chunk_smaller_than_the_season_publishes_a_successor_for_the_rest() {
    let Some(season) = Season::of_three().await else { return };

    season.handler(2).handle(season.event()).await.unwrap();

    // Only the two episodes of the chunk are detected and stamped. Pending goes from the ends
    // of the season inward, so the first and the last episode go first and the middle one waits.
    assert_eq!(season.version_of(&season.files[0]).await, Some(SEGMENT_DETECTOR_VERSION));
    assert_eq!(season.version_of(&season.files[1]).await, None);
    assert_eq!(season.version_of(&season.files[2]).await, Some(SEGMENT_DETECTOR_VERSION));
    assert_eq!(season.segments_of(&season.files[0]).await.len(), 2);
    assert!(season.segments_of(&season.files[1]).await.is_empty());
    assert_eq!(season.segments_of(&season.files[2]).await.len(), 2);

    let successors = season.successors();
    assert_eq!(successors.len(), 1);
    assert_eq!(successors[0].0, QUEUE);
    assert_eq!(successors[0].1.season_entity_uuid, Some(season.season_id));
    assert_eq!(successors[0].1.directory_entity_uuid, Some(season.ctx.directory.id));
    assert_eq!(successors[0].1.event_type, Some(EventType::DetectSegments));

    // The successor does the middle episode, and is followed by the last sweep.
    season.handler(2).handle(successors[0].1.clone()).await.unwrap();
    assert_eq!(season.version_of(&season.files[1]).await, Some(SEGMENT_DETECTOR_VERSION));
    assert_eq!(season.segments_of(&season.files[1]).await.len(), 2);
    assert_eq!(season.successors().len(), 1);
    season.world.close().await;
}

#[tokio::test]
async fn a_failed_decode_still_stamps_the_version_so_the_chain_terminates() {
    let Some(mut season) = Season::create().await else { return };
    // Rows of files that are not there: ffmpeg fails on each of them.
    for _ in 0..3 {
        season.add_episode(None, EPISODE_MS).await;
    }
    // What an earlier version of the detector left behind goes with the new result.
    season.insert_intro(&season.files[0]).await;

    season.handler(10).handle(season.event()).await.unwrap();

    assert!(season.reads() > 0);
    for file in &season.files {
        assert_eq!(season.version_of(file).await, Some(SEGMENT_DETECTOR_VERSION));
    }
    assert_eq!(season.world.count("media_file_segment_entity").await, 0);
    assert_eq!(season.successors().len(), 1);
    season.world.close().await;
}

#[tokio::test]
async fn a_season_already_at_the_current_version_does_no_audio_work() {
    let Some(mut season) = Season::create().await else { return };
    for _ in 0..3 {
        let file = season.add_episode(None, EPISODE_MS).await;
        season.stamp(&file).await;
    }

    season.handler(10).handle(season.event()).await.unwrap();

    assert_eq!(season.reads(), 0, "no PCM should be decoded for a season that is done");
    assert_eq!(season.world.count("media_file_segment_entity").await, 0);
    assert!(season.successors().is_empty());
    season.world.close().await;
}

#[tokio::test]
async fn a_season_claimed_by_another_transaction_is_skipped_entirely() {
    let Some(mut season) = Season::create().await else { return };
    for _ in 0..3 {
        season.add_episode(None, EPISODE_MS).await;
    }
    season.insert_intro(&season.files[0]).await;
    let mut holder = season.world.pool().begin().await.unwrap();
    let claimed: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
        .bind(SEGMENT_DETECTION_LOCK_NAMESPACE)
        .bind(season.season_id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    assert!(claimed);

    season.handler(10).handle(season.event()).await.unwrap();

    assert_eq!(season.reads(), 0, "the holder of the claim is already doing the audio work of this season");
    assert_eq!(season.world.count("media_file_segment_entity").await, 1);
    for file in &season.files {
        assert_eq!(season.version_of(file).await, None);
    }
    // No successor either: the one that holds the season keeps the chain going.
    assert!(season.successors().is_empty());
    holder.rollback().await.unwrap();
    season.world.close().await;
}

#[tokio::test]
async fn a_single_local_episode_is_left_pending_for_a_later_trigger() {
    let Some(mut season) = Season::create().await else { return };
    let file = season.add_episode(None, EPISODE_MS).await;
    // Neither an episode that was not analyzed nor one in another directory is material.
    season.add_episode(None, 0).await;
    let elsewhere = season.world.local_directory("disk2", season.ctx.library.as_ref().unwrap()).await;
    let episode_id = season.episode().await;
    let mut conn = season.world.pool().acquire().await.unwrap();
    let other = NewMediaFile {
        directory_id: elsewhere.directory.id,
        path: "/elsewhere/3.wav",
        size: 1,
        episode_id: Some(episode_id),
        ..Default::default()
    };
    let other = store::insert_media_file(&mut conn, &other).await.unwrap();
    sqlx::query("update media_file_entity set duration_in_milliseconds = 1000 where id = $1")
        .bind(other.id)
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);

    season.handler(10).handle(season.event()).await.unwrap();

    assert_eq!(season.reads(), 0);
    // The version must not be stamped: the message of a later sibling tries this episode again.
    assert_eq!(season.version_of(&file).await, None);
    assert_eq!(season.world.count("media_file_segment_entity").await, 0);
    assert!(season.successors().is_empty());
    season.world.close().await;
}

#[tokio::test]
async fn a_request_without_a_season_or_a_directory_is_refused_for_good() {
    let Some(season) = Season::create().await else { return };
    let handler = season.handler(10);
    assert_eq!(handler.handles(), EventType::DetectSegments);
    let no_season = DetectSegmentsData { season_entity_uuid: None, ..season.event() };
    assert!(!handler.handle(no_season).await.unwrap_err().is_retryable());
    let no_directory = DetectSegmentsData { directory_entity_uuid: None, ..season.event() };
    assert!(!handler.handle(no_directory).await.unwrap_err().is_retryable());
    // A season nobody knows has nothing pending.
    let unknown = DetectSegmentsData { season_entity_uuid: Some(Uuid::new_v4()), ..season.event() };
    handler.handle(unknown).await.unwrap();
    assert!(season.successors().is_empty());
    season.world.close().await;
}

#[test]
fn a_chunk_never_splits_a_multi_episode_file() {
    let (file_a, file_b, file_c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let pending = [
        slice(file_a, false, 0, 1),
        slice(file_b, true, 0, 1),
        slice(file_b, true, 1, 2),
        slice(file_c, false, 0, 1),
    ];
    // An end inside the second file is stretched past its last slice…
    assert_eq!(chunk::chunk_of(&pending, 2).len(), 3);
    // …while an end on the edge of a file is left alone.
    assert_eq!(chunk::chunk_of(&pending, 1).len(), 1);
    assert_eq!(chunk::chunk_of(&pending, 3).len(), 3);
    assert_eq!(chunk::chunk_of(&pending, 9).len(), 4);
}

#[test]
fn acceptance_windows() {
    let seg = Segment::new;
    let long = 40 * 60_000;
    assert!(chunk::accept_intro(seg(0, 30_000), long));
    assert!(chunk::accept_intro(seg(340_000, 360_000), long), "an intro after a long cold open, within 8 minutes");
    assert!(!chunk::accept_intro(seg(0, 8_000), long), "too short");
    assert!(!chunk::accept_intro(seg(0, 160_000), long), "too long");
    assert!(!chunk::accept_intro(seg(0, 100_000), 300_000), "over 25% of the episode");
    assert!(!chunk::accept_intro(seg(500_000, 530_000), long), "starts too late");
    assert!(
        !chunk::accept_intro(seg(267_000, 297_000), 300_000),
        "a run in the back half of a short episode is the credits, not the intro"
    );
    // A template is a confirmed intro, so one shorter match is enough.
    assert!(chunk::accept_template_intro(seg(0, 9_000), long));
    assert!(!chunk::accept_template_intro(seg(0, 7_000), long), "too short");
    assert!(!chunk::accept_template_intro(seg(500_000, 530_000), long), "starts too late");
    assert!(chunk::accept_outro(seg(200_000, 240_000), 240_000));
    assert!(!chunk::accept_outro(seg(200_000, 215_000), 240_000), "too short");
    assert!(!chunk::accept_outro(seg(0, 30_000), 240_000), "ends too early");
}

#[test]
fn neighbours_are_the_nearest_episodes() {
    let slices: Vec<EpisodeSlice> = (0..7).map(|_| slice(Uuid::new_v4(), false, 0, 1)).collect();
    let neighbours = chunk::neighbours_of(&slices, 3);
    assert_eq!(neighbours, [&slices[2], &slices[4], &slices[1], &slices[5]]);
    assert_eq!(chunk::neighbours_of(&slices[..3], 0).len(), 2);
}

#[test]
fn ends_inward_orders_from_both_ends_and_keeps_multi_episode_slices_together() {
    let file_b = Uuid::new_v4();
    let a = slice(Uuid::new_v4(), false, 0, 1);
    let b1 = slice(file_b, true, 0, 1);
    let b2 = slice(file_b, true, 1, 2);
    let c = slice(Uuid::new_v4(), false, 0, 1);
    let d = slice(Uuid::new_v4(), false, 0, 1);
    let ordered = chunk::ends_inward(&[a.clone(), b1.clone(), b2.clone(), c.clone(), d.clone()]);
    // First, last, then inward, with the two slices of the second file moving as one.
    assert_eq!(ordered, [a, d, b1, b2, c]);
}

#[test]
fn every_phase_is_fingerprinted_from_the_same_samples() {
    let pcm = melody(5_000, 9);
    let prints = chunk::phase_prints(&pcm);
    assert_eq!(prints.len(), 4);
    assert_eq!(prints[0], ister_disk::segments::fingerprint::fingerprint(&pcm, 16_000));
    assert_eq!(prints[2], ister_disk::segments::fingerprint::fingerprint(&pcm[1024..], 16_000));
    // Audio shorter than a shift leaves nothing to fingerprint.
    assert!(chunk::phase_prints(&pcm[..100]).iter().all(|print| print.is_empty()));
}

#[tokio::test]
async fn template_mode_finds_the_intro_once_the_season_has_three_confirmed_intros() {
    let Some(mut season) = Season::of_three().await else { return };
    // A fourth episode joins a season whose first three are detected, with their intros.
    for file in season.files.clone() {
        season.stamp(&file).await;
        season.insert_intro(&file).await;
    }
    let file = season.add_episode(Some(&episode_audio(3, MIDDLE_MS)), EPISODE_MS).await;

    season.handler(10).handle(season.event()).await.unwrap();

    let rows = season.segments_of(&file).await;
    let intros = of_type(&rows, "INTRO");
    assert_eq!(intros.len(), 1);
    assert_eq!(intros[0].start_in_milliseconds, 0);
    assert!((intros[0].end_in_milliseconds - INTRO_MS).abs() <= 2_000, "intro end was {}", intros[0].end_in_milliseconds);
    assert_eq!(season.version_of(&file).await, Some(SEGMENT_DETECTOR_VERSION));
    // The rows of the episodes that were done are left as they were.
    for done in &season.files[..3] {
        assert_eq!(season.segments_of(done).await.len(), 1);
    }
    assert_eq!(season.successors().len(), 1);
    season.world.close().await;
}

/// An episode whose intro is cut short shares too little with any neighbour for the pairwise
/// stage, but enough with a confirmed intro: the retry at the end of the season finds it.
#[tokio::test]
async fn the_last_chunk_retries_a_missed_intro_against_the_templates() {
    let Some(mut season) = Season::create().await else { return };
    for index in 0..3 {
        season.add_episode(Some(&episode_audio(index, SHORT_MIDDLE_MS)), SHORT_EPISODE_MS).await;
    }
    let short_intro = &melody(INTRO_MS, 1)[..9_500 * 16];
    let rest_ms = SHORT_EPISODE_MS - 9_500 - OUTRO_MS;
    let audio = concat(&[short_intro, &melody(rest_ms, 200), &melody(OUTRO_MS, 2)]);
    let odd = season.add_episode(Some(&audio), SHORT_EPISODE_MS).await;

    season.handler(10).handle(season.event()).await.unwrap();

    for file in &season.files[..3] {
        let rows = season.segments_of(file).await;
        let intros = of_type(&rows, "INTRO");
        assert_eq!(intros.len(), 1, "{rows:?}");
        assert!((intros[0].end_in_milliseconds - INTRO_MS).abs() <= 2_000);
    }
    let rows = season.segments_of(&odd).await;
    let intros = of_type(&rows, "INTRO");
    assert_eq!(intros.len(), 1, "{rows:?}");
    assert_eq!(intros[0].start_in_milliseconds, 0);
    assert!((8_000..10_000).contains(&intros[0].end_in_milliseconds), "intro end was {}", intros[0].end_in_milliseconds);
    assert_eq!(of_type(&rows, "OUTRO").len(), 1);
    assert_eq!(season.version_of(&odd).await, Some(SEGMENT_DETECTOR_VERSION));
    season.world.close().await;
}

/// A file that holds two episodes is two slices: each gets its segments in the time of the
/// file, with its episode on the row, and the file is never split over two chunks.
#[tokio::test]
async fn the_episodes_of_one_file_get_their_own_segments_in_file_time() {
    // Long enough for the window the credits are looked for in to leave the intro out: in a
    // shorter episode the longer of the two shared runs wins that window.
    const LONG_MIDDLE_MS: i64 = 230_000;
    const LONG_EPISODE_MS: i64 = INTRO_MS + LONG_MIDDLE_MS + OUTRO_MS;
    let Some(mut season) = Season::create().await else { return };
    let single = season.add_episode(Some(&episode_audio(0, LONG_MIDDLE_MS)), LONG_EPISODE_MS).await;
    let double_audio = concat(&[&episode_audio(1, LONG_MIDDLE_MS), &episode_audio(2, LONG_MIDDLE_MS)]);
    let second = season.episode().await;
    let double = season.file(second, Some(&double_audio), 2 * LONG_EPISODE_MS).await;
    let third = season.episode().await;
    for (part, episode_id) in [second, third].into_iter().enumerate() {
        sqlx::query(
            "insert into media_file_episode_entity
               (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
                start_in_milliseconds, duration_in_milliseconds)
             values ($1, now(), now(), $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(double.id)
        .bind(episode_id)
        .bind(part as i32 + 1)
        .bind(part as i64 * LONG_EPISODE_MS)
        .bind(LONG_EPISODE_MS)
        .execute(season.world.pool())
        .await
        .unwrap();
    }

    // A chunk of two would end between the two episodes of the file: it is stretched to three.
    season.handler(2).handle(season.event()).await.unwrap();

    assert_eq!(season.version_of(&single).await, Some(SEGMENT_DETECTOR_VERSION));
    assert_eq!(season.version_of(&double).await, Some(SEGMENT_DETECTOR_VERSION));
    assert!(season.segments_of(&single).await.iter().all(|row| row.episode_entity_id.is_none()));
    let rows = season.segments_of(&double).await;
    for (part, episode_id) in [second, third].into_iter().enumerate() {
        let offset = part as i64 * LONG_EPISODE_MS;
        let own: Vec<MediaFileSegment> =
            rows.iter().filter(|row| row.episode_entity_id == Some(episode_id)).cloned().collect();
        let intro = of_type(&own, "INTRO");
        assert_eq!(intro.len(), 1, "{rows:?}");
        assert_eq!(intro[0].start_in_milliseconds, offset);
        assert!((intro[0].end_in_milliseconds - offset - INTRO_MS).abs() <= 2_000);
        let outro = of_type(&own, "OUTRO");
        assert_eq!(outro.len(), 1, "{rows:?}");
        assert!((outro[0].start_in_milliseconds - offset - INTRO_MS - LONG_MIDDLE_MS).abs() <= 2_000);
        assert!(outro[0].end_in_milliseconds <= offset + LONG_EPISODE_MS);
    }
    assert_eq!(rows.len(), 4);
    // Nothing remained, so what follows is the last sweep only.
    assert_eq!(season.successors().len(), 1);
    season.world.close().await;
}

#[tokio::test]
async fn the_listener_is_on_the_queues_of_the_directories_this_node_detects_for() {
    let Some(world) = World::create().await else { return };
    let listeners = ister_disk::segments::listeners(&world.deps);
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].event(), EventType::DetectSegments);
    let expected = world
        .deps
        .queue_names
        .queues_for("app.ister.server.DetectSegments", ister_core::queues::HelperJob::DetectSegments);
    assert_eq!(listeners[0].queues(), expected);
    world.close().await;
}

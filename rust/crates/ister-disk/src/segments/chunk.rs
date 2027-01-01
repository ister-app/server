//! Intro and credits of the episodes of a season: the audio fingerprints of neighbouring
//! episodes are compared and the runs they share are stored as `media_file_segment_entity`
//! rows, in the time of the file.
//!
//! One call detects at most one chunk of episodes, so that one message never runs longer than
//! the broker's consumer timeout. A season gets a message per analyzed episode file, so a call
//! must be idempotent, and it is: an episode whose file already carries the current detector
//! version is only material to compare with. That idempotence is serial, not concurrent (the
//! result replaces the rows of a file, and two writers neither see nor undo each other's rows),
//! so a season is claimed with an advisory lock that does not wait, and a message that does
//! not get it is dropped. Only files in the directory of the event are looked at: a season
//! spread over nodes pairs the episodes of each directory among themselves.
//!
//! Two ways to find an intro, both robust against a lag that falls between two hash frames
//! (see [`PHASE_SHIFTS_SAMPLES`]):
//! - **Pairwise**: an episode against up to [`MAX_NEIGHBOURS`] neighbours in the season, the
//!   median over at least two pairs that agree. Pending episodes go from the ends of the season
//!   inward, so both ends give confirmed intros early.
//! - **Template**: once the season has [`TEMPLATE_SUPPORT`] confirmed intros, the remaining
//!   episodes are matched against those intros themselves. A template is an intro that is known
//!   to be one, so a single match down to [`TEMPLATE_INTRO_MIN_MS`] is enough, which rescues an
//!   episode whose variant of the intro no neighbour shares, and matching some 20 s of template
//!   is far cheaper than aligning two whole windows. When the last chunk of a season is done,
//!   the episodes the pairwise stage found nothing for get one try against the templates.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use ister_core::HandlerError;
use ister_db::rows::{Directory, MediaFile, MediaFileSegment};
use ister_domain::media_files;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use uuid::Uuid;

use super::fingerprint::{self, Fingerprint, HOP_SIZE};
use super::matcher::{self, Segment};
use super::pcm::{PcmSource, SAMPLE_RATE};
use crate::activity::{SHOW, Subject};
use crate::deps::DiskDeps;
use crate::scan::SEGMENT_DETECTOR_VERSION;
use crate::store;

/// The advisory-lock namespace of season detection, so that a season key never collides with
/// another user of advisory locks.
pub const SEGMENT_DETECTION_LOCK_NAMESPACE: i32 = 1;

pub const INTRO_WINDOW_MS: i64 = 10 * 60_000;
pub const OUTRO_WINDOW_MS: i64 = 4 * 60_000;
pub const INTRO_MIN_MS: i64 = 10_000;
pub const INTRO_MAX_MS: i64 = 150_000;
/// An intro starts within the first 8 minutes; shared audio after that is a motif.
pub const INTRO_MAX_START_MS: i64 = 8 * 60_000;
pub const OUTRO_MIN_MS: i64 = 20_000;
/// The shared run of the credits ends within this much of the end of the file.
pub const OUTRO_END_SLACK_MS: i64 = 60_000;

/// An episode is compared with at most this many neighbours, by episode order.
pub const MAX_NEIGHBOURS: usize = 4;

/// The hash hop is 128 ms. When the true lag between two episodes falls between hops, every
/// frame pair looks at audio that is up to half a hop apart and the hashes drift. Each
/// fingerprint to compare with is therefore computed at these sample offsets (quarter hops) and
/// the phase with the longest shared run wins, which leaves a misalignment of at most an eighth
/// of a hop (16 ms).
pub const PHASE_SHIFTS_SAMPLES: [usize; 4] = [0, HOP_SIZE / 4, HOP_SIZE / 2, 3 * HOP_SIZE / 4];

/// Template matching starts once the season has this many confirmed intros.
pub const TEMPLATE_SUPPORT: usize = 3;

/// A template is a confirmed intro, so one shorter match can be trusted where the pairwise
/// stage wants [`INTRO_MIN_MS`] over two neighbours that agree.
pub const TEMPLATE_INTRO_MIN_MS: i64 = 8_000;

const INTRO: &str = "INTRO";
const OUTRO: &str = "OUTRO";

/// One chunk of work. `remaining` counts the pending episodes that are left for a successor
/// message; `directory_name` routes that successor to the queue of the same directory. A chunk
/// that did work always gets a successor, also with nothing remaining: a last sweep for the
/// episodes that were analyzed while the season was locked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub processed: usize,
    pub remaining: usize,
    pub directory_name: Option<String>,
}

impl Chunk {
    fn nothing() -> Self {
        Self { processed: 0, remaining: 0, directory_name: None }
    }
}

/// The part of a media file that is one episode: the whole file, or its share of a file that
/// holds several episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeSlice {
    pub media_file_id: Uuid,
    pub path: String,
    pub detector_version: Option<i32>,
    pub episode_id: Uuid,
    pub multi_episode: bool,
    pub slice_start_ms: i64,
    pub slice_end_ms: i64,
}

impl EpisodeSlice {
    pub fn slice_length_ms(&self) -> i64 {
        self.slice_end_ms - self.slice_start_ms
    }

    /// True when detection, at the current version, never ran for the file.
    pub fn needs_detection(&self) -> bool {
        self.detector_version.is_none_or(|version| version < SEGMENT_DETECTOR_VERSION)
    }

    fn outro_window_length_ms(&self) -> i64 {
        OUTRO_WINDOW_MS.min(self.slice_length_ms())
    }
}

/// A segment as it is, or is about to be, in the table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SegmentRow {
    media_file_id: Uuid,
    episode_id: Option<Uuid>,
    kind: String,
    start_ms: i64,
    end_ms: i64,
}

impl SegmentRow {
    /// In the time of the file; the episode is only there to tell the episodes of one file apart.
    fn of(slice: &EpisodeSlice, kind: &str, start_ms: i64, end_ms: i64) -> Self {
        Self {
            media_file_id: slice.media_file_id,
            episode_id: slice.multi_episode.then_some(slice.episode_id),
            kind: kind.to_string(),
            start_ms,
            end_ms,
        }
    }
}

/// What the season looks like once this chunk is stored: the files detection ran for and the
/// segments of every file. The last stage of a chunk reads it instead of the table, so that the
/// whole chunk is written in one go after all audio work is done.
#[derive(Debug, Default)]
struct SeasonView {
    segments: HashMap<Uuid, Vec<SegmentRow>>,
    detected: HashSet<Uuid>,
}

impl SeasonView {
    fn intro_of(&self, slice: &EpisodeSlice) -> Option<&SegmentRow> {
        self.segments.get(&slice.media_file_id)?.iter().find(|row| {
            row.kind == INTRO && row.episode_id.is_none_or(|episode_id| episode_id == slice.episode_id)
        })
    }

    /// The confirmed intro of every slice detection ran for, in season order.
    fn confirmed_intros(&self, slices: &[EpisodeSlice]) -> Vec<&SegmentRow> {
        slices
            .iter()
            .filter(|slice| self.detected.contains(&slice.media_file_id))
            .filter_map(|slice| self.intro_of(slice))
            .collect()
    }
}

type Prints = Arc<Vec<Fingerprint>>;

/// The fingerprints of one message: computed once per episode, not once per pairing.
#[derive(Default)]
struct PrintCache {
    intro: HashMap<Uuid, Prints>,
    outro: HashMap<Uuid, Prints>,
}

/// The season claimed for detection, on a connection of its own. The claim belongs to the
/// database session, not to a transaction: the audio work takes minutes and no transaction may
/// stay open around it. It conflicts with a claim that another node holds for its transaction.
struct SeasonLock {
    connection: Option<PoolConnection<Postgres>>,
    season_id: Uuid,
}

impl SeasonLock {
    async fn try_acquire(pool: &PgPool, season_id: Uuid) -> sqlx::Result<Option<Self>> {
        let mut connection = pool.acquire().await?;
        let locked: bool = sqlx::query_scalar("select pg_try_advisory_lock($1, hashtext(cast($2 as text)))")
            .bind(SEGMENT_DETECTION_LOCK_NAMESPACE)
            .bind(season_id)
            .fetch_one(&mut *connection)
            .await?;
        Ok(locked.then_some(Self { connection: Some(connection), season_id }))
    }

    fn connection(&mut self) -> Option<&mut PgConnection> {
        self.connection.as_deref_mut()
    }

    async fn release(mut self) {
        let Some(mut connection) = self.connection.take() else { return };
        let released = sqlx::query_scalar::<_, bool>("select pg_advisory_unlock($1, hashtext(cast($2 as text)))")
            .bind(SEGMENT_DETECTION_LOCK_NAMESPACE)
            .bind(self.season_id)
            .fetch_one(&mut *connection)
            .await;
        if !matches!(released, Ok(true)) {
            // The claim ends with its session: a connection that may still hold it must not
            // go back into the pool.
            drop(connection.detach());
        }
    }
}

impl Drop for SeasonLock {
    fn drop(&mut self) {
        // Not released (the work was cancelled halfway): end the session, and the claim with it.
        if let Some(connection) = self.connection.take() {
            drop(connection.detach());
        }
    }
}

pub struct SegmentDetectionChunkProcessor {
    deps: DiskDeps,
    source: Arc<dyn PcmSource>,
}

impl SegmentDetectionChunkProcessor {
    pub fn new(deps: DiskDeps, source: Arc<dyn PcmSource>) -> Self {
        Self { deps, source }
    }

    pub async fn process(&self, season_id: Uuid, directory_id: Uuid, chunk_size: usize) -> Result<Chunk, HandlerError> {
        let Some(mut lock) = SeasonLock::try_acquire(&self.deps.pool, season_id).await? else {
            // Someone else is detecting this season. Every analyzed episode file asks for the
            // detection of its season, so a sweep of re-analysis delivers many messages for one
            // season at once; side by side they would do the fingerprinting twice and store
            // every segment once per consumer. The holder's chain of chunks finishes the season.
            tracing::debug!("Season {season_id} is already being detected, skipping this message");
            return Ok(Chunk::nothing());
        };
        let chunk = match lock.connection() {
            Some(connection) => self.process_claimed(connection, season_id, directory_id, chunk_size).await,
            None => Ok(Chunk::nothing()),
        };
        // Released before the caller sends the successor, which must find the season free.
        lock.release().await;
        chunk
    }

    async fn process_claimed(
        &self,
        conn: &mut PgConnection,
        season_id: Uuid,
        directory_id: Uuid,
        chunk_size: usize,
    ) -> Result<Chunk, HandlerError> {
        let episode_ids: Vec<Uuid> =
            sqlx::query_scalar("select id from episode_entity where season_entity_id = $1 order by number")
                .bind(season_id)
                .fetch_all(&mut *conn)
                .await?;
        if !episode_ids.is_empty() {
            report_season(conn, season_id).await?;
        }
        let slices = local_analyzed_slices(conn, &episode_ids, directory_id).await?;
        let pending: Vec<EpisodeSlice> = slices.iter().filter(|slice| slice.needs_detection()).cloned().collect();
        if pending.is_empty() {
            return Ok(Chunk::nothing());
        }
        if slices.len() < 2 {
            // Not enough to compare yet; the message of a later episode tries again.
            tracing::debug!(
                "Season {season_id} has {} analyzable local episode(s), skipping segment detection",
                slices.len()
            );
            return Ok(Chunk::nothing());
        }
        let Some(directory) = store::find_directory(&self.deps.pool, directory_id).await? else {
            return Ok(Chunk::nothing());
        };
        let ordered = ends_inward(&pending);
        let work_set = chunk_of(&ordered, chunk_size);
        let hop_ms = fingerprint::hop_millis(SAMPLE_RATE);
        let min_support = if slices.len() == 2 { 1 } else { 2 };
        let mut view = load_view(conn, &slices).await?;
        let mut cache = PrintCache::default();
        let template_prints = self.intro_template_prints(&directory, &view, &slices).await?;

        ister_core::activity::step("fingerprint");
        let mut rows_by_file: Vec<(Uuid, Vec<SegmentRow>)> = Vec::new();
        for slice in work_set {
            let intro = if template_prints.is_empty() {
                self.pairwise_intro(&directory, slice, &slices, min_support, &mut cache, hop_ms).await?
            } else {
                self.template_intro(&directory, slice, &template_prints, &mut cache, hop_ms).await?
            };
            let outro = self.pairwise_outro(&directory, slice, &slices, min_support, &mut cache, hop_ms).await?;
            let index = match rows_by_file.iter().position(|(file_id, _)| *file_id == slice.media_file_id) {
                Some(index) => index,
                None => {
                    rows_by_file.push((slice.media_file_id, Vec::new()));
                    rows_by_file.len() - 1
                }
            };
            let rows = &mut rows_by_file[index].1;
            if let Some(run) = intro {
                let start = slice.slice_start_ms;
                rows.push(SegmentRow::of(slice, INTRO, start + run.start_ms, start + run.end_ms));
            }
            if let Some(run) = outro {
                let window_offset = slice.slice_end_ms - slice.outro_window_length_ms();
                rows.push(SegmentRow::of(slice, OUTRO, window_offset + run.start_ms, window_offset + run.end_ms));
            }
        }

        ister_core::activity::step("match");
        // Found or not, the files of this chunk count as detected from here on, so that they
        // are not detected again until a re-analysis resets them or the version goes up.
        for (file_id, rows) in &rows_by_file {
            view.segments.insert(*file_id, rows.clone());
            view.detected.insert(*file_id);
        }
        let remaining = pending.len() - work_set.len();
        let retried = if remaining == 0 {
            self.retry_missed_intros(&directory, &view, &slices, &mut cache, hop_ms).await?
        } else {
            Vec::new()
        };

        let mut tx = sqlx::Connection::begin(&mut *conn).await?;
        for (file_id, rows) in &rows_by_file {
            sqlx::query("delete from media_file_segment_entity where media_file_entity_id = $1")
                .bind(file_id)
                .execute(&mut *tx)
                .await?;
            for row in rows {
                insert_segment(&mut tx, row).await?;
            }
            sqlx::query("update media_file_entity set segment_detector_version = $2, date_updated = $3 where id = $1")
                .bind(file_id)
                .bind(SEGMENT_DETECTOR_VERSION)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
        }
        for row in &retried {
            insert_segment(&mut tx, row).await?;
        }
        tx.commit().await?;

        for (file_id, rows) in &rows_by_file {
            let path = slices.iter().find(|slice| slice.media_file_id == *file_id).map_or("", |slice| slice.path.as_str());
            tracing::info!("Segment detection for {path}: {} segment(s)", rows.len());
        }
        for row in &retried {
            let path = slices.iter().find(|slice| slice.media_file_id == row.media_file_id).map_or("", |s| s.path.as_str());
            tracing::info!("Template retry found an intro for {path}: {}..{} ms", row.start_ms, row.end_ms);
        }
        // The name routes the successor. It is also there when nothing remains: the caller
        // then has one more sweep done, because an episode that was analyzed while this chain
        // held the season had its own message dropped and is only seen by a chunk that starts
        // after it. That sweep finds nothing in a complete season and ends the chain.
        Ok(Chunk { processed: work_set.len(), remaining, directory_name: Some(directory.name) })
    }

    /// The intro out of up to [`MAX_NEIGHBOURS`] pairings with neighbours, by their median.
    async fn pairwise_intro(
        &self,
        directory: &Directory,
        slice: &EpisodeSlice,
        slices: &[EpisodeSlice],
        min_support: usize,
        cache: &mut PrintCache,
        hop_ms: i64,
    ) -> Result<Option<Segment>, HandlerError> {
        let own = self.intro_prints(directory, cache, slice).await?;
        let mut candidates = Vec::new();
        for neighbour in neighbours_of(slices, index_of(slices, slice)) {
            let others = self.intro_prints(directory, cache, neighbour).await?;
            if let Some(run) = best_over_phases(own.clone(), others, hop_ms).await?
                && accept_intro(run, slice.slice_length_ms())
            {
                candidates.push(run);
            }
        }
        Ok(matcher::aggregate(&candidates, min_support))
    }

    /// The credits out of up to [`MAX_NEIGHBOURS`] pairings with neighbours, by their median.
    async fn pairwise_outro(
        &self,
        directory: &Directory,
        slice: &EpisodeSlice,
        slices: &[EpisodeSlice],
        min_support: usize,
        cache: &mut PrintCache,
        hop_ms: i64,
    ) -> Result<Option<Segment>, HandlerError> {
        let own = self.outro_prints(directory, cache, slice).await?;
        let mut candidates = Vec::new();
        for neighbour in neighbours_of(slices, index_of(slices, slice)) {
            let others = self.outro_prints(directory, cache, neighbour).await?;
            if let Some(run) = best_over_phases(own.clone(), others, hop_ms).await?
                && accept_outro(run, slice.outro_window_length_ms())
            {
                candidates.push(run);
            }
        }
        Ok(matcher::aggregate(&candidates, min_support))
    }

    /// The intro window of the slice against every phase of every template; the longest run wins.
    async fn template_intro(
        &self,
        directory: &Directory,
        slice: &EpisodeSlice,
        template_prints: &Prints,
        cache: &mut PrintCache,
        hop_ms: i64,
    ) -> Result<Option<Segment>, HandlerError> {
        let own = self.intro_prints(directory, cache, slice).await?;
        let run = best_over_phases(own, template_prints.clone(), hop_ms).await?;
        Ok(run.filter(|run| accept_template_intro(*run, slice.slice_length_ms())))
    }

    /// The confirmed intros of the season as fingerprints to match against; none while fewer
    /// than [`TEMPLATE_SUPPORT`] episodes have one. Three intros spread over the season (first,
    /// middle, last) are decoded, each at every phase shift, so that a season that changes its
    /// intro halfway gives more than one variant.
    async fn intro_template_prints(
        &self,
        directory: &Directory,
        view: &SeasonView,
        slices: &[EpisodeSlice],
    ) -> Result<Prints, HandlerError> {
        let intros = view.confirmed_intros(slices);
        if intros.len() < TEMPLATE_SUPPORT {
            return Ok(Prints::default());
        }
        let mut prints = Vec::new();
        for intro in [intros[0], intros[intros.len() / 2], intros[intros.len() - 1]] {
            let Some(file) = slices.iter().find(|slice| slice.media_file_id == intro.media_file_id) else {
                continue;
            };
            let pcm = self.read(directory, file, intro.start_ms, intro.end_ms - intro.start_ms).await?;
            prints.extend(phase_prints_off_thread(pcm).await?);
        }
        Ok(Arc::new(prints))
    }

    /// The second pass over a finished season: an episode the pairwise stage found no intro for
    /// gets one try against the templates. Cheap, and the episodes it decodes again are few.
    async fn retry_missed_intros(
        &self,
        directory: &Directory,
        view: &SeasonView,
        slices: &[EpisodeSlice],
        cache: &mut PrintCache,
        hop_ms: i64,
    ) -> Result<Vec<SegmentRow>, HandlerError> {
        let template_prints = self.intro_template_prints(directory, view, slices).await?;
        if template_prints.is_empty() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for slice in slices {
            if view.intro_of(slice).is_some() {
                continue;
            }
            if let Some(run) = self.template_intro(directory, slice, &template_prints, cache, hop_ms).await? {
                let start = slice.slice_start_ms;
                found.push(SegmentRow::of(slice, INTRO, start + run.start_ms, start + run.end_ms));
            }
        }
        Ok(found)
    }

    async fn intro_prints(
        &self,
        directory: &Directory,
        cache: &mut PrintCache,
        slice: &EpisodeSlice,
    ) -> Result<Prints, HandlerError> {
        if let Some(prints) = cache.intro.get(&slice.episode_id) {
            return Ok(prints.clone());
        }
        let duration = INTRO_WINDOW_MS.min(slice.slice_length_ms());
        let pcm = self.read(directory, slice, slice.slice_start_ms, duration).await?;
        let prints = Arc::new(phase_prints_off_thread(pcm).await?);
        cache.intro.insert(slice.episode_id, prints.clone());
        Ok(prints)
    }

    async fn outro_prints(
        &self,
        directory: &Directory,
        cache: &mut PrintCache,
        slice: &EpisodeSlice,
    ) -> Result<Prints, HandlerError> {
        if let Some(prints) = cache.outro.get(&slice.episode_id) {
            return Ok(prints.clone());
        }
        let window = slice.outro_window_length_ms();
        let pcm = self.read(directory, slice, slice.slice_end_ms - window, window).await?;
        let prints = Arc::new(phase_prints_off_thread(pcm).await?);
        cache.outro.insert(slice.episode_id, prints.clone());
        Ok(prints)
    }

    async fn read(
        &self,
        directory: &Directory,
        slice: &EpisodeSlice,
        offset_ms: i64,
        duration_ms: i64,
    ) -> Result<Vec<i16>, HandlerError> {
        let input = self
            .deps
            .inputs
            .resolve(directory, slice.media_file_id, &slice.path)
            .await
            .map_err(anyhow::Error::from)?;
        Ok(self.source.read_mono_pcm(&input, offset_ms, duration_ms).await)
    }
}

/// Tells the activity screen which season this is: "S02" of its show.
async fn report_season(conn: &mut PgConnection, season_id: Uuid) -> sqlx::Result<()> {
    let season: Option<(Uuid, String, i32)> = sqlx::query_as(
        "select s.id, s.name, se.number from season_entity se
         join show_entity s on s.id = se.show_entity_id
         where se.id = $1",
    )
    .bind(season_id)
    .fetch_optional(conn)
    .await?;
    if let Some((show_id, show_name, number)) = season {
        Subject::default().with_context(SHOW, show_id, Some(show_name)).with_title(format!("S{number:02}")).report();
    }
    Ok(())
}

/// The episodes of the season as slices that can be analyzed, in episode order: one per episode
/// with an analyzed media file (a duration) in the directory of the event.
async fn local_analyzed_slices(
    conn: &mut PgConnection,
    episode_ids: &[Uuid],
    directory_id: Uuid,
) -> sqlx::Result<Vec<EpisodeSlice>> {
    let mut slices = Vec::new();
    for &episode_id in episode_ids {
        let file = media_files::files_for_episode(conn, episode_id)
            .await?
            .into_iter()
            .find(|file| file.directory_entity_id == directory_id && file.duration_in_milliseconds.unwrap_or(0) > 0);
        if let Some(file) = file
            && let Some(slice) = slice_for(conn, file, episode_id).await?
        {
            slices.push(slice);
        }
    }
    Ok(slices)
}

async fn slice_for(conn: &mut PgConnection, file: MediaFile, episode_id: Uuid) -> sqlx::Result<Option<EpisodeSlice>> {
    let (multi_episode, start, end) = match media_files::segment_for(conn, file.id, episode_id).await? {
        Some(part) if part.duration_in_milliseconds > 0 => {
            (true, part.start_in_milliseconds, part.start_in_milliseconds + part.duration_in_milliseconds)
        }
        // A file with several episodes whose boundaries were never computed.
        Some(_) => return Ok(None),
        None => (false, 0, file.duration_in_milliseconds.unwrap_or(0)),
    };
    Ok(Some(EpisodeSlice {
        media_file_id: file.id,
        path: file.path,
        detector_version: file.segment_detector_version,
        episode_id,
        multi_episode,
        slice_start_ms: start,
        slice_end_ms: end,
    }))
}

/// The season as the table has it.
async fn load_view(conn: &mut PgConnection, slices: &[EpisodeSlice]) -> sqlx::Result<SeasonView> {
    let mut file_ids: Vec<Uuid> = slices.iter().map(|slice| slice.media_file_id).collect();
    file_ids.sort_unstable();
    file_ids.dedup();
    let rows: Vec<MediaFileSegment> = sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_segment_entity where media_file_entity_id = any($1) order by date_created, id",
        MediaFileSegment::COLUMNS
    )))
    .bind(&file_ids)
    .fetch_all(conn)
    .await?;
    let mut view = SeasonView::default();
    for row in rows {
        view.segments.entry(row.media_file_entity_id).or_default().push(SegmentRow {
            media_file_id: row.media_file_entity_id,
            episode_id: row.episode_entity_id,
            kind: row.r#type,
            start_ms: row.start_in_milliseconds,
            end_ms: row.end_in_milliseconds,
        });
    }
    view.detected =
        slices.iter().filter(|slice| !slice.needs_detection()).map(|slice| slice.media_file_id).collect();
    Ok(view)
}

async fn insert_segment(conn: &mut PgConnection, row: &SegmentRow) -> sqlx::Result<()> {
    let now = Utc::now();
    sqlx::query(
        "insert into media_file_segment_entity
           (id, date_created, date_updated, media_file_entity_id, episode_entity_id, type,
            start_in_milliseconds, end_in_milliseconds)
         values ($1, $2, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(row.media_file_id)
    .bind(row.episode_id)
    .bind(&row.kind)
    .bind(row.start_ms)
    .bind(row.end_ms)
    .execute(conn)
    .await?;
    Ok(())
}

fn index_of(slices: &[EpisodeSlice], slice: &EpisodeSlice) -> usize {
    slices.iter().position(|other| other.episode_id == slice.episode_id).unwrap_or(0)
}

/// The longest run over every phase of the other side. Aligning two windows is a few hundred
/// million comparisons: off the threads that serve the other consumers.
async fn best_over_phases(own: Prints, others: Prints, hop_ms: i64) -> Result<Option<Segment>, HandlerError> {
    let best = tokio::task::spawn_blocking(move || {
        let own = own.first()?;
        let mut best: Option<Segment> = None;
        for other in others.iter() {
            if let Some(run) = matcher::longest_common_run(own, other, hop_ms)
                && best.is_none_or(|best| run.length_ms() > best.length_ms())
            {
                best = Some(run);
            }
        }
        best
    })
    .await
    .map_err(anyhow::Error::from)?;
    Ok(best)
}

async fn phase_prints_off_thread(pcm: Vec<i16>) -> Result<Vec<Fingerprint>, HandlerError> {
    Ok(tokio::task::spawn_blocking(move || phase_prints(&pcm)).await.map_err(anyhow::Error::from)?)
}

/// One fingerprint per phase shift, the unshifted one first, from audio that was decoded once.
pub fn phase_prints(pcm: &[i16]) -> Vec<Fingerprint> {
    PHASE_SHIFTS_SAMPLES
        .iter()
        .map(|&shift| fingerprint::fingerprint(&pcm[shift.min(pcm.len())..], SAMPLE_RATE))
        .collect()
}

/// The first `chunk_size` pending slices, stretched so that the slices of one file with several
/// episodes never straddle the end of a chunk: the detector version is stamped per file, so a
/// slice left behind would not be pending for the successor and would lose its segments.
pub fn chunk_of(pending: &[EpisodeSlice], chunk_size: usize) -> &[EpisodeSlice] {
    let mut end = chunk_size.min(pending.len());
    while end > 0 && end < pending.len() && pending[end].media_file_id == pending[end - 1].media_file_id {
        end += 1;
    }
    &pending[..end]
}

/// Pending slices from the ends of the season inward (first, last, second, second to last, …),
/// so that confirmed intros build up from both ends before the template stage takes over: a
/// season that changes its intro halfway then gives templates from both sides. The slices of
/// one file stay next to each other, for the stretching of [`chunk_of`].
pub fn ends_inward(pending: &[EpisodeSlice]) -> Vec<EpisodeSlice> {
    let mut groups: Vec<Vec<&EpisodeSlice>> = Vec::new();
    for slice in pending {
        match groups.last_mut() {
            Some(group) if group[0].media_file_id == slice.media_file_id => group.push(slice),
            _ => groups.push(vec![slice]),
        }
    }
    let mut ordered = Vec::with_capacity(pending.len());
    let (mut low, mut high) = (0, groups.len());
    while low < high {
        ordered.extend(groups[low].iter().map(|slice| (*slice).clone()));
        low += 1;
        if low < high {
            high -= 1;
            ordered.extend(groups[high].iter().map(|slice| (*slice).clone()));
        }
    }
    ordered
}

pub fn accept_intro(run: Segment, slice_length_ms: i64) -> bool {
    run.length_ms() >= INTRO_MIN_MS && within_intro_bounds(run, slice_length_ms)
}

pub fn accept_template_intro(run: Segment, slice_length_ms: i64) -> bool {
    run.length_ms() >= TEMPLATE_INTRO_MIN_MS && within_intro_bounds(run, slice_length_ms)
}

fn within_intro_bounds(run: Segment, slice_length_ms: i64) -> bool {
    let max_length = INTRO_MAX_MS.min(slice_length_ms / 4);
    // The cap on the start is relative as well: in an episode shorter than twice the cap the
    // shared credits would otherwise pass for an intro.
    let max_start = INTRO_MAX_START_MS.min(slice_length_ms / 2);
    run.length_ms() <= max_length && run.start_ms <= max_start
}

pub fn accept_outro(run: Segment, window_length_ms: i64) -> bool {
    run.length_ms() >= OUTRO_MIN_MS && run.end_ms >= window_length_ms - OUTRO_END_SLACK_MS
}

/// Up to [`MAX_NEIGHBOURS`] slices nearest to the one at `index`, in episode order.
pub fn neighbours_of(slices: &[EpisodeSlice], index: usize) -> Vec<&EpisodeSlice> {
    let mut neighbours = Vec::new();
    let mut distance = 1;
    while neighbours.len() < MAX_NEIGHBOURS && distance < slices.len() {
        if index >= distance {
            neighbours.push(&slices[index - distance]);
        }
        if neighbours.len() < MAX_NEIGHBOURS && index + distance < slices.len() {
            neighbours.push(&slices[index + distance]);
        }
        distance += 1;
    }
    neighbours
}

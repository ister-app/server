//! Whether an interactive pass still has somebody to transcode for, and how far ahead of them
//! it is.
//!
//! A pass used to run to the end of its file once started, whether its viewer watched the whole
//! film or closed the player after a minute — holding an FFmpeg and a file slot that the next
//! viewer then had to wait for. Now a pass stops when
//!
//! - its viewer left: no playback session has the file open any more (the player said so, or
//!   its heartbeats stopped), and nobody asked this node for a segment of it either, for
//!   `idle-stop-seconds`;
//! - its viewer paused for longer than `pause-stop-seconds`;
//! - it is more than `max-lead-seconds` ahead of the furthest viewer;
//! - its rendition was only looked at: no more than [`OPENING_SEGMENTS`] segments next to each
//!   other were asked for, and the pass is [`PROBE_LEAD_SECONDS`] past them.
//!
//! The last one is for a player that opens every rendition a master playlist names before it
//! plays one of them, as FFmpeg's HLS demuxer (mpv) does, which reads the first segment and
//! already asks for the second: without it each of those passes ran on for `max-lead-seconds`
//! of media and kept the rendition that *is* played waiting for a thread.
//! Stopping is always safe to undo: what was written stays, and the request side starts a pass
//! at the first missing segment, in time through [`ViewerDemand::look_ahead_seconds`] or else
//! when a viewer asks for it.
//!
//! Two kinds of evidence count as a viewer: a playback session (known on every node, through
//! the status fan-out) and a segment request (seen only by the node that serves the viewer). A
//! node that has neither — it transcodes for a viewer of another node whose player sends no
//! heartbeats — cannot tell a viewer from none, and leaves the pass alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::java_fmt;
use crate::renditions::playlist_name_for;

/// A segment request that is older than this says nothing about a pass that begins now.
const REQUEST_MEMORY_MS: i64 = 300_000;

/// How long a request counts as "watching" when leaving is not what stops a pass.
const DEFAULT_RECENT_MS: i64 = 30_000;

/// Renditions remembered before the maps are tidied: a bound, not a tuning knob.
const MAX_REMEMBERED: usize = 1_000;

/// A pass asks at most this often; the answer changes on the scale of seconds.
const CHECK_INTERVAL_MS: i64 = 1_000;

/// How far past the one segment that was asked for a pass goes on, in seconds of media, while
/// nothing else of its rendition is asked for. Enough for a player that does go on with the
/// rendition to have something to play while the next pass starts.
pub const PROBE_LEAD_SECONDS: f64 = 30.0;

/// How many segments next to each other a player asks for when it only opens a rendition:
/// FFmpeg's HLS demuxer reads the first and opens the one after it ahead of time.
pub const OPENING_SEGMENTS: i32 = 2;

/// Somebody playing a media file, as the transcoder needs to know it: where they are, and for
/// how long they have been paused (zero while playing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer {
    pub position_in_milliseconds: i64,
    pub paused_for: Duration,
}

/// Who is playing what, on every node: the playback sessions the status fan-out brings.
pub trait PlaybackSessions: Send + Sync {
    /// The playback sessions that have `media_file_id` open.
    fn viewers_of(&self, media_file_id: Uuid) -> Vec<Viewer>;
}

/// When a pass that nobody waits for is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemandSettings {
    /// `app.ister.transcoder.hls.max-lead-seconds`: how far ahead of its furthest viewer a pass
    /// may get, in seconds of media; 0 = to the end.
    pub max_lead_seconds: i64,
    /// `app.ister.transcoder.hls.idle-stop-seconds`: how long after the last sign of a viewer a
    /// pass stops; 0 = never for that reason.
    pub idle_stop_seconds: i64,
    /// `app.ister.transcoder.hls.pause-stop-seconds`: a viewer paused for longer than this no
    /// longer keeps a pass running; 0 = a pause never ends it.
    pub pause_stop_seconds: i64,
}

impl Default for DemandSettings {
    fn default() -> Self {
        Self { max_lead_seconds: 600, idle_stop_seconds: 30, pause_stop_seconds: 600 }
    }
}

#[derive(Debug, Clone, Copy)]
struct Request {
    position_seconds: f64,
    at: i64,
    /// The segment the stretch of requests this one belongs to began with.
    first: i32,
    /// Whether that stretch went beyond the [`OPENING_SEGMENTS`] a player asks for to open the
    /// rendition.
    several: bool,
}

/// A playlist's segment starts, and the modification time they were read at.
struct Starts {
    modified: SystemTime,
    seconds: Arc<[f64]>,
}

pub struct ViewerDemand {
    sessions: Arc<dyn PlaybackSessions>,
    /// Milliseconds since the epoch.
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    /// Read at every decision, so a change of the limits holds for passes that are running.
    settings: Mutex<DemandSettings>,
    /// The last segment asked for on this node, per rendition (cache directory and segment prefix).
    last_requests: Mutex<HashMap<(PathBuf, String), Request>>,
    /// Segment start times read from a rendition's playlist, per playlist file.
    starts_cache: Mutex<HashMap<PathBuf, Starts>>,
}

/// What a thread that panicked left in these maps is as good as any: each is whole after every
/// statement that touches it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ViewerDemand {
    pub fn new(sessions: Arc<dyn PlaybackSessions>, settings: DemandSettings) -> Self {
        Self::with_clock(sessions, settings, || {
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
        })
    }

    pub fn with_clock(
        sessions: Arc<dyn PlaybackSessions>,
        settings: DemandSettings,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            sessions,
            clock: Box::new(clock),
            settings: Mutex::new(settings),
            last_requests: Mutex::default(),
            starts_cache: Mutex::default(),
        }
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn settings(&self) -> DemandSettings {
        *locked(&self.settings)
    }

    /// Changes when passes are stopped, also for the ones that are running.
    #[cfg(test)]
    pub(crate) fn set_limits(&self, max_lead_seconds: i64, idle_stop_seconds: i64) {
        let mut settings = locked(&self.settings);
        settings.max_lead_seconds = max_lead_seconds;
        settings.idle_stop_seconds = idle_stop_seconds;
    }

    /// Records that a viewer asked this node for segment `index` of a rendition.
    pub fn requested(&self, cache_dir: &Path, segment_prefix: &str, index: i32) {
        let now = self.now();
        {
            let mut last_requests = locked(&self.last_requests);
            if last_requests.len() > MAX_REMEMBERED {
                last_requests.retain(|_, request| now - request.at <= REQUEST_MEMORY_MS);
            }
        }
        {
            let mut starts_cache = locked(&self.starts_cache);
            if starts_cache.len() > MAX_REMEMBERED {
                starts_cache.clear();
            }
        }
        let position = self.start_of(cache_dir, segment_prefix, index);
        let mut last_requests = locked(&self.last_requests);
        let key = key(cache_dir, segment_prefix);
        let request = match last_requests.get(&key) {
            Some(last) if now - last.at <= REQUEST_MEMORY_MS => Request {
                position_seconds: position,
                at: now,
                first: last.first,
                several: last.several || (index - last.first).abs() >= OPENING_SEGMENTS,
            },
            _ => Request { position_seconds: position, at: now, first: index, several: false },
        };
        last_requests.insert(key, request);
    }

    /// How far past the segment a viewer asks for the next one should already be on its way, in
    /// seconds of media; 0 when passes are not held back and there is nothing to look ahead for.
    pub fn look_ahead_seconds(&self) -> f64 {
        self.settings().max_lead_seconds as f64 / 2.0
    }

    /// Where segment `index` of a rendition begins, in seconds; NaN when its playlist does not say.
    pub fn start_of(&self, cache_dir: &Path, segment_prefix: &str, index: i32) -> f64 {
        let starts = self.starts(cache_dir, segment_prefix);
        usize::try_from(index).ok().and_then(|index| starts.get(index).copied()).unwrap_or(f64::NAN)
    }

    /// The start of every segment the rendition's playlist lists; empty without a playlist.
    pub fn starts(&self, cache_dir: &Path, segment_prefix: &str) -> Arc<[f64]> {
        let Some(playlist_name) = playlist_name_for(segment_prefix) else { return Arc::from([]) };
        let playlist = cache_dir.join(playlist_name);
        let read = || -> Option<(SystemTime, Option<Arc<[f64]>>)> {
            let modified = std::fs::metadata(&playlist).ok()?.modified().ok()?;
            if let Some(cached) = locked(&self.starts_cache).get(&playlist)
                && cached.modified == modified
            {
                return Some((modified, Some(cached.seconds.clone())));
            }
            let text = std::fs::read_to_string(&playlist).ok()?;
            Some((modified, parse_starts(text.lines()).map(Arc::from)))
        };
        match read() {
            Some((modified, Some(seconds))) => {
                locked(&self.starts_cache).insert(playlist, Starts { modified, seconds: seconds.clone() });
                seconds
            }
            _ => {
                locked(&self.starts_cache).remove(&playlist);
                Arc::from([])
            }
        }
    }

    /// Begins watching the demand for one pass; ask it while the pass runs.
    pub fn watch(&self, cache_dir: &Path, segment_prefix: &str) -> Watch<'_> {
        let started_at = self.now();
        Watch {
            demand: self,
            cache_dir: cache_dir.to_path_buf(),
            segment_prefix: segment_prefix.to_string(),
            media_file_id: media_file_id_of(cache_dir),
            started_at,
            last_wanted: started_at,
            next_check: 0,
            saw_viewer: false,
        }
    }
}

/// Where every segment of a playlist begins, from the durations it lists; `None` when one of
/// them is no number.
pub fn parse_starts<'a>(playlist_lines: impl IntoIterator<Item = &'a str>) -> Option<Vec<f64>> {
    let mut starts = Vec::new();
    let mut at = 0.0;
    for line in playlist_lines {
        let Some(duration) = line.strip_prefix("#EXTINF:") else { continue };
        let duration = duration.split_once(',').map_or(duration, |(duration, _)| duration);
        starts.push(at);
        at += duration.trim().parse::<f64>().ok()?;
    }
    Some(starts)
}

fn key(cache_dir: &Path, segment_prefix: &str) -> (PathBuf, String) {
    (cache_dir.to_path_buf(), segment_prefix.to_string())
}

/// The demand for one running pass. Used by the thread of that pass only.
pub struct Watch<'a> {
    demand: &'a ViewerDemand,
    cache_dir: PathBuf,
    segment_prefix: String,
    media_file_id: Option<Uuid>,
    started_at: i64,
    last_wanted: i64,
    next_check: i64,
    saw_viewer: bool,
}

impl Watch<'_> {
    /// Why the pass should stop, or `None` while it is still wanted.
    ///
    /// `writing_index` is the segment the pass is producing now.
    pub fn reason_to_stop(&mut self, writing_index: i32) -> Option<String> {
        let settings = self.demand.settings();
        let now = self.demand.now();
        let media_file_id = self.media_file_id?;
        if now < self.next_check {
            return None;
        }
        self.next_check = now + CHECK_INTERVAL_MS;

        let viewers = self.demand.sessions.viewers_of(media_file_id);
        let request = locked(&self.demand.last_requests)
            .get(&key(&self.cache_dir, &self.segment_prefix))
            .copied()
            .filter(|request| request.at >= self.started_at - REQUEST_MEMORY_MS);
        self.saw_viewer |= !viewers.is_empty() || request.is_some();
        if !self.saw_viewer {
            return None;
        }
        if let Some(looked_at_only) = self.looked_at_only(writing_index, request.as_ref()) {
            return Some(looked_at_only);
        }

        // Where the furthest viewer is: NaN when nobody watches, infinite when somebody does
        // but this node cannot tell where.
        let session_position = furthest_session(&viewers, settings.pause_stop_seconds);
        if !session_position.is_nan() {
            self.last_wanted = now;
        }
        if let Some(request) = &request {
            // A request is a sign of a viewer at the moment it was made, not for as long as it
            // is remembered: the grace period runs from there.
            self.last_wanted = self.last_wanted.max(request.at);
        }
        let recent_ms =
            if settings.idle_stop_seconds > 0 { settings.idle_stop_seconds * 1000 } else { DEFAULT_RECENT_MS };
        let furthest = furthest(session_position, request_position(request.as_ref(), now, recent_ms));
        if furthest.is_nan() {
            let idle = settings.idle_stop_seconds > 0 && now - self.last_wanted >= settings.idle_stop_seconds * 1000;
            return idle.then(|| "nobody is watching it any more".to_string());
        }
        self.too_far_ahead(writing_index, furthest)
    }

    /// A rendition of which only the segments a player opens it with were asked for is one a
    /// player looked at, not one it plays: whoever watches the file does not keep its pass going.
    fn looked_at_only(&self, writing_index: i32, request: Option<&Request>) -> Option<String> {
        // Without a limit on the lead nothing looks ahead either, and the player that does go
        // on with the rendition would have to wait for every next stretch.
        if self.demand.settings().max_lead_seconds <= 0 {
            return None;
        }
        let request = request.filter(|request| !request.several && !request.position_seconds.is_nan())?;
        let writing = self.demand.start_of(&self.cache_dir, &self.segment_prefix, writing_index);
        (!writing.is_nan() && writing > request.position_seconds + PROBE_LEAD_SECONDS)
            .then(|| "only opened, not played".to_string())
    }

    fn too_far_ahead(&self, writing_index: i32, furthest: f64) -> Option<String> {
        let max_lead_seconds = self.demand.settings().max_lead_seconds;
        if max_lead_seconds <= 0 {
            return None;
        }
        let writing = self.demand.start_of(&self.cache_dir, &self.segment_prefix, writing_index);
        (!writing.is_nan() && writing > furthest + max_lead_seconds as f64)
            .then(|| format!("it is {} s ahead of its viewer", java_fmt::fixed(writing - furthest, 0)))
    }
}

/// The position of the furthest session that still counts as watching, or NaN without one.
fn furthest_session(viewers: &[Viewer], pause_stop_seconds: i64) -> f64 {
    let mut position = f64::NAN;
    for viewer in viewers {
        if pause_stop_seconds <= 0 || (viewer.paused_for.as_secs() as i64) < pause_stop_seconds {
            position = furthest(position, viewer.position_in_milliseconds as f64 / 1000.0);
        }
    }
    position
}

/// The position of a recent request: NaN when there is none, infinite when its playlist gave no time.
fn request_position(request: Option<&Request>, now: i64, recent_ms: i64) -> f64 {
    match request {
        Some(request) if now - request.at < recent_ms => {
            if request.position_seconds.is_nan() { f64::INFINITY } else { request.position_seconds }
        }
        _ => f64::NAN,
    }
}

/// The larger of two positions, where NaN stands for "no position".
fn furthest(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        return b;
    }
    if b.is_nan() { a } else { a.max(b) }
}

fn media_file_id_of(cache_dir: &Path) -> Option<Uuid> {
    Uuid::parse_str(cache_dir.file_name()?.to_str()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use tempfile::TempDir;

    const PREFIX: &str = "seg_video_720p_";
    /// Segments of 6 seconds: segment n begins at 6n.
    const SEGMENTS: i32 = 1200;

    #[derive(Default)]
    struct Sessions {
        viewers: Mutex<Vec<Viewer>>,
        asked_for: Mutex<Vec<Uuid>>,
    }

    impl PlaybackSessions for Sessions {
        fn viewers_of(&self, media_file_id: Uuid) -> Vec<Viewer> {
            self.asked_for.lock().unwrap().push(media_file_id);
            self.viewers.lock().unwrap().clone()
        }
    }

    struct Fixture {
        _temp_dir: TempDir,
        temp_path: PathBuf,
        now: Arc<AtomicI64>,
        media_file_id: Uuid,
        sessions: Arc<Sessions>,
        demand: ViewerDemand,
        cache_dir: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with(DemandSettings::default())
        }

        fn with(settings: DemandSettings) -> Self {
            let temp_dir = TempDir::new().unwrap();
            let now = Arc::new(AtomicI64::new(1_000_000));
            let media_file_id = Uuid::new_v4();
            let sessions = Arc::new(Sessions::default());
            let clock = now.clone();
            let demand = ViewerDemand::with_clock(sessions.clone(), settings, move || clock.load(Ordering::SeqCst));
            let cache_dir = temp_dir.path().join(media_file_id.to_string());
            std::fs::create_dir(&cache_dir).unwrap();
            let mut playlist = String::from("#EXTM3U\n#EXT-X-ISTER-GRID:3\n");
            for i in 0..SEGMENTS {
                playlist.push_str(&format!("#EXTINF:6.000000,\nseg_video_720p_{i:05}.ts\n"));
            }
            playlist.push_str("#EXT-X-ENDLIST\n");
            std::fs::write(cache_dir.join("stream_video_720p.m3u8"), playlist).unwrap();
            Self { temp_path: temp_dir.path().to_path_buf(), _temp_dir: temp_dir, now, media_file_id, sessions, demand, cache_dir }
        }

        fn seconds(&self, seconds: i64) {
            self.now.fetch_add(seconds * 1000, Ordering::SeqCst);
        }

        fn viewers(&self, viewers: Vec<Viewer>) {
            *self.sessions.viewers.lock().unwrap() = viewers;
        }

        fn watching(&self, position_seconds: i64) {
            self.paused_for(position_seconds, Duration::ZERO);
        }

        fn paused_for(&self, position_seconds: i64, paused: Duration) {
            self.viewers(vec![Viewer { position_in_milliseconds: position_seconds * 1000, paused_for: paused }]);
        }

        fn requested(&self, prefix: &str, index: i32) {
            self.demand.requested(&self.cache_dir, prefix, index);
        }

        fn watch(&self) -> Watch<'_> {
            self.demand.watch(&self.cache_dir, PREFIX)
        }
    }

    #[test]
    fn reads_the_segment_starts_from_the_playlist() {
        let f = Fixture::new();
        assert_eq!(
            Some(vec![0.0, 2.5, 6.5]),
            parse_starts(["#EXTM3U", "#EXTINF:2.500000,", "a.ts", "#EXTINF:4.000000,", "b.ts", "#EXTINF:1.0,", "c.ts", "#EXT-X-ENDLIST"])
        );
        assert_eq!(60.0, f.demand.start_of(&f.cache_dir, PREFIX, 10));
        assert!(f.demand.start_of(&f.cache_dir, PREFIX, SEGMENTS).is_nan());
        assert!(f.demand.start_of(&f.cache_dir, "seg_video_480p_", 0).is_nan(), "a rendition without a playlist");
    }

    #[test]
    fn a_playlist_that_was_written_anew_is_read_anew() {
        let f = Fixture::new();
        assert_eq!(6.0, f.demand.start_of(&f.cache_dir, PREFIX, 1));
        let playlist = f.cache_dir.join("stream_video_720p.m3u8");
        std::fs::write(&playlist, "#EXTM3U\n#EXTINF:4.000000,\na.ts\n#EXTINF:4.000000,\nb.ts\n").unwrap();
        let later = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options().write(true).open(&playlist).unwrap().set_modified(later).unwrap();
        assert_eq!(4.0, f.demand.start_of(&f.cache_dir, PREFIX, 1));
        assert!(f.demand.start_of(&f.cache_dir, PREFIX, -1).is_nan());
        std::fs::write(&playlist, "#EXTINF:four,\na.ts\n").unwrap();
        std::fs::File::options().write(true).open(&playlist).unwrap().set_modified(later + Duration::from_secs(5)).unwrap();
        assert!(f.demand.start_of(&f.cache_dir, PREFIX, 0).is_nan(), "a playlist that cannot be read says nothing");
    }

    #[test]
    fn a_pass_runs_on_while_its_viewer_watches() {
        let f = Fixture::new();
        f.watching(0);
        let mut watch = f.watch();
        for minute in 0..30 {
            f.seconds(60);
            f.watching(minute * 60);
            // The pass keeps a comfortable distance: five minutes ahead of the viewer.
            assert_eq!(None, watch.reason_to_stop(((minute * 60 + 300) / 6) as i32));
        }
        assert!(f.sessions.asked_for.lock().unwrap().iter().all(|id| *id == f.media_file_id));
    }

    #[test]
    fn a_pass_stops_when_it_is_ten_minutes_ahead_of_its_viewer() {
        let f = Fixture::new();
        f.watching(120);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(100), "600 s into the file, 480 s ahead");
        f.seconds(2);
        assert_eq!(None, watch.reason_to_stop(120), "exactly ten minutes ahead");
        f.seconds(2);
        assert_eq!(Some("it is 606 s ahead of its viewer".to_string()), watch.reason_to_stop(121));
    }

    #[test]
    fn the_furthest_viewer_decides_how_far_a_pass_may_go() {
        let f = Fixture::new();
        f.viewers(vec![
            Viewer { position_in_milliseconds: 60_000, paused_for: Duration::ZERO },
            Viewer { position_in_milliseconds: 3_000_000, paused_for: Duration::ZERO },
        ]);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(590), "ahead of the first viewer by far, but 540 s ahead of the second");
        f.seconds(2);
        assert!(watch.reason_to_stop(602).is_some());
    }

    #[test]
    fn a_segment_request_counts_as_a_viewer_position() {
        // A player that sends no heartbeats: all this node knows is what it asks for.
        let f = Fixture::new();
        f.requested(PREFIX, 48);
        f.requested(PREFIX, 50);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(150), "300 s requested, 900 s being written");
        f.seconds(2);
        assert!(watch.reason_to_stop(151).is_some());
    }

    #[test]
    fn a_pass_stops_half_a_minute_after_its_viewer_left() {
        let f = Fixture::new();
        f.watching(60);
        f.requested(PREFIX, 10);
        f.requested(PREFIX, 12);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(20));

        // The player reports that it closed: the session is gone at once.
        f.viewers(vec![]);
        f.seconds(10);
        assert_eq!(None, watch.reason_to_stop(25), "its last request is ten seconds old: it may just be changing episodes");
        f.seconds(25);
        assert_eq!(Some("nobody is watching it any more".to_string()), watch.reason_to_stop(30));
    }

    #[test]
    fn a_viewer_who_comes_back_in_time_keeps_the_pass() {
        let f = Fixture::new();
        f.watching(60);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(20));
        f.viewers(vec![]);
        f.seconds(20);
        assert_eq!(None, watch.reason_to_stop(25));
        f.watching(80);
        f.seconds(20);
        assert_eq!(None, watch.reason_to_stop(30));
        f.seconds(20);
        assert_eq!(None, watch.reason_to_stop(35));
    }

    #[test]
    fn a_short_pause_keeps_the_pass_a_long_one_ends_it() {
        let f = Fixture::new();
        f.paused_for(60, Duration::from_secs(5 * 60));
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(20));

        f.paused_for(60, Duration::from_secs(10 * 60));
        f.seconds(10);
        assert_eq!(None, watch.reason_to_stop(25), "the grace period after the last sign of a viewer still runs");
        f.seconds(30);
        assert!(watch.reason_to_stop(30).is_some());
    }

    #[test]
    fn a_node_that_never_saw_the_viewer_leaves_the_pass_alone() {
        // It transcodes for a viewer who talks to another node and whose player sends no
        // heartbeats: no session, no request here. That is not the same as nobody watching.
        let f = Fixture::new();
        let mut watch = f.watch();
        for i in 0..20 {
            f.seconds(60);
            assert_eq!(None, watch.reason_to_stop(i * 50));
        }
    }

    #[test]
    fn a_rendition_that_was_only_looked_at_stops_half_a_minute_of_media_on() {
        // mpv reads the first segment of every rendition of the master and asks for the second
        // ahead of time, and plays one of them.
        let f = Fixture::new();
        f.watching(0);
        f.requested(PREFIX, 0);
        f.requested(PREFIX, 1);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(6), "30 s on: what a player needs to go on with it");
        f.seconds(2);
        assert_eq!(Some("only opened, not played".to_string()), watch.reason_to_stop(7));
    }

    #[test]
    fn a_rendition_that_is_played_is_not_taken_for_one_that_was_looked_at() {
        let f = Fixture::new();
        f.watching(0);
        f.requested(PREFIX, 0);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(3));
        f.requested(PREFIX, 1);
        f.requested(PREFIX, 2);
        f.seconds(2);
        assert_eq!(None, watch.reason_to_stop(60), "the player went on past the segments it opened with");

        // Asking for the same segments once more is still looking, whoever asks.
        f.requested("seg_audio_1_copy_", 0);
        f.requested("seg_audio_1_copy_", 1);
        f.requested("seg_audio_1_copy_", 0);
        assert_eq!(None, f.watch().reason_to_stop(60), "another rendition's requests are its own");
    }

    #[test]
    fn looking_again_long_afterwards_starts_afresh() {
        let f = Fixture::new();
        f.watching(0);
        f.requested(PREFIX, 0);
        f.requested(PREFIX, 2);
        f.seconds(3600);
        // The next evening the player opens the file again and looks at this rendition only.
        f.requested(PREFIX, 0);
        let mut watch = f.watch();
        assert!(watch.reason_to_stop(10).is_some());
    }

    #[test]
    fn an_old_request_is_no_sign_of_a_viewer_for_a_pass_that_begins_now() {
        let f = Fixture::new();
        f.requested(PREFIX, 3);
        f.seconds(3600);
        let mut watch = f.watch();
        f.seconds(120);
        assert_eq!(None, watch.reason_to_stop(500));
    }

    #[test]
    fn every_reason_can_be_switched_off() {
        let f = Fixture::with(DemandSettings { max_lead_seconds: 0, idle_stop_seconds: 0, pause_stop_seconds: 0 });
        assert_eq!(0.0, f.demand.look_ahead_seconds());
        f.watching(0);
        let mut watch = f.watch();
        assert_eq!(None, watch.reason_to_stop(1000), "no limit on the lead");
        f.paused_for(0, Duration::from_secs(5 * 3600));
        f.seconds(60);
        assert_eq!(None, watch.reason_to_stop(1000), "a pause never ends it");
        f.viewers(vec![]);
        f.seconds(3600);
        assert_eq!(None, watch.reason_to_stop(1000), "nor does leaving");
        f.requested(PREFIX, 0);
        f.seconds(2);
        assert_eq!(
            None,
            watch.reason_to_stop(1000),
            "nor that it was only looked at: nothing would look ahead for the player"
        );
    }

    #[test]
    fn the_next_stretch_is_started_half_the_lead_ahead() {
        assert_eq!(300.0, Fixture::new().demand.look_ahead_seconds());
    }

    #[test]
    fn a_cache_directory_that_is_not_a_media_file_is_left_alone() {
        let f = Fixture::new();
        let other = f.temp_path.join("not-a-uuid");
        std::fs::create_dir(&other).unwrap();
        let mut watch = f.demand.watch(&other, PREFIX);
        f.seconds(3600);
        assert_eq!(None, watch.reason_to_stop(5));
    }
}

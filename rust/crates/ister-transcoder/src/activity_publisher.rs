//! Publishes this node's running FFmpeg passes on the status exchange.
//!
//! Transcodes bypass the work queues (the transcode service runs them on its own pool), so the
//! activity tracking of the message handlers never sees them: without this publisher the
//! activity screen shows an idle server that is transcoding at full load.
//!
//! The beat: a look every [`POLL_INTERVAL`], a publication on every change in which passes run,
//! what ended and how full the node is. Progress of a running pass alone is published every
//! [`PROGRESS_MS`]; while passes run the node repeats itself every [`KEEPALIVE_MS`], so that the
//! registries of the other nodes (which forget a node after 90 s) keep it; an idle node every
//! [`IDLE_KEEPALIVE_MS`]. The busy-to-idle transition publishes one final empty list, which the
//! registries take for removal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ister_core::messaging::MessageSender;
use ister_wire::messages::{Capacity, EndedPass, TranscodeActivityStatusData, TranscodePass};

use crate::media_file_subjects::{MediaFileSubjects, Subject};
use crate::settings::TranscoderSettings;
use crate::transcode_service::{self, EndedPassView, HlsTranscodeService, RunningPassView};

/// The pause between two looks at the passes: the delay [`TranscodeActivityPublisher::publish`]
/// is to be scheduled with, counted from the end of one run to the start of the next.
pub const POLL_INTERVAL: Duration = Duration::from_millis(2000);
/// How often a node with running passes repeats itself when nothing changed.
pub const KEEPALIVE_MS: i64 = 30_000;
/// How often an idle node repeats its capacity and its recently ended passes.
pub const IDLE_KEEPALIVE_MS: i64 = 300_000;
/// How often the progress of running passes is published when nothing else changed.
pub const PROGRESS_MS: i64 = 10_000;
const TITLE_CACHE_MAX: usize = 100;

/// What the publisher reads of the transcode service.
pub trait PassSource: Send + Sync {
    /// The passes currently executing, oldest first.
    fn running_passes_snapshot(&self) -> Vec<RunningPassView>;
    /// The passes that ended most recently, newest first.
    fn recently_ended_snapshot(&self) -> Vec<EndedPassView>;
    /// How full the transcoder is.
    fn capacity(&self) -> transcode_service::Capacity;
}

impl PassSource for HlsTranscodeService {
    fn running_passes_snapshot(&self) -> Vec<RunningPassView> {
        HlsTranscodeService::running_passes_snapshot(self)
    }

    fn recently_ended_snapshot(&self) -> Vec<EndedPassView> {
        HlsTranscodeService::recently_ended_snapshot(self)
    }

    fn capacity(&self) -> transcode_service::Capacity {
        HlsTranscodeService::capacity(self)
    }
}

/// Describes the media file of a pass: file name plus show/movie/album context.
#[async_trait]
pub trait SubjectSource: Send + Sync {
    /// `None` for a pass key that is no media file id, or a row that is gone.
    async fn describe(&self, media_file_id: &str) -> Option<Subject>;
}

#[async_trait]
impl SubjectSource for MediaFileSubjects {
    async fn describe(&self, media_file_id: &str) -> Option<Subject> {
        self.describe_key(media_file_id).await
    }
}

/// Where the activity is published.
#[async_trait]
pub trait StatusSender: Send + Sync {
    async fn send_status(&self, status: &TranscodeActivityStatusData) -> anyhow::Result<()>;
}

#[async_trait]
impl StatusSender for MessageSender {
    async fn send_status(&self, status: &TranscodeActivityStatusData) -> anyhow::Result<()> {
        MessageSender::send_status(self, status).await
    }
}

/// A pass without its progress: media file, quality, start time and start segment.
type Identity = (Option<String>, Option<String>, Option<DateTime<Utc>>, i32);

/// What was published last, and when.
#[derive(Default)]
struct Published {
    passes: Vec<TranscodePass>,
    /// `None` before the first publication: nothing equals it.
    shape: Option<(Vec<Identity>, Vec<EndedPass>, Capacity)>,
    at_millis: i64,
}

/// Media file id to description; the least recently used entry goes first, so a long prefetch
/// queue cannot grow it without bound.
#[derive(Default)]
struct TitleCache {
    subjects: HashMap<String, (Subject, u64)>,
    uses: u64,
}

impl TitleCache {
    fn get(&mut self, media_file_id: &str) -> Option<Subject> {
        self.uses += 1;
        let (subject, used) = self.subjects.get_mut(media_file_id)?;
        *used = self.uses;
        Some(subject.clone())
    }

    fn put(&mut self, media_file_id: &str, subject: Subject) {
        self.uses += 1;
        self.subjects.insert(media_file_id.to_string(), (subject, self.uses));
        if self.subjects.len() > TITLE_CACHE_MAX
            && let Some(eldest) = self.subjects.iter().min_by_key(|(_, (_, used))| *used).map(|(id, _)| id.clone())
        {
            self.subjects.remove(&eldest);
        }
    }
}

/// Publishes the transcode activity of this node.
pub struct TranscodeActivityPublisher {
    passes: Arc<dyn PassSource>,
    sender: Arc<dyn StatusSender>,
    subjects: Arc<dyn SubjectSource>,
    node_name: String,
    title_cache: Mutex<TitleCache>,
    /// Held for the length of a run: two runs at once would both publish the same change.
    published: tokio::sync::Mutex<Published>,
}

impl TranscodeActivityPublisher {
    pub fn new(
        transcode_service: Arc<HlsTranscodeService>,
        sender: MessageSender,
        subjects: MediaFileSubjects,
        settings: &TranscoderSettings,
    ) -> Self {
        Self::over(transcode_service, Arc::new(sender), Arc::new(subjects), &settings.node_name)
    }

    /// A publisher over any source of passes, descriptions and any sender.
    pub fn over(
        passes: Arc<dyn PassSource>,
        sender: Arc<dyn StatusSender>,
        subjects: Arc<dyn SubjectSource>,
        node_name: impl Into<String>,
    ) -> Self {
        Self {
            passes,
            sender,
            subjects,
            node_name: node_name.into(),
            title_cache: Mutex::default(),
            published: tokio::sync::Mutex::default(),
        }
    }

    /// One turn of the schedule: publishes when there is something to say, see the module's
    /// description for when that is. An error is that of the sender; nothing counts as
    /// published then, so the next turn tries again.
    pub async fn publish(&self) -> anyhow::Result<()> {
        let now_millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
        self.publish_at(now_millis).await
    }

    async fn publish_at(&self, now_millis: i64) -> anyhow::Result<()> {
        let mut published = self.published.lock().await;
        let mut passes = Vec::new();
        for pass in self.passes.running_passes_snapshot() {
            passes.push(self.running(&pass).await);
        }
        let mut ended = Vec::new();
        for pass in self.passes.recently_ended_snapshot() {
            ended.push(self.ended(&pass).await);
        }
        let load = self.passes.capacity();
        let capacity = Capacity {
            file_slots: load.file_slots as i32,
            file_slots_in_use: load.file_slots_in_use as i32,
            pass_threads: load.pass_threads as i32,
            passes_waiting: load.passes_waiting as i32,
        };
        // Which passes run, what ended and how full the node is: a change there is published at
        // once. Progress alone moves with every segment, so that is published at a slower beat.
        let idle = passes.is_empty() && capacity.passes_waiting == 0;
        let shape = Some((passes.iter().map(identity).collect::<Vec<_>>(), ended.clone(), capacity.clone()));
        let same_shape = shape == published.shape;
        let unchanged = same_shape && passes == published.passes;
        if now_millis - published.at_millis < silence_for(same_shape, unchanged, idle) {
            return Ok(());
        }
        let status = TranscodeActivityStatusData {
            node_name: Some(self.node_name.clone()),
            timestamp: Some(Utc::now()),
            passes: Some(passes.clone()),
            capacity: Some(capacity),
            ended: Some(ended),
        };
        self.sender.send_status(&status).await?;
        published.passes = passes;
        published.shape = shape;
        published.at_millis = now_millis;
        Ok(())
    }

    async fn running(&self, pass: &RunningPassView) -> TranscodePass {
        let subject = self.subject_for(&pass.media_file_id).await.unwrap_or_default();
        TranscodePass {
            media_file_id: Some(pass.media_file_id.clone()),
            title: subject.title,
            quality: Some(quality_of(&pass.generation_key, &pass.media_file_id)),
            background: pass.background,
            started_at: DateTime::from_timestamp_millis(pass.started_at_millis),
            context: subject.context,
            context_type: subject.context_type.map(str::to_string),
            context_id: subject.context_id,
            start_segment: Some(pass.start_segment),
            last_segment: delivered(pass.last_segment),
            segments: Some(pass.segments),
        }
    }

    async fn ended(&self, pass: &EndedPassView) -> EndedPass {
        let subject = self.subject_for(&pass.media_file_id).await.unwrap_or_default();
        EndedPass {
            media_file_id: Some(pass.media_file_id.clone()),
            title: subject.title,
            quality: Some(quality_of(&pass.generation_key, &pass.media_file_id)),
            background: pass.background,
            start_segment: Some(pass.start_segment),
            first_segment: delivered(pass.first_segment),
            last_segment: delivered(pass.last_segment),
            segments: Some(pass.segments),
            started_at: DateTime::from_timestamp_millis(pass.started_at_millis),
            ended_at: DateTime::from_timestamp_millis(pass.ended_at_millis),
            outcome: Some(pass.outcome.name().to_string()),
            reason: pass.reason.clone(),
        }
    }

    async fn subject_for(&self, media_file_id: &str) -> Option<Subject> {
        if let Some(cached) = self.title_cache().get(media_file_id) {
            return Some(cached);
        }
        // Nothing for a pass key that is no media file id or a row that is gone; those are asked
        // again on the next turn.
        let subject = self.subjects.describe(media_file_id).await?;
        self.title_cache().put(media_file_id, subject.clone());
        Some(subject)
    }

    fn title_cache(&self) -> std::sync::MutexGuard<'_, TitleCache> {
        // The cache is whole after every statement that touches it.
        self.title_cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How long after the last publication nothing needs to be published, in milliseconds. A change
/// in which passes run is published at once, progress alone at a slower beat. Idle, with the
/// empty transition (if any) already published, a node still says now and then that it is there
/// and has room: a node that started later never saw the transition, and the registries forget
/// a node that stays silent.
fn silence_for(same_shape: bool, unchanged: bool, idle: bool) -> i64 {
    if !same_shape {
        0
    } else if !unchanged {
        PROGRESS_MS
    } else if idle {
        IDLE_KEEPALIVE_MS
    } else {
        KEEPALIVE_MS
    }
}

fn identity(pass: &TranscodePass) -> Identity {
    (pass.media_file_id.clone(), pass.quality.clone(), pass.started_at, pass.start_segment.unwrap_or(0))
}

/// A segment index as it is published: nothing where nothing was delivered yet.
fn delivered(segment: i32) -> Option<i32> {
    (segment >= 0).then_some(segment)
}

/// The pass's slice of the generation key: `{mediaFileId}_video_720p` to `video_720p`.
fn quality_of(generation_key: &str, media_file_id: &str) -> String {
    // A range pass (<rendition>@<startSegment>) reports as its rendition: the clients show a quality.
    let rendition = transcode_service::rendition_of(generation_key);
    rendition
        .strip_prefix(media_file_id)
        .and_then(|rest| rest.strip_prefix('_'))
        .unwrap_or(rendition)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::WireMessage;
    use uuid::Uuid;

    use crate::transcode_service::EndOutcome;

    #[derive(Default)]
    struct Passes {
        running: Mutex<Vec<RunningPassView>>,
        ended: Mutex<Vec<EndedPassView>>,
        waiting: Mutex<usize>,
    }

    impl PassSource for Passes {
        fn running_passes_snapshot(&self) -> Vec<RunningPassView> {
            self.running.lock().unwrap().clone()
        }

        fn recently_ended_snapshot(&self) -> Vec<EndedPassView> {
            self.ended.lock().unwrap().clone()
        }

        fn capacity(&self) -> transcode_service::Capacity {
            transcode_service::Capacity {
                file_slots: 2,
                file_slots_in_use: 1,
                pass_threads: 4,
                passes_running: 1,
                passes_waiting: *self.waiting.lock().unwrap(),
            }
        }
    }

    #[derive(Default)]
    struct Sent {
        statuses: Mutex<Vec<TranscodeActivityStatusData>>,
        failing: Mutex<bool>,
    }

    #[async_trait]
    impl StatusSender for Sent {
        async fn send_status(&self, status: &TranscodeActivityStatusData) -> anyhow::Result<()> {
            if *self.failing.lock().unwrap() {
                anyhow::bail!("broker gone");
            }
            self.statuses.lock().unwrap().push(status.clone());
            Ok(())
        }
    }

    #[derive(Default)]
    struct Subjects {
        known: Mutex<HashMap<String, Subject>>,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl SubjectSource for Subjects {
        async fn describe(&self, media_file_id: &str) -> Option<Subject> {
            self.asked.lock().unwrap().push(media_file_id.to_string());
            self.known.lock().unwrap().get(media_file_id).cloned()
        }
    }

    struct Fixture {
        media_file_id: Uuid,
        passes: Arc<Passes>,
        sent: Arc<Sent>,
        subjects: Arc<Subjects>,
        subject: TranscodeActivityPublisher,
    }

    impl Fixture {
        fn new() -> Self {
            let (passes, sent, subjects) = (Arc::new(Passes::default()), Arc::new(Sent::default()), Arc::new(Subjects::default()));
            let subject = TranscodeActivityPublisher::over(passes.clone(), sent.clone(), subjects.clone(), "node1");
            Self { media_file_id: Uuid::new_v4(), passes, sent, subjects, subject }
        }

        fn pass(&self, quality: &str) -> RunningPassView {
            self.pass_at(quality, -1, 0)
        }

        fn pass_at(&self, quality: &str, last_segment: i32, segments: i32) -> RunningPassView {
            RunningPassView {
                generation_key: format!("{}_{quality}@40", self.media_file_id),
                media_file_id: self.media_file_id.to_string(),
                background: false,
                started_at_millis: 1000,
                start_segment: 40,
                last_segment,
                segments,
            }
        }

        fn running(&self, passes: Vec<RunningPassView>) {
            *self.passes.running.lock().unwrap() = passes;
        }

        fn sent(&self) -> Vec<TranscodeActivityStatusData> {
            self.sent.statuses.lock().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn progress_alone_is_not_published_with_every_segment() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subject.publish().await.unwrap();

        fixture.running(vec![fixture.pass_at("video_720p", 41, 2)]);
        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(1, sent.len());
        let published = &sent[0].passes.as_ref().unwrap()[0];
        assert_eq!(Some(40), published.start_segment);
        assert_eq!(Some("video_720p"), published.quality.as_deref(), "the range suffix is not part of the quality");
        assert_eq!(None, published.last_segment, "nothing delivered yet");
        assert_eq!(1, sent[0].capacity.as_ref().unwrap().file_slots_in_use);
        assert_eq!(2, sent[0].capacity.as_ref().unwrap().file_slots);
    }

    #[tokio::test]
    async fn an_ended_pass_is_published_at_once_with_its_reason() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subject.publish().await.unwrap();

        fixture.running(vec![]);
        *fixture.passes.ended.lock().unwrap() = vec![EndedPassView {
            generation_key: format!("{}_video_720p@40", fixture.media_file_id),
            media_file_id: fixture.media_file_id.to_string(),
            background: false,
            started_at_millis: 1000,
            ended_at_millis: 9000,
            start_segment: 40,
            first_segment: 40,
            last_segment: 55,
            segments: 16,
            outcome: EndOutcome::Stopped,
            reason: Some("its viewer left".to_string()),
        }];
        fixture.subject.publish().await.unwrap();
        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(2, sent.len());
        let ended = &sent[1].ended.as_ref().unwrap()[0];
        assert!(sent[1].passes.as_ref().unwrap().is_empty());
        assert_eq!(Some("STOPPED"), ended.outcome.as_deref());
        assert_eq!(Some("its viewer left"), ended.reason.as_deref());
        assert_eq!(Some("video_720p"), ended.quality.as_deref());
        assert_eq!(Some(40), ended.start_segment);
        assert_eq!(Some(55), ended.last_segment);
        assert_eq!(Some(16), ended.segments);
    }

    #[tokio::test]
    async fn an_idle_node_announces_its_capacity_once_and_then_stays_silent() {
        let fixture = Fixture::new();

        fixture.subject.publish().await.unwrap();
        fixture.subject.publish().await.unwrap();
        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(1, sent.len());
        assert!(sent[0].passes.as_ref().unwrap().is_empty());
        assert_eq!(4, sent[0].capacity.as_ref().unwrap().pass_threads);
    }

    #[tokio::test]
    async fn publishes_running_passes_with_title_and_quality() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subjects.known.lock().unwrap().insert(
            fixture.media_file_id.to_string(),
            Subject { title: Some("Big Movie (2020).mkv".to_string()), ..Subject::default() },
        );

        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(1, sent.len());
        let published = &sent[0].passes.as_ref().unwrap()[0];
        assert_eq!(Some("Big Movie (2020).mkv"), published.title.as_deref());
        assert_eq!(Some("video_720p"), published.quality.as_deref());
        assert_eq!(Some("node1"), sent[0].node_name.as_deref());
    }

    #[tokio::test]
    async fn does_not_republish_unchanged_passes_immediately() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);

        fixture.subject.publish().await.unwrap();
        fixture.subject.publish().await.unwrap();

        assert_eq!(1, fixture.sent().len());
    }

    #[tokio::test]
    async fn publishes_one_final_empty_list_when_the_last_pass_finishes() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subject.publish().await.unwrap();

        fixture.running(vec![]);
        fixture.subject.publish().await.unwrap();
        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(2, sent.len());
        assert!(sent[1].passes.as_ref().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_missing_media_file_row_leaves_the_title_null() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);

        fixture.subject.publish().await.unwrap();

        let sent = fixture.sent();
        assert_eq!(1, sent.len());
        assert_eq!(None, sent[0].passes.as_ref().unwrap()[0].title);
    }

    #[tokio::test]
    async fn every_kind_of_news_has_its_own_beat() {
        let fixture = Fixture::new();
        let start = 1_000_000;
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subject.publish_at(start).await.unwrap();

        // Progress alone: every ten seconds.
        fixture.running(vec![fixture.pass_at("video_720p", 41, 2)]);
        fixture.subject.publish_at(start + PROGRESS_MS - 1).await.unwrap();
        assert_eq!(1, fixture.sent().len());
        fixture.subject.publish_at(start + PROGRESS_MS).await.unwrap();
        assert_eq!(2, fixture.sent().len());
        assert_eq!(Some(41), fixture.sent()[1].passes.as_ref().unwrap()[0].last_segment);

        // Nothing new while passes run: every thirty seconds.
        let busy = start + PROGRESS_MS;
        fixture.subject.publish_at(busy + KEEPALIVE_MS - 1).await.unwrap();
        assert_eq!(2, fixture.sent().len());
        fixture.subject.publish_at(busy + KEEPALIVE_MS).await.unwrap();
        assert_eq!(3, fixture.sent().len());

        // A pass that waits for a place is news at once, and a node it waits on is not idle.
        fixture.running(vec![]);
        *fixture.passes.waiting.lock().unwrap() = 1;
        let waiting = busy + KEEPALIVE_MS + 1;
        fixture.subject.publish_at(waiting).await.unwrap();
        assert_eq!(4, fixture.sent().len());
        assert_eq!(1, fixture.sent()[3].capacity.as_ref().unwrap().passes_waiting);
        fixture.subject.publish_at(waiting + KEEPALIVE_MS).await.unwrap();
        assert_eq!(5, fixture.sent().len());

        // Idle: every five minutes.
        *fixture.passes.waiting.lock().unwrap() = 0;
        let idle = waiting + KEEPALIVE_MS + 1;
        fixture.subject.publish_at(idle).await.unwrap();
        assert_eq!(6, fixture.sent().len());
        fixture.subject.publish_at(idle + IDLE_KEEPALIVE_MS - 1).await.unwrap();
        assert_eq!(6, fixture.sent().len());
        fixture.subject.publish_at(idle + IDLE_KEEPALIVE_MS).await.unwrap();
        assert_eq!(7, fixture.sent().len());
    }

    #[tokio::test]
    async fn what_could_not_be_sent_is_sent_on_the_next_turn() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        *fixture.sent.failing.lock().unwrap() = true;

        assert!(fixture.subject.publish().await.is_err());

        *fixture.sent.failing.lock().unwrap() = false;
        fixture.subject.publish().await.unwrap();
        assert_eq!(1, fixture.sent().len());
    }

    #[tokio::test]
    async fn a_description_is_asked_once_and_the_cache_forgets_the_least_recently_used() {
        let fixture = Fixture::new();
        let id = fixture.media_file_id.to_string();
        fixture.subjects.known.lock().unwrap().insert(id.clone(), Subject { title: Some("a.mkv".to_string()), ..Subject::default() });
        fixture.running(vec![fixture.pass("video_720p"), fixture.pass("audio_1_192k")]);

        fixture.subject.publish_at(1_000_000).await.unwrap();
        fixture.subject.publish_at(2_000_000).await.unwrap();
        assert_eq!(vec![id.clone()], *fixture.subjects.asked.lock().unwrap());

        let mut cache = TitleCache::default();
        for n in 0..TITLE_CACHE_MAX {
            cache.put(&n.to_string(), Subject::default());
        }
        assert!(cache.get("0").is_some(), "used again, so no longer the eldest");
        cache.put("one more", Subject::default());
        assert_eq!(TITLE_CACHE_MAX, cache.subjects.len());
        assert!(cache.get("1").is_none());
        assert!(cache.get("0").is_some());
        assert!(cache.get("one more").is_some());
    }

    #[tokio::test]
    async fn a_pass_keeps_its_context_and_a_key_that_is_no_media_file_its_name() {
        let fixture = Fixture::new();
        let show = Uuid::new_v4().to_string();
        fixture.subjects.known.lock().unwrap().insert(
            fixture.media_file_id.to_string(),
            Subject {
                title: Some("S01E02 · e.mkv".to_string()),
                context_type: Some(crate::media_file_subjects::SHOW),
                context_id: Some(show.clone()),
                context: Some("Show".to_string()),
                ..Subject::default()
            },
        );
        let mut background = fixture.pass_at("audio_1_192k", 44, 5);
        background.background = true;
        fixture.running(vec![background]);

        fixture.subject.publish().await.unwrap();

        let pass = fixture.sent()[0].passes.as_ref().unwrap()[0].clone();
        assert_eq!(
            TranscodePass {
                media_file_id: Some(fixture.media_file_id.to_string()),
                title: Some("S01E02 · e.mkv".to_string()),
                quality: Some("audio_1_192k".to_string()),
                background: true,
                started_at: DateTime::from_timestamp_millis(1000),
                context: Some("Show".to_string()),
                context_type: Some("show".to_string()),
                context_id: Some(show),
                start_segment: Some(40),
                last_segment: Some(44),
                segments: Some(5),
            },
            pass
        );
        assert_eq!("other_key", quality_of("other_key@3", "abc"));
        assert_eq!("video_copy", quality_of("abc_video_copy", "abc"));
    }

    #[tokio::test]
    async fn the_message_is_the_one_the_other_nodes_read() {
        let fixture = Fixture::new();
        fixture.running(vec![fixture.pass("video_720p")]);
        fixture.subject.publish().await.unwrap();

        assert_eq!("app.ister.core.eventdata.TranscodeActivityStatusData", TranscodeActivityStatusData::TYPE_ID);
        let json = serde_json::to_value(&fixture.sent()[0]).unwrap();
        assert_eq!(
            serde_json::json!({"fileSlots": 2, "fileSlotsInUse": 1, "passThreads": 4, "passesWaiting": 0}),
            json["capacity"]
        );
        assert_eq!(serde_json::json!("1970-01-01T00:00:01Z"), json["passes"][0]["startedAt"]);
        assert_eq!(serde_json::Value::Null, json["passes"][0]["lastSegment"]);
        assert_eq!(serde_json::json!([]), json["ended"]);
    }
}

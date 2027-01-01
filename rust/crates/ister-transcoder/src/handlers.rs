//! The consumers of the two transcode events: `TRANSCODE_REQUESTED` (write the playlists of a
//! media file, and for a pre-transcode start its passes) and `TRANSCODE_PASS_REQUESTED` (start
//! one FFmpeg pass).

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_wire::EventType;
use ister_wire::messages::{TranscodePassRequestedData, TranscodeRequestedData};
use tracing::debug;
use uuid::Uuid;

use crate::activity_publisher::SubjectSource;
use crate::hls_service::{HlsError, HlsService};
use crate::transcode_service::HlsTranscodeService;
use crate::wiring::TranscoderDeps;
use crate::{MasterRequest, PassFilter};

/// What the handlers ask of the HLS service.
#[async_trait]
pub trait PlaylistWork: Send + Sync + 'static {
    /// See [`HlsService::generate_all_playlists`].
    async fn generate_all_playlists(
        &self,
        media_file_id: Uuid,
        wanted: &MasterRequest,
        requesting_node_url: Option<&str>,
    ) -> Result<bool, HlsError>;

    /// See [`HlsService::start_all_passes`].
    async fn start_all_passes(
        &self,
        media_file_id: Uuid,
        direct: bool,
        transcode: bool,
        filter: PassFilter,
        resume_milliseconds: Option<i64>,
    ) -> Result<(), HlsError>;

    /// See [`HlsService::start_pass`].
    async fn start_pass(&self, data: &TranscodePassRequestedData) -> Result<(), HlsError>;
}

#[async_trait]
impl PlaylistWork for HlsService {
    async fn generate_all_playlists(
        &self,
        media_file_id: Uuid,
        wanted: &MasterRequest,
        requesting_node_url: Option<&str>,
    ) -> Result<bool, HlsError> {
        HlsService::generate_all_playlists(self, media_file_id, wanted, requesting_node_url).await
    }

    async fn start_all_passes(
        &self,
        media_file_id: Uuid,
        direct: bool,
        transcode: bool,
        filter: PassFilter,
        resume_milliseconds: Option<i64>,
    ) -> Result<(), HlsError> {
        HlsService::start_all_passes(self, media_file_id, direct, transcode, filter, resume_milliseconds).await
    }

    async fn start_pass(&self, data: &TranscodePassRequestedData) -> Result<(), HlsError> {
        HlsService::start_pass(self, data).await
    }
}

/// What the handlers ask of the transcode service.
pub trait PassBook: Send + Sync + 'static {
    /// See [`HlsTranscodeService::extend_keep_until`].
    fn extend_keep_until(&self, media_file_id: Uuid, keep_until_epoch_millis: i64);

    /// See [`HlsTranscodeService::has_any_active_or_completed_pass_for_file`].
    fn has_any_active_or_completed_pass_for_file(&self, media_file_id: Uuid) -> bool;
}

impl PassBook for HlsTranscodeService {
    fn extend_keep_until(&self, media_file_id: Uuid, keep_until_epoch_millis: i64) {
        HlsTranscodeService::extend_keep_until(self, media_file_id, keep_until_epoch_millis);
    }

    fn has_any_active_or_completed_pass_for_file(&self, media_file_id: Uuid) -> bool {
        HlsTranscodeService::has_any_active_or_completed_pass_for_file(self, media_file_id)
    }
}

/// A request that cannot be: it fails the same way on every attempt, so it is dead-lettered at
/// once. Everything else may be gone the next time (a file that is not analyzed yet, a mount
/// that hiccups) and is tried again first.
fn handler_error(failed: HlsError, context: Option<String>) -> HandlerError {
    match failed {
        HlsError::BadRequest(message) => HandlerError::permanent(message),
        // What went wrong reading or writing is told with the file it was for.
        HlsError::Unavailable(message) | HlsError::SegmentUnavailable(message) => {
            let error = anyhow::anyhow!(message);
            HandlerError::Other(match context {
                Some(context) => error.context(context),
                None => error,
            })
        }
        other => HandlerError::Other(anyhow::anyhow!(other.to_string())),
    }
}

/// Tells the activity screen which film, episode or album the work is for.
async fn report_subject(subjects: &dyn SubjectSource, media_file_id: Uuid) {
    if let Some(subject) = subjects.describe(&media_file_id.to_string()).await {
        subject.report();
    }
}

/// Consumes `TRANSCODE_REQUESTED`.
pub struct TranscodeRequestedHandler {
    hls: Arc<dyn PlaylistWork>,
    transcode: Arc<dyn PassBook>,
    subjects: Arc<dyn SubjectSource>,
}

impl TranscodeRequestedHandler {
    pub fn new(deps: &TranscoderDeps) -> Self {
        Self::over(deps.hls.clone(), deps.transcode.clone(), Arc::new(deps.subjects.clone()))
    }

    /// The handler over any implementation of what it works with.
    pub fn over(hls: Arc<dyn PlaylistWork>, transcode: Arc<dyn PassBook>, subjects: Arc<dyn SubjectSource>) -> Self {
        Self { hls, transcode, subjects }
    }
}

#[async_trait]
impl Handler for TranscodeRequestedHandler {
    type Message = TranscodeRequestedData;

    fn handles(&self) -> EventType {
        EventType::TranscodeRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let media_file_id =
            message.media_file_id.ok_or_else(|| HandlerError::permanent("A transcode request without mediaFileId"))?;
        debug!("Handling TRANSCODE_REQUESTED for mediaFileId={media_file_id}");
        report_subject(&*self.subjects, media_file_id).await;
        let wanted = MasterRequest::of(&message).map_err(HandlerError::permanent)?;
        let failed = |error: HlsError| {
            handler_error(error, Some(format!("Failed to handle TRANSCODE_REQUESTED for mediaFileId={media_file_id}")))
        };

        let playlists_ready = self
            .hls
            .generate_all_playlists(media_file_id, &wanted, message.requesting_node_url.as_deref())
            .await
            .map_err(failed)?;
        if let Some(keep_until_epoch_millis) = message.keep_until_epoch_millis {
            self.transcode.extend_keep_until(media_file_id, keep_until_epoch_millis);
        }
        if !playlists_ready {
            // A duplicate of a request that is still being worked on. Passes need the
            // playlists; the next pre-transcode cycle asks again.
            return Ok(());
        }
        if message.pre_transcode == Some(true) {
            if self.transcode.has_any_active_or_completed_pass_for_file(media_file_id) {
                debug!("Skipping pre-transcode passes for {media_file_id} - already transcoding or recently completed");
            } else {
                let filter = PassFilter::pre_transcode(message.audio_languages.as_deref(), message.max_video_height);
                self.hls
                    .start_all_passes(media_file_id, wanted.direct, wanted.transcode, filter, message.resume_milliseconds)
                    .await
                    .map_err(failed)?;
            }
        }
        Ok(())
    }
}

/// Consumes `TRANSCODE_PASS_REQUESTED`.
pub struct TranscodePassRequestedHandler {
    hls: Arc<dyn PlaylistWork>,
    subjects: Arc<dyn SubjectSource>,
}

impl TranscodePassRequestedHandler {
    pub fn new(deps: &TranscoderDeps) -> Self {
        Self::over(deps.hls.clone(), Arc::new(deps.subjects.clone()))
    }

    /// The handler over any implementation of what it works with.
    pub fn over(hls: Arc<dyn PlaylistWork>, subjects: Arc<dyn SubjectSource>) -> Self {
        Self { hls, subjects }
    }
}

#[async_trait]
impl Handler for TranscodePassRequestedHandler {
    type Message = TranscodePassRequestedData;

    fn handles(&self) -> EventType {
        EventType::TranscodePassRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        debug!("Handling TRANSCODE_PASS_REQUESTED: passKey={:?}", message.pass_key);
        if let Some(media_file_id) = message.media_file_id {
            report_subject(&*self.subjects, media_file_id).await;
        }
        self.hls.start_pass(&message).await.map_err(|error| handler_error(error, None))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use ister_wire::enums::SubtitleFormat;

    use super::*;
    use crate::media_file_subjects::Subject;

    /// Nothing is known about any media file.
    struct NoSubjects;

    #[async_trait]
    impl SubjectSource for NoSubjects {
        async fn describe(&self, _media_file_id: &str) -> Option<Subject> {
            None
        }
    }

    type AllPasses = (Uuid, bool, bool, PassFilter, Option<i64>);

    /// An HLS service that remembers what it was asked.
    struct RecordedHls {
        generated: Mutex<Vec<(Uuid, MasterRequest, Option<String>)>>,
        /// What generating playlists answers; taken by the first call, `Ok(true)` afterwards.
        generate: Mutex<Option<Result<bool, HlsError>>>,
        all_passes: Mutex<Vec<AllPasses>>,
        passes: Mutex<Vec<TranscodePassRequestedData>>,
        start_pass: Mutex<Option<HlsError>>,
    }

    impl RecordedHls {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                generated: Mutex::default(),
                generate: Mutex::default(),
                all_passes: Mutex::default(),
                passes: Mutex::default(),
                start_pass: Mutex::default(),
            })
        }

        fn generated(&self) -> Vec<(Uuid, MasterRequest, Option<String>)> {
            self.generated.lock().unwrap().clone()
        }

        fn all_passes(&self) -> Vec<AllPasses> {
            self.all_passes.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl PlaylistWork for RecordedHls {
        async fn generate_all_playlists(
            &self,
            media_file_id: Uuid,
            wanted: &MasterRequest,
            requesting_node_url: Option<&str>,
        ) -> Result<bool, HlsError> {
            self.generated.lock().unwrap().push((media_file_id, wanted.clone(), requesting_node_url.map(str::to_string)));
            self.generate.lock().unwrap().take().unwrap_or(Ok(true))
        }

        async fn start_all_passes(
            &self,
            media_file_id: Uuid,
            direct: bool,
            transcode: bool,
            filter: PassFilter,
            resume_milliseconds: Option<i64>,
        ) -> Result<(), HlsError> {
            self.all_passes.lock().unwrap().push((media_file_id, direct, transcode, filter, resume_milliseconds));
            Ok(())
        }

        async fn start_pass(&self, data: &TranscodePassRequestedData) -> Result<(), HlsError> {
            self.passes.lock().unwrap().push(data.clone());
            self.start_pass.lock().unwrap().take().map_or(Ok(()), Err)
        }
    }

    #[derive(Default)]
    struct RecordedPasses {
        kept_until: Mutex<Vec<(Uuid, i64)>>,
        active_or_completed: AtomicBool,
    }

    impl PassBook for RecordedPasses {
        fn extend_keep_until(&self, media_file_id: Uuid, keep_until_epoch_millis: i64) {
            self.kept_until.lock().unwrap().push((media_file_id, keep_until_epoch_millis));
        }

        fn has_any_active_or_completed_pass_for_file(&self, _media_file_id: Uuid) -> bool {
            self.active_or_completed.load(Ordering::SeqCst)
        }
    }

    struct Fixture {
        hls: Arc<RecordedHls>,
        transcode: Arc<RecordedPasses>,
        handler: TranscodeRequestedHandler,
    }

    fn fixture() -> Fixture {
        let hls = RecordedHls::new();
        let transcode = Arc::new(RecordedPasses::default());
        let handler = TranscodeRequestedHandler::over(hls.clone(), transcode.clone(), Arc::new(NoSubjects));
        Fixture { hls, transcode, handler }
    }

    /// A request as every sender fills it in.
    fn request(id: Uuid, direct: bool, transcode: bool, subtitle_format: SubtitleFormat) -> TranscodeRequestedData {
        TranscodeRequestedData {
            event_type: Some(EventType::TranscodeRequested),
            media_file_id: Some(id),
            direct: Some(direct),
            transcode: Some(transcode),
            subtitle_format: Some(subtitle_format),
            ..TranscodeRequestedData::default()
        }
    }

    // ========== TRANSCODE_REQUESTED ==========

    #[tokio::test]
    async fn a_duplicate_of_a_running_request_starts_no_passes() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        *fixture.hls.generate.lock().unwrap() = Some(Ok(false));

        fixture
            .handler
            .handle(TranscodeRequestedData {
                pre_transcode: Some(true),
                keep_until_epoch_millis: Some(42),
                ..request(id, false, true, SubtitleFormat::Webvtt)
            })
            .await
            .unwrap();

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(false, true, SubtitleFormat::Webvtt), None)]);
        assert_eq!(*fixture.transcode.kept_until.lock().unwrap(), [(id, 42)]);
        assert!(fixture.hls.all_passes().is_empty());
    }

    #[test]
    fn handles() {
        assert_eq!(fixture().handler.handles(), EventType::TranscodeRequested);
    }

    /// A message of another type never reaches the handler: the listener it is registered with
    /// refuses it by what this names.
    #[test]
    fn listener_throws_on_wrong_event_type() {
        let listener = ister_core::messaging::Listener::new(fixture().handler, vec!["queue".to_string()], 1);

        assert_eq!(listener.event(), EventType::TranscodeRequested);
        assert_ne!(listener.event(), EventType::MediaFileFound);
    }

    #[tokio::test]
    async fn listener_with_correct_event_type_calls_handle() {
        let fixture = fixture();
        let id = Uuid::new_v4();

        fixture
            .handler
            .handle(TranscodeRequestedData {
                pre_transcode: Some(false),
                ..request(id, true, false, SubtitleFormat::Webvtt)
            })
            .await
            .unwrap();

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(true, false, SubtitleFormat::Webvtt), None)]);
    }

    #[tokio::test]
    async fn passes_on_that_the_audio_is_to_be_converted() {
        let fixture = fixture();
        let id = Uuid::new_v4();

        fixture
            .handler
            .handle(TranscodeRequestedData { convert_audio: Some(true), ..request(id, true, false, SubtitleFormat::Srt) })
            .await
            .unwrap();

        let wanted = MasterRequest { convert_audio: true, ..MasterRequest::new(true, false, SubtitleFormat::Srt) };
        assert_eq!(fixture.hls.generated(), [(id, wanted, None)]);
    }

    #[tokio::test]
    async fn passes_on_how_the_audio_is_wanted() {
        let fixture = fixture();
        let (id, track) = (Uuid::new_v4(), Uuid::new_v4());

        fixture
            .handler
            .handle(TranscodeRequestedData {
                convert_audio: Some(true),
                convert_audio_to: Some("ac3".to_string()),
                fmp4_audio: Some(true),
                default_audio_stream_id: Some(track),
                ..request(id, true, false, SubtitleFormat::Srt)
            })
            .await
            .unwrap();

        let wanted = MasterRequest {
            convert_audio: true,
            convert_to_ac3: true,
            fmp4_audio: true,
            default_audio: Some(track),
            ..MasterRequest::new(true, false, SubtitleFormat::Srt)
        };
        assert_eq!(fixture.hls.generated(), [(id, wanted, None)]);
    }

    #[tokio::test]
    async fn passes_on_that_the_audio_is_to_be_copied() {
        let fixture = fixture();
        let id = Uuid::new_v4();

        fixture
            .handler
            .handle(TranscodeRequestedData { copy_audio: Some(true), ..request(id, false, true, SubtitleFormat::Srt) })
            .await
            .unwrap();

        let wanted = MasterRequest { copy_audio: true, ..MasterRequest::new(false, true, SubtitleFormat::Srt) };
        assert_eq!(fixture.hls.generated(), [(id, wanted, None)]);
    }

    #[tokio::test]
    async fn handle_succeeds() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let data = TranscodeRequestedData { pre_transcode: Some(false), ..request(id, true, false, SubtitleFormat::Webvtt) };

        assert!(fixture.handler.handle(data).await.is_ok());

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(true, false, SubtitleFormat::Webvtt), None)]);
    }

    #[tokio::test]
    async fn handle_throws_when_generate_playlists_throws() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        *fixture.hls.generate.lock().unwrap() = Some(Err(HlsError::Unavailable("ffprobe failure".to_string())));
        let data = TranscodeRequestedData { pre_transcode: Some(false), ..request(id, true, false, SubtitleFormat::Webvtt) };

        let error = fixture.handler.handle(data).await.unwrap_err();

        assert!(error.is_retryable());
        assert_eq!(
            error.to_string(),
            format!("Failed to handle TRANSCODE_REQUESTED for mediaFileId={id}: ffprobe failure")
        );
    }

    #[tokio::test]
    async fn pre_transcode_true_starts_all_passes_when_none_active() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let data = TranscodeRequestedData { pre_transcode: Some(true), ..request(id, false, true, SubtitleFormat::Webvtt) };

        fixture.handler.handle(data).await.unwrap();

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(false, true, SubtitleFormat::Webvtt), None)]);
        assert_eq!(fixture.hls.all_passes(), [(id, false, true, PassFilter::pre_transcode(None, None), None)]);
    }

    #[tokio::test]
    async fn pre_transcode_passes_the_users_languages_and_quality_cap_on() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let languages = vec!["nld".to_string(), "eng".to_string()];
        let data = TranscodeRequestedData {
            pre_transcode: Some(true),
            audio_languages: Some(languages.clone()),
            max_video_height: Some(480),
            resume_milliseconds: Some(1_800_000),
            ..request(id, false, true, SubtitleFormat::Webvtt)
        };

        fixture.handler.handle(data).await.unwrap();

        // ...and where they left off, so that part of the file is transcoded first.
        assert_eq!(
            fixture.hls.all_passes(),
            [(id, false, true, PassFilter::pre_transcode(Some(&languages), Some(480)), Some(1_800_000))]
        );
    }

    #[tokio::test]
    async fn pre_transcode_true_skips_passes_when_already_active() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        fixture.transcode.active_or_completed.store(true, Ordering::SeqCst);
        let data = TranscodeRequestedData { pre_transcode: Some(true), ..request(id, false, true, SubtitleFormat::Webvtt) };

        fixture.handler.handle(data).await.unwrap();

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(false, true, SubtitleFormat::Webvtt), None)]);
        assert!(fixture.hls.all_passes().is_empty());
    }

    #[tokio::test]
    async fn keep_until_is_written_when_present() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let keep_until = chrono::Utc::now().timestamp_millis() + 3_600_000;
        let data = TranscodeRequestedData {
            pre_transcode: Some(false),
            keep_until_epoch_millis: Some(keep_until),
            ..request(id, false, true, SubtitleFormat::Webvtt)
        };

        fixture.handler.handle(data).await.unwrap();

        assert_eq!(*fixture.transcode.kept_until.lock().unwrap(), [(id, keep_until)]);
    }

    #[tokio::test]
    async fn keep_until_is_not_written_when_absent() {
        let fixture = fixture();
        let data = TranscodeRequestedData {
            pre_transcode: Some(false),
            ..request(Uuid::new_v4(), false, true, SubtitleFormat::Webvtt)
        };

        fixture.handler.handle(data).await.unwrap();

        assert!(fixture.transcode.kept_until.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pre_transcode_false_does_not_start_passes() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let data = TranscodeRequestedData { pre_transcode: Some(false), ..request(id, false, true, SubtitleFormat::Webvtt) };

        fixture.handler.handle(data).await.unwrap();

        assert_eq!(fixture.hls.generated(), [(id, MasterRequest::new(false, true, SubtitleFormat::Webvtt), None)]);
        assert!(fixture.hls.all_passes().is_empty());
    }

    #[tokio::test]
    async fn passes_on_the_subtitle_that_is_to_be_burned_in() {
        let fixture = fixture();
        let (id, subtitle_id) = (Uuid::new_v4(), Uuid::new_v4());
        let data = TranscodeRequestedData {
            burn_subtitle_stream_id: Some(subtitle_id),
            ..request(id, true, true, SubtitleFormat::Webvtt)
        };

        fixture.handler.handle(data).await.unwrap();

        let wanted = MasterRequest { burn_subtitle: Some(subtitle_id), ..MasterRequest::new(true, true, SubtitleFormat::Webvtt) };
        assert_eq!(fixture.hls.generated(), [(id, wanted, None)]);
    }

    #[tokio::test]
    async fn the_node_that_asked_is_passed_on() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        let data = TranscodeRequestedData {
            requesting_node_url: Some("http://node-a:8080".to_string()),
            ..request(id, true, true, SubtitleFormat::Webvtt)
        };

        fixture.handler.handle(data).await.unwrap();

        assert_eq!(fixture.hls.generated()[0].2.as_deref(), Some("http://node-a:8080"));
    }

    #[tokio::test]
    async fn a_request_that_cannot_be_is_not_tried_again() {
        let fixture = fixture();
        let id = Uuid::new_v4();
        for (failed, retryable) in [
            (HlsError::BadRequest("Stream is no subtitle of this file".to_string()), false),
            (HlsError::NotFound("No media file".to_string()), true),
            (HlsError::BurnInUnavailable("no libass".to_string()), true),
            (HlsError::Internal("no keyframes".to_string()), true),
            (HlsError::SegmentUnavailable("never".to_string()), true),
        ] {
            *fixture.hls.generate.lock().unwrap() = Some(Err(failed));
            let error = fixture.handler.handle(request(id, true, true, SubtitleFormat::Webvtt)).await.unwrap_err();
            assert_eq!(error.is_retryable(), retryable, "{error}");
        }
        // A message that lacks what every sender fills in is the same message next time.
        let incomplete = TranscodeRequestedData { direct: None, ..request(id, true, true, SubtitleFormat::Webvtt) };
        assert!(!fixture.handler.handle(incomplete).await.unwrap_err().is_retryable());
        let nameless = TranscodeRequestedData { media_file_id: None, ..request(id, true, true, SubtitleFormat::Webvtt) };
        assert!(!fixture.handler.handle(nameless).await.unwrap_err().is_retryable());
    }

    // ========== TRANSCODE_PASS_REQUESTED ==========

    fn pass_handler() -> (Arc<RecordedHls>, TranscodePassRequestedHandler) {
        let hls = RecordedHls::new();
        let handler = TranscodePassRequestedHandler::over(hls.clone(), Arc::new(NoSubjects));
        (hls, handler)
    }

    fn pass() -> TranscodePassRequestedData {
        TranscodePassRequestedData {
            event_type: Some(EventType::TranscodePassRequested),
            pass_key: Some("stream_uuid_video_720p".to_string()),
            ..TranscodePassRequestedData::default()
        }
    }

    #[test]
    fn pass_handles() {
        assert_eq!(pass_handler().1.handles(), EventType::TranscodePassRequested);
    }

    /// As for the other handler: the listener refuses a message by the event this names.
    #[test]
    fn pass_listener_throws_on_wrong_event_type() {
        let listener = ister_core::messaging::Listener::new(pass_handler().1, vec!["queue".to_string()], 1);

        assert_eq!(listener.event(), EventType::TranscodePassRequested);
        assert_ne!(listener.event(), EventType::MediaFileFound);
    }

    #[tokio::test]
    async fn pass_listener_with_correct_event_type_calls_handle() {
        let (hls, handler) = pass_handler();

        handler.handle(pass()).await.unwrap();

        assert_eq!(*hls.passes.lock().unwrap(), [pass()]);
    }

    #[tokio::test]
    async fn pass_handle_succeeds() {
        let (hls, handler) = pass_handler();

        assert!(handler.handle(pass()).await.is_ok());

        assert_eq!(*hls.passes.lock().unwrap(), [pass()]);
    }

    #[tokio::test]
    async fn pass_handle_throws_when_hls_service_throws() {
        let (hls, handler) = pass_handler();
        *hls.start_pass.lock().unwrap() = Some(HlsError::Internal("FFmpeg error".to_string()));

        let error = handler.handle(pass()).await.unwrap_err();

        assert!(error.is_retryable());
        assert_eq!(error.to_string(), "FFmpeg error");
    }
}

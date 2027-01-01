# ister-transcoder: state of the port

Source: `transcoder/src/main/java/app/ister/transcoder/` (Java) → `rust/crates/ister-transcoder/src/`.
The whole module is here: the pure logic, the services, the two event handlers, the schedules and
the HLS routes.

Checks: `cargo test -p ister-transcoder` with the env of `rust/dev/test-services.sh` (724 tests;
PostgreSQL through `TestDb`, RabbitMQ through `ISTER_TEST_AMQP`, and the real ffmpeg >= 9, ffprobe
and mkvextract: a test that needs one of them skips itself where it is missing). One test
(`jvm_reference::this_crate_answers_as_the_jvm_did`) replays `tests/jvm-reference/reference.tsv`,
see "The JVM reference" below.

## (a) Ported

| Java class | Rust | Tests ported from |
|---|---|---|
| `AudioQuality` | `audio_quality.rs` | `AudioQualityTest` (9) |
| `VideoQuality` | `video_quality.rs` | `VideoQualityTest` (11) |
| `VideoEncoding` | `video_encoding.rs` (`add_to` appends to a `Vec<String>` of FFmpeg arguments) | (none in Java; 4 own) |
| `StreamRole` | `stream_role.rs` (an enum; `Audio(index)`) | |
| `ToneMap` | `tone_map.rs` | the two tests of `ToneMapFfmpegTest` that run no FFmpeg |
| `HardwareAccel` | `hardware_accel.rs` | `HardwareAccelTest` (20) |
| `PassFilter` | `pass_filter.rs` | (none in Java; 1 own) |
| `MasterRequest` | `master_request.rs` | the cache-name tests of `HlsPlaylistBuilderTest`; 5 own |
| `HlsCodecs` | `hls_codecs.rs` | `HlsCodecsTest` (14) |
| `HlsPlaylistBuilder` | `playlist.rs` (free functions) | `HlsPlaylistBuilderTest` (66) |
| `SeekRecipe` | `seek_recipe.rs` | `SeekRecipeTest` (11) |
| `SegmentGrid` | `segment_grid.rs` | `SegmentGridTest` (12) |
| `RangePlanner` | `range_planner.rs` | `RangePlannerTest` (14) |
| `MatroskaCues` | `matroska_cues.rs` | `MatroskaCuesTest` (6) |
| `BurnIn` | `burn_in.rs` | `BurnInTest` (12) |
| `PassWorkDir` | `pass_work_dir.rs` | `PassWorkDirTest` (19) |
| `ViewerDemand` | `viewer_demand.rs` | `ViewerDemandTest` (15) |
| `PlaybackSubtitles` (the part over values) | `playback_subtitles.rs` | (its Java tests are service tests; 5 own) |
| `bitmapsub/BitmapCue`, `BitmapSubtitle` | `bitmapsub/cue.rs` | `BitmapCueTest` (3) |
| `bitmapsub/PgsParser` | `bitmapsub/pgs.rs` | `PgsParserTest` (6) |
| `bitmapsub/VobSubParser` | `bitmapsub/vobsub.rs` | `VobSubParserTest` (5) |
| `bitmapsub/PngEncoder` | `bitmapsub/png.rs` | (through `SpriteSheetWriterTest`; 2 own) |
| `bitmapsub/SpriteSheetWriter` | `bitmapsub/sprite_sheet.rs` | `SpriteSheetWriterTest` (3) |
| `PgsStreamBuilder`, `VobSubStreamBuilder` (test helpers) | `bitmapsub/test_streams.rs` | |
| `HlsTranscodeService.playlistNameFor`, `MPEGTS_NATIVE_AUDIO_CODECS` | `renditions.rs` | |
| `HlsSubtitleService.SUBTITLE_GENERATION` | `playback_subtitles::SUBTITLE_GENERATION` | |
| `BurnInSupport` (what it answers, not how it asks FFmpeg) | trait `playback_subtitles::BurnInSupport` | |

Not a Java class: `stream.rs` (the stream columns the transcoder reads, `From<&ister_db::rows::MediaFileStream>`)
and `java_fmt.rs` (see deviations).

Where the Java needs a service, the logic is behind a value or a small trait:

- `ViewerDemand`: `PlaybackSessionRegistry.viewersOf` is the trait `viewer_demand::PlaybackSessions`;
  the `@Value` settings are `viewer_demand::DemandSettings` (defaults 600 / 30 / 600 as in `transcoder.yaml`);
  the clock is injectable (`with_clock`) as in the Java test constructor.
- `BurnIn.prepareTextFile`: the FFmpeg run is a closure; `burn_in::extract_arguments` gives the
  arguments the Java hands to Jaffree. The transcode service runs it.
- `PlaybackSubtitles`: ported are the file names (`seg_sub_…vtt`, `sub_….srt`, `sub_…_offset_g5.srt`,
  `ext_….srt`), `requireBurnable` (as `require_burnable`, against the `BurnInSupport` trait) and the
  `BurnIn.Source` of a request (`burn_in_source`).
- `HlsPlaylistBuilder.buildMasterPlaylist(MediaFileEntity, …)` takes the streams (`&[Stream]`).

## (a2) Ported: services, handlers, schedules, routes

| Java class | Rust | Tests ported from |
|---|---|---|
| `FfprobeService` | `ffprobe.rs` (`ProbeRunner` is the seam under the process) | `FfprobeServiceTest` 12, `FfprobeSeekProbeTest` 5, `FfprobeCueTimingFfmpegTest` 6 |
| `KeyframeGridStore` | `keyframe_grid_store.rs` | `KeyframeGridStoreTest` 5 (real rows) |
| `HlsTranscodeService` | `transcode_service/` (`arguments.rs` holds every FFmpeg command line as a pure function; seams `FfmpegRunner`, `Probes`, `GridStore`) | `HlsTranscodeServiceTest` 93, `HlsSeekPassFfmpegTest` 17, `HlsFmp4PassFfmpegTest` 5 (6 tests), `HlsBurnInFfmpegTest` 5, `ToneMapFfmpegTest` (the 2 that encode), `HlsSegmentBoundaryIntegrationTest` 6 |
| `HlsService`, `SegmentUnavailableException`, `BurnInUnavailableException` | `hls_service/` (`HlsError`; seams `MediaFileLookup`, `TranscodeEvents`, `QueueInspector`) | `HlsServiceTest` 71 of 88 (16 sit with the class they test, below; 1 dropped), `HlsRangePlaybackFfmpegTest` 3, `HlsViewerDemandFfmpegTest` 3 |
| `HlsSubtitleService` | `subtitle_service.rs` | `HlsSubtitleServiceTest` 19 |
| `HlsBitmapSubtitleService` | `bitmap_subtitle_service.rs` | `HlsBitmapSubtitleServiceTest` 4 |
| `BurnInSupport` | `burn_in_support.rs` | |
| `PlaybackSubtitles` (service half) | `playback_subtitles.rs` | 13 of `HlsServiceTest` |
| `SegmentUploadCoordinator` | `segment_upload.rs` | 3 of `HlsServiceTest` |
| `SharedTmpReadThrough` | `shared_tmp.rs` | (none in Java; 15 here) |
| `TranscodeStateService` | `transcode_state.rs` | `TranscodeStateServiceTest` 5 |
| `TranscodeActivityPublisher` | `activity_publisher.rs` | `TranscodeActivityPublisherTest` 7 |
| `MediaFileSubjects` | `media_file_subjects.rs` | `MediaFileSubjectsTest` 7 |
| `cleanup/TmpCleanupService` | `cleanup.rs` | `TmpCleanupServiceTest` 3 |
| `cleanup/TmpTranscodeCleanupScheduler` | `cleanup_scheduler.rs` | its test, 5 (real tmp dir and rows) |
| `config/TranscoderQueueNamingConfig`, `TranscoderQueueConfig` | `queue_names.rs`, `wiring::declared_queues` | `TranscoderQueueNamingConfigTest` 4 |
| `events/HandleTranscodeRequested`, `HandleTranscodePassRequested` | `handlers.rs` | 15 and 5 |
| `HlsController` | `routes.rs` | `HlsControllerTest` 16, `HlsControllerRangeTest` 3 |
| `FfmpegTestMedia` | `test_media.rs`, `transcode_service/test_support.rs` (tests only) | |
| every `@Value` of the module | `settings.rs` (`TranscoderSettings`) | |
| `amqpAdmin.getQueueProperties` | `queue_inspector.rs` (passive declare) | real broker |

Wiring (`wiring.rs`, re-exported from the crate root): `TranscoderDeps::from_config(config, pool,
broker, sender, status, stores, tokens, ffmpeg)`, `listeners(&deps)` (both queues of
`queue_names`, concurrency from `spring.rabbitmq.listener.simple.concurrency`, 3 in `core.yaml`),
`declared_queues(&deps)`, `schedule(&deps, &mut scheduler)`, `routes(deps)`,
`transcode_state(&deps, id)`, `shut_down(&deps)`.

| Java hook | Here |
|---|---|
| `@Scheduled(fixedDelay = 2000)` `TranscodeActivityPublisher.publishIfChanged` | `schedule`, job `transcode-activity` |
| `@Scheduled(cron = "0 */15 * * * *")` `HlsTranscodeService.cleanupOldFiles` | `schedule`, job `transcode-cache-retention` |
| `@Scheduled(cron = cache-cleanup.cron)` `TmpTranscodeCleanupScheduler.run` | `schedule`, job `tmp-transcode-cleanup` |
| `@PostConstruct` `HlsTranscodeService.init`, `HlsService.registerBackgroundPassResume` | `from_config` |
| the two `@RabbitListener`s | `listeners` |

## (b) Not ported

- `PRE_TRANSCODE_RECENTLY_WATCHED` and `PreTranscodeScheduler` are not in the Java transcoder module
  (`disk`, `worker`) and live in `ister-disk` (`src/media/pre_transcode.rs`) and `ister-worker`
  (`src/handlers/schedules.rs`). `DETECT_SEGMENTS` and `SUBTITLE_EXTRACT_REQUESTED` are not in this
  module either.
- `HlsServiceTest.watcherExecutorUsesCustomThreadFactory` (a daemon-thread flag; tasks have none).
- `listenerThrowsOnWrongEventType` of both handlers asserts only the event a `Listener` registers
  for: the check itself is `ister-core`'s.
- `/transcode/upload/...` and `/mediaFile/{id}/download` are `FileController` in the Java `api` module.

Not proven by a test: that a whole FFmpeg argument list equals Jaffree's (derived from reading the
Java and Jaffree's bytecode; the Java tests assert sub-sequences, the FFmpeg tests prove the
output); the shared S3 tmp paths of `HlsService` (called as in Java, run here without a shared
store); the helper-node HTTP input of a pass; authentication (the routes assume the middleware).

## (c) Knowing deviations

Output (playlist text, file names, labels, tags, FFmpeg arguments and filters) has no knowing deviation.

1. **Number formatting** (`java_fmt.rs`). Java's `%.Nf` rounds half up on the shortest decimal that
   names the double (of two equally near ones, the even), Rust's `{:.N}` rounds the exact binary value half
   to even. `#EXTINF`, `FRAME-RATE`, `-segment_times`, `-ss` and the log line of `ViewerDemand` go
   through `java_fmt::fixed`, which does what Java does.
2. **`%n`** is written as `\n`: the server runs on Linux only.
3. **`Option` / `Result` for NaN, null, -1 and exceptions.** `SeekRecipe.seek_to` / `initial_offset` /
   `force_key_frames`, `burn_in::text_filter(seek_to)`: `None` where Java has NaN or null.
   `VideoQuality::from_label`, `burn_in::quality_of` / `stream_id_of`, `playlist::role_of` /
   `build_stream_playlist` / `build_vod_playlist`: `Err` where Java throws. `pass_work_dir::index_of`: `None`
   where Java gives -1. `renditions::playlist_name_for`: `None` for a name that is no segment, where Java
   throws. `video_encoding::scale_filter(COPY)`: `None`, where Java builds `scale=null` (no caller asks).
   The wording of an error is this crate's own where Java's is that of a JDK exception
   (`NumberFormatException`, `StringIndexOutOfBoundsException`).
4. **`MasterRequest`**: `subtitle_format` is not optional, and `MasterRequest::of` answers
   `Err(IncompleteRequest)` for a message without `direct`, `transcode` or `subtitleFormat`. Java throws a
   `NullPointerException` on the first two, and carries a null `subtitleFormat` until something reads it
   (which a burn-in request never does).
5. **`Stream`** instead of `MediaFileStreamEntity`: a NULL `stream_index` becomes 0 (as the Java `int`), a
   `codec_type` this version does not know becomes `Unknown`. `isImageSubtitle` lower-cases with
   `Locale.ROOT` semantics; Java uses the default locale there (differs under a Turkish locale only).
6. **PNG bytes.** `bitmapsub/png.rs` deflates with `flate2` (miniz), Java with zlib: the files differ in
   bytes and are the same picture (checked per pixel against the JVM's sheets, and read back with the `png`
   crate). Chunks, header and filter type are as in Java.
7. **VobSub control sequences that point at each other.** Java's `SpuControl.read` never returns for an SPU
   whose control sequences form a loop (see "ambiguous" below). Here the walk ends after as many sequences
   as the SPU has bytes, and the cue is skipped like any other undecodable cue.
8. **`PgsParser`**: an object of 2^31 pixels or more is "malformed, keep the cues so far" by an explicit
   check; in Java the same comes from `new int[w * h]` overflowing to a negative size. Same outcome. An
   object just under that (tens of thousands of pixels each way) is a multi-gigabyte allocation in both.
9. **`MatroskaCues.read`** reads `mkvextract`'s output as UTF-8 with replacement, Java as the platform charset.
10. **`PassWorkDir.awaitWriters`** reads `/proc/<pid>/stat` and `cmdline` for the children of this process,
    Java uses `ProcessHandle`. Linux only, as the server is.
11. **Blocking `std` calls in the pure modules** of section (a): short file work or arithmetic, with
    `std::sync::Mutex`; the services around them are async (13).
12. **Unit tests added** beside the ported ones, where the Java had none for a class or where an `Err`/`None`
    path is new; none replaces a Java test.

13. **Async services.** The services run on tokio; child processes are `tokio::process` with
    `kill_on_drop`. Executors became tasks and semaphores, a `CompletableFuture` per pass key a
    `PassHandle`, the per-key lock map of `HlsTranscodeService` one mutex over its state.
14. **No database transaction around a pass or a subtitle.** Rows are read in single statements on the
    pool and no connection is held while ffprobe or ffmpeg runs (Java opens a read-only transaction
    in `doStartPass` and `PlaybackSubtitles`). Streams are read `order by stream_index, id`.
15. **Stopping a pass**: `q` on ffmpeg's stdin, ten seconds, then kill. Java's `stopAndWait` returns at
    once (Jaffree's `forceStop` cancels the future it waits on) and kills nothing. A preempted pass is
    dropped and its ffmpeg killed.
16. **ffprobe values** are read as Jaffree reads them (printed seconds as `f32` widened to `f64`);
    a missing `format` section is `Err(NoFormat)` where Java has a `NullPointerException`.
17. **`cleanup.rs`** takes only a 36-character UUID for a media-file directory; Java's lenient
    `UUID.fromString` could take a foreign directory for one and delete it.
18. **`shared_tmp.rs`** downloads to a unique temp name and renames; Java's fixed `.part` name races.
19. **HTTP.** Errors are the problem document of `ister-api` (`type`, `title`, `status`, `detail`)
    without Spring's `instance`; a file name that matches no pattern is an empty 404; a 500 carries
    `INTERNAL_ERROR`. Parameter parsing follows Spring's converters and their 400 texts. The token is
    put into a playlist literally (Java's `replaceAll` reads `$` and `\` in it as replacement
    syntax). Multi-range answers have Spring's layout with a `Content-Length`, and are right for
    ranges in descending order too.
20. **Handler failures.** `HlsError::BadRequest` and an incomplete message are permanent (no retry);
    the rest is retried and then dead-lettered, as in Java.
21. **`SegmentUnavailable` is 404**, as Java's exception handler answers it; 503 is for I/O failures
    and timeouts.
22. **Language tags** of the pre-transcode filter: an unknown two-letter tag passes through unchanged,
    where `Locale.getISO3Language` throws.

23. **A range pass that FFmpeg ran past does not trim.** When FFmpeg ends by itself before the first
    look at its work dir (a copy of a short file), a pass over `[start, end)` delivered `end - 1` last
    and Java's `runSegmentPass` takes that for the end of the file: a pass from zero then cuts the
    playlist to `end` segments. Here `PassWorkDir::wrote_beyond_range` tells the two apart
    (`seek_tests::a_pass_over_a_range_that_ffmpeg_ran_past_does_not_cut_the_playlist`). The Java
    code reads the same; it was not seen to do it in the contract suite, presumably by timing.

## The JVM reference

`tests/jvm-reference/reference.tsv` is what the Java classes answer for about 8000 inputs, most of
them random: number formatting (ties and half-way cases among them), 150 random stream sets through
`HlsCodecs` and `buildMasterPlaylist` (all 512 combinations of the request flags for one, three random
requests for the others), stream playlists and roles for good and bad names, `SeekRecipe` for random grids,
`SegmentGrid.trim`, the scale / tone-map / burn-in filters and labels, and the PGS and VobSub parsers on whole,
truncated and randomly damaged streams, with the sprite sheets compared per pixel. The test fails on the
first difference of each kind and prints it.

`tests/jvm-reference/generate.sh` rewrites the file from `Ref.java` and `RefBitmap.java` against the
compiled server classes (`./gradlew :transcoder:testClasses` first). A change to one of the Java classes
above that changes its answers shows up as a failing Rust test after regenerating. The generator lives
here and not in the Gradle build: moving it there (as `EventWireFormatTest` does for the wire format) is a
change to the Java tree.

A first, larger run of the same generator (32 000 lines, 21 600 master playlists) was compared once and is
not kept.

## Ambiguous Java behaviour, ported as it is unless said above

- `VobSubParser`: a damaged `.sub` can hang the parser for good (`SpuControl.read` follows `next` pointers
  without noticing a cycle). 11 of the 1800 randomly damaged streams in the reference do it; they are marked
  `HANG` there. Not ported (deviation 7).
- `VobSubParser`: a `size:` or `timestamp:` line whose number does not fit throws `NumberFormatException`
  out of `parse`, so one bad index line loses the whole subtitle, while a bad `palette:` line only loses the
  palette. Ported as it is: `vobsub::parse` answers `Err(VobSubError::UnreadableIndex)`.
- `VobSubParser`: the timestamp arithmetic overflows silently, and a `filepos` is cut to 32 bits
  (`(int) Long.parseLong(…, 16)`), so a position past 2 GiB becomes negative and its cue is dropped. Ported.
- `HlsPlaylistBuilder.buildStreamPlaylist("stream_audio_copy.m3u8")` (no stream index) fails with a
  `StringIndexOutOfBoundsException` rather than "Unknown stream filename"; here it is `PlaylistError::NoAudioIndex`.
- `BurnIn.qualityOf("copy-burn-<id>")` throws and `streamIdOf` of a label with two `-burn-` throws; both are `Err` here.
- `MasterRequest.of` with a null `direct` or `transcode`: see deviation 4.
- `HlsSubtitleService`: a failed extraction leaves a partial `sub_{id}.srt` that is served from then on
  (no temp file and move); `parseSrtTime` accepts negative components.
- `PlaybackSubtitles`: a subtitle stream is loaded by id without checking that it belongs to the media
  file in the URL, so a stream of another file is served into this file's cache dir (where access is
  per media file, that is a way around it); `srt()` for a local external subtitle never creates the
  cache dir; `subtitleLocks` only grows.
- `FfprobeService`: `getColorTransfer` can answer `"unknown"` from the frame; `firstPacketOf` takes
  the first packet of any stream with the time base of the first stream.
- `HlsTranscodeService`: `generateAudioSegment` with the AC-3 quality encodes AAC; `preemptedKeys` can
  keep a stale key; a second pass of a file goes on while the first still waits for the file slot.
- `HlsService`: `getCachedOrGenerateBinary` removes the per-file lock while others wait on it, so a
  third request can start a second generation; a burn label of a stream that is no subtitle is
  retried and dead-lettered though no retry cures it.
- `TranscodeStateService`: the shared-store count matches `.ts` only, so fMP4 segments are not counted.
- `TmpTranscodeCleanupScheduler.cleanShared` holds a transaction for the whole S3 sweep.
- Spring answers an unsatisfiable `Range` with 416, `Content-Range: bytes */len` and still the whole
  file as body; ported so (read from the bytecode of spring-webmvc 7.1.1, no Java test asserts it).
- With a `token`, a playlist loses its final line break.

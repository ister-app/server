package app.ister.disk.events.mediafilefound;

import app.ister.core.entity.*;
import app.ister.core.enums.EventType;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.UploadSessionStatus;
import app.ister.core.eventdata.ImageFoundData;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.eventdata.SubtitleExtractRequestedData;
import app.ister.core.repository.*;
import app.ister.core.service.MessageSender;
import com.github.kokorin.jaffree.process.JaffreeAbnormalExitException;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.*;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandleMediaFileFoundTest {
    @Mock
    private DirectoryRepository directoryRepositoryMock;
    @Mock
    private MediaFileRepository mediaFileRepositoryMock;
    @Mock
    private EpisodeRepository episodeRepositoryMock;
    @Mock
    private MovieRepository movieRepositoryMock;
    @Mock
    private MediaFileStreamRepository mediaFileStreamRepositoryMock;
    @Mock
    private ImageRepository imageRepositoryMock;
    @Mock
    private MediaFileFoundCheckForStreams mediaFileFoundCheckForStreamsMock;
    @Mock
    private MediaFileFoundCreateBackground mediaFileFoundCreateBackgroundMock;
    @Mock
    private MediaFileFoundGetDuration mediaFileFoundGetDurationMock;
    @Mock
    private MediaFileEpisodeRepository mediaFileEpisodeRepositoryMock;
    @Mock
    private MediaFileFoundEpisodeBoundaries mediaFileFoundEpisodeBoundariesMock;
    @Mock
    private MessageSender messageSenderMock;
    @Mock
    private UploadSessionRepository uploadSessionRepositoryMock;
    @Mock
    private app.ister.core.utils.BackgroundFfmpeg backgroundFfmpeg;

    @Mock
    private app.ister.core.node.MediaFileInputResolver inputResolver;
    @Mock
    private app.ister.core.storage.CacheDirectoryResolver cacheDirectoryResolver;
    // A mocked manager hands out a null status and commits into the void, so the persist block runs inline.
    @Mock
    private org.springframework.transaction.PlatformTransactionManager transactionManager;

    @Mock
    private app.ister.disk.events.subtitlefilefound.SidecarSubtitleLinker sidecarSubtitleLinker;

    @InjectMocks
    private HandleMediaFileFound subject;

    @org.junit.jupiter.api.BeforeEach
    void setUp() {
        lenient().when(inputResolver.resolve(any()))
                .thenAnswer(inv -> ((MediaFileEntity) inv.getArgument(0)).getPath());
        app.ister.disk.storage.CacheStoreMocks.fake(cacheDirectoryResolver);
        ReflectionTestUtils.setField(subject, "tmpDir", System.getProperty("java.io.tmpdir"));
    }

    @Test
    void handles() {
        assertEquals(EventType.MEDIA_FILE_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.FILE_SCAN_REQUESTED)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(data));
    }

    @Test
    void happyFlowWithEpisodeThatHasImages() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason())
                .id(UUID.randomUUID())
                .imagesEntities(List.of(
                        ImageEntity.builder().build()
                )).build();
        String filePath = "/home/path";
        MediaFileFoundData mediaFileFoundData = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeEntity.getId())
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();
        MediaFileStreamEntity mediaFileStreamEntity = MediaFileStreamEntity.builder().build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeEntity.getId())).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(mediaFileEntity, filePath, null)).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(mediaFileStreamEntity), false, 10L));
        when(imageRepositoryMock.existsByEpisodeEntityId(episodeEntity.getId())).thenReturn(true);

        subject.handle(mediaFileFoundData);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
        // Persisting replaces every stream row of the file, sidecar subtitles included: they are
        // linked again afterwards, in the same transaction.
        var order = org.mockito.Mockito.inOrder(mediaFileStreamRepositoryMock, sidecarSubtitleLinker);
        order.verify(mediaFileStreamRepositoryMock).deleteAllByMediaFileEntityId(mediaFileEntity.getId());
        order.verify(mediaFileStreamRepositoryMock).saveAll(List.of(mediaFileStreamEntity));
        order.verify(sidecarSubtitleLinker).linkAllFor(directoryEntity, mediaFileEntity);
    }

    /**
     * The backfill for a file analyzed before the format of a video stream was stored: the
     * format goes on the row there is, and nothing else of the analysis is redone or replaced.
     */
    @Test
    void videoFormatOnlyPutsTheFormatOnTheRowsThereAre() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        String filePath = "/home/path";
        MediaFileFoundData mediaFileFoundData = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .path(filePath)
                .videoFormatOnly(true)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().id(UUID.randomUUID()).path(filePath).build();
        MediaFileStreamEntity stored = MediaFileStreamEntity.builder()
                .codecType(app.ister.core.enums.StreamCodecType.VIDEO).streamIndex(0).width(3840).height(2160).build();
        stored.setCropWidth(3840);
        MediaFileStreamEntity probed = MediaFileStreamEntity.builder()
                .codecType(app.ister.core.enums.StreamCodecType.VIDEO).streamIndex(0).width(3840).height(2160).build();
        probed.setPixFmt("yuv420p10le");
        probed.setProfile("Main 10");
        probed.setLevel(153);
        probed.setColorTransfer("smpte2084");
        probed.setDvProfile(8);
        MediaFileStreamEntity probedAudio = MediaFileStreamEntity.builder()
                .codecType(app.ister.core.enums.StreamCodecType.AUDIO).streamIndex(1).build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(mediaFileEntity, filePath, null))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(probed, probedAudio), false, 1000L));
        when(mediaFileStreamRepositoryMock.findByMediaFileEntity_IdAndCodecType(mediaFileEntity.getId(),
                app.ister.core.enums.StreamCodecType.VIDEO)).thenReturn(List.of(stored));

        subject.handle(mediaFileFoundData);

        assertEquals("yuv420p10le", stored.getPixFmt());
        assertEquals("Main 10", stored.getProfile());
        assertEquals(153, stored.getLevel());
        assertEquals("smpte2084", stored.getColorTransfer());
        assertEquals(8, stored.getDvProfile());
        assertEquals(3840, stored.getCropWidth(), "what the analysis found earlier stands");
        verify(mediaFileStreamRepositoryMock).saveAll(List.of(stored));
        verify(mediaFileStreamRepositoryMock, org.mockito.Mockito.never()).deleteAllByMediaFileEntityId(any());
        verify(mediaFileRepositoryMock, org.mockito.Mockito.never()).save(any());
        org.mockito.Mockito.verifyNoInteractions(mediaFileFoundCreateBackgroundMock, messageSenderMock);
    }

    /**
     * Subtitle extraction left the analysis: every text subtitle stream gets its own event. Bitmap
     * streams get none — the transcoder serves those as sprite sheets at playback time.
     */
    @Test
    void publishesOneSubtitleExtractEventPerExtractableStream() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().id(UUID.randomUUID()).name("disk1").build();
        String filePath = "/home/path";
        MediaFileFoundData mediaFileFoundData = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .path(filePath)
                .build();
        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().id(mediaFileId).path(filePath).build();
        UUID subripId = UUID.randomUUID();
        UUID pgsId = UUID.randomUUID();
        List<MediaFileStreamEntity> streams = List.of(
                MediaFileStreamEntity.builder().id(subripId).codecType(StreamCodecType.SUBTITLE).codecName("subrip").streamIndex(2).build(),
                MediaFileStreamEntity.builder().id(pgsId).codecType(StreamCodecType.SUBTITLE).codecName("hdmv_pgs_subtitle").streamIndex(3).build(),
                MediaFileStreamEntity.builder().id(UUID.randomUUID()).codecType(StreamCodecType.SUBTITLE).codecName("weird").streamIndex(4).build());

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(mediaFileEntity, filePath, null)).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(streams, false, 10L));

        subject.handle(mediaFileFoundData);

        ArgumentCaptor<SubtitleExtractRequestedData> events = ArgumentCaptor.forClass(SubtitleExtractRequestedData.class);
        verify(messageSenderMock, times(1)).sendSubtitleExtractRequested(events.capture(), eq("disk1"));
        assertEquals(List.of(subripId), events.getAllValues().stream().map(SubtitleExtractRequestedData::getSubtitleStreamEntityUUID).toList());
        assertTrue(events.getAllValues().stream().allMatch(e -> mediaFileId.equals(e.getMediaFileEntityUUID())
                && directoryEntity.getId().equals(e.getDirectoryEntityUUID())));
    }

    @Test
    void handleWithMediaFileNotFoundSkipsProcessing() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID episodeId = UUID.randomUUID();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason()).id(episodeId).imagesEntities(new ArrayList<>()).build();
        String filePath = "/home/path";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeId)
                .path(filePath)
                .build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeId)).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.empty());

        subject.handle(data);

        verifyNoInteractions(mediaFileFoundGetDurationMock, mediaFileFoundCheckForStreamsMock);
    }

    @Test
    void handleWithMovieEntityUUID() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID movieId = UUID.randomUUID();
        MovieEntity movieEntity = MovieEntity.builder().id(movieId).imagesEntities(List.of(ImageEntity.builder().build())).build();
        String filePath = "/home/movie.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .movieEntityUUID(movieId)
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(movieRepositoryMock.findById(movieId)).thenReturn(Optional.of(movieEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 5000L));
        when(imageRepositoryMock.existsByMovieEntityId(movieId)).thenReturn(true);

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
    }

    @Test
    void happyFlowWithEpisodeWithoutImagesCreatesBackground() {
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID episodeId = UUID.randomUUID();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason()).id(episodeId).imagesEntities(new ArrayList<>()).build();
        String filePath = "/home/path/episode.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeId)
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();
        DirectoryEntity cacheDirectory = DirectoryEntity.builder()
                .id(UUID.randomUUID()).path("/cache/").name("cache").build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeId)).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 10000L));
        when(cacheDirectoryResolver.forThisNode()).thenReturn(cacheDirectory);

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
        verify(messageSenderMock).sendImageFound(any(ImageFoundData.class), eq("cache"));
    }

    @Test
    void happyFlowWithMovieWithoutImagesCreatesBackground() {
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID movieId = UUID.randomUUID();
        MovieEntity movieEntity = MovieEntity.builder().id(movieId).imagesEntities(new ArrayList<>()).build();
        String filePath = "/home/path/movie.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .movieEntityUUID(movieId)
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();
        DirectoryEntity cacheDirectory = DirectoryEntity.builder()
                .id(UUID.randomUUID()).path("/cache/").name("cache").build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(movieRepositoryMock.findById(movieId)).thenReturn(Optional.of(movieEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 5000L));
        when(cacheDirectoryResolver.forThisNode()).thenReturn(cacheDirectory);

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
        verify(messageSenderMock).sendImageFound(any(ImageFoundData.class), eq("cache"));
    }

    @Test
    void holdsSegmentDetectionWhileAnUploadIntoTheDirectoryIsActive() {
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID episodeId = UUID.randomUUID();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason()).id(episodeId).imagesEntities(new ArrayList<>()).build();
        String filePath = "/home/path/episode.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeId)
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();
        DirectoryEntity cacheDirectory = DirectoryEntity.builder()
                .id(UUID.randomUUID()).path("/cache/").name("cache").build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeId)).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 10000L));
        when(cacheDirectoryResolver.forThisNode()).thenReturn(cacheDirectory);
        when(uploadSessionRepositoryMock.existsByDirectoryEntityAndStatus(directoryEntity, UploadSessionStatus.ACTIVE)).thenReturn(true);

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
        // the session end publishes one event for the whole season instead
        verify(messageSenderMock, never()).sendDetectSegments(any(), any());
    }

    @Test
    void createBackgroundHandlesJaffreeAbnormalExitException() {
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID episodeId = UUID.randomUUID();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason()).id(episodeId).imagesEntities(new ArrayList<>()).build();
        String filePath = "/home/path/episode.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeId)
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();
        DirectoryEntity cacheDirectory = DirectoryEntity.builder()
                .id(UUID.randomUUID()).path("/cache/").name("cache").build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeId)).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 10000L));
        when(cacheDirectoryResolver.forThisNode()).thenReturn(cacheDirectory);
        doThrow(mock(JaffreeAbnormalExitException.class))
                .when(mediaFileFoundCreateBackgroundMock).createBackground(any(), any(), any(), anyLong());

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFileEntity);
        // The failed background must not be announced; the season's segment detection still fires.
        verify(messageSenderMock, never()).sendImageFound(any(), any());
        verify(messageSenderMock).sendDetectSegments(any(), any());
    }

    @Test
    void listenerCallsHandleWithCorrectEventType() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID episodeId = UUID.randomUUID();
        EpisodeEntity episodeEntity = EpisodeEntity.builder().seasonEntity(testSeason())
                .id(episodeId)
                .imagesEntities(List.of(ImageEntity.builder().build()))
                .build();
        String filePath = "/home/path";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episodeEntity.getId())
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(filePath).build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episodeEntity.getId())).thenReturn(Optional.of(episodeEntity));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 10L));
        when(imageRepositoryMock.existsByEpisodeEntityId(episodeEntity.getId())).thenReturn(true);

        assertDoesNotThrow(() -> subject.listener(data));
    }

    @Test
    void multiEpisodeFileStoresBoundariesAndCreatesAStillPerEpisode() {
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        UUID fileId = UUID.randomUUID();
        UUID episode6Id = UUID.randomUUID();
        UUID episode7Id = UUID.randomUUID();
        String filePath = "/home/path/s04e06-e07.mkv";
        MediaFileFoundData data = MediaFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directoryEntity.getId())
                .episodeEntityUUID(episode6Id)
                .episodeEntityUUIDs(List.of(episode6Id, episode7Id))
                .path(filePath)
                .build();
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().id(fileId).path(filePath).build();
        DirectoryEntity cacheDirectory = DirectoryEntity.builder()
                .id(UUID.randomUUID()).path("/cache/").name("cache").build();
        MediaFileEpisodeEntity part0 = MediaFileEpisodeEntity.builder()
                .mediaFileEntityId(fileId).episodeEntityId(episode6Id).partNumber(0).build();
        MediaFileEpisodeEntity part1 = MediaFileEpisodeEntity.builder()
                .mediaFileEntityId(fileId).episodeEntityId(episode7Id).partNumber(1).build();

        when(directoryRepositoryMock.findById(directoryEntity.getId())).thenReturn(Optional.of(directoryEntity));
        when(episodeRepositoryMock.findById(episode6Id)).thenReturn(Optional.of(EpisodeEntity.builder().seasonEntity(testSeason()).id(episode6Id).build()));
        when(episodeRepositoryMock.findById(episode7Id)).thenReturn(Optional.of(EpisodeEntity.builder().seasonEntity(testSeason()).id(episode7Id).build()));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directoryEntity, filePath)).thenReturn(Optional.of(mediaFileEntity));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(eq(mediaFileEntity), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 5400000L));
        when(mediaFileEpisodeRepositoryMock.findByMediaFileEntityIdOrderByPartNumber(fileId)).thenReturn(List.of(part0, part1));
        when(mediaFileFoundEpisodeBoundariesMock.boundaryStarts(filePath, "/usr/bin", 5400000L, 2)).thenReturn(List.of(0L, 2650000L));
        when(imageRepositoryMock.existsByEpisodeEntityId(any())).thenReturn(false);
        when(cacheDirectoryResolver.forThisNode()).thenReturn(cacheDirectory);

        subject.handle(data);

        assertEquals(0L, part0.getStartInMilliseconds());
        assertEquals(2650000L, part0.getDurationInMilliseconds());
        assertEquals(2650000L, part1.getStartInMilliseconds());
        assertEquals(2750000L, part1.getDurationInMilliseconds());
        verify(mediaFileEpisodeRepositoryMock).saveAll(List.of(part0, part1));
        // One still per episode, each at the midpoint of its own slice.
        verify(mediaFileFoundCreateBackgroundMock).createBackground(any(), any(), any(), eq(1325000L));
        verify(mediaFileFoundCreateBackgroundMock).createBackground(any(), any(), any(), eq(4025000L));
        verify(messageSenderMock, times(2)).sendImageFound(any(ImageFoundData.class), eq("cache"));
    }

    private static SeasonEntity testSeason() {
        return SeasonEntity.builder().id(UUID.randomUUID()).build();
    }
}

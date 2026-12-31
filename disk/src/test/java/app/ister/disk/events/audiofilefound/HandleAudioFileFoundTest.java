package app.ister.disk.events.audiofilefound;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.ChapterEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.TrackCreditEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.TrackCreditType;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.eventdata.AudioFileFoundData;
import app.ister.core.eventdata.ImageFoundData;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.TrackCreditRepository;
import app.ister.core.repository.TrackRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.ScannerHelperService;
import app.ister.core.service.ServerEventService;
import app.ister.core.utils.Jaffree;
import app.ister.disk.events.mediafilefound.MediaFileFoundCheckForStreams;
import app.ister.disk.events.mediafilefound.MediaFileFoundGetDuration;
import com.github.kokorin.jaffree.ffprobe.FFprobe;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import com.github.kokorin.jaffree.ffprobe.Format;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.LocalDate;
import java.time.Month;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.atLeastOnce;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.mockito.Mockito.RETURNS_SELF;

@ExtendWith(MockitoExtension.class)
class HandleAudioFileFoundTest {

    @Mock
    private DirectoryRepository directoryRepositoryMock;
    @Mock
    private MediaFileRepository mediaFileRepositoryMock;
    @Mock
    private MediaFileStreamRepository mediaFileStreamRepositoryMock;
    @Mock
    private MetadataRepository metadataRepositoryMock;
    @Mock
    private TrackRepository trackRepositoryMock;
    @Mock
    private TrackCreditRepository trackCreditRepositoryMock;
    @Mock
    private AlbumRepository albumRepositoryMock;
    @Mock
    private app.ister.core.repository.ChapterRepository chapterRepositoryMock;
    @Mock
    private MediaFileFoundGetDuration mediaFileFoundGetDurationMock;
    @Mock
    private MediaFileFoundCheckForStreams mediaFileFoundCheckForStreamsMock;
    @Mock
    private Jaffree jaffreeMock;
    @Mock
    private ScannerHelperService scannerHelperServiceMock;
    @Mock
    private ImageRepository imageRepositoryMock;
    @Mock
    private AudioFileFoundExtractCoverArt audioFileFoundExtractCoverArtMock;
    @Mock
    private MessageSender messageSenderMock;
    @Mock
    private ServerEventService serverEventServiceMock;

    @TempDir
    Path tempDir;

    @Mock
    private app.ister.core.node.MediaFileInputResolver inputResolver;
    @Mock
    private app.ister.core.storage.CacheDirectoryResolver cacheDirectoryResolver;

    @org.mockito.Spy
    private app.ister.core.storage.TmpStoreProvider tmpStoreProvider = new app.ister.core.storage.TmpStoreProvider((app.ister.core.storage.TmpStore) null);

    @Mock
    private org.springframework.transaction.PlatformTransactionManager transactionManager;
    @Mock
    private app.ister.core.utils.BackgroundFfmpeg backgroundFfmpeg;

    @InjectMocks
    private HandleAudioFileFound subject;

    private static final UUID DIRECTORY_ID = UUID.randomUUID();
    private static final UUID TRACK_ID = UUID.randomUUID();
    private static final String PATH = "/music/Artist/Album/01 - Track.flac";
    private static final String CHAPTER_PATH = "/books/Author/Book/001_Chapter.mp3";

    @BeforeEach
    void setup() {
        app.ister.disk.storage.CacheStoreMocks.fake(cacheDirectoryResolver);
        org.mockito.Mockito.lenient().when(inputResolver.resolve(org.mockito.ArgumentMatchers.any()))
                .thenAnswer(inv -> ((app.ister.core.entity.MediaFileEntity) inv.getArgument(0)).getPath());
        ReflectionTestUtils.setField(subject, "dirOfFFmpeg", "/usr/bin");
        ReflectionTestUtils.setField(subject, "tmpDir", tempDir.toString());
    }

    @Test
    void handlesReturnsCorrectEventType() {
        org.junit.jupiter.api.Assertions.assertEquals(EventType.AUDIO_FILE_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        AudioFileFoundData data = AudioFileFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(data));
    }

    @Test
    void handleAnalyzesMediaFile() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        verify(mediaFileRepositoryMock).save(mediaFile);
        verify(mediaFileStreamRepositoryMock).deleteAllByMediaFileEntityId(any());
        verify(mediaFileFoundCheckForStreamsMock).checkForStreams(eq(mediaFile), any(), any());
    }

    @Test
    void handleDoesNothingWhenMediaFileNotFound() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.empty());

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        verifyNoInteractions(mediaFileFoundGetDurationMock);
        verifyNoInteractions(mediaFileFoundCheckForStreamsMock);
    }

    @Test
    void handleSavesMetadataFromTagsWhenTrackFound() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn(null);
        when(format.getTag("TRACK")).thenReturn(null);
        when(format.getTag("tracknumber")).thenReturn(null);
        when(format.getTag("TRACKNUMBER")).thenReturn(null);
        when(format.getTag("title")).thenReturn("My Track");
        when(format.getTag("comment")).thenReturn("Nice song");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);
        when(format.getTag("date")).thenReturn(null);
        when(format.getTag("DATE")).thenReturn(null);
        when(format.getTag("year")).thenReturn(null);
        when(format.getTag("YEAR")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        verify(metadataRepositoryMock).deleteAll(any());
        MetadataEntity saved = savedMetadata();
        assertEquals("My Track", saved.getTitle());
        assertEquals("Nice song", saved.getDescription());
        assertNull(saved.getReleased());
        assertNull(saved.getGenre());
        assertEquals(track, saved.getTrackEntity());
        assertEquals("file://" + PATH, saved.getSourceUri());
    }

    @Test
    void handleSkipsMetadataWhenTrackEntityUUIDIsNull() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId2 = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId2);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId2)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 0L));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build();

        subject.handle(data);

        verifyNoInteractions(trackRepositoryMock);
        verifyNoInteractions(metadataRepositoryMock);
    }

    @Test
    void handleUsesFilenameAsTitleWhenFormatHasNoTitleTag() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn(null);
        when(format.getTag("TRACK")).thenReturn(null);
        when(format.getTag("tracknumber")).thenReturn(null);
        when(format.getTag("TRACKNUMBER")).thenReturn(null);
        when(format.getTag("title")).thenReturn(null);
        when(format.getTag("TITLE")).thenReturn(null);
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);
        when(format.getTag("date")).thenReturn(null);
        when(format.getTag("DATE")).thenReturn(null);
        when(format.getTag("year")).thenReturn(null);
        when(format.getTag("YEAR")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        // Title derived from filename: "01 - Track.flac" → "Track" (extension and "NN - " prefix stripped)
        MetadataEntity saved = savedMetadata();
        assertEquals("Track", saved.getTitle());
        assertEquals(track, saved.getTrackEntity());
        assertEquals("file://" + PATH, saved.getSourceUri());
    }

    @Test
    void handleDoesNotChangeAlbumOrArtistIdentityFromTags() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        UUID albumId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("FolderArtist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("FolderAlbum").releaseYear(0).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn(null);
        when(format.getTag("TRACK")).thenReturn(null);
        when(format.getTag("tracknumber")).thenReturn(null);
        when(format.getTag("TRACKNUMBER")).thenReturn(null);
        when(format.getTag("title")).thenReturn("Track Title");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("album")).thenReturn("Tag Album (2010)");
        when(format.getTag("date")).thenReturn("2010");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(albumRepositoryMock.findByIdForUpdate(albumId)).thenReturn(Optional.of(album));
        when(metadataRepositoryMock.findByAlbumEntityId(albumId)).thenReturn(List.of());

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        // The scanners identify an album by its path-derived name and year; tags must not move it.
        assertEquals("FolderArtist", artist.getName());
        assertEquals("FolderAlbum", album.getName());
        assertEquals(0, album.getReleaseYear());
        verify(albumRepositoryMock, never()).save(any(AlbumEntity.class));

        // The tag values land in metadata instead: one row for the track, one for the album.
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepositoryMock, times(2)).save(captor.capture());
        MetadataEntity trackMetadata = captor.getAllValues().getFirst();
        assertEquals("Track Title", trackMetadata.getTitle());
        assertEquals(track, trackMetadata.getTrackEntity());
        MetadataEntity albumMetadata = captor.getAllValues().getLast();
        assertEquals("Tag Album (2010)", albumMetadata.getTitle());
        assertEquals(LocalDate.of(2010, Month.JANUARY, 1), albumMetadata.getReleased());
        assertEquals(album, albumMetadata.getAlbumEntity());
    }

    @Test
    void handleSkipsAlbumMetadataWhenAlbumAlreadyHasMetadata() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        UUID albumId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(0).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Track Title");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("date")).thenReturn("2010");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(albumRepositoryMock.findByIdForUpdate(albumId)).thenReturn(Optional.of(album));
        when(metadataRepositoryMock.findByAlbumEntityId(albumId))
                .thenReturn(List.of(MetadataEntity.builder().albumEntity(album).title("Album").build()));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        // Only the track's own metadata row is written; the album already has one.
        MetadataEntity saved = savedMetadata();
        assertEquals("Track Title", saved.getTitle());
        assertEquals(track, saved.getTrackEntity());
        assertNull(saved.getAlbumEntity());
        assertEquals(LocalDate.of(2010, Month.JANUARY, 1), saved.getReleased());
    }

    @Test
    void handleCorrectsTrackNumberFromTag() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        UUID correctedTrackId = UUID.randomUUID();

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();

        TrackEntity wrongTrack = TrackEntity.builder().personEntity(artist).albumEntity(album).number(0).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(wrongTrack, "id", TRACK_ID);

        TrackEntity correctTrack = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(correctTrack, "id", correctedTrackId);

        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn(null);
        when(format.getTag("DISC")).thenReturn(null);
        when(format.getTag("discnumber")).thenReturn(null);
        when(format.getTag("DISCNUMBER")).thenReturn(null);
        when(format.getTag("title")).thenReturn("Bring out Your Dead");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);
        when(format.getTag("date")).thenReturn(null);
        when(format.getTag("DATE")).thenReturn(null);
        when(format.getTag("year")).thenReturn(null);
        when(format.getTag("YEAR")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(wrongTrack));
        when(scannerHelperServiceMock.getOrCreateTrack(artist, album, 1, 1)).thenReturn(correctTrack);
        when(trackRepositoryMock.findById(correctedTrackId)).thenReturn(Optional.of(correctTrack));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        verify(scannerHelperServiceMock).getOrCreateTrack(artist, album, 1, 1);
        verify(mediaFileRepositoryMock, atLeastOnce()).save(any(MediaFileEntity.class));
        // The file is re-pointed at the track the tag says it is, and its metadata follows it there.
        assertEquals(correctTrack, mediaFile.getTrackEntity());
        MetadataEntity saved = savedMetadata();
        assertEquals("Bring out Your Dead", saved.getTitle());
        assertEquals(correctTrack, saved.getTrackEntity());
    }

    @Test
    void handleSetsTrackArtistFromArtistTag() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity albumArtist = PersonEntity.builder().libraryEntity(library).name("Various Artists").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(albumArtist).name("Album").releaseYear(2017).build();
        TrackEntity track = TrackEntity.builder().personEntity(albumArtist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        PersonEntity trackArtist = PersonEntity.builder().libraryEntity(library).name("Enrique Iglesias").build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("SUBEME LA RADIO");
        when(format.getTag("artist")).thenReturn("Enrique Iglesias");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Enrique Iglesias")).thenReturn(trackArtist);

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        // The per-track performer from the artist tag replaces the path-derived album artist on the track.
        assertEquals(trackArtist, track.getPersonEntity());
        verify(trackRepositoryMock).save(track);
        // The album keeps its own artist: its identity for the cover and NFO scanners.
        assertEquals(albumArtist, album.getPersonEntity());
    }

    @Test
    void handleCreditsThePrimaryArtistAndTheFeaturedGuest() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity albumArtist = PersonEntity.builder().libraryEntity(library).name("Various Artists").build();
        ReflectionTestUtils.setField(albumArtist, "id", UUID.randomUUID());
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(albumArtist).name("Album").releaseYear(2003).build();
        TrackEntity track = TrackEntity.builder().personEntity(albumArtist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(track, "id", TRACK_ID);
        PersonEntity primary = PersonEntity.builder().libraryEntity(library).name("Blu Cantrell").build();
        ReflectionTestUtils.setField(primary, "id", UUID.randomUUID());
        PersonEntity guest = PersonEntity.builder().libraryEntity(library).name("Sean Paul").build();
        ReflectionTestUtils.setField(guest, "id", UUID.randomUUID());

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Breathe");
        when(format.getTag("artist")).thenReturn("Blu Cantrell ft. Sean Paul");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Blu Cantrell")).thenReturn(primary);
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Sean Paul")).thenReturn(guest);

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        // The guest never becomes the track artist, but is credited alongside the primary one.
        assertEquals(primary, track.getPersonEntity());
        ArgumentCaptor<TrackCreditEntity> credits = ArgumentCaptor.forClass(TrackCreditEntity.class);
        verify(trackCreditRepositoryMock, times(2)).save(credits.capture());
        assertEquals(List.of(primary, guest),
                credits.getAllValues().stream().map(TrackCreditEntity::getPersonEntity).toList());
        assertEquals(List.of(TrackCreditType.PRIMARY, TrackCreditType.FEATURED),
                credits.getAllValues().stream().map(TrackCreditEntity::getCreditType).toList());
        assertEquals(List.of(0, 1), credits.getAllValues().stream().map(TrackCreditEntity::getPosition).toList());
    }

    @Test
    void handleRewritesStaleCreditsInsteadOfDoublingThem() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Anouk").build();
        ReflectionTestUtils.setField(artist, "id", UUID.randomUUID());
        PersonEntity wrong = PersonEntity.builder().libraryEntity(library).name("Typo Artist").build();
        ReflectionTestUtils.setField(wrong, "id", UUID.randomUUID());
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(track, "id", TRACK_ID);
        TrackCreditEntity stale = TrackCreditEntity.builder().trackEntity(track).personEntity(wrong)
                .creditType(TrackCreditType.FEATURED).position(1).build();
        TrackCreditEntity existing = TrackCreditEntity.builder().trackEntity(track).personEntity(artist)
                .creditType(TrackCreditType.PRIMARY).position(0).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Nobody's Wife");
        when(format.getTag("artist")).thenReturn("Anouk");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(trackCreditRepositoryMock.findByTrackEntity_IdOrderByPositionAsc(TRACK_ID))
                .thenReturn(List.of(existing, stale));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        verify(trackCreditRepositoryMock).deleteAll(List.of(stale));
        verify(trackCreditRepositoryMock, times(1)).save(existing);
    }

    @Test
    void handleKeepsTrackArtistWhenArtistTagMatchesOrIsMissing() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Track Title");
        when(format.getTag("artist")).thenReturn("Artist");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        assertEquals(artist, track.getPersonEntity());
        verify(scannerHelperServiceMock, never()).getOrCreatePerson(any(), anyString());
        verify(trackRepositoryMock, never()).save(any(TrackEntity.class));
    }

    @Test
    void handleIgnoresBlankArtistTag() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Track Title");
        when(format.getTag("artist")).thenReturn("   ");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        assertEquals(artist, track.getPersonEntity());
        verify(scannerHelperServiceMock, never()).getOrCreatePerson(any(), anyString());
    }

    @Test
    void handleDeletesHlsCacheWhenDirectoryExists() throws IOException {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        // Create a fake HLS cache directory
        Path hlsDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(hlsDir);
        Files.writeString(hlsDir.resolve("segment.ts"), "fake ts content");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 0L));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build();

        subject.handle(data);

        // HLS cache dir should be deleted
        org.junit.jupiter.api.Assertions.assertFalse(Files.exists(hlsDir));
    }

    @Test
    void handleSavesChapterTitleFromTags() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        UUID chapterId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(CHAPTER_PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books").build();
        PersonEntity author = PersonEntity.builder().libraryEntity(library).name("Author").build();
        BookEntity book = BookEntity.builder().libraryEntity(library).personEntity(author).name("Book").build();
        ChapterEntity chapter = ChapterEntity.builder().personEntity(author).bookEntity(book).number(1).build();
        ReflectionTestUtils.setField(chapter, "id", chapterId);

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("title")).thenReturn("Chapter One");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(chapterRepositoryMock.findById(chapterId)).thenReturn(Optional.of(chapter));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .chapterEntityUUID(chapterId)
                .path(CHAPTER_PATH).build());

        var captor = org.mockito.ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepositoryMock).save(captor.capture());
        org.junit.jupiter.api.Assertions.assertEquals("Chapter One", captor.getValue().getTitle());
        org.junit.jupiter.api.Assertions.assertEquals(chapter, captor.getValue().getChapterEntity());
    }

    @Test
    void handleSkipsChapterMetadataWhenChapterNotFound() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        UUID chapterId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(CHAPTER_PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(chapterRepositoryMock.findById(chapterId)).thenReturn(Optional.empty());

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .chapterEntityUUID(chapterId)
                .path(CHAPTER_PATH).build());

        verifyNoInteractions(metadataRepositoryMock);
        verifyNoInteractions(jaffreeMock);
    }

    @Test
    void handleSkipsTrackMetadataWhenTrackNotFound() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.empty());

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        verifyNoInteractions(metadataRepositoryMock);
    }

    @Test
    void handleExtractsEmbeddedAlbumCoverAndSendsImageFound() {
        NodeEntity node = NodeEntity.builder().name("node1").build();
        DirectoryEntity directory = DirectoryEntity.builder().name("music-dir").nodeEntity(node).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);
        DirectoryEntity cacheDir = DirectoryEntity.builder().name("node1-cache-directory").path("/cache").build();
        UUID cacheDirId = UUID.randomUUID();
        ReflectionTestUtils.setField(cacheDir, "id", cacheDirId);

        UUID mediaFileId = UUID.randomUUID();
        UUID albumId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1).build();

        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).trackEntity(track).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), true, 180000L));
        when(imageRepositoryMock.findByAlbumEntityId(albumId)).thenReturn(List.of());
        when(cacheDirectoryResolver.forThisNodeIfAny()).thenReturn(Optional.of(cacheDir));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build());

        var captor = org.mockito.ArgumentCaptor.forClass(ImageFoundData.class);
        verify(messageSenderMock).sendImageFound(captor.capture(), eq("node1-cache-directory"));
        org.junit.jupiter.api.Assertions.assertEquals(albumId, captor.getValue().getAlbumEntityId());
        org.junit.jupiter.api.Assertions.assertNull(captor.getValue().getBookEntityId());
        org.junit.jupiter.api.Assertions.assertEquals(ImageType.COVER, captor.getValue().getImageType());
    }

    @Test
    void handleSkipsCoverArtWhenAlbumAlreadyHasImage() {
        NodeEntity node = NodeEntity.builder().name("node1").build();
        DirectoryEntity directory = DirectoryEntity.builder().name("music-dir").nodeEntity(node).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        UUID albumId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1).build();

        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).trackEntity(track).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), true, 180000L));
        when(imageRepositoryMock.findByAlbumEntityId(albumId))
                .thenReturn(List.of(ImageEntity.builder().path("/cache/cover.jpg").build()));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build());

        verifyNoInteractions(audioFileFoundExtractCoverArtMock);
        verify(messageSenderMock, never()).sendImageFound(any(), any());
    }

    @Test
    void handleExtractsEmbeddedBookCoverForChapterFile() {
        NodeEntity node = NodeEntity.builder().name("node1").build();
        DirectoryEntity directory = DirectoryEntity.builder().name("books-dir").nodeEntity(node).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);
        DirectoryEntity cacheDir = DirectoryEntity.builder().name("node1-cache-directory").path("/cache").build();
        ReflectionTestUtils.setField(cacheDir, "id", UUID.randomUUID());

        UUID mediaFileId = UUID.randomUUID();
        UUID bookId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books").build();
        PersonEntity author = PersonEntity.builder().libraryEntity(library).name("Author").build();
        BookEntity book = BookEntity.builder().libraryEntity(library).personEntity(author).name("Book").build();
        ReflectionTestUtils.setField(book, "id", bookId);
        ChapterEntity chapter = ChapterEntity.builder().personEntity(author).bookEntity(book).number(1).build();

        MediaFileEntity mediaFile = MediaFileEntity.builder().path(CHAPTER_PATH).size(1000L).chapterEntity(chapter).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, CHAPTER_PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), true, 180000L));
        when(imageRepositoryMock.findByBookEntityId(bookId)).thenReturn(List.of());
        when(cacheDirectoryResolver.forThisNodeIfAny()).thenReturn(Optional.of(cacheDir));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .chapterEntityUUID(null)
                .path(CHAPTER_PATH).build());

        var captor = org.mockito.ArgumentCaptor.forClass(ImageFoundData.class);
        verify(messageSenderMock).sendImageFound(captor.capture(), eq("node1-cache-directory"));
        org.junit.jupiter.api.Assertions.assertEquals(bookId, captor.getValue().getBookEntityId());
        org.junit.jupiter.api.Assertions.assertNull(captor.getValue().getAlbumEntityId());
    }

    @Test
    void handleDoesNotSendImageFoundWhenCoverExtractionFails() throws IOException {
        NodeEntity node = NodeEntity.builder().name("node1").build();
        DirectoryEntity directory = DirectoryEntity.builder().name("music-dir").nodeEntity(node).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);
        DirectoryEntity cacheDir = DirectoryEntity.builder().name("node1-cache-directory").path("/cache").build();
        ReflectionTestUtils.setField(cacheDir, "id", UUID.randomUUID());

        UUID mediaFileId = UUID.randomUUID();
        UUID albumId = UUID.randomUUID();
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1).build();

        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).trackEntity(track).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), true, 180000L));
        when(imageRepositoryMock.findByAlbumEntityId(albumId)).thenReturn(List.of());
        when(cacheDirectoryResolver.forThisNodeIfAny()).thenReturn(Optional.of(cacheDir));
        doThrow(new IllegalStateException("ffmpeg failed"))
                .when(audioFileFoundExtractCoverArtMock).extract(any(), any(), any());

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build());

        verify(messageSenderMock, never()).sendImageFound(any(), any());
    }

    @Test
    void handleAssignsSequentialTrackNumberWhenNoTagAndNoNumber() {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        UUID albumId = UUID.randomUUID();
        UUID correctedTrackId = UUID.randomUUID();

        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        ReflectionTestUtils.setField(album, "id", albumId);

        TrackEntity numberlessTrack = TrackEntity.builder().personEntity(artist).albumEntity(album).number(0).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(numberlessTrack, "id", TRACK_ID);
        TrackEntity correctTrack = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
        ReflectionTestUtils.setField(correctTrack, "id", correctedTrackId);

        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenReturn(null);
        when(format.getTag("title")).thenReturn("Some Track");

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(numberlessTrack));
        when(mediaFileRepositoryMock.findByTrackEntity_AlbumEntityId(albumId))
                .thenReturn(new ArrayList<>(List.of(mediaFile)));
        when(scannerHelperServiceMock.getOrCreateTrack(artist, album, 1, 1)).thenReturn(correctTrack);
        when(trackRepositoryMock.findById(correctedTrackId)).thenReturn(Optional.of(correctTrack));
        when(mediaFileRepositoryMock.existsByTrackEntityId(TRACK_ID)).thenReturn(false);

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build());

        // The file is the first of the album, so it becomes track 1 and the numberless track is dropped.
        verify(scannerHelperServiceMock).getOrCreateTrack(artist, album, 1, 1);
        verify(trackRepositoryMock).delete(numberlessTrack);
        verify(serverEventServiceMock).createSearchDeleteEvent(SearchEntityType.TRACK, TRACK_ID);
    }

    @Test
    void handleRequestsPlaylistPreGeneration() {
        DirectoryEntity directory = DirectoryEntity.builder().name("music-dir").build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder()
                .path(PATH)
                .size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));

        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 1000L));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(null)
                .path(PATH).build());

        // Playlists are pre-generated so the first play is a cache hit; no FFmpeg passes (preTranscode unset).
        var captor = org.mockito.ArgumentCaptor.forClass(app.ister.core.eventdata.TranscodeRequestedData.class);
        verify(messageSenderMock).sendTranscodeRequested(captor.capture(), org.mockito.ArgumentMatchers.eq("music-dir"));
        org.junit.jupiter.api.Assertions.assertEquals(mediaFileId, captor.getValue().getMediaFileId());
        org.junit.jupiter.api.Assertions.assertEquals(Boolean.TRUE, captor.getValue().getDirect());
        org.junit.jupiter.api.Assertions.assertEquals(Boolean.TRUE, captor.getValue().getTranscode());
        org.junit.jupiter.api.Assertions.assertNull(captor.getValue().getPreTranscode());
    }

    @Test
    void handleSkipsAlbumMetadataForALooseSingleInTheArtistFolder() {
        String loosePath = "/music/Artist/01 - Numb.mp3";
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        DirectoryEntity directory = DirectoryEntity.builder().path("/music").libraryEntity(library).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(loosePath).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        UUID albumId = UUID.randomUUID();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Artist").releaseYear(0).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Numb");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("album")).thenReturn("Numb");
        when(format.getTag("date")).thenReturn("2018");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, loosePath)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, loosePath)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(loosePath).build();

        subject.handle(data);

        // The container album holds every loose single of the artist, so one single's album tag must not
        // title it: only the track's own metadata row is written.
        MetadataEntity saved = savedMetadata();
        assertEquals("Numb", saved.getTitle());
        assertEquals(track, saved.getTrackEntity());
        assertNull(saved.getAlbumEntity());
        verify(albumRepositoryMock, never()).findByIdForUpdate(any());
    }

    @Test
    void handleWritesAlbumMetadataForAFlatAlbumWhoseTagNamesTheFolder() {
        String flatPath = "/music/200 KM_H In The Wrong Lane/01 - A Simple Motion.mp3";
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        DirectoryEntity directory = DirectoryEntity.builder().path("/music").libraryEntity(library).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(flatPath).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        UUID albumId = UUID.randomUUID();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("t.A.T.u.").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist)
                .name("200 KM_H In The Wrong Lane").releaseYear(0).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("A Simple Motion");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("album")).thenReturn("200 KM/H In The Wrong Lane");
        when(format.getTag("date")).thenReturn("2003");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, flatPath)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, flatPath)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(albumRepositoryMock.findByIdForUpdate(albumId)).thenReturn(Optional.of(album));
        when(metadataRepositoryMock.findByAlbumEntityId(albumId)).thenReturn(List.of());

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(flatPath).build();

        subject.handle(data);

        // The tag names the folder, only with the "/" a folder cannot hold: it is the album's real title.
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepositoryMock, times(2)).save(captor.capture());
        MetadataEntity albumMetadata = captor.getAllValues().getLast();
        assertEquals("200 KM/H In The Wrong Lane", albumMetadata.getTitle());
        assertEquals(album, albumMetadata.getAlbumEntity());
    }

    @Test
    void handleReplacesAlbumMetadataLeftBehindByAFileThatIsGone() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        DirectoryEntity directory = DirectoryEntity.builder().path("/music").libraryEntity(library).build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);

        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(PATH).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);

        UUID albumId = UUID.randomUUID();
        PersonEntity artist = PersonEntity.builder().libraryEntity(library).name("Artist").build();
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(0).build();
        ReflectionTestUtils.setField(album, "id", albumId);
        TrackEntity track = TrackEntity.builder().personEntity(artist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);

        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag("artist")).thenReturn(null);
        when(format.getTag("ARTIST")).thenReturn(null);
        when(format.getTag("track")).thenReturn("1");
        when(format.getTag("disc")).thenReturn("1");
        when(format.getTag("title")).thenReturn("Track Title");
        when(format.getTag("comment")).thenReturn(null);
        when(format.getTag("COMMENT")).thenReturn(null);
        when(format.getTag("album")).thenReturn("Album");
        when(format.getTag("date")).thenReturn("2010");
        when(format.getTag("genre")).thenReturn(null);
        when(format.getTag("GENRE")).thenReturn(null);

        MetadataEntity orphaned = MetadataEntity.builder().albumEntity(album).title("Numb")
                .sourceUri("file:///music/Artist/01 - Numb.mp3").build();

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, PATH)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findByTrackEntity_AlbumEntityId(albumId)).thenReturn(List.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any())).thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));
        when(albumRepositoryMock.findByIdForUpdate(albumId)).thenReturn(Optional.of(album));
        when(metadataRepositoryMock.findByAlbumEntityId(albumId)).thenReturn(List.of(orphaned));

        var data = AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(PATH).build();

        subject.handle(data);

        // The row named the album after a track that no longer lives in it: it is replaced, not kept.
        verify(metadataRepositoryMock).deleteAll(List.of(orphaned));
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepositoryMock, times(2)).save(captor.capture());
        MetadataEntity albumMetadata = captor.getAllValues().getLast();
        assertEquals("Album", albumMetadata.getTitle());
        assertEquals(album, albumMetadata.getAlbumEntity());
        assertEquals("file://" + PATH, albumMetadata.getSourceUri());
    }

    /** The single MetadataEntity row the handler persisted. */
    private MetadataEntity savedMetadata() {
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepositoryMock).save(captor.capture());
        return captor.getValue();
    }

    /** Runs the handler over a track whose file carries [artistTag]; returns the credits it saved. */
    private List<TrackCreditEntity> handleTrackWithArtistTag(TrackEntity track, String artistTag) {
        return handleTrackWithTags(track, PATH, Map.of("track", "1", "disc", "1", "title", "Take A Hint", "artist", artistTag));
    }

    private List<TrackCreditEntity> handleTrackWithTags(TrackEntity track, String path, Map<String, String> tags) {
        DirectoryEntity directory = DirectoryEntity.builder().build();
        ReflectionTestUtils.setField(directory, "id", DIRECTORY_ID);
        UUID mediaFileId = UUID.randomUUID();
        MediaFileEntity mediaFile = MediaFileEntity.builder().path(path).size(1000L).build();
        ReflectionTestUtils.setField(mediaFile, "id", mediaFileId);
        ReflectionTestUtils.setField(track, "id", TRACK_ID);

        FFprobe ffprobe = mock(FFprobe.class, RETURNS_SELF);
        FFprobeResult result = mock(FFprobeResult.class);
        Format format = mock(Format.class);
        when(jaffreeMock.getFFPROBE()).thenReturn(ffprobe);
        when(ffprobe.execute()).thenReturn(result);
        when(result.getFormat()).thenReturn(format);
        when(format.getTag(anyString())).thenAnswer(inv -> tags.get(inv.<String>getArgument(0)));

        when(directoryRepositoryMock.findById(DIRECTORY_ID)).thenReturn(Optional.of(directory));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPathForUpdate(directory, path)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findByDirectoryEntityAndPath(directory, path)).thenReturn(Optional.of(mediaFile));
        when(mediaFileRepositoryMock.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileFoundCheckForStreamsMock.checkForStreams(any(), any(), any()))
                .thenReturn(new MediaFileFoundCheckForStreams.CheckResult(List.of(), false, 180000L));
        when(trackRepositoryMock.findById(TRACK_ID)).thenReturn(Optional.of(track));

        subject.handle(AudioFileFoundData.builder()
                .eventType(EventType.AUDIO_FILE_FOUND)
                .directoryEntityUUID(DIRECTORY_ID)
                .trackEntityUUID(TRACK_ID)
                .path(path).build());

        ArgumentCaptor<TrackCreditEntity> credits = ArgumentCaptor.forClass(TrackCreditEntity.class);
        verify(trackCreditRepositoryMock, atLeastOnce()).save(credits.capture());
        return credits.getAllValues();
    }

    private static PersonEntity person(LibraryEntity library, String name) {
        PersonEntity person = PersonEntity.builder().libraryEntity(library).name(name).build();
        ReflectionTestUtils.setField(person, "id", UUID.randomUUID());
        return person;
    }

    private static TrackEntity compilationTrack(LibraryEntity library, PersonEntity albumArtist) {
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(albumArtist)
                .name("VICTORiOUS 2.0").releaseYear(2012).build();
        return TrackEntity.builder().personEntity(albumArtist).albumEntity(album).number(1).discNumber(1)
                .metadataEntities(new ArrayList<>()).build();
    }

    @Test
    void handleSplitsADuetWhenBothSingersAreKnown() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity cast = person(library, "Victorious Cast");
        PersonEntity victoria = person(library, "Victoria Justice");
        // Known only as a TMDB actor: no library yet.
        PersonEntity elizabeth = person(null, "Elizabeth Gillies");
        TrackEntity track = compilationTrack(library, cast);
        when(scannerHelperServiceMock.findPerson(library, "Victoria Justice & Elizabeth Gillies")).thenReturn(Optional.empty());
        when(scannerHelperServiceMock.findPerson(library, "Victoria Justice")).thenReturn(Optional.of(victoria));
        when(scannerHelperServiceMock.findPerson(library, "Elizabeth Gillies")).thenReturn(Optional.of(elizabeth));
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Victoria Justice")).thenReturn(victoria);
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Elizabeth Gillies")).thenReturn(elizabeth);

        List<TrackCreditEntity> credits = handleTrackWithArtistTag(track, "Victoria Justice & Elizabeth Gillies");

        assertEquals(victoria, track.getPersonEntity());
        assertEquals(List.of(victoria, elizabeth), credits.stream().map(TrackCreditEntity::getPersonEntity).toList());
        assertEquals(List.of(TrackCreditType.PRIMARY, TrackCreditType.FEATURED),
                credits.stream().map(TrackCreditEntity::getCreditType).toList());
        verify(scannerHelperServiceMock, never()).getOrCreatePerson(library, "Victoria Justice & Elizabeth Gillies");
    }

    @Test
    void handleKeepsABandWhoseSecondHalfIsNobody() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity band = person(library, "Mumford & Sons");
        PersonEntity mumford = person(library, "Mumford");
        TrackEntity track = compilationTrack(library, person(library, "Various Artists"));
        when(scannerHelperServiceMock.findPerson(library, "Mumford & Sons")).thenReturn(Optional.empty());
        when(scannerHelperServiceMock.findPerson(library, "Mumford")).thenReturn(Optional.of(mumford));
        when(scannerHelperServiceMock.findPerson(library, "Sons")).thenReturn(Optional.empty());
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Mumford & Sons")).thenReturn(band);

        List<TrackCreditEntity> credits = handleTrackWithArtistTag(track, "Mumford & Sons");

        assertEquals(band, track.getPersonEntity());
        assertEquals(List.of(band), credits.stream().map(TrackCreditEntity::getPersonEntity).toList());
    }

    @Test
    void handleKeepsAnActThatOwnsAlbumsWhole() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity act = person(library, "Selena Gomez & The Scene");
        TrackEntity track = compilationTrack(library, person(library, "Various Artists"));
        when(scannerHelperServiceMock.findPerson(library, "Selena Gomez & The Scene")).thenReturn(Optional.of(act));
        when(albumRepositoryMock.existsByPersonEntity(act)).thenReturn(true);
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Selena Gomez & The Scene")).thenReturn(act);

        List<TrackCreditEntity> credits = handleTrackWithArtistTag(track, "Selena Gomez & The Scene");

        assertEquals(act, track.getPersonEntity());
        assertEquals(List.of(act), credits.stream().map(TrackCreditEntity::getPersonEntity).toList());
    }

    private static final String TWO_IDS = "c44e9c22-ef82-4a77-9bcd-af6c958446d6;b5d6b4f5-0000-4a77-9bcd-af6c958446d6";

    @Test
    void handleCreditsAGuestWhoseMusicBrainzIdIsInTheTags() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity band = person(library, "Mumford & Sons");
        PersonEntity hozier = person(library, "Hozier");
        TrackEntity track = compilationTrack(library, band);
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Hozier")).thenReturn(hozier);

        List<TrackCreditEntity> credits = handleTrackWithTags(track, PATH, Map.of("track", "1", "title", "Rubber Band Man",
                "ARTIST", "Mumford & Sons with Hozier", "MUSICBRAINZ_ARTISTID", TWO_IDS));

        assertEquals(band, track.getPersonEntity());
        assertEquals(List.of(band, hozier), credits.stream().map(TrackCreditEntity::getPersonEntity).toList());
    }

    @Test
    void handleChoosesTheReadingWhoseArtistsAreKnown() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity tyler = person(library, "Tyler, The Creator");
        PersonEntity kali = person(library, "Kali Uchis");
        TrackEntity track = compilationTrack(library, tyler);
        when(scannerHelperServiceMock.findPerson(any(), anyString())).thenReturn(Optional.empty());
        when(scannerHelperServiceMock.findPerson(library, "Tyler, The Creator")).thenReturn(Optional.of(tyler));
        when(scannerHelperServiceMock.findPerson(library, "Kali Uchis")).thenReturn(Optional.of(kali));
        when(scannerHelperServiceMock.getOrCreatePerson(library, "Kali Uchis")).thenReturn(kali);

        List<TrackCreditEntity> credits = handleTrackWithTags(track, PATH, Map.of("track", "1", "title", "See You Again",
                "ARTIST", "Tyler, The Creator & Kali Uchis", "MUSICBRAINZ_ARTISTID", TWO_IDS));

        assertEquals(List.of(tyler, kali), credits.stream().map(TrackCreditEntity::getPersonEntity).toList());
    }

    @Test
    void handleTakesADiscThatWasTheTrackNumberBack() {
        LibraryEntity library = LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music").build();
        PersonEntity artist = person(library, "Artist");
        AlbumEntity album = AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2024).build();
        TrackEntity misread = TrackEntity.builder().personEntity(artist).albumEntity(album).number(7).discNumber(3).build();
        TrackEntity right = TrackEntity.builder().personEntity(artist).albumEntity(album).number(3).discNumber(1).build();
        UUID rightId = UUID.randomUUID();
        ReflectionTestUtils.setField(right, "id", rightId);
        when(scannerHelperServiceMock.getOrCreateTrack(artist, album, 3, 1)).thenReturn(right);
        when(trackRepositoryMock.findById(rightId)).thenReturn(Optional.of(right));

        List<TrackCreditEntity> credits = handleTrackWithTags(misread, "/music/Artist/Album/03-7 rings.flac",
                Map.of("track", "3", "title", "7 rings", "ARTIST", "Artist"));

        assertEquals(right, credits.getFirst().getTrackEntity());
        verify(trackRepositoryMock).delete(misread);
    }
}

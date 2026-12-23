package app.ister.core.service;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.EpisodeEntity;
import app.ister.core.entity.GameEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.SeasonEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.eventdata.AudioFileFoundData;
import app.ister.core.eventdata.DetectSegmentsData;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileEpisodeRepository;
import app.ister.core.service.EventRepublishService.Kind;
import app.ister.core.service.EventRepublishService.Result;
import jakarta.persistence.EntityManager;
import jakarta.persistence.TypedQuery;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.mockito.ArgumentCaptor;

import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

/** Outside a transaction "after commit" is "now", so the publications are visible at once. */
class EventRepublishServiceTest {

    private final EntityManager entityManager = mock(EntityManager.class);
    private final ServerEventService serverEventService = mock(ServerEventService.class);
    private final MessageSender messageSender = mock(MessageSender.class);
    private final MediaFileEpisodeRepository mediaFileEpisodeRepository = mock(MediaFileEpisodeRepository.class);
    private final DirectoryRepository directoryRepository = mock(DirectoryRepository.class);
    private EventRepublishService service;
    private DirectoryEntity directory;

    @BeforeEach
    void setUp() {
        service = new EventRepublishService(entityManager, serverEventService,
                new MediaFileAnalysisEvents(messageSender, mediaFileEpisodeRepository), directoryRepository, messageSender);
        directory = DirectoryEntity.builder().name("disk-a").path("/media")
                .libraryEntity(LibraryEntity.builder().name("lib").libraryType(LibraryType.SHOW).build()).build();
        directory.setId(UUID.randomUUID());
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
    }

    private MediaFileEntity mediaFile(UUID id) {
        MediaFileEntity file = MediaFileEntity.builder().directoryEntityId(directory.getId()).path("/media/a.mkv").build();
        file.setId(id);
        when(entityManager.find(MediaFileEntity.class, id)).thenReturn(file);
        return file;
    }

    @Test
    void itemEventsGoThroughTheServerEventServiceAndUnknownIdsAreReportedNotPublished() {
        UUID known = UUID.randomUUID();
        UUID unknown = UUID.randomUUID();
        when(entityManager.find(MovieEntity.class, known)).thenReturn(MovieEntity.builder().name("A").build());

        Result result = service.republish(Kind.MOVIE_FOUND, List.of(known, unknown, known));

        assertEquals(1, result.published(), "a repeated id is published once");
        assertEquals(List.of(unknown), result.notFound());
        assertTrue(result.unsupported().isEmpty());
        verify(serverEventService, times(1)).createMovieFoundEvent(known);
        verify(serverEventService, never()).createMovieFoundEvent(unknown);
    }

    @Test
    void everyItemKindHasItsPublisher() {
        UUID id = UUID.randomUUID();
        when(entityManager.find(any(Class.class), eq(id))).thenAnswer(call -> mock((Class<?>) call.getArgument(0)));

        for (Kind kind : List.of(Kind.SHOW_FOUND, Kind.EPISODE_FOUND, Kind.PERSON_FOUND, Kind.ALBUM_FOUND,
                Kind.BOOK_FOUND, Kind.COMIC_SERIES_FOUND, Kind.GAME_FOUND)) {
            assertEquals(1, service.republish(kind, List.of(id)).published(), kind.name());
        }

        verify(serverEventService).createShowFoundEvent(id);
        verify(serverEventService).createEpisodeFoundEvent(id);
        verify(serverEventService).createPersonFoundEvent(id);
        verify(serverEventService).createAlbumFoundEvent(id);
        verify(serverEventService).createBookFoundEvent(id);
        verify(serverEventService).createComicSeriesFoundEvent(id);
        verify(serverEventService).createGameFoundEvent(id);
        verify(serverEventService, never()).createSearchIndexEvent(any(SearchEntityType.class), any());
    }

    @Test
    void aVideoFileGetsItsMediaFileFoundEventOnItsDirectoryQueue() {
        UUID id = UUID.randomUUID();
        EpisodeEntity episode = EpisodeEntity.builder().build();
        episode.setId(UUID.randomUUID());
        mediaFile(id).setEpisodeEntity(episode);

        assertEquals(1, service.republish(Kind.MEDIA_FILE_FOUND, List.of(id)).published());

        ArgumentCaptor<MediaFileFoundData> sent = ArgumentCaptor.forClass(MediaFileFoundData.class);
        verify(messageSender).sendMediaFileFound(sent.capture(), eq("disk-a"));
        assertEquals(EventType.MEDIA_FILE_FOUND, sent.getValue().getEventType());
        assertEquals(episode.getId(), sent.getValue().getEpisodeEntityUUID());
        assertEquals("/media/a.mkv", sent.getValue().getPath());
        assertEquals(directory.getId(), sent.getValue().getDirectoryEntityUUID());
    }

    @Test
    void anAudioFileGetsAudioFileFoundAndAGameFileIsUnsupported() {
        UUID audio = UUID.randomUUID();
        UUID game = UUID.randomUUID();
        TrackEntity track = TrackEntity.builder().build();
        track.setId(UUID.randomUUID());
        mediaFile(audio).setTrackEntity(track);
        mediaFile(game).setGameEntity(GameEntity.builder().build());

        Result result = service.republish(Kind.MEDIA_FILE_FOUND, List.of(audio, game));

        assertEquals(1, result.published());
        assertEquals(List.of(game), result.unsupported());
        verify(messageSender).sendAudioFileFound(any(AudioFileFoundData.class), eq("disk-a"));
        verify(messageSender, never()).sendMediaFileFound(any(), anyString());
    }

    @Test
    @SuppressWarnings("unchecked")
    void segmentDetectionGoesToEveryDirectoryThatHoldsTheSeason() {
        UUID season = UUID.randomUUID();
        UUID empty = UUID.randomUUID();
        when(entityManager.find(eq(SeasonEntity.class), any())).thenReturn(SeasonEntity.builder().build());
        TypedQuery<UUID> withFiles = mock(TypedQuery.class);
        TypedQuery<UUID> withoutFiles = mock(TypedQuery.class);
        TypedQuery<UUID> query = mock(TypedQuery.class);
        when(entityManager.createQuery(anyString(), eq(UUID.class))).thenReturn(query);
        when(query.setParameter("seasonId", season)).thenReturn(withFiles);
        when(query.setParameter("seasonId", empty)).thenReturn(withoutFiles);
        when(withFiles.getResultList()).thenReturn(List.of(directory.getId()));
        when(withoutFiles.getResultList()).thenReturn(List.of());

        Result result = service.republish(Kind.DETECT_SEGMENTS, List.of(season, empty));

        assertEquals(1, result.published());
        assertEquals(List.of(empty), result.unsupported());
        ArgumentCaptor<DetectSegmentsData> sent = ArgumentCaptor.forClass(DetectSegmentsData.class);
        verify(messageSender).sendDetectSegments(sent.capture(), eq("disk-a"));
        assertEquals(season, sent.getValue().getSeasonEntityUUID());
        assertEquals(EventType.DETECT_SEGMENTS, sent.getValue().getEventType());
    }

    @Test
    void moreThanTheMaximumIsRefusedBeforeAnythingIsPublished() {
        List<UUID> tooMany = Stream.generate(UUID::randomUUID).limit(EventRepublishService.MAX_IDS + 1L).toList();

        assertThrows(IllegalArgumentException.class, () -> service.republish(Kind.MOVIE_FOUND, tooMany));

        verifyNoInteractions(serverEventService, messageSender);
        assertEquals(0, service.republish(Kind.MOVIE_FOUND, null).published());
    }
}

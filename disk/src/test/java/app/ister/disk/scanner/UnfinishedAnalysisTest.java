package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.GameEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.enums.PathFileType;
import app.ister.core.eventdata.NfoFileFoundData;
import app.ister.core.eventdata.SubtitleFileFoundData;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MediaFileAnalysisEvents;
import app.ister.core.service.MessageSender;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.time.Duration;
import java.time.Instant;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class UnfinishedAnalysisTest {

    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private OtherPathFileRepository otherPathFileRepository;
    @Mock
    private MediaFileAnalysisEvents analysisEvents;
    @Mock
    private MessageSender messageSender;
    @Mock
    private Runnable analysis;

    private final DirectoryEntity directory = DirectoryEntity.builder().id(UUID.randomUUID()).name("movies-1").path("/m").build();
    private final MediaFileEntity film = MediaFileEntity.builder().id(UUID.randomUUID()).path("/m/film.mkv")
            .movieEntity(MovieEntity.builder().build()).build();
    private UnfinishedAnalysis subject;

    @BeforeEach
    void setUp() {
        subject = new UnfinishedAnalysis(mediaFileRepository, otherPathFileRepository, analysisEvents, messageSender, Duration.ofHours(1));
        lenient().when(analysisEvents.analysisEvent(directory, film)).thenReturn(analysis);
    }

    @Test
    void aFileIsAskedForOncePerRunOfTheServer() {
        when(mediaFileRepository.findNeverAnalyzed(eq(directory.getId()), any())).thenReturn(List.of(film));

        subject.requestAgain(directory);
        subject.requestAgain(directory);

        verify(analysis).run();
    }

    @Test
    void whatWasFoundInTheLastHourMayStillBeWaiting() {
        subject.requestAgain(directory);

        ArgumentCaptor<Instant> before = ArgumentCaptor.forClass(Instant.class);
        verify(mediaFileRepository).findNeverAnalyzed(eq(directory.getId()), before.capture());
        Duration age = Duration.between(before.getValue(), Instant.now());
        assertTrue(age.compareTo(Duration.ofMinutes(59)) > 0 && age.compareTo(Duration.ofMinutes(61)) < 0, age.toString());
    }

    @Test
    void aFileWithoutAnAnalysisOfItsOwnIsLeftAlone() {
        MediaFileEntity rom = MediaFileEntity.builder().id(UUID.randomUUID()).path("/m/game.sfc")
                .gameEntity(GameEntity.builder().build()).build();
        when(mediaFileRepository.findNeverAnalyzed(eq(directory.getId()), any())).thenReturn(List.of(rom));

        subject.requestAgain(directory);

        verify(analysisEvents, never()).analysisEvent(any(), any());
    }

    @Test
    void nfoAndSubtitleFilesAreReadAgain() {
        when(otherPathFileRepository.findNeverRead(eq(directory.getId()), any())).thenReturn(List.of(
                OtherPathFileEntity.builder().id(UUID.randomUUID()).path("/m/movie.nfo").pathFileType(PathFileType.NFO).build(),
                OtherPathFileEntity.builder().id(UUID.randomUUID()).path("/m/film.en.srt").pathFileType(PathFileType.SUBTITLE).build()));

        subject.requestAgain(directory);

        ArgumentCaptor<NfoFileFoundData> nfo = ArgumentCaptor.forClass(NfoFileFoundData.class);
        verify(messageSender).sendNfoFileFound(nfo.capture(), eq("movies-1"));
        assertEquals("/m/movie.nfo", nfo.getValue().getPath());
        ArgumentCaptor<SubtitleFileFoundData> subtitle = ArgumentCaptor.forClass(SubtitleFileFoundData.class);
        verify(messageSender).sendSubtitleFileFound(subtitle.capture(), eq("movies-1"));
        assertEquals(directory.getId(), subtitle.getValue().getDirectoryEntityUUID());
    }
}

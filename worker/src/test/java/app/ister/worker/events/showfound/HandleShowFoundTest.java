package app.ister.worker.events.showfound;

import app.ister.core.EventHandlingException;
import app.ister.core.config.LanguageProperties;
import app.ister.core.entity.ShowEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.ImageType;
import app.ister.core.eventdata.ShowFoundData;
import app.ister.core.repository.ShowRepository;
import app.ister.worker.events.tmdbmetadata.CreditsService;
import app.ister.worker.events.tmdbmetadata.ImageDownloadService;
import app.ister.worker.events.tmdbmetadata.ImageSave;
import app.ister.worker.events.tmdbmetadata.MetadataSave;
import app.ister.worker.events.tmdbmetadata.ShowMetadata;
import app.ister.worker.events.tmdbmetadata.TMDBResult;
import app.ister.worker.events.tmdbmetadata.TmdbExtrasService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.Spy;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import org.springframework.web.client.RestClientException;

import java.io.IOException;
import java.math.BigDecimal;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.*;
import static org.mockito.Mockito.*;
import static org.mockito.Mockito.verifyNoInteractions;

@ExtendWith(MockitoExtension.class)
class HandleShowFoundTest {

    @InjectMocks
    private HandleShowFound subject;

    @Mock
    private ShowRepository showRepository;

    @Mock
    private ShowMetadata showMetadata;

    @Mock
    private MetadataSave metaDataSave;

    @Mock
    private ImageDownloadService imageDownloadService;

    @Mock
    private CreditsService creditsService;

    @Mock
    private TmdbExtrasService tmdbExtrasService;

    @Spy
    private LanguageProperties languageProperties = new LanguageProperties();

    @Test
    void handleAppliesEnrichmentOnceAndFetchesExtras() {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();
        TMDBResult result = TMDBResult.builder()
                .language("eng")
                .title("Show")
                .tmdbId(42)
                .voteAverage(new BigDecimal("8.4"))
                .voteCount(24000)
                .status("Ended")
                .homepage("https://example.com")
                .networks("HBO")
                .studios("Revolution Sun Studios")
                .originCountry("US, GB")
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(eq("Show"), eq(2024), anyString())).thenReturn(Optional.of(result));

        subject.handle(data);

        assertEquals(42, showEntity.getTmdbId());
        assertEquals(new BigDecimal("8.4"), showEntity.getVoteAverage());
        assertEquals(24000, showEntity.getVoteCount());
        assertEquals("Ended", showEntity.getStatus());
        assertEquals("https://example.com", showEntity.getHomepage());
        assertEquals("HBO", showEntity.getNetworks());
        assertEquals("Revolution Sun Studios", showEntity.getStudios());
        assertEquals("US, GB", showEntity.getOriginCountry());
        verify(creditsService).fetchForShow(showEntity, 42);
        verify(tmdbExtrasService).fetchForShow(showEntity, 42);
    }

    @Test
    void handles() {
        assertEquals(EventType.SHOW_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.FILE_SCAN_REQUESTED)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(data));
    }

    @Test
    void handleSkipsImmediatelyWhenNoApiKey() {
        ReflectionTestUtils.setField(subject, "apikey", "");
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .build();

        assertDoesNotThrow(() -> subject.handle(data));

        verifyNoInteractions(showRepository, showMetadata, metaDataSave, imageDownloadService);
    }

    @Test
    void handleWithResultHavingUrls() throws IOException {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();
        TMDBResult result = TMDBResult.builder()
                .language("eng")
                .title("Show")
                .backgroundUrl("https://example.com/bg.jpg")
                .posterUrl("https://example.com/poster.jpg")
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(eq("Show"), eq(2024), anyString())).thenReturn(Optional.of(result));

        subject.handle(data);

        verify(metaDataSave, times(2)).save(result, null, showEntity, null);
        verify(imageDownloadService, times(2)).downloadAndSave(
                "https://example.com/bg.jpg", ImageType.BACKGROUND, "eng",
                "TMDB://https://example.com/bg.jpg", new ImageSave.MediaEntityRef(null, showEntity, null, null, null));
        verify(imageDownloadService, times(2)).downloadAndSave(
                "https://example.com/poster.jpg", ImageType.COVER, "eng",
                "TMDB://https://example.com/poster.jpg", new ImageSave.MediaEntityRef(null, showEntity, null, null, null));
    }

    @Test
    void handleWithResultHavingNoUrls() {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();
        TMDBResult result = TMDBResult.builder()
                .language("eng")
                .title("Show")
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(eq("Show"), eq(2024), anyString())).thenReturn(Optional.of(result));

        subject.handle(data);

        verify(metaDataSave, times(2)).save(result, null, showEntity, null);
        verifyNoInteractions(imageDownloadService);
    }

    @Test
    void handleWithNoTmdbResult() {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(anyString(), anyInt(), anyString())).thenReturn(Optional.empty());

        subject.handle(data);

        verifyNoInteractions(metaDataSave, imageDownloadService);
    }

    @Test
    void handleThrowsOnRestClientException() {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(anyString(), anyInt(), anyString())).thenThrow(mock(RestClientException.class));

        assertThrows(RestClientException.class, () -> subject.handle(data));
    }

    @Test
    void handleThrowsOnIOException() throws IOException {
        ReflectionTestUtils.setField(subject, "apikey", "test-key");
        UUID showId = UUID.randomUUID();
        ShowEntity showEntity = ShowEntity.builder().id(showId).name("Show").releaseYear(2024).build();
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .showId(showId)
                .build();
        TMDBResult result = TMDBResult.builder()
                .language("eng")
                .backgroundUrl("https://example.com/bg.jpg")
                .build();

        when(showRepository.findById(showId)).thenReturn(Optional.of(showEntity));
        when(showMetadata.getMetadata(anyString(), anyInt(), anyString())).thenReturn(Optional.of(result));
        doThrow(new IOException("download failed"))
                .when(imageDownloadService).downloadAndSave(anyString(), any(), anyString(), anyString(), any());

        assertThrows(EventHandlingException.class, () -> subject.handle(data));
    }

    @Test
    void listenerCallsHandleWithCorrectEventType() {
        ReflectionTestUtils.setField(subject, "apikey", "");
        ShowFoundData data = ShowFoundData.builder()
                .eventType(EventType.SHOW_FOUND)
                .build();
        assertDoesNotThrow(() -> subject.listener(data));
    }
}

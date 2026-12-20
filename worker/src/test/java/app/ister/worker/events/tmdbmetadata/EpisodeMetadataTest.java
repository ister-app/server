package app.ister.worker.events.tmdbmetadata;

import app.ister.tmdbapi.model.SearchTv200Response;
import app.ister.tmdbapi.model.SearchTv200ResponseResultsInner;
import app.ister.tmdbapi.model.TvEpisodeDetails200Response;
import app.ister.worker.clients.TmdbClient;
import org.springframework.web.client.HttpClientErrorException;
import org.springframework.web.client.RestClientException;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.http.ResponseEntity;

import java.math.BigDecimal;
import java.time.LocalDate;
import java.util.List;
import java.util.Optional;

import static org.assertj.core.api.Assertions.assertThat;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;
import app.ister.core.config.LanguageProperties;

@ExtendWith(MockitoExtension.class)
class EpisodeMetadataTest {
    @Mock
    private TmdbClient tmdbClientMock;
    @Mock
    private SearchTv200Response searchTv200ResponseMock;
    @Mock
    private SearchTv200ResponseResultsInner searchTv200ResponseResultsInnerMock;
    @Mock
    private TvEpisodeDetails200Response tvEpisodeDetails200ResponseMock;
    private EpisodeMetadata subject;

    @BeforeEach
    void setUp() {
        subject = new EpisodeMetadata(tmdbClientMock, new TmdbSearchService(tmdbClientMock, new TmdbResultSelector(), new LanguageProperties()), new TmdbImageBase("https://image.tmdb.org/t/p/original"));
    }

    @Test
    void happyFlow() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 1, 1, "", "en")).thenReturn(ResponseEntity.ok(tvEpisodeDetails200ResponseMock));
        when(tvEpisodeDetails200ResponseMock.getAirDate()).thenReturn("2024-04-01");
        when(tvEpisodeDetails200ResponseMock.getOverview()).thenReturn("overview");
        when(tvEpisodeDetails200ResponseMock.getEpisodeNumber()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getName()).thenReturn("name");
        when(tvEpisodeDetails200ResponseMock.getId()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getStillPath()).thenReturn("/still-path");

        TMDBResult expected = TMDBResult.builder()
                .language("eng")
                .title("name")
                .released(LocalDate.parse("2024-04-01"))
                .sourceUri("")
                .description("overview")
                .sourceUri("TMDB://1")
                .tmdbId(1)
                .seriesTmdbId(1)
                .backgroundUrl("https://image.tmdb.org/t/p/original/still-path").build();

        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 1, 1, "en");
        assertThat(result.get()).usingRecursiveComparison().isEqualTo(expected);
    }

    @Test
    void mapsEnrichmentFields() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 1, 1, "", "en")).thenReturn(ResponseEntity.ok(tvEpisodeDetails200ResponseMock));
        when(tvEpisodeDetails200ResponseMock.getAirDate()).thenReturn("2024-04-01");
        when(tvEpisodeDetails200ResponseMock.getOverview()).thenReturn("overview");
        when(tvEpisodeDetails200ResponseMock.getEpisodeNumber()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getName()).thenReturn("name");
        when(tvEpisodeDetails200ResponseMock.getId()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getRuntime()).thenReturn(45);
        when(tvEpisodeDetails200ResponseMock.getVoteAverage()).thenReturn(new BigDecimal("8.1"));
        when(tvEpisodeDetails200ResponseMock.getVoteCount()).thenReturn(321);

        TMDBResult result = subject.getMetadata("Showname", 2024, 1, 1, "en").orElseThrow();

        assertThat(result.getRuntime()).isEqualTo(45);
        assertThat(result.getVoteAverage()).isEqualTo(new BigDecimal("8.1"));
        assertThat(result.getVoteCount()).isEqualTo(321);
    }

    @Test
    void zeroRuntimeBecomesNull() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 1, 1, "", "en")).thenReturn(ResponseEntity.ok(tvEpisodeDetails200ResponseMock));
        when(tvEpisodeDetails200ResponseMock.getAirDate()).thenReturn("2024-04-01");
        when(tvEpisodeDetails200ResponseMock.getOverview()).thenReturn("overview");
        when(tvEpisodeDetails200ResponseMock.getEpisodeNumber()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getRuntime()).thenReturn(0);

        TMDBResult result = subject.getMetadata("Showname", 2024, 1, 1, "en").orElseThrow();

        assertThat(result.getRuntime()).isNull();
    }

    @Test
    void returnsNullWhenNoResults() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of());
        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 1, 1, "en");
        assertTrue(result.isEmpty());
    }

    @Test
    void returnsEmptyWhenNullResponseBody() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(null));
        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 1, 1, "en");
        assertTrue(result.isEmpty());
    }

    @Test
    void returnsEmptyWhenEpisodeNotFoundOnTmdb() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 5, 10, "", "en")).thenThrow(mock(HttpClientErrorException.NotFound.class));

        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 5, 10, "en");
        assertTrue(result.isEmpty());
    }

    @Test
    void returnsEmptyWhenEpisodeHasNullAirDate() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 1, 1, "", "en")).thenReturn(ResponseEntity.ok(tvEpisodeDetails200ResponseMock));
        when(tvEpisodeDetails200ResponseMock.getAirDate()).thenReturn(null);

        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 1, 1, "en");
        assertTrue(result.isEmpty());
    }

    @Test
    void returnsNullTitleWhenNameIsDefault() throws RestClientException {
        when(tmdbClientMock.searchTv("Showname", null, null, null, null, 2024)).thenReturn(ResponseEntity.ok(searchTv200ResponseMock));
        when(searchTv200ResponseMock.getResults()).thenReturn(List.of(searchTv200ResponseResultsInnerMock));
        when(searchTv200ResponseResultsInnerMock.getId()).thenReturn(1);
        when(tmdbClientMock.tvEpisodeDetails(1, 1, 1, "", "en")).thenReturn(ResponseEntity.ok(tvEpisodeDetails200ResponseMock));
        when(tvEpisodeDetails200ResponseMock.getAirDate()).thenReturn("2024-04-01");
        when(tvEpisodeDetails200ResponseMock.getOverview()).thenReturn("overview");
        when(tvEpisodeDetails200ResponseMock.getEpisodeNumber()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getName()).thenReturn("Episode 1"); // default name
        when(tvEpisodeDetails200ResponseMock.getId()).thenReturn(1);
        when(tvEpisodeDetails200ResponseMock.getStillPath()).thenReturn(null);

        Optional<TMDBResult> result = subject.getMetadata("Showname", 2024, 1, 1, "en");
        assertTrue(result.isPresent());
        assertThat(result.get().getTitle()).isNull();
        assertThat(result.get().getBackgroundUrl()).isNull();
    }
}

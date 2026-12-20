package app.ister.worker.config;

import app.ister.worker.clients.TmdbRateLimiter;
import org.junit.jupiter.api.Test;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.client.ClientHttpRequestExecution;
import org.springframework.http.client.ClientHttpResponse;
import org.springframework.mock.http.client.MockClientHttpRequest;
import org.springframework.mock.http.client.MockClientHttpResponse;

import java.io.IOException;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

class TmdbRetryInterceptorTest {

    private final TmdbRateLimiter rateLimiter = mock(TmdbRateLimiter.class);
    private final List<Long> pauses = new ArrayList<>();
    private final TmdbRetryInterceptor subject = new TmdbRetryInterceptor(rateLimiter, pauses::add);
    private final ClientHttpRequestExecution execution = mock(ClientHttpRequestExecution.class);
    private final MockClientHttpRequest request =
            new MockClientHttpRequest(HttpMethod.GET, URI.create("http://tmdb.test/3/movie/1"));

    @Test
    void givesUpAfterFourAttemptsWithAGrowingBackoff() throws IOException {
        when(execution.execute(any(), any())).thenAnswer(_ -> response(HttpStatus.TOO_MANY_REQUESTS, null));

        ClientHttpResponse response = subject.intercept(request, new byte[0], execution);

        assertEquals(HttpStatus.TOO_MANY_REQUESTS, response.getStatusCode());
        verify(execution, times(4)).execute(any(), any());
        verify(rateLimiter, times(4)).acquire();
        assertEquals(List.of(1000L, 1500L, 2250L), pauses);
    }

    @Test
    void honoursRetryAfterButNeverWaitsLongerThanThirtySeconds() throws IOException {
        when(execution.execute(any(), any()))
                .thenAnswer(_ -> response(HttpStatus.TOO_MANY_REQUESTS, "7"))
                .thenAnswer(_ -> response(HttpStatus.TOO_MANY_REQUESTS, "3600"))
                .thenAnswer(_ -> response(HttpStatus.OK, null));

        ClientHttpResponse response = subject.intercept(request, new byte[0], execution);

        assertEquals(HttpStatus.OK, response.getStatusCode());
        assertEquals(List.of(7000L, 30000L), pauses);
    }

    @Test
    void retriesAnIoFailureAndRethrowsTheLastOne() throws IOException {
        IOException failure = new IOException("connection reset");
        when(execution.execute(any(), any())).thenThrow(failure);

        IOException thrown = assertThrows(IOException.class,
                () -> subject.intercept(request, new byte[0], execution));

        assertSame(failure, thrown);
        verify(execution, times(4)).execute(any(), any());
    }

    @Test
    void anOrdinaryErrorIsNotRetried() throws IOException {
        when(execution.execute(any(), any())).thenAnswer(_ -> response(HttpStatus.NOT_FOUND, null));

        subject.intercept(request, new byte[0], execution);

        verify(execution).execute(any(), any());
        assertEquals(List.of(), pauses);
    }

    @Test
    void anInterruptStopsTheRetries() throws IOException {
        TmdbRetryInterceptor interrupted = new TmdbRetryInterceptor(rateLimiter, _ -> {
            throw new InterruptedException();
        });
        when(execution.execute(any(), any())).thenAnswer(_ -> response(HttpStatus.TOO_MANY_REQUESTS, null));

        try {
            assertThrows(IOException.class, () -> interrupted.intercept(request, new byte[0], execution));
            verify(execution).execute(any(), any());
        } finally {
            Thread.interrupted();
        }
    }

    @Test
    void anUnreadableRetryAfterFallsBackToTheBackoff() {
        HttpHeaders headers = new HttpHeaders();
        assertNull(TmdbRetryInterceptor.retryAfterMillis(headers));
        headers.set(HttpHeaders.RETRY_AFTER, "Wed, 21 Oct 2026 07:28:00 GMT");
        assertNull(TmdbRetryInterceptor.retryAfterMillis(headers));
        headers.set(HttpHeaders.RETRY_AFTER, " 2 ");
        assertEquals(2000L, TmdbRetryInterceptor.retryAfterMillis(headers));
    }

    private static ClientHttpResponse response(HttpStatus status, String retryAfter) {
        MockClientHttpResponse response = new MockClientHttpResponse(new byte[0], status);
        if (retryAfter != null) {
            response.getHeaders().set(HttpHeaders.RETRY_AFTER, retryAfter);
        }
        return response;
    }
}

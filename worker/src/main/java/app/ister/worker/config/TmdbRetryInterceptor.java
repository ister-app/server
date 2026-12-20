package app.ister.worker.config;

import app.ister.worker.clients.TmdbRateLimiter;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpRequest;
import org.springframework.http.HttpStatus;
import org.springframework.http.client.ClientHttpRequestExecution;
import org.springframework.http.client.ClientHttpRequestInterceptor;
import org.springframework.http.client.ClientHttpResponse;

import java.io.IOException;
import java.io.InterruptedIOException;
import java.util.concurrent.TimeUnit;

/**
 * Paces every TMDB request through the {@link TmdbRateLimiter} and retries the ones that are worth
 * retrying: a 429 (TMDB asks clients to respect it; {@code Retry-After} is honoured when present)
 * and an I/O failure. Up to {@value #MAX_ATTEMPTS} attempts, with a backoff that starts at one
 * second, grows by half each time and never exceeds thirty seconds.
 * <p>
 * Rate limiting and retrying are one interceptor on purpose: an interceptor that calls
 * {@code execution.execute} a second time does not run the interceptors after it again, so a
 * separate limiter would only see the first attempt.
 * <p>
 * When the attempts run out, the last 429 is returned (the client turns it into a
 * {@code HttpClientErrorException.TooManyRequests}) or the last {@link IOException} is rethrown.
 */
class TmdbRetryInterceptor implements ClientHttpRequestInterceptor {

    static final int MAX_ATTEMPTS = 4;
    private static final long INITIAL_BACKOFF_MS = 1000;
    private static final long MAX_BACKOFF_MS = TimeUnit.SECONDS.toMillis(30);

    /** The pause between attempts, replaceable so the tests do not really wait. */
    @FunctionalInterface
    interface Sleeper {
        void sleep(long millis) throws InterruptedException;
    }

    private final TmdbRateLimiter rateLimiter;
    private final Sleeper sleeper;

    TmdbRetryInterceptor(TmdbRateLimiter rateLimiter) {
        this(rateLimiter, Thread::sleep);
    }

    TmdbRetryInterceptor(TmdbRateLimiter rateLimiter, Sleeper sleeper) {
        this.rateLimiter = rateLimiter;
        this.sleeper = sleeper;
    }

    @Override
    public ClientHttpResponse intercept(HttpRequest request, byte[] body, ClientHttpRequestExecution execution)
            throws IOException {
        long backoff = INITIAL_BACKOFF_MS;
        for (int attempt = 1; ; attempt++) {
            rateLimiter.acquire();
            boolean lastAttempt = attempt == MAX_ATTEMPTS;
            long wait = backoff;
            try {
                ClientHttpResponse response = execution.execute(request, body);
                if (lastAttempt || response.getStatusCode().value() != HttpStatus.TOO_MANY_REQUESTS.value()) {
                    return response;
                }
                Long retryAfter = retryAfterMillis(response.getHeaders());
                response.close();
                if (retryAfter != null) {
                    wait = retryAfter;
                }
            } catch (InterruptedIOException e) {
                // the thread was interrupted (shutdown): do not start another attempt
                throw e;
            } catch (IOException e) {
                if (lastAttempt) {
                    throw e;
                }
            }
            pause(Math.min(wait, MAX_BACKOFF_MS));
            backoff = Math.min(backoff + backoff / 2, MAX_BACKOFF_MS);
        }
    }

    private void pause(long millis) throws IOException {
        try {
            sleeper.sleep(millis);
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
            throw new InterruptedIOException("Interrupted while waiting to retry a TMDB request");
        }
    }

    /** {@code Retry-After} in seconds; the HTTP-date form is not used by TMDB and falls back to the backoff. */
    static Long retryAfterMillis(HttpHeaders headers) {
        String value = headers.getFirst(HttpHeaders.RETRY_AFTER);
        if (value == null) {
            return null;
        }
        try {
            return TimeUnit.SECONDS.toMillis(Long.parseLong(value.trim()));
        } catch (NumberFormatException _) {
            return null;
        }
    }
}

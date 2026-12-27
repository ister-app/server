package app.ister.api.error;

import jakarta.persistence.EntityNotFoundException;
import lombok.extern.slf4j.Slf4j;
import org.springframework.http.HttpStatus;
import org.springframework.http.ProblemDetail;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.RestControllerAdvice;
import org.springframework.web.context.request.async.AsyncRequestNotUsableException;

import app.ister.transcoder.BurnInUnavailableException;
import app.ister.transcoder.SegmentUnavailableException;

import java.io.IOException;
import java.util.NoSuchElementException;

/**
 * Centralised error mapping for REST endpoints. Without this, {@code orElseThrow()} surfaces as a
 * generic 500 and an FFmpeg/segment timeout ({@link IOException}) does the same. Maps the common
 * cases to proper status codes; GraphQL errors are handled separately by {@link GraphQlExceptionResolver}.
 */
@RestControllerAdvice
@Slf4j
public class RestExceptionHandler {

    @ExceptionHandler({NoSuchElementException.class, EntityNotFoundException.class})
    public ProblemDetail handleNotFound(RuntimeException ex) {
        return ProblemDetail.forStatusAndDetail(HttpStatus.NOT_FOUND, "Not found");
    }

    @ExceptionHandler(IllegalArgumentException.class)
    public ProblemDetail handleBadRequest(IllegalArgumentException ex) {
        return ProblemDetail.forStatusAndDetail(HttpStatus.BAD_REQUEST, ex.getMessage());
    }

    /**
     * A client that aborts mid-stream (HLS seek/stop/quality-switch) surfaces as an
     * {@link AsyncRequestNotUsableException} — which is an {@link IOException}, so without this
     * handler it would be caught by {@link #handleIo} and try to write a {@link ProblemDetail} into
     * a response already committed with a media content-type, throwing a secondary "No converter"
     * error. The client is already gone, so there is nothing to write: swallow it at debug level.
     */
    @ExceptionHandler(AsyncRequestNotUsableException.class)
    public void handleClientDisconnect(AsyncRequestNotUsableException ex) {
        log.debug("Client disconnected before response completed: {}", ex.getMessage());
    }

    /**
     * A segment a finished pass never wrote. Not a 503: that says "try again",
     * and a client took it literally — retrying for hours for a file that will
     * never appear. 404 tells the truth and fails fast. Chosen over 410 because
     * players (mpv, hls.js) already treat a 404 on a segment as end-of-stream.
     */
    @ExceptionHandler(SegmentUnavailableException.class)
    public ProblemDetail handleSegmentUnavailable(SegmentUnavailableException ex) {
        log.warn("Segment will never be produced: {}", ex.getMessage());
        return ProblemDetail.forStatusAndDetail(HttpStatus.NOT_FOUND, "Segment not available");
    }

    /** A subtitle this server's FFmpeg cannot burn in: asking again changes nothing. */
    @ExceptionHandler(BurnInUnavailableException.class)
    public ProblemDetail handleBurnInUnavailable(BurnInUnavailableException ex) {
        return ProblemDetail.forStatusAndDetail(HttpStatus.CONFLICT, ex.getMessage());
    }

    @ExceptionHandler(IOException.class)
    public ProblemDetail handleIo(IOException ex) {
        log.warn("Request failed with I/O error", ex);
        return ProblemDetail.forStatusAndDetail(HttpStatus.SERVICE_UNAVAILABLE, "Media not available, try again");
    }
}

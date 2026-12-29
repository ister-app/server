package app.ister.core;

/**
 * An external metadata provider answered that it is too busy right now (HTTP 503 or 429), also
 * after a few quick attempts. {@link HandlerPatience} runs the handler again after a while; a
 * provider that stays busy leaves the event in the dead-letter queue, where it can be seen and
 * replayed. A handler must therefore not turn this into "nothing found".
 */
public class ProviderBusyException extends RuntimeException {

    public ProviderBusyException(String message, Throwable cause) {
        super(message, cause);
    }
}

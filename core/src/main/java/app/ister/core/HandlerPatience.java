package app.ister.core;

import java.sql.SQLException;
import java.time.Duration;
import java.util.List;
import java.util.function.LongConsumer;

/**
 * Waits out a database that cannot be reached, or a metadata provider that says it is busy,
 * before a failed handler is handed to the retry layer.
 * <p>
 * The listener retry is three attempts within about six seconds, which is right for a race
 * between two handlers and far too short for a database restart or failover: every event that
 * was being handled at that moment ended up in the dead-letter queue, where it waited for an
 * admin although nothing was wrong with it. While the database is away no handler can do
 * anything useful, so the thread may as well wait here.
 * <p>
 * An unreachable metadata provider or search server is not waited for: it can stay unreachable
 * for hours (a wrong address), and waiting on it would hold up its whole queue. One that answers
 * that it is too busy ({@link ProviderBusyException}) is there, and usually has room within
 * minutes. The wait must not hold a database connection, so a handler that can throw that
 * opens its transaction inside {@code handle}, not with {@code @Transactional} on the class:
 * that one would be open around this wait.
 */
public final class HandlerPatience {

    /** About two and a half minutes in all, per attempt of the retry layer. */
    static final List<Duration> WAITS = List.of(Duration.ofSeconds(10), Duration.ofSeconds(20),
            Duration.ofSeconds(30), Duration.ofSeconds(40), Duration.ofSeconds(50));

    private static final List<String> UNAVAILABLE_TYPES = List.of(
            "org.springframework.transaction.CannotCreateTransactionException",
            "org.springframework.dao.DataAccessResourceFailureException",
            "org.springframework.jdbc.CannotGetJdbcConnectionException",
            "org.hibernate.exception.JDBCConnectionException",
            "java.sql.SQLTransientConnectionException",
            "java.sql.SQLNonTransientConnectionException");

    private HandlerPatience() {
    }

    /** Runs the handler, again after each wait for as long as it fails on an unreachable database or a busy provider. */
    public static void run(Runnable handler) {
        run(handler, WAITS, HandlerPatience::sleep);
    }

    static void run(Runnable handler, List<Duration> waits, LongConsumer sleeper) {
        int waited = 0;
        while (true) {
            try {
                handler.run();
                return;
            } catch (RuntimeException e) {
                if (waited >= waits.size() || !isWorthWaitingFor(e) || Thread.currentThread().isInterrupted()) {
                    throw e;
                }
                Duration wait = waits.get(waited++);
                org.slf4j.LoggerFactory.getLogger(HandlerPatience.class).warn(
                        "{} ({}); trying the handler again in {} s ({}/{})",
                        isProviderBusy(e) ? "A metadata provider is busy" : "The database cannot be reached", e.toString(), wait.toSeconds(), waited, waits.size());
                sleeper.accept(wait.toMillis());
            }
        }
    }

    private static boolean isWorthWaitingFor(Throwable failure) {
        return isProviderBusy(failure) || isDatabaseUnavailable(failure);
    }

    private static boolean isProviderBusy(Throwable failure) {
        for (Throwable t = failure; t != null; t = t.getCause() == t ? null : t.getCause()) {
            if (t instanceof ProviderBusyException) {
                return true;
            }
        }
        return false;
    }

    /**
     * Whether the failure, anywhere in its cause chain, says that there was no usable database
     * connection: none could be opened, or the one in use went away (SQLSTATE class 08, and 57P
     * for a server that is shutting down).
     */
    public static boolean isDatabaseUnavailable(Throwable failure) {
        for (Throwable t = failure; t != null; t = t.getCause() == t ? null : t.getCause()) {
            for (Class<?> type = t.getClass(); type != null; type = type.getSuperclass()) {
                if (UNAVAILABLE_TYPES.contains(type.getName())) {
                    return true;
                }
            }
            if (t instanceof SQLException sql && sql.getSQLState() != null
                    && (sql.getSQLState().startsWith("08") || sql.getSQLState().startsWith("57P"))) {
                return true;
            }
        }
        return false;
    }

    private static void sleep(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException _) {
            // Shutting down: the next attempt fails at once and the message goes back to the queue.
            Thread.currentThread().interrupt();
        }
    }
}

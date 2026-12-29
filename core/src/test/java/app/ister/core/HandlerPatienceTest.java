package app.ister.core;

import org.junit.jupiter.api.Test;
import org.springframework.transaction.CannotCreateTransactionException;

import java.sql.SQLException;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

class HandlerPatienceTest {

    private static final List<Duration> WAITS = List.of(Duration.ofSeconds(1), Duration.ofSeconds(2));

    private final List<Long> slept = new ArrayList<>();

    private static RuntimeException noConnection() {
        return new CannotCreateTransactionException("Could not open JPA EntityManager for transaction");
    }

    @Test
    void aHandlerThatFailsOnAnUnreachableDatabaseIsRunAgainOnceItIsBack() {
        AtomicInteger calls = new AtomicInteger();

        HandlerPatience.run(() -> {
            if (calls.incrementAndGet() < 3) {
                throw noConnection();
            }
        }, WAITS, slept::add);

        assertEquals(3, calls.get());
        assertEquals(List.of(1000L, 2000L), slept);
    }

    @Test
    void afterTheLastWaitTheFailureGoesToTheRetryLayer() {
        RuntimeException failure = noConnection();
        AtomicInteger calls = new AtomicInteger();

        RuntimeException thrown = assertThrows(RuntimeException.class, () -> HandlerPatience.run(() -> {
            calls.incrementAndGet();
            throw failure;
        }, WAITS, slept::add));

        assertSame(failure, thrown);
        assertEquals(3, calls.get());
    }

    @Test
    void aBusyMetadataProviderIsWaitedForAsWell() {
        AtomicInteger calls = new AtomicInteger();

        HandlerPatience.run(() -> {
            if (calls.incrementAndGet() < 2) {
                throw new ProviderBusyException("too busy", null);
            }
        }, WAITS, slept::add);

        assertEquals(2, calls.get());
        assertEquals(List.of(1000L), slept);
    }

    @Test
    void anyOtherFailureIsNotWaitedFor() {
        AtomicInteger calls = new AtomicInteger();

        assertThrows(IllegalStateException.class, () -> HandlerPatience.run(() -> {
            calls.incrementAndGet();
            throw new IllegalStateException("No keyframes found");
        }, WAITS, slept::add));

        assertEquals(1, calls.get());
        assertTrue(slept.isEmpty());
    }

    @Test
    void aLostConnectionIsRecognisedByItsSqlStateAnywhereInTheCauseChain() {
        assertTrue(HandlerPatience.isDatabaseUnavailable(new RuntimeException("Unable to rollback against JDBC Connection",
                new SQLException("This connection has been closed.", "08003"))));
        assertTrue(HandlerPatience.isDatabaseUnavailable(new RuntimeException(
                new SQLException("terminating connection due to administrator command", "57P01"))));
        // A read-only transaction or a constraint is a bug or a race, not an outage.
        assertFalse(HandlerPatience.isDatabaseUnavailable(new RuntimeException(
                new SQLException("cannot execute INSERT in a read-only transaction", "25006"))));
        assertFalse(HandlerPatience.isDatabaseUnavailable(new RuntimeException(
                new SQLException("duplicate key value", "23505"))));
    }
}

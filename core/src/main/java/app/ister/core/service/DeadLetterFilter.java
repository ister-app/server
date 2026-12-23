package app.ister.core.service;

import java.util.List;

/**
 * Selects dead letters; every condition that is set must hold, and a filter with none set
 * selects them all.
 *
 * @param ids       dead-letter ids
 * @param eventType simple name of the event's data class, e.g. {@code MovieFoundData}
 * @param queue     the queue the event failed on
 */
public record DeadLetterFilter(List<String> ids, String eventType, String queue) {

    public static DeadLetterFilter all() {
        return new DeadLetterFilter(null, null, null);
    }

    public boolean matches(DeadLetter deadLetter) {
        return (ids == null || ids.isEmpty() || ids.contains(deadLetter.id()))
                && (eventType == null || eventType.isBlank() || eventType.equals(deadLetter.eventType()))
                && (queue == null || queue.isBlank() || queue.equals(deadLetter.queue()));
    }
}

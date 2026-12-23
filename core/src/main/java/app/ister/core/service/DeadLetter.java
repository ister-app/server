package app.ister.core.service;

/**
 * One event waiting in the dead-letter queue, as an admin sees it.
 *
 * @param id           stamped on the message when it was dead-lettered; a message from before that
 *                     stamp gets a hash of its payload, so identical payloads then share an id
 * @param eventType    simple name of the event's data class, e.g. {@code MovieFoundData}
 * @param queue        the queue the handler failed on, where a replay sends it back to
 * @param errorMessage message of the exception that exhausted the retries
 * @param stackTrace   its stack trace, cut off at {@link DeadLetterService#MAX_TEXT} characters
 * @param occurredAt   ISO-8601 instant of the dead-lettering; null for a message from before the stamp
 * @param payload      the event's JSON body, cut off at {@link DeadLetterService#MAX_TEXT} characters
 */
public record DeadLetter(String id, String eventType, String queue, String errorMessage, String stackTrace,
                         String occurredAt, String payload) {
}

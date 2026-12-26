package app.ister.core.service;

import com.rabbitmq.client.GetResponse;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.core.Message;
import org.springframework.amqp.core.MessageProperties;
import org.springframework.amqp.rabbit.core.RabbitTemplate;
import org.springframework.stereotype.Service;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.Objects;

import static app.ister.core.config.RabbitReliabilityConfig.DEAD_LETTER_QUEUE;

/**
 * The dead-letter queue holds events whose handler kept failing. Once the cause is fixed (a bug
 * deployed, a feed back online) they can be sent back to the queue they came from instead of
 * being shoveled by hand: {@code RepublishMessageRecoverer} kept that queue in the
 * {@code x-original-*} headers. A replayed message that fails again simply dead-letters again.
 *
 * <p>The queue itself stays the only record: listing reads the messages without acknowledging
 * them and hands them straight back, and a selective replay or discard takes every message off
 * once and re-queues the ones it was not asked about.</p>
 */
@Service
@Slf4j
@RequiredArgsConstructor
public class DeadLetterService {
    static final String ORIGINAL_EXCHANGE = "x-original-exchange";
    static final String ORIGINAL_ROUTING_KEY = "x-original-routingKey";
    static final String EXCEPTION_MESSAGE = "x-exception-message";
    static final String EXCEPTION_STACKTRACE = "x-exception-stacktrace";
    static final String TYPE_ID = "__TypeId__";
    /** Stamped by the recoverer in {@code RabbitReliabilityConfig}. */
    public static final String DEAD_LETTER_ID = "x-ister-dead-letter-id";
    public static final String DEAD_LETTERED_AT = "x-ister-dead-lettered-at";
    /** Payloads and stack traces are cut off here: the list is for reading, the queue keeps the whole message. */
    public static final int MAX_TEXT = 8_000;
    /** Upper bound of one listing, whatever the caller asks for. */
    public static final int MAX_LIST = 1_000;

    private final RabbitTemplate rabbitTemplate;

    /** @return how many messages are waiting in the dead-letter queue */
    public int count() {
        return Objects.requireNonNullElse(
                rabbitTemplate.execute(channel -> channel.queueDeclarePassive(DEAD_LETTER_QUEUE).getMessageCount()), 0);
    }

    /**
     * The first {@code limit} dead letters, oldest first. Nothing is consumed: the messages are
     * fetched unacknowledged and rejected with requeue, which puts them back where they were.
     */
    public List<DeadLetter> list(int limit) {
        int max = Math.clamp(limit, 1, MAX_LIST);
        List<DeadLetter> result = rabbitTemplate.execute(channel -> {
            List<DeadLetter> found = new ArrayList<>();
            long lastTag = -1;
            try {
                while (found.size() < max) {
                    GetResponse response = channel.basicGet(DEAD_LETTER_QUEUE, false);
                    if (response == null) {
                        break;
                    }
                    lastTag = response.getEnvelope().getDeliveryTag();
                    found.add(describe(response.getProps().getHeaders(), response.getBody()));
                }
            } finally {
                if (lastTag >= 0) {
                    channel.basicNack(lastTag, true, true);
                }
            }
            return found;
        });
        return java.util.Objects.requireNonNullElseGet(result, List::of);
    }

    /**
     * Sends every dead-lettered message back to its original queue.
     *
     * @return the number of messages replayed
     */
    public int replay() {
        return replay(DeadLetterFilter.all());
    }

    /**
     * Sends the selected dead letters back to the queue they failed on; the others stay.
     *
     * @return the number of messages replayed
     */
    public int replay(DeadLetterFilter filter) {
        int[] replayed = {0};
        int waiting = forEach(filter, message -> {
            if (replayOne(message)) {
                replayed[0]++;
            }
        });
        log.info("Replayed {} of {} dead-lettered message(s)", replayed[0], waiting);
        return replayed[0];
    }

    /**
     * Throws the selected dead letters away for good, e.g. events for media that no longer exists.
     *
     * @return the number of messages discarded
     */
    public int discard(DeadLetterFilter filter) {
        int[] discarded = {0};
        int waiting = forEach(filter, message -> discarded[0]++);
        log.info("Discarded {} of {} dead-lettered message(s)", discarded[0], waiting);
        return discarded[0];
    }

    /**
     * Takes every message that is waiting now off the queue once: a selected one goes to the
     * action, the others go back to the end of the queue, which keeps their order.
     *
     * @return how many messages were waiting
     */
    private int forEach(DeadLetterFilter filter, java.util.function.Consumer<Message> action) {
        DeadLetterFilter selection = filter == null ? DeadLetterFilter.all() : filter;
        int waiting = count();   // bounds the loop: a message that fails again lands back here
        for (int i = 0; i < waiting; i++) {
            Message message = rabbitTemplate.receive(DEAD_LETTER_QUEUE);
            if (message == null) {
                break;
            }
            if (selection.matches(describe(message.getMessageProperties().getHeaders(), message.getBody()))) {
                action.accept(message);
            } else {
                rabbitTemplate.send("", DEAD_LETTER_QUEUE, message);
            }
        }
        return waiting;
    }

    /** Sends one message back to where it came from; false when it carries no origin and stays dead-lettered. */
    private boolean replayOne(Message message) {
        MessageProperties properties = message.getMessageProperties();
        Object routingKey = properties.getHeader(ORIGINAL_ROUTING_KEY);
        if (routingKey == null || routingKey.toString().isBlank()) {
            log.warn("Dead-lettered message without an original queue; leaving it in place");
            rabbitTemplate.send("", DEAD_LETTER_QUEUE, message);
            return false;
        }
        Object exchange = properties.getHeader(ORIGINAL_EXCHANGE);
        properties.getHeaders().keySet().removeIf(key -> key.startsWith("x-exception-")
                || key.startsWith("x-original-") || key.startsWith("x-ister-dead-letter"));
        rabbitTemplate.send(exchange == null ? "" : exchange.toString(), routingKey.toString(), message);
        return true;
    }

    /** Header values arrive as String or as the client's LongString, depending on their length and the read path. */
    static DeadLetter describe(Map<String, Object> headers, byte[] body) {
        Map<String, Object> safe = headers == null ? Map.of() : headers;
        String typeId = text(safe.get(TYPE_ID));
        String id = text(safe.get(DEAD_LETTER_ID));
        return new DeadLetter(
                id == null ? payloadHash(body) : id,
                typeId == null ? null : typeId.substring(typeId.lastIndexOf('.') + 1),
                text(safe.get(ORIGINAL_ROUTING_KEY)),
                text(safe.get(EXCEPTION_MESSAGE)),
                cut(text(safe.get(EXCEPTION_STACKTRACE))),
                text(safe.get(DEAD_LETTERED_AT)),
                cut(body == null ? null : new String(body, StandardCharsets.UTF_8)));
    }

    private static String text(Object header) {
        return header == null ? null : header.toString();
    }

    private static String cut(String text) {
        return text == null || text.length() <= MAX_TEXT ? text : text.substring(0, MAX_TEXT) + "…";
    }

    private static String payloadHash(byte[] body) {
        try {
            byte[] digest = MessageDigest.getInstance("SHA-256").digest(body == null ? new byte[0] : body);
            return HexFormat.of().formatHex(digest, 0, 16);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 is part of every JDK", e);
        }
    }
}

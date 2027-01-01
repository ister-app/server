package app.ister.core;

import org.junit.jupiter.api.Test;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;

import static org.junit.jupiter.api.Assertions.*;

class MessageQueueTest {

    @Test
    void privateConstructorThrowsIllegalStateException() throws Exception {
        Constructor<MessageQueue> constructor = MessageQueue.class.getDeclaredConstructor();
        constructor.setAccessible(true);
        InvocationTargetException exception = assertThrows(InvocationTargetException.class, constructor::newInstance);
        assertInstanceOf(IllegalStateException.class, exception.getCause());
    }

    @Test
    void constantsAreDefined() {
        assertNotNull(MessageQueue.APP_ISTER_SERVER_EPISODE_FOUND);
        assertNotNull(MessageQueue.APP_ISTER_SERVER_SHOW_FOUND);
        assertNotNull(MessageQueue.APP_ISTER_SERVER_MOVIE_FOUND);
        assertNotNull(MessageQueue.APP_ISTER_SERVER_MEDIA_FILE_FOUND);
        assertNotNull(MessageQueue.APP_ISTER_SERVER_IMAGE_FOUND);
    }

    /** Every event that is still published has a queue, and no two events share one. */
    @Test
    void everyPublishedEventHasItsOwnQueue() {
        java.util.Set<app.ister.core.enums.EventType> retired = java.util.EnumSet.of(
                app.ister.core.enums.EventType.TRACK_FOUND, app.ister.core.enums.EventType.CHAPTER_FOUND,
                app.ister.core.enums.EventType.PODCAST_FOUND, app.ister.core.enums.EventType.PODCAST_EPISODE_FOUND);
        java.util.Set<String> names = new java.util.HashSet<>();
        for (app.ister.core.enums.EventType event : app.ister.core.enums.EventType.values()) {
            if (retired.contains(event)) {
                assertTrue(MessageQueue.baseName(event).isEmpty(), event.name());
            } else {
                assertTrue(names.add(MessageQueue.baseName(event).orElseThrow()), event.name());
            }
        }
    }

    @Test
    void aScopedQueueBelongsToItsEventOnly() {
        assertTrue(MessageQueue.isQueueOf(app.ister.core.enums.EventType.TRANSCODE_REQUESTED,
                "app.ister.server.TranscodeRequested.disk1"));
        assertFalse(MessageQueue.isQueueOf(app.ister.core.enums.EventType.TRANSCODE_REQUESTED,
                "app.ister.server.TranscodeRequestedElsewhere"));
        assertFalse(MessageQueue.isQueueOf(app.ister.core.enums.EventType.TRACK_FOUND, "app.ister.server.TrackFound"));
    }
}

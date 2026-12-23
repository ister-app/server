package app.ister.core.service;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.amqp.core.Message;
import org.springframework.amqp.core.MessageProperties;
import org.springframework.amqp.rabbit.core.RabbitTemplate;

import com.rabbitmq.client.AMQP;
import com.rabbitmq.client.Channel;
import com.rabbitmq.client.Envelope;
import com.rabbitmq.client.GetResponse;
import org.springframework.amqp.rabbit.core.ChannelCallback;

import java.util.List;
import java.util.Map;

import static app.ister.core.config.RabbitReliabilityConfig.DEAD_LETTER_QUEUE;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doReturn;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class DeadLetterServiceTest {
    @InjectMocks
    private DeadLetterService subject;
    @Mock
    private RabbitTemplate rabbitTemplate;

    private static Message deadLettered(String routingKey) {
        MessageProperties properties = new MessageProperties();
        properties.setHeader("x-original-exchange", "");
        if (routingKey != null) {
            properties.setHeader("x-original-routingKey", routingKey);
        }
        properties.setHeader("x-exception-message", "boom");
        properties.setHeader("x-exception-stacktrace", "...");
        properties.setHeader("__TypeId__", "app.ister.core.eventdata.MovieFoundData");
        return new Message("{}".getBytes(), properties);
    }

    @Test
    void replaySendsEachMessageBackToItsOriginalQueueWithoutTheFailureHeaders() {
        Message first = deadLettered("app.ister.server.MovieFound");
        Message second = deadLettered("app.ister.server.MediaFileFound.ras3TvVpro");
        doReturn(2).when(rabbitTemplate).execute(any());
        when(rabbitTemplate.receive(DEAD_LETTER_QUEUE)).thenReturn(first, second, null);

        assertEquals(2, subject.replay());

        ArgumentCaptor<Message> sent = ArgumentCaptor.forClass(Message.class);
        verify(rabbitTemplate).send(eq(""), eq("app.ister.server.MovieFound"), sent.capture());
        verify(rabbitTemplate).send(eq(""), eq("app.ister.server.MediaFileFound.ras3TvVpro"), any());
        MessageProperties replayed = sent.getValue().getMessageProperties();
        assertFalse(replayed.getHeaders().containsKey("x-exception-message"));
        assertFalse(replayed.getHeaders().containsKey("x-original-routingKey"));
        assertEquals("app.ister.core.eventdata.MovieFoundData", replayed.getHeader("__TypeId__"));
    }

    @Test
    void replayStopsAtTheCountSeenAtTheStart() {
        doReturn(1).when(rabbitTemplate).execute(any());
        when(rabbitTemplate.receive(DEAD_LETTER_QUEUE)).thenReturn(deadLettered("app.ister.server.MovieFound"));

        assertEquals(1, subject.replay());

        verify(rabbitTemplate).receive(DEAD_LETTER_QUEUE);
    }

    @Test
    void messageWithoutOriginalQueueStaysDeadLettered() {
        doReturn(1).when(rabbitTemplate).execute(any());
        Message orphan = deadLettered(null);
        when(rabbitTemplate.receive(DEAD_LETTER_QUEUE)).thenReturn(orphan);

        assertEquals(0, subject.replay());

        verify(rabbitTemplate).send("", DEAD_LETTER_QUEUE, orphan);
    }

    private static Message deadLettered(String routingKey, String id, String typeId) {
        Message message = deadLettered(routingKey);
        message.getMessageProperties().setHeader("x-ister-dead-letter-id", id);
        message.getMessageProperties().setHeader("__TypeId__", typeId);
        return message;
    }

    @Test
    void replayWithAFilterSendsOnlyTheSelectedOnesBackAndRequeuesTheOthers() {
        Message movie = deadLettered("app.ister.server.MovieFound", "a", "app.ister.core.eventdata.MovieFoundData");
        Message show = deadLettered("app.ister.server.ShowFound", "b", "app.ister.core.eventdata.ShowFoundData");
        doReturn(2).when(rabbitTemplate).execute(any());
        when(rabbitTemplate.receive(DEAD_LETTER_QUEUE)).thenReturn(movie, show);

        assertEquals(1, subject.replay(new DeadLetterFilter(null, "ShowFoundData", null)));

        verify(rabbitTemplate).send("", DEAD_LETTER_QUEUE, movie);
        verify(rabbitTemplate).send("", "app.ister.server.ShowFound", show);
        assertFalse(show.getMessageProperties().getHeaders().containsKey("x-ister-dead-letter-id"));
    }

    @Test
    void discardDropsTheSelectedOnesAndRequeuesTheOthers() {
        Message movie = deadLettered("app.ister.server.MovieFound", "a", "app.ister.core.eventdata.MovieFoundData");
        Message show = deadLettered("app.ister.server.ShowFound", "b", "app.ister.core.eventdata.ShowFoundData");
        doReturn(2).when(rabbitTemplate).execute(any());
        when(rabbitTemplate.receive(DEAD_LETTER_QUEUE)).thenReturn(movie, show);

        assertEquals(1, subject.discard(new DeadLetterFilter(List.of("a"), null, null)));

        verify(rabbitTemplate).send("", DEAD_LETTER_QUEUE, show);
        verify(rabbitTemplate, never()).send(any(), any(), org.mockito.ArgumentMatchers.same(movie));
    }

    @Test
    void filterConditionsMustAllHold() {
        DeadLetter letter = new DeadLetter("a", "MovieFoundData", "q", null, null, null, null);
        assertTrue(DeadLetterFilter.all().matches(letter));
        assertTrue(new DeadLetterFilter(List.of("a"), "MovieFoundData", "q").matches(letter));
        assertFalse(new DeadLetterFilter(List.of("a"), "MovieFoundData", "other").matches(letter));
        assertFalse(new DeadLetterFilter(List.of("b"), null, null).matches(letter));
    }

    @Test
    void listReadsWithoutAcknowledgingAndHandsEverythingBack() throws Exception {
        Channel channel = mock(Channel.class);
        when(rabbitTemplate.execute(any())).thenAnswer(call -> call.<ChannelCallback<Object>>getArgument(0).doInRabbit(channel));
        AMQP.BasicProperties props = new AMQP.BasicProperties.Builder().headers(Map.of(
                "__TypeId__", "app.ister.core.eventdata.MovieFoundData",
                "x-original-routingKey", "app.ister.server.MovieFound",
                "x-exception-message", "boom",
                "x-ister-dead-letter-id", "id-1",
                "x-ister-dead-lettered-at", "2026-12-23T10:00:00Z")).build();
        AMQP.BasicProperties bare = new AMQP.BasicProperties.Builder().build();
        when(channel.basicGet(DEAD_LETTER_QUEUE, false)).thenReturn(
                new GetResponse(new Envelope(1, false, "", DEAD_LETTER_QUEUE), props, "{\"movieId\":1}".getBytes(), 1),
                new GetResponse(new Envelope(2, false, "", DEAD_LETTER_QUEUE), bare, "x".repeat(9_000).getBytes(), 0),
                (GetResponse) null);

        List<DeadLetter> letters = subject.list(10);

        assertEquals(2, letters.size());
        DeadLetter first = letters.getFirst();
        assertEquals("id-1", first.id());
        assertEquals("MovieFoundData", first.eventType());
        assertEquals("app.ister.server.MovieFound", first.queue());
        assertEquals("boom", first.errorMessage());
        assertEquals("2026-12-23T10:00:00Z", first.occurredAt());
        assertEquals("{\"movieId\":1}", first.payload());
        DeadLetter old = letters.get(1);
        assertNotNull(old.id(), "a message from before the stamp gets a payload hash");
        assertNull(old.eventType());
        assertEquals(DeadLetterService.MAX_TEXT + 1, old.payload().length());
        verify(channel).basicNack(2, true, true);
    }

    @Test
    void listStopsAtTheLimit() throws Exception {
        Channel channel = mock(Channel.class);
        when(rabbitTemplate.execute(any())).thenAnswer(call -> call.<ChannelCallback<Object>>getArgument(0).doInRabbit(channel));
        when(channel.basicGet(DEAD_LETTER_QUEUE, false)).thenReturn(
                new GetResponse(new Envelope(7, false, "", DEAD_LETTER_QUEUE), new AMQP.BasicProperties.Builder().build(), new byte[0], 5));

        assertEquals(1, subject.list(1).size());

        verify(channel).basicGet(DEAD_LETTER_QUEUE, false);
        verify(channel).basicNack(7, true, true);
    }
}

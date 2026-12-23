package app.ister.api.controller;

import app.ister.core.service.DeadLetter;
import app.ister.core.service.DeadLetterFilter;
import app.ister.core.service.DeadLetterService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class DeadLetterControllerTest {
    @InjectMocks
    private DeadLetterController subject;
    @Mock
    private DeadLetterService deadLetterService;

    @Test
    void everythingDelegates() {
        DeadLetterFilter filter = new DeadLetterFilter(List.of("a"), null, null);
        DeadLetter letter = new DeadLetter("a", "MovieFoundData", "q", "boom", null, null, "{}");
        when(deadLetterService.count()).thenReturn(13);
        when(deadLetterService.list(100)).thenReturn(List.of(letter));
        when(deadLetterService.list(5)).thenReturn(List.of());
        when(deadLetterService.replay(null)).thenReturn(12);
        when(deadLetterService.replay(filter)).thenReturn(1);
        when(deadLetterService.discard(filter)).thenReturn(1);

        assertEquals(13, subject.deadLetterCount());
        assertEquals(List.of(letter), subject.deadLetters(null));
        assertEquals(List.of(), subject.deadLetters(5));
        assertEquals(12, subject.replayDeadLetters(null));
        assertEquals(1, subject.replayDeadLetters(filter));
        assertEquals(1, subject.discardDeadLetters(filter));
    }
}

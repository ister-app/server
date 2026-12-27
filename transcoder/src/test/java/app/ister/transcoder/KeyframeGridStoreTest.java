package app.ister.transcoder;

import app.ister.core.entity.MediaFileKeyframeGridEntity;
import app.ister.core.repository.MediaFileKeyframeGridRepository;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyDouble;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class KeyframeGridStoreTest {

    @Mock private MediaFileKeyframeGridRepository repository;
    @Mock private org.springframework.transaction.PlatformTransactionManager transactionManager;
    @InjectMocks private KeyframeGridStore store;

    private final UUID id = UUID.randomUUID();

    private static MediaFileKeyframeGridEntity row(long fileSize, String cuts, double lastKeyframe, double lastPacketEnd) {
        MediaFileKeyframeGridEntity row = org.springframework.beans.BeanUtils.instantiateClass(MediaFileKeyframeGridEntity.class);
        ReflectionTestUtils.setField(row, "fileSize", fileSize);
        ReflectionTestUtils.setField(row, "cutCandidates", cuts);
        ReflectionTestUtils.setField(row, "lastKeyframe", lastKeyframe);
        ReflectionTestUtils.setField(row, "lastPacketEnd", lastPacketEnd);
        return row;
    }

    @Test
    void aStoredScanComesBackAsItWent() {
        // Times that are not round in binary: the grid must be the same to the last bit, or two
        // nodes would cut the same file in different places.
        List<Double> cuts = List.of(0.0, 2.002, 4.170833, 1234.567891);
        when(repository.findById(id)).thenReturn(Optional.of(
                row(42L, KeyframeGridStore.encode(cuts), 1234.567891, 1240.04)));

        FfprobeService.VideoTiming timing = store.load(id, 42L).orElseThrow();

        assertEquals(cuts, timing.cutCandidates());
        assertEquals(1234.567891, timing.lastKeyframe());
        assertEquals(1240.04, timing.lastPacketEnd());
    }

    @Test
    void aScanOfAFileThatWasReplacedIsNotUsed() {
        when(repository.findById(id)).thenReturn(Optional.of(row(42L, "0.0,2.0", 2.0, 4.0)));

        assertTrue(store.load(id, 43L).isEmpty());
    }

    @Test
    void aDatabaseThatFailsMeansNotStored() {
        when(repository.findById(id)).thenThrow(new IllegalStateException("connection refused"));
        doThrow(new IllegalStateException("connection refused"))
                .when(repository).upsert(any(), anyLong(), anyString(), anyDouble(), anyDouble());

        assertTrue(store.load(id, 42L).isEmpty());
        assertDoesNotThrow(() -> store.save(id, 42L, new FfprobeService.VideoTiming(List.of(0.0, 2.0), 2.0, 4.0)));
    }

    @Test
    void aScanIsStoredWithTheSizeOfTheFileItWasReadFrom() {
        store.save(id, 42L, new FfprobeService.VideoTiming(List.of(0.0, 2.5), 2.5, 5.0));

        verify(repository).upsert(id, 42L, "0.0,2.5", 2.5, 5.0);
    }

    @Test
    void aScanThatFoundNoKeyframesIsNotStored() {
        store.save(id, 42L, new FfprobeService.VideoTiming(List.of(), Double.NaN, Double.NaN));

        verify(repository, never()).upsert(any(), anyLong(), anyString(), anyDouble(), anyDouble());
    }
}

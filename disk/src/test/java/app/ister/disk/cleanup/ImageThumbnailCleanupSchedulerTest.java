package app.ister.disk.cleanup;

import app.ister.core.entity.ImageEntity;
import app.ister.core.repository.ImageRepository;
import app.ister.disk.ImageThumbnailCache;
import app.ister.disk.cleanup.ImageThumbnailCleanupService.CleanupResult;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Path;
import java.time.Duration;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.function.UnaryOperator;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatCode;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyBoolean;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class ImageThumbnailCleanupSchedulerTest {

    @Mock
    private ImageRepository imageRepository;
    @Mock
    private ImageThumbnailCleanupService cleanupService;

    private ImageThumbnailCleanupScheduler subject;

    @BeforeEach
    void setUp() {
        subject = new ImageThumbnailCleanupScheduler(imageRepository, cleanupService);
        ReflectionTestUtils.setField(subject, "tmpDir", "/var/tmp/ister");
        ReflectionTestUtils.setField(subject, "enabled", true);
        ReflectionTestUtils.setField(subject, "dryRun", true);
        ReflectionTestUtils.setField(subject, "maxIdle", Duration.ofDays(30));
    }

    @Test
    void aDisabledCleanupTouchesNothing() {
        ReflectionTestUtils.setField(subject, "enabled", false);

        subject.run();

        verifyNoInteractions(cleanupService, imageRepository);
    }

    @Test
    void sweepsTheThumbnailDirectoryUnderTheTmpDirWithTheConfiguredIdleWindow() throws IOException {
        when(cleanupService.clean(any(), any(), any(), anyBoolean())).thenReturn(new CleanupResult(0, 0, 0));

        subject.run();

        verify(cleanupService).clean(eq(Path.of("/var/tmp/ister", ImageThumbnailCache.THUMBNAIL_DIR)),
                eq(Duration.ofDays(30)), any(), eq(true));
    }

    @Test
    void theDryRunFlagIsPassedOnWhenSwitchedOff() throws IOException {
        ReflectionTestUtils.setField(subject, "dryRun", false);
        ReflectionTestUtils.setField(subject, "maxIdle", Duration.ofDays(7));
        when(cleanupService.clean(any(), any(), any(), anyBoolean())).thenReturn(new CleanupResult(3, 5L * 1024 * 1024, 2));

        subject.run();

        verify(cleanupService).clean(any(), eq(Duration.ofDays(7)), any(), eq(false));
    }

    @Test
    void whichThumbnailsStillHaveAnImageIsAskedOfTheDatabaseInOneQuery() throws IOException {
        UUID live = UUID.randomUUID();
        UUID deleted = UUID.randomUUID();
        ImageEntity liveImage = new ImageEntity();
        liveImage.setId(live);
        @SuppressWarnings("unchecked")
        ArgumentCaptor<UnaryOperator<Set<UUID>>> liveIds = ArgumentCaptor.forClass(UnaryOperator.class);
        when(cleanupService.clean(any(), any(), liveIds.capture(), anyBoolean())).thenReturn(new CleanupResult(1, 10, 1));
        when(imageRepository.findAllById(Set.of(live, deleted))).thenReturn(List.of(liveImage));
        subject.run();

        Set<UUID> stillThere = liveIds.getValue().apply(Set.of(live, deleted));

        assertThat(stillThere).containsExactly(live);
        verify(imageRepository).findAllById(Set.of(live, deleted));
    }

    @Test
    void aFailingSweepDoesNotEscapeTheScheduler() throws IOException {
        when(cleanupService.clean(any(), any(), any(), anyBoolean())).thenThrow(new IOException("disk unreadable"));

        assertThatCode(subject::run).doesNotThrowAnyException();
    }
}

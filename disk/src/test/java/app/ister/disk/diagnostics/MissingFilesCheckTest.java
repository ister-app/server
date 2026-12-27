package app.ister.disk.diagnostics;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MaintenanceRunService;
import app.ister.core.service.ScheduledJobClaimService;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.ObjectStat;
import app.ister.core.storage.ObjectStore;
import app.ister.core.storage.ObjectStoreRegistry;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.transaction.PlatformTransactionManager;

import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyBoolean;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.ArgumentMatchers.isNull;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

class MissingFilesCheckTest {

    private final DirectoryRepository directoryRepository = mock(DirectoryRepository.class);
    private final MediaFileRepository mediaFileRepository = mock(MediaFileRepository.class);
    private final ImageRepository imageRepository = mock(ImageRepository.class);
    private final OtherPathFileRepository otherPathFileRepository = mock(OtherPathFileRepository.class);
    private final FileAccess fileAccess = mock(FileAccess.class);
    private final ObjectStoreRegistry objectStoreRegistry = mock(ObjectStoreRegistry.class);
    private final LibraryWriteStoreResolver writeStoreResolver = mock(LibraryWriteStoreResolver.class);
    private final MaintenanceRunService maintenanceRunService = mock(MaintenanceRunService.class);
    private final ScheduledJobClaimService jobClaimService = mock(ScheduledJobClaimService.class);

    private final MissingFilesCheck check = new MissingFilesCheck(directoryRepository, mediaFileRepository,
            imageRepository, otherPathFileRepository, fileAccess, objectStoreRegistry, writeStoreResolver,
            maintenanceRunService, jobClaimService, mock(PlatformTransactionManager.class));

    private final UUID id = UUID.randomUUID();
    private final DirectoryEntity directory = mock(DirectoryEntity.class);

    @BeforeEach
    void setUp() {
        when(directory.getId()).thenReturn(id);
        when(directory.getName()).thenReturn("movies-disk");
        when(directory.getPath()).thenReturn("/mnt/movies");
        when(directory.getDirectoryType()).thenReturn(DirectoryType.LIBRARY);
        when(directoryRepository.findById(id)).thenReturn(Optional.of(directory));
        when(mediaFileRepository.findPathsByDirectoryEntityId(id)).thenReturn(List.of("/mnt/movies/A (2020)/A.mkv", "/mnt/movies/B (2021)/B.mkv"));
        when(imageRepository.findPathsByDirectoryEntityId(id)).thenReturn(List.of("/mnt/movies/A (2020)/cover.jpg"));
        when(otherPathFileRepository.findPathsByDirectoryEntityId(id)).thenReturn(List.of("/mnt/movies/B (2021)/B.nld.srt"));
    }

    @Test
    void rowsOfEveryKindWithoutAFileAreReportedAndNothingIsDeleted() throws Exception {
        when(fileAccess.isDirectory("/mnt/movies")).thenReturn(true);
        when(fileAccess.exists(eq(directory), anyString())).thenReturn(true);
        when(fileAccess.exists(directory, "/mnt/movies/B (2021)/B.mkv")).thenReturn(false);
        when(fileAccess.exists(directory, "/mnt/movies/B (2021)/B.nld.srt")).thenReturn(false);

        MissingFilesCheck.Result result = check.check(id).orElseThrow();

        assertEquals(4, result.checked());
        assertEquals(List.of("/mnt/movies/B (2021)/B.mkv", "/mnt/movies/B (2021)/B.nld.srt"), result.missing());
        assertNull(result.error());
        verify(maintenanceRunService).recordRun(MaintenanceRunEntity.MISSING_FILES, "movies-disk", true, 2, 0, 2,
                result.missing(), null);
        verify(fileAccess, never()).delete(any(), anyString());
    }

    @Test
    void anUnmountedDiskIsOneErrorNotEveryRowMissing() {
        when(fileAccess.isDirectory("/mnt/movies")).thenReturn(false);

        MissingFilesCheck.Result result = check.check(id).orElseThrow();

        assertTrue(result.missing().isEmpty());
        assertTrue(result.error().contains("/mnt/movies"), result.error());
        verify(fileAccess, never()).exists(any(), anyString());
        verify(maintenanceRunService).recordRun(MaintenanceRunEntity.MISSING_FILES, "movies-disk", true,
                0L, 0L, 0L, List.of(), result.error());
    }

    @Test
    void aBucketIsListedOnceAndComparedByKey() {
        when(directory.isS3()).thenReturn(true);
        when(directory.getS3Prefix()).thenReturn("films/");
        when(mediaFileRepository.findPathsByDirectoryEntityId(id))
                .thenReturn(List.of("s3://media/films/A (2020)/A.mkv", "s3://media/films/B (2021)/B.mkv"));
        when(imageRepository.findPathsByDirectoryEntityId(id)).thenReturn(List.of());
        when(otherPathFileRepository.findPathsByDirectoryEntityId(id)).thenReturn(List.of());
        ObjectStore store = mock(ObjectStore.class);
        when(objectStoreRegistry.forDirectory(directory)).thenReturn(store);
        when(store.list("films/")).thenReturn(Stream.of(new ObjectStat("films/A (2020)/A.mkv", 1, null, null, null)));

        MissingFilesCheck.Result result = check.check(id).orElseThrow();

        assertEquals(List.of("s3://media/films/B (2021)/B.mkv"), result.missing());
        verify(fileAccess, never()).exists(any(), anyString());
    }

    @Test
    void aStorageFailureIsRecordedAsTheRunsError() {
        when(fileAccess.isDirectory("/mnt/movies")).thenReturn(true);
        when(fileAccess.exists(eq(directory), anyString())).thenThrow(new IllegalStateException("I/O error"));

        MissingFilesCheck.Result result = check.check(id).orElseThrow();

        assertNotNull(result.error());
        assertTrue(result.missing().isEmpty(), "half a sweep is not a finding");
    }

    /**
     * The claim is an INSERT. Inside the read-only transaction the directories are read in,
     * PostgreSQL refuses it, and the scheduled run died there before it checked anything.
     */
    @Test
    void theClaimOfASharedBucketIsMadeOutsideTheReadOnlyTransaction() {
        java.util.concurrent.atomic.AtomicInteger open = new java.util.concurrent.atomic.AtomicInteger();
        PlatformTransactionManager counting = new PlatformTransactionManager() {
            @Override
            public org.springframework.transaction.TransactionStatus getTransaction(
                    org.springframework.transaction.TransactionDefinition definition) {
                open.incrementAndGet();
                return new org.springframework.transaction.support.SimpleTransactionStatus();
            }

            @Override
            public void commit(org.springframework.transaction.TransactionStatus status) {
                open.decrementAndGet();
            }

            @Override
            public void rollback(org.springframework.transaction.TransactionStatus status) {
                open.decrementAndGet();
            }
        };
        MissingFilesCheck scheduled = new MissingFilesCheck(directoryRepository, mediaFileRepository,
                imageRepository, otherPathFileRepository, fileAccess, objectStoreRegistry, writeStoreResolver,
                maintenanceRunService, jobClaimService, counting);
        DirectoryEntity bucket = mock(DirectoryEntity.class);
        when(bucket.isS3()).thenReturn(true);
        when(bucket.getName()).thenReturn("shared-bucket");
        when(directoryRepository.findByDirectoryType(DirectoryType.LIBRARY)).thenReturn(List.of(bucket));
        when(writeStoreResolver.canWrite(bucket)).thenReturn(true);
        List<Integer> openAtClaim = new java.util.ArrayList<>();
        when(jobClaimService.claim("missing-files:shared-bucket", MissingFilesCheck.CLAIM)).thenAnswer(_ -> {
            openAtClaim.add(open.get());
            return false;
        });

        scheduled.runScheduled();

        assertEquals(List.of(0), openAtClaim);
    }

    @Test
    void theScheduleTakesOnlyDirectoriesThisNodeHoldsAndClaimsASharedBucket() {
        DirectoryEntity foreign = mock(DirectoryEntity.class);
        DirectoryEntity bucket = mock(DirectoryEntity.class);
        when(bucket.isS3()).thenReturn(true);
        when(bucket.getName()).thenReturn("shared-bucket");
        when(directoryRepository.findByDirectoryType(DirectoryType.LIBRARY)).thenReturn(List.of(directory, foreign, bucket));
        when(writeStoreResolver.canWrite(directory)).thenReturn(true);
        when(writeStoreResolver.canWrite(bucket)).thenReturn(true);
        when(jobClaimService.claim("missing-files:shared-bucket", MissingFilesCheck.CLAIM)).thenReturn(false);
        when(fileAccess.isDirectory("/mnt/movies")).thenReturn(true);
        when(fileAccess.exists(eq(directory), anyString())).thenReturn(true);

        check.runScheduled();

        verify(maintenanceRunService).recordRun(eq(MaintenanceRunEntity.MISSING_FILES), eq("movies-disk"), anyBoolean(),
                eq(0L), anyLong(), eq(4L), eq(List.of()), isNull());
        verify(maintenanceRunService, never()).recordRun(anyString(), eq("shared-bucket"), anyBoolean(), anyLong(),
                anyLong(), anyLong(), any(), any());
    }

    @Test
    void aManualStartIsRefusedOnANodeWithoutTheStorage() {
        when(writeStoreResolver.canWrite(directory)).thenReturn(false);
        assertThrows(IllegalArgumentException.class, () -> check.start(id));

        UUID unknown = UUID.randomUUID();
        when(directoryRepository.findById(unknown)).thenReturn(Optional.empty());
        assertThrows(IllegalArgumentException.class, () -> check.start(unknown));
    }

    @Test
    void aLongDirectoryNameStillFitsTheClaimColumn() {
        when(directory.getName()).thenReturn("d".repeat(200));
        assertEquals(64, MissingFilesCheck.claimName(directory).length());
    }
}

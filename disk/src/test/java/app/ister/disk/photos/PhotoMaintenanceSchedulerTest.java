package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.eventdata.NewDirectoriesScanRequestedData;
import app.ister.core.eventdata.PhotoPlaceLookupData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.ScheduledJobClaimService;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.CacheStore;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStoreResolver;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.data.domain.Pageable;
import org.springframework.transaction.PlatformTransactionManager;

import java.io.IOException;
import java.time.Duration;
import java.time.Instant;
import java.util.Collections;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.inOrder;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoMaintenanceSchedulerTest {

    private final PhotoProperties properties = new PhotoProperties();
    @Mock
    private PhotoAssetRepository assetRepository;
    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private LibraryWriteStoreResolver storeResolver;
    @Mock
    private FileAccess fileAccess;
    @Mock
    private CacheDirectoryResolver cacheDirectoryResolver;
    @Mock
    private PhotoUploadService uploadService;
    @Mock
    private ScheduledJobClaimService jobClaimService;
    @Mock
    private MessageSender messageSender;
    @Mock
    private PlatformTransactionManager transactionManager;

    private PhotoMaintenanceScheduler subject;
    private DirectoryEntity mine;
    private DirectoryEntity theirs;

    @BeforeEach
    void setUp() {
        subject = new PhotoMaintenanceScheduler(properties, assetRepository, mediaFileRepository, directoryRepository,
                storeResolver, fileAccess, cacheDirectoryResolver, uploadService, jobClaimService, messageSender,
                transactionManager);
        mine = directory("photos-a");
        theirs = directory("photos-b");
    }

    private static DirectoryEntity directory(String name) {
        DirectoryEntity directory = DirectoryEntity.builder().name(name).path("/" + name).build();
        directory.setId(UUID.randomUUID());
        return directory;
    }

    private PhotoAssetEntity asset(DirectoryEntity directory, String fileName) {
        PhotoAssetEntity asset = PhotoAssetEntity.builder().directoryEntityId(directory.getId())
                .path(directory.getPath() + "/anna/" + fileName).fileName(fileName).build();
        asset.setId(UUID.randomUUID());
        return asset;
    }

    @Test
    void aServerWithoutPhotoLibrariesDoesNothing() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of());

        subject.run();

        verifyNoInteractions(assetRepository, uploadService, jobClaimService, messageSender, fileAccess);
    }

    @Test
    void runPurgesOnlyTheDirectoriesThisNodeCanWrite() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine, theirs));
        when(storeResolver.canWrite(mine)).thenReturn(true);
        when(storeResolver.canWrite(theirs)).thenReturn(false);
        properties.setTrashRetention(Duration.ofDays(7));
        ArgumentCaptor<Instant> cutoff = ArgumentCaptor.forClass(Instant.class);
        when(assetRepository.findPurgeable(eq(List.of(mine.getId())), cutoff.capture(), any(Pageable.class)))
                .thenReturn(List.of());
        Instant before = Instant.now();

        subject.run();

        assertThat(cutoff.getValue()).isBetween(before.minus(Duration.ofDays(7)), Instant.now().minus(Duration.ofDays(7)));
        verify(uploadService).expireIdle();
        // no scan interval, no geocoder: neither job is even claimed
        verifyNoInteractions(jobClaimService, messageSender);
    }

    @Test
    void aNodeThatCanWriteNothingDoesNotAskForPurgeablePhotos() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(theirs));
        when(storeResolver.canWrite(theirs)).thenReturn(false);

        subject.run();

        verifyNoInteractions(assetRepository);
        verify(uploadService).expireIdle();
    }

    @Test
    void aFailingPurgeDoesNotKeepTheOtherChoresFromRunning() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine));
        when(storeResolver.canWrite(mine)).thenReturn(true);
        when(assetRepository.findPurgeable(any(), any(), any())).thenThrow(new IllegalStateException("database away"));
        when(uploadService.expireIdle()).thenThrow(new IllegalStateException("still away"));
        properties.setScanInterval(Duration.ofHours(6));
        when(jobClaimService.claim("photo-rescan", Duration.ofHours(6))).thenReturn(true);

        subject.run();

        verify(uploadService).expireIdle();
        verify(messageSender).sendNewDirectoriesScanRequested(any(), eq("photos-a"));
    }

    @Test
    void purgeDeletesTheFileItsPreviewAndItsRows() throws IOException {
        PhotoAssetEntity trashed = asset(mine, "a.jpg");
        DirectoryEntity cache = directory("cache");
        trashed.setPreviewPath("/cache/photos/ab/a.jpg");
        trashed.setPreviewDirectoryEntityId(cache.getId());
        CacheStore cacheStore = mock(CacheStore.class);
        MediaFileEntity mediaFile = new MediaFileEntity();
        when(assetRepository.findPurgeable(eq(List.of(mine.getId())), any(), any())).thenReturn(List.of(trashed));
        when(assetRepository.findByLiveParentId(trashed.getId())).thenReturn(List.of());
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));
        when(cacheDirectoryResolver.storeFor(cache)).thenReturn(cacheStore);
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(List.of(trashed.getId()))).thenReturn(List.of(mediaFile));

        subject.purge(List.of(mine));

        var order = inOrder(fileAccess, assetRepository);
        order.verify(fileAccess).delete(mine, trashed.getPath());
        order.verify(assetRepository).deleteById(trashed.getId());
        verify(cacheStore).delete("/cache/photos/ab/a.jpg");
        verify(mediaFileRepository).deleteAll(List.of(mediaFile));
        // one batch, less than full: no second query
        verify(assetRepository).findPurgeable(any(), any(), any());
    }

    @Test
    void purgeTakesTheClipOfALivePhotoAlong() throws IOException {
        PhotoAssetEntity still = asset(mine, "IMG_1.heic");
        PhotoAssetEntity clip = asset(mine, "IMG_1.mov");
        when(assetRepository.findPurgeable(any(), any(), any())).thenReturn(List.of(still));
        when(assetRepository.findByLiveParentId(still.getId())).thenReturn(List.of(clip));
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(any())).thenReturn(List.of());

        subject.purge(List.of(mine));

        verify(fileAccess).delete(mine, clip.getPath());
        verify(fileAccess).delete(mine, still.getPath());
        verify(assetRepository).deleteById(clip.getId());
        verify(assetRepository).deleteById(still.getId());
        // neither has a preview: the cache is not touched
        verifyNoInteractions(cacheDirectoryResolver);
    }

    @Test
    void aFileThatWillNotDeleteKeepsItsRowForTheNextRun() throws IOException {
        PhotoAssetEntity stuck = asset(mine, "stuck.jpg");
        PhotoAssetEntity fine = asset(mine, "fine.jpg");
        when(assetRepository.findPurgeable(any(), any(), any())).thenReturn(List.of(stuck, fine));
        when(assetRepository.findByLiveParentId(any())).thenReturn(List.of());
        when(fileAccess.delete(mine, stuck.getPath())).thenThrow(new IOException("read-only file system"));
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(any())).thenReturn(List.of());

        subject.purge(List.of(mine));

        verify(assetRepository, never()).deleteById(stuck.getId());
        verify(assetRepository).deleteById(fine.getId());
    }

    @Test
    void aPreviewThatCannotBeRemovedDoesNotKeepThePhoto() throws IOException {
        PhotoAssetEntity trashed = asset(mine, "a.jpg");
        DirectoryEntity cache = directory("cache");
        trashed.setPreviewPath("/cache/photos/ab/a.jpg");
        trashed.setPreviewDirectoryEntityId(cache.getId());
        CacheStore cacheStore = mock(CacheStore.class);
        when(assetRepository.findPurgeable(any(), any(), any())).thenReturn(List.of(trashed));
        when(assetRepository.findByLiveParentId(trashed.getId())).thenReturn(List.of());
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));
        when(cacheDirectoryResolver.storeFor(cache)).thenReturn(cacheStore);
        when(cacheStore.delete(any())).thenThrow(new IOException("bucket unreachable"));
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(any())).thenReturn(List.of());

        subject.purge(List.of(mine));

        verify(assetRepository).deleteById(trashed.getId());
    }

    @Test
    void purgeGoesOnInBatchesUntilNothingIsDue() {
        List<PhotoAssetEntity> fullBatch = Collections.nCopies(200, asset(mine, "a.jpg"));
        when(assetRepository.findPurgeable(any(), any(), any()))
                .thenReturn(fullBatch, List.of(asset(mine, "last.jpg")));
        when(assetRepository.findByLiveParentId(any())).thenReturn(List.of());
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(any())).thenReturn(List.of());

        subject.purge(List.of(mine));

        verify(assetRepository, times(2)).findPurgeable(any(), any(), any());
        verify(assetRepository, times(201)).deleteById(any());
    }

    @Test
    void purgeStopsWhenAFullBatchGetsNowhere() throws IOException {
        List<PhotoAssetEntity> fullBatch = Collections.nCopies(200, asset(mine, "stuck.jpg"));
        when(assetRepository.findPurgeable(any(), any(), any())).thenReturn(fullBatch);
        when(assetRepository.findByLiveParentId(any())).thenReturn(List.of());
        when(fileAccess.delete(any(), any())).thenThrow(new IOException("read-only file system"));

        subject.purge(List.of(mine));

        // not fifty rounds over the same undeletable files
        verify(assetRepository).findPurgeable(any(), any(), any());
        verify(assetRepository, never()).deleteById(any());
    }

    @Test
    void theRescanIsQueuedForEveryPhotoDirectoryOnceClaimed() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine, theirs));
        properties.setScanInterval(Duration.ofHours(6));
        when(jobClaimService.claim("photo-rescan", Duration.ofHours(6))).thenReturn(true);

        subject.run();
        // a minute has not passed: the second run does not even ask for the claim
        subject.run();

        verify(jobClaimService).claim("photo-rescan", Duration.ofHours(6));
        ArgumentCaptor<NewDirectoriesScanRequestedData> event = ArgumentCaptor.forClass(NewDirectoriesScanRequestedData.class);
        verify(messageSender).sendNewDirectoriesScanRequested(event.capture(), eq("photos-a"));
        assertThat(event.getValue().getEventType()).isEqualTo(EventType.NEW_DIRECTORIES_SCAN_REQUEST);
        assertThat(event.getValue().getDirectoryEntityUUID()).isEqualTo(mine.getId());
        // also the directory another node owns: the scan event is routed to that node's queue
        verify(messageSender).sendNewDirectoriesScanRequested(any(), eq("photos-b"));
    }

    @Test
    void theRescanIsSkippedWhenAnotherNodeClaimedIt() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine));
        properties.setScanInterval(Duration.ofHours(6));
        when(jobClaimService.claim("photo-rescan", Duration.ofHours(6))).thenReturn(false);

        subject.run();

        verifyNoInteractions(messageSender);
    }

    @Test
    void photosWithoutAPlaceAreQueuedOnceADayWhenAGeocoderIsConfigured() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine));
        properties.getGeocoder().setUrl("http://photon/api");
        when(jobClaimService.claim("photo-place-backfill", Duration.ofHours(24))).thenReturn(true);
        UUID first = UUID.randomUUID();
        UUID second = UUID.randomUUID();
        when(assetRepository.findIdsWithoutPlaceLookup(any())).thenReturn(List.of(first, second));

        subject.run();

        ArgumentCaptor<PhotoPlaceLookupData> lookups = ArgumentCaptor.forClass(PhotoPlaceLookupData.class);
        verify(messageSender, times(2)).sendPhotoPlaceLookup(lookups.capture());
        assertThat(lookups.getAllValues()).extracting(PhotoPlaceLookupData::getPhotoAssetEntityUUID)
                .containsExactly(first, second);
        assertThat(lookups.getAllValues()).extracting(PhotoPlaceLookupData::getEventType)
                .containsOnly(EventType.PHOTO_PLACE_LOOKUP);
    }

    @Test
    void thePlaceBackfillIsLeftToTheNodeThatClaimedIt() {
        when(directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO)).thenReturn(List.of(mine));
        properties.getGeocoder().setUrl("http://photon/api");
        when(jobClaimService.claim("photo-place-backfill", Duration.ofHours(24))).thenReturn(false);

        subject.run();

        verify(assetRepository, never()).findIdsWithoutPlaceLookup(any());
        verifyNoInteractions(messageSender);
    }
}

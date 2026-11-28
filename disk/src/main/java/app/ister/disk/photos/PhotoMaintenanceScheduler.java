package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.eventdata.NewDirectoriesScanRequestedData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.ScheduledJobClaimService;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStoreResolver;
import lombok.extern.slf4j.Slf4j;
import org.springframework.data.domain.PageRequest;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.stereotype.Component;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.time.Duration;
import java.time.Instant;
import java.util.List;
import java.util.UUID;

/**
 * The background chores of photo libraries:
 * <ul>
 *   <li><b>Purge</b> — the only place a photo's file is ever deleted. A trashed photo is just a
 *       marked row; this run removes the file once the retention is over or the user emptied the
 *       trash. It runs on every node, each for the directories it can write (a LOCAL file can only
 *       be removed where it lives).</li>
 *   <li><b>Upload cleanup</b> — uploads nobody is sending bytes to any more.</li>
 *   <li><b>Rescan</b> — optional ({@code app.ister.photos.scan-interval}): picks up photos that
 *       were copied into the library outside Ister. Claimed once per cluster.</li>
 * </ul>
 */
@Slf4j
@Component
public class PhotoMaintenanceScheduler {

    private static final int PURGE_BATCH = 200;

    private final PhotoProperties properties;
    private final PhotoAssetRepository assetRepository;
    private final MediaFileRepository mediaFileRepository;
    private final DirectoryRepository directoryRepository;
    private final LibraryWriteStoreResolver storeResolver;
    private final FileAccess fileAccess;
    private final CacheDirectoryResolver cacheDirectoryResolver;
    private final PhotoUploadService uploadService;
    private final ScheduledJobClaimService jobClaimService;
    private final MessageSender messageSender;
    private final TransactionTemplate tx;

    private Instant lastScanCheck = Instant.EPOCH;

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public PhotoMaintenanceScheduler(PhotoProperties properties, PhotoAssetRepository assetRepository,
                                     MediaFileRepository mediaFileRepository, DirectoryRepository directoryRepository,
                                     LibraryWriteStoreResolver storeResolver, FileAccess fileAccess,
                                     CacheDirectoryResolver cacheDirectoryResolver, PhotoUploadService uploadService,
                                     ScheduledJobClaimService jobClaimService, MessageSender messageSender,
                                     PlatformTransactionManager transactionManager) {
        this.properties = properties;
        this.assetRepository = assetRepository;
        this.mediaFileRepository = mediaFileRepository;
        this.directoryRepository = directoryRepository;
        this.storeResolver = storeResolver;
        this.fileAccess = fileAccess;
        this.cacheDirectoryResolver = cacheDirectoryResolver;
        this.uploadService = uploadService;
        this.jobClaimService = jobClaimService;
        this.messageSender = messageSender;
        this.tx = new TransactionTemplate(transactionManager);
    }

    @Scheduled(fixedDelayString = "${app.ister.photos.purge-interval:PT10M}", initialDelayString = "PT2M")
    public void run() {
        List<DirectoryEntity> directories = tx.execute(_ ->
                directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO));
        if (directories == null || directories.isEmpty()) {
            return;
        }
        try {
            purge(directories.stream().filter(storeResolver::canWrite).toList());
        } catch (RuntimeException e) {
            log.warn("Photo trash purge failed: {}", e.getMessage());
        }
        try {
            int expired = uploadService.expireIdle();
            if (expired > 0) {
                log.info("Dropped {} idle photo upload(s)", expired);
            }
        } catch (RuntimeException e) {
            log.warn("Photo upload cleanup failed: {}", e.getMessage());
        }
        rescanIfDue(directories);
        backfillPlaces();
    }

    /**
     * Photos with coordinates the geocoder never answered for: it was configured after they were
     * scanned, or it was down. Once a day, claimed once per cluster.
     */
    private void backfillPlaces() {
        if (!properties.getGeocoder().enabled() || !jobClaimService.claim("photo-place-backfill", Duration.ofHours(24))) {
            return;
        }
        List<UUID> ids = assetRepository.findIdsWithoutPlaceLookup(PageRequest.of(0, 20_000));
        ids.forEach(id -> messageSender.sendPhotoPlaceLookup(app.ister.core.eventdata.PhotoPlaceLookupData.builder()
                .eventType(EventType.PHOTO_PLACE_LOOKUP).photoAssetEntityUUID(id).build()));
        if (!ids.isEmpty()) {
            log.info("Queued {} photo(s) for a place lookup", ids.size());
        }
    }

    void purge(List<DirectoryEntity> writable) {
        if (writable.isEmpty()) {
            return;
        }
        List<UUID> directoryIds = writable.stream().map(DirectoryEntity::getId).toList();
        Instant cutoff = Instant.now().minus(properties.getTrashRetention());
        int purged = 0;
        // Batches until nothing is due; a file that will not delete stays for the next run, and
        // the batch size bounds how often this loop can go round on it.
        for (int round = 0; round < 50; round++) {
            List<PhotoAssetEntity> due = assetRepository.findPurgeable(directoryIds, cutoff, PageRequest.of(0, PURGE_BATCH));
            int before = purged;
            for (PhotoAssetEntity asset : due) {
                DirectoryEntity directory = writable.stream()
                        .filter(d -> d.getId().equals(asset.getDirectoryEntityId())).findFirst().orElseThrow();
                if (purgeOne(directory, asset)) {
                    purged++;
                }
            }
            if (due.size() < PURGE_BATCH || purged == before) {
                break;
            }
        }
        if (purged > 0) {
            log.info("Purged {} photo(s) from the trash", purged);
        }
    }

    /** Deletes the file, its live-photo clip, the preview and the rows. False when a file would not go. */
    private boolean purgeOne(DirectoryEntity directory, PhotoAssetEntity asset) {
        List<PhotoAssetEntity> clips = assetRepository.findByLiveParentId(asset.getId());
        try {
            for (PhotoAssetEntity clip : clips) {
                fileAccess.delete(directory, clip.getPath());
                deletePreview(clip);
            }
            fileAccess.delete(directory, asset.getPath());
            deletePreview(asset);
        } catch (IOException | RuntimeException e) {
            log.warn("Cannot delete trashed photo {}: {}", asset.getPath(), e.getMessage());
            return false;
        }
        tx.executeWithoutResult(_ -> {
            for (PhotoAssetEntity clip : clips) {
                deleteRows(clip);
            }
            deleteRows(asset);
        });
        return true;
    }

    private void deleteRows(PhotoAssetEntity asset) {
        List<MediaFileEntity> mediaFiles = mediaFileRepository.findByPhotoAssetEntityIdIn(List.of(asset.getId()));
        mediaFileRepository.deleteAll(mediaFiles);
        assetRepository.deleteById(asset.getId());
    }

    private void deletePreview(PhotoAssetEntity asset) {
        if (asset.getPreviewPath() == null || asset.getPreviewDirectoryEntityId() == null) {
            return;
        }
        try {
            directoryRepository.findById(asset.getPreviewDirectoryEntityId())
                    .ifPresent(cache -> {
                        try {
                            cacheDirectoryResolver.storeFor(cache).delete(asset.getPreviewPath());
                        } catch (IOException e) {
                            log.debug("Cannot delete preview {}: {}", asset.getPreviewPath(), e.getMessage());
                        }
                    });
        } catch (RuntimeException e) {
            // The cache cleanup takes an unreferenced preview anyway.
            log.debug("Cannot delete preview {}: {}", asset.getPreviewPath(), e.getMessage());
        }
    }

    private void rescanIfDue(List<DirectoryEntity> directories) {
        Duration interval = properties.getScanInterval();
        if (interval == null || interval.isZero() || interval.isNegative()) {
            return;
        }
        // The claim is a database write; asking once a minute at most is plenty for an interval of hours.
        if (lastScanCheck.plus(Duration.ofMinutes(1)).isAfter(Instant.now())) {
            return;
        }
        lastScanCheck = Instant.now();
        if (!jobClaimService.claim("photo-rescan", interval)) {
            return;
        }
        for (DirectoryEntity directory : directories) {
            messageSender.sendNewDirectoriesScanRequested(NewDirectoriesScanRequestedData.builder()
                    .eventType(EventType.NEW_DIRECTORIES_SCAN_REQUEST)
                    .directoryEntityUUID(directory.getId())
                    .build(), directory.getName());
        }
        log.info("Queued the periodic rescan of {} photo director(y/ies)", directories.size());
    }
}

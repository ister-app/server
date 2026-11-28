package app.ister.disk.photos;

import app.ister.core.EventHandlingException;
import app.ister.core.Handle;
import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.PhotoKind;
import app.ister.core.eventdata.PhotoFileFoundData;
import app.ister.core.eventdata.PhotoPlaceLookupData;
import app.ister.core.photos.PhotoPaths;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.status.ActivityContext;
import app.ister.core.status.ActivitySubjects;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.CacheStore;
import app.ister.core.storage.LocalCopy;
import app.ister.core.utils.AfterCommitPublisher;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

/**
 * Reads a photo or video the scanner registered: its content hash, what it says about itself
 * (exiftool), and the preview every thumbnail is cut from. Then the two halves of a live photo
 * are joined, and a photo with coordinates is queued for its place name.
 *
 * <p>Like the media-file handler this runs outside a transaction — hashing and decoding a 60 MB
 * RAW file takes seconds — and persists the result in one short one.
 *
 * <p>A file that cannot be decoded still ends up {@code processed} (without a preview): it is a
 * fact about the file, and retrying it on every rescan would never end. Only a tool that cannot be
 * started at all fails the event, because that is the installation's fault and worth a dead letter.
 */
@Slf4j
@Service
public class HandlePhotoFileFound implements Handle<PhotoFileFoundData> {

    /** A clip that pairs with a same-named still by name alone must be this short to be a live photo. */
    static final long LIVE_CLIP_MAX_MS = 10_000;

    private final DirectoryRepository directoryRepository;
    private final PhotoAssetRepository photoAssetRepository;
    private final ExifToolReader exifToolReader;
    private final PhotoPreviewService previewService;
    private final LocalCopy localCopy;
    private final CacheDirectoryResolver cacheDirectoryResolver;
    private final MessageSender messageSender;
    private final PhotoProperties properties;
    private final TransactionTemplate transactionTemplate;

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public HandlePhotoFileFound(DirectoryRepository directoryRepository, PhotoAssetRepository photoAssetRepository,
                                ExifToolReader exifToolReader, PhotoPreviewService previewService, LocalCopy localCopy,
                                CacheDirectoryResolver cacheDirectoryResolver, MessageSender messageSender,
                                PhotoProperties properties, PlatformTransactionManager transactionManager) {
        this.directoryRepository = directoryRepository;
        this.photoAssetRepository = photoAssetRepository;
        this.exifToolReader = exifToolReader;
        this.previewService = previewService;
        this.localCopy = localCopy;
        this.cacheDirectoryResolver = cacheDirectoryResolver;
        this.messageSender = messageSender;
        this.properties = properties;
        this.transactionTemplate = new TransactionTemplate(transactionManager);
    }

    @Override
    public EventType handles() {
        return EventType.PHOTO_FILE_FOUND;
    }

    @RabbitListener(queues = "#{@diskQueueNamingConfig.getPhotoFileFoundQueues()}")
    @Override
    public void listener(PhotoFileFoundData photoFileFoundData) {
        Handle.super.listener(photoFileFoundData);
    }

    /** What reading the file produced; nothing here has touched the database yet. */
    record Result(String sha256, PhotoMetadata metadata, String previewPath, UUID previewDirectoryId, String blurHash) {
    }

    @Override
    public void handle(PhotoFileFoundData data) {
        Optional<DirectoryEntity> directory = transactionTemplate.execute(_ ->
                directoryRepository.findById(data.getDirectoryEntityUUID()));
        Optional<PhotoAssetEntity> asset = photoAssetRepository.findById(data.getPhotoAssetEntityUUID());
        if (directory == null || directory.isEmpty() || asset.isEmpty()) {
            log.debug("PhotoFileFound: asset or directory gone for {}, skipping", data.getPath());
            return;
        }
        ActivityContext.report(ActivitySubjects.describe(directory.get())
                .withTitle(ActivitySubjects.fileName(data.getPath())));
        Result result = read(directory.get(), asset.get());
        transactionTemplate.executeWithoutResult(_ -> persist(asset.get().getId(), result));
    }

    private Result read(DirectoryEntity directory, PhotoAssetEntity asset) {
        try (LocalCopy.Handle local = localCopy.of(directory, asset.getPath())) {
            Path file = local.path();
            ActivityContext.step("metadata");
            PhotoMetadata metadata = exifToolReader.read(file);
            ActivityContext.step("hash");
            String sha256 = sha256(file);
            ActivityContext.step("preview");
            Path preview = preview(asset, file, metadata);
            if (preview == null) {
                return new Result(sha256, metadata, null, null, null);
            }
            try {
                String blurHash = previewService.blurHash(preview);
                CacheStore store = cacheDirectoryResolver.store();
                String id = asset.getId().toString();
                String stored = store.write("photos/" + id.substring(0, 2) + "/" + id + ".jpg", preview, "image/jpeg");
                return new Result(sha256, metadata, stored, store.directory().getId(), blurHash);
            } finally {
                PhotoPreviewService.deleteQuietly(preview);
            }
        } catch (java.nio.file.NoSuchFileException e) {
            // Deleted between the scan and now; the next scan sweeps the row.
            log.info("Photo {} is gone, leaving it to the next scan", asset.getPath());
            return null;
        } catch (IOException e) {
            throw new EventHandlingException("Cannot read photo " + asset.getPath(), e);
        }
    }

    /** The preview temp file, or {@code null} when the file cannot be decoded. */
    private Path preview(PhotoAssetEntity asset, Path file, PhotoMetadata metadata) throws IOException {
        try {
            if (asset.getKind() == PhotoKind.VIDEO) {
                long duration = metadata.durationMs() == null ? 0 : metadata.durationMs();
                // Not the very first frame (often black or mid-fade), but never past a short clip's end.
                return previewService.previewOfVideo(file.toString(), Math.min(1_000, duration / 2));
            }
            return previewService.previewOfImage(file);
        } catch (IOException e) {
            if (toolMissing(e)) {
                throw e;
            }
            log.warn("No preview for {}: {}", asset.getPath(), e.getMessage());
            return null;
        }
    }

    /** "Cannot run program": the binary is not installed — the one failure worth failing the event for. */
    private static boolean toolMissing(IOException e) {
        return e.getMessage() != null && e.getMessage().startsWith("Cannot run program");
    }

    void persist(UUID assetId, Result result) {
        if (result == null) {
            return;
        }
        PhotoAssetEntity asset = photoAssetRepository.findById(assetId).orElse(null);
        if (asset == null) {
            return;
        }
        PhotoMetadata m = result.metadata();
        asset.setSha256(result.sha256());
        if (m.takenAt() != null) {
            asset.setTakenAt(m.takenAt());
            asset.setTakenAtOffsetMinutes(m.offsetMinutes());
        }
        asset.setWidth(m.width());
        asset.setHeight(m.height());
        asset.setDurationMs(m.durationMs());
        asset.setMake(m.make());
        asset.setModel(m.model());
        asset.setLens(m.lens());
        asset.setFNumber(m.fNumber());
        asset.setExposureTime(m.exposureTime());
        asset.setIso(m.iso());
        asset.setFocalLength(m.focalLength());
        asset.setLatitude(m.latitude());
        asset.setLongitude(m.longitude());
        asset.setAltitude(m.altitude());
        asset.setContentIdentifier(m.contentIdentifier());
        asset.setPreviewPath(result.previewPath());
        asset.setPreviewDirectoryEntityId(result.previewDirectoryId());
        asset.setBlurHash(result.blurHash());
        if (asset.getKind() != PhotoKind.VIDEO && m.motionLength() != null && m.motionLength() < asset.getSize()) {
            asset.setKind(PhotoKind.LIVE);
            asset.setMotionOffset(asset.getSize() - m.motionLength());
            asset.setMotionLength(m.motionLength());
        }
        asset.setProcessed(true);
        photoAssetRepository.save(asset);
        pairLivePhoto(asset);
        if (asset.getLatitude() != null && asset.getPhotoPlaceEntityId() == null && properties.getGeocoder().enabled()) {
            PhotoPlaceLookupData lookup = PhotoPlaceLookupData.builder()
                    .eventType(EventType.PHOTO_PLACE_LOOKUP)
                    .photoAssetEntityUUID(asset.getId()).build();
            AfterCommitPublisher.publishAfterCommit(() -> messageSender.sendPhotoPlaceLookup(lookup));
        }
    }

    /**
     * An Apple live photo is two files: the still and a short clip, sharing a content identifier
     * and (on every export path we have seen) a base name. Whichever half is read last finds the
     * other one, so the order they are scanned in does not matter. The clip then hangs under the
     * still ({@code liveParentId}) and no longer shows as a video of its own.
     */
    private void pairLivePhoto(PhotoAssetEntity asset) {
        if (asset.getKind() == PhotoKind.VIDEO) {
            if (asset.getLiveParentId() != null) {
                return;
            }
            partners(asset).stream()
                    .filter(other -> other.getKind() != PhotoKind.VIDEO && other.getMotionLength() == null)
                    .filter(still -> matches(still, asset))
                    .findFirst()
                    .ifPresent(still -> join(still, asset));
        } else if (asset.getMotionLength() == null) {
            partners(asset).stream()
                    .filter(other -> other.getKind() == PhotoKind.VIDEO && other.getLiveParentId() == null && other.isProcessed())
                    .filter(clip -> matches(asset, clip))
                    .findFirst()
                    .ifPresent(clip -> join(asset, clip));
        }
    }

    private List<PhotoAssetEntity> partners(PhotoAssetEntity asset) {
        String prefix = PhotoPaths.baseNameOf(asset.getFileName())
                .replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_") + ".%";
        List<PhotoAssetEntity> sameName = photoAssetRepository.findSiblingsByBaseName(
                asset.getDirectoryEntityId(), asset.getFolder(), prefix);
        List<PhotoAssetEntity> sameId = asset.getContentIdentifier() == null ? List.of()
                : photoAssetRepository.findByPhotoRootEntityIdAndContentIdentifier(
                        asset.getPhotoRootEntityId(), asset.getContentIdentifier());
        return java.util.stream.Stream.concat(sameId.stream(), sameName.stream())
                .filter(other -> !other.getId().equals(asset.getId()))
                .distinct()
                .toList();
    }

    private static boolean matches(PhotoAssetEntity still, PhotoAssetEntity clip) {
        if (still.getContentIdentifier() != null && still.getContentIdentifier().equals(clip.getContentIdentifier())) {
            return true;
        }
        // By name alone only for a clip short enough to be one: IMG_1.JPG next to a 3-minute
        // IMG_1.MOV is a photo and a video that happen to share a number.
        return clip.getContentIdentifier() == null
                && clip.getDurationMs() != null && clip.getDurationMs() <= LIVE_CLIP_MAX_MS
                && PhotoPaths.baseNameOf(still.getFileName()).equals(PhotoPaths.baseNameOf(clip.getFileName()));
    }

    private void join(PhotoAssetEntity still, PhotoAssetEntity clip) {
        still.setKind(PhotoKind.LIVE);
        clip.setLiveParentId(still.getId());
        photoAssetRepository.save(still);
        photoAssetRepository.save(clip);
    }

    static String sha256(Path file) throws IOException {
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream in = new DigestInputStream(Files.newInputStream(file), digest)) {
                in.transferTo(java.io.OutputStream.nullOutputStream());
            }
            return HexFormat.of().formatHex(digest.digest());
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }
}

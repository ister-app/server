package app.ister.disk.scanner.scanners;

import app.ister.core.entity.BaseEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.PhotoKind;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.eventdata.PhotoFileFoundData;
import app.ister.core.photos.PhotoPaths;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.ObjectStat;
import app.ister.core.utils.AfterCommitPublisher;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;
import org.springframework.transaction.annotation.Propagation;
import org.springframework.transaction.annotation.Transactional;

import java.io.IOException;
import java.time.Instant;
import java.time.LocalDateTime;
import java.time.ZoneId;
import java.util.Optional;
import java.util.UUID;

/**
 * Registers the photos and videos of a PHOTO library. Every folder is scanned and what a file is
 * follows from its extension alone; the first folder level becomes the {@link PhotoRootEntity}
 * that decides who the photos belong to (created unassigned — an admin hands it to a user).
 *
 * <p>The row is created from the path and the file attributes only, with the file-name date or
 * the modification time as a provisional shot date. Reading the file (EXIF, hash, preview) is
 * {@code PHOTO_FILE_FOUND}; a video additionally gets a media file row and the regular
 * {@code MEDIA_FILE_FOUND} analysis, which is all the HLS pipeline needs to stream it.
 */
@Component
@Slf4j
@Transactional(propagation = Propagation.REQUIRES_NEW)
@RequiredArgsConstructor
public class PhotoScanner implements Scanner {
    private final PhotoRootRepository photoRootRepository;
    private final PhotoAssetRepository photoAssetRepository;
    private final PhotoAlbumAssetRepository photoAlbumAssetRepository;
    private final MediaFileRepository mediaFileRepository;
    private final MessageSender messageSender;
    private final FileAccess fileAccess;

    @Override
    public boolean analyzable(String path, boolean isRegularFile, long size) {
        return isRegularFile && size > 0 && PhotoPaths.kindOf(path).isPresent();
    }

    public boolean analyzable(String path, boolean isRegularFile, DirectoryEntity directoryEntity) {
        return isRegularFile
                && directoryEntity.getLibraryEntity() != null
                && directoryEntity.getLibraryEntity().getLibraryType() == LibraryType.PHOTO
                && PhotoPaths.kindOf(path).isPresent();
    }

    @Override
    public Optional<BaseEntity> analyze(DirectoryEntity directoryEntity, String path, boolean isRegularFile, long size) {
        return Optional.ofNullable(register(directoryEntity, path, size, null));
    }

    /**
     * Registers one file and queues its processing; also the entry point of a finished upload,
     * which knows who sent the file. Idempotent: a known, fully read file is left alone, a known
     * file that was never read is queued again.
     *
     * @return the asset, or {@code null} when the path is not a photo library file
     */
    @SuppressWarnings("java:S3252") // Lombok @SuperBuilder declares builder() on the subclass itself
    public PhotoAssetEntity register(DirectoryEntity directoryEntity, String path, long size, UUID uploadedByUserId) {
        Optional<PhotoKind> kind = PhotoPaths.kindOf(path);
        if (kind.isEmpty()) {
            return null;
        }
        Optional<PhotoAssetEntity> existing = photoAssetRepository.findByDirectoryEntityIdAndPath(directoryEntity.getId(), path);
        if (existing.isPresent()) {
            if (!existing.get().isProcessed()) {
                publish(directoryEntity, existing.get(), kind.get());
            }
            return existing.get();
        }
        String relative = PhotoPaths.relative(directoryEntity.getPath(), path);
        PhotoRootEntity root = rootFor(directoryEntity, PhotoPaths.rootNameOf(relative));
        Instant modified = lastModified(directoryEntity, path);
        PhotoAssetEntity asset = photoAssetRepository.save(PhotoAssetEntity.builder()
                .directoryEntityId(directoryEntity.getId())
                .path(path)
                .fileLastModifiedTime(modified)
                .photoRootEntityId(root.getId())
                .folder(PhotoPaths.folderOf(relative))
                .fileName(PhotoPaths.fileNameOf(path))
                .kind(kind.get())
                .size(size)
                .mimeType(PhotoPaths.mimeTypeOf(path))
                .takenAt(PhotoPaths.takenAtFromFileName(path)
                        .orElseGet(() -> LocalDateTime.ofInstant(modified, ZoneId.systemDefault())))
                .uploadedByUserEntityId(uploadedByUserId)
                .build());
        if (root.getPhotoAlbumEntityId() != null) {
            // A file in an album's folder is in that album, however it got there.
            photoAlbumAssetRepository.insertIfAbsent(root.getPhotoAlbumEntityId(), asset.getId(), uploadedByUserId);
        }
        if (kind.get() == PhotoKind.VIDEO
                && mediaFileRepository.findByDirectoryEntityAndPath(directoryEntity, path).isEmpty()) {
            mediaFileRepository.save(MediaFileEntity.builder()
                    .directoryEntityId(directoryEntity.getId())
                    .photoAssetEntityId(asset.getId())
                    .path(path)
                    .size(size)
                    .build());
        }
        publish(directoryEntity, asset, kind.get());
        return asset;
    }

    /** The root row of a folder, created unassigned when the scan meets the folder for the first time. */
    public PhotoRootEntity rootFor(DirectoryEntity directoryEntity, String rootName) {
        Optional<PhotoRootEntity> root = photoRootRepository.findByDirectoryEntityIdAndName(directoryEntity.getId(), rootName);
        if (root.isPresent()) {
            return root.get();
        }
        photoRootRepository.insertIfAbsent(directoryEntity.getId(), rootName);
        return photoRootRepository.findByDirectoryEntityIdAndName(directoryEntity.getId(), rootName).orElseThrow();
    }

    private Instant lastModified(DirectoryEntity directoryEntity, String path) {
        try {
            return fileAccess.stat(directoryEntity, path).map(ObjectStat::lastModified).orElseGet(Instant::now);
        } catch (IOException e) {
            log.debug("Cannot stat {}: {}", path, e.getMessage());
            return Instant.now();
        }
    }

    private void publish(DirectoryEntity directoryEntity, PhotoAssetEntity asset, PhotoKind kind) {
        String directoryName = directoryEntity.getName();
        UUID directoryId = directoryEntity.getId();
        UUID assetId = asset.getId();
        String path = asset.getPath();
        AfterCommitPublisher.publishAfterCommit(() -> {
            if (kind == PhotoKind.VIDEO) {
                messageSender.sendMediaFileFound(MediaFileFoundData.builder()
                        .eventType(EventType.MEDIA_FILE_FOUND)
                        .directoryEntityUUID(directoryId)
                        .path(path).build(), directoryName);
            }
            messageSender.sendPhotoFileFound(PhotoFileFoundData.builder()
                    .eventType(EventType.PHOTO_FILE_FOUND)
                    .directoryEntityUUID(directoryId)
                    .photoAssetEntityUUID(assetId)
                    .path(path).build(), directoryName);
        });
    }
}

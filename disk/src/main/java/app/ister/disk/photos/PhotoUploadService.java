package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoDeviceAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.PhotoUploadEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoUploadStatus;
import app.ister.core.photos.PhotoPaths;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoDeviceAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.PhotoUploadRepository;
import app.ister.core.service.PhotoAccessService;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStore;
import app.ister.core.storage.LibraryWriteStore.Staged;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.ObjectStore.UploadedPart;
import app.ister.core.storage.PathStrings;
import app.ister.core.storage.PhotoUploadTarget;
import app.ister.disk.scanner.scanners.PhotoScanner;
import app.ister.disk.upload.UploadException;
import app.ister.disk.upload.UploadProperties;
import lombok.extern.slf4j.Slf4j;
import org.springframework.http.HttpStatus;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.AccessDeniedException;
import java.nio.file.FileAlreadyExistsException;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.Instant;
import java.time.LocalDateTime;
import java.time.ZoneId;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashSet;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.regex.Pattern;
import java.util.stream.Collectors;

/**
 * Uploads by ordinary users into a PHOTO library: one file at a time, identified by its SHA-256.
 * It shares the staging and the atomic move with the admin upload ({@link LibraryWriteStore}) but
 * none of its session model — there is no folder plan to preview, and where a file lands is the
 * server's decision: the uploader's own folder ({@code <user>/<yyyy>/<mm>/<name>}) or the folder
 * of an album they may contribute to ({@code albums/<album>/<name>}).
 *
 * <p>The hash does three jobs: a file the uploader already has is not stored twice, a finished
 * upload is verified against it before it counts, and the phone's "free up space" is only told a
 * photo is safe when content with exactly that hash is on the server.
 *
 * <p>Like the admin upload, the transfer itself never runs inside a transaction.
 */
@Slf4j
@Service
public class PhotoUploadService {

    private static final Pattern SHA256 = Pattern.compile("[0-9a-f]{64}");

    public record CreateRequest(String fileName, long size, String sha256, UUID albumId, String deviceId,
                                String deviceAssetId, Long takenAtEpochMs) {
    }

    /**
     * @param duplicate  the content was already there; nothing needs to be sent
     * @param chunkSize  what the client cuts the file into (the S3 part size depends on it)
     */
    public record UploadState(UUID id, PhotoUploadStatus status, long receivedBytes, long size, long chunkSize,
                              UUID assetId, boolean duplicate) {
    }

    public record DeviceItem(String deviceAssetId, String sha256) {
    }

    private final PhotoUploadRepository uploadRepository;
    private final PhotoAssetRepository assetRepository;
    private final PhotoRootRepository rootRepository;
    private final PhotoAlbumRepository albumRepository;
    private final PhotoDeviceAssetRepository deviceAssetRepository;
    private final DirectoryRepository directoryRepository;
    private final PhotoAccessService accessService;
    private final PhotoScanner photoScanner;
    private final LibraryWriteStoreResolver storeResolver;
    private final FileAccess fileAccess;
    private final PhotoProperties properties;
    private final UploadProperties uploadProperties;
    private final PhotoUploadTarget uploadTarget;
    private final TransactionTemplate tx;

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public PhotoUploadService(PhotoUploadRepository uploadRepository, PhotoAssetRepository assetRepository,
                              PhotoRootRepository rootRepository, PhotoAlbumRepository albumRepository,
                              PhotoDeviceAssetRepository deviceAssetRepository, DirectoryRepository directoryRepository,
                              PhotoAccessService accessService, PhotoScanner photoScanner,
                              LibraryWriteStoreResolver storeResolver, FileAccess fileAccess, PhotoProperties properties,
                              UploadProperties uploadProperties, PhotoUploadTarget uploadTarget,
                              PlatformTransactionManager transactionManager) {
        this.uploadTarget = uploadTarget;
        this.uploadRepository = uploadRepository;
        this.assetRepository = assetRepository;
        this.rootRepository = rootRepository;
        this.albumRepository = albumRepository;
        this.deviceAssetRepository = deviceAssetRepository;
        this.directoryRepository = directoryRepository;
        this.accessService = accessService;
        this.photoScanner = photoScanner;
        this.storeResolver = storeResolver;
        this.fileAccess = fileAccess;
        this.properties = properties;
        this.uploadProperties = uploadProperties;
        this.tx = new TransactionTemplate(transactionManager);
    }

    // ---- where uploads go ----------------------------------------------------------------------

    public Optional<DirectoryEntity> uploadDirectory() {
        return uploadTarget.directory();
    }

    public Optional<String> uploadNodeUrl() {
        return uploadTarget.nodeUrl();
    }

    // ---- the upload of one file ----------------------------------------------------------------

    public UploadState create(UserEntity user, CreateRequest request) {
        String fileName = requireFileName(request.fileName());
        String sha256 = requireSha256(request.sha256());
        if (request.size() <= 0 || request.size() > properties.getUploadMaxBytes().toBytes()) {
            throw new UploadException(HttpStatus.CONTENT_TOO_LARGE, "A photo upload must be between 1 byte and "
                    + properties.getUploadMaxBytes());
        }
        DirectoryEntity directory = uploadDirectory().orElseThrow(() ->
                new UploadException(HttpStatus.NOT_FOUND, "This server has no photo library to upload to"));
        LibraryWriteStore store = storeFor(directory);
        return tx.execute(_ -> {
            PhotoAlbumEntity album = request.albumId() == null ? null : contributableAlbum(user, request.albumId());
            Optional<PhotoAssetEntity> present = presentContent(user, album, sha256);
            if (present.isPresent()) {
                rememberDeviceAsset(user, request.deviceId(), request.deviceAssetId(), sha256);
                return new UploadState(null, PhotoUploadStatus.COMPLETED, request.size(), request.size(), chunkSize(),
                        present.get().getId(), true);
            }
            Optional<PhotoUploadEntity> running = uploadRepository.findFirstByUserEntityIdAndSha256AndStatus(
                    user.getId(), sha256, PhotoUploadStatus.ACTIVE);
            if (running.isPresent() && running.get().getSize() == request.size()
                    && java.util.Objects.equals(running.get().getPhotoAlbumEntityId(), request.albumId())) {
                return state(running.get());
            }
            requireSpace(store, request.size());
            return state(begin(user, request, directory, store, album, fileName, sha256));
        });
    }

    /** Reserves the target path and opens the staging area for a new upload. */
    private PhotoUploadEntity begin(UserEntity user, CreateRequest request, DirectoryEntity directory,
                                    LibraryWriteStore store, PhotoAlbumEntity album, String fileName, String sha256) {
        PhotoRootEntity root = album == null ? rootOfUser(directory, user) : rootOfAlbum(directory, album);
        String folder = album == null
                ? root.getName() + "/" + yearMonth(request.takenAtEpochMs())
                : root.getName();
        String target = freeTarget(directory, store, PathStrings.join(directory.getPath(), folder), fileName);
        @SuppressWarnings("java:S3252") // Lombok @SuperBuilder declares builder() on the subclass itself
        PhotoUploadEntity upload = uploadRepository.save(PhotoUploadEntity.builder()
                .userEntityId(user.getId())
                .directoryEntityId(directory.getId())
                .photoAlbumEntityId(request.albumId())
                .fileName(fileName)
                .targetPath(target)
                .size(request.size())
                .sha256(sha256)
                .status(PhotoUploadStatus.ACTIVE)
                .deviceId(blankToNull(request.deviceId()))
                .deviceAssetId(blankToNull(request.deviceAssetId()))
                .build());
        try {
            store.requireWritable(List.of(target));
            Staged staged = store.begin(upload.getId(), upload.getId(), target, request.size());
            upload.setS3UploadId(staged.uploadId());
        } catch (AccessDeniedException e) {
            throw UploadException.notWritable(e);
        } catch (IOException e) {
            throw new UploadException(HttpStatus.SERVICE_UNAVAILABLE, "Cannot stage " + target + ": " + e.getMessage());
        }
        return uploadRepository.save(upload);
    }

    public UploadState state(UserEntity user, UUID uploadId) {
        return state(owned(user, uploadId));
    }

    /**
     * Stores the bytes that belong at {@code offset}. A chunk that does not continue where the
     * upload is answers 409 with the offset to continue at, exactly like the admin upload.
     */
    public UploadState chunk(UserEntity user, UUID uploadId, long offset, InputStream body, long length) {
        PhotoUploadEntity upload = owned(user, uploadId);
        requireActive(upload);
        if (offset != upload.getReceivedBytes()) {
            throw new UploadException(HttpStatus.CONFLICT, "Chunk does not continue the upload", state(upload));
        }
        if (length <= 0 || offset + length > upload.getSize()) {
            throw new UploadException(HttpStatus.BAD_REQUEST, "Chunk of " + length + " bytes at " + offset
                    + " does not fit a file of " + upload.getSize());
        }
        DirectoryEntity directory = directoryRepository.findById(upload.getDirectoryEntityId()).orElseThrow();
        LibraryWriteStore store = storeFor(directory);
        int partNumber = (int) (offset / chunkSize()) + 1;
        String etag;
        try {
            etag = store.writeChunk(staged(upload), offset, partNumber, body, length);
        } catch (AccessDeniedException e) {
            throw UploadException.notWritable(e);
        } catch (IOException e) {
            // Nothing of a broken chunk counts; the client asks for the state and continues there.
            throw new UploadException(HttpStatus.SERVICE_UNAVAILABLE, "Chunk broke off: " + e.getMessage());
        }
        return tx.execute(_ -> {
            PhotoUploadEntity fresh = uploadRepository.findById(uploadId).orElseThrow();
            fresh.setReceivedBytes(offset + length);
            if (etag != null) {
                String part = partNumber + ":" + etag;
                fresh.setS3Parts(fresh.getS3Parts() == null || fresh.getS3Parts().isBlank()
                        ? part : fresh.getS3Parts() + "," + part);
            }
            return state(uploadRepository.save(fresh));
        });
    }

    /**
     * Makes the file appear in the library — but only after its bytes hash to what the client
     * announced. A mismatch (a corrupted transfer, or a phone that hashed something else than it
     * sent) removes the file again and fails the upload, so a verified backup really is one.
     */
    public UploadState complete(UserEntity user, UUID uploadId) {
        PhotoUploadEntity upload = owned(user, uploadId);
        if (upload.getStatus() == PhotoUploadStatus.COMPLETED) {
            return state(upload);
        }
        requireActive(upload);
        if (upload.getReceivedBytes() != upload.getSize()) {
            throw new UploadException(HttpStatus.CONFLICT, "Upload is incomplete", state(upload));
        }
        DirectoryEntity directory = directoryRepository.findById(upload.getDirectoryEntityId()).orElseThrow();
        LibraryWriteStore store = storeFor(directory);
        try {
            store.complete(staged(upload), parts(upload), upload.getSize(), false);
        } catch (FileAlreadyExistsException _) {
            throw new UploadException(HttpStatus.CONFLICT, "A file appeared at " + upload.getTargetPath()
                    + " while the upload ran; start it again");
        } catch (AccessDeniedException e) {
            throw UploadException.notWritable(e);
        } catch (IOException e) {
            throw new UploadException(HttpStatus.SERVICE_UNAVAILABLE, "Cannot finish " + upload.getTargetPath() + ": " + e.getMessage());
        }
        // The part file moved away; its (now empty) staging folder would otherwise sit there
        // until the hourly orphan sweep, one per uploaded photo.
        try {
            store.abortSession(upload.getId());
        } catch (IOException | RuntimeException e) {
            log.debug("Cannot remove the staging folder of photo upload {}: {}", upload.getId(), e.getMessage());
        }
        String actual;
        try (InputStream in = fileAccess.open(directory, upload.getTargetPath())) {
            actual = sha256(in);
        } catch (IOException e) {
            throw new UploadException(HttpStatus.SERVICE_UNAVAILABLE, "Cannot verify " + upload.getTargetPath() + ": " + e.getMessage());
        }
        if (!actual.equals(upload.getSha256())) {
            try {
                fileAccess.delete(directory, upload.getTargetPath());
            } catch (IOException e) {
                log.warn("Cannot remove unverified upload {}: {}", upload.getTargetPath(), e.getMessage());
            }
            tx.executeWithoutResult(_ -> {
                PhotoUploadEntity fresh = uploadRepository.findById(uploadId).orElseThrow();
                fresh.setStatus(PhotoUploadStatus.ABORTED);
                uploadRepository.save(fresh);
            });
            throw new UploadException(HttpStatus.UNPROCESSABLE_CONTENT,
                    "The uploaded bytes do not match the announced SHA-256; the file was not kept");
        }
        // Its own transaction (REQUIRES_NEW): the PHOTO_FILE_FOUND it queues must find the row.
        PhotoAssetEntity asset = photoScanner.register(directory, upload.getTargetPath(), upload.getSize(), user.getId());
        return tx.execute(_ -> {
            if (asset != null) {
                PhotoAssetEntity fresh = assetRepository.findById(asset.getId()).orElseThrow();
                // Verified above, so it may count for dedup and "free up space" before the handler ran.
                fresh.setSha256(upload.getSha256());
                assetRepository.save(fresh);
            }
            rememberDeviceAsset(user, upload.getDeviceId(), upload.getDeviceAssetId(), upload.getSha256());
            PhotoUploadEntity fresh = uploadRepository.findById(uploadId).orElseThrow();
            fresh.setStatus(PhotoUploadStatus.COMPLETED);
            fresh.setPhotoAssetEntityId(asset == null ? null : asset.getId());
            return state(uploadRepository.save(fresh));
        });
    }

    public void abort(UserEntity user, UUID uploadId) {
        PhotoUploadEntity upload = owned(user, uploadId);
        if (upload.getStatus() == PhotoUploadStatus.ACTIVE) {
            discard(upload);
        }
    }

    /** Drops uploads that received nothing for the idle timeout, staged bytes included. */
    public int expireIdle() {
        Instant cutoff = Instant.now().minus(properties.getUploadIdleTimeout());
        int expired = 0;
        for (PhotoUploadEntity upload : uploadRepository.findByStatusAndDateUpdatedBefore(PhotoUploadStatus.ACTIVE, cutoff)) {
            DirectoryEntity directory = directoryRepository.findById(upload.getDirectoryEntityId()).orElse(null);
            if (directory == null || !storeResolver.canWrite(directory)) {
                continue; // another node's to clean
            }
            discard(upload);
            expired++;
        }
        return expired;
    }

    private void discard(PhotoUploadEntity upload) {
        directoryRepository.findById(upload.getDirectoryEntityId()).ifPresent(directory -> {
            try {
                LibraryWriteStore store = storeResolver.storeFor(directory);
                store.abort(staged(upload));
                store.abortSession(upload.getId());
            } catch (IOException | RuntimeException e) {
                log.warn("Cannot remove staged bytes of photo upload {}: {}", upload.getId(), e.getMessage());
            }
        });
        tx.executeWithoutResult(_ -> uploadRepository.findById(upload.getId()).ifPresent(fresh -> {
            fresh.setStatus(PhotoUploadStatus.ABORTED);
            uploadRepository.save(fresh);
        }));
    }

    // ---- the phone's backup bookkeeping --------------------------------------------------------

    /**
     * Which of a device's items need no upload: their content is already with this user (they are
     * then remembered for this device too), or this device backed them up before — also when the
     * user has since deleted the photo here, so a deleted photo does not come back by itself.
     *
     * @return the device asset ids that are done
     */
    public List<String> check(UserEntity user, String deviceId, List<DeviceItem> items) {
        if (items.isEmpty()) {
            return List.of();
        }
        return tx.execute(_ -> {
            Map<String, String> known = deviceAssetRepository
                    .findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(user.getId(), deviceId,
                            items.stream().map(DeviceItem::deviceAssetId).toList())
                    .stream().collect(Collectors.toMap(PhotoDeviceAssetEntity::getDeviceAssetId,
                            PhotoDeviceAssetEntity::getSha256, (a, _) -> a));
            Set<String> hashes = items.stream().map(DeviceItem::sha256).filter(h -> h != null && SHA256.matcher(h).matches())
                    .collect(Collectors.toSet());
            Set<String> present = hashes.isEmpty() ? Set.of()
                    : new HashSet<>(assetRepository.findHashesOfUser(hashes, user.getId(), ownRootIds(user)));
            List<String> done = new ArrayList<>();
            for (DeviceItem item : items) {
                if (item.sha256() != null && item.sha256().equals(known.get(item.deviceAssetId()))) {
                    done.add(item.deviceAssetId());
                } else if (item.sha256() != null && present.contains(item.sha256())) {
                    rememberDeviceAsset(user, deviceId, item.deviceAssetId(), item.sha256());
                    done.add(item.deviceAssetId());
                }
            }
            return done;
        });
    }

    /**
     * Which of a device's items may be deleted from the device: the content this device backed up
     * under that id is on the server right now, hash-verified and not in the trash.
     */
    public List<String> verify(UserEntity user, String deviceId, Collection<String> deviceAssetIds) {
        if (deviceAssetIds.isEmpty()) {
            return List.of();
        }
        return tx.execute(_ -> {
            List<PhotoDeviceAssetEntity> rows = deviceAssetRepository
                    .findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(user.getId(), deviceId, deviceAssetIds);
            Set<String> hashes = rows.stream().map(PhotoDeviceAssetEntity::getSha256).collect(Collectors.toSet());
            Set<String> safe = hashes.isEmpty() ? Set.of()
                    : new HashSet<>(assetRepository.findSafeHashesOfUser(hashes, user.getId(), ownRootIds(user)));
            return rows.stream().filter(row -> safe.contains(row.getSha256()))
                    .map(PhotoDeviceAssetEntity::getDeviceAssetId).toList();
        });
    }

    // ---- helpers -------------------------------------------------------------------------------

    private Collection<UUID> ownRootIds(UserEntity user) {
        List<UUID> ids = rootRepository.findByOwnerUserEntityId(user.getId()).stream().map(PhotoRootEntity::getId).toList();
        // An IN () with no elements is not valid SQL; a random id matches nothing.
        return ids.isEmpty() ? List.of(UUID.randomUUID()) : ids;
    }

    /** The same content already where this upload would put it: in the user's roots, or in the album's. */
    private Optional<PhotoAssetEntity> presentContent(UserEntity user, PhotoAlbumEntity album, String sha256) {
        Collection<UUID> rootIds = album == null ? ownRootIds(user)
                : rootRepository.findByPhotoAlbumEntityId(album.getId()).stream().map(PhotoRootEntity::getId).toList();
        return rootIds.isEmpty() ? Optional.empty()
                : assetRepository.findFirstBySha256AndPhotoRootEntityIdIn(sha256, rootIds);
    }

    private void rememberDeviceAsset(UserEntity user, String deviceId, String deviceAssetId, String sha256) {
        if (blankToNull(deviceId) != null && blankToNull(deviceAssetId) != null) {
            deviceAssetRepository.upsert(user.getId(), deviceId, deviceAssetId, sha256);
        }
    }

    private PhotoAlbumEntity contributableAlbum(UserEntity user, UUID albumId) {
        return albumRepository.findById(albumId)
                .filter(album -> accessService.albumAccess(album, user)
                        .map(PhotoAccessService.AlbumAccess::canContribute).orElse(false))
                .orElseThrow(() -> new UploadException(HttpStatus.NOT_FOUND, "No such album"));
    }

    /**
     * The user's folder in the upload directory: the first root they own there (so a folder an
     * admin assigned to them is where their uploads go too), else a new one named after them.
     */
    private PhotoRootEntity rootOfUser(DirectoryEntity directory, UserEntity user) {
        List<PhotoRootEntity> owned = rootRepository
                .findByDirectoryEntityIdAndOwnerUserEntityIdOrderByDateCreated(directory.getId(), user.getId());
        if (!owned.isEmpty()) {
            return owned.getFirst();
        }
        String base = PhotoPaths.safeName(user.getName(), "user-" + user.getId().toString().substring(0, 8));
        if (PhotoPaths.ALBUMS_FOLDER.equalsIgnoreCase(base)) {
            base = base + " (user)";
        }
        PhotoRootEntity root = claimFreeRoot(directory, base);
        root.setOwnerUserEntityId(user.getId());
        return rootRepository.save(root);
    }

    private PhotoRootEntity rootOfAlbum(DirectoryEntity directory, PhotoAlbumEntity album) {
        Optional<PhotoRootEntity> existing = rootRepository
                .findFirstByDirectoryEntityIdAndPhotoAlbumEntityId(directory.getId(), album.getId());
        if (existing.isPresent()) {
            return existing.get();
        }
        PhotoRootEntity root = claimFreeRoot(directory,
                PhotoPaths.ALBUMS_FOLDER + "/" + PhotoPaths.safeName(album.getName(), "album"));
        root.setPhotoAlbumEntityId(album.getId());
        return rootRepository.save(root);
    }

    /** A root row nobody has yet: {@code base}, else "base 2", "base 3", ... */
    private PhotoRootEntity claimFreeRoot(DirectoryEntity directory, String base) {
        for (int n = 1; n < 1000; n++) {
            String name = n == 1 ? base : base + " " + n;
            if (rootRepository.findByDirectoryEntityIdAndName(directory.getId(), name).isEmpty()) {
                return photoScanner.rootFor(directory, name);
            }
        }
        throw new UploadException(HttpStatus.CONFLICT, "No free folder name for " + base);
    }

    /** {@code folder/name}, or {@code folder/name (2).ext} when that is taken on disk, in the library or by a running upload. */
    private String freeTarget(DirectoryEntity directory, LibraryWriteStore store, String folder, String fileName) {
        int dot = fileName.lastIndexOf('.');
        String stem = dot > 0 ? fileName.substring(0, dot) : fileName;
        String extension = dot > 0 ? fileName.substring(dot) : "";
        for (int n = 1; n < 10_000; n++) {
            String candidate = PathStrings.join(folder, n == 1 ? fileName : stem + " (" + n + ")" + extension);
            if (!store.exists(candidate)
                    && assetRepository.findByDirectoryEntityIdAndPath(directory.getId(), candidate).isEmpty()
                    && !uploadRepository.existsByDirectoryEntityIdAndTargetPathAndStatus(
                            directory.getId(), candidate, PhotoUploadStatus.ACTIVE)) {
                return candidate;
            }
        }
        throw new UploadException(HttpStatus.CONFLICT, "No free file name for " + fileName);
    }

    private String yearMonth(Long takenAtEpochMs) {
        Instant instant = takenAtEpochMs == null || takenAtEpochMs <= 0 ? Instant.now() : Instant.ofEpochMilli(takenAtEpochMs);
        LocalDateTime local = LocalDateTime.ofInstant(instant, ZoneId.systemDefault());
        return "%04d/%02d".formatted(local.getYear(), local.getMonthValue());
    }

    private LibraryWriteStore storeFor(DirectoryEntity directory) {
        if (!storeResolver.canWrite(directory)) {
            // 421: the request reached a node that does not hold the library; the client has the
            // right node's URL in photoConfig.
            throw new UploadException(HttpStatus.MISDIRECTED_REQUEST, "Photo uploads go to the node that serves "
                    + directory.getName());
        }
        LibraryWriteStore store = storeResolver.storeFor(directory);
        if (!store.writable()) {
            throw new UploadException(HttpStatus.CONFLICT, "The server cannot write to " + directory.getName());
        }
        return store;
    }

    private void requireSpace(LibraryWriteStore store, long size) {
        if (store.usableSpace().isPresent()
                && store.usableSpace().getAsLong() - size < uploadProperties.getMinFreeSpace().toBytes()) {
            throw new UploadException(HttpStatus.INSUFFICIENT_STORAGE, "Not enough free space on the photo library");
        }
    }

    private PhotoUploadEntity owned(UserEntity user, UUID uploadId) {
        return uploadRepository.findById(uploadId)
                .filter(upload -> upload.getUserEntityId().equals(user.getId()))
                .orElseThrow(() -> new UploadException(HttpStatus.NOT_FOUND, "No such upload"));
    }

    private static void requireActive(PhotoUploadEntity upload) {
        if (upload.getStatus() != PhotoUploadStatus.ACTIVE) {
            throw new UploadException(HttpStatus.CONFLICT, "This upload is " + upload.getStatus());
        }
    }

    private static Staged staged(PhotoUploadEntity upload) {
        return new Staged(upload.getId(), upload.getId(), upload.getTargetPath(), upload.getS3UploadId());
    }

    private static List<UploadedPart> parts(PhotoUploadEntity upload) {
        if (upload.getS3Parts() == null || upload.getS3Parts().isBlank()) {
            return List.of();
        }
        List<UploadedPart> parts = new ArrayList<>();
        for (String part : upload.getS3Parts().split(",")) {
            int colon = part.indexOf(':');
            parts.add(new UploadedPart(Integer.parseInt(part.substring(0, colon)), part.substring(colon + 1)));
        }
        return parts;
    }

    private UploadState state(PhotoUploadEntity upload) {
        return new UploadState(upload.getId(), upload.getStatus(), upload.getReceivedBytes(), upload.getSize(),
                chunkSize(), upload.getPhotoAssetEntityId(), false);
    }

    public long chunkSize() {
        return properties.getUploadChunkSize().toBytes();
    }

    private static String requireFileName(String fileName) {
        if (fileName == null) {
            throw new UploadException(HttpStatus.BAD_REQUEST, "A file name is required");
        }
        // Only the last segment of whatever the client sent, and nothing a filesystem trips over.
        String safe = PhotoPaths.safeName(PhotoPaths.fileNameOf(fileName.replace('\\', '/')), "");
        if (safe.isEmpty() || PhotoPaths.kindOf(safe).isEmpty()) {
            throw new UploadException(HttpStatus.UNSUPPORTED_MEDIA_TYPE, "Not a photo or video file: " + fileName);
        }
        return safe;
    }

    private static String requireSha256(String sha256) {
        String normalized = sha256 == null ? "" : sha256.strip().toLowerCase();
        if (!SHA256.matcher(normalized).matches()) {
            throw new UploadException(HttpStatus.BAD_REQUEST, "sha256 must be 64 hex characters");
        }
        return normalized;
    }

    private static String blankToNull(String value) {
        return value == null || value.isBlank() ? null : value.strip();
    }

    private static String sha256(InputStream in) throws IOException {
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream hashing = new DigestInputStream(in, digest)) {
                hashing.transferTo(java.io.OutputStream.nullOutputStream());
            }
            return HexFormat.of().formatHex(digest.digest());
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }
}

package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.repository.PhotoAssetRepository;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;

/**
 * What the database already knows of a directory when a scan starts. Every path the walk finds is
 * struck off; what is left at the end is a zombie row whose file is gone.
 *
 * <p>Keyed by path: a photo library easily holds 100k files, and looking each of them up in a
 * list made a rescan quadratic.
 */
public class ScannedCache {
    private static final int DELETE_CHUNK = 500;

    private final Map<String, List<ImageEntity>> imageEntities = new HashMap<>();
    private final Map<String, List<MediaFileEntity>> mediaFileEntities = new HashMap<>();
    private final Map<String, List<OtherPathFileEntity>> otherPathFileEntities = new HashMap<>();
    /** Paths of photo assets not seen yet. */
    private final Set<String> photoPaths = new HashSet<>();
    /** Photo assets whose PHOTO_FILE_FOUND never finished; a rescan offers them again. */
    private final Set<String> unprocessedPhotoPaths = new HashSet<>();

    private final UUID directoryEntityId;
    private final ImageRepository imageRepository;
    private final MediaFileRepository mediaFileRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final PhotoAssetRepository photoAssetRepository;

    public ScannedCache(DirectoryEntity directoryEntity,
                        ImageRepository imageRepository,
                        MediaFileRepository mediaFileRepository,
                        OtherPathFileRepository otherPathFileRepository) {
        this(directoryEntity, imageRepository, mediaFileRepository, otherPathFileRepository, null);
    }

    public ScannedCache(DirectoryEntity directoryEntity,
                        ImageRepository imageRepository,
                        MediaFileRepository mediaFileRepository,
                        OtherPathFileRepository otherPathFileRepository,
                        PhotoAssetRepository photoAssetRepository) {
        this.directoryEntityId = directoryEntity.getId();
        this.imageRepository = imageRepository;
        this.mediaFileRepository = mediaFileRepository;
        this.otherPathFileRepository = otherPathFileRepository;
        this.photoAssetRepository = photoAssetRepository;

        imageRepository.findByDirectoryEntity(directoryEntity)
                .forEach(e -> imageEntities.computeIfAbsent(e.getPath(), _ -> new ArrayList<>()).add(e));
        mediaFileRepository.findByDirectoryEntity(directoryEntity)
                .forEach(e -> mediaFileEntities.computeIfAbsent(e.getPath(), _ -> new ArrayList<>()).add(e));
        otherPathFileRepository.findByDirectoryEntity(directoryEntity)
                .forEach(e -> otherPathFileEntities.computeIfAbsent(e.getPath(), _ -> new ArrayList<>()).add(e));
        if (photoAssetRepository != null) {
            photoPaths.addAll(photoAssetRepository.findPathsByDirectoryEntityId(directoryEntityId));
            unprocessedPhotoPaths.addAll(photoAssetRepository.findUnprocessedPathsByDirectoryEntityId(directoryEntityId));
        }
    }

    public boolean foundPath(String path) {
        return imageEntities.remove(path) != null
                || mediaFileEntities.remove(path) != null
                || otherPathFileEntities.remove(path) != null;
    }

    /**
     * Like foundPath, but for the media-file scanner: marks the path as seen
     * (so the file won't be swept as a zombie) yet always returns false, so a
     * rescan still reaches MediaFileScanner.analyze. That pass is cheap for an
     * up-to-date file and is what runs the backfills (multi-episode links,
     * subtitle re-extract, crop detection) — skipping known files here made
     * those backfills unreachable on a plain rescan.
     */
    public boolean foundMediaFilePath(String path) {
        mediaFileEntities.remove(path);
        return false;
    }

    /**
     * Like foundPath, but for music audio files: marks the path as seen (so it won't be deleted)
     * yet returns false when the existing entry has no track entity, allowing the scanner to
     * re-process and assign the correct track.
     */
    public boolean foundMusicAudioPath(String path) {
        List<MediaFileEntity> removed = mediaFileEntities.remove(path);
        return removed != null && removed.stream().anyMatch(mf -> mf.getTrackEntity() != null);
    }

    /**
     * A file of a PHOTO library: struck off both as a photo and as the media file row a video
     * also has. True (nothing to do) only when the photo is known and was fully read before.
     */
    public boolean foundPhotoPath(String path) {
        mediaFileEntities.remove(path);
        boolean known = photoPaths.remove(path);
        return known && !unprocessedPhotoPaths.contains(path);
    }

    public void removeNotScannedFilesFromDatabase() {
        imageRepository.deleteAll(imageEntities.values().stream().flatMap(List::stream).toList());
        mediaFileRepository.deleteAll(mediaFileEntities.values().stream().flatMap(List::stream).toList());
        otherPathFileRepository.deleteAll(otherPathFileEntities.values().stream().flatMap(List::stream).toList());
        if (photoAssetRepository != null && !photoPaths.isEmpty()) {
            List<String> gone = new ArrayList<>(photoPaths);
            for (int i = 0; i < gone.size(); i += DELETE_CHUNK) {
                photoAssetRepository.deleteByDirectoryEntityIdAndPathIn(directoryEntityId,
                        gone.subList(i, Math.min(i + DELETE_CHUNK, gone.size())));
            }
        }
    }
}

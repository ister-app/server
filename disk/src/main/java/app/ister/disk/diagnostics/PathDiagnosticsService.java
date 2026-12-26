package app.ister.disk.diagnostics;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.LibraryType;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.GameRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.service.DeadLetter;
import app.ister.core.service.DeadLetterService;
import app.ister.core.service.NodeService;
import app.ister.core.storage.FileAccess;
import app.ister.core.utils.LibraryPathValidator;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.ObjectStat;
import app.ister.disk.diagnostics.PathDiagnosis.ImageCount;
import app.ister.disk.diagnostics.PathDiagnosis.ImageRow;
import app.ister.disk.diagnostics.PathDiagnosis.Item;
import app.ister.disk.diagnostics.PathDiagnosis.MediaFileRow;
import app.ister.disk.diagnostics.PathDiagnosis.MetadataRow;
import app.ister.disk.diagnostics.PathDiagnosis.OtherFileRow;
import app.ister.disk.diagnostics.PathDiagnosis.Rows;
import app.ister.disk.diagnostics.PathDiagnosis.ScanOutcome;
import app.ister.disk.diagnostics.PathDiagnosis.ScanVerdict;
import app.ister.disk.diagnostics.PathDiagnosis.StoredFile;
import app.ister.disk.scanner.DirectoryPruner;
import app.ister.disk.scanner.GamePathObject;
import app.ister.disk.scanner.Scanners;
import app.ister.disk.scanner.scanners.Scanner;
import app.ister.disk.upload.UploadPreviewService;
import jakarta.persistence.EntityManager;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.io.IOException;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.UUID;

/**
 * Answers "why is this file not (properly) in the library" for one path. The scan verdict comes
 * from the real scanners ({@link Scanners#analyzableBy}) and the real pruning
 * ({@link DirectoryPruner}), as in the upload preview, so it cannot drift from what a scan does.
 * Read-only: it never starts a scan and never changes a row.
 */
@Service
@Slf4j
@RequiredArgsConstructor
public class PathDiagnosticsService {

    /** How far into the dead-letter queue the search for related failures looks. */
    static final int DEAD_LETTER_WINDOW = DeadLetterService.MAX_LIST;
    static final int MAX_DEAD_LETTERS = 20;

    /** The media-file associations that lead to a library item, with the item's name in the API. */
    private static final Map<String, String> ITEM_ASSOCIATIONS = itemAssociations();

    private final Scanners scanners;
    private final DirectoryRepository directoryRepository;
    private final MediaFileRepository mediaFileRepository;
    private final ImageRepository imageRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final PhotoAssetRepository photoAssetRepository;
    private final GameRepository gameRepository;
    private final FileAccess fileAccess;
    private final LibraryWriteStoreResolver writeStoreResolver;
    private final NodeService nodeService;
    private final DeadLetterService deadLetterService;
    private final EntityManager entityManager;

    private static Map<String, String> itemAssociations() {
        Map<String, String> associations = new LinkedHashMap<>();
        associations.put("movieEntity", "MOVIE");
        associations.put("episodeEntity", "EPISODE");
        associations.put("trackEntity", "TRACK");
        associations.put("chapterEntity", "CHAPTER");
        associations.put("bookEntity", "BOOK");
        associations.put("podcastEpisodeEntity", "PODCAST_EPISODE");
        associations.put("gameEntity", "GAME");
        return associations;
    }

    /** The path of a media file the caller only knows by id. */
    @Transactional(readOnly = true)
    public PathDiagnosis diagnoseMediaFile(UUID mediaFileId) {
        MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId)
                .orElseThrow(() -> new NoSuchElementException("No media file " + mediaFileId));
        DirectoryEntity directory = directoryRepository.findById(mediaFile.getDirectoryEntityId())
                .orElseThrow(() -> new NoSuchElementException("Media file " + mediaFileId + " has no directory"));
        return diagnose(directory, mediaFile.getPath());
    }

    /**
     * @param directoryId optional when {@code path} is a stored (absolute) path: the library
     *                    directory with the longest matching root is taken
     * @param path        a stored path ({@code /mnt/films/A (2000)/a.mkv}, {@code s3://bucket/key})
     *                    or, with a directory, a path relative to its root
     * @throws IllegalArgumentException when no library directory holds the path
     */
    @Transactional(readOnly = true)
    public PathDiagnosis diagnose(UUID directoryId, String path) {
        if (path == null || path.isBlank()) {
            throw new IllegalArgumentException("path is required");
        }
        String asked = path.strip();
        if (directoryId == null) {
            DirectoryEntity directory = directoryRepository.findByDirectoryType(DirectoryType.LIBRARY).stream()
                    .filter(d -> isInside(d, asked))
                    .max(Comparator.comparingInt(d -> d.getPath().length()))
                    .orElseThrow(() -> new IllegalArgumentException("No library directory holds " + asked));
            return diagnose(directory, asked);
        }
        DirectoryEntity directory = directoryRepository.findById(directoryId)
                .orElseThrow(() -> new NoSuchElementException("No directory " + directoryId));
        if (directory.getDirectoryType() != DirectoryType.LIBRARY) {
            throw new IllegalArgumentException("Directory " + directory.getName() + " is not a library directory");
        }
        String stored = isInside(directory, asked) ? asked
                : LibraryPathValidator.resolve(directory.getPath(), LibraryPathValidator.requireRelative(asked));
        return diagnose(directory, stored);
    }

    private static boolean isInside(DirectoryEntity directory, String path) {
        String root = directory.getPath();
        return path.equals(root) || path.startsWith(root.endsWith("/") ? root : root + "/");
    }

    private PathDiagnosis diagnose(DirectoryEntity directory, String path) {
        LibraryType libraryType = Scanners.libraryTypeOf(directory);
        boolean storageChecked = writeStoreResolver.canWrite(directory);
        StoredFile file = storageChecked ? stored(directory, path) : null;
        Rows rows = rows(directory, path);
        ScanVerdict scan = scan(directory, libraryType, path, file, rows);
        // A photo belongs to one user: nothing of its content is shown here, only that the row exists.
        Item item = rows.mediaFile() == null || libraryType == LibraryType.PHOTO ? null : item(rows.mediaFile().id());
        NodeEntity serving = writeStoreResolver.servingNode(directory);
        return new PathDiagnosis(directory.getId(), directory.getName(),
                directory.getLibraryEntity() == null ? null : directory.getLibraryEntity().getId(), libraryType,
                directory.getStorageKind(), path, UploadPreviewService.relativeTo(directory, path),
                nodeService.getOrCreateNodeEntityForThisNode().getName(),
                serving == null ? null : serving.getName(), serving == null ? null : serving.getUrl(),
                storageChecked, file, scan, rows.none() ? null : rows, item, deadLetters(path, rows, item));
    }

    private StoredFile stored(DirectoryEntity directory, String path) {
        try {
            if (fileAccess.isDirectory(path)) {
                return new StoredFile(true, true, null, null);
            }
            Optional<ObjectStat> stat = fileAccess.stat(directory, path);
            return stat.map(s -> new StoredFile(true, false, s.size(), s.lastModified()))
                    .orElseGet(() -> new StoredFile(false, false, null, null));
        } catch (IOException | RuntimeException e) {
            log.warn("Could not stat {} for a path diagnosis: {}", path, e.toString());
            return null;
        }
    }

    private Rows rows(DirectoryEntity directory, String path) {
        MediaFileRow mediaFile = mediaFileRepository.findByDirectoryEntityAndPath(directory, path)
                .map(m -> new MediaFileRow(m.getId(), m.getSize(), m.getDurationInMilliseconds(),
                        count("select count(s) from MediaFileStreamEntity s where s.mediaFileEntity.id = :id", m.getId()),
                        m.getDateCreated()))
                .orElse(null);
        ImageRow image = imageRepository.findByDirectoryEntityIdAndPath(directory.getId(), path)
                .map(PathDiagnosticsService::imageRow).orElse(null);
        OtherFileRow other = otherPathFileRepository.findByDirectoryEntityAndPath(directory, path)
                .map(o -> new OtherFileRow(o.getId(), o.getPathFileType() == null ? null : o.getPathFileType().name()))
                .orElse(null);
        UUID photoAssetId = photoAssetRepository.findByDirectoryEntityIdAndPath(directory.getId(), path)
                .map(app.ister.core.entity.BaseEntity::getId).orElse(null);
        UUID gameId = folderGameId(directory, path);
        return new Rows(mediaFile, image, other, photoAssetId, gameId);
    }

    /** A folder-form game (PS3, Steam) is one row for the whole tree; any path inside it leads there. */
    private UUID folderGameId(DirectoryEntity directory, String path) {
        if (Scanners.libraryTypeOf(directory) != LibraryType.GAME) {
            return null;
        }
        String root = new GamePathObject(directory.getPath(), path, false).getGameRootPath();
        if (root == null) {
            return null;
        }
        return gameRepository.findByDirectoryEntityIdAndRootPath(directory.getId(), root)
                .map(app.ister.core.entity.BaseEntity::getId).orElse(null);
    }

    private static ImageRow imageRow(ImageEntity image) {
        Map<String, UUID> owners = new LinkedHashMap<>();
        owners.put("MOVIE", image.getMovieEntityId());
        owners.put("SHOW", image.getShowEntityId());
        owners.put("SEASON", image.getSeasonEntityId());
        owners.put("EPISODE", image.getEpisodeEntityId());
        owners.put("PERSON", image.getPersonEntityId());
        owners.put("ALBUM", image.getAlbumEntityId());
        owners.put("BOOK", image.getBookEntityId());
        owners.put("SERIES", image.getSeriesEntityId());
        owners.put("GAME", image.getGameEntityId());
        owners.put("PODCAST", image.getPodcastEntityId());
        owners.put("PODCAST_EPISODE", image.getPodcastEpisodeEntityId());
        Map.Entry<String, UUID> owner = owners.entrySet().stream().filter(e -> e.getValue() != null).findFirst().orElse(null);
        return new ImageRow(image.getId(), image.getType() == null ? null : image.getType().name(),
                image.getSource() == null ? null : image.getSource().name(), image.getBlurHash() != null,
                owner == null ? null : owner.getKey(), owner == null ? null : owner.getValue());
    }

    private ScanVerdict scan(DirectoryEntity directory, LibraryType libraryType, String path, StoredFile file, Rows rows) {
        boolean folder = file != null && file.directory();
        Optional<String> prunedAt = UploadPreviewService.firstPrunedAncestor(directory, path);
        if (prunedAt.isEmpty() && folder && !DirectoryPruner.shouldDescend(directory, path)) {
            prunedAt = Optional.of(path);
        }
        if (prunedAt.isPresent()) {
            return new ScanVerdict(ScanOutcome.FOLDER_NOT_SCANNED,
                    UploadPreviewService.relativeTo(directory, prunedAt.get()), null, null);
        }
        if (folder) {
            return new ScanVerdict(ScanOutcome.FOLDER_SCANNED, null, null, null);
        }
        // Without a look at the storage the size comes from the row; no scanner decides on more than "not empty".
        long size;
        if (file != null && file.size() != null) {
            size = file.size();
        } else {
            size = rows.mediaFile() != null ? rows.mediaFile().size() : 1;
        }
        List<String> takenBy = scanners.analyzableBy(directory, path, true, size).stream()
                // getUserClass: a scanner bean may be a CGLIB proxy, whose own name ends in $$SpringCGLIB$$0
                .map(scanner -> org.springframework.util.ClassUtils.getUserClass(scanner).getSimpleName()).toList();
        if (!takenBy.isEmpty()) {
            return new ScanVerdict(ScanOutcome.PICKED_UP, null, takenBy,
                    UploadPreviewService.recognise(directory, libraryType, path));
        }
        if (UploadPreviewService.isGameTreeFile(directory, path)) {
            return new ScanVerdict(ScanOutcome.GAME_TREE_FILE, null, null,
                    UploadPreviewService.recognise(directory, libraryType, path));
        }
        return new ScanVerdict(ScanOutcome.UNSUPPORTED_FILE, null, null, null);
    }

    // The association names are the constants of ITEM_ASSOCIATIONS; the id is bound.
    @SuppressWarnings("java:S2077")
    private Item item(UUID mediaFileId) {
        for (Map.Entry<String, String> association : ITEM_ASSOCIATIONS.entrySet()) {
            List<UUID> ids = entityManager.createQuery("select m." + association.getKey()
                            + ".id from MediaFileEntity m where m.id = :id and m." + association.getKey() + " is not null", UUID.class)
                    .setParameter("id", mediaFileId).getResultList();
            if (!ids.isEmpty()) {
                return item(association.getKey(), association.getValue(), ids.getFirst());
            }
        }
        return null;
    }

    // As above: the association and the image owner are constants of this class.
    @SuppressWarnings("java:S2077")
    private Item item(String association, String type, UUID id) {
        List<MetadataRow> metadata = entityManager.createQuery("select m.language, m.title, m.description, m.source, m.sourceUri"
                        + " from MetadataEntity m where m." + association + ".id = :id order by m.language", Object[].class)
                .setParameter("id", id).getResultList().stream()
                .map(row -> new MetadataRow((String) row[0], (String) row[1], row[2] != null && !row[2].toString().isBlank(),
                        row[3] == null ? null : row[3].toString(), (String) row[4]))
                .toList();
        // Tracks and chapters carry no artwork of their own.
        List<ImageCount> images = imageOwner(association) == null ? List.of()
                : entityManager.createQuery("select i.type, count(i) from ImageEntity i where i." + imageOwner(association)
                        + " = :id group by i.type order by i.type", Object[].class)
                .setParameter("id", id).getResultList().stream()
                .map(row -> new ImageCount(String.valueOf(row[0]), (Long) row[1])).toList();
        return new Item(type, id, metadata, images);
    }

    private static String imageOwner(String association) {
        return switch (association) {
            case "trackEntity", "chapterEntity" -> null;
            default -> association + "Id";
        };
    }

    private long count(String jpql, UUID id) {
        return entityManager.createQuery(jpql, Long.class).setParameter("id", id).getSingleResult();
    }

    /** Failed events for this file: the payload of an event names the path or the id of what it is about. */
    private List<DeadLetter> deadLetters(String path, Rows rows, Item item) {
        List<String> needles = new ArrayList<>();
        // A JSON payload escapes nothing that a path usually holds, but it does escape a quote or a backslash.
        needles.add(path.replace("\\", "\\\\").replace("\"", "\\\""));
        if (rows.mediaFile() != null) {
            needles.add(rows.mediaFile().id().toString());
        }
        if (rows.image() != null) {
            needles.add(rows.image().id().toString());
        }
        if (rows.photoAssetId() != null) {
            needles.add(rows.photoAssetId().toString());
        }
        if (rows.gameId() != null) {
            needles.add(rows.gameId().toString());
        }
        if (item != null) {
            needles.add(item.id().toString());
        }
        try {
            return deadLetterService.list(DEAD_LETTER_WINDOW).stream()
                    .filter(letter -> letter.payload() != null && needles.stream().anyMatch(letter.payload()::contains))
                    .limit(MAX_DEAD_LETTERS).toList();
        } catch (RuntimeException e) {
            // RabbitMQ being unreachable must not hide what the database and the storage say.
            log.warn("Could not read the dead-letter queue for a path diagnosis: {}", e.toString());
            return List.of();
        }
    }
}

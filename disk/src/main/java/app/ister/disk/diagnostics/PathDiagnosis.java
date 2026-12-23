package app.ister.disk.diagnostics;

import app.ister.core.enums.LibraryType;
import app.ister.core.enums.StorageKind;
import app.ister.core.service.DeadLetter;
import app.ister.disk.upload.UploadDtos.Recognition;
import com.fasterxml.jackson.annotation.JsonInclude;

import java.time.Instant;
import java.util.List;
import java.util.UUID;

/**
 * Everything the server knows about one library path, from the file on the storage to the
 * metadata of the item it became: the answer to "why is this file not (properly) in the library".
 *
 * @param answeredBy      the node that answered
 * @param servingNode     the node that holds the directory's storage, with its url
 * @param storageChecked  whether {@code answeredBy} could look at the storage itself; when false,
 *                        {@code file} is null and the same question belongs at {@code servingNodeUrl}
 * @param file            what is on the storage
 * @param scan            what a scan makes of the path
 * @param rows            what the database has for the path
 * @param item            the library item the file belongs to, with its metadata and artwork
 * @param deadLetters     dead-lettered events that mention the path or one of the ids above
 */
@JsonInclude(JsonInclude.Include.NON_NULL)
public record PathDiagnosis(UUID directoryId, String directoryName, UUID libraryId, LibraryType libraryType,
                            StorageKind storageKind, String path, String relativePath,
                            String answeredBy, String servingNode, String servingNodeUrl, boolean storageChecked,
                            StoredFile file, ScanVerdict scan, Rows rows, Item item, List<DeadLetter> deadLetters) {

    public record StoredFile(boolean exists, boolean directory, Long size, Instant lastModified) {
    }

    public enum ScanOutcome {
        /** A scanner takes the file: a scan creates or keeps its row. */
        PICKED_UP,
        /** The folder itself is one the scan descends into. */
        FOLDER_SCANNED,
        /** The folder, or a folder above the file, is at a level the scan does not descend into; see {@code prunedAt}. */
        FOLDER_NOT_SCANNED,
        /** No scanner of this library type takes this kind of file here. */
        UNSUPPORTED_FILE,
        /** A file inside a folder-form game: it has no row of its own, the game's marker file carries the tree. */
        GAME_TREE_FILE
    }

    /**
     * @param prunedAt    the first folder on the way down that the scan skips, relative to the directory
     * @param scanners    the scanners that take the file
     * @param recognition what the path parsers read from the path
     */
    @JsonInclude(JsonInclude.Include.NON_NULL)
    public record ScanVerdict(ScanOutcome outcome, String prunedAt, List<String> scanners, Recognition recognition) {
    }

    /** At most one of these is set for a path; none means the scan never registered it. */
    @JsonInclude(JsonInclude.Include.NON_NULL)
    public record Rows(MediaFileRow mediaFile, ImageRow image, OtherFileRow otherFile, UUID photoAssetId, UUID gameId) {
        public boolean none() {
            return mediaFile == null && image == null && otherFile == null && photoAssetId == null && gameId == null;
        }
    }

    public record MediaFileRow(UUID id, long size, long durationInMilliseconds, long streams, Instant dateCreated) {
    }

    @JsonInclude(JsonInclude.Include.NON_NULL)
    public record ImageRow(UUID id, String type, String source, boolean blurHash, String ownerType, UUID ownerId) {
    }

    public record OtherFileRow(UUID id, String type) {
    }

    /**
     * @param type     MOVIE, EPISODE, TRACK, BOOK, CHAPTER, PODCAST_EPISODE or GAME
     * @param metadata one entry per stored language
     * @param images   number of images per type
     */
    public record Item(String type, UUID id, List<MetadataRow> metadata, List<ImageCount> images) {
    }

    @JsonInclude(JsonInclude.Include.NON_NULL)
    public record MetadataRow(String language, String title, boolean description, String source, String sourceUri) {
    }

    public record ImageCount(String type, long count) {
    }
}

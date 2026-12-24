package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.storage.ObjectRef;
import app.ister.core.storage.ObjectStore;
import app.ister.core.storage.ObjectStoreRegistry;
import lombok.extern.slf4j.Slf4j;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Objects;

/**
 * Lists what sits directly in one folder of a library directory, on local disk or S3 alike. For
 * handlers that re-ingest a single folder's files without a full library scan.
 */
@Slf4j
public final class DirectoryFileLister {

    private DirectoryFileLister() {
    }

    /**
     * The entries directly in {@code folderPath} (not recursive; on S3 only objects, on local disk
     * subdirectories too, with {@code regularFile} false). Empty when the folder is absent or
     * cannot be listed.
     */
    public static List<ScanEntry> listShallow(DirectoryEntity dir, String folderPath, ObjectStoreRegistry objectStoreRegistry) {
        if (dir.isS3()) {
            try {
                ObjectStore store = objectStoreRegistry.forDirectory(dir);
                return store.listShallow(ObjectRef.parse(folderPath).key() + "/").objects().stream()
                        .map(o -> new ScanEntry(store.uri(o.key()), true, o.size(), o.lastModified()))
                        .toList();
            } catch (RuntimeException e) {
                log.warn("Could not list prefix {}: {}", folderPath, e.getMessage());
                return List.of();
            }
        }
        Path local = Path.of(folderPath);
        if (!Files.isDirectory(local)) {
            return List.of();
        }
        try (var files = Files.list(local)) {
            return files.map(file -> {
                try {
                    return new ScanEntry(file.toString(), Files.isRegularFile(file), Files.size(file),
                            Files.getLastModifiedTime(file).toInstant());
                } catch (IOException e) {
                    log.warn("Could not read {}: {}", file, e.getMessage());
                    return null;
                }
            }).filter(Objects::nonNull).toList();
        } catch (IOException e) {
            log.warn("Could not list directory {}: {}", folderPath, e.getMessage());
            return List.of();
        }
    }
}

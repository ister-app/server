package app.ister.core.storage;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.enums.LibraryType;
import app.ister.core.repository.DirectoryRepository;
import lombok.RequiredArgsConstructor;
import org.springframework.stereotype.Component;

import java.util.List;
import java.util.Optional;

/**
 * Where photo uploads land: the directory named by {@code app.ister.photos.upload-directory},
 * else the first directory of a PHOTO library. Shared by the upload endpoints (disk) and the
 * GraphQL config the clients read (api), so both name the same node.
 */
@Component
@RequiredArgsConstructor
public class PhotoUploadTarget {
    private final DirectoryRepository directoryRepository;
    private final LibraryWriteStoreResolver storeResolver;
    private final PhotoProperties properties;

    public List<DirectoryEntity> photoDirectories() {
        return directoryRepository.findLibraryDirectoriesByLibraryType(LibraryType.PHOTO);
    }

    public Optional<DirectoryEntity> directory() {
        List<DirectoryEntity> directories = photoDirectories();
        String configured = properties.getUploadDirectory();
        if (configured != null && !configured.isBlank()) {
            return directories.stream().filter(d -> d.getName().equals(configured.strip())).findFirst();
        }
        return directories.stream().findFirst();
    }

    /** The URL of the node a client sends its uploads to; empty without a PHOTO library. */
    public Optional<String> nodeUrl() {
        return directory().map(storeResolver::servingNode).map(NodeEntity::getUrl);
    }
}

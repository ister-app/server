package app.ister.disk.scanner;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.enums.LibraryType;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.service.AlbumMergeService;
import lombok.RequiredArgsConstructor;
import org.springframework.stereotype.Component;
import org.springframework.transaction.annotation.Propagation;
import org.springframework.transaction.annotation.Transactional;

/**
 * Corrects albums from before {@link MusicPathObject} read the year in front of a format:
 * {@code Album (2015) [FLAC]} became an album named "Album (2015)" without a year. The scanners now
 * look for "Album" from 2015, so without this a track added to the folder would start a second album.
 */
@Component
@RequiredArgsConstructor
public class AlbumFolderNames {

    private final AlbumRepository albumRepository;
    private final MediaFileRepository mediaFileRepository;
    private final AlbumMergeService albumMergeService;

    /**
     * In a transaction of its own, before the scan: the scan's lasts as long as the walk, and the
     * files it finds are handled meanwhile by consumers that look the album up.
     */
    @Transactional(propagation = Propagation.REQUIRES_NEW)
    public void correct(DirectoryEntity directory) {
        LibraryEntity library = directory.getLibraryEntity();
        if (library == null || library.getLibraryType() != LibraryType.MUSIC) {
            return;
        }
        for (AlbumEntity album : albumRepository.findWithYearInName(library.getId())) {
            mediaFileRepository.findByTrackEntity_AlbumEntityId(album.getId()).stream()
                    .filter(file -> directory.getId().equals(file.getDirectoryEntityId()))
                    .findFirst()
                    .ifPresent(file -> correct(album, directory, file));
        }
    }

    private void correct(AlbumEntity album, DirectoryEntity directory, MediaFileEntity file) {
        MusicPathObject folder = new MusicPathObject(directory.getPath(), file.getPath(), false);
        // Only a name that is wrong in this very way; "Live (2015)" may well be what an album is called.
        if (album.getName().equals(folder.getAlbumName() + " (" + folder.getAlbumYear() + ")")) {
            albumMergeService.rename(album, folder.getAlbumName(), folder.getAlbumYear());
        }
    }
}

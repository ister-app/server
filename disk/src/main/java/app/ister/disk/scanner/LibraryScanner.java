package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.OrphanTrackCleanupService;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.disk.scanner.scanners.AudioScanner;
import app.ister.disk.scanner.scanners.ComicScanner;
import app.ister.disk.scanner.scanners.GameScanner;
import app.ister.disk.scanner.scanners.EpubScanner;
import app.ister.disk.scanner.scanners.ImageScanner;
import app.ister.disk.scanner.scanners.MediaFileScanner;
import app.ister.disk.scanner.scanners.NfoScanner;
import app.ister.disk.scanner.scanners.PhotoScanner;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.disk.scanner.scanners.SubtitleScanner;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;

import java.io.IOException;
import java.nio.file.FileVisitOption;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.EnumSet;

@Component
@Slf4j
@RequiredArgsConstructor
public class LibraryScanner {
    private final MessageSender messageSender;
    private final MediaFileScanner mediaFileScanner;
    private final ImageScanner imageScanner;
    private final NfoScanner nfoScanner;
    private final SubtitleScanner subtitleScanner;
    private final AudioScanner audioScanner;
    private final EpubScanner epubScanner;
    private final ComicScanner comicScanner;
    private final GameScanner gameScanner;
    private final PhotoScanner photoScanner;
    private final PhotoAssetRepository photoAssetRepository;
    private final ImageRepository imageRepository;
    private final MediaFileRepository mediaFileRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final ObjectStoreRegistry objectStoreRegistry;
    private final OrphanTrackCleanupService orphanTrackCleanupService;
    private final AlbumFolderNames albumFolderNames;
    private final UnfinishedAnalysis unfinishedAnalysis;

    public void scanDirectory(DirectoryEntity directoryEntity) throws IOException {
        if (directoryEntity.isS3()) {
            scanS3Directory(directoryEntity);
        } else {
            scanDirectory(Path.of(directoryEntity.getPath()), directoryEntity);
        }
    }

    public void scanDirectory(Path path, DirectoryEntity directoryEntity) throws IOException {
        log.debug("Log: {}", path);
        albumFolderNames.correct(directoryEntity);
        ScannedCache scannedCache = new ScannedCache(directoryEntity, imageRepository, mediaFileRepository, otherPathFileRepository, photoAssetRepository);
        Files.walkFileTree(path, EnumSet.of(FileVisitOption.FOLLOW_LINKS), Integer.MAX_VALUE, new AnalyzerSimpleFileVisitor(directoryEntity, scannedCache, messageSender, scanners()));
        finish(directoryEntity, scannedCache);
    }

    private void scanS3Directory(DirectoryEntity directoryEntity) {
        log.debug("Scanning S3 directory {} ({})", directoryEntity.getName(), directoryEntity.getPath());
        albumFolderNames.correct(directoryEntity);
        ScannedCache scannedCache = new ScannedCache(directoryEntity, imageRepository, mediaFileRepository, otherPathFileRepository, photoAssetRepository);
        new S3LibraryScanner(directoryEntity, objectStoreRegistry.forDirectory(directoryEntity),
                new ScanEntryDispatcher(directoryEntity, scannedCache, messageSender, scanners())).scan();
        finish(directoryEntity, scannedCache);
    }

    private void finish(DirectoryEntity directoryEntity, ScannedCache scannedCache) {
        scannedCache.removeNotScannedFilesFromDatabase();
        orphanTrackCleanupService.cleanUp(directoryEntity.getLibraryEntity());
        unfinishedAnalysis.requestAgain(directoryEntity);
    }

    private Scanners scanners() {
        return new Scanners(mediaFileScanner, imageScanner, nfoScanner, subtitleScanner, audioScanner, epubScanner, comicScanner, gameScanner, photoScanner);
    }
}

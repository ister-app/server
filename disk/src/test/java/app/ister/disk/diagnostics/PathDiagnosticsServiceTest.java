package app.ister.disk.diagnostics;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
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
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.ObjectStat;
import app.ister.disk.diagnostics.PathDiagnosis.ScanOutcome;
import app.ister.disk.scanner.Scanners;
import app.ister.disk.scanner.scanners.AudioScanner;
import app.ister.disk.scanner.scanners.ComicScanner;
import app.ister.disk.scanner.scanners.EpubScanner;
import app.ister.disk.scanner.scanners.GameScanner;
import app.ister.disk.scanner.scanners.ImageScanner;
import app.ister.disk.scanner.scanners.MediaFileScanner;
import app.ister.disk.scanner.scanners.NfoScanner;
import app.ister.disk.scanner.scanners.SubtitleScanner;
import jakarta.persistence.EntityManager;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

import java.time.Instant;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.Mockito.CALLS_REAL_METHODS;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

/** The verdicts against the REAL scanner and pruning decisions; rows and storage are mocked away. */
class PathDiagnosticsServiceTest {

    private final DirectoryRepository directoryRepository = mock(DirectoryRepository.class);
    private final MediaFileRepository mediaFileRepository = mock(MediaFileRepository.class);
    private final ImageRepository imageRepository = mock(ImageRepository.class);
    private final OtherPathFileRepository otherPathFileRepository = mock(OtherPathFileRepository.class);
    private final PhotoAssetRepository photoAssetRepository = mock(PhotoAssetRepository.class);
    private final GameRepository gameRepository = mock(GameRepository.class);
    private final FileAccess fileAccess = mock(FileAccess.class);
    private final LibraryWriteStoreResolver writeStoreResolver = mock(LibraryWriteStoreResolver.class);
    private final NodeService nodeService = mock(NodeService.class);
    private final DeadLetterService deadLetterService = mock(DeadLetterService.class);
    private PathDiagnosticsService service;

    @BeforeEach
    void setUp() {
        Scanners scanners = new Scanners(
                mock(MediaFileScanner.class, CALLS_REAL_METHODS), mock(ImageScanner.class, CALLS_REAL_METHODS),
                mock(NfoScanner.class, CALLS_REAL_METHODS), mock(SubtitleScanner.class, CALLS_REAL_METHODS),
                mock(AudioScanner.class, CALLS_REAL_METHODS), mock(EpubScanner.class, CALLS_REAL_METHODS),
                mock(ComicScanner.class, CALLS_REAL_METHODS), mock(GameScanner.class, CALLS_REAL_METHODS));
        service = new PathDiagnosticsService(scanners, directoryRepository, mediaFileRepository, imageRepository,
                otherPathFileRepository, photoAssetRepository, gameRepository, fileAccess, writeStoreResolver,
                nodeService, deadLetterService, mock(EntityManager.class));
        NodeEntity self = NodeEntity.builder().name("node-a").url("http://node-a").build();
        when(nodeService.getOrCreateNodeEntityForThisNode()).thenReturn(self);
        when(writeStoreResolver.servingNode(any())).thenReturn(self);
        when(writeStoreResolver.canWrite(any())).thenReturn(true);
    }

    private DirectoryEntity directory(LibraryType type, String path) {
        DirectoryEntity directory = DirectoryEntity.builder()
                .name(type.name().toLowerCase()).path(path).directoryType(DirectoryType.LIBRARY)
                .libraryEntity(LibraryEntity.builder().name(type.name()).libraryType(type).build())
                .build();
        directory.setId(UUID.randomUUID());
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        return directory;
    }

    private void onStorage(DirectoryEntity directory, String path) throws Exception {
        when(fileAccess.stat(directory, path)).thenReturn(Optional.of(new ObjectStat(path, 4096, Instant.EPOCH, null, null)));
    }

    @Test
    void anEpisodeThatExistsIsPickedUpAndItsPathIsRead() throws Exception {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");
        String path = "/media/shows/The Show (2019)/Season 01/The.Show.s01e02.mkv";
        onStorage(shows, path);

        PathDiagnosis diagnosis = service.diagnose(shows.getId(), "The Show (2019)/Season 01/The.Show.s01e02.mkv");

        assertThat(diagnosis.path()).isEqualTo(path);
        assertThat(diagnosis.relativePath()).isEqualTo("The Show (2019)/Season 01/The.Show.s01e02.mkv");
        assertThat(diagnosis.storageChecked()).isTrue();
        assertThat(diagnosis.file().exists()).isTrue();
        assertThat(diagnosis.file().size()).isEqualTo(4096);
        assertThat(diagnosis.scan().outcome()).isEqualTo(ScanOutcome.PICKED_UP);
        assertThat(diagnosis.scan().scanners()).hasSize(1);
        assertThat(diagnosis.scan().recognition().season()).isEqualTo(1);
        assertThat(diagnosis.scan().recognition().episodes()).containsExactly(2);
        assertThat(diagnosis.rows()).as("never scanned: no row").isNull();
        assertThat(diagnosis.item()).isNull();
        assertThat(diagnosis.answeredBy()).isEqualTo("node-a");
    }

    @Test
    void aFileBelowAFolderTheScanSkipsNamesThatFolder() {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");

        PathDiagnosis diagnosis = service.diagnose(shows.getId(),
                "/media/shows/The Show/Season 01/The.Show.s01e01.mkv");

        assertThat(diagnosis.file().exists()).isFalse();
        assertThat(diagnosis.scan().outcome()).isEqualTo(ScanOutcome.FOLDER_NOT_SCANNED);
        assertThat(diagnosis.scan().prunedAt()).as("a show folder needs its year").isEqualTo("The Show");
    }

    @Test
    void aFolderItselfIsJudgedByThePruning() {
        DirectoryEntity games = directory(LibraryType.GAME, "/media/games");
        when(fileAccess.isDirectory("/media/games/gbc/Tetris (1989)")).thenReturn(true);
        when(fileAccess.isDirectory("/media/games/gbc/Tetris (1989)/extras")).thenReturn(true);

        assertThat(service.diagnose(games.getId(), "gbc/Tetris (1989)").scan().outcome()).isEqualTo(ScanOutcome.FOLDER_SCANNED);
        PathDiagnosis deep = service.diagnose(games.getId(), "gbc/Tetris (1989)/extras");
        assertThat(deep.scan().prunedAt()).isEqualTo("gbc/Tetris (1989)/extras");
        assertThat(deep.scan().outcome()).isEqualTo(ScanOutcome.FOLDER_NOT_SCANNED);
        assertThat(deep.file().directory()).isTrue();
    }

    @Test
    void aFileNoScannerTakesIsUnsupported() {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");

        PathDiagnosis diagnosis = service.diagnose(shows.getId(), "The Show (2019)/Season 01/notes.txt");

        assertThat(diagnosis.scan().outcome()).isEqualTo(ScanOutcome.UNSUPPORTED_FILE);
    }

    @Test
    void anotherNodeAnswersFromTheDatabaseAndPointsAtTheServingNode() throws Exception {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");
        when(writeStoreResolver.canWrite(shows)).thenReturn(false);
        when(writeStoreResolver.servingNode(shows)).thenReturn(NodeEntity.builder().name("node-b").url("http://node-b").build());

        PathDiagnosis diagnosis = service.diagnose(shows.getId(), "The Show (2019)/Season 01/The.Show.s01e02.mkv");

        assertThat(diagnosis.storageChecked()).isFalse();
        assertThat(diagnosis.file()).isNull();
        assertThat(diagnosis.servingNodeUrl()).isEqualTo("http://node-b");
        assertThat(diagnosis.scan().outcome()).isEqualTo(ScanOutcome.PICKED_UP);
        verify(fileAccess, never()).stat(any(), any());
    }

    @Test
    void withoutADirectoryTheLongestMatchingRootIsTaken() {
        DirectoryEntity outer = directory(LibraryType.MOVIE, "/media");
        DirectoryEntity inner = directory(LibraryType.SHOW, "/media/shows");
        when(directoryRepository.findByDirectoryType(DirectoryType.LIBRARY)).thenReturn(List.of(outer, inner));

        assertThat(service.diagnose(null, "/media/shows/The Show (2019)/Season 01/a.s01e01.mkv").directoryId())
                .isEqualTo(inner.getId());
        assertThatThrownBy(() -> service.diagnose(null, "/elsewhere/a.mkv")).isInstanceOf(IllegalArgumentException.class);
        // "/media/showsX" is not inside "/media/shows"
        assertThat(service.diagnose(null, "/media/showsX/a.mkv").directoryId()).isEqualTo(outer.getId());
    }

    @Test
    void aRelativePathMayNotClimbOutOfTheDirectory() {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");

        UUID id = shows.getId();

        assertThatThrownBy(() -> service.diagnose(id, "../movies/a.mkv")).isInstanceOf(IllegalArgumentException.class);
        assertThatThrownBy(() -> service.diagnose(id, " ")).isInstanceOf(IllegalArgumentException.class);
    }

    @Test
    void deadLettersThatMentionThePathAreReportedAndABrokenQueueIsNot() {
        DirectoryEntity shows = directory(LibraryType.SHOW, "/media/shows");
        String path = "/media/shows/The Show (2019)/Season 01/The.Show.s01e02.mkv";
        DeadLetter mine = new DeadLetter("a", "MediaFileFoundData", "q", "boom", null, null, "{\"path\":\"" + path + "\"}");
        DeadLetter other = new DeadLetter("b", "MediaFileFoundData", "q", "boom", null, null, "{\"path\":\"/else\"}");
        when(deadLetterService.list(anyInt())).thenReturn(List.of(mine, other));

        assertThat(service.diagnose(shows.getId(), path).deadLetters()).containsExactly(mine);

        when(deadLetterService.list(anyInt())).thenThrow(new IllegalStateException("rabbit down"));
        assertThat(service.diagnose(shows.getId(), path).deadLetters()).isEmpty();
    }
}

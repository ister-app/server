package app.ister.disk.scanner.scanners;

import app.ister.core.entity.BaseEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.PhotoKind;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.eventdata.PhotoFileFoundData;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.ObjectStat;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.io.IOException;
import java.time.Instant;
import java.time.LocalDateTime;
import java.time.ZoneId;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.inOrder;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoScannerTest {

    private static final String ROOT = "/photos";

    @Mock
    private PhotoRootRepository photoRootRepository;
    @Mock
    private PhotoAssetRepository photoAssetRepository;
    @Mock
    private PhotoAlbumAssetRepository photoAlbumAssetRepository;
    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private MessageSender messageSender;
    @Mock
    private FileAccess fileAccess;

    @InjectMocks
    private PhotoScanner subject;

    private DirectoryEntity directory;

    @BeforeEach
    void setUp() {
        directory = directory(LibraryType.PHOTO);
    }

    private static DirectoryEntity directory(LibraryType type) {
        DirectoryEntity entity = DirectoryEntity.builder().name("photos").path(ROOT)
                .libraryEntity(type == null ? null : LibraryEntity.builder().name("Library").libraryType(type).build()).build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private PhotoRootEntity root(String name, UUID albumId) {
        PhotoRootEntity root = PhotoRootEntity.builder().directoryEntityId(directory.getId()).name(name)
                .photoAlbumEntityId(albumId).build();
        root.setId(UUID.randomUUID());
        when(photoRootRepository.findByDirectoryEntityIdAndName(directory.getId(), name)).thenReturn(Optional.of(root));
        return root;
    }

    /** The repository hands out an id, like the database does. */
    private void savingAssignsAnId() {
        when(photoAssetRepository.save(any())).thenAnswer(call -> {
            PhotoAssetEntity asset = call.getArgument(0);
            asset.setId(UUID.randomUUID());
            return asset;
        });
    }

    private void modifiedAt(String path, Instant modified) throws IOException {
        when(fileAccess.stat(directory, path)).thenReturn(Optional.of(new ObjectStat(path, 10, modified, null, null)));
    }

    @Test
    void aNonEmptyRegularFileWithAPhotoOrVideoExtensionIsAnalyzable() {
        assertThat(subject.analyzable(ROOT + "/anna/a.JPG", true, 10)).isTrue();
        assertThat(subject.analyzable(ROOT + "/anna/clip.mov", true, 10)).isTrue();
        assertThat(subject.analyzable(ROOT + "/anna/raw.dng", true, 10)).isTrue();

        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", false, 10)).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", true, 0)).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/notes.txt", true, 10)).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/.a.jpg", true, 10)).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/noextension", true, 10)).isFalse();
    }

    @Test
    void onlyAPhotoLibraryMakesAPictureAPhoto() {
        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", true, directory)).isTrue();
        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", false, directory)).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/a.nfo", true, directory)).isFalse();
        // a cover in a movie library is not a photo
        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", true, directory(LibraryType.MOVIE))).isFalse();
        assertThat(subject.analyzable(ROOT + "/anna/a.jpg", true, directory(null))).isFalse();
    }

    @Test
    void aFileThatIsNoPhotoIsNotRegistered() {
        assertThat(subject.register(directory, ROOT + "/anna/notes.txt", 10, null)).isNull();
        assertThat(subject.analyze(directory, ROOT + "/anna/notes.txt", true, 10)).isEmpty();

        verifyNoInteractions(photoAssetRepository, photoRootRepository, messageSender);
    }

    @Test
    void aNewImageIsRegisteredFromItsPathAndQueuedForReading() throws IOException {
        String path = ROOT + "/anna/2024/05/IMG_20240501_123456.jpg";
        PhotoRootEntity root = root("anna", null);
        modifiedAt(path, Instant.parse("2020-01-01T00:00:00Z"));
        savingAssignsAnId();
        UUID uploader = UUID.randomUUID();

        PhotoAssetEntity asset = subject.register(directory, path, 4_096, uploader);

        assertThat(asset.getDirectoryEntityId()).isEqualTo(directory.getId());
        assertThat(asset.getPath()).isEqualTo(path);
        assertThat(asset.getPhotoRootEntityId()).isEqualTo(root.getId());
        assertThat(asset.getFolder()).isEqualTo("anna/2024/05");
        assertThat(asset.getFileName()).isEqualTo("IMG_20240501_123456.jpg");
        assertThat(asset.getKind()).isEqualTo(PhotoKind.IMAGE);
        assertThat(asset.getSize()).isEqualTo(4_096);
        assertThat(asset.getMimeType()).isEqualTo("image/jpeg");
        assertThat(asset.getFileLastModifiedTime()).isEqualTo(Instant.parse("2020-01-01T00:00:00Z"));
        // the date in the file name beats the modification time
        assertThat(asset.getTakenAt()).isEqualTo(LocalDateTime.of(2024, java.time.Month.MAY, 1, 12, 34, 56));
        assertThat(asset.getUploadedByUserEntityId()).isEqualTo(uploader);
        assertThat(asset.isProcessed()).isFalse();

        ArgumentCaptor<PhotoFileFoundData> event = ArgumentCaptor.forClass(PhotoFileFoundData.class);
        verify(messageSender).sendPhotoFileFound(event.capture(), org.mockito.ArgumentMatchers.eq("photos"));
        assertThat(event.getValue().getEventType()).isEqualTo(EventType.PHOTO_FILE_FOUND);
        assertThat(event.getValue().getDirectoryEntityUUID()).isEqualTo(directory.getId());
        assertThat(event.getValue().getPhotoAssetEntityUUID()).isEqualTo(asset.getId());
        assertThat(event.getValue().getPath()).isEqualTo(path);
        // an image is no media file
        verifyNoInteractions(mediaFileRepository, photoAlbumAssetRepository);
        verify(messageSender, never()).sendMediaFileFound(any(), any());
    }

    @Test
    void withoutADateInTheNameTheModificationTimeIsTheProvisionalShotDate() throws IOException {
        String path = ROOT + "/anna/holiday.png";
        root("anna", null);
        Instant modified = Instant.parse("2019-08-17T09:30:00Z");
        modifiedAt(path, modified);
        savingAssignsAnId();

        PhotoAssetEntity asset = subject.register(directory, path, 10, null);

        assertThat(asset.getTakenAt()).isEqualTo(LocalDateTime.ofInstant(modified, ZoneId.systemDefault()));
        assertThat(asset.getMimeType()).isEqualTo("image/png");
        assertThat(asset.getUploadedByUserEntityId()).isNull();
    }

    @Test
    void aFileThatCannotBeStattedIsStillRegistered() throws IOException {
        String path = ROOT + "/anna/holiday.png";
        root("anna", null);
        when(fileAccess.stat(directory, path)).thenThrow(new IOException("bucket unreachable"));
        savingAssignsAnId();
        Instant before = Instant.now();

        PhotoAssetEntity asset = subject.register(directory, path, 10, null);

        assertThat(asset.getFileLastModifiedTime()).isBetween(before, Instant.now());
        verify(messageSender).sendPhotoFileFound(any(), any());
    }

    @Test
    void aFileLooseInTheDirectoryRootBelongsToTheNamelessRoot() throws IOException {
        String path = ROOT + "/loose.jpg";
        PhotoRootEntity nameless = root("", null);
        when(fileAccess.stat(directory, path)).thenReturn(Optional.empty());
        savingAssignsAnId();

        PhotoAssetEntity asset = subject.register(directory, path, 10, null);

        assertThat(asset.getPhotoRootEntityId()).isEqualTo(nameless.getId());
        assertThat(asset.getFolder()).isEmpty();
    }

    @Test
    void aFileInAnAlbumsFolderIsPutInThatAlbum() throws IOException {
        String path = ROOT + "/albums/Summer 2024/a.jpg";
        UUID albumId = UUID.randomUUID();
        UUID uploader = UUID.randomUUID();
        PhotoRootEntity albumRoot = root("albums/Summer 2024", albumId);
        when(fileAccess.stat(directory, path)).thenReturn(Optional.empty());
        savingAssignsAnId();

        PhotoAssetEntity asset = subject.register(directory, path, 10, uploader);

        assertThat(asset.getPhotoRootEntityId()).isEqualTo(albumRoot.getId());
        assertThat(asset.getFolder()).isEqualTo("albums/Summer 2024");
        verify(photoAlbumAssetRepository).insertIfAbsent(albumId, asset.getId(), uploader);
    }

    @Test
    void aVideoAlsoGetsAMediaFileRowAndTheRegularAnalysis() throws IOException {
        String path = ROOT + "/anna/clip.mp4";
        root("anna", null);
        when(fileAccess.stat(directory, path)).thenReturn(Optional.empty());
        when(mediaFileRepository.findByDirectoryEntityAndPath(directory, path)).thenReturn(Optional.empty());
        savingAssignsAnId();

        PhotoAssetEntity asset = subject.register(directory, path, 2_000, null);

        assertThat(asset.getKind()).isEqualTo(PhotoKind.VIDEO);
        assertThat(asset.getMimeType()).isEqualTo("video/mp4");
        ArgumentCaptor<MediaFileEntity> mediaFile = ArgumentCaptor.forClass(MediaFileEntity.class);
        verify(mediaFileRepository).save(mediaFile.capture());
        assertThat(mediaFile.getValue().getPhotoAssetEntityId()).isEqualTo(asset.getId());
        assertThat(mediaFile.getValue().getDirectoryEntityId()).isEqualTo(directory.getId());
        assertThat(mediaFile.getValue().getPath()).isEqualTo(path);
        assertThat(mediaFile.getValue().getSize()).isEqualTo(2_000);

        ArgumentCaptor<MediaFileFoundData> event = ArgumentCaptor.forClass(MediaFileFoundData.class);
        var order = inOrder(messageSender);
        order.verify(messageSender).sendMediaFileFound(event.capture(), org.mockito.ArgumentMatchers.eq("photos"));
        order.verify(messageSender).sendPhotoFileFound(any(), org.mockito.ArgumentMatchers.eq("photos"));
        assertThat(event.getValue().getEventType()).isEqualTo(EventType.MEDIA_FILE_FOUND);
        assertThat(event.getValue().getDirectoryEntityUUID()).isEqualTo(directory.getId());
        assertThat(event.getValue().getPath()).isEqualTo(path);
    }

    @Test
    void aVideoWhoseMediaFileRowExistsDoesNotGetASecondOne() throws IOException {
        String path = ROOT + "/anna/clip.mov";
        root("anna", null);
        when(fileAccess.stat(directory, path)).thenReturn(Optional.empty());
        when(mediaFileRepository.findByDirectoryEntityAndPath(directory, path)).thenReturn(Optional.of(new MediaFileEntity()));
        savingAssignsAnId();

        subject.register(directory, path, 2_000, null);

        verify(mediaFileRepository, never()).save(any());
        verify(messageSender).sendMediaFileFound(any(), any());
    }

    @Test
    void aKnownFileThatWasReadIsLeftAlone() {
        String path = ROOT + "/anna/a.jpg";
        PhotoAssetEntity known = PhotoAssetEntity.builder().path(path).processed(true).build();
        known.setId(UUID.randomUUID());
        when(photoAssetRepository.findByDirectoryEntityIdAndPath(directory.getId(), path)).thenReturn(Optional.of(known));

        Optional<BaseEntity> result = subject.analyze(directory, path, true, 10);

        assertThat(result).containsSame(known);
        verify(photoAssetRepository, never()).save(any());
        verifyNoInteractions(messageSender, photoRootRepository);
    }

    @Test
    void aKnownFileThatWasNeverReadIsQueuedAgain() {
        String path = ROOT + "/anna/a.jpg";
        PhotoAssetEntity known = PhotoAssetEntity.builder().path(path).processed(false).build();
        known.setId(UUID.randomUUID());
        when(photoAssetRepository.findByDirectoryEntityIdAndPath(directory.getId(), path)).thenReturn(Optional.of(known));

        assertThat(subject.register(directory, path, 10, null)).isSameAs(known);

        ArgumentCaptor<PhotoFileFoundData> event = ArgumentCaptor.forClass(PhotoFileFoundData.class);
        verify(messageSender).sendPhotoFileFound(event.capture(), org.mockito.ArgumentMatchers.eq("photos"));
        assertThat(event.getValue().getPhotoAssetEntityUUID()).isEqualTo(known.getId());
        verify(photoAssetRepository, never()).save(any());
    }

    @Test
    void rootForCreatesTheRowOfAFolderTheScanMeetsForTheFirstTime() {
        PhotoRootEntity created = PhotoRootEntity.builder().name("bob").build();
        when(photoRootRepository.findByDirectoryEntityIdAndName(directory.getId(), "bob"))
                .thenReturn(Optional.empty(), Optional.of(created));

        assertThat(subject.rootFor(directory, "bob")).isSameAs(created);

        verify(photoRootRepository).insertIfAbsent(directory.getId(), "bob");
    }

    @Test
    void rootForReturnsAnExistingRowWithoutInserting() {
        PhotoRootEntity existing = root("anna", null);

        assertThat(subject.rootFor(directory, "anna")).isSameAs(existing);

        verify(photoRootRepository, never()).insertIfAbsent(any(), any());
    }
}

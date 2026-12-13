package app.ister.disk.photos;

import app.ister.core.EventHandlingException;
import app.ister.core.config.PhotoProperties;
import app.ister.core.config.S3Properties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.PhotoKind;
import app.ister.core.eventdata.PhotoFileFoundData;
import app.ister.core.eventdata.PhotoPlaceLookupData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.CacheStore;
import app.ister.core.storage.LocalCopy;
import app.ister.core.storage.ObjectStoreRegistry;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.transaction.PlatformTransactionManager;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.time.LocalDateTime;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandlePhotoFileFoundTest {

    private static final String CONTENT = "abc";
    private static final String SHA_OF_ABC = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    @TempDir
    Path tmp;

    private final PhotoProperties properties = new PhotoProperties();
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private PhotoAssetRepository photoAssetRepository;
    @Mock
    private ExifToolReader exifToolReader;
    @Mock
    private PhotoPreviewService previewService;
    @Mock
    private CacheDirectoryResolver cacheDirectoryResolver;
    @Mock
    private MessageSender messageSender;
    @Mock
    private CacheStore cacheStore;

    private HandlePhotoFileFound subject;
    private DirectoryEntity directory;
    private DirectoryEntity cacheDirectory;

    @BeforeEach
    void setUp() {
        // A LOCAL path needs no download: the real LocalCopy hands the file itself back.
        LocalCopy localCopy = new LocalCopy(mock(ObjectStoreRegistry.class), new S3Properties(), tmp.resolve("tmp").toString());
        subject = new HandlePhotoFileFound(directoryRepository, photoAssetRepository, exifToolReader, previewService,
                localCopy, cacheDirectoryResolver, messageSender, properties, mock(PlatformTransactionManager.class));
        directory = DirectoryEntity.builder().name("photos").path(tmp.toString()).build();
        directory.setId(UUID.randomUUID());
        cacheDirectory = DirectoryEntity.builder().name("cache").path("/cache").build();
        cacheDirectory.setId(UUID.randomUUID());
    }

    /** A file on disk with its registered, not yet read row. */
    private PhotoAssetEntity asset(String fileName, PhotoKind kind) throws IOException {
        Path file = tmp.resolve("anna").resolve(fileName);
        Files.createDirectories(file.getParent());
        Files.writeString(file, CONTENT);
        PhotoAssetEntity asset = PhotoAssetEntity.builder().directoryEntityId(directory.getId()).path(file.toString())
                .photoRootEntityId(UUID.randomUUID()).folder("anna").fileName(fileName).kind(kind)
                .size(CONTENT.length()).takenAt(LocalDateTime.of(2000, java.time.Month.JANUARY, 1, 0, 0)).build();
        asset.setId(UUID.randomUUID());
        return asset;
    }

    private PhotoFileFoundData event(PhotoAssetEntity asset) {
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.of(asset));
        return PhotoFileFoundData.builder().eventType(EventType.PHOTO_FILE_FOUND).directoryEntityUUID(directory.getId())
                .photoAssetEntityUUID(asset.getId()).path(asset.getPath()).build();
    }

    private static PhotoMetadata metadata(LocalDateTime takenAt, Long durationMs, Double latitude, Long motionLength,
                                          String contentIdentifier) {
        return new PhotoMetadata(takenAt, takenAt == null ? null : 120, 4000, 3000, durationMs, "Apple", "iPhone 15",
                "Main camera", 1.8, "1/120", 100, 6.9, latitude, latitude == null ? null : 5.1, null, motionLength,
                contentIdentifier);
    }

    /** The preview step yields a temp file that is stored in the cache; returns that temp file. */
    private Path previewStored(PhotoAssetEntity asset) throws IOException {
        Path preview = Files.writeString(tmp.resolve("preview-" + asset.getId() + ".jpg"), "jpeg");
        when(previewService.blurHash(preview)).thenReturn("LEHV6nWB2yk8");
        when(cacheDirectoryResolver.store()).thenReturn(cacheStore);
        when(cacheStore.directory()).thenReturn(cacheDirectory);
        when(cacheStore.write(anyString(), eq(preview), eq("image/jpeg")))
                .thenAnswer(call -> "/cache/" + call.getArgument(0));
        return preview;
    }

    private void noPreview(PhotoAssetEntity asset) throws IOException {
        when(previewService.previewOfImage(Path.of(asset.getPath()))).thenThrow(new IOException("vipsthumbnail exited with 1"));
    }

    @Test
    void handlesPhotoFileFound() {
        assertThat(subject.handles()).isEqualTo(EventType.PHOTO_FILE_FOUND);
    }

    @Test
    void aPhotoIsHashedReadAndGivenAPreview() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        LocalDateTime shot = LocalDateTime.of(2024, java.time.Month.MAY, 1, 12, 0);
        when(exifToolReader.read(Path.of(asset.getPath()))).thenReturn(metadata(shot, null, null, null, null));
        Path preview = previewStored(asset);
        when(previewService.previewOfImage(Path.of(asset.getPath()))).thenReturn(preview);
        when(photoAssetRepository.findSiblingsByBaseName(directory.getId(), "anna", "a.%")).thenReturn(List.of());

        subject.handle(event);

        assertThat(asset.getSha256()).isEqualTo(SHA_OF_ABC);
        assertThat(asset.getTakenAt()).isEqualTo(shot);
        assertThat(asset.getTakenAtOffsetMinutes()).isEqualTo(120);
        assertThat(asset.getWidth()).isEqualTo(4000);
        assertThat(asset.getHeight()).isEqualTo(3000);
        assertThat(asset.getMake()).isEqualTo("Apple");
        assertThat(asset.getModel()).isEqualTo("iPhone 15");
        assertThat(asset.getLens()).isEqualTo("Main camera");
        assertThat(asset.getFNumber()).isEqualTo(1.8);
        assertThat(asset.getExposureTime()).isEqualTo("1/120");
        assertThat(asset.getIso()).isEqualTo(100);
        assertThat(asset.getFocalLength()).isEqualTo(6.9);
        String id = asset.getId().toString();
        assertThat(asset.getPreviewPath()).isEqualTo("/cache/photos/" + id.substring(0, 2) + "/" + id + ".jpg");
        assertThat(asset.getPreviewDirectoryEntityId()).isEqualTo(cacheDirectory.getId());
        assertThat(asset.getBlurHash()).isEqualTo("LEHV6nWB2yk8");
        assertThat(asset.getKind()).isEqualTo(PhotoKind.IMAGE);
        assertThat(asset.isProcessed()).isTrue();
        verify(photoAssetRepository).save(asset);
        // the temp file does not outlive the handler, whatever the store did with it
        assertThat(preview).doesNotExist();
        verifyNoInteractions(messageSender);
    }

    @Test
    void aFileWithoutAShotDateKeepsTheProvisionalOne() throws IOException {
        PhotoAssetEntity asset = asset("scan.png", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(PhotoMetadata.EMPTY);
        noPreview(asset);
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(event);

        assertThat(asset.getTakenAt()).isEqualTo(LocalDateTime.of(2000, java.time.Month.JANUARY, 1, 0, 0));
        assertThat(asset.getTakenAtOffsetMinutes()).isNull();
    }

    @Test
    void aFileThatCannotBeDecodedIsStillProcessedJustWithoutAPreview() throws IOException {
        PhotoAssetEntity asset = asset("corrupt.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(PhotoMetadata.EMPTY);
        noPreview(asset);
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(event);

        assertThat(asset.isProcessed()).isTrue();
        assertThat(asset.getSha256()).isEqualTo(SHA_OF_ABC);
        assertThat(asset.getPreviewPath()).isNull();
        assertThat(asset.getPreviewDirectoryEntityId()).isNull();
        assertThat(asset.getBlurHash()).isNull();
        verify(photoAssetRepository).save(asset);
        verifyNoInteractions(cacheDirectoryResolver);
    }

    @Test
    void aMissingToolFailsTheEventInsteadOfMarkingEveryPhotoUndecodable() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(PhotoMetadata.EMPTY);
        when(previewService.previewOfImage(any())).thenThrow(
                new IOException("Cannot run program \"vipsthumbnail\": error=2, No such file or directory"));

        assertThatThrownBy(() -> subject.handle(event))
                .isInstanceOf(EventHandlingException.class)
                .hasMessageContaining(asset.getPath())
                .hasCauseInstanceOf(IOException.class);

        assertThat(asset.isProcessed()).isFalse();
        verify(photoAssetRepository, never()).save(any());
    }

    @Test
    void aFileDeletedSinceTheScanIsLeftToTheNextScan() throws IOException {
        PhotoAssetEntity asset = asset("gone.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenThrow(new NoSuchFileException(asset.getPath()));

        subject.handle(event);

        assertThat(asset.isProcessed()).isFalse();
        verify(photoAssetRepository, never()).save(any());
    }

    @Test
    void anEventForAnAssetOrDirectoryThatIsGoneIsSkipped() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE);
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.empty());
        PhotoFileFoundData event = PhotoFileFoundData.builder().eventType(EventType.PHOTO_FILE_FOUND)
                .directoryEntityUUID(directory.getId()).photoAssetEntityUUID(asset.getId()).path(asset.getPath()).build();

        subject.handle(event);

        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.empty());
        subject.handle(event);

        verifyNoInteractions(exifToolReader, previewService);
        verify(photoAssetRepository, never()).save(any());
    }

    @Test
    void aVideosPreviewIsAFrameOneSecondInButNeverPastTheMiddleOfAShortClip() throws IOException {
        PhotoAssetEntity longVideo = asset("long.mp4", PhotoKind.VIDEO);
        PhotoFileFoundData longEvent = event(longVideo);
        when(exifToolReader.read(Path.of(longVideo.getPath()))).thenReturn(metadata(null, 60_000L, null, null, null));
        when(previewService.previewOfVideo(anyString(), anyLong())).thenThrow(new IOException("no frame"));
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(longEvent);

        verify(previewService).previewOfVideo(longVideo.getPath(), 1_000);
        assertThat(longVideo.getDurationMs()).isEqualTo(60_000);

        PhotoAssetEntity shortClip = asset("short.mov", PhotoKind.VIDEO);
        PhotoFileFoundData shortEvent = event(shortClip);
        when(exifToolReader.read(Path.of(shortClip.getPath()))).thenReturn(metadata(null, 600L, null, null, null));
        subject.handle(shortEvent);
        verify(previewService).previewOfVideo(shortClip.getPath(), 300);

        PhotoAssetEntity unknownLength = asset("unknown.mkv", PhotoKind.VIDEO);
        PhotoFileFoundData unknownEvent = event(unknownLength);
        when(exifToolReader.read(Path.of(unknownLength.getPath()))).thenReturn(PhotoMetadata.EMPTY);
        subject.handle(unknownEvent);
        verify(previewService).previewOfVideo(unknownLength.getPath(), 0);
    }

    @Test
    void aGoogleMotionPhotoBecomesLiveWithTheClipAtTheEndOfTheFile() throws IOException {
        PhotoAssetEntity asset = asset("PXL_1.MP.jpg", PhotoKind.IMAGE);
        asset.setSize(1_000);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(metadata(null, null, null, 300L, null));
        noPreview(asset);

        subject.handle(event);

        assertThat(asset.getKind()).isEqualTo(PhotoKind.LIVE);
        assertThat(asset.getMotionOffset()).isEqualTo(700);
        assertThat(asset.getMotionLength()).isEqualTo(300);
        // it carries its own clip: no second file is looked for
        verify(photoAssetRepository, never()).findSiblingsByBaseName(any(), any(), any());
    }

    @Test
    void aMotionLengthThatDoesNotFitTheFileIsIgnored() throws IOException {
        PhotoAssetEntity asset = asset("odd.jpg", PhotoKind.IMAGE);
        asset.setSize(300);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(metadata(null, null, null, 300L, null));
        noPreview(asset);
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(event);

        assertThat(asset.getKind()).isEqualTo(PhotoKind.IMAGE);
        assertThat(asset.getMotionOffset()).isNull();
        assertThat(asset.getMotionLength()).isNull();
    }

    @Test
    void aPhotoWithCoordinatesIsQueuedForItsPlaceNameWhenAGeocoderIsConfigured() throws IOException {
        properties.getGeocoder().setUrl("http://photon/api");
        PhotoAssetEntity asset = asset("geo.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(metadata(null, null, 52.2, null, null));
        noPreview(asset);
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(event);

        assertThat(asset.getLatitude()).isEqualTo(52.2);
        assertThat(asset.getLongitude()).isEqualTo(5.1);
        ArgumentCaptor<PhotoPlaceLookupData> lookup = ArgumentCaptor.forClass(PhotoPlaceLookupData.class);
        verify(messageSender).sendPhotoPlaceLookup(lookup.capture());
        assertThat(lookup.getValue().getEventType()).isEqualTo(EventType.PHOTO_PLACE_LOOKUP);
        assertThat(lookup.getValue().getPhotoAssetEntityUUID()).isEqualTo(asset.getId());
    }

    @Test
    void noPlaceLookupWithoutAGeocoderOrWhenThePlaceIsKnown() throws IOException {
        PhotoAssetEntity withoutGeocoder = asset("geo.jpg", PhotoKind.IMAGE);
        PhotoFileFoundData first = event(withoutGeocoder);
        when(exifToolReader.read(any())).thenReturn(metadata(null, null, 52.2, null, null));
        when(previewService.previewOfImage(any())).thenThrow(new IOException("vipsthumbnail exited with 1"));
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(first);

        properties.getGeocoder().setUrl("http://photon/api");
        PhotoAssetEntity placed = asset("placed.jpg", PhotoKind.IMAGE);
        placed.setPhotoPlaceEntityId(UUID.randomUUID());
        subject.handle(event(placed));

        verifyNoInteractions(messageSender);
    }

    // ---- live photos ---------------------------------------------------------------------------

    @Test
    void theStillOfAnAppleLivePhotoFindsItsClipByContentIdentifier() throws IOException {
        PhotoAssetEntity still = asset("IMG_1.heic", PhotoKind.IMAGE);
        PhotoAssetEntity clip = asset("IMG_E1.mov", PhotoKind.VIDEO);
        clip.setContentIdentifier("content-1");
        clip.setProcessed(true);
        PhotoAssetEntity unread = asset("IMG_1 copy.mov", PhotoKind.VIDEO);
        unread.setContentIdentifier("content-1");
        PhotoFileFoundData event = event(still);
        when(exifToolReader.read(any())).thenReturn(metadata(null, null, null, null, "content-1"));
        noPreview(still);
        when(photoAssetRepository.findByPhotoRootEntityIdAndContentIdentifier(still.getPhotoRootEntityId(), "content-1"))
                .thenReturn(List.of(still, unread, clip));
        when(photoAssetRepository.findSiblingsByBaseName(directory.getId(), "anna", "img\\_1.%")).thenReturn(List.of(still));

        subject.handle(event);

        assertThat(still.getKind()).isEqualTo(PhotoKind.LIVE);
        assertThat(clip.getLiveParentId()).isEqualTo(still.getId());
        // a clip that was not read yet pairs itself when its own event runs
        assertThat(unread.getLiveParentId()).isNull();
        verify(photoAssetRepository).save(clip);
    }

    @Test
    void theClipOfALivePhotoFindsItsStillByNameWhenItIsShortEnough() throws IOException {
        PhotoAssetEntity clip = asset("IMG_2.MOV", PhotoKind.VIDEO);
        PhotoAssetEntity still = asset("IMG_2.JPG", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(clip);
        when(exifToolReader.read(any())).thenReturn(metadata(null, 2_800L, null, null, null));
        when(previewService.previewOfVideo(anyString(), anyLong())).thenThrow(new IOException("no frame"));
        when(photoAssetRepository.findSiblingsByBaseName(directory.getId(), "anna", "img\\_2.%"))
                .thenReturn(List.of(clip, still));

        subject.handle(event);

        assertThat(clip.getLiveParentId()).isEqualTo(still.getId());
        assertThat(still.getKind()).isEqualTo(PhotoKind.LIVE);
        assertThat(clip.getKind()).isEqualTo(PhotoKind.VIDEO);
        verify(photoAssetRepository).save(still);
    }

    @Test
    void aLongVideoNextToASameNamedPhotoStaysAVideoOfItsOwn() throws IOException {
        PhotoAssetEntity video = asset("IMG_3.MOV", PhotoKind.VIDEO);
        PhotoAssetEntity photo = asset("IMG_3.JPG", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(video);
        when(exifToolReader.read(any())).thenReturn(metadata(null, HandlePhotoFileFound.LIVE_CLIP_MAX_MS + 1, null, null, null));
        when(previewService.previewOfVideo(anyString(), anyLong())).thenThrow(new IOException("no frame"));
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of(photo));

        subject.handle(event);

        assertThat(video.getLiveParentId()).isNull();
        assertThat(photo.getKind()).isEqualTo(PhotoKind.IMAGE);
        verify(photoAssetRepository, never()).save(photo);
    }

    @Test
    void aClipWithAnotherContentIdentifierIsNotPairedByNameAlone() throws IOException {
        PhotoAssetEntity clip = asset("IMG_4.MOV", PhotoKind.VIDEO);
        PhotoAssetEntity still = asset("IMG_4.HEIC", PhotoKind.IMAGE);
        still.setContentIdentifier("content-of-the-still");
        PhotoFileFoundData event = event(clip);
        when(exifToolReader.read(any())).thenReturn(metadata(null, 2_000L, null, null, "content-of-the-clip"));
        when(previewService.previewOfVideo(anyString(), anyLong())).thenThrow(new IOException("no frame"));
        when(photoAssetRepository.findByPhotoRootEntityIdAndContentIdentifier(clip.getPhotoRootEntityId(), "content-of-the-clip"))
                .thenReturn(List.of(clip));
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of(still));

        subject.handle(event);

        assertThat(clip.getLiveParentId()).isNull();
        assertThat(still.getKind()).isEqualTo(PhotoKind.IMAGE);
    }

    @Test
    void aClipThatAlreadyHasItsStillIsNotPairedAgain() throws IOException {
        PhotoAssetEntity clip = asset("IMG_5.MOV", PhotoKind.VIDEO);
        UUID parent = UUID.randomUUID();
        clip.setLiveParentId(parent);
        PhotoFileFoundData event = event(clip);
        when(exifToolReader.read(any())).thenReturn(metadata(null, 2_000L, null, null, null));
        when(previewService.previewOfVideo(anyString(), anyLong())).thenThrow(new IOException("no frame"));

        subject.handle(event);

        assertThat(clip.getLiveParentId()).isEqualTo(parent);
        verify(photoAssetRepository, never()).findSiblingsByBaseName(any(), any(), any());
    }

    @Test
    void likeWildcardsInAFileNameAreEscapedInTheSiblingSearch() throws IOException {
        PhotoAssetEntity asset = asset("100%_done\\x.JPG", PhotoKind.IMAGE);
        PhotoFileFoundData event = event(asset);
        when(exifToolReader.read(any())).thenReturn(PhotoMetadata.EMPTY);
        noPreview(asset);
        when(photoAssetRepository.findSiblingsByBaseName(any(), any(), any())).thenReturn(List.of());

        subject.handle(event);

        verify(photoAssetRepository).findSiblingsByBaseName(directory.getId(), "anna", "100\\%\\_done\\\\x.%");
    }

    @Test
    void persistOfAnAssetThatWasDeletedMeanwhileDoesNothing() {
        UUID id = UUID.randomUUID();
        when(photoAssetRepository.findById(id)).thenReturn(Optional.empty());

        subject.persist(id, new HandlePhotoFileFound.Result(SHA_OF_ABC, PhotoMetadata.EMPTY, null, null, null));
        subject.persist(id, null);

        verify(photoAssetRepository, never()).save(any());
    }

    @Test
    void sha256HashesTheFileContent() throws IOException {
        Path file = Files.writeString(tmp.resolve("abc.bin"), CONTENT);
        Path empty = Files.createFile(tmp.resolve("empty.bin"));

        assertThat(HandlePhotoFileFound.sha256(file)).isEqualTo(SHA_OF_ABC);
        assertThat(HandlePhotoFileFound.sha256(empty))
                .isEqualTo("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}

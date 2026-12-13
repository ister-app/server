package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoDeviceAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.PhotoUploadEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.enums.PhotoKind;
import app.ister.core.enums.PhotoUploadStatus;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoDeviceAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.PhotoUploadRepository;
import app.ister.core.service.PhotoAccessService;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStore;
import app.ister.core.storage.LibraryWriteStore.Staged;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.LocalLibraryWriteStore;
import app.ister.core.storage.ObjectStore.UploadedPart;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.core.storage.PhotoUploadTarget;
import app.ister.disk.photos.PhotoUploadService.CreateRequest;
import app.ister.disk.photos.PhotoUploadService.DeviceItem;
import app.ister.disk.photos.PhotoUploadService.UploadState;
import app.ister.disk.scanner.scanners.PhotoScanner;
import app.ister.disk.upload.UploadException;
import app.ister.disk.upload.UploadProperties;
import org.assertj.core.api.ThrowableAssert.ThrowingCallable;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.http.HttpStatus;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.util.unit.DataSize;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.time.Duration;
import java.time.Instant;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.OptionalLong;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyCollection;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

/** The upload of one photo on a real local write store; the repositories are small in-memory stand-ins. */
class PhotoUploadServiceTest {

    // 2024-05-15 12:00 UTC: the middle of May in every time zone.
    private static final long MAY_2024 = 1_715_774_400_000L;
    private static final String CONTENT = "the bytes of a photo";

    @TempDir
    Path root;

    private final PhotoProperties properties = new PhotoProperties();
    private final UploadProperties uploadProperties = new UploadProperties();
    private final PhotoUploadRepository uploadRepository = mock(PhotoUploadRepository.class);
    private final PhotoAssetRepository assetRepository = mock(PhotoAssetRepository.class);
    private final PhotoRootRepository rootRepository = mock(PhotoRootRepository.class);
    private final PhotoAlbumRepository albumRepository = mock(PhotoAlbumRepository.class);
    private final PhotoDeviceAssetRepository deviceAssetRepository = mock(PhotoDeviceAssetRepository.class);
    private final DirectoryRepository directoryRepository = mock(DirectoryRepository.class);
    private final PhotoAccessService accessService = mock(PhotoAccessService.class);
    private final PhotoScanner photoScanner = mock(PhotoScanner.class);
    private final LibraryWriteStoreResolver storeResolver = mock(LibraryWriteStoreResolver.class);
    private final PhotoUploadTarget uploadTarget = mock(PhotoUploadTarget.class);

    private final Map<UUID, PhotoUploadEntity> uploads = new LinkedHashMap<>();
    private final Map<UUID, PhotoAssetEntity> assets = new LinkedHashMap<>();

    private DirectoryEntity directory;
    private UserEntity anna;
    private PhotoUploadService service;

    @BeforeEach
    void setUp() {
        uploadProperties.setMinFreeSpace(DataSize.ofBytes(0));
        directory = DirectoryEntity.builder().name("photos").path(root.toString()).directoryType(DirectoryType.LIBRARY)
                .libraryEntity(LibraryEntity.builder().name("Photos").libraryType(LibraryType.PHOTO).build()).build();
        directory.setId(UUID.randomUUID());
        anna = user("Anna");

        when(uploadTarget.directory()).thenReturn(Optional.of(directory));
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        when(storeResolver.canWrite(directory)).thenReturn(true);
        when(storeResolver.storeFor(directory)).thenAnswer(_ -> new LocalLibraryWriteStore(directory));

        when(uploadRepository.save(any())).thenAnswer(call -> {
            PhotoUploadEntity upload = call.getArgument(0);
            if (upload.getId() == null) {
                upload.setId(UUID.randomUUID());
            }
            uploads.put(upload.getId(), upload);
            return upload;
        });
        when(uploadRepository.findById(any())).thenAnswer(call -> Optional.ofNullable(uploads.get(call.<UUID>getArgument(0))));
        when(uploadRepository.findFirstByUserEntityIdAndSha256AndStatus(any(), anyString(), any())).thenAnswer(call ->
                uploads.values().stream()
                        .filter(u -> u.getUserEntityId().equals(call.getArgument(0)) && u.getSha256().equals(call.getArgument(1))
                                && u.getStatus() == call.getArgument(2))
                        .findFirst());
        when(uploadRepository.existsByDirectoryEntityIdAndTargetPathAndStatus(any(), anyString(), any())).thenAnswer(call ->
                uploads.values().stream().anyMatch(u -> u.getTargetPath().equals(call.getArgument(1))
                        && u.getStatus() == call.getArgument(2)));

        when(rootRepository.save(any())).thenAnswer(call -> call.getArgument(0));
        when(photoScanner.rootFor(eq(directory), anyString())).thenAnswer(call -> root(call.getArgument(1)));
        when(photoScanner.register(eq(directory), anyString(), anyLong(), any())).thenAnswer(call -> {
            PhotoAssetEntity asset = PhotoAssetEntity.builder().directoryEntityId(directory.getId())
                    .path(call.getArgument(1)).kind(PhotoKind.IMAGE).size(call.<Long>getArgument(2)).build();
            asset.setId(UUID.randomUUID());
            assets.put(asset.getId(), asset);
            return asset;
        });
        when(assetRepository.findById(any())).thenAnswer(call -> Optional.ofNullable(assets.get(call.<UUID>getArgument(0))));

        service = new PhotoUploadService(uploadRepository, assetRepository, rootRepository, albumRepository,
                deviceAssetRepository, directoryRepository, accessService, photoScanner, storeResolver,
                new FileAccess(mock(ObjectStoreRegistry.class)), properties, uploadProperties, uploadTarget,
                mock(PlatformTransactionManager.class));
    }

    private static UserEntity user(String name) {
        UserEntity user = UserEntity.builder().name(name).externalId(name).build();
        user.setId(UUID.randomUUID());
        return user;
    }

    private PhotoRootEntity root(String name) {
        PhotoRootEntity photoRoot = PhotoRootEntity.builder().directoryEntityId(directory.getId()).name(name).build();
        photoRoot.setId(UUID.randomUUID());
        return photoRoot;
    }

    private static String sha256(String content) {
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(content.getBytes(StandardCharsets.UTF_8)));
        } catch (Exception e) {
            throw new IllegalStateException(e);
        }
    }

    private static ByteArrayInputStream body(String content) {
        return new ByteArrayInputStream(content.getBytes(StandardCharsets.UTF_8));
    }

    private static CreateRequest request(String fileName, String content) {
        return new CreateRequest(fileName, content.length(), sha256(content), null, "phone-1", "asset-1", MAY_2024);
    }

    private static void assertStatus(ThrowingCallable call, HttpStatus expected) {
        assertThatThrownBy(call).isInstanceOfSatisfying(UploadException.class,
                e -> assertThat(e.status()).isEqualTo(expected));
    }

    private String target(String relative) {
        return root.resolve(relative).toString();
    }

    private Path stagingOf(UUID uploadId) {
        return root.resolve(LibraryWriteStore.STAGING_DIR).resolve(uploadId.toString());
    }

    /** Creates an upload of {@link #CONTENT} and sends all of it. */
    private UploadState uploaded(CreateRequest request, String content) {
        UploadState created = service.create(anna, request);
        return service.chunk(anna, created.id(), 0, body(content), content.length());
    }

    // ---- create --------------------------------------------------------------------------------

    @Test
    void createRejectsARequestWithoutAUsableFileName() {
        String sha = sha256(CONTENT);
        assertStatus(() -> service.create(anna, new CreateRequest(null, 10, sha, null, null, null, null)),
                HttpStatus.BAD_REQUEST);
        assertStatus(() -> service.create(anna, new CreateRequest("notes.txt", 10, sha, null, null, null, null)),
                HttpStatus.UNSUPPORTED_MEDIA_TYPE);
        // Sanitising leaves a hidden file's name without its dot, but a bare extension is no photo.
        assertStatus(() -> service.create(anna, new CreateRequest("...", 10, sha, null, null, null, null)),
                HttpStatus.UNSUPPORTED_MEDIA_TYPE);
        assertThat(uploads).isEmpty();
    }

    @Test
    void createRejectsAHashThatIsNotSha256() {
        assertStatus(() -> service.create(anna, new CreateRequest("a.jpg", 10, null, null, null, null, null)),
                HttpStatus.BAD_REQUEST);
        assertStatus(() -> service.create(anna, new CreateRequest("a.jpg", 10, "abc123", null, null, null, null)),
                HttpStatus.BAD_REQUEST);
        assertStatus(() -> service.create(anna, new CreateRequest("a.jpg", 10, "g".repeat(64), null, null, null, null)),
                HttpStatus.BAD_REQUEST);
    }

    @Test
    void createRejectsAnEmptyAndAnOversizedFile() {
        properties.setUploadMaxBytes(DataSize.ofBytes(100));
        String sha = sha256(CONTENT);
        assertStatus(() -> service.create(anna, new CreateRequest("a.jpg", 0, sha, null, null, null, null)),
                HttpStatus.CONTENT_TOO_LARGE);
        assertStatus(() -> service.create(anna, new CreateRequest("a.jpg", 101, sha, null, null, null, null)),
                HttpStatus.CONTENT_TOO_LARGE);
        // exactly the limit is still allowed
        assertThat(service.create(anna, new CreateRequest("a.jpg", 100, sha, null, null, null, null)).status())
                .isEqualTo(PhotoUploadStatus.ACTIVE);
    }

    @Test
    void createAnswers404WithoutAPhotoLibrary() {
        when(uploadTarget.directory()).thenReturn(Optional.empty());
        assertStatus(() -> service.create(anna, request("a.jpg", CONTENT)), HttpStatus.NOT_FOUND);
    }

    @Test
    void createAnswers421OnANodeThatDoesNotHoldTheLibrary() {
        when(storeResolver.canWrite(directory)).thenReturn(false);
        assertStatus(() -> service.create(anna, request("a.jpg", CONTENT)), HttpStatus.MISDIRECTED_REQUEST);
    }

    @Test
    void createAnswers409WhenTheLibraryIsNotWritable() {
        LibraryWriteStore readOnly = mock(LibraryWriteStore.class);
        when(readOnly.writable()).thenReturn(false);
        when(storeResolver.storeFor(directory)).thenReturn(readOnly);
        assertStatus(() -> service.create(anna, request("a.jpg", CONTENT)), HttpStatus.CONFLICT);
    }

    @Test
    void createAnswers507WhenTheUploadWouldEatTheFreeSpaceReserve() {
        LibraryWriteStore nearlyFull = mock(LibraryWriteStore.class);
        when(nearlyFull.writable()).thenReturn(true);
        when(nearlyFull.usableSpace()).thenReturn(OptionalLong.of(1_000));
        when(storeResolver.storeFor(directory)).thenReturn(nearlyFull);
        uploadProperties.setMinFreeSpace(DataSize.ofBytes(1_000 - CONTENT.length() + 1));

        assertStatus(() -> service.create(anna, request("a.jpg", CONTENT)), HttpStatus.INSUFFICIENT_STORAGE);
        assertThat(uploads).isEmpty();
    }

    @Test
    void createStartsAnUploadInTheUsersOwnYearAndMonthFolder() {
        UploadState state = service.create(anna, request("IMG_1.jpg", CONTENT));

        assertThat(state.status()).isEqualTo(PhotoUploadStatus.ACTIVE);
        assertThat(state.duplicate()).isFalse();
        assertThat(state.receivedBytes()).isZero();
        assertThat(state.size()).isEqualTo(CONTENT.length());
        assertThat(state.chunkSize()).isEqualTo(properties.getUploadChunkSize().toBytes());
        assertThat(state.assetId()).isNull();

        PhotoUploadEntity upload = uploads.get(state.id());
        assertThat(upload.getTargetPath()).isEqualTo(target("Anna/2024/05/IMG_1.jpg"));
        assertThat(upload.getUserEntityId()).isEqualTo(anna.getId());
        assertThat(upload.getDirectoryEntityId()).isEqualTo(directory.getId());
        assertThat(upload.getSha256()).isEqualTo(sha256(CONTENT));
        assertThat(upload.getDeviceId()).isEqualTo("phone-1");
        assertThat(upload.getDeviceAssetId()).isEqualTo("asset-1");
        assertThat(upload.getS3UploadId()).isNull();
        // staged out of the scanners' sight, nothing at the target yet
        assertThat(stagingOf(state.id())).isDirectory();
        assertThat(Path.of(upload.getTargetPath())).doesNotExist();
    }

    @Test
    void createClaimsANewRootOwnedByTheUploader() {
        service.create(anna, request("a.jpg", CONTENT));

        var saved = org.mockito.ArgumentCaptor.forClass(PhotoRootEntity.class);
        verify(rootRepository).save(saved.capture());
        assertThat(saved.getValue().getName()).isEqualTo("Anna");
        assertThat(saved.getValue().getOwnerUserEntityId()).isEqualTo(anna.getId());
    }

    @Test
    void createUsesTheFolderTheUserAlreadyOwns() {
        PhotoRootEntity assigned = root("family-archive");
        when(rootRepository.findByDirectoryEntityIdAndOwnerUserEntityIdOrderByDateCreated(directory.getId(), anna.getId()))
                .thenReturn(List.of(assigned, root("second")));

        UploadState state = service.create(anna, request("a.jpg", CONTENT));

        assertThat(uploads.get(state.id()).getTargetPath()).isEqualTo(target("family-archive/2024/05/a.jpg"));
        verify(rootRepository, never()).save(any());
    }

    @Test
    void createNumbersTheRootWhenTheUsersNameIsTaken() {
        when(rootRepository.findByDirectoryEntityIdAndName(directory.getId(), "Anna")).thenReturn(Optional.of(root("Anna")));
        when(rootRepository.findByDirectoryEntityIdAndName(directory.getId(), "Anna 2")).thenReturn(Optional.of(root("Anna 2")));

        UploadState state = service.create(anna, request("a.jpg", CONTENT));

        assertThat(uploads.get(state.id()).getTargetPath()).isEqualTo(target("Anna 3/2024/05/a.jpg"));
    }

    @Test
    void createKeepsAUserCalledAlbumsOutOfTheAlbumsFolder() {
        UserEntity albums = user("Albums");

        UploadState state = service.create(albums, request("a.jpg", CONTENT));

        assertThat(uploads.get(state.id()).getTargetPath()).isEqualTo(target("Albums (user)/2024/05/a.jpg"));
    }

    @Test
    void createFallsBackToAnIdBasedFolderForAUserWithoutAName() {
        UserEntity nameless = user(null);

        UploadState state = service.create(nameless, request("a.jpg", CONTENT));

        assertThat(uploads.get(state.id()).getTargetPath())
                .isEqualTo(target("user-" + nameless.getId().toString().substring(0, 8) + "/2024/05/a.jpg"));
    }

    @Test
    void createKeepsOnlyTheLastSegmentOfTheClientsFileNameAndNormalisesTheHash() {
        String sha = sha256(CONTENT);
        UploadState state = service.create(anna, new CreateRequest("C:\\DCIM\\Camera\\IMG:1.JPG", CONTENT.length(),
                "  " + sha.toUpperCase() + " ", null, " ", "", MAY_2024));

        PhotoUploadEntity upload = uploads.get(state.id());
        assertThat(upload.getFileName()).isEqualTo("IMG 1.JPG");
        assertThat(upload.getTargetPath()).isEqualTo(target("Anna/2024/05/IMG 1.JPG"));
        assertThat(upload.getSha256()).isEqualTo(sha);
        // blank device fields are stored as "not given"
        assertThat(upload.getDeviceId()).isNull();
        assertThat(upload.getDeviceAssetId()).isNull();
    }

    @Test
    void createPicksANumberedNameWhenTheTargetIsTakenOnDiskInTheLibraryOrByARunningUpload() throws IOException {
        Files.createDirectories(root.resolve("Anna/2024/05"));
        Files.writeString(root.resolve("Anna/2024/05/a.jpg"), "already there");
        when(assetRepository.findByDirectoryEntityIdAndPath(directory.getId(), target("Anna/2024/05/a (2).jpg")))
                .thenReturn(Optional.of(new PhotoAssetEntity()));

        UploadState first = service.create(anna, request("a.jpg", "first content"));
        UploadState second = service.create(anna, request("a.jpg", "second content"));

        assertThat(uploads.get(first.id()).getTargetPath()).isEqualTo(target("Anna/2024/05/a (3).jpg"));
        assertThat(uploads.get(second.id()).getTargetPath()).isEqualTo(target("Anna/2024/05/a (4).jpg"));
    }

    @Test
    void createAnswersDuplicateWhenTheContentIsAlreadyInTheUsersRoots() {
        PhotoRootEntity own = root("Anna");
        PhotoAssetEntity present = new PhotoAssetEntity();
        present.setId(UUID.randomUUID());
        when(rootRepository.findByOwnerUserEntityId(anna.getId())).thenReturn(List.of(own));
        when(assetRepository.findFirstBySha256AndPhotoRootEntityIdIn(sha256(CONTENT), List.of(own.getId())))
                .thenReturn(Optional.of(present));

        UploadState state = service.create(anna, request("a.jpg", CONTENT));

        assertThat(state.duplicate()).isTrue();
        assertThat(state.status()).isEqualTo(PhotoUploadStatus.COMPLETED);
        assertThat(state.id()).isNull();
        assertThat(state.assetId()).isEqualTo(present.getId());
        assertThat(state.receivedBytes()).isEqualTo(state.size()).isEqualTo(CONTENT.length());
        assertThat(uploads).isEmpty();
        // the device learns its item is backed up
        verify(deviceAssetRepository).upsert(anna.getId(), "phone-1", "asset-1", sha256(CONTENT));
    }

    @Test
    void createResumesTheRunningUploadOfTheSameContent() {
        UploadState first = uploadedPartially();

        UploadState again = service.create(anna, request("renamed-on-the-phone.jpg", CONTENT));

        assertThat(again.id()).isEqualTo(first.id());
        assertThat(again.receivedBytes()).isEqualTo(4);
        assertThat(uploads).hasSize(1);
    }

    private UploadState uploadedPartially() {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));
        return service.chunk(anna, created.id(), 0, body(CONTENT.substring(0, 4)), 4);
    }

    @Test
    void createStartsAFreshUploadWhenTheRunningOneIsForAnotherSizeOrAlbum() {
        UploadState first = service.create(anna, request("a.jpg", CONTENT));

        UploadState otherSize = service.create(anna, new CreateRequest("a.jpg", CONTENT.length() + 1, sha256(CONTENT),
                null, null, null, MAY_2024));

        assertThat(otherSize.id()).isNotEqualTo(first.id());
        assertThat(uploads.get(otherSize.id()).getTargetPath()).isEqualTo(target("Anna/2024/05/a (2).jpg"));
    }

    @Test
    void createIntoAnAlbumNeedsTheRightToContribute() {
        PhotoAlbumEntity album = album("Summer");
        when(accessService.albumAccess(album, anna))
                .thenReturn(Optional.of(new PhotoAccessService.AlbumAccess(false, PhotoAlbumRole.VIEWER)));
        CreateRequest request = new CreateRequest("a.jpg", CONTENT.length(), sha256(CONTENT), album.getId(), null, null, null);

        assertStatus(() -> service.create(anna, request), HttpStatus.NOT_FOUND);

        // and an album that does not exist looks exactly the same
        CreateRequest unknown = new CreateRequest("a.jpg", CONTENT.length(), sha256(CONTENT), UUID.randomUUID(), null, null, null);
        assertStatus(() -> service.create(anna, unknown), HttpStatus.NOT_FOUND);
        assertThat(uploads).isEmpty();
    }

    @Test
    void createIntoAnAlbumLandsInTheAlbumsFolderWithoutAYearAndMonth() {
        PhotoAlbumEntity album = album("Summer: 2024");
        when(accessService.albumAccess(album, anna))
                .thenReturn(Optional.of(new PhotoAccessService.AlbumAccess(false, PhotoAlbumRole.CONTRIBUTOR)));

        UploadState state = service.create(anna, new CreateRequest("a.jpg", CONTENT.length(), sha256(CONTENT),
                album.getId(), null, null, MAY_2024));

        PhotoUploadEntity upload = uploads.get(state.id());
        assertThat(upload.getTargetPath()).isEqualTo(target("albums/Summer 2024/a.jpg"));
        assertThat(upload.getPhotoAlbumEntityId()).isEqualTo(album.getId());
        var saved = org.mockito.ArgumentCaptor.forClass(PhotoRootEntity.class);
        verify(rootRepository).save(saved.capture());
        assertThat(saved.getValue().getPhotoAlbumEntityId()).isEqualTo(album.getId());
        assertThat(saved.getValue().getOwnerUserEntityId()).isNull();
    }

    @Test
    void createIntoAnAlbumDedupsAgainstTheAlbumsRootsOnly() {
        PhotoAlbumEntity album = album("Summer");
        PhotoRootEntity albumRoot = root("albums/Summer");
        PhotoAssetEntity present = new PhotoAssetEntity();
        present.setId(UUID.randomUUID());
        when(accessService.albumAccess(album, anna))
                .thenReturn(Optional.of(new PhotoAccessService.AlbumAccess(true, PhotoAlbumRole.MANAGER)));
        when(rootRepository.findByPhotoAlbumEntityId(album.getId())).thenReturn(List.of(albumRoot));
        when(assetRepository.findFirstBySha256AndPhotoRootEntityIdIn(sha256(CONTENT), List.of(albumRoot.getId())))
                .thenReturn(Optional.of(present));

        UploadState state = service.create(anna, new CreateRequest("a.jpg", CONTENT.length(), sha256(CONTENT),
                album.getId(), null, null, null));

        assertThat(state.duplicate()).isTrue();
        assertThat(state.assetId()).isEqualTo(present.getId());
        verify(rootRepository, never()).findByOwnerUserEntityId(any());
        // no device id given: nothing to remember
        verify(deviceAssetRepository, never()).upsert(any(), any(), any(), any());
    }

    private PhotoAlbumEntity album(String name) {
        PhotoAlbumEntity album = PhotoAlbumEntity.builder().name(name).ownerUserEntityId(UUID.randomUUID()).build();
        album.setId(UUID.randomUUID());
        when(albumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        return album;
    }

    @Test
    void createTranslatesAFolderTheServerMayNotWriteInto() throws IOException {
        LibraryWriteStore store = mock(LibraryWriteStore.class);
        when(store.writable()).thenReturn(true);
        when(store.usableSpace()).thenReturn(OptionalLong.empty());
        org.mockito.Mockito.doThrow(new java.nio.file.AccessDeniedException("/photos/Anna"))
                .when(store).requireWritable(anyCollection());
        when(storeResolver.storeFor(directory)).thenReturn(store);

        assertThatThrownBy(() -> service.create(anna, request("a.jpg", CONTENT)))
                .isInstanceOfSatisfying(UploadException.class, e -> {
                    assertThat(e.status()).isEqualTo(HttpStatus.CONFLICT);
                    assertThat(e.getMessage()).contains("/photos/Anna");
                });
    }

    @Test
    void createAnswers503WhenStagingCannotBeOpened() throws IOException {
        LibraryWriteStore store = mock(LibraryWriteStore.class);
        when(store.writable()).thenReturn(true);
        when(store.usableSpace()).thenReturn(OptionalLong.empty());
        when(store.begin(any(), any(), anyString(), anyLong())).thenThrow(new IOException("disk gone"));
        when(storeResolver.storeFor(directory)).thenReturn(store);

        assertStatus(() -> service.create(anna, request("a.jpg", CONTENT)), HttpStatus.SERVICE_UNAVAILABLE);
    }

    // ---- state / ownership ---------------------------------------------------------------------

    @Test
    void anUploadIsInvisibleToEveryoneButItsUploader() {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));
        UserEntity bob = user("Bob");

        assertThat(service.state(anna, created.id()).id()).isEqualTo(created.id());
        assertStatus(() -> service.state(bob, created.id()), HttpStatus.NOT_FOUND);
        assertStatus(() -> service.chunk(bob, created.id(), 0, body(CONTENT), CONTENT.length()), HttpStatus.NOT_FOUND);
        assertStatus(() -> service.complete(bob, created.id()), HttpStatus.NOT_FOUND);
        assertStatus(() -> service.abort(bob, created.id()), HttpStatus.NOT_FOUND);
        assertStatus(() -> service.state(anna, UUID.randomUUID()), HttpStatus.NOT_FOUND);
        assertThat(uploads.get(created.id()).getStatus()).isEqualTo(PhotoUploadStatus.ACTIVE);
    }

    // ---- chunk ---------------------------------------------------------------------------------

    @Test
    void chunksAreAppendedInOrder() throws IOException {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));

        UploadState afterFirst = service.chunk(anna, created.id(), 0, body(CONTENT.substring(0, 8)), 8);
        UploadState afterSecond = service.chunk(anna, created.id(), 8, body(CONTENT.substring(8)), CONTENT.length() - 8);

        assertThat(afterFirst.receivedBytes()).isEqualTo(8);
        assertThat(afterSecond.receivedBytes()).isEqualTo(CONTENT.length());
        assertThat(afterSecond.status()).isEqualTo(PhotoUploadStatus.ACTIVE);
        assertThat(stagingOf(created.id()).resolve(created.id() + ".part")).hasContent(CONTENT);
        // a LOCAL store has no parts to remember
        assertThat(uploads.get(created.id()).getS3Parts()).isNull();
    }

    @Test
    void aChunkThatDoesNotContinueTheUploadAnswers409WithTheOffsetToContinueAt() {
        UploadState first = uploadedPartially();

        assertThatThrownBy(() -> service.chunk(anna, first.id(), 0, body("the "), 4))
                .isInstanceOfSatisfying(UploadException.class, e -> {
                    assertThat(e.status()).isEqualTo(HttpStatus.CONFLICT);
                    assertThat(e.body()).isInstanceOfSatisfying(UploadState.class,
                            state -> assertThat(state.receivedBytes()).isEqualTo(4));
                });
        assertStatus(() -> service.chunk(anna, first.id(), 9, body("x"), 1), HttpStatus.CONFLICT);
        assertThat(uploads.get(first.id()).getReceivedBytes()).isEqualTo(4);
    }

    @Test
    void aChunkMustFitTheAnnouncedFile() {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));

        assertStatus(() -> service.chunk(anna, created.id(), 0, body(CONTENT + "!"), CONTENT.length() + 1L),
                HttpStatus.BAD_REQUEST);
        assertStatus(() -> service.chunk(anna, created.id(), 0, body(""), 0), HttpStatus.BAD_REQUEST);
        assertThat(uploads.get(created.id()).getReceivedBytes()).isZero();
    }

    @Test
    void aChunkThatBreaksOffDoesNotCount() {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));

        // 10 bytes announced, 3 arrive
        assertStatus(() -> service.chunk(anna, created.id(), 0, body("the"), 10), HttpStatus.SERVICE_UNAVAILABLE);

        assertThat(service.state(anna, created.id()).receivedBytes()).isZero();
        // and the upload simply continues from where it was
        assertThat(service.chunk(anna, created.id(), 0, body(CONTENT), CONTENT.length()).receivedBytes())
                .isEqualTo(CONTENT.length());
    }

    @Test
    void aFinishedOrAbortedUploadTakesNoMoreChunks() {
        UploadState created = service.create(anna, request("a.jpg", CONTENT));
        service.abort(anna, created.id());

        assertStatus(() -> service.chunk(anna, created.id(), 0, body(CONTENT), CONTENT.length()), HttpStatus.CONFLICT);
    }

    @Test
    void s3PartsAreRememberedPerChunkAndHandedToComplete() throws IOException {
        properties.setUploadChunkSize(DataSize.ofBytes(8));
        LibraryWriteStore s3 = mock(LibraryWriteStore.class);
        when(s3.writable()).thenReturn(true);
        when(s3.usableSpace()).thenReturn(OptionalLong.empty());
        when(s3.begin(any(), any(), anyString(), anyLong())).thenAnswer(call ->
                new Staged(call.getArgument(0), call.getArgument(1), call.getArgument(2), "multipart-1"));
        when(s3.writeChunk(any(), anyLong(), anyInt(), any(), anyLong())).thenAnswer(call -> "etag-" + call.getArgument(2));
        when(storeResolver.storeFor(directory)).thenReturn(s3);
        // the file "appears" at complete, so that the hash can be verified
        org.mockito.Mockito.doAnswer(call -> {
            Path target = Path.of(call.<Staged>getArgument(0).targetPath());
            Files.createDirectories(target.getParent());
            return Files.writeString(target, CONTENT);
        }).when(s3).complete(any(), any(), anyLong(), eq(false));

        UploadState created = service.create(anna, request("a.jpg", CONTENT));
        service.chunk(anna, created.id(), 0, body(CONTENT.substring(0, 8)), 8);
        service.chunk(anna, created.id(), 8, body(CONTENT.substring(8, 16)), 8);
        service.chunk(anna, created.id(), 16, body(CONTENT.substring(16)), CONTENT.length() - 16);

        PhotoUploadEntity upload = uploads.get(created.id());
        assertThat(upload.getS3UploadId()).isEqualTo("multipart-1");
        assertThat(upload.getS3Parts()).isEqualTo("1:etag-1,2:etag-2,3:etag-3");

        service.complete(anna, created.id());

        Staged staged = new Staged(created.id(), created.id(), upload.getTargetPath(), "multipart-1");
        verify(s3).complete(staged, List.of(new UploadedPart(1, "etag-1"), new UploadedPart(2, "etag-2"),
                new UploadedPart(3, "etag-3")), CONTENT.length(), false);
    }

    // ---- complete ------------------------------------------------------------------------------

    @Test
    void completeMovesTheVerifiedFileIntoTheLibraryAndRegistersIt() {
        UploadState sent = uploaded(request("a.jpg", CONTENT), CONTENT);

        UploadState done = service.complete(anna, sent.id());

        Path target = root.resolve("Anna/2024/05/a.jpg");
        assertThat(target).hasContent(CONTENT);
        assertThat(done.status()).isEqualTo(PhotoUploadStatus.COMPLETED);
        assertThat(done.duplicate()).isFalse();
        verify(photoScanner).register(directory, target.toString(), CONTENT.length(), anna.getId());
        // the asset counts for dedup at once: the hash was verified here
        PhotoAssetEntity asset = assets.get(done.assetId());
        assertThat(asset.getSha256()).isEqualTo(sha256(CONTENT));
        verify(assetRepository).save(asset);
        verify(deviceAssetRepository).upsert(anna.getId(), "phone-1", "asset-1", sha256(CONTENT));
        assertThat(uploads.get(sent.id()).getPhotoAssetEntityId()).isEqualTo(asset.getId());
        // the emptied staging folder does not wait for the orphan sweep
        assertThat(stagingOf(sent.id())).doesNotExist();
    }

    @Test
    void completeIsRefusedWhileBytesAreMissing() {
        UploadState partial = uploadedPartially();

        assertThatThrownBy(() -> service.complete(anna, partial.id()))
                .isInstanceOfSatisfying(UploadException.class, e -> {
                    assertThat(e.status()).isEqualTo(HttpStatus.CONFLICT);
                    assertThat(e.body()).isInstanceOfSatisfying(UploadState.class,
                            state -> assertThat(state.receivedBytes()).isEqualTo(4));
                });
        verify(photoScanner, never()).register(any(), any(), anyLong(), any());
        assertThat(root.resolve("Anna/2024/05/a.jpg")).doesNotExist();
    }

    @Test
    void completeThrowsAwayAFileWhoseBytesDoNotMatchTheAnnouncedHash() {
        String sent = "x".repeat(CONTENT.length());
        UploadState state = uploaded(request("a.jpg", CONTENT), sent);

        assertStatus(() -> service.complete(anna, state.id()), HttpStatus.UNPROCESSABLE_CONTENT);

        assertThat(root.resolve("Anna/2024/05/a.jpg")).doesNotExist();
        assertThat(uploads.get(state.id()).getStatus()).isEqualTo(PhotoUploadStatus.ABORTED);
        verify(photoScanner, never()).register(any(), any(), anyLong(), any());
        verify(deviceAssetRepository, never()).upsert(any(), any(), any(), any());
        // and it stays failed: the client has to start a new upload
        assertStatus(() -> service.complete(anna, state.id()), HttpStatus.CONFLICT);
    }

    @Test
    void completeOfACompletedUploadAnswersItsStateWithoutDoingTheWorkAgain() {
        UploadState sent = uploaded(request("a.jpg", CONTENT), CONTENT);
        UploadState done = service.complete(anna, sent.id());

        UploadState again = service.complete(anna, sent.id());

        assertThat(again).isEqualTo(done);
        verify(photoScanner).register(any(), any(), anyLong(), any()); // once
    }

    @Test
    void completeAnswers409WhenAFileAppearedAtTheTargetMeanwhile() throws IOException {
        UploadState sent = uploaded(request("a.jpg", CONTENT), CONTENT);
        Path target = root.resolve("Anna/2024/05/a.jpg");
        Files.createDirectories(target.getParent());
        Files.writeString(target, "somebody else's photo");

        assertStatus(() -> service.complete(anna, sent.id()), HttpStatus.CONFLICT);

        assertThat(target).hasContent("somebody else's photo");
        assertThat(uploads.get(sent.id()).getStatus()).isEqualTo(PhotoUploadStatus.ACTIVE);
        verify(photoScanner, never()).register(any(), any(), anyLong(), any());
    }

    @Test
    void completeStillFinishesWhenTheScannerDoesNotRegisterTheFile() {
        when(photoScanner.register(eq(directory), anyString(), anyLong(), any())).thenReturn(null);
        UploadState sent = uploaded(request("a.jpg", CONTENT), CONTENT);

        UploadState done = service.complete(anna, sent.id());

        assertThat(done.status()).isEqualTo(PhotoUploadStatus.COMPLETED);
        assertThat(done.assetId()).isNull();
        verify(assetRepository, never()).save(any());
    }

    // ---- abort / expiry ------------------------------------------------------------------------

    @Test
    void abortRemovesTheStagedBytes() {
        UploadState partial = uploadedPartially();
        assertThat(stagingOf(partial.id())).isDirectory();

        service.abort(anna, partial.id());

        assertThat(uploads.get(partial.id()).getStatus()).isEqualTo(PhotoUploadStatus.ABORTED);
        assertThat(stagingOf(partial.id())).doesNotExist();
    }

    @Test
    void abortLeavesACompletedUploadAlone() {
        UploadState sent = uploaded(request("a.jpg", CONTENT), CONTENT);
        service.complete(anna, sent.id());

        service.abort(anna, sent.id());

        assertThat(uploads.get(sent.id()).getStatus()).isEqualTo(PhotoUploadStatus.COMPLETED);
        assertThat(root.resolve("Anna/2024/05/a.jpg")).hasContent(CONTENT);
    }

    @Test
    void abortMarksTheUploadEvenWhenTheStagedBytesWillNotGo() throws IOException {
        LibraryWriteStore broken = mock(LibraryWriteStore.class);
        when(broken.writable()).thenReturn(true);
        when(broken.usableSpace()).thenReturn(OptionalLong.empty());
        when(broken.begin(any(), any(), anyString(), anyLong())).thenAnswer(call ->
                new Staged(call.getArgument(0), call.getArgument(1), call.getArgument(2), null));
        org.mockito.Mockito.doThrow(new IOException("read-only")).when(broken).abort(any());
        when(storeResolver.storeFor(directory)).thenReturn(broken);
        UploadState created = service.create(anna, request("a.jpg", CONTENT));

        service.abort(anna, created.id());

        assertThat(uploads.get(created.id()).getStatus()).isEqualTo(PhotoUploadStatus.ABORTED);
    }

    @Test
    void expireIdleDropsOnlyTheUploadsThisNodeCanClean() {
        properties.setUploadIdleTimeout(Duration.ofHours(2));
        UploadState mine = uploadedPartially();
        DirectoryEntity elsewhere = DirectoryEntity.builder().name("other-node").path("/elsewhere").build();
        elsewhere.setId(UUID.randomUUID());
        when(directoryRepository.findById(elsewhere.getId())).thenReturn(Optional.of(elsewhere));
        PhotoUploadEntity theirs = upload(elsewhere.getId());
        PhotoUploadEntity orphan = upload(UUID.randomUUID());
        var cutoff = org.mockito.ArgumentCaptor.forClass(Instant.class);
        when(uploadRepository.findByStatusAndDateUpdatedBefore(eq(PhotoUploadStatus.ACTIVE), cutoff.capture()))
                .thenReturn(List.of(uploads.get(mine.id()), theirs, orphan));
        Instant before = Instant.now();

        int expired = service.expireIdle();

        assertThat(expired).isEqualTo(1);
        assertThat(cutoff.getValue()).isBetween(before.minus(Duration.ofHours(2)), Instant.now().minus(Duration.ofHours(2)));
        assertThat(uploads.get(mine.id()).getStatus()).isEqualTo(PhotoUploadStatus.ABORTED);
        assertThat(stagingOf(mine.id())).doesNotExist();
        assertThat(theirs.getStatus()).isEqualTo(PhotoUploadStatus.ACTIVE);
        assertThat(orphan.getStatus()).isEqualTo(PhotoUploadStatus.ACTIVE);
    }

    private PhotoUploadEntity upload(UUID directoryId) {
        PhotoUploadEntity upload = PhotoUploadEntity.builder().userEntityId(anna.getId()).directoryEntityId(directoryId)
                .fileName("b.jpg").targetPath("/elsewhere/b.jpg").size(5).sha256(sha256("other"))
                .status(PhotoUploadStatus.ACTIVE).build();
        upload.setId(UUID.randomUUID());
        uploads.put(upload.getId(), upload);
        return upload;
    }

    // ---- the phone's bookkeeping ---------------------------------------------------------------

    @Test
    void checkNamesWhatThisDeviceBackedUpBeforeAndWhatTheUserAlreadyHas() {
        String known = sha256("known");
        String present = sha256("present");
        String missing = sha256("missing");
        PhotoRootEntity own = root("Anna");
        when(rootRepository.findByOwnerUserEntityId(anna.getId())).thenReturn(List.of(own));
        when(deviceAssetRepository.findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(anna.getId(), "phone-1",
                List.of("d-known", "d-present", "d-missing", "d-changed", "d-nohash", "d-badhash")))
                .thenReturn(List.of(deviceAsset("d-known", known), deviceAsset("d-changed", known)));
        when(assetRepository.findHashesOfUser(java.util.Set.of(known, present, missing), anna.getId(), List.of(own.getId())))
                .thenReturn(List.of(present));

        List<String> done = service.check(anna, "phone-1", List.of(
                new DeviceItem("d-known", known),
                new DeviceItem("d-present", present),
                new DeviceItem("d-missing", missing),
                // the phone edited the photo: same id, other content, not on the server
                new DeviceItem("d-changed", missing),
                new DeviceItem("d-nohash", null),
                new DeviceItem("d-badhash", "not-a-hash")));

        assertThat(done).containsExactly("d-known", "d-present");
        // content found by hash is remembered for this device; nothing else is written
        verify(deviceAssetRepository).upsert(anna.getId(), "phone-1", "d-present", present);
        verify(deviceAssetRepository).upsert(any(), any(), any(), any());
    }

    @Test
    void checkAsksNothingForAnEmptyList() {
        assertThat(service.check(anna, "phone-1", List.of())).isEmpty();
        verify(deviceAssetRepository, never()).findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(any(), any(), any());
    }

    @Test
    void checkOfAUserWithoutRootsStillMatchesWhatTheyUploadedThemselves() {
        String hash = sha256("in an album");
        when(assetRepository.findHashesOfUser(eq(java.util.Set.of(hash)), eq(anna.getId()), anyCollection()))
                .thenAnswer(call -> {
                    // never an empty IN (): a placeholder id that matches nothing
                    assertThat(call.<java.util.Collection<UUID>>getArgument(2)).hasSize(1);
                    return List.of(hash);
                });

        assertThat(service.check(anna, "phone-1", List.of(new DeviceItem("d-1", hash)))).containsExactly("d-1");
    }

    @Test
    void verifyNamesOnlyItemsWhoseContentIsSafelyOnTheServer() {
        String safe = sha256("safe");
        String trashed = sha256("trashed");
        PhotoRootEntity own = root("Anna");
        when(rootRepository.findByOwnerUserEntityId(anna.getId())).thenReturn(List.of(own));
        when(deviceAssetRepository.findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(anna.getId(), "phone-1",
                List.of("d-safe", "d-trashed", "d-unknown")))
                .thenReturn(List.of(deviceAsset("d-safe", safe), deviceAsset("d-trashed", trashed)));
        when(assetRepository.findSafeHashesOfUser(java.util.Set.of(safe, trashed), anna.getId(), List.of(own.getId())))
                .thenReturn(List.of(safe));

        assertThat(service.verify(anna, "phone-1", List.of("d-safe", "d-trashed", "d-unknown")))
                .containsExactly("d-safe");
    }

    @Test
    void verifyOfItemsThisDeviceNeverBackedUpIsEmptyWithoutAskingForHashes() {
        assertThat(service.verify(anna, "phone-1", List.of("d-1"))).isEmpty();
        assertThat(service.verify(anna, "phone-1", List.of())).isEmpty();
        verify(assetRepository, never()).findSafeHashesOfUser(any(), any(), any());
    }

    private PhotoDeviceAssetEntity deviceAsset(String deviceAssetId, String sha256) {
        return PhotoDeviceAssetEntity.builder().userEntityId(anna.getId()).deviceId("phone-1")
                .deviceAssetId(deviceAssetId).sha256(sha256).build();
    }

    // ---- where uploads go ----------------------------------------------------------------------

    @Test
    void theUploadTargetIsWhatTheSharedComponentSays() {
        when(uploadTarget.nodeUrl()).thenReturn(Optional.of("https://node-b"));

        assertThat(service.uploadDirectory()).contains(directory);
        assertThat(service.uploadNodeUrl()).contains("https://node-b");
        properties.setUploadChunkSize(DataSize.ofMegabytes(2));
        assertThat(service.chunkSize()).isEqualTo(2 * 1024 * 1024);
    }
}

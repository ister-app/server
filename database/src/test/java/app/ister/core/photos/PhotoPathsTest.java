package app.ister.core.photos;

import app.ister.core.enums.PhotoKind;
import org.junit.jupiter.api.Test;

import java.time.LocalDateTime;
import java.util.Optional;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class PhotoPathsTest {

    @Test
    void kindFollowsTheExtensionWhateverItsCase() {
        assertEquals(Optional.of(PhotoKind.IMAGE), PhotoPaths.kindOf("/photos/anna/IMG_1.JPG"));
        assertEquals(Optional.of(PhotoKind.IMAGE), PhotoPaths.kindOf("s3://bucket/anna/a.heic"));
        assertEquals(Optional.of(PhotoKind.IMAGE), PhotoPaths.kindOf("/photos/raw/DSC_1.NEF"));
        assertEquals(Optional.of(PhotoKind.VIDEO), PhotoPaths.kindOf("/photos/anna/IMG_1.MOV"));
        assertEquals(Optional.empty(), PhotoPaths.kindOf("/photos/anna/notes.txt"));
        assertEquals(Optional.empty(), PhotoPaths.kindOf("/photos/anna/Thumbs.db"));
        assertEquals(Optional.empty(), PhotoPaths.kindOf("/photos/anna/noextension"));
    }

    @Test
    void hiddenFilesAreNotPhotos() {
        // macOS writes a "._IMG_1.JPG" resource fork next to every file it copies to a share.
        assertEquals(Optional.empty(), PhotoPaths.kindOf("/photos/anna/._IMG_1.JPG"));
    }

    @Test
    void theRootIsTheFirstFolderAndAnAlbumFolderCountsAsOne() {
        assertEquals("anna", PhotoPaths.rootNameOf("anna/2024/05/a.jpg"));
        assertEquals("anna", PhotoPaths.rootNameOf("anna/a.jpg"));
        assertEquals("", PhotoPaths.rootNameOf("loose.jpg"));
        assertEquals("albums/Summer 2024", PhotoPaths.rootNameOf("albums/Summer 2024/a.jpg"));
        assertEquals("albums/Summer 2024", PhotoPaths.rootNameOf("albums/Summer 2024/sub/a.jpg"));
        // A file loose in albums/ belongs to no album.
        assertEquals("", PhotoPaths.rootNameOf("albums/a.jpg"));
    }

    @Test
    void relativeAndFolder() {
        assertEquals("anna/2024/a.jpg", PhotoPaths.relative("/photos", "/photos/anna/2024/a.jpg"));
        assertEquals("anna/2024/a.jpg", PhotoPaths.relative("/photos/", "/photos/anna/2024/a.jpg"));
        assertEquals("anna/a.jpg", PhotoPaths.relative("s3://bucket/photos", "s3://bucket/photos/anna/a.jpg"));
        assertEquals("anna/2024", PhotoPaths.folderOf("anna/2024/a.jpg"));
        assertEquals("", PhotoPaths.folderOf("a.jpg"));
    }

    @Test
    void theStillAndTheClipOfALivePhotoShareABaseName() {
        assertEquals(PhotoPaths.baseNameOf("IMG_0001.HEIC"), PhotoPaths.baseNameOf("/x/img_0001.mov"));
    }

    @Test
    void theDateInAFileNameIsRead() {
        assertEquals(Optional.of(LocalDateTime.of(2024, 5, 1, 12, 30, 45)), PhotoPaths.takenAtFromFileName("IMG_20240501_123045.jpg"));
        assertEquals(Optional.of(LocalDateTime.of(2023, 1, 1, 10, 10, 10)), PhotoPaths.takenAtFromFileName("PXL_20230101_101010123.jpg"));
        assertEquals(Optional.of(LocalDateTime.of(2024, 5, 1, 12, 30, 45)), PhotoPaths.takenAtFromFileName("2024-05-01 12.30.45.jpg"));
        // A messenger only records the day.
        assertEquals(Optional.of(LocalDateTime.of(2024, 5, 1, 12, 0, 0)), PhotoPaths.takenAtFromFileName("IMG-20240501-WA0007.jpg"));
        assertEquals(Optional.empty(), PhotoPaths.takenAtFromFileName("IMG_0001.JPG"));
        // Digits that look like a date but are not one.
        assertEquals(Optional.empty(), PhotoPaths.takenAtFromFileName("scan_20241399.jpg"));
    }

    @Test
    void aNameIsMadeSafeForEveryFilesystem() {
        assertEquals("Summer 2024", PhotoPaths.safeName("Summer: 2024", "x"));
        assertEquals("a b", PhotoPaths.safeName("a/b", "x"));
        assertEquals("hidden", PhotoPaths.safeName("..hidden", "x"));
        assertEquals("trailing", PhotoPaths.safeName("trailing. ", "x"));
        assertEquals("fallback", PhotoPaths.safeName("///", "fallback"));
        assertEquals("fallback", PhotoPaths.safeName(null, "fallback"));
        assertEquals(120, PhotoPaths.safeName("a".repeat(300), "x").length());
    }

    @Test
    void onlyBrowserFormatsAreServedAsTheyAre() {
        assertTrue(PhotoPaths.browserDecodable("a.JPG"));
        assertTrue(PhotoPaths.browserDecodable("a.webp"));
        assertFalse(PhotoPaths.browserDecodable("a.heic"));
        assertFalse(PhotoPaths.browserDecodable("a.dng"));
        assertEquals("image/heic", PhotoPaths.mimeTypeOf("a.HEIC"));
        assertEquals("video/quicktime", PhotoPaths.mimeTypeOf("a.mov"));
    }
}

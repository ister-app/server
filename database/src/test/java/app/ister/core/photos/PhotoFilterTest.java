package app.ister.core.photos;

import app.ister.core.enums.PhotoKind;
import org.junit.jupiter.api.Test;

import java.time.LocalDateTime;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

class PhotoFilterTest {

    private static PhotoFilter full(Double south, Double west, Double north, Double east) {
        return new PhotoFilter(PhotoFilter.Scope.MINE, UUID.randomUUID(), "anna/2024", UUID.randomUUID(), true,
                PhotoKind.VIDEO, UUID.randomUUID(), LocalDateTime.parse("2024-05-01T00:00:00"),
                LocalDateTime.parse("2024-06-01T00:00:00"), "IMG_0001.HEIC", south, west, north, east);
    }

    @Test
    void ofGivesAScopeWithoutAnyNarrowing() {
        PhotoFilter filter = PhotoFilter.of(PhotoFilter.Scope.TRASH);

        assertEquals(new PhotoFilter(PhotoFilter.Scope.TRASH, null, null, null, null, null, null, null, null, null,
                null, null, null, null), filter);
        assertFalse(filter.hasBounds());
    }

    @Test
    void albumGivesTheAlbumScopeForThatAlbum() {
        UUID albumId = UUID.randomUUID();

        PhotoFilter filter = PhotoFilter.album(albumId);

        assertEquals(PhotoFilter.Scope.ALBUM, filter.scope());
        assertEquals(albumId, filter.albumId());
        assertNull(filter.folder());
        assertNull(filter.favorite());
        assertNull(filter.kind());
    }

    @Test
    void withScopeChangesTheScopeAndKeepsEveryOtherField() {
        PhotoFilter original = full(51.0, 4.0, 53.0, 7.0);

        PhotoFilter changed = original.withScope(PhotoFilter.Scope.ALL);

        assertEquals(new PhotoFilter(PhotoFilter.Scope.ALL, original.albumId(), original.folder(),
                original.directoryId(), original.favorite(), original.kind(), original.placeId(), original.from(),
                original.to(), original.fileName(), 51.0, 4.0, 53.0, 7.0), changed);
        assertEquals(PhotoFilter.Scope.MINE, original.scope(), "the original is not modified");
    }

    @Test
    void boundsNeedAllFourEdges() {
        assertTrue(full(51.0, 4.0, 53.0, 7.0).hasBounds());
        assertFalse(full(null, 4.0, 53.0, 7.0).hasBounds());
        assertFalse(full(51.0, null, 53.0, 7.0).hasBounds());
        assertFalse(full(51.0, 4.0, null, 7.0).hasBounds());
        assertFalse(full(51.0, 4.0, 53.0, null).hasBounds());
    }
}

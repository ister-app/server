package app.ister.core.photos;

import app.ister.core.enums.PhotoKind;

import java.time.LocalDateTime;
import java.util.UUID;

/**
 * Which photos a list shows. {@link Scope} picks the pool; the other fields narrow it and are all
 * optional. Trashed photos and the clips of live photos never show, except in {@link Scope#TRASH}.
 */
public record PhotoFilter(Scope scope, UUID albumId, String folder, UUID directoryId, Boolean favorite, PhotoKind kind,
                          UUID placeId, LocalDateTime from, LocalDateTime to, String fileName,
                          Double south, Double west, Double north, Double east) {

    public enum Scope {
        /** Photos in the caller's own roots: the personal timeline. */
        MINE,
        /** Photos in roots shared with everybody. */
        SHARED,
        /** One album (needs {@code albumId}). */
        ALBUM,
        /** Everything the caller may see: own, shared with all, and through albums. */
        ALL,
        /** What the caller put in the trash, or what was trashed from their own roots. */
        TRASH,
    }

    public static PhotoFilter of(Scope scope) {
        return new PhotoFilter(scope, null, null, null, null, null, null, null, null, null, null, null, null, null);
    }

    public static PhotoFilter album(UUID albumId) {
        return new PhotoFilter(Scope.ALBUM, albumId, null, null, null, null, null, null, null, null, null, null, null, null);
    }

    public PhotoFilter withScope(Scope newScope) {
        return new PhotoFilter(newScope, albumId, folder, directoryId, favorite, kind, placeId, from, to, fileName,
                south, west, north, east);
    }

    public boolean hasBounds() {
        return south != null && west != null && north != null && east != null;
    }
}

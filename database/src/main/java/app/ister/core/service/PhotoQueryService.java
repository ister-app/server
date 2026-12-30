package app.ister.core.service;

import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.photos.PhotoFilter;
import jakarta.persistence.EntityManager;
import jakarta.persistence.PersistenceContext;
import jakarta.persistence.Query;
import lombok.RequiredArgsConstructor;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.time.LocalDateTime;
import java.time.YearMonth;
import java.time.format.DateTimeParseException;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;

/**
 * The read side of photos: every list is one native query whose WHERE clause is assembled from a
 * {@link PhotoFilter}. The timeline is served as month buckets (a count per month, so a client can
 * lay out the whole scrollbar up front) plus the photos of one month at a time — page/size
 * pagination would mean a COUNT and a growing OFFSET over 100k rows on every scroll.
 *
 * <p>Access is part of the SQL, not a filter afterwards: a query can only return what the scope
 * lets the caller see. Callers resolve album access before asking for {@code Scope.ALBUM}.
 *
 * <p>The SQL text is concatenated, but only ever from the constant fragments in this class (and
 * one {@code int} LIMIT); every value that comes from a caller is a bound parameter. That is what
 * the S2077 suppression below stands for: keep it true when adding a clause.
 */
@SuppressWarnings("java:S2077")
@Service
@RequiredArgsConstructor
@Transactional(readOnly = true)
public class PhotoQueryService {

    /** One month of the timeline, as {@code yyyy-MM}, and how many photos it holds. */
    public record Bucket(String month, long count) {
    }

    public record FolderCount(UUID directoryId, String folder, long count, UUID newestAssetId) {
    }

    public record PlaceCount(UUID placeId, long count, UUID newestAssetId) {
    }

    /** A map marker: {@code count} photos around this point, one of them as the picture to show. */
    public record Cluster(double latitude, double longitude, long count, UUID sampleAssetId) {
    }

    @PersistenceContext
    private EntityManager entityManager;

    public List<Bucket> buckets(PhotoFilter filter, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        Where where = where(filter, user, allowedLibraryIds);
        Query query = entityManager.createNativeQuery(
                "SELECT to_char(a.taken_at, 'YYYY-MM') AS month, count(*) " + FROM + where.sql
                        + " GROUP BY 1 ORDER BY 1 DESC");
        where.bind(query);
        @SuppressWarnings("unchecked")
        List<Object[]> rows = query.getResultList();
        return rows.stream().map(row -> new Bucket((String) row[0], ((Number) row[1]).longValue())).toList();
    }

    /** The photos of one month ({@code yyyy-MM}), newest first. */
    public List<PhotoAssetEntity> month(PhotoFilter filter, String month, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        YearMonth yearMonth = yearMonth(month);
        Where where = where(filter, user, allowedLibraryIds);
        where.and("a.taken_at >= :monthStart AND a.taken_at < :monthEnd");
        where.params.put("monthStart", yearMonth.atDay(1).atStartOfDay());
        where.params.put("monthEnd", yearMonth.plusMonths(1).atDay(1).atStartOfDay());
        return list(where, 0);
    }

    private static YearMonth yearMonth(String month) {
        try {
            return YearMonth.parse(month);
        } catch (DateTimeParseException e) {
            throw new IllegalArgumentException("A month is written as 2024-05", e);
        }
    }

    /** The newest photos of a filter, for a "recent photos" shelf. */
    public List<PhotoAssetEntity> newest(PhotoFilter filter, int limit, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        return list(where(filter, user, allowedLibraryIds), Math.max(limit, 1));
    }

    public long count(PhotoFilter filter, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        Where where = where(filter, user, allowedLibraryIds);
        Query query = entityManager.createNativeQuery("SELECT count(*) " + FROM + where.sql);
        where.bind(query);
        return ((Number) query.getSingleResult()).longValue();
    }

    /** Every folder that directly holds photos of the filter, with its count and newest photo. */
    public List<FolderCount> folders(PhotoFilter filter, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        Where where = where(filter, user, allowedLibraryIds);
        Query query = entityManager.createNativeQuery(
                "SELECT a.directory_entity_id, a.folder, count(*), "
                        + "(array_agg(a.id ORDER BY a.taken_at DESC, a.id DESC))[1] "
                        + FROM + where.sql + " GROUP BY a.directory_entity_id, a.folder ORDER BY a.folder");
        where.bind(query);
        @SuppressWarnings("unchecked")
        List<Object[]> rows = query.getResultList();
        return rows.stream().map(row -> new FolderCount((UUID) row[0], (String) row[1],
                ((Number) row[2]).longValue(), (UUID) row[3])).toList();
    }

    public List<PlaceCount> places(PhotoFilter filter, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        Where where = where(filter, user, allowedLibraryIds);
        where.and("a.photo_place_entity_id IS NOT NULL");
        Query query = entityManager.createNativeQuery(
                "SELECT a.photo_place_entity_id, count(*), (array_agg(a.id ORDER BY a.taken_at DESC, a.id DESC))[1] "
                        + FROM + where.sql + " GROUP BY a.photo_place_entity_id ORDER BY 2 DESC");
        where.bind(query);
        @SuppressWarnings("unchecked")
        List<Object[]> rows = query.getResultList();
        return rows.stream().map(row -> new PlaceCount((UUID) row[0], ((Number) row[1]).longValue(), (UUID) row[2])).toList();
    }

    /**
     * Photos with coordinates, grouped on a grid whose cells shrink as the map zooms in (about 64
     * cells across the visible world at every zoom level), so a 100k-photo library is a few
     * hundred markers instead of 100k points.
     */
    public List<Cluster> clusters(PhotoFilter filter, int zoom, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        double cell = 360.0 / Math.pow(2, Math.clamp(zoom, 0, 22)) / 4.0;
        Where where = where(filter, user, allowedLibraryIds);
        where.and("a.latitude IS NOT NULL AND a.longitude IS NOT NULL");
        where.params.put("cell", cell);
        Query query = entityManager.createNativeQuery(
                "SELECT avg(a.latitude), avg(a.longitude), count(*), "
                        + "(array_agg(a.id ORDER BY a.taken_at DESC, a.id DESC))[1] "
                        + FROM + where.sql
                        + " GROUP BY floor(a.latitude / :cell), floor(a.longitude / :cell) ORDER BY 3 DESC LIMIT 2000");
        where.bind(query);
        @SuppressWarnings("unchecked")
        List<Object[]> rows = query.getResultList();
        return rows.stream().map(row -> new Cluster(((Number) row[0]).doubleValue(), ((Number) row[1]).doubleValue(),
                ((Number) row[2]).longValue(), (UUID) row[3])).toList();
    }

    private List<PhotoAssetEntity> list(Where where, int limit) {
        Query query = entityManager.createNativeQuery(
                "SELECT a.* " + FROM + where.sql + " ORDER BY a.taken_at DESC, a.id DESC"
                        + (limit > 0 && limit < Integer.MAX_VALUE ? " LIMIT " + limit : ""), PhotoAssetEntity.class);
        where.bind(query);
        @SuppressWarnings("unchecked")
        List<PhotoAssetEntity> result = query.getResultList();
        return result;
    }

    private static final String FROM =
            "FROM photo_asset_entity a JOIN photo_root_entity r ON r.id = a.photo_root_entity_id WHERE ";

    private static final String IN_VISIBLE_ALBUM = """
            EXISTS (SELECT 1 FROM photo_album_asset_entity aa
                    JOIN photo_album_entity al ON al.id = aa.photo_album_entity_id
                    LEFT JOIN photo_album_member_entity m
                           ON m.photo_album_entity_id = al.id AND m.user_entity_id = :userId
                    WHERE aa.photo_asset_entity_id = a.id AND (al.owner_user_entity_id = :userId OR m.id IS NOT NULL))""";

    private static final class Where {
        private String sql;
        private final Map<String, Object> params = new HashMap<>();

        Where(String sql) {
            this.sql = sql;
        }

        void and(String clause) {
            sql = sql + " AND " + clause;
        }

        void bind(Query query) {
            params.forEach(query::setParameter);
        }
    }

    private Where where(PhotoFilter filter, UserEntity user, Optional<Set<UUID>> allowedLibraryIds) {
        String shared = "(r.visible_to_all AND " + libraryClause(allowedLibraryIds) + ")";
        Where where = switch (filter.scope()) {
            case MINE -> new Where("r.owner_user_entity_id = :userId");
            case SHARED -> new Where(shared);
            case ALBUM -> {
                Where album = new Where("EXISTS (SELECT 1 FROM photo_album_asset_entity sel "
                        + "WHERE sel.photo_asset_entity_id = a.id AND sel.photo_album_entity_id = :albumId)");
                album.params.put("albumId", filter.albumId());
                yield album;
            }
            case ALL -> new Where("(r.owner_user_entity_id = :userId OR " + shared + " OR " + IN_VISIBLE_ALBUM + ")");
            case TRASH -> new Where("(a.trashed_by_user_entity_id = :userId OR r.owner_user_entity_id = :userId)");
        };
        if (where.sql.contains(":userId")) {
            where.params.put("userId", requireUser(user).getId());
        }
        if (where.sql.contains(":libraryIds")) {
            where.params.put("libraryIds", allowedLibraryIds.orElseThrow());
        }
        where.and(filter.scope() == PhotoFilter.Scope.TRASH
                ? "a.trashed_at IS NOT NULL AND a.purge_requested = FALSE"
                : "a.trashed_at IS NULL");
        where.and("a.live_parent_id IS NULL");
        narrow(where, filter, user);
        return where;
    }

    private static String libraryClause(Optional<Set<UUID>> allowedLibraryIds) {
        if (allowedLibraryIds.isEmpty()) {
            return "TRUE";
        }
        if (allowedLibraryIds.get().isEmpty()) {
            return "FALSE";
        }
        return "EXISTS (SELECT 1 FROM directory_entity d WHERE d.id = a.directory_entity_id "
                + "AND d.library_entity_id IN (:libraryIds))";
    }

    private static void narrow(Where where, PhotoFilter filter, UserEntity user) {
        if (filter.folder() != null) {
            where.and("a.folder = :folder");
            where.params.put("folder", filter.folder());
        }
        if (filter.directoryId() != null) {
            where.and("a.directory_entity_id = :directoryId");
            where.params.put("directoryId", filter.directoryId());
        }
        if (Boolean.TRUE.equals(filter.favorite())) {
            where.and("EXISTS (SELECT 1 FROM photo_favorite_entity f WHERE f.photo_asset_entity_id = a.id "
                    + "AND f.user_entity_id = :favoriteUserId)");
            where.params.put("favoriteUserId", requireUser(user).getId());
        }
        if (filter.kind() != null) {
            where.and("a.kind = :kind");
            where.params.put("kind", filter.kind().name());
        }
        if (filter.placeId() != null) {
            where.and("a.photo_place_entity_id = :placeId");
            where.params.put("placeId", filter.placeId());
        }
        if (filter.from() != null) {
            where.and("a.taken_at >= :takenFrom");
            where.params.put("takenFrom", filter.from());
        }
        if (filter.to() != null) {
            where.and("a.taken_at < :takenTo");
            where.params.put("takenTo", filter.to());
        }
        if (filter.fileName() != null && !filter.fileName().isBlank()) {
            where.and("lower(a.file_name) LIKE :fileName ESCAPE '\\'");
            where.params.put("fileName", "%" + escapeLike(filter.fileName().toLowerCase()) + "%");
        }
        if (filter.hasBounds()) {
            where.and("a.latitude BETWEEN :south AND :north");
            where.params.put("south", filter.south());
            where.params.put("north", filter.north());
            // A view across the antimeridian has west > east.
            where.and(filter.west() <= filter.east()
                    ? "a.longitude BETWEEN :west AND :east"
                    : "(a.longitude >= :west OR a.longitude <= :east)");
            where.params.put("west", filter.west());
            where.params.put("east", filter.east());
        }
    }

    /** Only an album listing can do without a user; every other scope and the favorite filter name one. */
    private static UserEntity requireUser(UserEntity user) {
        return Objects.requireNonNull(user, "this photo filter needs the user it is evaluated for");
    }

    private static String escapeLike(String value) {
        return value.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_");
    }

    /** Kept for symmetry with the entity type: the local time a string from a client means. */
    public static LocalDateTime parseLocal(String value) {
        return value == null || value.isBlank() ? null : LocalDateTime.parse(value);
    }
}

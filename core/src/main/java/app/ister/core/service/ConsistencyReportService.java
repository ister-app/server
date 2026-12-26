package app.ister.core.service;

import jakarta.persistence.EntityManager;
import jakarta.persistence.TypedQuery;
import lombok.RequiredArgsConstructor;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.util.ArrayList;
import java.util.List;
import java.util.UUID;
import java.util.function.Function;

/**
 * Answers "what in the library is incomplete" with a query instead of a hand-written SQL session:
 * items the metadata fetch never filled, items without artwork, video files that were never
 * analysed, and the same TMDB title twice in one library. Read-only; what to do about a finding
 * is {@code refreshMetadata}, {@code republishEvent} or a rename, and up to the admin.
 *
 * <p>Photo libraries are not covered: their content is their owner's.
 */
@Service
@RequiredArgsConstructor
public class ConsistencyReportService {

    public static final int DEFAULT_LIMIT = 100;
    public static final int MAX_LIMIT = 1000;

    public enum Check {
        /** Movies, shows, episodes, albums and books without a single metadata row. */
        ITEMS_WITHOUT_METADATA,
        /** Movies, shows, albums and books without a single image. */
        ITEMS_WITHOUT_ARTWORK,
        /** Movie and episode files without stream rows: the analysis never completed. */
        MEDIA_FILES_WITHOUT_STREAMS,
        /** Movies or shows that share a TMDB id with another one in the same library. */
        DUPLICATE_TMDB_IDS
    }

    /**
     * @param type   MOVIE, SHOW, EPISODE, ALBUM, BOOK or MEDIA_FILE
     * @param detail what makes it a finding beyond the check itself: the path, the shared TMDB id
     */
    public record Item(String type, UUID id, String title, String detail) {
    }

    /** @param total how many findings there are; {@code items} holds the first {@code limit} */
    public record Report(Check check, long total, List<Item> items) {
    }

    /** One entity type's share of a check: {@code select <columns> from <source> where <condition>}. */
    private record Part(String type, String columns, String source, String condition, String libraryPath,
                        String order, Function<Object[], Item> mapper) {
    }

    private static final String MOVIE = "MOVIE";
    private static final String MOVIE_ENTITY = "MovieEntity";
    private static final String SHOW_ENTITY = "ShowEntity";

    private final EntityManager entityManager;

    // Every piece of the queries is a constant of this class; what a caller gives is bound.
    @SuppressWarnings("java:S2077")
    @Transactional(readOnly = true)
    public Report report(Check check, UUID libraryId, Integer limit) {
        int max = Math.clamp(limit == null ? DEFAULT_LIMIT : limit, 1, MAX_LIMIT);
        long total = 0;
        List<Item> items = new ArrayList<>();
        for (Part part : parts(check)) {
            String where = " where " + part.condition()
                    + (libraryId == null ? "" : " and " + part.libraryPath() + " = :libraryId");
            total += bind(entityManager.createQuery("select count(x) from " + part.source() + where, Long.class), libraryId)
                    .getSingleResult();
            if (items.size() < max) {
                bind(entityManager.createQuery("select " + part.columns() + " from " + part.source() + where
                        + " order by " + part.order(), Object[].class), libraryId)
                        .setMaxResults(max - items.size()).getResultList().stream()
                        .map(part.mapper()).forEach(items::add);
            }
        }
        return new Report(check, total, items);
    }

    private static <T> TypedQuery<T> bind(TypedQuery<T> query, UUID libraryId) {
        return libraryId == null ? query : query.setParameter("libraryId", libraryId);
    }

    private static List<Part> parts(Check check) {
        return switch (check) {
            case ITEMS_WITHOUT_METADATA -> List.of(
                    named(MOVIE, MOVIE_ENTITY, noMetadata("movieEntity")),
                    named("SHOW", SHOW_ENTITY, noMetadata("showEntity")),
                    new Part("EPISODE", "x.id, s.name, se.number, x.number",
                            "EpisodeEntity x join x.showEntity s join x.seasonEntity se",
                            noMetadata("episodeEntity"), "s.libraryEntity.id", "s.name, se.number, x.number, x.id",
                            row -> new Item("EPISODE", (UUID) row[0],
                                    String.format("%s S%02dE%02d", row[1], row[2], row[3]), null)),
                    named("ALBUM", "AlbumEntity", noMetadata("albumEntity")),
                    named("BOOK", "BookEntity", noMetadata("bookEntity")));
            case ITEMS_WITHOUT_ARTWORK -> List.of(
                    named(MOVIE, MOVIE_ENTITY, noImage("movieEntityId")),
                    named("SHOW", SHOW_ENTITY, noImage("showEntityId")),
                    named("ALBUM", "AlbumEntity", noImage("albumEntityId")),
                    named("BOOK", "BookEntity", noImage("bookEntityId")));
            case MEDIA_FILES_WITHOUT_STREAMS -> List.of(
                    new Part("MEDIA_FILE", "x.id, x.path", "MediaFileEntity x",
                            "(x.movieEntity is not null or x.episodeEntity is not null)"
                                    + " and not exists (select st.id from MediaFileStreamEntity st where st.mediaFileEntity = x)",
                            "x.directoryEntity.libraryEntity.id", "x.path, x.id",
                            row -> new Item("MEDIA_FILE", (UUID) row[0], fileName((String) row[1]), (String) row[1])));
            case DUPLICATE_TMDB_IDS -> List.of(duplicates(MOVIE, MOVIE_ENTITY), duplicates("SHOW", SHOW_ENTITY));
        };
    }

    /** An item type with a {@code name}, a {@code releaseYear} and a library of its own. */
    private static Part named(String type, String entity, String condition) {
        return new Part(type, "x.id, x.name, x.releaseYear", entity + " x", condition, "x.libraryEntity.id",
                "x.name, x.id", row -> new Item(type, (UUID) row[0], title((String) row[1], (Integer) row[2]), null));
    }

    private static Part duplicates(String type, String entity) {
        return new Part(type, "x.id, x.name, x.releaseYear, x.tmdbId", entity + " x",
                "x.tmdbId is not null and exists (select o.id from " + entity
                        + " o where o.tmdbId = x.tmdbId and o.libraryEntity = x.libraryEntity and o.id <> x.id)",
                "x.libraryEntity.id", "x.tmdbId, x.name, x.id",
                row -> new Item(type, (UUID) row[0], title((String) row[1], (Integer) row[2]), "TMDB " + row[3]));
    }

    private static String noMetadata(String association) {
        return "not exists (select md.id from MetadataEntity md where md." + association + " = x)";
    }

    private static String noImage(String ownerIdField) {
        return "not exists (select i.id from ImageEntity i where i." + ownerIdField + " = x.id)";
    }

    private static String title(String name, Integer year) {
        return year == null || year <= 0 ? name : name + " (" + year + ")";
    }

    private static String fileName(String path) {
        return path == null ? null : path.substring(path.lastIndexOf('/') + 1);
    }
}

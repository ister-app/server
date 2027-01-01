package app.ister.core;

import app.ister.core.enums.EventType;

import java.util.EnumMap;
import java.util.Map;
import java.util.Optional;

public class MessageQueue {

    public static final String APP_ISTER_SERVER_EPISODE_FOUND = "app.ister.server.EpisodeFound";
    public static final String APP_ISTER_SERVER_FILE_SCAN_REQUESTED = "app.ister.server.FileScanRequested";
    public static final String APP_ISTER_SERVER_MEDIA_FILE_FOUND = "app.ister.server.MediaFileFound";
    public static final String APP_ISTER_SERVER_MOVIE_FOUND = "app.ister.server.MovieFound";
    public static final String APP_ISTER_SERVER_NEW_DIRECTORIES_SCAN_REQUESTED = "app.ister.server.NewDirectoriesScanRequested";
    public static final String APP_ISTER_SERVER_METADATA_BACKFILL_REQUESTED = "app.ister.server.MetadataBackfillRequested";
    public static final String APP_ISTER_SERVER_NFO_FILE_FOUND = "app.ister.server.NfoFileFound";
    public static final String APP_ISTER_SERVER_SHOW_FOUND = "app.ister.server.ShowFound";
    public static final String APP_ISTER_SERVER_SUBTITLE_FILE_FOUND = "app.ister.server.SubtitleFileFound";
    public static final String APP_ISTER_SERVER_IMAGE_FOUND = "app.ister.server.ImageFound";
    public static final String APP_ISTER_SERVER_UPDATE_IMAGES_REQUESTED = "app.ister.server.UpdateImagesRequested";
    public static final String APP_ISTER_SERVER_ANALYZE_DATA = "app.ister.server.AnalyzeData";
    public static final String APP_ISTER_SERVER_TRANSCODE_REQUESTED = "app.ister.server.TranscodeRequested";
    public static final String APP_ISTER_SERVER_TRANSCODE_PASS_REQUESTED = "app.ister.server.TranscodePassRequested";
    public static final String APP_ISTER_SERVER_PRE_TRANSCODE_RECENTLY_WATCHED = "app.ister.server.PreTranscodeRecentlyWatched";
    public static final String APP_ISTER_SERVER_PERSON_FOUND = "app.ister.server.PersonFound";
    public static final String APP_ISTER_SERVER_ALBUM_FOUND = "app.ister.server.AlbumFound";
    public static final String APP_ISTER_SERVER_AUDIO_FILE_FOUND = "app.ister.server.AudioFileFound";
    public static final String APP_ISTER_SERVER_BOOK_FOUND = "app.ister.server.BookFound";
    public static final String APP_ISTER_SERVER_EPUB_FILE_FOUND = "app.ister.server.EpubFileFound";
    public static final String APP_ISTER_SERVER_COMIC_FILE_FOUND = "app.ister.server.ComicFileFound";
    public static final String APP_ISTER_SERVER_COMIC_SERIES_FOUND = "app.ister.server.ComicSeriesFound";
    public static final String APP_ISTER_SERVER_PHOTO_FILE_FOUND = "app.ister.server.PhotoFileFound";
    public static final String APP_ISTER_SERVER_PHOTO_PLACE_LOOKUP = "app.ister.server.PhotoPlaceLookup";
    public static final String APP_ISTER_SERVER_GAME_FOUND = "app.ister.server.GameFound";
    public static final String APP_ISTER_SERVER_PODCAST_REFRESH_REQUESTED = "app.ister.server.PodcastRefreshRequested";
    public static final String APP_ISTER_SERVER_PODCAST_EPISODE_DOWNLOAD_REQUESTED = "app.ister.server.PodcastEpisodeDownloadRequested";
    public static final String APP_ISTER_SERVER_CONTINUE_WATCHING_REBUILD_REQUESTED = "app.ister.server.ContinueWatchingRebuildRequested";
    public static final String APP_ISTER_SERVER_DETECT_SEGMENTS = "app.ister.server.DetectSegments";
    public static final String APP_ISTER_SERVER_SUBTITLE_EXTRACT_REQUESTED = "app.ister.server.SubtitleExtractRequested";
    public static final String APP_ISTER_SERVER_SEARCH_INDEX_REQUESTED = "app.ister.server.SearchIndexRequested";
    public static final String APP_ISTER_SERVER_SEARCH_REINDEX_REQUESTED = "app.ister.server.SearchReindexRequested";

    private static final Map<EventType, String> BASE_NAMES = new EnumMap<>(EventType.class);

    static {
        BASE_NAMES.put(EventType.NEW_DIRECTORIES_SCAN_REQUEST, APP_ISTER_SERVER_NEW_DIRECTORIES_SCAN_REQUESTED);
        BASE_NAMES.put(EventType.METADATA_BACKFILL_REQUESTED, APP_ISTER_SERVER_METADATA_BACKFILL_REQUESTED);
        BASE_NAMES.put(EventType.FILE_SCAN_REQUESTED, APP_ISTER_SERVER_FILE_SCAN_REQUESTED);
        BASE_NAMES.put(EventType.SHOW_FOUND, APP_ISTER_SERVER_SHOW_FOUND);
        BASE_NAMES.put(EventType.EPISODE_FOUND, APP_ISTER_SERVER_EPISODE_FOUND);
        BASE_NAMES.put(EventType.MEDIA_FILE_FOUND, APP_ISTER_SERVER_MEDIA_FILE_FOUND);
        BASE_NAMES.put(EventType.MOVIE_FOUND, APP_ISTER_SERVER_MOVIE_FOUND);
        BASE_NAMES.put(EventType.NFO_FILE_FOUND, APP_ISTER_SERVER_NFO_FILE_FOUND);
        BASE_NAMES.put(EventType.SUBTITLE_FILE_FOUND, APP_ISTER_SERVER_SUBTITLE_FILE_FOUND);
        BASE_NAMES.put(EventType.IMAGE_FOUND, APP_ISTER_SERVER_IMAGE_FOUND);
        BASE_NAMES.put(EventType.UPDATE_IMAGES_REQUESTED, APP_ISTER_SERVER_UPDATE_IMAGES_REQUESTED);
        BASE_NAMES.put(EventType.ANALYZE_DATA, APP_ISTER_SERVER_ANALYZE_DATA);
        BASE_NAMES.put(EventType.TRANSCODE_REQUESTED, APP_ISTER_SERVER_TRANSCODE_REQUESTED);
        BASE_NAMES.put(EventType.TRANSCODE_PASS_REQUESTED, APP_ISTER_SERVER_TRANSCODE_PASS_REQUESTED);
        BASE_NAMES.put(EventType.PRE_TRANSCODE_RECENTLY_WATCHED, APP_ISTER_SERVER_PRE_TRANSCODE_RECENTLY_WATCHED);
        BASE_NAMES.put(EventType.PERSON_FOUND, APP_ISTER_SERVER_PERSON_FOUND);
        BASE_NAMES.put(EventType.ALBUM_FOUND, APP_ISTER_SERVER_ALBUM_FOUND);
        BASE_NAMES.put(EventType.AUDIO_FILE_FOUND, APP_ISTER_SERVER_AUDIO_FILE_FOUND);
        BASE_NAMES.put(EventType.BOOK_FOUND, APP_ISTER_SERVER_BOOK_FOUND);
        BASE_NAMES.put(EventType.EPUB_FILE_FOUND, APP_ISTER_SERVER_EPUB_FILE_FOUND);
        BASE_NAMES.put(EventType.COMIC_FILE_FOUND, APP_ISTER_SERVER_COMIC_FILE_FOUND);
        BASE_NAMES.put(EventType.COMIC_SERIES_FOUND, APP_ISTER_SERVER_COMIC_SERIES_FOUND);
        BASE_NAMES.put(EventType.PODCAST_REFRESH_REQUESTED, APP_ISTER_SERVER_PODCAST_REFRESH_REQUESTED);
        BASE_NAMES.put(EventType.PODCAST_EPISODE_DOWNLOAD_REQUESTED, APP_ISTER_SERVER_PODCAST_EPISODE_DOWNLOAD_REQUESTED);
        BASE_NAMES.put(EventType.CONTINUE_WATCHING_REBUILD_REQUESTED, APP_ISTER_SERVER_CONTINUE_WATCHING_REBUILD_REQUESTED);
        BASE_NAMES.put(EventType.DETECT_SEGMENTS, APP_ISTER_SERVER_DETECT_SEGMENTS);
        BASE_NAMES.put(EventType.SUBTITLE_EXTRACT_REQUESTED, APP_ISTER_SERVER_SUBTITLE_EXTRACT_REQUESTED);
        BASE_NAMES.put(EventType.GAME_FOUND, APP_ISTER_SERVER_GAME_FOUND);
        BASE_NAMES.put(EventType.PHOTO_FILE_FOUND, APP_ISTER_SERVER_PHOTO_FILE_FOUND);
        BASE_NAMES.put(EventType.PHOTO_PLACE_LOOKUP, APP_ISTER_SERVER_PHOTO_PLACE_LOOKUP);
        BASE_NAMES.put(EventType.SEARCH_INDEX_REQUESTED, APP_ISTER_SERVER_SEARCH_INDEX_REQUESTED);
        BASE_NAMES.put(EventType.SEARCH_REINDEX_REQUESTED, APP_ISTER_SERVER_SEARCH_REINDEX_REQUESTED);
    }

    /**
     * The queue base name of an event; a directory- or node-scoped queue is that name plus
     * {@code .<suffix>}. Empty for the event types that are no longer published.
     */
    public static Optional<String> baseName(EventType eventType) {
        return Optional.ofNullable(BASE_NAMES.get(eventType));
    }

    /** Whether {@code queueName} is the queue of {@code eventType}, scoped or not. */
    public static boolean isQueueOf(EventType eventType, String queueName) {
        String base = BASE_NAMES.get(eventType);
        return base != null && (queueName.equals(base) || queueName.startsWith(base + "."));
    }

    private MessageQueue() {
        throw new IllegalStateException("Utility class");
    }

}

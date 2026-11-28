package app.ister.core.enums;

public enum EventType {
    NEW_DIRECTORIES_SCAN_REQUEST,
    METADATA_BACKFILL_REQUESTED,
    FILE_SCAN_REQUESTED,
    SHOW_FOUND,
    EPISODE_FOUND,
    MEDIA_FILE_FOUND,
    MOVIE_FOUND,
    NFO_FILE_FOUND,
    SUBTITLE_FILE_FOUND,
    IMAGE_FOUND,
    UPDATE_IMAGES_REQUESTED,
    ANALYZE_DATA,
    TRANSCODE_REQUESTED,
    TRANSCODE_PASS_REQUESTED,
    PRE_TRANSCODE_RECENTLY_WATCHED,
    PERSON_FOUND,
    ALBUM_FOUND,
    /** No longer published (never had a queue or consumer); kept because the value is persisted. */
    TRACK_FOUND,
    AUDIO_FILE_FOUND,
    BOOK_FOUND,
    /** No longer published (never had a queue or consumer); kept because the value is persisted. */
    CHAPTER_FOUND,
    EPUB_FILE_FOUND,
    COMIC_FILE_FOUND,
    COMIC_SERIES_FOUND,
    /** No longer published (never had a queue or consumer); kept because the value is persisted. */
    PODCAST_FOUND,
    /** No longer published (never had a queue or consumer); kept because the value is persisted. */
    PODCAST_EPISODE_FOUND,
    PODCAST_REFRESH_REQUESTED,
    PODCAST_EPISODE_DOWNLOAD_REQUESTED,
    CONTINUE_WATCHING_REBUILD_REQUESTED,
    DETECT_SEGMENTS,
    SUBTITLE_EXTRACT_REQUESTED,
    GAME_FOUND,
    /** A photo or video in a PHOTO library: read metadata, hash it, cut the preview. */
    PHOTO_FILE_FOUND,
    /** Reverse-geocode a photo's coordinates to a place (only with a geocoder configured). */
    PHOTO_PLACE_LOOKUP,
    SEARCH_INDEX_REQUESTED,
    SEARCH_REINDEX_REQUESTED,
}

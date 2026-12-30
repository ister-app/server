package app.ister.core.service;

import app.ister.core.config.StatusExchangeConfig;
import app.ister.core.eventdata.*;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.core.RabbitTemplate;
import org.springframework.stereotype.Service;

import static app.ister.core.MessageQueue.*;

@Service
@Slf4j
public class MessageSender {

    private final RabbitTemplate rabbitTemplate;

    public MessageSender(final RabbitTemplate rabbitTemplate) {
        this.rabbitTemplate = rabbitTemplate;
    }

    /** Sends a message to a directory/node-scoped queue ({@code baseQueue.suffix}). */
    private void send(String baseQueue, String suffix, MessageData data) {
        send(baseQueue + "." + suffix, data);
    }

    /** Sends a message to a queue; any consumer bound to it may pick it up. */
    private void send(String queue, MessageData data) {
        log.debug("Sending message for queue: {} and data: {}", queue, data);
        rabbitTemplate.convertAndSend(queue, data);
    }

    /** Broadcasts a status message (node activity, queue stats, failure, playback) to all nodes. */
    public void sendStatus(Object statusData) {
        rabbitTemplate.convertAndSend(StatusExchangeConfig.STATUS_EXCHANGE, "", statusData);
    }

    // disk module

    public void sendFileScanRequested(FileScanRequestedData fileScanRequestedData, String directoryName) {
        send(APP_ISTER_SERVER_FILE_SCAN_REQUESTED, directoryName, fileScanRequestedData);
    }

    public void sendImageFound(ImageFoundData imageFoundData, String directoryName) {
        send(APP_ISTER_SERVER_IMAGE_FOUND, directoryName, imageFoundData);
    }

    public void sendMediaFileFound(MediaFileFoundData mediaFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_MEDIA_FILE_FOUND, directoryName, mediaFileFoundData);
    }

    public void sendNewDirectoriesScanRequested(NewDirectoriesScanRequestedData newDirectoriesScanRequestedData, String directoryName) {
        send(APP_ISTER_SERVER_NEW_DIRECTORIES_SCAN_REQUESTED, directoryName, newDirectoriesScanRequestedData);
    }

    public void sendNfoFileFound(NfoFileFoundData nfoFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_NFO_FILE_FOUND, directoryName, nfoFileFoundData);
    }

    public void sendSubtitleFileFound(SubtitleFileFoundData subtitleFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_SUBTITLE_FILE_FOUND, directoryName, subtitleFileFoundData);
    }

    /** Directory-scoped, like sendMediaFileFound; a helper node (app.ister.helper.disks) may consume it too. */
    public void sendDetectSegments(DetectSegmentsData detectSegmentsData, String directoryName) {
        send(APP_ISTER_SERVER_DETECT_SEGMENTS, directoryName, detectSegmentsData);
    }

    /**
     * Directory-scoped like sendDetectSegments; helper nodes may consume the directory's queue
     * too (app.ister.helper.disks) and read the file over HTTP from the owner.
     */
    public void sendSubtitleExtractRequested(SubtitleExtractRequestedData data, String directoryName) {
        send(APP_ISTER_SERVER_SUBTITLE_EXTRACT_REQUESTED, directoryName, data);
    }

    public void sendUpdateImagesRequested(UpdateImagesRequestedData updateImagesRequestedData, String directoryName) {
        send(APP_ISTER_SERVER_UPDATE_IMAGES_REQUESTED, directoryName, updateImagesRequestedData);
    }

    // worker module

    public void sendMetadataBackfillRequested(MetadataBackfillRequestedData metadataBackfillRequestedData) {
        send(APP_ISTER_SERVER_METADATA_BACKFILL_REQUESTED, metadataBackfillRequestedData);
    }

    public void sendEpisodeFound(EpisodeFoundData episodeFoundData) {
        send(APP_ISTER_SERVER_EPISODE_FOUND, episodeFoundData);
    }

    public void sendMovieFound(MovieFoundData movieFoundData) {
        send(APP_ISTER_SERVER_MOVIE_FOUND, movieFoundData);
    }

    public void sendShowFound(ShowFoundData showFoundData) {
        send(APP_ISTER_SERVER_SHOW_FOUND, showFoundData);
    }

    // API → worker (no suffix, any worker can pick it up like sendMovieFound)
    public void sendAnalyzeData(AnalyzeData data) {
        send(APP_ISTER_SERVER_ANALYZE_DATA, data);
    }

    // transcoder module (directory-scoped, like sendMediaFileFound)
    public void sendTranscodeRequested(TranscodeRequestedData transcodeRequestedData, String directoryName) {
        send(APP_ISTER_SERVER_TRANSCODE_REQUESTED, directoryName, transcodeRequestedData);
    }

    public void sendTranscodePassRequested(TranscodePassRequestedData transcodePassRequestedData, String directoryName) {
        send(APP_ISTER_SERVER_TRANSCODE_PASS_REQUESTED, directoryName, transcodePassRequestedData);
    }

    public void sendPreTranscodeRecentlyWatched(PreTranscodeRecentlyWatchedData data, String diskName) {
        send(APP_ISTER_SERVER_PRE_TRANSCODE_RECENTLY_WATCHED, diskName, data);
    }

    public void sendPersonFound(PersonFoundData personFoundData) {
        send(APP_ISTER_SERVER_PERSON_FOUND, personFoundData);
    }

    public void sendPersonFound(PersonFoundData personFoundData, String nodeName) {
        send(APP_ISTER_SERVER_PERSON_FOUND, nodeName, personFoundData);
    }

    public void sendAlbumFound(AlbumFoundData albumFoundData) {
        send(APP_ISTER_SERVER_ALBUM_FOUND, albumFoundData);
    }

    public void sendAlbumFound(AlbumFoundData albumFoundData, String nodeName) {
        send(APP_ISTER_SERVER_ALBUM_FOUND, nodeName, albumFoundData);
    }

    public void sendAudioFileFound(AudioFileFoundData audioFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_AUDIO_FILE_FOUND, directoryName, audioFileFoundData);
    }

    public void sendBookFound(BookFoundData bookFoundData) {
        send(APP_ISTER_SERVER_BOOK_FOUND, bookFoundData);
    }

    public void sendEpubFileFound(EpubFileFoundData epubFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_EPUB_FILE_FOUND, directoryName, epubFileFoundData);
    }

    public void sendComicFileFound(ComicFileFoundData comicFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_COMIC_FILE_FOUND, directoryName, comicFileFoundData);
    }

    /** Directory-scoped: the node that owns the directory reads the photo's bytes. */
    public void sendPhotoFileFound(PhotoFileFoundData photoFileFoundData, String directoryName) {
        send(APP_ISTER_SERVER_PHOTO_FILE_FOUND, directoryName, photoFileFoundData);
    }

    /** Global queue: any worker node may ask the geocoder. */
    public void sendPhotoPlaceLookup(PhotoPlaceLookupData photoPlaceLookupData) {
        send(APP_ISTER_SERVER_PHOTO_PLACE_LOOKUP, photoPlaceLookupData);
    }

    public void sendComicSeriesFound(ComicSeriesFoundData comicSeriesFoundData) {
        send(APP_ISTER_SERVER_COMIC_SERIES_FOUND, comicSeriesFoundData);
    }

    /** Global queue: any worker node enriches a new or changed game (PARAM.SFO, Ludusavi save paths). */
    public void sendGameFound(GameFoundData gameFoundData) {
        send(APP_ISTER_SERVER_GAME_FOUND, gameFoundData);
    }

    /** To a node that can read the directory: what is known of a PS3 game is in its files. */
    public void sendGameFound(GameFoundData gameFoundData, String directoryName) {
        send(APP_ISTER_SERVER_GAME_FOUND, directoryName, gameFoundData);
    }

    /** Global queue: any worker node may pick up a feed refresh. */
    public void sendPodcastRefreshRequested(PodcastRefreshRequestedData data) {
        send(APP_ISTER_SERVER_PODCAST_REFRESH_REQUESTED, data);
    }

    /** Directory-scoped to a cache directory: the download lands on that node's disk. */
    public void sendPodcastEpisodeDownloadRequested(PodcastEpisodeDownloadRequestedData data, String cacheDirectoryName) {
        send(APP_ISTER_SERVER_PODCAST_EPISODE_DOWNLOAD_REQUESTED, cacheDirectoryName, data);
    }

    // Worker → disk (directory-scoped, like sendMediaFileFound)
    public void sendAnalyzeData(AnalyzeData data, String directoryName) {
        send(APP_ISTER_SERVER_ANALYZE_DATA, directoryName, data);
    }

    /** Global queue: any worker node may rebuild a user's continue-watching list. */
    public void sendContinueWatchingRebuildRequested(ContinueWatchingRebuildRequestedData data) {
        send(APP_ISTER_SERVER_CONTINUE_WATCHING_REBUILD_REQUESTED, data);
    }

    // search module (no suffix; dropped when no search node consumes the queue)

    public void sendSearchIndexRequested(SearchIndexRequestedData searchIndexRequestedData) {
        send(APP_ISTER_SERVER_SEARCH_INDEX_REQUESTED, searchIndexRequestedData);
    }

    public void sendSearchReindexRequested(SearchReindexRequestedData searchReindexRequestedData) {
        send(APP_ISTER_SERVER_SEARCH_REINDEX_REQUESTED, searchReindexRequestedData);
    }
}

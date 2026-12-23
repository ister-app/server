package app.ister.core.service;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileEpisodeEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.eventdata.AudioFileFoundData;
import app.ister.core.eventdata.ComicFileFoundData;
import app.ister.core.eventdata.EpubFileFoundData;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.repository.MediaFileEpisodeRepository;
import org.springframework.stereotype.Component;

import java.util.List;
import java.util.UUID;

/**
 * The analysis event of a media file that already has its row: what the scanner publishes when
 * it first registers the file, rebuilt from the row. Which event that is depends on what the
 * file is: audio (track or audiobook chapter), an epub, a comic archive, or video.
 *
 * <p>Call it inside a transaction: it reads the row's associations.
 */
@Component
// Sonar FP: Lombok @SuperBuilder declares builder() on the subclass itself
@SuppressWarnings("java:S3252")
public class MediaFileAnalysisEvents {

    private final MessageSender messageSender;
    private final MediaFileEpisodeRepository mediaFileEpisodeRepository;

    public MediaFileAnalysisEvents(MessageSender messageSender, MediaFileEpisodeRepository mediaFileEpisodeRepository) {
        this.messageSender = messageSender;
        this.mediaFileEpisodeRepository = mediaFileEpisodeRepository;
    }

    /**
     * Whether the file has an analysis event of its own. A game file is covered by its game's
     * {@code GAME_FOUND}, a downloaded podcast episode by its download.
     */
    public static boolean supports(MediaFileEntity mediaFile) {
        return mediaFile.getGameEntity() == null && mediaFile.getPodcastEpisodeEntity() == null;
    }

    /** @return the publication, to run after the transaction that read the row has committed */
    public Runnable analysisEvent(DirectoryEntity directory, MediaFileEntity mediaFile) {
        String directoryName = directory.getName();
        String path = mediaFile.getPath();
        if (mediaFile.getTrackEntity() != null || mediaFile.getChapterEntity() != null) {
            AudioFileFoundData data = AudioFileFoundData.fromMediaFileEntity(mediaFile);
            return () -> messageSender.sendAudioFileFound(data, directoryName);
        }
        if (mediaFile.getBookEntity() != null) {
            UUID bookId = mediaFile.getBookEntity().getId();
            boolean comicArchive = directory.getLibraryEntity().getLibraryType() == LibraryType.COMIC
                    && !path.toLowerCase().endsWith(".epub");
            if (comicArchive) {
                ComicFileFoundData data = ComicFileFoundData.builder().eventType(EventType.COMIC_FILE_FOUND)
                        .directoryEntityUUID(directory.getId()).bookEntityUUID(bookId)
                        .mediaFileEntityUUID(mediaFile.getId()).path(path).build();
                return () -> messageSender.sendComicFileFound(data, directoryName);
            }
            EpubFileFoundData data = EpubFileFoundData.builder().eventType(EventType.EPUB_FILE_FOUND)
                    .directoryEntityUUID(directory.getId()).bookEntityUUID(bookId)
                    .mediaFileEntityUUID(mediaFile.getId()).path(path).build();
            return () -> messageSender.sendEpubFileFound(data, directoryName);
        }
        List<UUID> episodeIds = mediaFileEpisodeRepository.findByMediaFileEntityIdOrderByPartNumber(mediaFile.getId())
                .stream().map(MediaFileEpisodeEntity::getEpisodeEntityId).toList();
        MediaFileFoundData data = MediaFileFoundData.builder().eventType(EventType.MEDIA_FILE_FOUND)
                .directoryEntityUUID(directory.getId())
                .episodeEntityUUID(mediaFile.getEpisodeEntity() == null ? null : mediaFile.getEpisodeEntity().getId())
                .episodeEntityUUIDs(episodeIds.isEmpty() ? null : episodeIds)
                .movieEntityUUID(mediaFile.getMovieEntity() == null ? null : mediaFile.getMovieEntity().getId())
                .path(path).build();
        return () -> messageSender.sendMediaFileFound(data, directoryName);
    }
}

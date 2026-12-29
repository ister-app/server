package app.ister.worker.events.albumfound;

import app.ister.core.status.ActivitySubjects;
import app.ister.core.status.ActivityContext;
import app.ister.core.Handle;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.enums.EventType;
import app.ister.core.entity.ImageEntity;
import app.ister.core.enums.ImageType;
import app.ister.core.eventdata.AlbumFoundData;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.service.ServerEventService;
import app.ister.worker.events.musicbrainz.MusicBrainzService;
import app.ister.worker.events.tmdbmetadata.ImageDownloadService;
import app.ister.worker.events.tmdbmetadata.ImageSave;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.stereotype.Service;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.util.List;
import java.util.Optional;

import static app.ister.core.MessageQueue.APP_ISTER_SERVER_ALBUM_FOUND;

@Slf4j
@Service("workerHandleAlbumFound")
@RequiredArgsConstructor
public class HandleAlbumFound implements Handle<AlbumFoundData> {

    private final AlbumRepository albumRepository;
    private final ImageRepository imageRepository;
    private final MetadataRepository metadataRepository;
    private final MusicBrainzService musicBrainzService;
    private final ImageDownloadService imageDownloadService;
    private final ServerEventService serverEventService;
    private final TransactionTemplate transactionTemplate;

    @Override
    public EventType handles() {
        return EventType.ALBUM_FOUND;
    }

    @RabbitListener(queues = APP_ISTER_SERVER_ALBUM_FOUND)
    @Override
    public void listener(AlbumFoundData data) {
        Handle.super.listener(data);
    }

    /** The transaction is opened here and not around the listener: a busy MusicBrainz is waited for
     * in between two attempts (HandlerPatience), without a database connection. */
    @Override
    public void handle(AlbumFoundData data) {
        transactionTemplate.executeWithoutResult(_ -> enrich(data));
    }

    private void enrich(AlbumFoundData data) {
        albumRepository.findById(data.getAlbumId()).ifPresent(album -> {
            String artistName = album.getPersonEntity().getName();
            String albumName = album.getName();
            ActivityContext.report(ActivitySubjects.describe(album, ActivitySubjects.empty()).withTitle(albumName));

            // A selected (admin-chosen) image does not count: after a forced refresh it is the only
            // row left and the automatic cover must still be fetched next to it.
            boolean needsCover = imageRepository.findByAlbumEntityId(album.getId()).stream().allMatch(ImageEntity::isSelected);
            List<MetadataEntity> existingMetadata = metadataRepository.findByAlbumEntityId(album.getId());
            boolean hasDescription = existingMetadata.stream().anyMatch(m -> m.getDescription() != null && !m.getDescription().isBlank());

            // Everything is asked before anything is saved: a refusal has the whole event run again.
            Optional<String> coverUrl = needsCover
                    ? musicBrainzService.getCoverArtUrl(artistName, albumName) : Optional.empty();
            Optional<MusicBrainzService.AlbumInfo> albumInfo = hasDescription
                    ? Optional.empty() : musicBrainzService.getAlbumInfo(artistName, albumName);

            if (needsCover) {
                coverUrl.ifPresentOrElse(
                        url -> {
                            try {
                                imageDownloadService.downloadAndSave(url, ImageType.COVER, "eng",
                                        "MusicBrainz://" + url, new ImageSave.MediaEntityRef(null, null, null, null, album));
                            } catch (IOException e) {
                                log.warn("Failed to download cover art for album={}: {}", albumName, e.getMessage());
                            }
                        },
                        () -> log.debug("No cover art found on MusicBrainz for artist={} album={}", artistName, albumName)
                );
            }

            albumInfo.ifPresent(info -> {
                if (existingMetadata.isEmpty()) {
                    metadataRepository.save(MetadataEntity.builder()
                            .description(info.description())
                            .albumEntity(album)
                            .sourceUri("musicbrainz://album/" + albumName)
                            .build());
                } else {
                    // Rebuild preserving existing fields, adding description
                    MetadataEntity existing = existingMetadata.getFirst();
                    metadataRepository.deleteAll(existingMetadata);
                    metadataRepository.save(MetadataEntity.builder()
                            .title(existing.getTitle())
                            .description(info.description())
                            .released(existing.getReleased())
                            .genre(existing.getGenre())
                            .language(existing.getLanguage())
                            .albumEntity(album)
                            .sourceUri(existing.getSourceUri())
                            .build());
                }
                serverEventService.createSearchIndexEvent(SearchEntityType.ALBUM, album.getId());
            });
        });
    }
}

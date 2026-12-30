package app.ister.core.service;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.RatingEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.RatingRepository;
import app.ister.core.repository.TrackRepository;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.data.domain.Sort;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.util.Optional;
import java.util.Set;
import java.util.stream.Collectors;

/**
 * Gives an album the name and year of its folder. An album's identity is that pair, so when another
 * row already has it the two are folded into one: tracks, images, metadata and ratings move over,
 * and of a track both have the files and the listening history do.
 */
@Slf4j
@Service
@RequiredArgsConstructor
public class AlbumMergeService {

    private final AlbumRepository albumRepository;
    private final TrackRepository trackRepository;
    private final MediaFileRepository mediaFileRepository;
    private final ImageRepository imageRepository;
    private final MetadataRepository metadataRepository;
    private final RatingRepository ratingRepository;
    private final OrphanTrackCleanupService orphanTrackCleanupService;
    private final ServerEventService serverEventService;

    @Transactional
    public void rename(AlbumEntity album, String name, int releaseYear) {
        Optional<AlbumEntity> other =
                albumRepository.findByPersonEntityAndNameAndReleaseYear(album.getPersonEntity(), name, releaseYear);
        if (other.isPresent()) {
            if (!other.get().getId().equals(album.getId())) {
                mergeInto(album, other.get());
            }
            return;
        }
        log.info("Album '{}' ({}) is '{}' ({})", album.getName(), album.getReleaseYear(), name, releaseYear);
        album.setName(name);
        album.setReleaseYear(releaseYear);
        albumRepository.save(album);
        // The metadata was looked up by the wrong name.
        serverEventService.createAlbumFoundEvent(album.getId());
    }

    private void mergeInto(AlbumEntity source, AlbumEntity target) {
        log.info("Merging album '{}' ({}) into '{}' ({})",
                source.getName(), source.getReleaseYear(), target.getName(), target.getReleaseYear());
        for (TrackEntity track : trackRepository.findByAlbumEntity_Id(source.getId(), Sort.unsorted())) {
            trackRepository.findByAlbumEntityAndNumberAndDiscNumber(target, track.getNumber(), track.getDiscNumber())
                    .ifPresentOrElse(kept -> replace(track, kept), () -> {
                        track.setAlbumEntity(target);
                        trackRepository.save(track);
                    });
        }
        for (ImageEntity image : imageRepository.findByAlbumEntityId(source.getId())) {
            image.setAlbumEntity(target);
            imageRepository.save(image);
        }
        Set<String> known = metadataRepository.findByAlbumEntityId(target.getId()).stream()
                .map(MetadataEntity::getSourceUri).collect(Collectors.toSet());
        for (MetadataEntity metadata : metadataRepository.findByAlbumEntityId(source.getId())) {
            if (!known.contains(metadata.getSourceUri())) {
                metadata.setAlbumEntity(target);
                metadataRepository.save(metadata);
            }
        }
        for (RatingEntity rating : ratingRepository.findByAlbumEntity(source)) {
            if (ratingRepository.findByUserEntityAndAlbumEntity(rating.getUserEntity(), target).isPresent()) {
                ratingRepository.delete(rating);
            } else {
                rating.setAlbumEntity(target);
                ratingRepository.save(rating);
            }
        }
        // The delete cascades to whatever still belongs to the album: what moved must be gone from it.
        albumRepository.flush();
        albumRepository.delete(source);
        serverEventService.createSearchDeleteEvent(SearchEntityType.ALBUM, source.getId());
        serverEventService.createSearchIndexEvent(SearchEntityType.ALBUM, target.getId());
    }

    private void replace(TrackEntity track, TrackEntity kept) {
        for (MediaFileEntity file : mediaFileRepository.findByTrackEntityId(track.getId())) {
            file.setTrackEntity(kept);
            mediaFileRepository.save(file);
        }
        orphanTrackCleanupService.replace(track, kept);
    }
}

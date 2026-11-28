package app.ister.worker.events.photoplace;

import app.ister.core.Handle;
import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoPlaceEntity;
import app.ister.core.enums.EventType;
import app.ister.core.eventdata.PhotoPlaceLookupData;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoPlaceRepository;
import app.ister.core.status.ActivityContext;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.time.Instant;
import java.util.Optional;
import java.util.UUID;

import static app.ister.core.MessageQueue.APP_ISTER_SERVER_PHOTO_PLACE_LOOKUP;

/**
 * Gives a photo with coordinates its place name. A photo taken within ~50 m of one that already
 * has a place takes that place without a request — a holiday is thousands of photos in a handful
 * of spots — so the geocoder is asked once per spot, not once per photo.
 *
 * <p>The geocoder is an optional external service, so its absence is never an error here: with
 * none configured the event is consumed and dropped (a runtime check, not a conditional bean —
 * those are frozen in the native image), and when it is unreachable the photo is left without
 * {@code placeLookupAt} for the daily backfill instead of being retried into the dead-letter queue.
 */
@Slf4j
@Service
public class HandlePhotoPlaceLookup implements Handle<PhotoPlaceLookupData> {

    private final PhotoAssetRepository assetRepository;
    private final PhotoPlaceRepository placeRepository;
    private final PhotonReverseGeocoder geocoder;
    private final PhotoProperties properties;
    private final TransactionTemplate tx;

    public HandlePhotoPlaceLookup(PhotoAssetRepository assetRepository, PhotoPlaceRepository placeRepository,
                                  PhotonReverseGeocoder geocoder, PhotoProperties properties,
                                  PlatformTransactionManager transactionManager) {
        this.assetRepository = assetRepository;
        this.placeRepository = placeRepository;
        this.geocoder = geocoder;
        this.properties = properties;
        this.tx = new TransactionTemplate(transactionManager);
    }

    @Override
    public EventType handles() {
        return EventType.PHOTO_PLACE_LOOKUP;
    }

    @RabbitListener(queues = APP_ISTER_SERVER_PHOTO_PLACE_LOOKUP)
    @Override
    public void listener(PhotoPlaceLookupData data) {
        Handle.super.listener(data);
    }

    @Override
    public void handle(PhotoPlaceLookupData data) {
        if (!properties.getGeocoder().enabled()) {
            return;
        }
        Optional<PhotoAssetEntity> found = assetRepository.findById(data.getPhotoAssetEntityUUID());
        if (found.isEmpty() || found.get().getLatitude() == null || found.get().getLongitude() == null
                || found.get().getPhotoPlaceEntityId() != null) {
            return;
        }
        PhotoAssetEntity asset = found.get();
        ActivityContext.subject(asset.getFileName());
        Optional<UUID> nearby = assetRepository.findNearbyPlaceId(asset.getLatitude(), asset.getLongitude());
        if (nearby.isPresent()) {
            store(asset.getId(), nearby.get());
            return;
        }
        Optional<PhotonReverseGeocoder.Place> place;
        try {
            place = geocoder.reverse(asset.getLatitude(), asset.getLongitude());
        } catch (IOException | RuntimeException e) {
            log.warn("No place for {} yet, the geocoder did not answer: {}", asset.getFileName(), e.getMessage());
            return;
        }
        UUID placeId = place.map(p -> tx.execute(_ -> placeFor(p, asset).getId())).orElse(null);
        store(asset.getId(), placeId);
    }

    @SuppressWarnings("java:S3252") // Lombok @SuperBuilder declares builder() on the subclass itself
    private PhotoPlaceEntity placeFor(PhotonReverseGeocoder.Place place, PhotoAssetEntity asset) {
        return placeRepository.findSame(place.name(), place.state(), place.countryCode()).stream().findFirst()
                .orElseGet(() -> placeRepository.save(PhotoPlaceEntity.builder()
                        .name(place.name())
                        .state(place.state())
                        .country(place.country())
                        .countryCode(place.countryCode())
                        .latitude(asset.getLatitude())
                        .longitude(asset.getLongitude())
                        .build()));
    }

    private void store(UUID assetId, UUID placeId) {
        tx.executeWithoutResult(_ -> assetRepository.findById(assetId).ifPresent(asset -> {
            asset.setPhotoPlaceEntityId(placeId);
            asset.setPlaceLookupAt(Instant.now());
            assetRepository.save(asset);
        }));
    }
}

package app.ister.worker.events.photoplace;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoPlaceEntity;
import app.ister.core.enums.EventType;
import app.ister.core.eventdata.PhotoPlaceLookupData;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoPlaceRepository;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.transaction.PlatformTransactionManager;

import java.io.IOException;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyDouble;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandlePhotoPlaceLookupTest {

    @Mock
    private PhotoAssetRepository assetRepository;
    @Mock
    private PhotoPlaceRepository placeRepository;
    @Mock
    private PhotonReverseGeocoder geocoder;
    @Mock
    private PlatformTransactionManager transactionManager;

    private final PhotoProperties properties = new PhotoProperties();
    private final UUID assetId = UUID.randomUUID();
    private HandlePhotoPlaceLookup handler;

    @BeforeEach
    void setUp() {
        properties.getGeocoder().setUrl("http://photon:2322");
        handler = new HandlePhotoPlaceLookup(assetRepository, placeRepository, geocoder, properties, transactionManager);
    }

    private PhotoPlaceLookupData event() {
        return PhotoPlaceLookupData.builder().eventType(EventType.PHOTO_PLACE_LOOKUP).photoAssetEntityUUID(assetId).build();
    }

    private PhotoAssetEntity photo(Double latitude, Double longitude) {
        PhotoAssetEntity asset = PhotoAssetEntity.builder().fileName("IMG_0001.jpg").latitude(latitude).longitude(longitude).build();
        asset.setId(assetId);
        when(assetRepository.findById(assetId)).thenReturn(Optional.of(asset));
        return asset;
    }

    @Test
    void itHandlesThePlaceLookup() {
        assertEquals(EventType.PHOTO_PLACE_LOOKUP, handler.handles());
    }

    @Test
    void withoutAGeocoderTheEventIsDropped() {
        properties.getGeocoder().setUrl(" ");

        handler.handle(event());

        verifyNoInteractions(assetRepository, geocoder);
    }

    @Test
    void aPhotoThatIsGoneHasNoCoordinatesOrHasAPlaceIsLeftAlone() throws IOException {
        when(assetRepository.findById(assetId)).thenReturn(Optional.empty());
        handler.handle(event());

        photo(null, 4.9);
        handler.handle(event());
        photo(52.3, null);
        handler.handle(event());
        photo(52.3, 4.9).setPhotoPlaceEntityId(UUID.randomUUID());
        handler.handle(event());

        verify(geocoder, never()).reverse(anyDouble(), anyDouble());
        verify(assetRepository, never()).save(any());
    }

    @Test
    void aPhotoNextToOneWithAPlaceTakesThatPlaceWithoutAskingTheGeocoder() throws IOException {
        PhotoAssetEntity asset = photo(52.3, 4.9);
        UUID nearby = UUID.randomUUID();
        when(assetRepository.findNearbyPlaceId(52.3, 4.9)).thenReturn(Optional.of(nearby));

        handler.handle(event());

        assertEquals(nearby, asset.getPhotoPlaceEntityId());
        assertNotNull(asset.getPlaceLookupAt());
        verify(assetRepository).save(asset);
        verify(geocoder, never()).reverse(anyDouble(), anyDouble());
    }

    @Test
    void aNewPlaceIsStoredWithTheCoordinatesOfThePhoto() throws IOException {
        PhotoAssetEntity asset = photo(52.3, 4.9);
        when(assetRepository.findNearbyPlaceId(52.3, 4.9)).thenReturn(Optional.empty());
        when(geocoder.reverse(52.3, 4.9)).thenReturn(Optional.of(new PhotonReverseGeocoder.Place("Amsterdam", "Noord-Holland", "Nederland", "NL")));
        when(placeRepository.findSame("Amsterdam", "Noord-Holland", "NL")).thenReturn(List.of());
        UUID placeId = UUID.randomUUID();
        when(placeRepository.save(any())).thenAnswer(invocation -> {
            PhotoPlaceEntity place = invocation.getArgument(0);
            place.setId(placeId);
            return place;
        });

        handler.handle(event());

        ArgumentCaptor<PhotoPlaceEntity> stored = ArgumentCaptor.forClass(PhotoPlaceEntity.class);
        verify(placeRepository).save(stored.capture());
        assertEquals("Amsterdam", stored.getValue().getName());
        assertEquals("Nederland", stored.getValue().getCountry());
        assertEquals(52.3, stored.getValue().getLatitude());
        assertEquals(placeId, asset.getPhotoPlaceEntityId());
    }

    @Test
    void aPlaceThatIsKnownAlreadyIsUsedAgain() throws IOException {
        PhotoAssetEntity asset = photo(52.3, 4.9);
        when(assetRepository.findNearbyPlaceId(52.3, 4.9)).thenReturn(Optional.empty());
        when(geocoder.reverse(52.3, 4.9)).thenReturn(Optional.of(new PhotonReverseGeocoder.Place("Amsterdam", null, "Nederland", "NL")));
        PhotoPlaceEntity known = PhotoPlaceEntity.builder().name("Amsterdam").build();
        known.setId(UUID.randomUUID());
        when(placeRepository.findSame("Amsterdam", null, "NL")).thenReturn(List.of(known));

        handler.handle(event());

        assertEquals(known.getId(), asset.getPhotoPlaceEntityId());
        verify(placeRepository, never()).save(any());
    }

    @Test
    void whereTheGeocoderKnowsNoPlaceThePhotoIsMarkedAsLookedUp() throws IOException {
        PhotoAssetEntity asset = photo(52.3, 4.9);
        when(assetRepository.findNearbyPlaceId(52.3, 4.9)).thenReturn(Optional.empty());
        when(geocoder.reverse(52.3, 4.9)).thenReturn(Optional.empty());

        handler.handle(event());

        assertNull(asset.getPhotoPlaceEntityId());
        assertNotNull(asset.getPlaceLookupAt(), "not asked again every night");
    }

    @Test
    void aGeocoderThatDoesNotAnswerLeavesThePhotoForTheBackfill() throws IOException {
        PhotoAssetEntity asset = photo(52.3, 4.9);
        when(assetRepository.findNearbyPlaceId(52.3, 4.9)).thenReturn(Optional.empty());
        when(geocoder.reverse(52.3, 4.9)).thenThrow(new IOException("connection refused"));

        handler.handle(event());

        assertNull(asset.getPlaceLookupAt());
        verify(assetRepository, never()).save(any());
    }
}

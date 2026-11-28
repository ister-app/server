package app.ister.worker.events.photoplace;

import org.junit.jupiter.api.Test;

import java.util.Optional;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

/** The answers a Photon server gives for {@code /reverse}, as GeoJSON. */
class PhotonReverseGeocoderTest {

    @Test
    void aHouseIsFiledUnderItsTown() {
        Optional<PhotonReverseGeocoder.Place> place = PhotonReverseGeocoder.parse("""
                {"type":"FeatureCollection","features":[{"type":"Feature",
                  "geometry":{"type":"Point","coordinates":[5.1214,52.0907]},
                  "properties":{"osm_key":"building","type":"house","housenumber":"1","street":"Domplein",
                    "city":"Utrecht","state":"Utrecht","country":"Nederland","countrycode":"nl","postcode":"3512"}}]}""");
        assertEquals(new PhotonReverseGeocoder.Place("Utrecht", "Utrecht", "Nederland", "NL"), place.orElseThrow());
    }

    @Test
    void aHitThatIsTheTownItselfCarriesItsNameInName() {
        PhotonReverseGeocoder.Place place = PhotonReverseGeocoder.parse("""
                {"features":[{"properties":{"type":"city","name":"Reykjavík","country":"Ísland","countrycode":"IS"}}]}""")
                .orElseThrow();
        assertEquals("Reykjavík", place.name());
        assertEquals("IS", place.countryCode());
    }

    @Test
    void theCountrysideFallsBackToTheCountyOrState() {
        assertEquals("Highland", PhotonReverseGeocoder.parse("""
                {"features":[{"properties":{"type":"street","name":"A82","county":"Highland","state":"Scotland","countrycode":"GB"}}]}""")
                .orElseThrow().name());
    }

    @Test
    void theOpenSeaIsNoPlace() {
        assertTrue(PhotonReverseGeocoder.parse("{\"type\":\"FeatureCollection\",\"features\":[]}").isEmpty());
        assertTrue(PhotonReverseGeocoder.parse("{}").isEmpty());
        assertTrue(PhotonReverseGeocoder.parse("<html>502 Bad Gateway</html>").isEmpty());
    }
}

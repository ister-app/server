package app.ister.worker.events.photoplace;

import app.ister.core.config.PhotoProperties;
import app.ister.core.http.JdkHttpClients;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;

import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.Locale;
import java.util.Optional;

/**
 * Asks a Photon-compatible geocoder (komoot's Photon, as a HomeMaps server exposes under
 * {@code /geocode}) what is at a coordinate: {@code GET <url>/reverse?lat=&lon=}, GeoJSON back.
 * Entirely optional — without {@code app.ister.photos.geocoder.url} nothing ever calls this, and
 * photos simply keep their coordinates.
 */
@Slf4j
@Component
@RequiredArgsConstructor
public class PhotonReverseGeocoder {

    private static final JsonMapper JSON = JsonMapper.builder().build();
    private static final HttpClient HTTP = JdkHttpClients.httpClient(Duration.ofSeconds(5));

    private final PhotoProperties properties;

    /** A locality as the geocoder names it. */
    public record Place(String name, String state, String country, String countryCode) {
    }

    /**
     * @return the locality at the point; empty when the geocoder knows nothing there (open sea)
     * @throws IOException when the geocoder cannot be reached or answers with an error — the
     *                     caller then leaves the photo for a later attempt
     */
    public Optional<Place> reverse(double latitude, double longitude) throws IOException {
        String base = properties.getGeocoder().getUrl().strip();
        if (base.endsWith("/")) {
            base = base.substring(0, base.length() - 1);
        }
        String url = base + "/reverse?lat=" + String.format(Locale.ROOT, "%.6f", latitude)
                + "&lon=" + String.format(Locale.ROOT, "%.6f", longitude) + "&limit=1";
        String language = properties.getGeocoder().getLanguage();
        if (language != null && !language.isBlank()) {
            url += "&lang=" + java.net.URLEncoder.encode(language.strip(), StandardCharsets.UTF_8);
        }
        HttpResponse<String> response;
        try {
            response = HTTP.send(HttpRequest.newBuilder(URI.create(url)).timeout(Duration.ofSeconds(15))
                    .header("Accept", "application/json").GET().build(), HttpResponse.BodyHandlers.ofString());
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new IOException("Interrupted while asking the geocoder", e);
        }
        if (response.statusCode() != 200) {
            throw new IOException("Geocoder answered " + response.statusCode());
        }
        return parse(response.body());
    }

    static Optional<Place> parse(String body) {
        JsonNode features;
        try {
            features = JSON.readTree(body).path("features");
        } catch (RuntimeException e) {
            log.debug("Unreadable geocoder answer: {}", e.getMessage());
            return Optional.empty();
        }
        if (!features.isArray() || features.isEmpty()) {
            return Optional.empty();
        }
        JsonNode properties = features.get(0).path("properties");
        // Photon puts the town in "city" for anything below it (a house, a street, a district)
        // and in "name" when the hit is the town itself.
        String type = text(properties, "type");
        String name = text(properties, "city");
        if (name == null && type != null && ("city".equals(type) || "locality".equals(type) || "district".equals(type))) {
            name = text(properties, "name");
        }
        if (name == null) {
            name = firstNonNull(text(properties, "county"), text(properties, "state"), text(properties, "name"),
                    text(properties, "country"));
        }
        if (name == null) {
            return Optional.empty();
        }
        String countryCode = text(properties, "countrycode");
        return Optional.of(new Place(limit(name, 255), limit(text(properties, "state"), 255),
                limit(text(properties, "country"), 255),
                countryCode == null ? null : limit(countryCode.toUpperCase(Locale.ROOT), 8)));
    }

    private static String text(JsonNode node, String field) {
        JsonNode value = node.get(field);
        if (value == null || value.isNull() || value.isContainer()) {
            return null;
        }
        String text = value.asString();
        return text == null || text.isBlank() ? null : text.strip();
    }

    private static String firstNonNull(String... values) {
        for (String value : values) {
            if (value != null) {
                return value;
            }
        }
        return null;
    }

    private static String limit(String value, int max) {
        return value == null || value.length() <= max ? value : value.substring(0, max);
    }
}

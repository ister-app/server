package app.ister.core.config;

import lombok.Getter;
import lombok.Setter;
import org.springframework.boot.context.properties.ConfigurationProperties;
import org.springframework.context.annotation.Configuration;
import org.springframework.util.unit.DataSize;

import java.time.Duration;

/** Photo library tunables ({@code app.ister.photos.*}). */
@Getter
@Setter
@Configuration
@ConfigurationProperties(prefix = "app.ister.photos")
public class PhotoProperties {

    /** The exiftool binary that reads EXIF/XMP/QuickTime metadata. */
    private String exiftool = "exiftool";

    /** The libvips thumbnailer that decodes every photo format (JPEG, HEIC, RAW, ...) to a JPEG. */
    private String vipsthumbnail = "vipsthumbnail";

    /** Long edge of the stored preview every thumbnail is cut from. */
    private int previewSize = 2048;

    /** How long a trashed photo stays restorable before its file is deleted. */
    private Duration trashRetention = Duration.ofDays(30);

    /** How often a node deletes what is due in the trash. */
    private Duration purgeInterval = Duration.ofMinutes(10);

    /**
     * Name of the PHOTO library directory uploads land in. Empty = the first directory of the
     * first PHOTO library.
     */
    private String uploadDirectory = "";

    /** The largest single photo or video a user may upload. */
    private DataSize uploadMaxBytes = DataSize.ofGigabytes(20);

    /** Size of one upload chunk the clients are told to use. */
    private DataSize uploadChunkSize = DataSize.ofMegabytes(8);

    /** An upload that received nothing for this long is dropped and its staged bytes removed. */
    private Duration uploadIdleTimeout = Duration.ofHours(24);

    /** How long a device's backup token stays valid without being used. */
    private Duration backupTokenTtl = Duration.ofDays(365);

    /**
     * How often PHOTO directories are rescanned for files that were put there outside Ister.
     * Zero = never (scan by hand).
     */
    private Duration scanInterval = Duration.ZERO;

    private final Geocoder geocoder = new Geocoder();

    private final Map map = new Map();

    /** Optional reverse geocoder for place names; without a URL only coordinates are kept. */
    @Getter
    @Setter
    public static class Geocoder {
        /** Base URL of a Photon-compatible API (e.g. a HomeMaps server's {@code /geocode}); empty = off. */
        private String url = "";

        /** Language of the place names, when the geocoder supports it. */
        private String language = "";

        public boolean enabled() {
            return url != null && !url.isBlank();
        }
    }

    /** Optional map tiles for the clients; the server never fetches them itself. */
    @Getter
    @Setter
    public static class Map {
        /** Raster tile URL template with {z}/{x}/{y}; empty = the clients show no map. */
        private String tileUrl = "";

        /** Attribution line the clients must show on the map. */
        private String attribution = "";
    }
}

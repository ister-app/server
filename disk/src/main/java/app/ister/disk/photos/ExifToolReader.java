package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;

import java.io.IOException;
import java.nio.file.Path;
import java.time.DateTimeException;
import java.time.Duration;
import java.time.LocalDateTime;
import java.util.List;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Reads a file's metadata with exiftool, which knows EXIF, XMP, HEIC, every RAW dialect and the
 * QuickTime atoms phones write into their videos. One process per file, JSON out ({@code -j}),
 * numeric values ({@code -n}: signed decimal coordinates, seconds, orientation as a number).
 */
@Slf4j
@Component
@RequiredArgsConstructor
public class ExifToolReader {

    private static final JsonMapper JSON = JsonMapper.builder().build();
    private static final Duration TIMEOUT = Duration.ofSeconds(60);
    // "2024:05:01 12:00:00"; what may follow it (".123", "+02:00" / "Z") is read by offsetAfter
    private static final Pattern DATE = Pattern.compile("(\\d{4}):(\\d{2}):(\\d{2}) (\\d{2}):(\\d{2}):(\\d{2})");
    private static final Pattern OFFSET = Pattern.compile("([+-])(\\d{2}):?(\\d{2})");
    private static final Pattern OFFSET_OR_UTC = Pattern.compile("Z|[+-]\\d{2}:?\\d{2}");

    private final PhotoProperties properties;

    /**
     * @throws IOException when exiftool cannot be run at all (not installed); a file it cannot
     *                     make sense of is not an error and yields {@link PhotoMetadata#EMPTY}
     */
    public PhotoMetadata read(Path file) throws IOException {
        String json;
        try {
            json = ProcessRunner.run(List.of(properties.getExiftool(), "-j", "-n", "-q",
                    "-api", "QuickTimeUTC=1", "-api", "LargeFileSupport=1",
                    "-DateTimeOriginal", "-CreationDate", "-CreateDate", "-MediaCreateDate",
                    "-OffsetTimeOriginal", "-OffsetTime",
                    "-ImageWidth", "-ImageHeight", "-Orientation", "-Rotation",
                    "-Make", "-Model", "-LensModel", "-FNumber", "-ExposureTime", "-ISO", "-FocalLength",
                    "-GPSLatitude", "-GPSLongitude", "-GPSAltitude", "-Duration",
                    "-ContentIdentifier", "-MotionPhoto", "-MicroVideo", "-MicroVideoOffset",
                    "-DirectoryItemSemantic", "-DirectoryItemLength",
                    file.toString()), TIMEOUT);
        } catch (IOException e) {
            if (e.getMessage() != null && e.getMessage().contains("exited with")) {
                log.debug("exiftool could not read {}: {}", file, e.getMessage());
                return PhotoMetadata.EMPTY;
            }
            throw e;
        }
        return parse(json);
    }

    static PhotoMetadata parse(String json) {
        JsonNode root;
        try {
            root = JSON.readTree(json);
        } catch (RuntimeException e) {
            log.debug("Unreadable exiftool output: {}", e.getMessage());
            return PhotoMetadata.EMPTY;
        }
        if (root == null || !root.isArray() || root.isEmpty()) {
            return PhotoMetadata.EMPTY;
        }
        JsonNode tags = root.get(0);

        // CreationDate (Apple, with the real offset) beats the UTC-based QuickTime dates.
        Taken taken = firstDate(tags, "DateTimeOriginal", "CreationDate", "CreateDate", "MediaCreateDate");
        Integer offset = taken == null ? null : taken.offsetMinutes;
        if (offset == null) {
            offset = parseOffset(text(tags, "OffsetTimeOriginal"));
        }
        if (offset == null) {
            offset = parseOffset(text(tags, "OffsetTime"));
        }

        Integer width = integer(tags, "ImageWidth");
        Integer height = integer(tags, "ImageHeight");
        Integer orientation = integer(tags, "Orientation");
        Integer rotation = integer(tags, "Rotation");
        boolean sideways = (orientation != null && orientation >= 5 && orientation <= 8)
                || (rotation != null && Math.abs(rotation) % 180 == 90);
        if (sideways && width != null && height != null) {
            Integer swap = width;
            width = height;
            height = swap;
        }

        Double duration = number(tags, "Duration");
        Double latitude = number(tags, "GPSLatitude");
        Double longitude = number(tags, "GPSLongitude");
        if (latitude == null || longitude == null || !validCoordinates(latitude, longitude)) {
            latitude = null;
            longitude = null;
        }
        return new PhotoMetadata(
                taken == null ? null : taken.local, offset, width, height,
                duration == null ? null : Math.round(duration * 1000),
                trimmed(tags, "Make", 128), trimmed(tags, "Model", 128), trimmed(tags, "LensModel", 255),
                number(tags, "FNumber"), exposure(number(tags, "ExposureTime")), integer(tags, "ISO"),
                number(tags, "FocalLength"), latitude, longitude, number(tags, "GPSAltitude"),
                motionLength(tags), trimmed(tags, "ContentIdentifier", 64));
    }

    private record Taken(LocalDateTime local, Integer offsetMinutes) {
    }

    private static Taken firstDate(JsonNode tags, String... names) {
        for (String name : names) {
            Taken taken = parseDate(text(tags, name));
            if (taken != null) {
                return taken;
            }
        }
        return null;
    }

    static Taken parseDate(String value) {
        if (value == null) {
            return null;
        }
        String text = value.strip();
        Matcher m = DATE.matcher(text);
        if (!m.lookingAt()) {
            return null;
        }
        try {
            int year = Integer.parseInt(m.group(1));
            if (year < 1900) {
                return null; // "0000:00:00 00:00:00": a camera whose clock was never set
            }
            LocalDateTime local = LocalDateTime.of(year, Integer.parseInt(m.group(2)), Integer.parseInt(m.group(3)),
                    Integer.parseInt(m.group(4)), Integer.parseInt(m.group(5)), Integer.parseInt(m.group(6)));
            return new Taken(local, offsetAfter(text, m.end()));
        } catch (DateTimeException _) {
            return null;
        }
    }

    /** The UTC offset behind a date: after optional fractional seconds and blanks, or null. */
    private static Integer offsetAfter(String text, int from) {
        int i = from;
        if (i + 1 < text.length() && text.charAt(i) == '.' && Character.isDigit(text.charAt(i + 1))) {
            i++;
            while (i < text.length() && Character.isDigit(text.charAt(i))) {
                i++;
            }
        }
        while (i < text.length() && Character.isWhitespace(text.charAt(i))) {
            i++;
        }
        Matcher m = OFFSET_OR_UTC.matcher(text).region(i, text.length());
        return m.lookingAt() ? parseOffset(m.group()) : null;
    }

    static Integer parseOffset(String value) {
        if (value == null || value.isBlank()) {
            return null;
        }
        String v = value.strip();
        if ("Z".equals(v)) {
            return 0;
        }
        Matcher m = OFFSET.matcher(v);
        if (!m.matches()) {
            return null;
        }
        int minutes = Integer.parseInt(m.group(2)) * 60 + Integer.parseInt(m.group(3));
        return "-".equals(m.group(1)) ? -minutes : minutes;
    }

    /**
     * The embedded clip of a Google motion photo sits at the end of the file. Older phones say how
     * far from the end it starts (MicroVideoOffset); newer ones list the file's parts in an XMP
     * container directory, where the length of the "MotionPhoto" item is the same number.
     */
    private static Long motionLength(JsonNode tags) {
        Double microOffset = number(tags, "MicroVideoOffset");
        if (microOffset != null && microOffset > 0) {
            return microOffset.longValue();
        }
        JsonNode semantics = tags.get("DirectoryItemSemantic");
        JsonNode lengths = tags.get("DirectoryItemLength");
        if (semantics != null && semantics.isArray() && lengths != null && lengths.isArray()) {
            for (int i = 0; i < semantics.size() && i < lengths.size(); i++) {
                if ("MotionPhoto".equalsIgnoreCase(semantics.get(i).asString()) && lengths.get(i).asLong(0) > 0) {
                    return lengths.get(i).asLong();
                }
            }
        }
        return null;
    }

    private static boolean validCoordinates(double latitude, double longitude) {
        // 0,0 is what a GPS without a fix writes; nobody photographs the Gulf of Guinea.
        return Math.abs(latitude) <= 90 && Math.abs(longitude) <= 180 && !(latitude == 0 && longitude == 0);
    }

    /** 0.005 → "1/200", 2.5 → "2.5". */
    static String exposure(Double seconds) {
        if (seconds == null || seconds <= 0) {
            return null;
        }
        if (seconds >= 0.4) {
            return seconds == Math.rint(seconds) ? String.valueOf(seconds.longValue())
                    : String.format(Locale.ROOT, "%.1f", seconds);
        }
        return "1/" + Math.round(1 / seconds);
    }

    private static String text(JsonNode tags, String name) {
        JsonNode node = tags.get(name);
        if (node == null || node.isNull() || node.isContainer()) {
            return null;
        }
        String value = node.asString();
        return value == null || value.isBlank() ? null : value;
    }

    private static String trimmed(JsonNode tags, String name, int max) {
        String value = text(tags, name);
        if (value == null) {
            return null;
        }
        String stripped = value.strip();
        return stripped.length() > max ? stripped.substring(0, max) : stripped;
    }

    private static Double number(JsonNode tags, String name) {
        JsonNode node = tags.get(name);
        if (node == null || node.isNull()) {
            return null;
        }
        if (node.isNumber()) {
            return node.asDouble();
        }
        try {
            return Double.parseDouble(node.asString().strip());
        } catch (RuntimeException _) {
            return null;
        }
    }

    private static Integer integer(JsonNode tags, String name) {
        Double value = number(tags, name);
        return value == null ? null : (int) Math.round(value);
    }
}

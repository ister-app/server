package app.ister.core.photos;

import app.ister.core.enums.PhotoKind;

import java.time.DateTimeException;
import java.time.LocalDateTime;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The path grammar of a PHOTO library, string-based so it works for local paths and
 * {@code s3://} uris alike. There is hardly any: every folder is scanned, the first folder level
 * is the {@code PhotoRootEntity} that decides ownership ({@code albums/<name>} counts as one
 * level), and what a file is follows from its extension.
 */
public final class PhotoPaths {

    /** Top-level folder that holds one sub-folder per album with uploads of its own. */
    public static final String ALBUMS_FOLDER = "albums";

    private static final String JPEG = "image/jpeg";

    private static final Map<String, String> IMAGE_TYPES = Map.ofEntries(
            Map.entry("jpg", JPEG), Map.entry("jpeg", JPEG), Map.entry("jpe", JPEG),
            Map.entry("png", "image/png"), Map.entry("webp", "image/webp"), Map.entry("gif", "image/gif"),
            Map.entry("heic", "image/heic"), Map.entry("heif", "image/heif"), Map.entry("avif", "image/avif"),
            Map.entry("tif", "image/tiff"), Map.entry("tiff", "image/tiff"),
            Map.entry("dng", "image/x-adobe-dng"), Map.entry("cr2", "image/x-canon-cr2"),
            Map.entry("cr3", "image/x-canon-cr3"), Map.entry("nef", "image/x-nikon-nef"),
            Map.entry("arw", "image/x-sony-arw"), Map.entry("raf", "image/x-fuji-raf"),
            Map.entry("orf", "image/x-olympus-orf"), Map.entry("rw2", "image/x-panasonic-rw2"));

    private static final Map<String, String> VIDEO_TYPES = Map.of(
            "mov", "video/quicktime", "mp4", "video/mp4", "m4v", "video/x-m4v", "mkv", "video/x-matroska",
            "webm", "video/webm", "avi", "video/x-msvideo", "3gp", "video/3gpp", "mts", "video/mp2t");

    /** What a browser (and Flutter) decodes itself; everything else is only shown through a derived JPEG. */
    private static final Set<String> WEB_IMAGE_TYPES = Set.of("jpg", "jpeg", "jpe", "png", "webp", "gif");

    // A date not preceded by another digit: year (19xx/20xx), month, day, each optionally separated.
    private static final String DATE_PART = "(?<!\\d)((?:19|20)\\d{2})[-_.]?([01]\\d)[-_.]?([0-3]\\d)";

    // 20240501_120000, IMG_20240501_120000, PXL_20240501_120000123, 2024-05-01 12.00.00, 2024-05-01_12-00-00:
    // a DATE directly followed by a TIME. Two patterns rather than one, to keep each readable.
    private static final Pattern DATE = Pattern.compile(DATE_PART);
    private static final Pattern TIME = Pattern.compile("[-_. T]?([0-2]\\d)[-_.:]?([0-5]\\d)[-_.:]?([0-5]\\d)");
    // IMG-20240501-WA0001
    private static final Pattern DATE_ONLY = Pattern.compile(DATE_PART + "(?!\\d)");

    private PhotoPaths() {
    }

    public static String extensionOf(String path) {
        int slash = path.lastIndexOf('/');
        int dot = path.lastIndexOf('.');
        return dot > slash + 1 ? path.substring(dot + 1).toLowerCase(Locale.ROOT) : "";
    }

    /** IMAGE or VIDEO by extension; empty for anything that is not a photo library file. */
    public static Optional<PhotoKind> kindOf(String path) {
        String name = fileNameOf(path);
        if (name.startsWith(".")) {
            return Optional.empty();
        }
        String extension = extensionOf(path);
        if (IMAGE_TYPES.containsKey(extension)) {
            return Optional.of(PhotoKind.IMAGE);
        }
        if (VIDEO_TYPES.containsKey(extension)) {
            return Optional.of(PhotoKind.VIDEO);
        }
        return Optional.empty();
    }

    public static String mimeTypeOf(String path) {
        String extension = extensionOf(path);
        String type = IMAGE_TYPES.get(extension);
        return type != null ? type : VIDEO_TYPES.getOrDefault(extension, "application/octet-stream");
    }

    public static boolean browserDecodable(String path) {
        return WEB_IMAGE_TYPES.contains(extensionOf(path));
    }

    public static String fileNameOf(String path) {
        int slash = path.lastIndexOf('/');
        return slash < 0 ? path : path.substring(slash + 1);
    }

    /** {@code path} relative to the directory root, without a leading slash. */
    public static String relative(String directoryRoot, String path) {
        String root = directoryRoot.endsWith("/") ? directoryRoot : directoryRoot + "/";
        return path.startsWith(root) ? path.substring(root.length()) : path;
    }

    /** The folder of a relative file path ({@code anna/2024/a.jpg} → {@code anna/2024}); "" at the root. */
    public static String folderOf(String relativePath) {
        int slash = relativePath.lastIndexOf('/');
        return slash < 0 ? "" : relativePath.substring(0, slash);
    }

    /**
     * The photo root a relative file path belongs to: its first folder, {@code albums/<name>} for
     * a file below the albums folder, and "" for a file loose in the directory root (or loose in
     * {@code albums/}).
     */
    public static String rootNameOf(String relativePath) {
        String[] segments = relativePath.split("/");
        if (segments.length < 2) {
            return "";
        }
        if (ALBUMS_FOLDER.equals(segments[0])) {
            return segments.length < 3 ? "" : ALBUMS_FOLDER + "/" + segments[1];
        }
        return segments[0];
    }

    /** File name without extension, lower-cased: what the still and the clip of a live photo share. */
    public static String baseNameOf(String path) {
        String name = fileNameOf(path);
        int dot = name.lastIndexOf('.');
        return (dot > 0 ? name.substring(0, dot) : name).toLowerCase(Locale.ROOT);
    }

    /**
     * A name that is safe as one folder or file name on every filesystem the library may live on:
     * no separators, no control characters, no leading dot (hidden, and skipped by the scan), no
     * trailing dot or space (Windows shares).
     */
    public static String safeName(String name, String fallback) {
        if (name == null) {
            return fallback;
        }
        String cleaned = name.replaceAll("[\\\\/:*?\"<>|\\p{Cntrl}]", " ").replaceAll("\\s+", " ").strip();
        while (cleaned.startsWith(".")) {
            cleaned = cleaned.substring(1).strip();
        }
        while (cleaned.endsWith(".")) {
            cleaned = cleaned.substring(0, cleaned.length() - 1).strip();
        }
        if (cleaned.length() > 120) {
            cleaned = cleaned.substring(0, 120).strip();
        }
        return cleaned.isEmpty() ? fallback : cleaned;
    }

    /** The date a camera or messenger wrote into the file name, when there is one. */
    public static Optional<LocalDateTime> takenAtFromFileName(String path) {
        String name = fileNameOf(path);
        Matcher full = DATE.matcher(name);
        Matcher time = TIME.matcher(name);
        // The first date that has a time behind it, from any start position.
        for (int from = 0; from <= name.length() && full.find(from); from = full.start() + 1) {
            if (time.region(full.end(), name.length()).lookingAt()) {
                Optional<LocalDateTime> parsed = dateTime(full, time);
                if (parsed.isPresent()) {
                    return parsed;
                }
                break;
            }
        }
        Matcher date = DATE_ONLY.matcher(name);
        if (date.find()) {
            return dateTime(date, null);
        }
        return Optional.empty();
    }

    /** @param time the matched {@link #TIME}, or null for a date alone (noon then) */
    private static Optional<LocalDateTime> dateTime(Matcher m, Matcher time) {
        try {
            int hour = time != null ? Integer.parseInt(time.group(1)) : 12;
            int minute = time != null ? Integer.parseInt(time.group(2)) : 0;
            int second = time != null ? Integer.parseInt(time.group(3)) : 0;
            return Optional.of(LocalDateTime.of(Integer.parseInt(m.group(1)), Integer.parseInt(m.group(2)),
                    Integer.parseInt(m.group(3)), hour, minute, second));
        } catch (DateTimeException _) {
            return Optional.empty();
        }
    }
}

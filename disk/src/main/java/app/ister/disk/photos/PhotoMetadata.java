package app.ister.disk.photos;

import java.time.LocalDateTime;

/**
 * What a photo or video says about itself. Every field is optional: a screenshot has no camera, a
 * scan has no date, and a file exiftool cannot read yields {@link #EMPTY}.
 *
 * @param takenAt            local wall-clock time of the shot
 * @param offsetMinutes      UTC offset of {@code takenAt}, when the file records one
 * @param width              pixel width as displayed (orientation applied)
 * @param motionLength       Google motion photo: length of the mp4 embedded at the end of the file
 * @param contentIdentifier  Apple live photo: the id the still and its clip share
 */
public record PhotoMetadata(LocalDateTime takenAt, Integer offsetMinutes, Integer width, Integer height,
                            Long durationMs, String make, String model, String lens, Double fNumber,
                            String exposureTime, Integer iso, Double focalLength, Double latitude,
                            Double longitude, Double altitude, Long motionLength, String contentIdentifier) {

    public static final PhotoMetadata EMPTY = new PhotoMetadata(null, null, null, null, null, null, null, null,
            null, null, null, null, null, null, null, null, null);
}

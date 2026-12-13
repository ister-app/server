package app.ister.disk.photos;

import org.junit.jupiter.api.Test;

import java.time.LocalDateTime;
import java.time.Month;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;

/** The parsing half of the reader, on output captured from exiftool 13.55 ({@code -j -n}). */
class ExifToolReaderTest {

    @Test
    void aCameraJpegIsReadInFull() {
        PhotoMetadata m = ExifToolReader.parse("""
                [{
                  "SourceFile": "src.jpg",
                  "DateTimeOriginal": "2024:05:01 12:00:00",
                  "OffsetTimeOriginal": "+02:00",
                  "ImageWidth": 4000,
                  "ImageHeight": 3000,
                  "Orientation": 6,
                  "Make": "Canon",
                  "Model": "EOS R6",
                  "LensModel": "RF35mm",
                  "FNumber": 2.8,
                  "ExposureTime": 0.005,
                  "ISO": 400,
                  "FocalLength": 35,
                  "GPSLatitude": 52.1,
                  "GPSLongitude": 5.1
                }]""");
        assertEquals(LocalDateTime.of(2024, Month.MAY, 1, 12, 0, 0), m.takenAt());
        assertEquals(120, m.offsetMinutes());
        // Orientation 6 is a quarter turn: the picture is shown 3000 wide and 4000 high.
        assertEquals(3000, m.width());
        assertEquals(4000, m.height());
        assertEquals("Canon", m.make());
        assertEquals("1/200", m.exposureTime());
        assertEquals(2.8, m.fNumber());
        assertEquals(400, m.iso());
        assertEquals(52.1, m.latitude());
        assertEquals(5.1, m.longitude());
        assertNull(m.motionLength());
    }

    @Test
    void aVideoTakesItsDateAndOffsetFromTheQuickTimeDates() {
        PhotoMetadata m = ExifToolReader.parse("""
                [{"SourceFile":"clip.mov","CreationDate":"2024:05:01 14:00:00+02:00",
                  "CreateDate":"2024:05:01 12:00:00+00:00","ImageWidth":1920,"ImageHeight":1080,
                  "Rotation":90,"Duration":2.5,"ContentIdentifier":"ABC-123"}]""");
        // Apple's CreationDate carries the real local time; CreateDate is UTC-based.
        assertEquals(LocalDateTime.of(2024, Month.MAY, 1, 14, 0, 0), m.takenAt());
        assertEquals(120, m.offsetMinutes());
        assertEquals(1080, m.width(), "a rotated video is portrait");
        assertEquals(1920, m.height());
        assertEquals(2500, m.durationMs());
        assertEquals("ABC-123", m.contentIdentifier());
    }

    @Test
    void aClockThatWasNeverSetIsNoDate() {
        assertNull(ExifToolReader.parse("[{\"DateTimeOriginal\":\"0000:00:00 00:00:00\"}]").takenAt());
        assertNull(ExifToolReader.parse("[{\"DateTimeOriginal\":\"2024:13:45 99:00:00\"}]").takenAt());
    }

    @Test
    void aGpsWithoutAFixIsNoPlace() {
        PhotoMetadata m = ExifToolReader.parse("[{\"GPSLatitude\":0,\"GPSLongitude\":0}]");
        assertNull(m.latitude());
        assertNull(m.longitude());
        // Half a coordinate is none.
        assertNull(ExifToolReader.parse("[{\"GPSLatitude\":52.1}]").latitude());
    }

    @Test
    void aMotionPhotoSaysHowLongItsClipIs() {
        assertEquals(123456, ExifToolReader.parse("[{\"MicroVideo\":1,\"MicroVideoOffset\":123456}]").motionLength());
        // The newer container directory: the length of the item whose semantic is MotionPhoto.
        assertEquals(98765, ExifToolReader.parse("""
                [{"MotionPhoto":1,"DirectoryItemSemantic":["Primary","MotionPhoto"],"DirectoryItemLength":[0,98765]}]""")
                .motionLength());
    }

    @Test
    void whatExiftoolCannotReadYieldsNothingRatherThanAnError() {
        assertSame(PhotoMetadata.EMPTY, ExifToolReader.parse(""));
        assertSame(PhotoMetadata.EMPTY, ExifToolReader.parse("[]"));
        assertSame(PhotoMetadata.EMPTY, ExifToolReader.parse("not json"));
        assertNull(ExifToolReader.parse("[{\"SourceFile\":\"bad.jpg\"}]").takenAt());
    }

    @Test
    void exposureTimesReadLikeACameraShowsThem() {
        assertEquals("1/200", ExifToolReader.exposure(0.005));
        assertEquals("1/30", ExifToolReader.exposure(1 / 30.0));
        assertEquals("2", ExifToolReader.exposure(2.0));
        assertEquals("2.5", ExifToolReader.exposure(2.5));
        assertNull(ExifToolReader.exposure(0.0));
        assertNull(ExifToolReader.exposure(null));
    }

    @Test
    void offsetsInEveryNotation() {
        assertEquals(120, ExifToolReader.parseOffset("+02:00"));
        assertEquals(-330, ExifToolReader.parseOffset("-0530"));
        assertEquals(0, ExifToolReader.parseOffset("Z"));
        assertNull(ExifToolReader.parseOffset(""));
        assertNull(ExifToolReader.parseOffset("nonsense"));
    }
}

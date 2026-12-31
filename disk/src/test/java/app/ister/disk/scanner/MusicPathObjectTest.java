package app.ister.disk.scanner;

import app.ister.disk.scanner.enums.DirType;
import app.ister.disk.scanner.enums.FileType;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class MusicPathObjectTest {

    private static final String ROOT = "/music";

    @Test
    void artistDirectory() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.NONE, subject.getFileType());
        assertEquals("The Beatles", subject.getArtistName());
        assertEquals(0, subject.getArtistYear());
    }

    @Test
    void artistDirectoryWithDotsInNameIsNotMistakenForAFile() {
        var subject = new MusicPathObject(ROOT, "/music/R.E.M.", true);
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.NONE, subject.getFileType());
        assertEquals("R.E.M.", subject.getArtistName());
    }

    @Test
    void albumDirectoryWithDotsInNameIsNotMistakenForAFile() {
        var subject = new MusicPathObject(ROOT, "/music/R.E.M./Vol. 2 (1992)", true);
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.NONE, subject.getFileType());
        assertEquals("R.E.M.", subject.getArtistName());
        assertEquals("Vol. 2", subject.getAlbumName());
        assertEquals(1992, subject.getAlbumYear());
    }

    @Test
    void trackUnderArtistWithDotsInName() {
        var subject = new MusicPathObject(ROOT, "/music/R.E.M./Automatic for the People/01 - Drive.flac");
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals("R.E.M.", subject.getArtistName());
        assertEquals("Automatic for the People", subject.getAlbumName());
        assertEquals(1, subject.getTrackNumber());
    }

    @Test
    void artistDirectoryWithYear() {
        var subject = new MusicPathObject(ROOT, "/music/Ariana Grande (1993)");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals("Ariana Grande", subject.getArtistName());
        assertEquals(1993, subject.getArtistYear());
    }

    /** A format is not part of the name, on either side of the year; any other addition is. */
    @ParameterizedTest
    @CsvSource({
            "Wolves - Howling (2015) [FLAC], Howling, 2015",
            "Howling (2015) [flac], Howling, 2015",
            "Howling [FLAC] (2015), Howling, 2015",
            "Howling [FLAC], Howling, 0",
            "Howling (2015) [Live], Howling (2015) [Live], 0",
    })
    void formatOfAnAlbumDirectory(String directory, String name, int year) {
        var subject = new MusicPathObject(ROOT, "/music/Wolves/" + directory, true);
        assertEquals(name, subject.getAlbumName());
        assertEquals(year, subject.getAlbumYear());
    }

    @Test
    void albumDirectoryUnderArtistWithYearStripsBothYears() {
        var subject = new MusicPathObject(ROOT, "/music/Ariana Grande (1993)/Sweetener (2018)");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals("Ariana Grande", subject.getArtistName());
        assertEquals(1993, subject.getArtistYear());
        assertEquals("Sweetener", subject.getAlbumName());
        assertEquals(2018, subject.getAlbumYear());
    }

    @Test
    void albumDirectoryWithYear() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.NONE, subject.getFileType());
        assertEquals("The Beatles", subject.getArtistName());
        assertEquals("Abbey Road", subject.getAlbumName());
        assertEquals(1969, subject.getAlbumYear());
    }

    @Test
    void albumDirectoryWithoutYear() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals("Abbey Road", subject.getAlbumName());
        assertEquals(0, subject.getAlbumYear());
    }

    @ParameterizedTest
    @CsvSource({
        "/music/The Beatles/Abbey Road (1969)/01 - Come Together.flac, 1, 1",
        "/music/The Beatles/Abbey Road (1969)/02 - Something.mp3, 1, 2",
        "/music/The Beatles/Abbey Road (1969)/11 - The End.wav, 1, 11"
    })
    void audioFileInAlbumDirectory(String path, int disc, int track) {
        var subject = new MusicPathObject(ROOT, path);
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals("The Beatles", subject.getArtistName());
        assertEquals("Abbey Road", subject.getAlbumName());
        assertEquals(1969, subject.getAlbumYear());
        assertEquals(disc, subject.getDiscNumber());
        assertEquals(track, subject.getTrackNumber());
    }

    @ParameterizedTest
    @CsvSource({
        "/music/Artist/Album/01 - Track.ogg",
        "/music/Artist/Album/02 - Track.aac",
        "/music/Artist/Album/03 - Track.m4a",
        "/music/Artist/Album/04 - Track.opus",
        "/music/Artist/Album/05 - Track.wma"
    })
    void audioFileVariousExtensions(String path) {
        var subject = new MusicPathObject(ROOT, path);
        assertEquals(FileType.AUDIO, subject.getFileType());
    }

    @ParameterizedTest
    @CsvSource({
        "15-405.flac, 1, 15",
        "10-500 Miles.flac, 1, 10",
        "1-99 - Last.flac, 1, 99",
        "2-01 - Again.flac, 2, 1"
    })
    void aNumberNoDiscHoldsIsTheTitle(String file, int disc, int track) {
        var subject = new MusicPathObject(ROOT, "/music/Artist/Album/" + file);
        assertEquals(disc, subject.getDiscNumber());
        assertEquals(track, subject.getTrackNumber());
    }

    @ParameterizedTest
    @CsvSource({
        "03-7 rings.flac, 3, 1",
        "15-405.flac, 15, 1",
        "2-01 - Again.flac, 1, 2",
        "2-02 - Again.flac, 2, 2",
        "01 - Moon.flac, 1, 1",
        "Moon.flac, 4, 1"
    })
    void discNumberOnceTheTagsToldTheTrack(String file, int tagTrack, int disc) {
        assertEquals(disc, MusicPathObject.discNumberForTrack("/music/Artist/Album/" + file, tagTrack));
    }

    @Test
    void multiDiscTrack() {
        var subject = new MusicPathObject(ROOT, "/music/Artist/Album/1-01 - Track.flac");
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals(1, subject.getDiscNumber());
        assertEquals(1, subject.getTrackNumber());
    }

    @Test
    void artistNfoFile() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/artist.nfo");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.NFO, subject.getFileType());
        assertEquals("The Beatles", subject.getArtistName());
    }

    @Test
    void albumNfoFile() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/album.nfo");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.NFO, subject.getFileType());
        assertEquals("Abbey Road", subject.getAlbumName());
    }

    @Test
    void otherNfoFileInAlbumIsIgnored() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/info.nfo");
        assertEquals(FileType.NONE, subject.getFileType());
    }

    @Test
    void artistImageFile() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/artist.jpg");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.IMAGE, subject.getFileType());
    }

    @Test
    void folderImageForArtist() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/folder.jpg");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.IMAGE, subject.getFileType());
    }

    @Test
    void coverImageInAlbumDirectory() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/cover.jpg");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.IMAGE, subject.getFileType());
    }

    @Test
    void folderImageInAlbumDirectory() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/folder.png");
        assertEquals(DirType.ALBUM, subject.getDirType());
        assertEquals(FileType.IMAGE, subject.getFileType());
    }

    @Test
    void unknownFileInAlbumDirectoryIsIgnored() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/readme.txt");
        assertEquals(FileType.NONE, subject.getFileType());
    }

    @Test
    void audioFileDirectlyInSingleFolder() {
        // Flat layout: {root}/{AlbumName (year)}/NN - Track.flac — no separate artist folder.
        var subject = new MusicPathObject(ROOT, "/music/Grease_ Soundtrack (1991)/01-Grease.flac");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals("Grease_ Soundtrack", subject.getAlbumName());
        assertEquals(1991, subject.getAlbumYear());
        assertEquals(1, subject.getTrackNumber());
        assertEquals(1, subject.getDiscNumber());
        assertTrue(subject.isFlatAlbumStructure());
    }

    @ParameterizedTest
    @CsvSource({
        "/music/Grease_ Soundtrack (1991)/01-Grease.flac, 1",
        "/music/Grease_ Soundtrack (1991)/02-Summer Nights.flac, 2",
        "/music/Grease_ Soundtrack (1991)/03-Hopelessly Devoted to You.flac, 3"
    })
    void trackNumberParsedInFlatStructure(String path, int expectedTrackNumber) {
        var subject = new MusicPathObject(ROOT, path);
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals(expectedTrackNumber, subject.getTrackNumber());
        assertTrue(subject.isFlatAlbumStructure());
    }

    @Test
    void normalStructureIsNotFlatAlbumStructure() {
        var subject = new MusicPathObject(ROOT, "/music/The Beatles/Abbey Road (1969)/01 - Come Together.flac");
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals(1, subject.getTrackNumber());
        assertFalse(subject.isFlatAlbumStructure());
    }

    @ParameterizedTest
    @CsvSource({
        "/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 01 Bring out Your Dead.flac, 1, 1",
        "/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 02 You and Me.flac, 1, 2",
        "/music/Ye Banished Privateers/The Legend of Libertalia/Ye Banished Privateers - The Legend of Libertalia - 10 Fisher Lass.flac, 1, 10"
    })
    void trackNumberFromLastSegmentAfterDash(String path, int disc, int track) {
        var subject = new MusicPathObject(ROOT, path);
        assertEquals(FileType.AUDIO, subject.getFileType());
        assertEquals(disc, subject.getDiscNumber());
        assertEquals(track, subject.getTrackNumber());
    }

    @Test
    void pathOutsideLibraryRootIsNone() {
        var subject = new MusicPathObject(ROOT, "/other/Artist/Album/track.mp3");
        assertEquals(DirType.NONE, subject.getDirType());
        assertEquals(FileType.NONE, subject.getFileType());
    }

    @Test
    void libraryRootWithTrailingSlash() {
        var subject = new MusicPathObject("/music/", "/music/The Beatles");
        assertEquals(DirType.ARTIST, subject.getDirType());
        assertEquals("The Beatles", subject.getArtistName());
    }
}

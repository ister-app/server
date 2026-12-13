package app.ister.disk.nfo;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.ByteArrayInputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

import java.io.InputStream;
import java.time.LocalDate;
import java.util.List;

import static org.junit.jupiter.api.Assertions.*;


class ParserTest {

    @Test
    void parseShowSuccessful() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/tvshow.nfo");
        var subject = Parser.parseShow(resourceAsStream).orElseThrow();
        assertEquals("Star Trek: Discovery", subject.getTitle());
        assertEquals("Follow the voyages of Starfleet on their missions to discover new worlds and new life forms, and one Starfleet officer who must learn that to truly understand all things alien, you must first understand yourself.", subject.getPlot());
        assertEquals(LocalDate.parse("2017-09-24"), subject.getPremiered());
        assertEquals(List.of("roommate", "self-discovery", "group of friends", "sitcom", "searching for love"), subject.getTags());
    }

    @Test
    void parseShowError() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("404");
        var subject = Parser.parseShow(resourceAsStream);
        assertTrue(subject.isEmpty());
    }

    @Test
    void parseEpisodeSuccessful() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/episode.nfo");
        var subject = Parser.parseEpisode(resourceAsStream).orElseThrow();
        assertEquals("Filmed Before a Live Studio Audience", subject.getTitle());
        assertEquals("Wanda and Vision struggle to conceal their powers during dinner with Vision\u2019s boss and his wife.", subject.getPlot());
        assertEquals(LocalDate.parse("2021-01-15"), subject.getAired());
    }

    @Test
    void parseArtistSuccessful() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/artist.nfo");
        var subject = Parser.parseArtist(resourceAsStream).orElseThrow();
        assertEquals("The Beatles", subject.getName());
        assertEquals("Beatles, The", subject.getSortname());
        assertEquals("The Beatles were an English rock band formed in Liverpool in 1960.", subject.getBiography());
        assertEquals("Rock", subject.getGenre());
        assertEquals("1960-1970", subject.getYearsactive());
    }

    @Test
    void parseArtistError() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("404");
        var subject = Parser.parseArtist(resourceAsStream);
        assertTrue(subject.isEmpty());
    }

    @Test
    void parseAlbumSuccessful() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/album.nfo");
        var subject = Parser.parseAlbum(resourceAsStream).orElseThrow();
        assertEquals("Abbey Road", subject.getTitle());
        assertEquals("The eleventh studio album by the English rock band the Beatles.", subject.getReview());
        assertEquals("Rock", subject.getGenre());
        assertEquals("Apple Records", subject.getLabel());
        assertEquals(1969, subject.getYear());
        assertEquals(LocalDate.parse("1969-09-26"), subject.getReleasedate());
    }

    @Test
    void parseAlbumMinimal() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/album_minimal.nfo");
        var subject = Parser.parseAlbum(resourceAsStream).orElseThrow();
        assertEquals("Minimal Album", subject.getTitle());
        assertNull(subject.getReview());
        assertNull(subject.getReleasedate());
        assertEquals(0, subject.getYear());
        assertNull(subject.getSetName());
        assertNull(subject.getLanguage());
    }

    /** A book library album.nfo: the set element carries the series, language is an Ister extension. */
    @Test
    void parseAlbumWithSetAndLanguage() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/album_book.nfo");
        var subject = Parser.parseAlbum(resourceAsStream).orElseThrow();
        assertEquals("Broederband - De indringers", subject.getTitle());
        assertEquals("Broederband", subject.getSetName());
        assertEquals("nl", subject.getLanguage());
        assertTrue(subject.getReview().startsWith("Broederband 2 - Hal"));
        assertEquals(2013, subject.getYear());
    }

    @Test
    void parseAlbumError() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("404");
        var subject = Parser.parseAlbum(resourceAsStream);
        assertTrue(subject.isEmpty());
    }

    @Test
    void parseMovieSuccessful() {
        InputStream resourceAsStream = ParserTest.class.getResourceAsStream("/nfo/movie.nfo");
        var subject = Parser.parseMovie(resourceAsStream).orElseThrow();
        assertEquals("Inception", subject.getTitle());
        assertTrue(subject.getPlot().startsWith("A thief who steals corporate secrets"));
        assertEquals(LocalDate.parse("2010-07-16"), subject.getPremiered());
    }

    @Test
    void parseMovieError() {
        assertTrue(Parser.parseMovie((InputStream) null).isEmpty());
    }

    @Test
    void parseEpisodeError() {
        assertTrue(Parser.parseEpisode((InputStream) null).isEmpty());
    }

    @Test
    void malformedXmlYieldsEmptyForEveryKind() {
        assertTrue(Parser.parseShow(stream("<tvshow><title>Unclosed")).isEmpty());
        assertTrue(Parser.parseEpisode(stream("not xml at all")).isEmpty());
        assertTrue(Parser.parseMovie(stream("<movie><title>Half</movie>")).isEmpty());
        assertTrue(Parser.parseArtist(stream("")).isEmpty());
        assertTrue(Parser.parseAlbum(stream("<album><title>Unclosed")).isEmpty());
    }

    @Test
    void anNfoOfAnotherKindIsNotMistakenForTheOneAskedFor() {
        // a movie.nfo handed to the show parser: the root element does not match
        assertTrue(Parser.parseShow(stream("<movie><title>Inception</title></movie>")).isEmpty());
        assertTrue(Parser.parseAlbum(stream("<artist><name>The Beatles</name></artist>")).isEmpty());
    }

    @Test
    void everyKindIsParsedFromAPathToo(@TempDir Path dir) throws IOException {
        Path show = Files.writeString(dir.resolve("tvshow.nfo"), "<tvshow><title>Dark</title></tvshow>");
        Path episode = Files.writeString(dir.resolve("episode.nfo"), "<episodedetails><title>Secrets</title></episodedetails>");
        Path movie = Files.writeString(dir.resolve("movie.nfo"), "<movie><title>Heat</title></movie>");
        Path artist = Files.writeString(dir.resolve("artist.nfo"), "<artist><name>Air</name></artist>");
        Path album = Files.writeString(dir.resolve("album.nfo"), "<album><title>Moon Safari</title><year>1998</year></album>");

        assertEquals("Dark", Parser.parseShow(show.toString()).orElseThrow().getTitle());
        assertEquals("Secrets", Parser.parseEpisode(episode.toString()).orElseThrow().getTitle());
        assertEquals("Heat", Parser.parseMovie(movie.toString()).orElseThrow().getTitle());
        assertEquals("Air", Parser.parseArtist(artist.toString()).orElseThrow().getName());
        var parsedAlbum = Parser.parseAlbum(album.toString()).orElseThrow();
        assertEquals("Moon Safari", parsedAlbum.getTitle());
        assertEquals(1998, parsedAlbum.getYear());
    }

    @Test
    void aMalformedFileYieldsEmptyButAMissingFileIsReported(@TempDir Path dir) throws IOException {
        Path broken = Files.writeString(dir.resolve("broken.nfo"), "<movie><title>Half");
        String missing = dir.resolve("missing.nfo").toString();

        assertTrue(Parser.parseMovie(broken.toString()).isEmpty());
        assertTrue(Parser.parseShow(broken.toString()).isEmpty());

        assertThrows(FileNotFoundException.class, () -> Parser.parseShow(missing));
        assertThrows(FileNotFoundException.class, () -> Parser.parseEpisode(missing));
        assertThrows(FileNotFoundException.class, () -> Parser.parseMovie(missing));
        assertThrows(FileNotFoundException.class, () -> Parser.parseArtist(missing));
        assertThrows(FileNotFoundException.class, () -> Parser.parseAlbum(missing));
    }

    private static InputStream stream(String xml) {
        return new ByteArrayInputStream(xml.getBytes(StandardCharsets.UTF_8));
    }

}

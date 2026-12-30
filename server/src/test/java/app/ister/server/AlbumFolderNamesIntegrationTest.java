package app.ister.server;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.RatingEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.PersonRepository;
import app.ister.core.repository.RatingRepository;
import app.ister.core.repository.TrackRepository;
import app.ister.core.repository.UserRepository;
import app.ister.disk.scanner.AlbumFolderNames;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.springframework.data.domain.Sort;
import org.springframework.transaction.support.TransactionTemplate;
import org.testcontainers.containers.PostgreSQLContainer;
import org.testcontainers.rabbitmq.RabbitMQContainer;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;

import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;

/**
 * Albums an older scan named "Howling (2015)" after a folder "Wolves - Howling (2015) [FLAC]", on a
 * real PostgreSQL: the unique constraints and the cascades of the deletes are what can go wrong.
 */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT, properties = {
        "app.ister.server.tmp-dir=${java.io.tmpdir}/ister-album-it/tmp/",
        "app.ister.server.cache-dir=${java.io.tmpdir}/ister-album-it/cache/",
        "app.ister.disk.libraries[0].name=it-music",
        "app.ister.disk.libraries[0].type=MUSIC",
        "app.ister.disk.directories[0].name=it-music-disk",
        "app.ister.disk.directories[0].path=${java.io.tmpdir}/ister-album-it/media",
        "app.ister.disk.directories[0].library=it-music",
})
@Testcontainers(disabledWithoutDocker = true)
class AlbumFolderNamesIntegrationTest {

    @Container
    @ServiceConnection
    static final PostgreSQLContainer<?> POSTGRES = new PostgreSQLContainer<>("postgres:19-alpine");

    @Container
    @ServiceConnection
    static final RabbitMQContainer RABBIT = new RabbitMQContainer("rabbitmq:4-alpine");

    @Autowired private AlbumFolderNames subject;
    @Autowired private DirectoryRepository directoryRepository;
    @Autowired private PersonRepository personRepository;
    @Autowired private AlbumRepository albumRepository;
    @Autowired private TrackRepository trackRepository;
    @Autowired private MediaFileRepository mediaFileRepository;
    @Autowired private MetadataRepository metadataRepository;
    @Autowired private RatingRepository ratingRepository;
    @Autowired private UserRepository userRepository;
    @Autowired private TransactionTemplate transaction;

    private DirectoryEntity directory;
    private LibraryEntity library;
    private PersonEntity artist;
    private UserEntity anna;
    private UserEntity bob;

    @BeforeEach
    void anArtistAndTwoListeners() {
        transaction.executeWithoutResult(_ -> {
            directory = directoryRepository.findByName("it-music-disk").orElseThrow();
            library = directory.getLibraryEntity();
            artist = personRepository.save(PersonEntity.builder().libraryEntity(library).name("Wolves " + UUID.randomUUID()).build());
            anna = userRepository.save(UserEntity.builder().externalId(UUID.randomUUID().toString()).name("anna").build());
            bob = userRepository.save(UserEntity.builder().externalId(UUID.randomUUID().toString()).name("bob").build());
        });
    }

    @Test
    void theAlbumGetsTheNameAndTheYearOfItsFolder() {
        AlbumEntity album = album("Howling (2015)", 0);
        track(album, 1, "Howling (2015) [FLAC]");

        scan();

        AlbumEntity renamed = albumRepository.findById(album.getId()).orElseThrow();
        assertEquals("Howling", renamed.getName());
        assertEquals(2015, renamed.getReleaseYear());
    }

    @Test
    void aYearThatIsPartOfTheNameStays() {
        AlbumEntity album = album("Live (2015)", 0);
        track(album, 1, "Live (2015) [Deluxe]");

        scan();

        assertEquals("Live (2015)", albumRepository.findById(album.getId()).orElseThrow().getName());
    }

    @Test
    void theAlbumIsMergedIntoTheOneThatAlreadyHasThatName() {
        AlbumEntity old = album("Howling (2015)", 0);
        TrackEntity both = track(old, 1, "Howling (2015) [FLAC]");
        TrackEntity onlyOld = track(old, 2, "Howling (2015) [FLAC]");
        AlbumEntity right = album("Howling", 2015);
        TrackEntity kept = track(right, 1, "Howling (2015)");
        MetadataEntity metadata = metadataRepository.save(MetadataEntity.builder().albumEntity(old).title("Howling").sourceUri("file://a").build());
        rate(anna, old, null, 5);
        rate(bob, old, null, 2);
        rate(bob, right, null, 4);
        rate(anna, null, both, 3);

        scan();

        assertFalse(albumRepository.existsById(old.getId()));
        assertFalse(trackRepository.existsById(both.getId()));
        assertEquals(List.of(kept.getId(), onlyOld.getId()),
                trackRepository.findByAlbumEntity_Id(right.getId(), Sort.by("number")).stream().map(TrackEntity::getId).toList());
        assertEquals(2, mediaFileRepository.findByTrackEntityId(kept.getId()).size(), "no file is lost");
        assertEquals(1, mediaFileRepository.findByTrackEntityId(onlyOld.getId()).size());
        assertEquals(List.of(metadata.getId()), metadataRepository.findByAlbumEntityId(right.getId()).stream().map(MetadataEntity::getId).toList());
        assertEquals(5, ratingRepository.findByUserEntityAndAlbumEntity(anna, right).orElseThrow().getValue());
        assertEquals(4, ratingRepository.findByUserEntityAndAlbumEntity(bob, right).orElseThrow().getValue(), "their own rating of it wins");
        assertEquals(3, ratingRepository.findByUserEntityAndTrackEntity(anna, kept).orElseThrow().getValue());
    }

    private void scan() {
        transaction.executeWithoutResult(_ -> subject.correct(directoryRepository.findByName("it-music-disk").orElseThrow()));
    }

    private AlbumEntity album(String name, int year) {
        return albumRepository.save(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name(name).releaseYear(year).build());
    }

    private TrackEntity track(AlbumEntity album, int number, String folder) {
        TrackEntity track = trackRepository.save(TrackEntity.builder().albumEntity(album).personEntity(artist).number(number).discNumber(1).build());
        mediaFileRepository.save(MediaFileEntity.builder().directoryEntityId(directory.getId()).trackEntity(track).size(1)
                .path(directory.getPath() + "/" + artist.getName() + "/" + folder + "/0" + number + " - Song.flac").build());
        return track;
    }

    private void rate(UserEntity user, AlbumEntity album, TrackEntity track, int value) {
        ratingRepository.save(RatingEntity.builder().userEntity(user).albumEntity(album).trackEntity(track).value(value).build());
    }
}

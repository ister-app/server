package app.ister.disk.events.personfound;

import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.eventdata.FileScanRequestedData;
import app.ister.core.eventdata.NfoFileFoundData;
import app.ister.core.eventdata.PersonFoundData;
import app.ister.core.repository.PersonRepository;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.NodeService;
import app.ister.core.service.ServerEventService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;
import org.springframework.transaction.support.TransactionSynchronization;
import org.springframework.transaction.support.TransactionSynchronizationManager;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.stream.Collectors;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandlePersonFoundTest {

    private static final NodeEntity NODE = NodeEntity.builder().name("node1").url("http://localhost").build();

    @Mock
    private ServerEventService serverEventServiceMock;

    @InjectMocks
    private HandlePersonFound subject;

    @Mock
    private PersonRepository personRepository;
    @Mock
    private MetadataRepository metadataRepository;
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private OtherPathFileRepository otherPathFileRepository;
    @Mock
    private MessageSender messageSender;
    @Mock
    private NodeService nodeService;

    @Test
    void handles() {
        assertEquals(EventType.PERSON_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        PersonFoundData data = PersonFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(data));
    }

    @Test
    void handleReturnsTrueWhenArtistNotFound() {
        UUID personId = UUID.randomUUID();
        PersonFoundData data = PersonFoundData.builder()
                .eventType(EventType.PERSON_FOUND)
                .personId(personId)
                .build();

        when(personRepository.findById(personId)).thenReturn(Optional.empty());

        subject.handle(data);
        verify(metadataRepository, never()).deleteAll(any());
    }

    @Test
    void handleDeletesMetadataAndSendsNfoEventWhenNfoExists() {
        UUID personId = UUID.randomUUID();
        UUID libraryId = UUID.randomUUID();
        UUID dirId = UUID.randomUUID();

        LibraryEntity library = LibraryEntity.builder()
                .libraryType(LibraryType.MUSIC)
                .name("Music")
                .build();
        ReflectionTestUtils.setField(library, "id", libraryId);

        MetadataEntity meta = MetadataEntity.builder().build();
        PersonEntity artist = PersonEntity.builder()
                .libraryEntity(library)
                .name("ArtistName")
                .metadataEntities(List.of(meta))
                .build();
        ReflectionTestUtils.setField(artist, "id", personId);

        NodeEntity node = NodeEntity.builder().name("node1").url("http://localhost").build();
        DirectoryEntity dir = DirectoryEntity.builder()
                .name("music-dir")
                .path("/music")
                .directoryType(DirectoryType.LIBRARY)
                .libraryEntity(library)
                .nodeEntity(node)
                .build();
        ReflectionTestUtils.setField(dir, "id", dirId);

        String expectedNfoPath = "/music/ArtistName/artist.nfo";
        OtherPathFileEntity nfoFile = new OtherPathFileEntity();

        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of(meta));
        when(nodeService.getOrCreateNodeEntityForThisNode()).thenReturn(node);
        when(directoryRepository.findAttachedTo(node, DirectoryType.LIBRARY))
                .thenReturn(List.of(dir));
        when(otherPathFileRepository.findByDirectoryEntityAndPath(dir, expectedNfoPath))
                .thenReturn(Optional.of(nfoFile));

        subject.handle(PersonFoundData.builder()
                .eventType(EventType.PERSON_FOUND)
                .personId(personId)
                .build());

        verify(metadataRepository).deleteAll(List.of(meta));
        verify(messageSender).sendNfoFileFound(any(), anyString());
    }

    @Test
    void handleSkipsWhenNfoNotFound() {
        UUID personId = UUID.randomUUID();
        UUID libraryId = UUID.randomUUID();

        LibraryEntity library = LibraryEntity.builder()
                .libraryType(LibraryType.MUSIC)
                .name("Music")
                .build();
        ReflectionTestUtils.setField(library, "id", libraryId);

        PersonEntity artist = PersonEntity.builder()
                .libraryEntity(library)
                .name("BandName")
                .metadataEntities(List.of())
                .build();
        ReflectionTestUtils.setField(artist, "id", personId);

        NodeEntity node = NodeEntity.builder().name("node1").url("http://localhost").build();
        DirectoryEntity dir = DirectoryEntity.builder()
                .name("music-dir")
                .path("/music")
                .directoryType(DirectoryType.LIBRARY)
                .libraryEntity(library)
                .nodeEntity(node)
                .build();

        String expectedNfoPath = "/music/BandName/artist.nfo";

        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(nodeService.getOrCreateNodeEntityForThisNode()).thenReturn(node);
        when(directoryRepository.findAttachedTo(node, DirectoryType.LIBRARY))
                .thenReturn(List.of(dir));
        when(otherPathFileRepository.findByDirectoryEntityAndPath(dir, expectedNfoPath))
                .thenReturn(Optional.empty());

        subject.handle(PersonFoundData.builder()
                .eventType(EventType.PERSON_FOUND)
                .personId(personId)
                .build());

        verify(messageSender, never()).sendNfoFileFound(any(), any());
    }

    @Test
    void handleSkipsDirectoriesFromOtherLibraries() {
        UUID personId = UUID.randomUUID();
        UUID libraryId = UUID.randomUUID();
        UUID otherLibraryId = UUID.randomUUID();

        LibraryEntity library = LibraryEntity.builder()
                .libraryType(LibraryType.MUSIC)
                .name("Music")
                .build();
        ReflectionTestUtils.setField(library, "id", libraryId);

        LibraryEntity otherLibrary = LibraryEntity.builder()
                .libraryType(LibraryType.MOVIE)
                .name("Movies")
                .build();
        ReflectionTestUtils.setField(otherLibrary, "id", otherLibraryId);

        PersonEntity artist = PersonEntity.builder()
                .libraryEntity(library)
                .name("ArtistName")
                .metadataEntities(List.of())
                .build();
        ReflectionTestUtils.setField(artist, "id", personId);

        NodeEntity node = NodeEntity.builder().name("node1").url("http://localhost").build();
        DirectoryEntity wrongLibDir = DirectoryEntity.builder()
                .name("movies-dir")
                .path("/movies")
                .directoryType(DirectoryType.LIBRARY)
                .libraryEntity(otherLibrary)
                .nodeEntity(node)
                .build();
        DirectoryEntity nullLibDir = DirectoryEntity.builder()
                .name("cache-dir")
                .path("/cache")
                .directoryType(DirectoryType.LIBRARY)
                .libraryEntity(null)
                .nodeEntity(node)
                .build();

        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(nodeService.getOrCreateNodeEntityForThisNode()).thenReturn(node);
        when(directoryRepository.findAttachedTo(node, DirectoryType.LIBRARY))
                .thenReturn(List.of(wrongLibDir, nullLibDir));

        subject.handle(PersonFoundData.builder()
                .eventType(EventType.PERSON_FOUND)
                .personId(personId)
                .build());

        verify(otherPathFileRepository, never()).findByDirectoryEntityAndPath(any(), any());
        verify(messageSender, never()).sendNfoFileFound(any(), any());
    }

    @Test
    void handleSendsFileScanRequestedForLocalArtistImages(@TempDir Path tempDir) throws IOException {
        UUID dirId = UUID.randomUUID();
        PersonEntity artist = person(LibraryType.MUSIC, "ArtistName", null);
        DirectoryEntity dir = directory(artist, tempDir, "music-dir");
        ReflectionTestUtils.setField(dir, "id", dirId);

        Path artistPath = tempDir.resolve("ArtistName");
        Path albumPath = artistPath.resolve("AlbumName (2024)");
        Files.createDirectories(albumPath);
        Path cover = artistPath.resolve("artist.png");
        Path background = artistPath.resolve("background.png");
        Files.write(cover, new byte[]{1, 2, 3});
        Files.write(background, new byte[]{1, 2, 3, 4});
        Files.writeString(artistPath.resolve("artist.nfo"), "<artist/>");
        Files.writeString(artistPath.resolve("notes.txt"), "not an image");
        // The album's own artwork is the album handler's business.
        Files.write(albumPath.resolve("cover.png"), new byte[]{1});

        stubLookups(artist, dir);

        subject.handle(event(artist));

        ArgumentCaptor<FileScanRequestedData> captor = ArgumentCaptor.forClass(FileScanRequestedData.class);
        verify(messageSender, times(2)).sendFileScanRequested(captor.capture(), eq("music-dir"));
        assertEquals(Set.of(cover.toString(), background.toString()),
                captor.getAllValues().stream().map(FileScanRequestedData::getPath).collect(Collectors.toSet()));
        captor.getAllValues().forEach(sent -> {
            assertTrue(sent.getRegularFile());
            assertEquals(dirId, sent.getDirectoryEntityUUID());
            assertEquals(EventType.FILE_SCAN_REQUESTED, sent.getEventType());
        });
    }

    @Test
    void handleSendsNoFileScanRequestedWithoutArtistFolder(@TempDir Path tempDir) {
        PersonEntity artist = person(LibraryType.MUSIC, "ArtistName", null);
        stubLookups(artist, directory(artist, tempDir, "music-dir"));

        subject.handle(event(artist));

        verify(messageSender, never()).sendFileScanRequested(any(), any());
    }

    @Test
    void handleFindsAuthorFolderWithBirthYear(@TempDir Path tempDir) throws IOException {
        PersonEntity author = person(LibraryType.BOOK, "Owl", 1950);
        DirectoryEntity dir = directory(author, tempDir, "books-dir");

        Path authorPath = tempDir.resolve("Owl (1950)");
        Files.createDirectories(authorPath.resolve("Night Flight (2015)"));
        Path portrait = authorPath.resolve("artist.jpg");
        Files.write(portrait, new byte[]{1});
        Files.writeString(authorPath.resolve("Loose Book.epub"), "not an image");
        String nfoPath = authorPath.resolve("artist.nfo").toString();

        stubLookups(author, dir);
        when(otherPathFileRepository.findByDirectoryEntityAndPath(dir, nfoPath))
                .thenReturn(Optional.of(new OtherPathFileEntity()));

        subject.handle(event(author));

        ArgumentCaptor<NfoFileFoundData> nfo = ArgumentCaptor.forClass(NfoFileFoundData.class);
        verify(messageSender).sendNfoFileFound(nfo.capture(), eq("books-dir"));
        assertEquals(nfoPath, nfo.getValue().getPath());
        ArgumentCaptor<FileScanRequestedData> image = ArgumentCaptor.forClass(FileScanRequestedData.class);
        verify(messageSender).sendFileScanRequested(image.capture(), eq("books-dir"));
        assertEquals(portrait.toString(), image.getValue().getPath());
    }

    @Test
    void handleDefersSendsUntilAfterCommit(@TempDir Path tempDir) throws IOException {
        PersonEntity artist = person(LibraryType.MUSIC, "ArtistName", null);
        DirectoryEntity dir = directory(artist, tempDir, "music-dir");

        Path artistPath = tempDir.resolve("ArtistName");
        Files.createDirectories(artistPath);
        Files.write(artistPath.resolve("artist.png"), new byte[]{1});

        stubLookups(artist, dir);
        when(otherPathFileRepository.findByDirectoryEntityAndPath(dir, artistPath.resolve("artist.nfo").toString()))
                .thenReturn(Optional.of(new OtherPathFileEntity()));

        TransactionSynchronizationManager.initSynchronization();
        try {
            subject.handle(event(artist));

            // The forced refresh deletes metadata and image rows first: the NFO re-parse and the
            // artwork re-ingest must not run against the pre-delete state.
            verify(messageSender, never()).sendNfoFileFound(any(), any());
            verify(messageSender, never()).sendFileScanRequested(any(), any());

            TransactionSynchronizationManager.getSynchronizations().forEach(TransactionSynchronization::afterCommit);
        } finally {
            TransactionSynchronizationManager.clearSynchronization();
        }

        verify(messageSender).sendNfoFileFound(any(), eq("music-dir"));
        verify(messageSender).sendFileScanRequested(any(), eq("music-dir"));
    }

    private static PersonEntity person(LibraryType libraryType, String name, Integer birthYear) {
        LibraryEntity library = LibraryEntity.builder().libraryType(libraryType).name("Library").build();
        ReflectionTestUtils.setField(library, "id", UUID.randomUUID());
        PersonEntity person = PersonEntity.builder()
                .libraryEntity(library)
                .name(name)
                .birthYear(birthYear)
                .metadataEntities(List.of())
                .build();
        ReflectionTestUtils.setField(person, "id", UUID.randomUUID());
        return person;
    }

    private static DirectoryEntity directory(PersonEntity person, Path root, String name) {
        return DirectoryEntity.builder()
                .name(name)
                .path(root.toString())
                .directoryType(DirectoryType.LIBRARY)
                .libraryEntity(person.getLibraryEntity())
                .nodeEntity(NODE)
                .build();
    }

    private void stubLookups(PersonEntity person, DirectoryEntity dir) {
        when(personRepository.findById(person.getId())).thenReturn(Optional.of(person));
        when(nodeService.getOrCreateNodeEntityForThisNode()).thenReturn(NODE);
        when(directoryRepository.findAttachedTo(NODE, DirectoryType.LIBRARY)).thenReturn(List.of(dir));
        lenient().when(otherPathFileRepository.findByDirectoryEntityAndPath(any(), any())).thenReturn(Optional.empty());
    }

    private static PersonFoundData event(PersonEntity person) {
        return PersonFoundData.builder().eventType(EventType.PERSON_FOUND).personId(person.getId()).build();
    }
}

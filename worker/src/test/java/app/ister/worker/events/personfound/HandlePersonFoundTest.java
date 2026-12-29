package app.ister.worker.events.personfound;

import org.junit.jupiter.api.BeforeEach;
import app.ister.core.ProviderBusyException;
import org.springframework.core.annotation.AnnotatedElementUtils;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.annotation.Transactional;
import org.springframework.transaction.support.TransactionTemplate;
import static org.junit.jupiter.api.Assertions.assertFalse;
import app.ister.core.config.LanguageProperties;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.MetadataSource;
import app.ister.core.eventdata.PersonFoundData;
import app.ister.core.repository.PersonRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.worker.events.musicbrainz.MusicBrainzService;
import app.ister.worker.events.openlibrary.OpenLibraryService;
import app.ister.worker.events.tmdbmetadata.ImageDownloadService;
import app.ister.worker.events.tmdbmetadata.ImageSave;
import app.ister.core.service.ServerEventService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.Spy;
import org.mockito.junit.jupiter.MockitoExtension;

import java.io.IOException;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandlePersonFoundTest {

    private static final String IMAGE_URL = "https://upload.wikimedia.org/artist.jpg";
    private static final String PHOTO_URL = "https://covers.openlibrary.org/a/olid/OL1A-L.jpg";

    @Mock
    private ServerEventService serverEventServiceMock;

    @Mock
    private PlatformTransactionManager transactionManager;

    @Spy
    private TransactionTemplate transactionTemplate = new TransactionTemplate();

    @BeforeEach
    void setUpTransactions() {
        transactionTemplate.setTransactionManager(transactionManager);
    }

    @InjectMocks
    private HandlePersonFound subject;

    @Mock
    private PersonRepository personRepository;

    @Mock
    private ImageRepository imageRepository;

    @Mock
    private MetadataRepository metadataRepository;

    @Mock
    private MusicBrainzService musicBrainzService;

    @Mock
    private OpenLibraryService openLibraryService;

    @Mock
    private ImageDownloadService imageDownloadService;

    @Spy
    private LanguageProperties languageProperties = new LanguageProperties();

    private final UUID personId = UUID.randomUUID();
    private final PersonEntity artist = PersonEntity.builder()
            .id(personId)
            .name("Artist")
            .build();
    private final PersonFoundData data = PersonFoundData.builder()
            .eventType(EventType.PERSON_FOUND)
            .personId(personId)
            .build();

    /** The wait of HandlerPatience comes after this: no transaction, so no connection, is open then. */
    @Test
    void aBusyMusicBrainzRollsBackAndIsNotTakenForNothingFound() {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(musicBrainzService.getArtistInfo(eq("Artist"), any())).thenThrow(new ProviderBusyException("busy", null));

        assertThrows(ProviderBusyException.class, () -> subject.handle(data));

        verify(transactionManager).rollback(any());
        verify(transactionManager, never()).commit(any());
        assertFalse(AnnotatedElementUtils.hasAnnotation(HandlePersonFound.class, Transactional.class));
    }

    @Test
    void handles() {
        assertEquals(EventType.PERSON_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        PersonFoundData wrongData = PersonFoundData.builder()
                .eventType(EventType.FILE_SCAN_REQUESTED)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(wrongData));
    }

    @Test
    void listenerCallsHandleWithCorrectEventType() {
        when(personRepository.findById(personId)).thenReturn(Optional.empty());
        assertDoesNotThrow(() -> subject.listener(data));
    }

    @Test
    void handleDoesNothingWhenArtistNotFound() {
        when(personRepository.findById(personId)).thenReturn(Optional.empty());

        subject.handle(data);

        verifyNoInteractions(imageRepository, metadataRepository, musicBrainzService, imageDownloadService);
    }

    @Test
    void handleSavesMetadataAndDownloadsImage() throws IOException {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", IMAGE_URL, null, null)));

        subject.handle(data);

        // delete-then-insert; one row per configured language (en tag → ISO-639-3 "eng")
        verify(metadataRepository).deleteAll(any());
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepository).save(captor.capture());
        MetadataEntity saved = captor.getValue();
        assertEquals("A bio", saved.getDescription());
        assertEquals("rock", saved.getGenre());
        assertEquals("eng", saved.getLanguage());
        assertEquals(artist, saved.getPersonEntity());
        assertEquals("musicbrainz://artist/Artist", saved.getSourceUri());
        assertEquals(MetadataSource.WIKIPEDIA, saved.getSource());
        verify(imageDownloadService).downloadAndSave(
                IMAGE_URL, ImageType.COVER, "eng",
                "wikipedia://" + IMAGE_URL,
                new ImageSave.MediaEntityRef(null, null, null, artist, null));
    }

    @Test
    void handleSetsBirthYearForPersonTypeArtist() {
        PersonEntity soloArtist = PersonEntity.builder().id(personId).name("Artist").build();
        when(personRepository.findById(personId)).thenReturn(Optional.of(soloArtist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", null, "Person", "1946-05-31")));

        subject.handle(data);

        assertEquals(1946, soloArtist.getBirthYear());
        verify(personRepository).save(soloArtist);
    }

    @Test
    void handleKeepsBirthYearNullForGroupTypeArtist() {
        PersonEntity band = PersonEntity.builder().id(personId).name("Artist").build();
        when(personRepository.findById(personId)).thenReturn(Optional.of(band));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", null, "Group", "1985")));

        subject.handle(data);

        assertEquals(null, band.getBirthYear());
        verify(personRepository, never()).save(any());
    }

    @Test
    void handleSkipsWhenMetadataImageAndBirthYearAllExist() {
        PersonEntity complete = PersonEntity.builder().id(personId).name("Artist").birthYear(1980).build();
        when(personRepository.findById(personId)).thenReturn(Optional.of(complete));
        when(metadataRepository.findByPersonEntityId(personId))
                .thenReturn(List.of(MetadataEntity.builder().build()));
        when(imageRepository.findByPersonEntityId(personId))
                .thenReturn(List.of(ImageEntity.builder().build()));

        subject.handle(data);

        verifyNoInteractions(musicBrainzService, imageDownloadService);
        verify(metadataRepository, never()).save(any());
    }

    @Test
    void handleStillFetchesBirthYearWhenMetadataAndImageExistButYearMissing() throws IOException {
        PersonEntity yearless = PersonEntity.builder().id(personId).name("Artist").build();
        when(personRepository.findById(personId)).thenReturn(Optional.of(yearless));
        when(metadataRepository.findByPersonEntityId(personId))
                .thenReturn(List.of(MetadataEntity.builder().build()));
        when(imageRepository.findByPersonEntityId(personId))
                .thenReturn(List.of(ImageEntity.builder().build()));
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of(), Map.of(), null, null, "Person", "1993-06-26")));

        subject.handle(data);

        assertEquals(1993, yearless.getBirthYear());
        verify(personRepository).save(yearless);
        // metadata + image already present: not re-saved / re-downloaded
        verify(metadataRepository, never()).save(any());
        verify(imageDownloadService, never()).downloadAndSave(anyString(), any(), anyString(), anyString(), any());
    }

    @Test
    void handleSwallowsImageDownloadFailureAndStillSavesMetadata() throws IOException {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", IMAGE_URL, null, null)));
        doThrow(new IOException("download failed"))
                .when(imageDownloadService).downloadAndSave(anyString(), any(), anyString(), anyString(), any());

        assertDoesNotThrow(() -> subject.handle(data));

        verify(metadataRepository).save(any(MetadataEntity.class));
    }

    @Test
    void handleSavesOnlyMetadataWhenNoImageUrl() {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", null, null, null)));

        subject.handle(data);

        verify(metadataRepository).save(any(MetadataEntity.class));
        verifyNoInteractions(imageDownloadService);
    }

    @Test
    void handleDownloadsOnlyImageWhenMetadataAlreadyExists() throws IOException {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId))
                .thenReturn(List.of(MetadataEntity.builder().build()));
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of("en", "A bio"), Map.of("en", MetadataSource.WIKIPEDIA), "rock", IMAGE_URL, null, null)));

        subject.handle(data);

        verify(metadataRepository, never()).save(any());
        verify(imageDownloadService).downloadAndSave(
                IMAGE_URL, ImageType.COVER, "eng",
                "wikipedia://" + IMAGE_URL,
                new ImageSave.MediaEntityRef(null, null, null, artist, null));
    }

    @Test
    void handleDoesNotSaveMetadataWhenBioIsNull() throws IOException {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new MusicBrainzService.ArtistInfo(Map.of(), Map.of(), "rock", IMAGE_URL, null, null)));

        subject.handle(data);

        verify(metadataRepository, never()).save(any());
        verify(imageDownloadService).downloadAndSave(anyString(), any(), anyString(), anyString(), any());
    }

    @Test
    void handleDoesNothingWhenNoArtistInfoFound() {
        when(personRepository.findById(personId)).thenReturn(Optional.of(artist));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(musicBrainzService.getArtistInfo(eq("Artist"), any())).thenReturn(Optional.empty());

        subject.handle(data);

        verify(metadataRepository, never()).save(any());
        verifyNoInteractions(imageDownloadService);
    }

    // ========== book authors ==========

    private PersonEntity author() {
        return PersonEntity.builder()
                .id(personId)
                .name("Artist")
                .libraryEntity(LibraryEntity.builder().libraryType(LibraryType.BOOK).build())
                .build();
    }

    @Test
    void handleEnrichesAnAuthorFromOpenLibraryInsteadOfMusicBrainz() throws IOException {
        PersonEntity author = author();
        when(personRepository.findById(personId)).thenReturn(Optional.of(author));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(openLibraryService.getAuthorInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new OpenLibraryService.AuthorInfo(
                        Map.of("en", "A writer."), Map.of("en", MetadataSource.OPEN_LIBRARY),
                        PHOTO_URL, 1967, "OL1A")));

        subject.handle(data);

        verifyNoInteractions(musicBrainzService);
        assertEquals(1967, author.getBirthYear());
        verify(personRepository).save(author);
        ArgumentCaptor<MetadataEntity> captor = ArgumentCaptor.forClass(MetadataEntity.class);
        verify(metadataRepository).save(captor.capture());
        MetadataEntity saved = captor.getValue();
        assertEquals("A writer.", saved.getDescription());
        assertEquals("eng", saved.getLanguage());
        assertEquals("openlibrary://author/OL1A", saved.getSourceUri());
        assertEquals(MetadataSource.OPEN_LIBRARY, saved.getSource());
        // The image sourceUri carries the photo URL so the source can be derived from its host.
        verify(imageDownloadService).downloadAndSave(
                PHOTO_URL, ImageType.COVER, "eng", "openlibrary://" + PHOTO_URL,
                new ImageSave.MediaEntityRef(null, null, null, author, null));
    }

    @Test
    void handleKeepsAnExistingAuthorBirthYear() {
        PersonEntity author = author();
        author.setBirthYear(1900);
        when(personRepository.findById(personId)).thenReturn(Optional.of(author));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(openLibraryService.getAuthorInfo(eq("Artist"), any()))
                .thenReturn(Optional.of(new OpenLibraryService.AuthorInfo(Map.of(), Map.of(), null, 1967, "OL1A")));

        subject.handle(data);

        assertEquals(1900, author.getBirthYear());
        verify(personRepository, never()).save(any());
        verify(metadataRepository, never()).save(any());
        verifyNoInteractions(imageDownloadService);
    }

    @Test
    void handleDoesNothingWhenNoAuthorInfoFound() {
        when(personRepository.findById(personId)).thenReturn(Optional.of(author()));
        when(metadataRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(imageRepository.findByPersonEntityId(personId)).thenReturn(List.of());
        when(openLibraryService.getAuthorInfo(eq("Artist"), any())).thenReturn(Optional.empty());

        subject.handle(data);

        verifyNoInteractions(musicBrainzService, imageDownloadService);
        verify(metadataRepository, never()).save(any());
    }
}

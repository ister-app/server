package app.ister.api.controller;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.TrackCreditEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.enums.TrackCreditType;
import app.ister.core.repository.LibraryRepository;
import app.ister.core.repository.PersonRepository;
import app.ister.core.repository.TrackCreditRepository;
import app.ister.core.repository.TrackRepository;
import app.ister.core.repository.WatchStatusRepository;
import app.ister.core.service.LibraryAccessService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.data.domain.Page;
import org.springframework.data.domain.PageImpl;
import org.springframework.data.domain.Pageable;
import org.springframework.security.core.Authentication;
import org.springframework.test.util.ReflectionTestUtils;

import java.time.Instant;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class TrackControllerTest {

    @InjectMocks
    private TrackController subject;

    @Mock
    private TrackRepository trackRepository;

    @Mock
    private TrackCreditRepository trackCreditRepository;

    @Mock
    private PersonRepository personRepository;

    @Mock
    private WatchStatusRepository watchStatusRepository;

    @Mock
    private LibraryAccessService libraryAccessService;

    @Mock
    private LibraryRepository libraryRepository;

    @Mock
    private FilteredBrowse filteredBrowse;

    @Mock
    private Authentication authentication;

    private TrackController.TracksArguments args(Optional<UUID> artistId, Optional<UUID> libraryId) {
        return new TrackController.TracksArguments(Optional.empty(), Optional.empty(), Optional.empty(),
                Optional.empty(), artistId, libraryId, Optional.empty());
    }

    private TrackEntity track(UUID id) {
        TrackEntity track = TrackEntity.builder().number(1).discNumber(1).build();
        ReflectionTestUtils.setField(track, "id", id);
        return track;
    }

    @Test
    void tracksWithArtistIdQueriesTheArtistPage() {
        UUID personId = UUID.randomUUID();
        UUID libraryId = UUID.randomUUID();
        TrackEntity track = track(UUID.randomUUID());
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.allowedLibraryIds(any())).thenReturn(Optional.of(Set.of(libraryId)));
        when(trackRepository.findForPersonInLibraries(eq(personId), eq(Set.of(libraryId)),
                eq(SortingEnum.NAME), eq(SortingOrder.ASCENDING), any(Pageable.class)))
                .thenReturn(new PageImpl<>(List.of(track)));

        Page<TrackEntity> result = subject.tracks(args(Optional.of(personId), Optional.empty()), authentication);

        assertEquals(1, result.getContent().size());
        verify(trackRepository, never()).findInLibraries(any(), any(), any(), any());
    }

    @Test
    void tracksWithoutArtistIdBrowsesTheLibrary() {
        UUID libraryId = UUID.randomUUID();
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.allowedLibraryIds(any())).thenReturn(Optional.of(Set.of(libraryId)));
        when(trackRepository.findInLibraries(eq(Set.of(libraryId)), any(), any(), any(Pageable.class)))
                .thenReturn(new PageImpl<>(List.of(track(UUID.randomUUID()))));

        Page<TrackEntity> result = subject.tracks(args(Optional.empty(), Optional.empty()), authentication);

        assertEquals(1, result.getContent().size());
    }

    @Test
    void tracksWithDeniedLibraryIdReturnsEmptyWithoutQuerying() {
        UUID libraryId = UUID.randomUUID();
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.canAccess(eq(libraryId), any())).thenReturn(false);

        Page<TrackEntity> result = subject.tracks(
                args(Optional.of(UUID.randomUUID()), Optional.of(libraryId)), authentication);

        assertTrue(result.isEmpty());
        verify(trackRepository, never()).findForPersonInLibraries(any(), any(), any(), any(), any());
    }

    @Test
    void filterTakesPrecedenceOverArtistId() {
        TrackEntity track = track(UUID.randomUUID());
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any()))
                .thenReturn(Optional.of(new PageImpl<>(List.of(track))));

        Page<TrackEntity> result = subject.tracks(args(Optional.of(UUID.randomUUID()), Optional.empty()), authentication);

        assertEquals(1, result.getContent().size());
        verify(trackRepository, never()).findForPersonInLibraries(any(), any(), any(), any(), any());
    }

    @Test
    void artistsBatchMappingGroupsCreditsByTrackInPositionOrder() {
        UUID trackId = UUID.randomUUID();
        TrackEntity track = track(trackId);
        TrackCreditEntity featured = TrackCreditEntity.builder().trackEntity(track).position(1)
                .creditType(TrackCreditType.FEATURED)
                .personEntity(PersonEntity.builder().name("Sean Paul").build()).build();
        TrackCreditEntity primary = TrackCreditEntity.builder().trackEntity(track).position(0)
                .creditType(TrackCreditType.PRIMARY)
                .personEntity(PersonEntity.builder().name("Blu Cantrell").build()).build();
        when(trackCreditRepository.findByTrackEntity_IdIn(List.of(trackId))).thenReturn(List.of(featured, primary));

        Map<TrackEntity, List<TrackCreditEntity>> result = subject.artists(List.of(track));

        assertEquals(2, result.get(track).size());
        assertEquals(TrackCreditType.PRIMARY, result.get(track).get(0).getCreditType());
        assertEquals("Sean Paul", result.get(track).get(1).getPersonEntity().getName());
    }

    @Test
    void tracksFallsBackToAllLibrariesForAdmins() {
        LibraryEntity library = LibraryEntity.builder().name("Music").build();
        library.setId(UUID.randomUUID());
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.allowedLibraryIds(any())).thenReturn(Optional.empty());
        when(libraryRepository.findAll()).thenReturn(List.of(library));
        when(trackRepository.findInLibraries(eq(List.of(library.getId())), any(), any(), any(Pageable.class)))
                .thenReturn(new PageImpl<>(List.of(track(UUID.randomUUID()))));

        Page<TrackEntity> result = subject.tracks(args(Optional.empty(), Optional.empty()), authentication);

        assertEquals(1, result.getContent().size());
    }

    @Test
    void albumSchemaMappingReturnsAlbum() {
        AlbumEntity album = AlbumEntity.builder().name("Abbey Road").build();
        TrackEntity track = TrackEntity.builder().albumEntity(album).build();

        assertEquals(album, subject.album(track));
    }

    @Test
    void trackByIdReturnsTheTrackOnlyWhenItsLibraryIsAccessible() {
        LibraryEntity allowedLibrary = LibraryEntity.builder().name("Music").build();
        LibraryEntity deniedLibrary = LibraryEntity.builder().name("Private").build();
        TrackEntity allowedTrack = track(UUID.randomUUID());
        ReflectionTestUtils.setField(allowedTrack, "albumEntity", AlbumEntity.builder().libraryEntity(allowedLibrary).build());
        TrackEntity deniedTrack = track(UUID.randomUUID());
        ReflectionTestUtils.setField(deniedTrack, "albumEntity", AlbumEntity.builder().libraryEntity(deniedLibrary).build());
        UUID unknown = UUID.randomUUID();
        when(trackRepository.findById(allowedTrack.getId())).thenReturn(Optional.of(allowedTrack));
        when(trackRepository.findById(deniedTrack.getId())).thenReturn(Optional.of(deniedTrack));
        when(trackRepository.findById(unknown)).thenReturn(Optional.empty());
        when(libraryAccessService.canAccess(allowedLibrary, authentication)).thenReturn(true);
        when(libraryAccessService.canAccess(deniedLibrary, authentication)).thenReturn(false);

        assertEquals(Optional.of(allowedTrack), subject.trackById(allowedTrack.getId(), authentication));
        assertEquals(Optional.empty(), subject.trackById(deniedTrack.getId(), authentication));
        assertEquals(Optional.empty(), subject.trackById(unknown, authentication));
    }

    @Test
    void tracksWithAnAllowedLibraryIdQueriesOnlyThatLibrary() {
        UUID libraryId = UUID.randomUUID();
        TrackEntity track = track(UUID.randomUUID());
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.canAccess(libraryId, authentication)).thenReturn(true);
        when(trackRepository.findInLibraries(eq(List.of(libraryId)), eq(SortingEnum.NAME),
                eq(SortingOrder.ASCENDING), any(Pageable.class))).thenReturn(new PageImpl<>(List.of(track)));

        Page<TrackEntity> result = subject.tracks(args(Optional.empty(), Optional.of(libraryId)), authentication);

        assertEquals(List.of(track), result.getContent());
        verify(libraryAccessService, never()).allowedLibraryIds(any());
    }

    @Test
    void tracksPassesTheRequestedSortingAndPageOn() {
        UUID libraryId = UUID.randomUUID();
        when(filteredBrowse.page(any(), any(), any(), any(), any(), any(), any())).thenReturn(Optional.empty());
        when(libraryAccessService.allowedLibraryIds(authentication)).thenReturn(Optional.of(Set.of(libraryId)));
        org.mockito.ArgumentCaptor<Pageable> pageable = org.mockito.ArgumentCaptor.forClass(Pageable.class);
        when(trackRepository.findInLibraries(eq(Set.of(libraryId)), eq(SortingEnum.RELEASE_YEAR),
                eq(SortingOrder.DESCENDING), pageable.capture())).thenReturn(Page.empty());

        subject.tracks(new TrackController.TracksArguments(Optional.of(3), Optional.of(5000),
                Optional.of(SortingEnum.RELEASE_YEAR), Optional.of(SortingOrder.DESCENDING),
                Optional.empty(), Optional.empty(), Optional.empty()), authentication);

        assertEquals(3, pageable.getValue().getPageNumber());
        // The page size is capped, whatever the client asks for.
        assertEquals(Paging.MAX_PAGE_SIZE, pageable.getValue().getPageSize());
    }

    @Test
    void artistBatchMappingLoadsEachDistinctPersonOnce() {
        PersonEntity shared = PersonEntity.builder().name("Radiohead").build();
        shared.setId(UUID.randomUUID());
        PersonEntity guest = PersonEntity.builder().name("Björk").build();
        guest.setId(UUID.randomUUID());
        TrackEntity first = track(UUID.randomUUID());
        first.setPersonEntity(shared);
        TrackEntity second = track(UUID.randomUUID());
        second.setPersonEntity(shared);
        TrackEntity third = track(UUID.randomUUID());
        third.setPersonEntity(guest);
        // Freshly loaded instances, as the repository would hand out.
        PersonEntity loadedShared = PersonEntity.builder().name("Radiohead").build();
        loadedShared.setId(shared.getId());
        PersonEntity loadedGuest = PersonEntity.builder().name("Björk").build();
        loadedGuest.setId(guest.getId());
        when(personRepository.findAllById(List.of(shared.getId(), guest.getId())))
                .thenReturn(List.of(loadedGuest, loadedShared));

        Map<TrackEntity, PersonEntity> result = subject.artist(List.of(first, second, third));

        assertSame(loadedShared, result.get(first));
        assertSame(loadedShared, result.get(second));
        assertSame(loadedGuest, result.get(third));
    }

    @Test
    void artistsBatchMappingGivesATrackWithoutCreditsAnEmptyList() {
        TrackEntity track = track(UUID.randomUUID());
        when(trackCreditRepository.findByTrackEntity_IdIn(List.of(track.getId()))).thenReturn(List.of());

        assertEquals(List.of(), subject.artists(List.of(track)).get(track));
    }

    @Test
    void creditSchemaMappingsExposePersonAndType() {
        PersonEntity person = PersonEntity.builder().name("Sean Paul").build();
        TrackCreditEntity credit = TrackCreditEntity.builder().personEntity(person)
                .creditType(TrackCreditType.FEATURED).build();

        assertSame(person, subject.creditPerson(credit));
        assertEquals(TrackCreditType.FEATURED, subject.creditType(credit));
    }

    @Test
    void playCountAndLastPlayedAtComeFromTheCallersStatsAndAreNullForUnplayedTracks() {
        TrackEntity played = track(UUID.randomUUID());
        TrackEntity unplayed = track(UUID.randomUUID());
        WatchStatusRepository.TrackPlayStats stats = mock(WatchStatusRepository.TrackPlayStats.class);
        when(stats.getTrackId()).thenReturn(played.getId());
        when(stats.getPlays()).thenReturn(12L);
        when(stats.getLastPlayedAt()).thenReturn(Instant.parse("2026-03-01T20:15:00Z"));
        when(authentication.getName()).thenReturn("user-1");
        when(watchStatusRepository.findTrackPlayStats("user-1", List.of(played.getId(), unplayed.getId())))
                .thenReturn(List.of(stats));

        Map<TrackEntity, Integer> counts = subject.playCount(List.of(played, unplayed), authentication);
        Map<TrackEntity, String> lastPlayed = subject.lastPlayedAt(List.of(played, unplayed), authentication);

        assertEquals(12, counts.get(played));
        assertTrue(counts.containsKey(unplayed));
        assertNull(counts.get(unplayed));
        assertEquals("2026-03-01T20:15:00Z", lastPlayed.get(played));
        assertTrue(lastPlayed.containsKey(unplayed));
        assertNull(lastPlayed.get(unplayed));
    }

    @Test
    void dateAddedIsTheCreationInstantOrNullBeforeTheRowIsSaved() {
        TrackEntity saved = track(UUID.randomUUID());
        saved.setDateCreated(Instant.parse("2026-01-02T03:04:05Z"));

        assertEquals("2026-01-02T03:04:05Z", subject.dateAdded(saved));
        assertNull(subject.dateAdded(track(UUID.randomUUID())));
    }

    @Test
    void metadataAndMediaFileSchemaMappingsReturnTheTracksCollections() {
        List<app.ister.core.entity.MetadataEntity> metadata =
                List.of(app.ister.core.entity.MetadataEntity.builder().title("Idioteque").build());
        List<app.ister.core.entity.MediaFileEntity> files =
                List.of(app.ister.core.entity.MediaFileEntity.builder().path("/music/idioteque.flac").build());
        TrackEntity track = TrackEntity.builder().metadataEntities(metadata).mediaFileEntities(files).build();

        assertSame(metadata, subject.metadata(track));
        assertSame(files, subject.mediaFile(track));
    }
}

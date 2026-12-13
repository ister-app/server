package app.ister.core.service;

import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.SavedViewEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.filter.FilterJson;
import app.ister.core.filter.FilterKind;
import app.ister.core.filter.FilterMatch;
import app.ister.core.filter.MediaFilter;
import app.ister.core.repository.LibraryRepository;
import app.ister.core.repository.SavedViewRepository;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class SavedViewServiceTest {

    @InjectMocks
    private SavedViewService subject;

    @Mock
    private SavedViewRepository savedViewRepository;
    @Mock
    private LibraryRepository libraryRepository;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private FilterQueryService filterQueryService;
    @Mock
    private UserService userService;
    @Mock
    private Authentication authentication;

    private UserEntity user;
    private LibraryEntity movies;
    private LibraryEntity music;

    @BeforeEach
    void setUp() {
        user = UserEntity.builder().id(UUID.randomUUID()).build();
        movies = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.MOVIE).build();
        music = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.MUSIC).build();
        lenient().when(userService.getOrCreateUser(authentication)).thenReturn(user);
        lenient().when(savedViewRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));
    }

    private static MediaFilter filter() {
        return new MediaFilter(FilterMatch.ALL, List.of(), List.of(), 25);
    }

    private static SavedViewService.SavedViewSpec spec(String name, FilterKind kind, UUID libraryId) {
        return new SavedViewService.SavedViewSpec(name, kind, libraryId, filter(),
                SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING);
    }

    private SavedViewEntity view(UserEntity owner, String name, FilterKind kind, LibraryEntity library) {
        SavedViewEntity view = SavedViewEntity.builder().id(UUID.randomUUID()).userEntity(owner)
                .name(name).kind(kind).libraryEntity(library).filter("{}").build();
        lenient().when(savedViewRepository.findById(view.getId())).thenReturn(Optional.of(view));
        return view;
    }

    private UserEntity someoneElse() {
        return UserEntity.builder().id(UUID.randomUUID()).build();
    }

    // --- savedViews ---

    @Test
    void savedViewsCanBeNarrowedToALibraryAndAKind() {
        SavedViewEntity everywhere = view(user, "A", FilterKind.MOVIE, null);
        SavedViewEntity movieView = view(user, "B", FilterKind.MOVIE, movies);
        SavedViewEntity trackView = view(user, "C", FilterKind.TRACK, music);
        when(savedViewRepository.findByUserEntityOrderByNameAsc(user))
                .thenReturn(List.of(everywhere, movieView, trackView));

        assertEquals(List.of(everywhere, movieView, trackView), subject.savedViews(authentication, null, null));
        // A view over every library is not a view of one particular library.
        assertEquals(List.of(movieView), subject.savedViews(authentication, movies.getId(), null));
        assertEquals(List.of(everywhere, movieView), subject.savedViews(authentication, null, FilterKind.MOVIE));
        assertEquals(List.of(), subject.savedViews(authentication, music.getId(), FilterKind.MOVIE));
        assertEquals(List.of(trackView), subject.savedViews(authentication, music.getId(), FilterKind.TRACK));
    }

    // --- ownedView ---

    @Test
    void ownedViewReturnsTheCallersOwnView() {
        SavedViewEntity mine = view(user, "Mine", FilterKind.MOVIE, null);

        assertEquals(Optional.of(mine), subject.ownedView(authentication, mine.getId()));
    }

    @Test
    void someoneElsesViewBehavesLikeAMissingOne() {
        SavedViewEntity theirs = view(someoneElse(), "Theirs", FilterKind.MOVIE, null);
        UUID unknown = UUID.randomUUID();
        when(savedViewRepository.findById(unknown)).thenReturn(Optional.empty());

        assertTrue(subject.ownedView(authentication, theirs.getId()).isEmpty());
        assertTrue(subject.ownedView(authentication, unknown).isEmpty());
    }

    // --- create ---

    @Test
    void createStoresATrimmedNameTheFilterJsonAndTheSorting() {
        SavedViewEntity created = subject.create(authentication, spec("  Recent  ", FilterKind.MOVIE, null));

        assertSame(user, created.getUserEntity());
        assertEquals("Recent", created.getName());
        assertEquals(FilterKind.MOVIE, created.getKind());
        assertNull(created.getLibraryEntity());
        assertEquals(filter(), FilterJson.readFilter(created.getFilter()));
        assertEquals(SortingEnum.RELEASE_YEAR, created.getSorting());
        assertEquals(SortingOrder.DESCENDING, created.getSortingOrder());
        verify(filterQueryService).validate(FilterKind.MOVIE, filter());
        verify(savedViewRepository).save(created);
        verifyNoInteractions(libraryRepository);
    }

    @Test
    void createScopesTheViewToAnAccessibleLibrary() {
        when(libraryRepository.findById(movies.getId())).thenReturn(Optional.of(movies));
        when(libraryAccessService.canAccess(movies, authentication)).thenReturn(true);

        SavedViewEntity created = subject.create(authentication, spec("Recent", FilterKind.MOVIE, movies.getId()));

        assertSame(movies, created.getLibraryEntity());
    }

    @Test
    void createRejectsAnInaccessibleOrUnknownLibraryAsNotFound() {
        when(libraryRepository.findById(movies.getId())).thenReturn(Optional.of(movies));
        when(libraryAccessService.canAccess(movies, authentication)).thenReturn(false);
        UUID unknown = UUID.randomUUID();
        when(libraryRepository.findById(unknown)).thenReturn(Optional.empty());
        SavedViewService.SavedViewSpec denied = spec("Recent", FilterKind.MOVIE, movies.getId());
        SavedViewService.SavedViewSpec missing = spec("Recent", FilterKind.MOVIE, unknown);

        IllegalArgumentException deniedError =
                assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, denied));
        IllegalArgumentException missingError =
                assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, missing));

        // Indistinguishable: the caller learns nothing about libraries they cannot see.
        assertEquals(missingError.getMessage(), deniedError.getMessage());
        verify(savedViewRepository, never()).save(any());
    }

    @Test
    void createRejectsAMissingOrBlankName() {
        SavedViewService.SavedViewSpec noName = spec(null, FilterKind.MOVIE, null);
        SavedViewService.SavedViewSpec blank = spec("   ", FilterKind.MOVIE, null);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, noName));
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, blank));
        verify(savedViewRepository, never()).save(any());
        verifyNoInteractions(filterQueryService);
    }

    @Test
    void createDoesNotSaveAViewWhoseFilterIsInvalid() {
        doThrow(new IllegalArgumentException("bad filter")).when(filterQueryService).validate(any(), any());
        SavedViewService.SavedViewSpec spec = spec("Recent", FilterKind.MOVIE, null);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
        verify(savedViewRepository, never()).save(any());
    }

    // --- update ---

    @Test
    void updateReplacesEverythingOnTheCallersOwnView() {
        SavedViewEntity mine = view(user, "Old", FilterKind.MOVIE, movies);

        SavedViewEntity updated = subject.update(authentication, mine.getId(), spec("New", FilterKind.TRACK, null));

        assertSame(mine, updated);
        assertEquals("New", updated.getName());
        assertEquals(FilterKind.TRACK, updated.getKind());
        // A spec without a library widens the view to every library again.
        assertNull(updated.getLibraryEntity());
        assertEquals(filter(), FilterJson.readFilter(updated.getFilter()));
        verify(savedViewRepository).save(mine);
    }

    @Test
    void updateRefusesSomeoneElsesView() {
        SavedViewEntity theirs = view(someoneElse(), "Theirs", FilterKind.MOVIE, null);
        UUID id = theirs.getId();
        SavedViewService.SavedViewSpec spec = spec("Hijacked", FilterKind.MOVIE, null);

        assertThrows(IllegalArgumentException.class, () -> subject.update(authentication, id, spec));
        assertEquals("Theirs", theirs.getName());
        verify(savedViewRepository, never()).save(any());
    }

    @Test
    void anInvalidUpdateLeavesTheViewUnsaved() {
        SavedViewEntity mine = view(user, "Old", FilterKind.MOVIE, null);
        UUID id = mine.getId();
        SavedViewService.SavedViewSpec blank = spec(" ", FilterKind.MOVIE, null);

        assertThrows(IllegalArgumentException.class, () -> subject.update(authentication, id, blank));
        assertEquals("Old", mine.getName());
        verify(savedViewRepository, never()).save(any());
    }

    // --- delete ---

    @Test
    void deleteRemovesTheCallersOwnView() {
        SavedViewEntity mine = view(user, "Mine", FilterKind.MOVIE, null);

        assertTrue(subject.delete(authentication, mine.getId()));
        verify(savedViewRepository).delete(mine);
    }

    @Test
    void deleteRefusesSomeoneElsesAndUnknownViews() {
        SavedViewEntity theirs = view(someoneElse(), "Theirs", FilterKind.MOVIE, null);
        UUID theirId = theirs.getId();
        UUID unknown = UUID.randomUUID();
        when(savedViewRepository.findById(unknown)).thenReturn(Optional.empty());

        assertThrows(IllegalArgumentException.class, () -> subject.delete(authentication, theirId));
        assertThrows(IllegalArgumentException.class, () -> subject.delete(authentication, unknown));
        verify(savedViewRepository, never()).delete(any(SavedViewEntity.class));
    }
}

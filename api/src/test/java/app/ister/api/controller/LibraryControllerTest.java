package app.ister.api.controller;

import app.ister.core.entity.LibraryEntity;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.repository.LibraryRepository;
import app.ister.core.repository.UserLibraryPreferenceRepository;
import app.ister.core.service.LibraryAccessService;
import app.ister.core.service.LibraryPreferenceService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class LibraryControllerTest {

    @InjectMocks
    private LibraryController subject;

    @Mock
    private LibraryRepository libraryRepository;

    @Mock
    private UserLibraryPreferenceRepository userLibraryPreferenceRepository;

    @Mock
    private LibraryPreferenceService libraryPreferenceService;

    @Mock
    private LibraryAccessService libraryAccessService;

    @Mock
    private Authentication auth;

    @Test
    void librariesReturnsAllFromRepository() {
        LibraryEntity library = LibraryEntity.builder().name("Movies").build();
        when(libraryAccessService.allowedLibraryIds(auth)).thenReturn(java.util.Optional.empty());
        when(libraryRepository.findAll()).thenReturn(List.of(library));

        List<LibraryEntity> result = subject.libraries(auth);

        assertEquals(1, result.size());
        assertEquals(library, result.get(0));
        verify(libraryRepository).findAll();
    }

    @Test
    void librariesReturnsEmptyListWhenNoneExist() {
        when(libraryAccessService.allowedLibraryIds(auth)).thenReturn(java.util.Optional.empty());
        when(libraryRepository.findAll()).thenReturn(List.of());

        List<LibraryEntity> result = subject.libraries(auth);

        assertTrue(result.isEmpty());
    }

    @Test
    void setLibrarySortingDelegatesToTheServiceAndReturnsTrue() {
        Authentication authentication = mock(Authentication.class);
        when(libraryAccessService.canAccess(any(UUID.class), any())).thenReturn(true);
        UUID libraryId = UUID.randomUUID();

        Boolean result = subject.setLibrarySorting(
                libraryId, SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING, authentication);

        assertTrue(result);
        verify(libraryPreferenceService)
                .setSorting(authentication, libraryId, SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING);
    }

    private static LibraryEntity library(String name) {
        LibraryEntity library = LibraryEntity.builder().name(name).build();
        library.setId(UUID.randomUUID());
        return library;
    }

    @Test
    void librariesIsNarrowedToTheAllowedOnesForARestrictedUser() {
        LibraryEntity allowed = library("Movies");
        LibraryEntity hidden = library("Private");
        when(libraryAccessService.allowedLibraryIds(auth)).thenReturn(java.util.Optional.of(java.util.Set.of(allowed.getId())));
        when(libraryRepository.findAll()).thenReturn(List.of(allowed, hidden));

        assertEquals(List.of(allowed), subject.libraries(auth));
    }

    @Test
    void setLibrarySortingOnAnInaccessibleLibraryIsFalseAndStoresNothing() {
        UUID libraryId = UUID.randomUUID();
        when(libraryAccessService.canAccess(libraryId, auth)).thenReturn(false);

        assertFalse(subject.setLibrarySorting(libraryId, SortingEnum.NAME, SortingOrder.ASCENDING, auth));

        verifyNoInteractions(libraryPreferenceService);
    }

    @Test
    void sortingAndSortingOrderUseTheStoredPreferenceAndDefaultOtherwise() {
        LibraryEntity customized = library("Movies");
        LibraryEntity untouched = library("Shows");
        List<LibraryEntity> libraries = List.of(customized, untouched);
        when(auth.getName()).thenReturn("user-1");
        when(userLibraryPreferenceRepository.findByUserEntityExternalIdAndLibraryEntityIn("user-1", libraries))
                .thenReturn(List.of(app.ister.core.entity.UserLibraryPreferenceEntity.builder()
                        .libraryEntity(customized).sorting(SortingEnum.RELEASE_YEAR)
                        .sortingOrder(SortingOrder.DESCENDING).build()));

        java.util.Map<LibraryEntity, SortingEnum> sorting = subject.sorting(libraries, auth);
        java.util.Map<LibraryEntity, SortingOrder> order = subject.sortingOrder(libraries, auth);

        assertEquals(SortingEnum.RELEASE_YEAR, sorting.get(customized));
        assertEquals(LibraryPreferenceService.DEFAULT_SORTING, sorting.get(untouched));
        assertEquals(SortingOrder.DESCENDING, order.get(customized));
        assertEquals(LibraryPreferenceService.DEFAULT_SORTING_ORDER, order.get(untouched));
    }
}

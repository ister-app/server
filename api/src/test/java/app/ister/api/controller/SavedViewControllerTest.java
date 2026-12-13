package app.ister.api.controller;

import app.ister.api.dto.SavedViewInput;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.SavedViewEntity;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.filter.FilterCondition;
import app.ister.core.filter.FilterField;
import app.ister.core.filter.FilterJson;
import app.ister.core.filter.FilterKind;
import app.ister.core.filter.FilterMatch;
import app.ister.core.filter.FilterOperator;
import app.ister.core.filter.MediaFilter;
import app.ister.core.service.SavedViewService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class SavedViewControllerTest {

    @InjectMocks
    private SavedViewController subject;

    @Mock
    private SavedViewService savedViewService;
    @Mock
    private Authentication authentication;

    private final UUID libraryId = UUID.randomUUID();
    private final MediaFilter filter = new MediaFilter(FilterMatch.ALL,
            List.of(new FilterCondition(FilterField.TITLE, FilterOperator.CONTAINS, "night")), List.of(), null);

    @Test
    void savedViewsDelegatesWithLibraryAndKind() {
        List<SavedViewEntity> views = List.of(SavedViewEntity.builder().name("Late night").build());
        when(savedViewService.savedViews(authentication, libraryId, FilterKind.MOVIE)).thenReturn(views);

        assertSame(views, subject.savedViews(libraryId, FilterKind.MOVIE, authentication));
    }

    @Test
    void createAndUpdateHandEveryInputFieldToTheServiceAsOneSpec() {
        SavedViewInput input = new SavedViewInput("Late night", FilterKind.MOVIE, libraryId, filter,
                SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING);
        SavedViewService.SavedViewSpec spec = new SavedViewService.SavedViewSpec("Late night", FilterKind.MOVIE,
                libraryId, filter, SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING);
        UUID id = UUID.randomUUID();
        SavedViewEntity created = SavedViewEntity.builder().name("created").build();
        SavedViewEntity updated = SavedViewEntity.builder().name("updated").build();
        when(savedViewService.create(authentication, spec)).thenReturn(created);
        when(savedViewService.update(authentication, id, spec)).thenReturn(updated);

        assertSame(created, subject.createSavedView(input, authentication));
        assertSame(updated, subject.updateSavedView(id, input, authentication));
    }

    @Test
    void deleteReturnsWhatTheServiceDid() {
        UUID own = UUID.randomUUID();
        UUID foreign = UUID.randomUUID();
        when(savedViewService.delete(authentication, own)).thenReturn(true);
        when(savedViewService.delete(authentication, foreign)).thenReturn(false);

        assertTrue(subject.deleteSavedView(own, authentication));
        assertFalse(subject.deleteSavedView(foreign, authentication));
    }

    @Test
    void libraryIdIsTheLibrarysIdOrNullForAViewAcrossLibraries() {
        LibraryEntity library = LibraryEntity.builder().name("Movies").build();
        library.setId(libraryId);

        assertEquals(libraryId, subject.libraryId(SavedViewEntity.builder().libraryEntity(library).build()));
        assertNull(subject.libraryId(SavedViewEntity.builder().build()));
    }

    @Test
    void filterParsesTheStoredJsonAndNormalizesMissingListsAtEveryDepth() {
        // Stored as GraphQL delivered it: absent lists are null, also in the nested group.
        MediaFilter stored = new MediaFilter(FilterMatch.ANY, null,
                List.of(new MediaFilter(FilterMatch.ALL, filter.conditions(), null, null)), 25);
        SavedViewEntity view = SavedViewEntity.builder().filter(FilterJson.writeFilter(stored)).build();

        MediaFilter result = subject.filter(view);

        assertEquals(new MediaFilter(FilterMatch.ANY, List.of(),
                List.of(new MediaFilter(FilterMatch.ALL, filter.conditions(), List.of(), null)), 25), result);
    }

    @Test
    void filterFailsOnStoredJsonThatCannotBeParsed() {
        SavedViewEntity view = SavedViewEntity.builder().filter("{not json").build();

        assertThrows(IllegalArgumentException.class, () -> subject.filter(view));
    }
}

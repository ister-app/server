package app.ister.api.controller;

import app.ister.core.entity.BookEntity;
import app.ister.core.entity.ChapterEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.WatchStatusEntity;
import app.ister.core.repository.ChapterRepository;
import app.ister.core.repository.WatchStatusRepository;
import app.ister.core.service.LibraryAccessService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.data.domain.Sort;
import org.springframework.security.core.Authentication;

import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class ChapterControllerTest {

    @InjectMocks
    private ChapterController subject;

    @Mock
    private ChapterRepository chapterRepository;
    @Mock
    private WatchStatusRepository watchStatusRepository;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private Authentication authentication;

    private static ChapterEntity chapter(int number, BookEntity book) {
        ChapterEntity chapter = ChapterEntity.builder().number(number).bookEntity(book).build();
        chapter.setId(UUID.randomUUID());
        return chapter;
    }

    @Test
    void chapterByIdReturnsTheChapterOnlyWhenItsBooksLibraryIsAccessible() {
        LibraryEntity allowedLibrary = LibraryEntity.builder().name("Books").build();
        LibraryEntity deniedLibrary = LibraryEntity.builder().name("Private").build();
        ChapterEntity allowed = chapter(1, BookEntity.builder().name("Open").libraryEntity(allowedLibrary).build());
        ChapterEntity denied = chapter(1, BookEntity.builder().name("Closed").libraryEntity(deniedLibrary).build());
        UUID unknown = UUID.randomUUID();
        when(chapterRepository.findById(allowed.getId())).thenReturn(Optional.of(allowed));
        when(chapterRepository.findById(denied.getId())).thenReturn(Optional.of(denied));
        when(chapterRepository.findById(unknown)).thenReturn(Optional.empty());
        when(libraryAccessService.canAccess(allowedLibrary, authentication)).thenReturn(true);
        when(libraryAccessService.canAccess(deniedLibrary, authentication)).thenReturn(false);

        assertEquals(Optional.of(allowed), subject.chapterById(allowed.getId(), authentication));
        assertEquals(Optional.empty(), subject.chapterById(denied.getId(), authentication));
        assertEquals(Optional.empty(), subject.chapterById(unknown, authentication));
    }

    @Test
    void theSchemaMappingsExposeTheChaptersAssociations() {
        PersonEntity author = PersonEntity.builder().name("Tommy Wieringa").build();
        BookEntity book = BookEntity.builder().name("Joe Speedboot").build();
        List<MetadataEntity> metadata = List.of(MetadataEntity.builder().title("Hoofdstuk 1").build());
        List<MediaFileEntity> files = List.of(MediaFileEntity.builder().path("/books/001.mp3").build());
        ChapterEntity chapter = ChapterEntity.builder().personEntity(author).bookEntity(book)
                .metadataEntities(metadata).mediaFileEntities(files).build();

        assertSame(author, subject.author(chapter));
        assertSame(book, subject.book(chapter));
        assertSame(metadata, subject.metadata(chapter));
        assertSame(files, subject.mediaFile(chapter));
    }

    @Test
    void watchStatusGroupsTheCallersStatusesPerChapterNewestFirstAndEmptyForUnheardChapters() {
        ChapterEntity heard = chapter(1, null);
        ChapterEntity unheard = chapter(2, null);
        WatchStatusEntity newer = WatchStatusEntity.builder().chapterEntity(heard).progressInMilliseconds(9000).build();
        WatchStatusEntity older = WatchStatusEntity.builder().chapterEntity(heard).progressInMilliseconds(100).build();
        when(authentication.getName()).thenReturn("user-1");
        // The order is the repository's; the sort the controller asks for is part of the contract.
        when(watchStatusRepository.findByUserEntityExternalIdAndChapterEntityIn(
                "user-1", List.of(heard, unheard), Sort.by("dateUpdated").descending()))
                .thenReturn(List.of(newer, older));

        Map<ChapterEntity, List<WatchStatusEntity>> result = subject.watchStatus(List.of(heard, unheard), authentication);

        assertEquals(2, result.get(heard).size());
        assertSame(newer, result.get(heard).get(0));
        assertSame(older, result.get(heard).get(1));
        assertEquals(List.of(), result.get(unheard));
    }
}

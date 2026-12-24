package app.ister.disk.events.personfound;

import app.ister.core.status.ActivityContext;
import app.ister.core.status.ActivitySubjects;
import app.ister.core.Handle;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.EventType;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.eventdata.PersonFoundData;
import app.ister.core.eventdata.NfoFileFoundData;
import app.ister.core.repository.PersonRepository;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.service.NodeService;
import app.ister.core.service.ServerEventService;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.enums.LibraryType;
import app.ister.core.eventdata.FileScanRequestedData;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.core.storage.PathStrings;
import app.ister.disk.scanner.BookPathObject;
import app.ister.disk.scanner.DirectoryFileLister;
import app.ister.disk.scanner.MusicPathObject;
import app.ister.disk.scanner.ScanEntry;
import app.ister.disk.scanner.enums.FileType;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.util.List;

import static app.ister.core.utils.AfterCommitPublisher.publishAfterCommit;

@Slf4j
@Service
@Transactional
@RequiredArgsConstructor
public class HandlePersonFound implements Handle<PersonFoundData> {

    private final PersonRepository personRepository;
    private final MetadataRepository metadataRepository;
    private final DirectoryRepository directoryRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final MessageSender messageSender;
    private final NodeService nodeService;
    private final ServerEventService serverEventService;
    private final ObjectStoreRegistry objectStoreRegistry;

    @Override
    public EventType handles() {
        return EventType.PERSON_FOUND;
    }

    @RabbitListener(queues = "#{@diskQueueNamingConfig.getPersonFoundQueue()}")
    @Override
    public void listener(PersonFoundData data) {
        Handle.super.listener(data);
    }

    @Override
    public void handle(PersonFoundData data) {
        personRepository.findById(data.getPersonId()).ifPresent(artist -> {
            ActivityContext.subject(artist.getName());
            ActivityContext.context(ActivitySubjects.PERSON, artist.getId().toString(), artist.getName());
            metadataRepository.deleteAll(metadataRepository.findByPersonEntityId(artist.getId()));
            // Keep the search index in line with the removed metadata; the NFO re-parse below re-enriches it.
            serverEventService.createSearchIndexEvent(SearchEntityType.PERSON, artist.getId());

            var node = nodeService.getOrCreateNodeEntityForThisNode();
            directoryRepository.findAttachedTo(node, DirectoryType.LIBRARY).stream()
                    .filter(dir -> dir.getLibraryEntity() != null &&
                            dir.getLibraryEntity().getId().equals(artist.getLibraryEntity().getId()))
                    .forEach(dir -> personFolderNames(artist).forEach(folderName -> {
                        String personPath = PathStrings.join(dir.getPath(), folderName);
                        String nfoPath = PathStrings.join(personPath, "artist.nfo");
                        // This handler deletes the person's metadata in its own transaction, so both
                        // sends below must wait for the commit or the consumers race the delete.
                        otherPathFileRepository.findByDirectoryEntityAndPath(dir, nfoPath)
                                .ifPresent(nfo -> publishAfterCommit(() -> messageSender.sendNfoFileFound(
                                        NfoFileFoundData.builder()
                                                .eventType(EventType.NFO_FILE_FOUND)
                                                .directoryEntityUUID(dir.getId())
                                                .path(nfoPath)
                                                .build(),
                                        dir.getName())));
                        rescanLocalPersonImages(dir, personPath);
                    }));
        });
    }

    /**
     * The folder an artist or author can live in: {@code Name}, or {@code Name (birth year)} as the
     * path parsers also accept. The row does not record which of the two is on disk, so both are
     * tried; the absent one has no nfo row and lists no files.
     */
    private static List<String> personFolderNames(PersonEntity person) {
        Integer birthYear = person.getBirthYear();
        if (birthYear == null || birthYear <= 0) {
            return List.of(person.getName());
        }
        return List.of(person.getName(), person.getName() + " (" + birthYear + ")");
    }

    /**
     * Re-ingests local artwork (artist.jpg/folder.jpg/background.jpg) after a forced refresh: the
     * analysis wiped the person's image rows, and nothing else rescans the folder until the next
     * library scan. The re-emitted {@code FILE_SCAN_REQUESTED} runs {@code ImageScanner}, which
     * dedups on the existing (directory, path) row and links the file to the person by its path.
     */
    private void rescanLocalPersonImages(DirectoryEntity dir, String personPath) {
        for (ScanEntry file : DirectoryFileLister.listShallow(dir, personPath, objectStoreRegistry)) {
            if (!file.regularFile() || !isPersonImage(dir, file.path())) {
                continue;
            }
            publishAfterCommit(() -> messageSender.sendFileScanRequested(
                    FileScanRequestedData.builder()
                            .eventType(EventType.FILE_SCAN_REQUESTED)
                            .path(file.path())
                            .regularFile(true)
                            .size(file.size())
                            .lastModified(file.lastModified())
                            .directoryEntityUUID(dir.getId())
                            .build(),
                    dir.getName()));
        }
    }

    private static boolean isPersonImage(DirectoryEntity dir, String path) {
        FileType fileType = dir.getLibraryEntity().getLibraryType() == LibraryType.BOOK
                ? new BookPathObject(dir.getPath(), path, false).getFileType()
                : new MusicPathObject(dir.getPath(), path, false).getFileType();
        return fileType == FileType.IMAGE;
    }
}

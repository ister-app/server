package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.PathFileType;
import app.ister.core.eventdata.NfoFileFoundData;
import app.ister.core.eventdata.SubtitleFileFoundData;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MediaFileAnalysisEvents;
import app.ister.core.service.MessageSender;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import java.time.Duration;
import java.time.Instant;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

import static app.ister.core.utils.AfterCommitPublisher.publishAfterCommit;

/**
 * Asks once more for the analysis of files that have a row but were never analyzed. The row is
 * committed before the event is published; a server killed in between leaves a film that is in the
 * library and cannot be played, and the scanners stop at the row. Every scan ends here.
 *
 * <p>Once per file per run of the server: a file that cannot be read stays unanalyzed however often
 * it is asked for. Recent rows are left out, their event may simply still be waiting.
 */
@Slf4j
@Component
// Sonar FP: Lombok @SuperBuilder declares builder() on the subclass itself
@SuppressWarnings("java:S3252")
public class UnfinishedAnalysis {

    private final MediaFileRepository mediaFileRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final MediaFileAnalysisEvents mediaFileAnalysisEvents;
    private final MessageSender messageSender;
    private final Duration minimumAge;

    private final Set<UUID> requested = ConcurrentHashMap.newKeySet();

    public UnfinishedAnalysis(MediaFileRepository mediaFileRepository, OtherPathFileRepository otherPathFileRepository,
                              MediaFileAnalysisEvents mediaFileAnalysisEvents, MessageSender messageSender,
                              @Value("${app.ister.server.unfinished-analysis-age:1h}") Duration minimumAge) {
        this.mediaFileRepository = mediaFileRepository;
        this.otherPathFileRepository = otherPathFileRepository;
        this.mediaFileAnalysisEvents = mediaFileAnalysisEvents;
        this.messageSender = messageSender;
        this.minimumAge = minimumAge;
    }

    /** Call it inside the transaction of the scan: the events go out after its commit. */
    public void requestAgain(DirectoryEntity directory) {
        Instant before = Instant.now().minus(minimumAge);
        List<MediaFileEntity> mediaFiles = mediaFileRepository.findNeverAnalyzed(directory.getId(), before).stream()
                .filter(file -> MediaFileAnalysisEvents.supports(file) && requested.add(file.getId()))
                .toList();
        List<OtherPathFileEntity> otherFiles = otherPathFileRepository.findNeverRead(directory.getId(), before).stream()
                .filter(file -> requested.add(file.getId()))
                .toList();
        if (mediaFiles.isEmpty() && otherFiles.isEmpty()) {
            return;
        }
        log.info("{} media files and {} NFO/subtitle files of {} were never analyzed; asking again",
                mediaFiles.size(), otherFiles.size(), directory.getName());
        mediaFiles.forEach(file -> publishAfterCommit(mediaFileAnalysisEvents.analysisEvent(directory, file)));
        otherFiles.forEach(file -> publishAfterCommit(event(directory, file)));
    }

    private Runnable event(DirectoryEntity directory, OtherPathFileEntity file) {
        String directoryName = directory.getName();
        if (file.getPathFileType() == PathFileType.NFO) {
            NfoFileFoundData data = NfoFileFoundData.builder().eventType(EventType.NFO_FILE_FOUND)
                    .directoryEntityUUID(directory.getId()).path(file.getPath()).build();
            return () -> messageSender.sendNfoFileFound(data, directoryName);
        }
        SubtitleFileFoundData data = SubtitleFileFoundData.builder().eventType(EventType.SUBTITLE_FILE_FOUND)
                .directoryEntityUUID(directory.getId()).path(file.getPath()).build();
        return () -> messageSender.sendSubtitleFileFound(data, directoryName);
    }
}

package app.ister.transcoder;

import app.ister.core.eventdata.TranscodeActivityStatusData;
import app.ister.core.eventdata.TranscodeActivityStatusData.Capacity;
import app.ister.core.eventdata.TranscodeActivityStatusData.EndedPass;
import app.ister.core.eventdata.TranscodeActivityStatusData.TranscodePass;
import app.ister.core.service.MessageSender;
import app.ister.core.status.ActivitySubjects;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.stereotype.Component;

import java.time.Instant;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Publishes this node's running FFmpeg transcode passes on the status exchange.
 * Transcodes bypass the RabbitMQ work queues (HlsTranscodeService runs them on its own
 * pool), so ProcessingActivityAdvice never sees them — without this publisher the
 * activity screen shows an "idle" server that is transcoding at 100% CPU.
 * <p>
 * Model follows NodeActivityPublisher: poll every 2s, publish on change, keepalive
 * every 30s while passes run so TranscodeActivityRegistry's sweeper (90s expiry) keeps
 * live entries. The busy->idle transition publishes one final empty list, which the
 * registry treats as removal.
 * <p>
 * Each publication also carries how full the transcoder is and the passes that ended most
 * recently, with the reason they ended. Progress of a running pass alone is published every
 * {@link #PROGRESS_MS}; an idle node repeats itself every {@link #IDLE_KEEPALIVE_MS}.
 */
@Component
public class TranscodeActivityPublisher {

    static final long KEEPALIVE_MS = 30_000;
    /** How often an idle node repeats its capacity and its recently ended passes. */
    static final long IDLE_KEEPALIVE_MS = 300_000;
    /** How often the progress of running passes is published when nothing else changed. */
    static final long PROGRESS_MS = 10_000;
    private static final int TITLE_CACHE_MAX = 100;

    private final HlsTranscodeService transcodeService;
    private final MessageSender messageSender;
    private final String nodeName;
    private final MediaFileSubjects mediaFileSubjects;

    /** mediaFileId (string) -> description; LRU so a long prefetch queue can't grow it unbounded. */
    private final Map<String, ActivitySubjects.Subject> titleCache = new LinkedHashMap<>(16, 0.75f, true) {
        @Override
        protected boolean removeEldestEntry(Map.Entry<String, ActivitySubjects.Subject> eldest) {
            return size() > TITLE_CACHE_MAX;
        }
    };

    private List<TranscodePass> lastPasses = List.of();
    private List<Object> lastShape = List.of();
    private long lastPublishedAtMillis;

    public TranscodeActivityPublisher(HlsTranscodeService transcodeService, MessageSender messageSender,
                                      MediaFileSubjects mediaFileSubjects,
                                      @Value("${app.ister.server.name}") String nodeName) {
        this.transcodeService = transcodeService;
        this.messageSender = messageSender;
        this.mediaFileSubjects = mediaFileSubjects;
        this.nodeName = nodeName;
    }

    @Scheduled(fixedDelay = 2000)
    public void publishIfChanged() {
        List<TranscodePass> passes = transcodeService.runningPassesSnapshot().stream().map(this::running).toList();
        List<EndedPass> ended = transcodeService.recentlyEndedSnapshot().stream().map(this::ended).toList();
        HlsTranscodeService.Capacity load = transcodeService.capacity();
        Capacity capacity = new Capacity(load.fileSlots(), load.fileSlotsInUse(), load.passThreads(), load.passesWaiting());
        // Which passes run, what ended and how full the node is: a change there is published at once.
        // Progress alone moves with every segment, so that is published at a slower beat.
        List<Object> shape = List.of(passes.stream().map(TranscodeActivityPublisher::identity).toList(), ended, capacity);
        long nowMillis = System.currentTimeMillis();
        boolean sameShape = shape.equals(lastShape);
        boolean unchanged = sameShape && passes.equals(lastPasses);
        boolean idle = passes.isEmpty() && capacity.getPassesWaiting() == 0;
        if (nowMillis - lastPublishedAtMillis < silenceFor(sameShape, unchanged, idle)) {
            return;
        }
        messageSender.sendStatus(new TranscodeActivityStatusData(nodeName, Instant.now(), passes, capacity, ended));
        lastPasses = passes;
        lastShape = shape;
        lastPublishedAtMillis = nowMillis;
    }

    /**
     * How long after the last one nothing needs to be published, in milliseconds. A change in
     * which passes run is published at once, progress alone at a slower beat. Idle, with the
     * empty transition (if any) already published, a node still says now and then that it is
     * there and has room: a node that started later never saw the transition, and the registry
     * forgets a node that stays silent.
     */
    private static long silenceFor(boolean sameShape, boolean unchanged, boolean idle) {
        if (!sameShape) return 0;
        if (!unchanged) return PROGRESS_MS;
        return idle ? IDLE_KEEPALIVE_MS : KEEPALIVE_MS;
    }

    private TranscodePass running(HlsTranscodeService.RunningPassView pass) {
        ActivitySubjects.Subject subject = subjectFor(pass.mediaFileId());
        return new TranscodePass(pass.mediaFileId(),
                subject == null ? null : subject.title(),
                qualityOf(pass.generationKey(), pass.mediaFileId()), pass.background(),
                Instant.ofEpochMilli(pass.startedAtMillis()),
                subject == null ? null : subject.context(),
                subject == null ? null : subject.contextType(),
                subject == null ? null : subject.contextId(),
                pass.startSegment(), pass.lastSegment() < 0 ? null : pass.lastSegment(), pass.segments());
    }

    /** A pass without its progress. */
    private static List<Object> identity(TranscodePass pass) {
        return List.of(pass.getMediaFileId(), pass.getQuality(), pass.getStartedAt(),
                pass.getStartSegment() == null ? 0 : pass.getStartSegment());
    }

    private EndedPass ended(HlsTranscodeService.EndedPassView pass) {
        ActivitySubjects.Subject subject = subjectFor(pass.mediaFileId());
        return new EndedPass(pass.mediaFileId(), subject == null ? null : subject.title(),
                qualityOf(pass.generationKey(), pass.mediaFileId()), pass.background(), pass.startSegment(),
                pass.firstSegment() < 0 ? null : pass.firstSegment(), pass.lastSegment() < 0 ? null : pass.lastSegment(),
                pass.segments(), Instant.ofEpochMilli(pass.startedAtMillis()), Instant.ofEpochMilli(pass.endedAtMillis()),
                pass.outcome().name(), pass.reason());
    }

    /** The pass's slice of the generation key: "{mediaFileId}_video_720p" -> "video_720p". */
    private static String qualityOf(String generationKey, String mediaFileId) {
        // A range pass (<rendition>@<startSegment>) reports as its rendition: the clients show a quality.
        String rendition = HlsTranscodeService.renditionOf(generationKey);
        return rendition.startsWith(mediaFileId + "_")
                ? rendition.substring(mediaFileId.length() + 1)
                : rendition;
    }

    private ActivitySubjects.Subject subjectFor(String mediaFileId) {
        synchronized (titleCache) {
            ActivitySubjects.Subject cached = titleCache.get(mediaFileId);
            if (cached != null) {
                return cached;
            }
        }
        // File name plus show/movie/album context; empty for non-UUID pass keys or a missing row.
        ActivitySubjects.Subject subject = mediaFileSubjects.describe(mediaFileId).orElse(null);
        if (subject != null) {
            synchronized (titleCache) {
                titleCache.put(mediaFileId, subject);
            }
        }
        return subject;
    }
}

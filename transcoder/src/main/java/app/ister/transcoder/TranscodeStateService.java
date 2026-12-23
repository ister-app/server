package app.ister.transcoder;

import app.ister.core.status.PlaybackSessionRegistry;
import app.ister.core.storage.ObjectStat;
import app.ister.core.storage.TmpStore;
import app.ister.core.storage.TmpStoreProvider;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.TreeSet;
import java.util.UUID;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Collectors;

/**
 * What this node has of one media file's HLS output: per rendition the segments that are there
 * against the ones its playlist promises, the markers that steer the passes, and the holes. It
 * reads the node's own tmp directory and, when there is one, the shared tmp store; it starts
 * nothing and writes nothing.
 */
@Service
@Slf4j
public class TranscodeStateService {

    /** How many holes of a rendition are listed; a rendition in use by a seeking viewer rarely has more. */
    static final int MAX_MISSING_RANGES = 20;

    private static final Pattern SEGMENT = Pattern.compile("^seg_((?:video|audio)_.+)_(\\d+)\\.ts$");
    private static final Pattern PLAYLIST = Pattern.compile("^stream_((?:video|audio)_.+)\\.m3u8$");
    private static final Pattern DONE = Pattern.compile("^done_seg_((?:video|audio)_.+)_$");

    private final HlsTranscodeService transcodeService;
    private final TmpStoreProvider tmpStoreProvider;
    private final PlaybackSessionRegistry playbackSessionRegistry;
    private final String tmpDir;
    private final String nodeName;

    public TranscodeStateService(HlsTranscodeService transcodeService, TmpStoreProvider tmpStoreProvider,
                                 PlaybackSessionRegistry playbackSessionRegistry,
                                 @Value("${app.ister.server.tmp-dir}") String tmpDir,
                                 @Value("${app.ister.server.name}") String nodeName) {
        this.transcodeService = transcodeService;
        this.tmpStoreProvider = tmpStoreProvider;
        this.playbackSessionRegistry = playbackSessionRegistry;
        this.tmpDir = tmpDir;
        this.nodeName = nodeName;
    }

    /** A stretch of segments that is not there, both ends included. */
    public record SegmentRange(int from, int to) {
    }

    /**
     * @param rendition          e.g. {@code video_720p} or {@code audio_1_192k}
     * @param seekable           the playlist carries the tag that lets a pass begin at any segment
     * @param done               the done marker is there: every segment the playlist lists exists
     * @param segmentsAdvertised how many segments the playlist lists; null without a local playlist
     * @param segmentsPresent    how many are in this node's tmp directory
     * @param segmentsShared     how many are in the shared tmp store; null without one
     * @param missing            the holes among the advertised segments on this node, the first
     *                           {@link #MAX_MISSING_RANGES}
     * @param activeStarts       the start segments of the passes that are queued or running here
     */
    public record RenditionState(String rendition, boolean seekable, boolean done, Integer segmentsAdvertised,
                                 int segmentsPresent, Integer segmentsShared, List<SegmentRange> missing,
                                 List<Integer> activeStarts) {
    }

    /**
     * @param localFiles     this node has a tmp directory for the file
     * @param sharedTmp      a shared tmp store is configured
     * @param masterPlaylist the master playlist is on this node
     * @param legacyTiming   why range passes were switched off for this file; null when they were not
     * @param viewers        playback sessions, on any node, that have the file open
     */
    public record FileState(String mediaFileId, String nodeName, boolean localFiles, boolean sharedTmp,
                            boolean masterPlaylist, String legacyTiming, int viewers, List<RenditionState> renditions) {
    }

    public FileState stateOf(UUID mediaFileId) {
        Path cacheDir = Paths.get(tmpDir, mediaFileId.toString());
        boolean local = Files.isDirectory(cacheDir);
        List<String> localNames = local ? names(cacheDir) : List.of();
        Optional<TmpStore> shared = tmpStoreProvider.shared();
        List<String> sharedNames = shared.map(store -> sharedNames(store, mediaFileId)).orElse(List.of());

        Set<String> renditions = new TreeSet<>();
        for (String name : localNames) {
            renditionOf(name).ifPresent(renditions::add);
        }
        for (String name : sharedNames) {
            renditionOf(name).ifPresent(renditions::add);
        }
        List<RenditionState> states = renditions.stream()
                .map(rendition -> rendition(mediaFileId, cacheDir, rendition, shared.isPresent(), sharedNames))
                .toList();
        return new FileState(mediaFileId.toString(), nodeName, local, shared.isPresent(),
                localNames.contains("master.m3u8"), legacyTiming(cacheDir),
                playbackSessionRegistry.viewersOf(mediaFileId).size(), states);
    }

    private RenditionState rendition(UUID mediaFileId, Path cacheDir, String rendition, boolean hasShared,
                                     List<String> sharedNames) {
        String prefix = "seg_" + rendition + "_";
        Set<Integer> present = transcodeService.existingSegments(cacheDir, prefix);
        int advertised = transcodeService.advertisedSegments(cacheDir, prefix);
        Integer sharedCount = hasShared
                ? (int) sharedNames.stream().map(SEGMENT::matcher)
                .filter(m -> m.matches() && m.group(1).equals(rendition)).count()
                : null;
        List<Integer> starts = transcodeService.activeStarts(mediaFileId + "_" + rendition).stream().sorted().toList();
        return new RenditionState(rendition, transcodeService.playlistAllowsSeek(cacheDir, prefix),
                transcodeService.hasDoneMarker(cacheDir, prefix), advertised < 0 ? null : advertised,
                present.size(), sharedCount, advertised < 0 ? List.of() : missing(present, advertised), starts);
    }

    /** The holes in {@code 0..advertised-1}, as ranges, the first {@link #MAX_MISSING_RANGES}. */
    static List<SegmentRange> missing(Set<Integer> present, int advertised) {
        List<SegmentRange> holes = new ArrayList<>();
        int from = -1;
        for (int i = 0; i < advertised && holes.size() < MAX_MISSING_RANGES; i++) {
            boolean there = present.contains(i);
            if (!there && from < 0) {
                from = i;
            } else if (there && from >= 0) {
                holes.add(new SegmentRange(from, i - 1));
                from = -1;
            }
        }
        if (from >= 0 && holes.size() < MAX_MISSING_RANGES) {
            holes.add(new SegmentRange(from, advertised - 1));
        }
        return holes;
    }

    private static Optional<String> renditionOf(String fileName) {
        for (Pattern pattern : List.of(SEGMENT, PLAYLIST, DONE)) {
            Matcher matcher = pattern.matcher(fileName);
            if (matcher.matches()) {
                return Optional.of(matcher.group(1));
            }
        }
        return Optional.empty();
    }

    private static List<String> names(Path cacheDir) {
        try (var files = Files.list(cacheDir)) {
            return files.filter(Files::isRegularFile).map(p -> p.getFileName().toString()).collect(Collectors.toList());
        } catch (IOException e) {
            // cleaned up underneath us: the same as not being there
            return List.of();
        }
    }

    private static List<String> sharedNames(TmpStore store, UUID mediaFileId) {
        try {
            return store.list(mediaFileId).stream().map(ObjectStat::key).toList();
        } catch (RuntimeException e) {
            // An unreachable store must not hide what this node itself has.
            log.warn("Could not list the shared tmp store for {}: {}", mediaFileId, e.toString());
            return List.of();
        }
    }

    private static String legacyTiming(Path cacheDir) {
        Path marker = cacheDir.resolve(HlsTranscodeService.LEGACY_TIMING_MARKER);
        try {
            return Files.exists(marker) ? Files.readString(marker).strip() : null;
        } catch (IOException _) {
            return "unknown";
        }
    }
}

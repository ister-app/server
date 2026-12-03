package app.ister.transcoder;

import app.ister.core.storage.TmpStore;
import app.ister.core.storage.TmpStoreProvider;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Optional;
import java.util.UUID;

/**
 * The request-side waits of HLS playback: polls the local tmp dir, and with a cluster-shared tmp
 * store ({@code app.ister.server.tmp-s3-connection}) reads through to it, for the playlists and
 * segments a pass on another node produces. Split out of {@link HlsService} so the loops that
 * hold an HTTP thread are in one place.
 */
@Component
@Slf4j
public class SharedTmpReadThrough {

    private final TmpStoreProvider tmpStoreProvider;
    private final HlsTranscodeService transcodeService;

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;


    public SharedTmpReadThrough(TmpStoreProvider tmpStoreProvider, HlsTranscodeService transcodeService) {
        this.tmpStoreProvider = tmpStoreProvider;
        this.transcodeService = transcodeService;
    }

    /**
     * Pulls a playlist/marker of the media file from the shared tmp store into the local tmp dir
     * when it is not there yet. Local first: the node that ran the pass never round-trips.
     */
    boolean syncFromShared(UUID mediaFileId, Path localFile) {
        if (Files.exists(localFile)) {
            return true;
        }
        Optional<TmpStore> shared = tmpStoreProvider.shared();
        if (shared.isEmpty()) {
            return false;
        }
        try {
            return shared.get().copyToLocal(mediaFileId, localFile.getFileName().toString(), localFile);
        } catch (IOException e) {
            log.debug("Could not read {} from the shared tmp store: {}", localFile.getFileName(), e.getMessage());
            return false;
        }
    }

    /**
     * Empties the shared copy of a media file's working directory. Called when a playlist that was
     * just synced from it turns out to be of an older generation: everything stored there is.
     */
    void retire(UUID mediaFileId) {
        tmpStoreProvider.shared().ifPresent(store -> {
            try {
                store.deleteAll(mediaFileId);
            } catch (IOException e) {
                log.warn("Could not clear the shared tmp copy of {}: {}", mediaFileId, e.toString());
            }
        });
    }

    /** A segment plus, when the pass finished elsewhere, its done marker, so the local fast path applies. */
    void syncSegmentFromShared(UUID mediaFileId, Path segmentFile, String segmentPrefix) {
        if (tmpStoreProvider.shared().isEmpty()) {
            return;
        }
        syncFromShared(mediaFileId, cacheDir(mediaFileId).resolve(HlsTranscodeService.DONE_MARKER_PREFIX + segmentPrefix));
        syncFromShared(mediaFileId, segmentFile);
    }


    String waitForMasterPlaylist(UUID mediaFileId, Path cacheFile, long timeoutMs) throws IOException {
        long deadline = System.currentTimeMillis() + timeoutMs;
        while (System.currentTimeMillis() < deadline) {
            syncFromShared(mediaFileId, cacheFile);
            if (Files.exists(cacheFile)) {
                String content = Files.readString(cacheFile);
                // Guard against reading the file between creation and the write completing
                if (!content.isBlank()) {
                    return content;
                }
            }
            try {
                Thread.sleep(200);
            } catch (InterruptedException _) {
                Thread.currentThread().interrupt();
                throw new IOException("Interrupted waiting for master playlist");
            }
        }
        throw new IOException("Timeout waiting for master playlist: " + cacheFile);
    }

    private Path cacheDir(UUID mediaFileId) {
        return Paths.get(tmpDir, mediaFileId.toString());
    }
}

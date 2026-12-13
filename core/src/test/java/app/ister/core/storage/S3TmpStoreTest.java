package app.ister.core.storage;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.io.IOException;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.time.Instant;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoMoreInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class S3TmpStoreTest {

    private static final UUID MEDIA_FILE = UUID.fromString("6f1e2d3c-0000-4000-8000-000000000001");
    private static final String DIR = "tmp/" + MEDIA_FILE + "/";

    @Mock
    private ObjectStore objectStore;

    private S3TmpStore store() {
        return new S3TmpStore(objectStore, "tmp");
    }

    private static ObjectStat object(String key, long size, Instant modified) {
        return new ObjectStat(key, size, modified, "etag-" + size, "video/mp2t");
    }

    @Test
    void aFileLivesUnderPrefixMediaFileIdFileName() {
        ObjectStat stat = object(DIR + "v0_00001.ts", 10, Instant.now());
        when(objectStore.stat(DIR + "v0_00001.ts")).thenReturn(Optional.of(stat));

        assertThat(store().stat(MEDIA_FILE, "v0_00001.ts")).contains(stat);
    }

    @Test
    void withoutAPrefixTheMediaFileIdIsTheTopLevel() {
        when(objectStore.stat(MEDIA_FILE + "/master.m3u8")).thenReturn(Optional.empty());

        assertThat(new S3TmpStore(objectStore, null).stat(MEDIA_FILE, "master.m3u8")).isEmpty();
        assertThat(new S3TmpStore(objectStore, "").stat(MEDIA_FILE, "master.m3u8")).isEmpty();

        verify(objectStore, times(2)).stat(MEDIA_FILE + "/master.m3u8");
    }

    @Test
    void copyToLocalDownloadsTheObject() throws IOException {
        Path target = Path.of("/tmp/ister/v0_00001.ts");

        assertThat(store().copyToLocal(MEDIA_FILE, "v0_00001.ts", target)).isTrue();

        verify(objectStore).copyToLocal(DIR + "v0_00001.ts", target);
    }

    @Test
    void copyToLocalOfASegmentThatIsNotPublishedYetIsFalseNotAnError() throws IOException {
        Path target = Path.of("/tmp/ister/v0_00002.ts");
        doThrow(new NoSuchFileException(DIR + "v0_00002.ts")).when(objectStore).copyToLocal(DIR + "v0_00002.ts", target);

        assertThat(store().copyToLocal(MEDIA_FILE, "v0_00002.ts", target)).isFalse();
    }

    @Test
    void copyToLocalPassesARealFailureOn() throws IOException {
        Path target = Path.of("/tmp/ister/v0_00002.ts");
        doThrow(new IOException("bucket unreachable")).when(objectStore).copyToLocal(DIR + "v0_00002.ts", target);

        assertThatThrownBy(() -> store().copyToLocal(MEDIA_FILE, "v0_00002.ts", target))
                .isInstanceOf(IOException.class).hasMessage("bucket unreachable");
    }

    @Test
    void publishedFilesGetTheContentTypeAPlayerExpects() throws IOException {
        Path playlist = Path.of("/tmp/ister/x/v0.m3u8");
        Path segment = Path.of("/tmp/ister/x/v0_00001.ts");
        Path marker = Path.of("/tmp/ister/x/done_v0");
        Path sprite = Path.of("/tmp/ister/x/bsub_3.json");

        S3TmpStore store = store();
        store.put(MEDIA_FILE, playlist);
        store.put(MEDIA_FILE, segment);
        store.put(MEDIA_FILE, marker);
        store.put(MEDIA_FILE, sprite);

        verify(objectStore).put(DIR + "v0.m3u8", playlist, "application/vnd.apple.mpegurl");
        verify(objectStore).put(DIR + "v0_00001.ts", segment, "video/mp2t");
        verify(objectStore).put(DIR + "done_v0", marker, null);
        verify(objectStore).put(DIR + "bsub_3.json", sprite, null);
    }

    @Test
    void listNamesTheFilesRelativeToTheMediaFile() {
        Instant modified = Instant.parse("2026-12-01T10:00:00Z");
        when(objectStore.listShallow(DIR)).thenReturn(new ObjectStore.Listing(
                List.of(object(DIR + "master.m3u8", 100, modified), object(DIR + "v0_00001.ts", 2_000, modified)),
                List.of(DIR + ".pass-1")));

        List<ObjectStat> files = store().list(MEDIA_FILE);

        assertThat(files).extracting(ObjectStat::key).containsExactly("master.m3u8", "v0_00001.ts");
        assertThat(files.get(1)).isEqualTo(new ObjectStat("v0_00001.ts", 2_000, modified, "etag-2000", "video/mp2t"));
    }

    @Test
    void mediaFileIdsAreTheChildPrefixesThatAreUuids() {
        UUID other = UUID.randomUUID();
        when(objectStore.listShallow("tmp/")).thenReturn(new ObjectStore.Listing(
                List.of(object("tmp/stray-file", 1, Instant.now())),
                List.of("tmp/" + MEDIA_FILE, "tmp/lost+found", "tmp/" + other)));

        assertThat(store().mediaFileIds()).containsExactly(MEDIA_FILE, other);
    }

    @Test
    void mediaFileIdsWithoutAPrefixListTheBucketRoot() {
        when(objectStore.listShallow("")).thenReturn(new ObjectStore.Listing(List.of(), List.of(MEDIA_FILE.toString())));

        assertThat(new S3TmpStore(objectStore, null).mediaFileIds()).containsExactly(MEDIA_FILE);
    }

    @Test
    void lastActivityIsTheNewestModificationTime() {
        Instant older = Instant.parse("2026-12-01T10:00:00Z");
        Instant newest = Instant.parse("2026-12-01T10:05:00Z");
        when(objectStore.listShallow(DIR)).thenReturn(new ObjectStore.Listing(
                List.of(object(DIR + "a.ts", 1, older), object(DIR + "b.ts", 2, newest), object(DIR + "c.ts", 3, null)),
                List.of()));

        assertThat(store().lastActivity(MEDIA_FILE)).contains(newest);
    }

    @Test
    void aMediaFileWithNothingPublishedHasNoLastActivity() {
        when(objectStore.listShallow(DIR)).thenReturn(new ObjectStore.Listing(List.of(), List.of()));

        assertThat(store().lastActivity(MEDIA_FILE)).isEmpty();
    }

    @Test
    void deleteAllRemovesEveryPublishedFileOfTheMediaFileAndNothingElse() throws IOException {
        when(objectStore.listShallow(DIR)).thenReturn(new ObjectStore.Listing(
                List.of(object(DIR + "master.m3u8", 100, Instant.now()), object(DIR + "v0_00001.ts", 2_000, Instant.now())),
                List.of()));

        store().deleteAll(MEDIA_FILE);

        verify(objectStore).listShallow(DIR);
        verify(objectStore).delete(DIR + "master.m3u8");
        verify(objectStore).delete(DIR + "v0_00001.ts");
        verifyNoMoreInteractions(objectStore);
    }
}

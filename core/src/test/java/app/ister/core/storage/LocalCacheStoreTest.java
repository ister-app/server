package app.ister.core.storage;

import app.ister.core.entity.DirectoryEntity;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.stream.Stream;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;

class LocalCacheStoreTest {

    @TempDir
    Path tmp;

    private Path root;
    private DirectoryEntity directory;
    private LocalCacheStore store;

    @BeforeEach
    void setUp() {
        // not created up front: the first write makes it
        root = tmp.resolve("cache");
        directory = DirectoryEntity.builder().name("node-cache-directory").path(root.toString()).build();
        store = new LocalCacheStore(directory);
    }

    private List<Path> filesUnderRoot() throws IOException {
        try (Stream<Path> walk = Files.walk(root)) {
            return walk.filter(Files::isRegularFile).toList();
        }
    }

    @Test
    void theStoredPathIsTheDirectoryPathPlusTheKey() {
        assertThat(store.directory()).isSameAs(directory);
        assertThat(store.pathFor("photos/ab/abc.jpg")).isEqualTo(root + "/photos/ab/abc.jpg");
    }

    @Test
    void writingAFileMovesItIntoTheCache() throws IOException {
        Path source = Files.writeString(tmp.resolve("finished.jpg"), "jpeg");

        String stored = store.write("photos/ab/abc.jpg", source, "image/jpeg");

        assertThat(stored).isEqualTo(store.pathFor("photos/ab/abc.jpg"));
        assertThat(Path.of(stored)).hasContent("jpeg");
        // the source is consumed
        assertThat(source).doesNotExist();
    }

    @Test
    void writingAFileReplacesWhatWasThere() throws IOException {
        store.write("cover.jpg", Files.writeString(tmp.resolve("old.jpg"), "old"), "image/jpeg");

        String stored = store.write("cover.jpg", Files.writeString(tmp.resolve("new.jpg"), "new"), "image/jpeg");

        assertThat(Path.of(stored)).hasContent("new");
        assertThat(filesUnderRoot()).containsExactly(Path.of(stored));
    }

    @Test
    void writingAStreamLeavesOnlyTheFinishedFile() throws IOException {
        String stored = store.write("subs/1/en.srt", new ByteArrayInputStream("1\nhello".getBytes(StandardCharsets.UTF_8)),
                7, "application/x-subrip");

        assertThat(stored).isEqualTo(root + "/subs/1/en.srt");
        assertThat(Path.of(stored)).hasContent("1\nhello");
        // no ".part-" temp file next to it
        assertThat(filesUnderRoot()).containsExactly(Path.of(stored));
    }

    @Test
    void writingAStreamReplacesWhatWasThere() throws IOException {
        store.write("a.txt", "first".getBytes(StandardCharsets.UTF_8), "text/plain");

        String stored = store.write("a.txt", "second".getBytes(StandardCharsets.UTF_8), "text/plain");

        assertThat(Path.of(stored)).hasContent("second");
        assertThat(filesUnderRoot()).hasSize(1);
    }

    @Test
    void aStreamThatBreaksOffLeavesNothingBehind() {
        InputStream broken = new InputStream() {
            private int served;

            @Override
            public int read() throws IOException {
                if (served++ < 3) {
                    return 'x';
                }
                throw new IOException("connection reset");
            }
        };

        assertThatThrownBy(() -> store.write("podcasts/episode.mp3", broken, 100, "audio/mpeg"))
                .isInstanceOf(IOException.class).hasMessage("connection reset");

        assertThat(store.exists(store.pathFor("podcasts/episode.mp3"))).isFalse();
        assertThat(root.resolve("podcasts")).isEmptyDirectory();
    }

    @Test
    void existsAndStatOnlySeeRegularFiles() throws IOException {
        String stored = store.write("a/b.txt", "12345".getBytes(StandardCharsets.UTF_8), "text/plain");

        assertThat(store.exists(stored)).isTrue();
        assertThat(store.stat(stored)).hasValueSatisfying(stat -> {
            assertThat(stat.key()).isEqualTo(stored);
            assertThat(stat.size()).isEqualTo(5);
            assertThat(stat.lastModified()).isNotNull();
            assertThat(stat.etag()).isNull();
        });
        // a folder is not a cache entry, and neither is a path that is not there
        assertThat(store.exists(root.resolve("a").toString())).isFalse();
        assertThat(store.stat(root.resolve("a").toString())).isEmpty();
        assertThat(store.exists(root.resolve("a/missing.txt").toString())).isFalse();
        assertThat(store.stat(root.resolve("a/missing.txt").toString())).isEmpty();
    }

    @Test
    void deleteTellsWhetherSomethingWasThere() throws IOException {
        String stored = store.write("a.txt", "x".getBytes(StandardCharsets.UTF_8), "text/plain");

        assertThat(store.delete(stored)).isTrue();
        assertThat(store.delete(stored)).isFalse();
        assertThat(store.exists(stored)).isFalse();
    }

    @Test
    void listWalksTheWholeCacheWithStoredPathsAsKeys() throws IOException {
        String cover = store.write("covers/1.jpg", "abc".getBytes(StandardCharsets.UTF_8), "image/jpeg");
        String preview = store.write("photos/ab/abc.jpg", "abcdef".getBytes(StandardCharsets.UTF_8), "image/jpeg");

        try (Stream<ObjectStat> list = store.list()) {
            assertThat(list).extracting(ObjectStat::key, ObjectStat::size)
                    .containsExactlyInAnyOrder(
                            org.assertj.core.groups.Tuple.tuple(cover, 3L),
                            org.assertj.core.groups.Tuple.tuple(preview, 6L));
        }
    }

    @Test
    void listOfACacheDirectoryThatDoesNotExistYetIsEmpty() throws IOException {
        try (Stream<ObjectStat> list = store.list()) {
            assertThat(list).isEmpty();
        }
    }
}

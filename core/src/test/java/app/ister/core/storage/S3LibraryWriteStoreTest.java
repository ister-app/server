package app.ister.core.storage;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.enums.StorageKind;
import app.ister.core.storage.LibraryWriteStore.Staged;
import app.ister.core.storage.ObjectStore.UploadedPart;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.FileAlreadyExistsException;
import java.time.Instant;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.ArgumentMatchers.isNull;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class S3LibraryWriteStoreTest {

    private static final String TARGET = "s3://media/shows/Show (2019)/Season 01/s01e01.mkv";
    private static final String KEY = "shows/Show (2019)/Season 01/s01e01.mkv";
    private static final List<UploadedPart> PARTS = List.of(new UploadedPart(1, "etag-1"), new UploadedPart(2, "etag-2"));

    @Mock
    private ObjectStore objectStore;

    private DirectoryEntity directory;
    private S3LibraryWriteStore store;
    private final UUID sessionId = UUID.randomUUID();
    private final UUID fileId = UUID.randomUUID();

    @BeforeEach
    void setUp() {
        directory = DirectoryEntity.builder().name("shows-s3").path("s3://media/shows").storageKind(StorageKind.S3).build();
        store = new S3LibraryWriteStore(directory, objectStore);
    }

    private Staged staged(String uploadId) {
        return new Staged(sessionId, fileId, TARGET, uploadId);
    }

    private static Optional<ObjectStat> objectOf(long size) {
        return Optional.of(new ObjectStat(KEY, size, Instant.now(), "etag", null));
    }

    @Test
    void aTargetExistsWhenItsKeyDoes() {
        when(objectStore.stat(KEY)).thenReturn(objectOf(10), Optional.empty());

        assertThat(store.exists(TARGET)).isTrue();
        assertThat(store.exists(TARGET)).isFalse();
        assertThat(store.directory()).isSameAs(directory);
    }

    @Test
    void beginStartsOneMultipartUploadForTheFile() throws IOException {
        when(objectStore.createMultipartUpload(KEY, null)).thenReturn("upload-1");

        assertThat(store.begin(sessionId, fileId, TARGET, 1_000)).isEqualTo(staged("upload-1"));
    }

    @Test
    void anEmptyFileGetsNoMultipartUpload() throws IOException {
        // S3 refuses to complete an upload without parts
        assertThat(store.begin(sessionId, fileId, TARGET, 0)).isEqualTo(staged(null));

        verifyNoInteractions(objectStore);
    }

    @Test
    void aChunkIsOnePartAndItsETagIsHandedBack() throws IOException {
        InputStream body = new ByteArrayInputStream(new byte[8]);
        when(objectStore.uploadPart(KEY, "upload-1", 3, body, 8)).thenReturn("etag-3");

        // the offset plays no part: S3 knows parts by number
        assertThat(store.writeChunk(staged("upload-1"), 16, 3, body, 8)).isEqualTo("etag-3");
    }

    @Test
    void aChunkForAFileWithoutMultipartUploadIsRefused() {
        assertThatThrownBy(() -> store.writeChunk(staged(null), 0, 1, InputStream.nullInputStream(), 1))
                .isInstanceOf(IOException.class).hasMessageContaining(TARGET);

        verifyNoInteractions(objectStore);
    }

    @Test
    void completeAssemblesThePartsAndChecksTheSize() throws IOException {
        when(objectStore.stat(KEY)).thenReturn(Optional.empty(), objectOf(1_000));

        store.complete(staged("upload-1"), PARTS, 1_000, false);

        verify(objectStore).completeMultipartUpload(KEY, "upload-1", PARTS);
        verify(objectStore, never()).delete(any());
    }

    @Test
    void completeRefusesToReplaceAnExistingObjectUnlessAskedTo() throws IOException {
        when(objectStore.stat(KEY)).thenReturn(objectOf(555));

        assertThatThrownBy(() -> store.complete(staged("upload-1"), PARTS, 1_000, false))
                .isInstanceOf(FileAlreadyExistsException.class).hasMessage(TARGET);

        verify(objectStore, never()).completeMultipartUpload(any(), any(), any());
        verify(objectStore, never()).delete(any());
    }

    @Test
    void completeWithOverwriteReplacesTheObject() throws IOException {
        when(objectStore.stat(KEY)).thenReturn(objectOf(1_000));

        store.complete(staged("upload-1"), PARTS, 1_000, true);

        verify(objectStore).completeMultipartUpload(KEY, "upload-1", PARTS);
    }

    @Test
    void completeOfAnEmptyFilePutsAZeroByteObject() throws IOException {
        when(objectStore.stat(KEY)).thenReturn(Optional.empty());

        store.complete(staged(null), List.of(), 0, false);

        ArgumentCaptor<InputStream> body = ArgumentCaptor.forClass(InputStream.class);
        verify(objectStore).put(eq(KEY), body.capture(), eq(0L), isNull());
        assertThat(body.getValue().read()).isEqualTo(-1);
        verify(objectStore, never()).completeMultipartUpload(any(), any(), any());
    }

    @Test
    void anObjectOfTheWrongSizeIsRemovedAgain() throws IOException {
        when(objectStore.stat(KEY)).thenReturn(Optional.empty(), objectOf(900));

        assertThatThrownBy(() -> store.complete(staged("upload-1"), PARTS, 1_000, false))
                .isInstanceOf(IOException.class)
                .hasMessage("Assembled 900 bytes for " + TARGET + ", expected 1000");

        verify(objectStore).delete(KEY);
    }

    @Test
    void aRetriedCompleteFindsTheWorkDone() throws IOException {
        // The first attempt completed the upload, the caller's commit failed, the upload id is gone.
        doThrow(new IOException("NoSuchUpload")).when(objectStore).completeMultipartUpload(KEY, "upload-1", PARTS);
        when(objectStore.stat(KEY)).thenReturn(objectOf(1_000));

        store.complete(staged("upload-1"), PARTS, 1_000, true);

        verify(objectStore, never()).delete(any());
    }

    @Test
    void aFailedCompleteThatLeftNoObjectFails() throws IOException {
        doThrow(new IOException("NoSuchUpload")).when(objectStore).completeMultipartUpload(KEY, "upload-1", PARTS);
        when(objectStore.stat(KEY)).thenReturn(Optional.empty());

        assertThatThrownBy(() -> store.complete(staged("upload-1"), PARTS, 1_000, false))
                .isInstanceOf(IOException.class).hasMessage("NoSuchUpload");

        verify(objectStore, never()).delete(any());
    }

    @Test
    void aFailedCompleteOverAnObjectOfAnotherSizeFailsAndKeepsThatObject() throws IOException {
        // overwrite: the old version is still there, and it is not ours to delete
        doThrow(new IOException("EntityTooSmall")).when(objectStore).completeMultipartUpload(KEY, "upload-1", PARTS);
        when(objectStore.stat(KEY)).thenReturn(objectOf(555));

        assertThatThrownBy(() -> store.complete(staged("upload-1"), PARTS, 1_000, true))
                .isInstanceOf(IOException.class).hasMessage("EntityTooSmall");

        verify(objectStore, never()).delete(any());
    }

    @Test
    void abortDiscardsTheMultipartUpload() throws IOException {
        store.abort(staged("upload-1"));

        verify(objectStore).abortMultipartUpload(KEY, "upload-1");
    }

    @Test
    void abortOfAFileWithoutUploadAndOfASessionTouchNothing() throws IOException {
        store.abort(staged(null));
        store.abortSession(sessionId);

        verifyNoInteractions(objectStore);
    }

    @Test
    void aBucketHasNoStagingToMeasureNoSpaceLimitAndCountsAsWritable() throws IOException {
        assertThat(store.stagedBytes(staged("upload-1"))).isEmpty();
        assertThat(store.usableSpace()).isEmpty();
        assertThat(store.writable()).isTrue();
        // the default: nothing to check up front, so no folder can be "not writable"
        store.requireWritable(List.of(TARGET));

        verifyNoInteractions(objectStore);
    }
}

package app.ister.disk.scanner;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.util.ArrayList;
import java.util.List;

import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class ScannedCacheTest {
    ScannedCache subject;
    @Mock
    private ImageRepository imageRepository;
    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private OtherPathFileRepository otherPathFileRepository;

    @Test
    void happyFlow() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();

        ImageEntity imageEntity = ImageEntity.builder().path("/path").build();
        when(imageRepository.findByDirectoryEntity(directoryEntity)).thenReturn(new ArrayList<>(List.of(imageEntity)));
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path("/path2").build();
        when(mediaFileRepository.findByDirectoryEntity(directoryEntity)).thenReturn(new ArrayList<>(List.of(mediaFileEntity)));
        OtherPathFileEntity otherPathFileEntity = OtherPathFileEntity.builder().path("/path3").build();
        when(otherPathFileRepository.findByDirectoryEntity(directoryEntity)).thenReturn(new ArrayList<>(List.of(otherPathFileEntity)));

        subject = new ScannedCache(directoryEntity, imageRepository, mediaFileRepository, otherPathFileRepository);
        subject.foundPath("/path");
        subject.foundPath("/path3");
        subject.removeNotScannedFilesFromDatabase();

        verify(imageRepository).deleteAll(List.of());
        verify(mediaFileRepository).deleteAll(List.of(mediaFileEntity));
        verify(otherPathFileRepository).deleteAll(List.of());
    }

    @Test
    void aPhotoIsKnownOnlyOnceItWasFullyRead() {
        DirectoryEntity directoryEntity = DirectoryEntity.builder().build();
        when(imageRepository.findByDirectoryEntity(directoryEntity)).thenReturn(List.of());
        MediaFileEntity videoRow = MediaFileEntity.builder().path("/p/clip.mov").build();
        when(mediaFileRepository.findByDirectoryEntity(directoryEntity)).thenReturn(List.of(videoRow));
        when(otherPathFileRepository.findByDirectoryEntity(directoryEntity)).thenReturn(List.of());
        var photoAssetRepository = mock(app.ister.core.repository.PhotoAssetRepository.class);
        when(photoAssetRepository.findPathsByDirectoryEntityId(null))
                .thenReturn(List.of("/p/read.jpg", "/p/unread.jpg", "/p/clip.mov", "/p/gone.jpg"));
        when(photoAssetRepository.findUnprocessedPathsByDirectoryEntityId(null)).thenReturn(List.of("/p/unread.jpg"));

        subject = new ScannedCache(directoryEntity, imageRepository, mediaFileRepository, otherPathFileRepository,
                photoAssetRepository);

        org.junit.jupiter.api.Assertions.assertTrue(subject.foundPhotoPath("/p/read.jpg"), "nothing left to do");
        org.junit.jupiter.api.Assertions.assertFalse(subject.foundPhotoPath("/p/unread.jpg"), "offered to the scanner again");
        org.junit.jupiter.api.Assertions.assertFalse(subject.foundPhotoPath("/p/new.jpg"), "never seen before");
        // A video is a photo asset AND a media file row: both are struck off, neither is swept.
        org.junit.jupiter.api.Assertions.assertTrue(subject.foundPhotoPath("/p/clip.mov"));
        subject.removeNotScannedFilesFromDatabase();

        verify(mediaFileRepository).deleteAll(List.of());
        verify(photoAssetRepository).deleteByDirectoryEntityIdAndPathIn(null, List.of("/p/gone.jpg"));
    }
}

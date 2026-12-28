package app.ister.disk.events.imagefound;

import app.ister.core.EventHandlingException;
import app.ister.core.entity.ImageEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.ImageType;
import app.ister.core.eventdata.ImageFoundData;
import app.ister.core.repository.ImageRepository;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Optional;
import java.util.UUID;

import org.mockito.ArgumentCaptor;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class HandleImageFoundTest {

    @Mock
    private app.ister.core.repository.DirectoryRepository directoryRepository;
    @org.mockito.Spy
    private app.ister.core.storage.FileAccess fileAccess = new app.ister.core.storage.FileAccess(
            mock(app.ister.core.storage.ObjectStoreRegistry.class));

    @Mock
    private app.ister.core.service.MessageSender messageSender;

    @InjectMocks
    private HandleImageFound subject;

    @Mock
    private ImageRepository imageRepository;

    @TempDir
    Path tempDir;

    @org.junit.jupiter.api.BeforeEach
    void s3TestSetup() {
        lenient().when(directoryRepository.findById(any()))
                .thenReturn(java.util.Optional.of(app.ister.core.entity.DirectoryEntity.builder().name("local").path("/").build()));
    }

    @Test
    void handles() {
        assertEquals(EventType.IMAGE_FOUND, subject.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        ImageFoundData data = ImageFoundData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .build();
        assertThrows(IllegalArgumentException.class, () -> subject.listener(data));
    }

    @Test
    void handleSavesNewImageEntity() throws IOException {
        Path imageFile = tempDir.resolve("test.png");
        BufferedImage img = new BufferedImage(10, 10, BufferedImage.TYPE_INT_RGB);
        ImageIO.write(img, "png", imageFile.toFile());

        UUID directoryId = UUID.randomUUID();
        ImageFoundData data = ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .path(imageFile.toString())
                .directoryEntityId(directoryId)
                .imageType(ImageType.BACKGROUND)
                .build();

        when(imageRepository.findByDirectoryEntityIdAndPath(directoryId, imageFile.toString()))
                .thenReturn(Optional.empty());

        subject.handle(data);

        verify(imageRepository).save(any(ImageEntity.class));
        ArgumentCaptor<app.ister.core.eventdata.UpdateImagesRequestedData> request =
                ArgumentCaptor.forClass(app.ister.core.eventdata.UpdateImagesRequestedData.class);
        verify(messageSender).sendUpdateImagesRequested(request.capture(), org.mockito.ArgumentMatchers.eq("local"));
        assertEquals(EventType.UPDATE_IMAGES_REQUESTED, request.getValue().getEventType());
        assertEquals("local", request.getValue().getDirectoryName());
    }

    @Test
    void handleAsksForTheBlurHashOfAnExistingImageThatHasNone() throws IOException {
        Path imageFile = tempDir.resolve("test.png");
        ImageIO.write(new BufferedImage(10, 10, BufferedImage.TYPE_INT_RGB), "png", imageFile.toFile());
        UUID directoryId = UUID.randomUUID();
        UUID existingId = UUID.randomUUID();
        when(imageRepository.findByDirectoryEntityIdAndPath(directoryId, imageFile.toString()))
                .thenReturn(Optional.of(ImageEntity.builder().id(existingId).build()));

        subject.handle(ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .path(imageFile.toString())
                .directoryEntityId(directoryId)
                .imageType(ImageType.COVER)
                .build());

        ArgumentCaptor<app.ister.core.eventdata.UpdateImagesRequestedData> request =
                ArgumentCaptor.forClass(app.ister.core.eventdata.UpdateImagesRequestedData.class);
        verify(messageSender).sendUpdateImagesRequested(request.capture(), any());
        assertEquals(existingId, request.getValue().getImageId());
    }

    @Test
    void handleUpdatesExistingImageEntity() throws IOException {
        Path imageFile = tempDir.resolve("test.png");
        BufferedImage img = new BufferedImage(10, 10, BufferedImage.TYPE_INT_RGB);
        ImageIO.write(img, "png", imageFile.toFile());

        UUID directoryId = UUID.randomUUID();
        UUID existingId = UUID.randomUUID();
        ImageEntity existing = ImageEntity.builder().id(existingId).blurHash("LEHV6nWB2yk8").build();
        ImageFoundData data = ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .path(imageFile.toString())
                .directoryEntityId(directoryId)
                .imageType(ImageType.COVER)
                .build();

        when(imageRepository.findByDirectoryEntityIdAndPath(directoryId, imageFile.toString()))
                .thenReturn(Optional.of(existing));

        subject.handle(data);

        verify(imageRepository).save(any(ImageEntity.class));
        verify(messageSender, never()).sendUpdateImagesRequested(any(), any());
    }

    @Test
    void handleSavesImageEntityWithoutBlurHashWhenImageUnreadable() throws IOException {
        // File exists but is not a decodable image: the row must still be created (with a null
        // blur-hash) so the image shows up, instead of dead-lettering the message.
        Path imageFile = tempDir.resolve("broken.jpg");
        Files.writeString(imageFile, "this is not a valid image");

        UUID directoryId = UUID.randomUUID();
        ImageFoundData data = ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .path(imageFile.toString())
                .directoryEntityId(directoryId)
                .imageType(ImageType.COVER)
                .build();

        when(imageRepository.findByDirectoryEntityIdAndPath(directoryId, imageFile.toString()))
                .thenReturn(Optional.empty());

        subject.handle(data);

        ArgumentCaptor<ImageEntity> captor = ArgumentCaptor.forClass(ImageEntity.class);
        verify(imageRepository).save(captor.capture());
        assertNull(captor.getValue().getBlurHash());
    }

    @Test
    void handleThrowsWhenFileDoesNotExist() {
        ImageFoundData data = ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .path("/nonexistent/path/image.jpg")
                .directoryEntityId(UUID.randomUUID())
                .build();

        assertThrows(EventHandlingException.class, () -> subject.handle(data));

        verify(imageRepository, never()).save(any());
    }
}

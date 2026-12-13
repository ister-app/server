package app.ister.api.controller;

import app.ister.api.dto.Device;
import app.ister.api.dto.DeviceCommand;
import app.ister.core.entity.DeviceEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.DeviceCommandType;
import app.ister.core.enums.DevicePlatform;
import app.ister.core.eventdata.DeviceCommandData;
import app.ister.core.service.DeviceService;
import app.ister.core.service.UserService;
import app.ister.core.status.DeviceCommandService;
import app.ister.core.status.DevicePresenceRegistry;
import app.ister.core.status.PlaybackSessionRegistry;
import app.ister.core.status.ServerStatusBroadcaster;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;
import reactor.core.publisher.Flux;
import reactor.test.StepVerifier;

import java.time.Duration;
import java.time.Instant;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

/**
 * Direct tests of the paths {@link DeviceControllerGraphQlTest} leaves out: successful
 * rename/remove/ping, the plain-command publish and the {@code deviceCommands} subscription.
 */
@ExtendWith(MockitoExtension.class)
class DeviceControllerTest {

    @InjectMocks
    private DeviceController subject;

    @Mock
    private DeviceService deviceService;
    @Mock
    private DeviceCommandService deviceCommandService;
    @Mock
    private DevicePresenceRegistry devicePresenceRegistry;
    @Mock
    private PlaybackSessionRegistry playbackSessionRegistry;
    @Mock
    private ServerStatusBroadcaster broadcaster;
    @Mock
    private UserService userService;
    @Mock
    private Authentication authentication;

    private final UUID userId = UUID.randomUUID();
    private final UUID deviceId = UUID.randomUUID();

    @BeforeEach
    void setUp() {
        UserEntity user = UserEntity.builder().name("Anna").build();
        user.setId(userId);
        lenient().when(userService.getOrCreateUser(authentication)).thenReturn(user);
    }

    private DeviceEntity entity(String name) {
        return DeviceEntity.builder().deviceId(deviceId).name(name).platform(DevicePlatform.LINUX)
                .lastSeenAt(Instant.parse("2026-08-04T10:00:00Z"))
                .dateCreated(Instant.parse("2026-08-01T10:00:00Z")).build();
    }

    private static DeviceController.DeviceCommandArguments command(UUID deviceId, DeviceCommandType type,
                                                                   UUID playQueueId, Double position) {
        return new DeviceController.DeviceCommandArguments(deviceId, type, null, null, null, playQueueId, position, null);
    }

    @Test
    void renameOfAnOwnDeviceReturnsItWithItsCurrentPresence() {
        when(deviceService.rename(authentication, deviceId, "Living room")).thenReturn(Optional.of(entity("Living room")));
        when(devicePresenceRegistry.isOnline(userId, deviceId)).thenReturn(true);

        Device device = subject.renameDevice(deviceId, "Living room", authentication);

        assertEquals(new Device(deviceId, "Living room", DevicePlatform.LINUX, true,
                "2026-08-04T10:00:00Z", "2026-08-01T10:00:00Z"), device);
    }

    @Test
    void renameOfAnUnknownDeviceIsNullAndAsksNoPresence() {
        when(deviceService.rename(authentication, deviceId, "x")).thenReturn(Optional.empty());

        assertNull(subject.renameDevice(deviceId, "x", authentication));

        verifyNoInteractions(devicePresenceRegistry);
    }

    @Test
    void removeDeviceReturnsWhatTheServiceDid() {
        UUID other = UUID.randomUUID();
        when(deviceService.remove(authentication, deviceId)).thenReturn(true);
        when(deviceService.remove(authentication, other)).thenReturn(false);

        assertTrue(subject.removeDevice(deviceId, authentication));
        assertFalse(subject.removeDevice(other, authentication));
    }

    @Test
    void pingOfAnOwnDevicePublishesPresence() {
        when(deviceService.ping(authentication, deviceId)).thenReturn(true);

        assertTrue(subject.pingDevice(deviceId, authentication));

        verify(deviceCommandService).publishPresence(userId, deviceId);
    }

    @Test
    void pingOfAnUnknownDevicePublishesNothing() {
        when(deviceService.ping(authentication, deviceId)).thenReturn(false);

        assertFalse(subject.pingDevice(deviceId, authentication));

        verify(deviceCommandService, never()).publishPresence(any(), any());
    }

    @Test
    void aCommandWithoutQueueNeedsNoLiveSessionAndIsPublishedWithoutPosition() {
        when(deviceService.findOwned(userId, deviceId)).thenReturn(Optional.of(entity("TV")));
        when(devicePresenceRegistry.isOnline(userId, deviceId)).thenReturn(true);

        assertTrue(subject.sendDeviceCommand(command(deviceId, DeviceCommandType.PLAY_MEDIA, null, null), authentication));

        ArgumentCaptor<DeviceCommandData> published = ArgumentCaptor.forClass(DeviceCommandData.class);
        verify(deviceCommandService).publish(published.capture());
        assertEquals(userId, published.getValue().getOwnerUserId());
        assertEquals(deviceId, published.getValue().getDeviceId());
        assertEquals(DeviceCommandType.PLAY_MEDIA, published.getValue().getCommand());
        assertNull(published.getValue().getPositionInMilliseconds());
        verifyNoInteractions(playbackSessionRegistry);
    }

    @Test
    void aFractionalPositionIsTruncatedToWholeMilliseconds() {
        when(deviceService.findOwned(userId, deviceId)).thenReturn(Optional.of(entity("TV")));
        when(devicePresenceRegistry.isOnline(userId, deviceId)).thenReturn(true);

        subject.sendDeviceCommand(command(deviceId, DeviceCommandType.PLAY_MEDIA, null, 1234.9), authentication);

        ArgumentCaptor<DeviceCommandData> published = ArgumentCaptor.forClass(DeviceCommandData.class);
        verify(deviceCommandService).publish(published.capture());
        assertEquals(1234L, published.getValue().getPositionInMilliseconds());
    }

    @Test
    void startFollowWithoutAQueueIdIsRefused() {
        when(deviceService.findOwned(userId, deviceId)).thenReturn(Optional.of(entity("TV")));
        when(devicePresenceRegistry.isOnline(userId, deviceId)).thenReturn(true);

        assertFalse(subject.sendDeviceCommand(command(deviceId, DeviceCommandType.START_FOLLOW, null, null), authentication));

        verify(deviceCommandService, never()).publish(any());
    }

    @Test
    void theSubscriptionOnlyDeliversCommandsForTheCallersOwnDevice() {
        UUID otherUser = UUID.randomUUID();
        UUID otherDevice = UUID.randomUUID();
        Instant now = Instant.parse("2026-08-04T10:00:00Z");
        when(deviceService.findOwned(userId, deviceId)).thenReturn(Optional.of(entity("TV")));
        when(broadcaster.deviceCommandFlux()).thenReturn(Flux.just(
                // Same device id under another owner: device ids are not globally unique.
                DeviceCommandData.builder().ownerUserId(otherUser).deviceId(deviceId)
                        .command(DeviceCommandType.PLAY_MEDIA).timestamp(now).build(),
                DeviceCommandData.builder().ownerUserId(userId).deviceId(otherDevice)
                        .command(DeviceCommandType.PLAY_MEDIA).timestamp(now).build(),
                DeviceCommandData.builder().ownerUserId(userId).deviceId(deviceId)
                        .command(DeviceCommandType.TAKEOVER_QUEUE).positionInMilliseconds(5000L).timestamp(now).build()));

        StepVerifier.create(subject.deviceCommands(deviceId, authentication))
                .expectNext(new DeviceCommand(deviceId, DeviceCommandType.TAKEOVER_QUEUE, null, null, null, null,
                        5000.0, null, "2026-08-04T10:00:00Z"))
                .expectComplete()
                .verify(Duration.ofSeconds(10));
    }

    @Test
    void subscribingToADeviceTheCallerDoesNotOwnFailsWithoutTouchingTheBroadcaster() {
        when(deviceService.findOwned(userId, deviceId)).thenReturn(Optional.empty());

        StepVerifier.create(subject.deviceCommands(deviceId, authentication))
                .expectErrorMatches(error -> error instanceof IllegalArgumentException
                        && "Unknown device".equals(error.getMessage()))
                .verify(Duration.ofSeconds(10));

        verifyNoInteractions(broadcaster);
    }
}

package app.ister.core.status;

import app.ister.core.enums.DevicePlatform;
import app.ister.core.eventdata.FollowerStatusData;
import app.ister.core.service.MessageSender;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.time.Duration;
import java.time.Instant;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;

@ExtendWith(MockitoExtension.class)
class FollowerStatusServiceTest {

    @Mock
    private MessageSender messageSender;

    @InjectMocks
    private FollowerStatusService subject;

    private final UUID playQueueId = UUID.randomUUID();
    private final UUID userId = UUID.randomUUID();

    private FollowerStatusData published() {
        ArgumentCaptor<Object> status = ArgumentCaptor.forClass(Object.class);
        verify(messageSender).sendStatus(status.capture());
        assertThat(status.getValue()).isInstanceOf(FollowerStatusData.class);
        return (FollowerStatusData) status.getValue();
    }

    @Test
    void aFollowerRegistrationTravelsWithItsDisplayNames() {
        Instant before = Instant.now();

        subject.publish(playQueueId, "device-1", userId, "Anna", "Living room", DevicePlatform.values()[0], true);

        FollowerStatusData data = published();
        assertThat(data.getPlayQueueId()).isEqualTo(playQueueId);
        assertThat(data.getDeviceId()).isEqualTo("device-1");
        assertThat(data.getUserId()).isEqualTo(userId);
        assertThat(data.getUserName()).isEqualTo("Anna");
        assertThat(data.getDeviceName()).isEqualTo("Living room");
        assertThat(data.getPlatform()).isEqualTo(DevicePlatform.values()[0]);
        assertThat(data.isActive()).isTrue();
        // the follower's own doing, not a kick
        assertThat(data.isForced()).isFalse();
        assertThat(data.getTimestamp()).isBetween(before, Instant.now());
    }

    @Test
    void aFollowerThatStopsIsPublishedInactiveButNotForced() {
        subject.publish(playQueueId, "device-1", userId, "Anna", null, null, false);

        FollowerStatusData data = published();
        assertThat(data.isActive()).isFalse();
        assertThat(data.isForced()).isFalse();
        assertThat(data.getDeviceName()).isNull();
        assertThat(data.getPlatform()).isNull();
    }

    @Test
    void aKickIsAForcedDeregistrationOfOneDevice() {
        subject.publishKick(playQueueId, "device-2", userId);

        FollowerStatusData data = published();
        assertThat(data.getPlayQueueId()).isEqualTo(playQueueId);
        assertThat(data.getDeviceId()).isEqualTo("device-2");
        assertThat(data.getUserId()).isEqualTo(userId);
        assertThat(data.isActive()).isFalse();
        assertThat(data.isForced()).isTrue();
        assertThat(Duration.between(data.getTimestamp(), Instant.now())).isLessThan(Duration.ofSeconds(5));
    }

    @Test
    void theRegistryTreatsAPublishedKickAsOne() {
        FollowerRegistry registry = new FollowerRegistry();
        subject.publish(playQueueId, "device-2", userId, "Anna", "Phone", null, true);
        ArgumentCaptor<Object> statuses = ArgumentCaptor.forClass(Object.class);
        verify(messageSender).sendStatus(statuses.capture());
        registry.update((FollowerStatusData) statuses.getValue());
        assertThat(registry.deviceCount(playQueueId)).isEqualTo(1);

        // kicked by the owner, under the owner's user id: the entry goes whatever user it belongs to
        subject.publishKick(playQueueId, "device-2", UUID.randomUUID());
        verify(messageSender, times(2)).sendStatus(statuses.capture());
        registry.update((FollowerStatusData) statuses.getValue());

        assertThat(registry.deviceCount(playQueueId)).isZero();
        assertThat(registry.isKicked(playQueueId, "device-2")).isTrue();
    }
}

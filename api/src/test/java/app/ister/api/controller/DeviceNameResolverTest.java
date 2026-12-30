package app.ister.api.controller;

import app.ister.core.entity.DeviceEntity;
import app.ister.core.service.DeviceService;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.lang.reflect.Constructor;
import java.time.Instant;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class DeviceNameResolverTest {

    @InjectMocks
    private DeviceNameResolver subject;

    @Mock
    private DeviceService deviceService;

    private final UUID ownerId = UUID.randomUUID();
    private final UUID deviceId = UUID.randomUUID();

    private static Optional<DeviceEntity> device(String name) {
        return Optional.of(DeviceEntity.builder().name(name).build());
    }

    @Test
    void aSessionWithoutDeviceIdHasNoNameAndCostsNoLookup() {
        assertNull(subject.nameOf(ownerId, null));

        verifyNoInteractions(deviceService);
    }

    @Test
    void theNameIsLookedUpOnceAndThenServedFromTheCache() {
        when(deviceService.findOwned(ownerId, deviceId)).thenReturn(device("Living room"));

        assertEquals("Living room", subject.nameOf(ownerId, deviceId));
        assertEquals("Living room", subject.nameOf(ownerId, deviceId));

        verify(deviceService, times(1)).findOwned(ownerId, deviceId);
    }

    @Test
    void anUnknownDeviceIsCachedAsNamelessToo() {
        when(deviceService.findOwned(ownerId, deviceId)).thenReturn(Optional.empty());

        assertNull(subject.nameOf(ownerId, deviceId));
        assertNull(subject.nameOf(ownerId, deviceId));

        verify(deviceService, times(1)).findOwned(ownerId, deviceId);
    }

    @Test
    void anUnknownDeviceIsLookedUpAgainWithinSecondsBecauseItMayRegisterWhilePlaying() {
        when(deviceService.findOwned(ownerId, deviceId)).thenReturn(Optional.empty());
        subject.nameOf(ownerId, deviceId);

        Map<?, ?> cache = (Map<?, ?>) ReflectionTestUtils.getField(subject, "cache");
        Object entry = cache.get(ownerId + ":" + deviceId);
        Instant expiresAt = (Instant) ReflectionTestUtils.getField(entry, "expiresAt");
        assertTrue(expiresAt.isBefore(Instant.now().plusSeconds(10)));
    }

    @Test
    void theCacheIsPerOwnerBecauseDeviceIdsAreNotGloballyUnique() {
        UUID otherOwner = UUID.randomUUID();
        when(deviceService.findOwned(ownerId, deviceId)).thenReturn(device("Anna's phone"));
        when(deviceService.findOwned(otherOwner, deviceId)).thenReturn(device("Bob's phone"));

        assertEquals("Anna's phone", subject.nameOf(ownerId, deviceId));
        assertEquals("Bob's phone", subject.nameOf(otherOwner, deviceId));
        assertEquals("Anna's phone", subject.nameOf(ownerId, deviceId));
    }

    @Test
    void anExpiredEntryIsLookedUpAgainSoARenameShowsUp() throws Exception {
        when(deviceService.findOwned(ownerId, deviceId)).thenReturn(device("Old name"), device("New name"));
        assertEquals("Old name", subject.nameOf(ownerId, deviceId));

        expireCachedEntry("Old name");

        assertEquals("New name", subject.nameOf(ownerId, deviceId));
        // The refreshed entry is cached again.
        assertEquals("New name", subject.nameOf(ownerId, deviceId));
        verify(deviceService, times(2)).findOwned(ownerId, deviceId);
    }

    /** Replaces the cached entry by one whose TTL has passed; the class has no clock to turn. */
    @SuppressWarnings("unchecked")
    private void expireCachedEntry(String name) throws Exception {
        Map<String, Object> cache = (Map<String, Object>) ReflectionTestUtils.getField(subject, "cache");
        Constructor<?> entry = Class.forName(DeviceNameResolver.class.getName() + "$CacheEntry")
                .getDeclaredConstructor(String.class, Instant.class);
        entry.setAccessible(true);
        cache.put(ownerId + ":" + deviceId, entry.newInstance(name, Instant.now().minusSeconds(1)));
    }
}

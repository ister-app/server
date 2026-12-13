package app.ister.api.controller;

import app.ister.api.dto.PlaybackSharingSettings;
import app.ister.api.dto.PlaybackSharingSettingsInput;
import app.ister.api.dto.ShareableUser;
import app.ister.core.entity.PlayQueueControlGrantEntity;
import app.ister.core.entity.PlayQueueEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.entity.UserSharingGrantEntity;
import app.ister.core.entity.UserSharingSettingsEntity;
import app.ister.core.enums.RemoteControlScope;
import app.ister.core.enums.SharingCapability;
import app.ister.core.enums.SharingScope;
import app.ister.core.repository.PlayQueueControlGrantRepository;
import app.ister.core.repository.PlayQueueRepository;
import app.ister.core.repository.UserRepository;
import app.ister.core.repository.UserSharingGrantRepository;
import app.ister.core.repository.UserSharingSettingsRepository;
import app.ister.core.service.PlaybackSharingService;
import app.ister.core.service.PlaybackSharingService.OwnerSharing;
import app.ister.core.service.UserService;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InOrder;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.access.AccessDeniedException;
import org.springframework.security.core.Authentication;

import java.util.Arrays;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.inOrder;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PlaybackSharingControllerTest {

    @InjectMocks
    private PlaybackSharingController subject;

    @Mock
    private UserService userService;
    @Mock
    private PlaybackSharingService playbackSharingService;
    @Mock
    private UserSharingSettingsRepository settingsRepository;
    @Mock
    private UserSharingGrantRepository grantRepository;
    @Mock
    private PlayQueueControlGrantRepository playQueueControlGrantRepository;
    @Mock
    private PlayQueueRepository playQueueRepository;
    @Mock
    private UserRepository userRepository;
    @Mock
    private Authentication authentication;

    private UserEntity caller;

    @BeforeEach
    void setUp() {
        caller = user("Anna");
        when(userService.getOrCreateUser(authentication)).thenReturn(caller);
    }

    private static UserEntity user(String name) {
        UserEntity entity = UserEntity.builder().name(name).build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    @Test
    void playbackSharingSettingsMapsTheOwnersSharing() {
        UUID viewer = UUID.randomUUID();
        UUID controller = UUID.randomUUID();
        when(playbackSharingService.forOwner(caller.getId())).thenReturn(new OwnerSharing(
                SharingScope.ALLOWLIST, RemoteControlScope.SAME_AS_NOW_PLAYING, Set.of(viewer), Set.of(controller)));

        PlaybackSharingSettings settings = subject.playbackSharingSettings(authentication);

        assertEquals(new PlaybackSharingSettings(SharingScope.ALLOWLIST, RemoteControlScope.SAME_AS_NOW_PLAYING,
                List.of(viewer), List.of(controller)), settings);
    }

    @Test
    void shareableUsersListsEverybodyButTheCaller() {
        UserEntity bob = user("Bob");
        UserEntity carol = user("Carol");
        when(userRepository.findAll()).thenReturn(List.of(bob, caller, carol));

        assertEquals(List.of(new ShareableUser(bob.getId(), "Bob"), new ShareableUser(carol.getId(), "Carol")),
                subject.shareableUsers(authentication));
    }

    @Test
    void updateCreatesTheSettingsRowOnFirstUseAndRewritesBothAllowlists() {
        UserEntity bob = user("Bob");
        UserEntity carol = user("Carol");
        UUID deletedUser = UUID.randomUUID();
        when(settingsRepository.findByUserEntityId(caller.getId())).thenReturn(Optional.empty());
        when(userRepository.findById(bob.getId())).thenReturn(Optional.of(bob));
        when(userRepository.findById(carol.getId())).thenReturn(Optional.of(carol));
        when(userRepository.findById(deletedUser)).thenReturn(Optional.empty());
        OwnerSharing stored = new OwnerSharing(SharingScope.ALLOWLIST, RemoteControlScope.ALLOWLIST,
                Set.of(bob.getId()), Set.of(carol.getId()));
        when(playbackSharingService.forOwner(caller.getId())).thenReturn(stored);

        PlaybackSharingSettings result = subject.updatePlaybackSharingSettings(new PlaybackSharingSettingsInput(
                SharingScope.ALLOWLIST, RemoteControlScope.ALLOWLIST,
                // A duplicate, the caller themself and a user that no longer exists are all dropped.
                List.of(bob.getId(), bob.getId(), caller.getId(), deletedUser),
                List.of(carol.getId())), authentication);

        ArgumentCaptor<UserSharingSettingsEntity> settings = ArgumentCaptor.forClass(UserSharingSettingsEntity.class);
        verify(settingsRepository).save(settings.capture());
        assertSame(caller, settings.getValue().getUserEntity());
        assertEquals(SharingScope.ALLOWLIST, settings.getValue().getNowPlayingScope());
        assertEquals(RemoteControlScope.ALLOWLIST, settings.getValue().getControlScope());

        ArgumentCaptor<UserSharingGrantEntity> grants = ArgumentCaptor.forClass(UserSharingGrantEntity.class);
        verify(grantRepository, times(2)).save(grants.capture());
        UserSharingGrantEntity view = grants.getAllValues().get(0);
        assertSame(caller, view.getOwnerEntity());
        assertSame(bob, view.getGranteeEntity());
        assertEquals(SharingCapability.VIEW, view.getCapability());
        UserSharingGrantEntity control = grants.getAllValues().get(1);
        assertSame(carol, control.getGranteeEntity());
        assertEquals(SharingCapability.CONTROL, control.getCapability());
        verify(userRepository, never()).findById(caller.getId());

        // Old grants go before the new ones are written, and the cache is dropped before the re-read.
        InOrder order = inOrder(grantRepository, playbackSharingService);
        order.verify(grantRepository).deleteByOwnerEntityIdAndCapability(caller.getId(), SharingCapability.VIEW);
        order.verify(grantRepository).save(view);
        order.verify(grantRepository).deleteByOwnerEntityIdAndCapability(caller.getId(), SharingCapability.CONTROL);
        order.verify(grantRepository).save(control);
        order.verify(playbackSharingService).invalidateCache();
        order.verify(playbackSharingService).forOwner(caller.getId());

        assertEquals(List.of(bob.getId()), result.nowPlayingAllowedUserIds());
        assertEquals(List.of(carol.getId()), result.controlAllowedUserIds());
    }

    @Test
    void updateReusesTheExistingSettingsRowAndClearsAllowlistsThatAreNotSent() {
        UserSharingSettingsEntity existing = UserSharingSettingsEntity.builder().userEntity(caller)
                .nowPlayingScope(SharingScope.EVERYONE).controlScope(RemoteControlScope.EVERYONE).build();
        when(settingsRepository.findByUserEntityId(caller.getId())).thenReturn(Optional.of(existing));
        when(playbackSharingService.forOwner(caller.getId())).thenReturn(
                new OwnerSharing(SharingScope.PRIVATE, RemoteControlScope.PRIVATE, Set.of(), Set.of()));

        PlaybackSharingSettings result = subject.updatePlaybackSharingSettings(new PlaybackSharingSettingsInput(
                SharingScope.PRIVATE, RemoteControlScope.PRIVATE, null, null), authentication);

        verify(settingsRepository).save(existing);
        assertEquals(SharingScope.PRIVATE, existing.getNowPlayingScope());
        assertEquals(RemoteControlScope.PRIVATE, existing.getControlScope());
        verify(grantRepository).deleteByOwnerEntityIdAndCapability(caller.getId(), SharingCapability.VIEW);
        verify(grantRepository).deleteByOwnerEntityIdAndCapability(caller.getId(), SharingCapability.CONTROL);
        verify(grantRepository, never()).save(any());
        verifyNoInteractions(userRepository);
        assertEquals(new PlaybackSharingSettings(SharingScope.PRIVATE, RemoteControlScope.PRIVATE, List.of(), List.of()),
                result);
    }

    @Test
    void setSessionSharingFailsForAnUnknownQueue() {
        UUID queueId = UUID.randomUUID();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.empty());

        assertThrows(IllegalArgumentException.class, () -> subject.setSessionSharing(
                queueId, RemoteControlScope.EVERYONE, List.of(), authentication));

        verifyNoInteractions(playQueueControlGrantRepository);
    }

    @Test
    void setSessionSharingRefusesSomebodyElsesQueueWithoutChangingIt() {
        UUID queueId = UUID.randomUUID();
        PlayQueueEntity queue = PlayQueueEntity.builder().userEntity(user("Bob")).build();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.of(queue));

        assertThrows(AccessDeniedException.class, () -> subject.setSessionSharing(
                queueId, RemoteControlScope.EVERYONE, List.of(), authentication));

        assertNull(queue.getControlScopeOverride());
        verify(playQueueRepository, never()).save(any());
        verifyNoInteractions(playQueueControlGrantRepository);
    }

    @Test
    void anAllowlistOverrideReplacesTheSessionsGrants() {
        UUID queueId = UUID.randomUUID();
        PlayQueueEntity queue = PlayQueueEntity.builder().userEntity(caller).build();
        UserEntity bob = user("Bob");
        UUID deletedUser = UUID.randomUUID();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.of(queue));
        when(userRepository.findById(bob.getId())).thenReturn(Optional.of(bob));
        when(userRepository.findById(deletedUser)).thenReturn(Optional.empty());

        assertTrue(subject.setSessionSharing(queueId, RemoteControlScope.ALLOWLIST,
                Arrays.asList(bob.getId(), caller.getId(), bob.getId(), deletedUser), authentication));

        assertEquals(RemoteControlScope.ALLOWLIST, queue.getControlScopeOverride());
        ArgumentCaptor<PlayQueueControlGrantEntity> grant = ArgumentCaptor.forClass(PlayQueueControlGrantEntity.class);
        InOrder order = inOrder(playQueueRepository, playQueueControlGrantRepository);
        order.verify(playQueueRepository).save(queue);
        order.verify(playQueueControlGrantRepository).deleteByPlayQueueEntityId(queueId);
        order.verify(playQueueControlGrantRepository).save(grant.capture());
        order.verifyNoMoreInteractions();
        assertSame(queue, grant.getValue().getPlayQueueEntity());
        assertSame(bob, grant.getValue().getGranteeEntity());
    }

    @Test
    void aNonAllowlistOverrideClearsTheSessionsGrantsAndIgnoresTheIds() {
        UUID queueId = UUID.randomUUID();
        PlayQueueEntity queue = PlayQueueEntity.builder().userEntity(caller).build();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.of(queue));

        assertTrue(subject.setSessionSharing(queueId, RemoteControlScope.PRIVATE,
                List.of(UUID.randomUUID()), authentication));

        assertEquals(RemoteControlScope.PRIVATE, queue.getControlScopeOverride());
        verify(playQueueControlGrantRepository).deleteByPlayQueueEntityId(queueId);
        verify(playQueueControlGrantRepository, never()).save(any());
        verifyNoInteractions(userRepository);
    }

    @Test
    void anAllowlistOverrideWithoutIdsOnlyClearsTheGrants() {
        UUID queueId = UUID.randomUUID();
        PlayQueueEntity queue = PlayQueueEntity.builder().userEntity(caller).build();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.of(queue));

        assertTrue(subject.setSessionSharing(queueId, RemoteControlScope.ALLOWLIST, null, authentication));

        verify(playQueueControlGrantRepository).deleteByPlayQueueEntityId(queueId);
        verify(playQueueControlGrantRepository, never()).save(any());
    }

    @Test
    void aNullOverrideResetsTheSessionToTheAccountDefault() {
        UUID queueId = UUID.randomUUID();
        PlayQueueEntity queue = PlayQueueEntity.builder().userEntity(caller)
                .controlScopeOverride(RemoteControlScope.EVERYONE).build();
        when(playQueueRepository.findById(queueId)).thenReturn(Optional.of(queue));

        assertTrue(subject.setSessionSharing(queueId, null, null, authentication));

        assertNull(queue.getControlScopeOverride());
        verify(playQueueRepository).save(queue);
    }
}

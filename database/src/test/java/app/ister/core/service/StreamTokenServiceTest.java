package app.ister.core.service;

import app.ister.core.entity.StreamTokenEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.repository.StreamTokenRepository;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import org.mockito.InOrder;

import java.time.Duration;
import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class StreamTokenServiceTest {

    @InjectMocks
    private StreamTokenService subject;

    @Mock
    private StreamTokenRepository streamTokenRepository;

    // ========== createToken ==========

    @Test
    void createTokenSavesEntityAndReturnsIt() {
        UserEntity user = UserEntity.builder().externalId("user-1").build();
        StreamTokenEntity saved = StreamTokenEntity.builder()
                .userEntity(user)
                .token(UUID.randomUUID())
                .expiresAt(Instant.now().plus(24, ChronoUnit.HOURS))
                .build();
        when(streamTokenRepository.save(any())).thenReturn(saved);

        StreamTokenEntity result = subject.createToken(user);

        assertSame(saved, result);
        ArgumentCaptor<StreamTokenEntity> captor = ArgumentCaptor.forClass(StreamTokenEntity.class);
        verify(streamTokenRepository).save(captor.capture());
        StreamTokenEntity entity = captor.getValue();
        assertEquals(user, entity.getUserEntity());
        assertNotNull(entity.getToken());
        // expiresAt should be approximately 24 hours from now
        Instant expected = Instant.now().plus(24, ChronoUnit.HOURS);
        assertTrue(entity.getExpiresAt().isAfter(Instant.now()));
        assertTrue(entity.getExpiresAt().isBefore(expected.plusSeconds(5)));
    }

    @Test
    void createTokenGeneratesUniqueTokens() {
        UserEntity user = UserEntity.builder().externalId("user-1").build();
        when(streamTokenRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));

        StreamTokenEntity t1 = subject.createToken(user);
        StreamTokenEntity t2 = subject.createToken(user);

        assertNotEquals(t1.getToken(), t2.getToken());
    }

    // ========== validateToken ==========

    @Test
    void validateTokenReturnsUserForValidNonExpiredToken() {
        UUID tokenUuid = UUID.randomUUID();
        UserEntity user = UserEntity.builder().externalId("user-abc").build();
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .userEntity(user)
                .token(tokenUuid)
                .expiresAt(Instant.now().plus(1, ChronoUnit.HOURS))
                .build();
        when(streamTokenRepository.findByToken(tokenUuid)).thenReturn(Optional.of(entity));

        Optional<UserEntity> result = subject.validateToken(tokenUuid.toString());

        assertTrue(result.isPresent());
        assertEquals(user, result.get());
    }

    @Test
    void validateTokenReturnsEmptyForExpiredToken() {
        UUID tokenUuid = UUID.randomUUID();
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .userEntity(UserEntity.builder().externalId("u").build())
                .token(tokenUuid)
                .expiresAt(Instant.now().minus(1, ChronoUnit.SECONDS))
                .build();
        when(streamTokenRepository.findByToken(tokenUuid)).thenReturn(Optional.of(entity));

        Optional<UserEntity> result = subject.validateToken(tokenUuid.toString());

        assertTrue(result.isEmpty());
    }

    @Test
    void validateTokenReturnsEmptyWhenTokenNotFound() {
        UUID tokenUuid = UUID.randomUUID();
        when(streamTokenRepository.findByToken(tokenUuid)).thenReturn(Optional.empty());

        Optional<UserEntity> result = subject.validateToken(tokenUuid.toString());

        assertTrue(result.isEmpty());
    }

    @Test
    void validateTokenReturnsEmptyForInvalidUuid() {
        Optional<UserEntity> result = subject.validateToken("not-a-uuid");

        assertTrue(result.isEmpty());
        verifyNoInteractions(streamTokenRepository);
    }

    @Test
    void validateTokenReturnsEmptyForNullLikeString() {
        Optional<UserEntity> result = subject.validateToken("null");

        assertTrue(result.isEmpty());
        verifyNoInteractions(streamTokenRepository);
    }

    // ========== node tokens ==========

    @Test
    void createNodeDownloadTokenGrantsOnlyDownload() {
        when(streamTokenRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));

        StreamTokenEntity entity = subject.createNodeDownloadToken();

        assertTrue(entity.isDownload());
        assertFalse(entity.isUpload());
        assertNull(entity.getUserEntity());
        assertTrue(entity.getExpiresAt().isAfter(Instant.now()));
    }

    @Test
    void createNodeUploadTokenGrantsOnlyUpload() {
        when(streamTokenRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));

        StreamTokenEntity entity = subject.createNodeUploadToken();

        assertFalse(entity.isDownload());
        assertTrue(entity.isUpload());
        assertNull(entity.getUserEntity());
    }

    // ========== validateStreamToken ==========

    @Test
    void validateStreamTokenReturnsTheTokenRowItselfWhileItIsValid() {
        UUID tokenUuid = UUID.randomUUID();
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .token(tokenUuid)
                .expiresAt(Instant.now().plus(1, ChronoUnit.HOURS))
                .backup(true)
                .build();
        when(streamTokenRepository.findByToken(tokenUuid)).thenReturn(Optional.of(entity));

        assertSame(entity, subject.validateStreamToken(tokenUuid.toString()).orElseThrow());
    }

    @Test
    void validateStreamTokenRejectsAnExpiredRow() {
        UUID tokenUuid = UUID.randomUUID();
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .token(tokenUuid)
                .expiresAt(Instant.now().minus(1, ChronoUnit.MINUTES))
                .build();
        when(streamTokenRepository.findByToken(tokenUuid)).thenReturn(Optional.of(entity));

        assertTrue(subject.validateStreamToken(tokenUuid.toString()).isEmpty());
    }

    // ========== backup tokens ==========

    @Test
    void createTokenIsNotABackupToken() {
        when(streamTokenRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));

        StreamTokenEntity entity = subject.createToken(UserEntity.builder().externalId("user-1").build());

        assertFalse(entity.isBackup());
        assertNull(entity.getDeviceId());
        assertFalse(entity.isDownload());
        assertFalse(entity.isUpload());
    }

    @Test
    void createBackupTokenReplacesTheDevicesOldToken() {
        UserEntity user = UserEntity.builder().externalId("user-1").build();
        List<StreamTokenEntity> old = List.of(StreamTokenEntity.builder().token(UUID.randomUUID()).backup(true).build());
        when(streamTokenRepository.findByUserEntityAndDeviceIdAndBackupTrue(user, "phone-1")).thenReturn(old);
        when(streamTokenRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));

        StreamTokenEntity entity = subject.createBackupToken(user, "phone-1", Duration.ofDays(90));

        InOrder order = inOrder(streamTokenRepository);
        order.verify(streamTokenRepository).deleteAll(old);
        order.verify(streamTokenRepository).save(entity);
        assertSame(user, entity.getUserEntity());
        assertTrue(entity.isBackup());
        assertEquals("phone-1", entity.getDeviceId());
        assertNotNull(entity.getToken());
        assertFalse(entity.isDownload());
        assertFalse(entity.isUpload());
        Instant expected = Instant.now().plus(Duration.ofDays(90));
        assertTrue(entity.getExpiresAt().isAfter(expected.minusSeconds(5)));
        assertFalse(entity.getExpiresAt().isAfter(expected));
    }

    private StreamTokenEntity storedToken(boolean backup, Instant expiresAt) {
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .token(UUID.randomUUID())
                .expiresAt(expiresAt)
                .backup(backup)
                .build();
        when(streamTokenRepository.findByToken(entity.getToken())).thenReturn(Optional.of(entity));
        return entity;
    }

    @Test
    void extendBackupTokenPushesTheExpiryOutWhenItFellMoreThanADayBehind() {
        StreamTokenEntity entity = storedToken(true, Instant.now().plus(10, ChronoUnit.DAYS));

        subject.extendBackupToken(entity.getToken().toString(), Duration.ofDays(90));

        Instant expected = Instant.now().plus(Duration.ofDays(90));
        assertTrue(entity.getExpiresAt().isAfter(expected.minusSeconds(5)));
        assertFalse(entity.getExpiresAt().isAfter(expected));
        verify(streamTokenRepository).save(entity);
    }

    @Test
    void extendBackupTokenDoesNotWriteWhenTheExpiryIsLessThanADayBehind() {
        Instant almostFull = Instant.now().plus(Duration.ofDays(90)).minus(1, ChronoUnit.HOURS);
        StreamTokenEntity entity = storedToken(true, almostFull);

        subject.extendBackupToken(entity.getToken().toString(), Duration.ofDays(90));

        assertEquals(almostFull, entity.getExpiresAt());
        verify(streamTokenRepository, never()).save(any());
    }

    @Test
    void extendBackupTokenNeverExtendsAnOrdinaryStreamToken() {
        Instant expiresAt = Instant.now().plus(1, ChronoUnit.HOURS);
        StreamTokenEntity entity = storedToken(false, expiresAt);

        subject.extendBackupToken(entity.getToken().toString(), Duration.ofDays(90));

        assertEquals(expiresAt, entity.getExpiresAt());
        verify(streamTokenRepository, never()).save(any());
    }

    @Test
    void extendBackupTokenDoesNotReviveAnExpiredToken() {
        Instant expiredAt = Instant.now().minus(1, ChronoUnit.MINUTES);
        StreamTokenEntity entity = storedToken(true, expiredAt);

        subject.extendBackupToken(entity.getToken().toString(), Duration.ofDays(90));

        assertEquals(expiredAt, entity.getExpiresAt());
        verify(streamTokenRepository, never()).save(any());
    }

    @Test
    void extendBackupTokenIgnoresGarbage() {
        subject.extendBackupToken("not-a-uuid", Duration.ofDays(90));

        verifyNoInteractions(streamTokenRepository);
    }

    @Test
    void revokeBackupTokensDeletesTheDevicesBackupTokensOnly() {
        UserEntity user = UserEntity.builder().externalId("user-1").build();
        List<StreamTokenEntity> tokens = List.of(StreamTokenEntity.builder().token(UUID.randomUUID()).backup(true).build());
        when(streamTokenRepository.findByUserEntityAndDeviceIdAndBackupTrue(user, "phone-1")).thenReturn(tokens);

        subject.revokeBackupTokens(user, "phone-1");

        verify(streamTokenRepository).deleteAll(tokens);
        verify(streamTokenRepository, never()).save(any());
    }

    // ========== deleteExpiredTokens ==========

    @Test
    void deleteExpiredTokensDelegatesToRepository() {
        subject.deleteExpiredTokens();

        ArgumentCaptor<Instant> captor = ArgumentCaptor.forClass(Instant.class);
        verify(streamTokenRepository).deleteByExpiresAtBefore(captor.capture());
        // The cutoff should be approximately now
        Instant cutoff = captor.getValue();
        assertTrue(cutoff.isAfter(Instant.now().minusSeconds(5)));
        assertTrue(cutoff.isBefore(Instant.now().plusSeconds(1)));
    }
}

package app.ister.core.service;

import app.ister.core.entity.StreamTokenEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.repository.StreamTokenRepository;
import lombok.RequiredArgsConstructor;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.Optional;
import java.util.UUID;

@Service
@RequiredArgsConstructor
public class StreamTokenService {

    private final StreamTokenRepository streamTokenRepository;

    @Scheduled(fixedRate = 3_600_000)
    @Transactional
    public void deleteExpiredTokens() {
        streamTokenRepository.deleteByExpiresAtBefore(Instant.now());
    }

    // Sonar FP: Lombok @SuperBuilder declares builder() on the subclass itself
    @SuppressWarnings("java:S3252")
    public StreamTokenEntity createToken(UserEntity userEntity) {
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .userEntity(userEntity)
                .token(UUID.randomUUID())
                .expiresAt(Instant.now().plus(24, ChronoUnit.HOURS))
                .build();
        return streamTokenRepository.save(entity);
    }

    public Optional<StreamTokenEntity> validateStreamToken(String tokenStr) {
        try {
            UUID token = UUID.fromString(tokenStr);
            return streamTokenRepository.findByToken(token)
                    .filter(entity -> entity.getExpiresAt().isAfter(Instant.now()));
        } catch (IllegalArgumentException _) {
            return Optional.empty();
        }
    }

    /**
     * The backup token of one device of one user, valid for {@code ttl}. A device has one: asking
     * again replaces the old token, so a re-installed app does not leave a usable token behind.
     */
    @Transactional
    @SuppressWarnings("java:S3252")
    public StreamTokenEntity createBackupToken(UserEntity userEntity, String deviceId, java.time.Duration ttl) {
        streamTokenRepository.deleteAll(streamTokenRepository.findByUserEntityAndDeviceIdAndBackupTrue(userEntity, deviceId));
        return streamTokenRepository.save(StreamTokenEntity.builder()
                .userEntity(userEntity)
                .token(UUID.randomUUID())
                .expiresAt(Instant.now().plus(ttl))
                .backup(true)
                .deviceId(deviceId)
                .build());
    }

    /** Pushes a backup token's expiry out again: it only dies when the device stops using it. */
    @Transactional
    public void extendBackupToken(String tokenStr, java.time.Duration ttl) {
        validateStreamToken(tokenStr).filter(StreamTokenEntity::isBackup).ifPresent(entity -> {
            Instant wanted = Instant.now().plus(ttl);
            if (entity.getExpiresAt().isBefore(wanted.minus(1, ChronoUnit.DAYS))) {
                entity.setExpiresAt(wanted);
                streamTokenRepository.save(entity);
            }
        });
    }

    @Transactional
    public void revokeBackupTokens(UserEntity userEntity, String deviceId) {
        streamTokenRepository.deleteAll(streamTokenRepository.findByUserEntityAndDeviceIdAndBackupTrue(userEntity, deviceId));
    }

    public Optional<UserEntity> validateToken(String tokenStr) {
        return validateStreamToken(tokenStr).map(StreamTokenEntity::getUserEntity);
    }

    /**
     * Node tokens authenticate node-to-node traffic. Download and upload are issued as
     * separate tokens so a leaked download token cannot be used to write files.
     * {@code NodeTokenManager} refreshes them well before this TTL expires.
     */
    public StreamTokenEntity createNodeDownloadToken() {
        return createNodeToken(true, false);
    }

    public StreamTokenEntity createNodeUploadToken() {
        return createNodeToken(false, true);
    }

    @SuppressWarnings("java:S3252")
    private StreamTokenEntity createNodeToken(boolean download, boolean upload) {
        StreamTokenEntity entity = StreamTokenEntity.builder()
                .token(UUID.randomUUID())
                .expiresAt(Instant.now().plus(14, ChronoUnit.HOURS))
                .download(download)
                .upload(upload)
                .build();
        return streamTokenRepository.save(entity);
    }
}

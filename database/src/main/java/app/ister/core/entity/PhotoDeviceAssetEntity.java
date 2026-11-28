package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * Backup bookkeeping: which item of a device's camera roll holds which content. The phone's
 * "free up space" only trusts a row whose content is still on the server.
 */
@Entity
@Table(name = "photo_device_asset_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoDeviceAssetEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID userEntityId;

    @Column(nullable = false, length = 64)
    private String deviceId;

    @Column(nullable = false)
    private String deviceAssetId;

    @Column(nullable = false, length = 64)
    private String sha256;
}

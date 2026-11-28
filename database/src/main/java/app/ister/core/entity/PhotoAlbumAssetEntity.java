package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * One photo in one album.
 */
@Entity
@Table(name = "photo_album_asset_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoAlbumAssetEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID photoAlbumEntityId;

    @Column(nullable = false)
    private UUID photoAssetEntityId;

    private UUID addedByUserEntityId;
}

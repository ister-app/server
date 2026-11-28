package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * A user-made album. Its contents are {@link PhotoAlbumAssetEntity} rows: photos uploaded into the
 * album's own folder and references to photos that stay in their owner's folder.
 */
@Entity
@Table(name = "photo_album_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoAlbumEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID ownerUserEntityId;

    @Column(nullable = false)
    private String name;

    /** NULL = the newest photo of the album. */
    private UUID coverAssetId;
}

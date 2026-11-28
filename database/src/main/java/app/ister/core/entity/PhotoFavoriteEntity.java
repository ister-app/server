package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * A photo one user marked as a favourite.
 */
@Entity
@Table(name = "photo_favorite_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoFavoriteEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID userEntityId;

    @Column(nullable = false)
    private UUID photoAssetEntityId;
}

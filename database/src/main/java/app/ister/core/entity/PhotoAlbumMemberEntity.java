package app.ister.core.entity;

import app.ister.core.enums.PhotoAlbumRole;
import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * A user an album is shared with, and what they may do there.
 */
@Entity
@Table(name = "photo_album_member_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoAlbumMemberEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID photoAlbumEntityId;

    @Column(nullable = false)
    private UUID userEntityId;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false, length = 16)
    private PhotoAlbumRole role;
}

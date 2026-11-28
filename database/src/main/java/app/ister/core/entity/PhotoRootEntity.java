package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * A top-level folder of a PHOTO directory, and who its photos belong to: one user, everybody, or
 * an album (the folder a shared album's uploads land in). With none of the three set the root is
 * unassigned and only shows in the admin's assignment screen.
 */
@Entity
@Table(name = "photo_root_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoRootEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID directoryEntityId;

    /** Folder relative to the directory root: "anna", "albums/Summer 2024", "" for loose files. */
    @Column(nullable = false, length = 512)
    private String name;

    private UUID ownerUserEntityId;

    @Column(nullable = false)
    private boolean visibleToAll;

    private UUID photoAlbumEntityId;
}

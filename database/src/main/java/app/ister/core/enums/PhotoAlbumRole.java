package app.ister.core.enums;

/** What a member of a shared album may do; the owner is not a member and may do everything. */
public enum PhotoAlbumRole {
    /** Look only. */
    VIEWER,
    /** Also add photos, and remove the ones they added. */
    CONTRIBUTOR,
    /** Also manage members and remove anybody's photos. */
    MANAGER;

    public boolean canContribute() {
        return this != VIEWER;
    }

    public boolean canManage() {
        return this == MANAGER;
    }
}

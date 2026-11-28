-- PHOTO libraries: personal photos and videos made with a camera. Unlike every other library type
-- the content is owned per user: a photo root (a top-level folder of a PHOTO directory) belongs to
-- one user, to everybody, or to an album, and that decides who sees the photos below it. Uploads
-- from a phone land in the uploader's own root (<user>/<yyyy>/<mm>/<file>) or in an album's folder
-- (albums/<album>/<file>).
CREATE TABLE photo_album_entity (
    id                    UUID NOT NULL PRIMARY KEY,
    date_created          TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated          TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    owner_user_entity_id  UUID NOT NULL REFERENCES user_entity (id),
    name                  VARCHAR(255) NOT NULL,
    -- NULL = the newest photo of the album.
    cover_asset_id        UUID
);
CREATE INDEX photo_album_entity_owner_idx ON photo_album_entity (owner_user_entity_id);

CREATE TABLE photo_album_member_entity (
    id                     UUID NOT NULL PRIMARY KEY,
    date_created           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    photo_album_entity_id  UUID NOT NULL REFERENCES photo_album_entity (id) ON DELETE CASCADE,
    user_entity_id         UUID NOT NULL REFERENCES user_entity (id),
    -- PhotoAlbumRole: VIEWER, CONTRIBUTOR, MANAGER. The owner has no row.
    role                   VARCHAR(16) NOT NULL,
    CONSTRAINT photo_album_member_uq UNIQUE (photo_album_entity_id, user_entity_id)
);
CREATE INDEX photo_album_member_user_idx ON photo_album_member_entity (user_entity_id);

CREATE TABLE photo_root_entity (
    id                     UUID NOT NULL PRIMARY KEY,
    date_created           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    directory_entity_id    UUID NOT NULL REFERENCES directory_entity (id) ON DELETE CASCADE,
    -- Folder relative to the directory root: "anna", "albums/Summer 2024", or "" for loose files.
    name                   VARCHAR(512) NOT NULL,
    -- All three empty = unassigned: nobody but the admin's assignment screen sees it.
    owner_user_entity_id   UUID REFERENCES user_entity (id),
    visible_to_all         BOOLEAN NOT NULL DEFAULT FALSE,
    photo_album_entity_id  UUID REFERENCES photo_album_entity (id) ON DELETE SET NULL,
    CONSTRAINT photo_root_uq UNIQUE (directory_entity_id, name)
);
CREATE INDEX photo_root_owner_idx ON photo_root_entity (owner_user_entity_id);
CREATE INDEX photo_root_album_idx ON photo_root_entity (photo_album_entity_id);

CREATE TABLE photo_place_entity (
    id            UUID NOT NULL PRIMARY KEY,
    date_created  TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated  TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    -- The reverse-geocoded locality ("Utrecht"); one row per distinct place.
    name          VARCHAR(255) NOT NULL,
    state         VARCHAR(255),
    country       VARCHAR(255),
    country_code  VARCHAR(8),
    latitude      DOUBLE PRECISION NOT NULL,
    longitude     DOUBLE PRECISION NOT NULL,
    CONSTRAINT photo_place_uq UNIQUE (name, state, country_code)
);

CREATE TABLE photo_asset_entity (
    id                           UUID NOT NULL PRIMARY KEY,
    date_created                 TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated                 TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    directory_entity_id          UUID NOT NULL REFERENCES directory_entity (id) ON DELETE CASCADE,
    path                         VARCHAR(2048) NOT NULL,
    file_creation_time           TIMESTAMP(6) WITH TIME ZONE,
    file_last_modified_time      TIMESTAMP(6) WITH TIME ZONE,
    photo_root_entity_id         UUID NOT NULL REFERENCES photo_root_entity (id) ON DELETE CASCADE,
    -- Folder relative to the directory root ("anna/2024/05"); the folder browser groups on it.
    folder                       VARCHAR(2048) NOT NULL,
    file_name                    VARCHAR(512) NOT NULL,
    -- PhotoKind: IMAGE, VIDEO, LIVE (a still with a motion clip).
    kind                         VARCHAR(8) NOT NULL,
    size                         BIGINT NOT NULL DEFAULT 0,
    sha256                       VARCHAR(64),
    mime_type                    VARCHAR(64),
    -- Local wall-clock time of the shot (what EXIF records); the timeline orders on it.
    taken_at                     TIMESTAMP(6) NOT NULL,
    taken_at_offset_minutes      INTEGER,
    width                        INTEGER,
    height                       INTEGER,
    duration_ms                  BIGINT,
    make                         VARCHAR(128),
    model                        VARCHAR(128),
    lens                         VARCHAR(255),
    f_number                     DOUBLE PRECISION,
    exposure_time                VARCHAR(32),
    iso                          INTEGER,
    focal_length                 DOUBLE PRECISION,
    latitude                     DOUBLE PRECISION,
    longitude                    DOUBLE PRECISION,
    altitude                     DOUBLE PRECISION,
    photo_place_entity_id        UUID REFERENCES photo_place_entity (id) ON DELETE SET NULL,
    -- When the geocoder answered for this photo (with a place or with "nothing here"). NULL with
    -- coordinates = still to ask, which is what the daily backfill picks up after an outage.
    place_lookup_at              TIMESTAMP(6) WITH TIME ZONE,
    blur_hash                    VARCHAR(64),
    -- The derived JPEG every thumbnail is cut from (rotated, at most 2048 px), in a cache directory.
    preview_path                 VARCHAR(2048),
    preview_directory_entity_id  UUID REFERENCES directory_entity (id) ON DELETE SET NULL,
    -- Apple's id shared by the still and the clip of a live photo.
    content_identifier           VARCHAR(64),
    -- On the clip of a live photo: the still it belongs to. Such a row never shows on its own.
    live_parent_id               UUID REFERENCES photo_asset_entity (id) ON DELETE SET NULL,
    -- Google motion photo: where the embedded mp4 starts inside the still, and its length.
    motion_offset                BIGINT,
    motion_length                BIGINT,
    uploaded_by_user_entity_id   UUID REFERENCES user_entity (id),
    trashed_at                   TIMESTAMP(6) WITH TIME ZONE,
    trashed_by_user_entity_id    UUID REFERENCES user_entity (id),
    -- "Empty the trash": the owning node deletes the file at its next purge run, whatever its age.
    purge_requested              BOOLEAN NOT NULL DEFAULT FALSE,
    -- False until PHOTO_FILE_FOUND read the file (metadata, hash, preview).
    processed                    BOOLEAN NOT NULL DEFAULT FALSE,
    CONSTRAINT photo_asset_path_uq UNIQUE (directory_entity_id, path)
);
CREATE INDEX photo_asset_timeline_idx ON photo_asset_entity (photo_root_entity_id, taken_at DESC, id DESC);
CREATE INDEX photo_asset_sha_idx ON photo_asset_entity (sha256);
CREATE INDEX photo_asset_folder_idx ON photo_asset_entity (directory_entity_id, folder);
CREATE INDEX photo_asset_place_idx ON photo_asset_entity (photo_place_entity_id) WHERE photo_place_entity_id IS NOT NULL;
CREATE INDEX photo_asset_geo_idx ON photo_asset_entity (latitude, longitude) WHERE latitude IS NOT NULL;
CREATE INDEX photo_asset_content_id_idx ON photo_asset_entity (content_identifier) WHERE content_identifier IS NOT NULL;
CREATE INDEX photo_asset_trashed_idx ON photo_asset_entity (trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX photo_asset_live_parent_idx ON photo_asset_entity (live_parent_id) WHERE live_parent_id IS NOT NULL;

ALTER TABLE photo_album_entity
    ADD CONSTRAINT photo_album_cover_fk FOREIGN KEY (cover_asset_id) REFERENCES photo_asset_entity (id) ON DELETE SET NULL;

-- What an album shows: photos uploaded into its folder and references to photos that stay in
-- their owner's own folder. Membership of the album is what makes a referenced photo visible.
CREATE TABLE photo_album_asset_entity (
    id                       UUID NOT NULL PRIMARY KEY,
    date_created             TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated             TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    photo_album_entity_id    UUID NOT NULL REFERENCES photo_album_entity (id) ON DELETE CASCADE,
    photo_asset_entity_id    UUID NOT NULL REFERENCES photo_asset_entity (id) ON DELETE CASCADE,
    added_by_user_entity_id  UUID REFERENCES user_entity (id),
    CONSTRAINT photo_album_asset_uq UNIQUE (photo_album_entity_id, photo_asset_entity_id)
);
CREATE INDEX photo_album_asset_asset_idx ON photo_album_asset_entity (photo_asset_entity_id);

CREATE TABLE photo_favorite_entity (
    id                     UUID NOT NULL PRIMARY KEY,
    date_created           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    user_entity_id         UUID NOT NULL REFERENCES user_entity (id),
    photo_asset_entity_id  UUID NOT NULL REFERENCES photo_asset_entity (id) ON DELETE CASCADE,
    CONSTRAINT photo_favorite_uq UNIQUE (user_entity_id, photo_asset_entity_id)
);
CREATE INDEX photo_favorite_asset_idx ON photo_favorite_entity (photo_asset_entity_id);

-- The backup bookkeeping: which item of which device's camera roll is which content. "Free up
-- space" on the phone only trusts a row here whose content is still on the server.
CREATE TABLE photo_device_asset_entity (
    id               UUID NOT NULL PRIMARY KEY,
    date_created     TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated     TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    user_entity_id   UUID NOT NULL REFERENCES user_entity (id),
    device_id        VARCHAR(64) NOT NULL,
    device_asset_id  VARCHAR(255) NOT NULL,
    sha256           VARCHAR(64) NOT NULL,
    CONSTRAINT photo_device_asset_uq UNIQUE (user_entity_id, device_id, device_asset_id)
);

-- One file being uploaded by a user: chunks are staged, complete verifies the hash and moves it.
CREATE TABLE photo_upload_entity (
    id                     UUID NOT NULL PRIMARY KEY,
    date_created           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated           TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    user_entity_id         UUID NOT NULL REFERENCES user_entity (id),
    directory_entity_id    UUID NOT NULL REFERENCES directory_entity (id) ON DELETE CASCADE,
    photo_album_entity_id  UUID REFERENCES photo_album_entity (id) ON DELETE SET NULL,
    file_name              VARCHAR(512) NOT NULL,
    target_path            VARCHAR(2048) NOT NULL,
    size                   BIGINT NOT NULL,
    sha256                 VARCHAR(64) NOT NULL,
    received_bytes         BIGINT NOT NULL DEFAULT 0,
    -- ACTIVE, COMPLETED, ABORTED.
    status                 VARCHAR(16) NOT NULL,
    -- S3: the multipart upload id and the "number:etag" parts received so far, comma separated.
    s3_upload_id           VARCHAR(1024),
    s3_parts               TEXT,
    device_id              VARCHAR(64),
    device_asset_id        VARCHAR(255),
    photo_asset_entity_id  UUID REFERENCES photo_asset_entity (id) ON DELETE SET NULL
);
CREATE INDEX photo_upload_user_idx ON photo_upload_entity (user_entity_id, status);

-- Videos (and the clip of a live photo) of a PHOTO library get a media file row, so the regular
-- ffprobe analysis and the HLS pipeline serve them; photo_asset_entity_id is their parent.
ALTER TABLE media_file_entity ADD COLUMN photo_asset_entity_id UUID REFERENCES photo_asset_entity (id) ON DELETE CASCADE;
CREATE INDEX media_file_entity_photo_asset_idx ON media_file_entity (photo_asset_entity_id) WHERE photo_asset_entity_id IS NOT NULL;

-- A backup token authenticates a device's camera-roll upload for months and nothing else.
ALTER TABLE stream_token_entity ADD COLUMN backup BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE stream_token_entity ADD COLUMN device_id VARCHAR(64);

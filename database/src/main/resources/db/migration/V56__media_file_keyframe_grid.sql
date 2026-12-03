-- The keyframe scan of a media file, kept. Every HLS playlist and every FFmpeg pass of a file is
-- cut on the same grid, which comes from reading the timestamp of every video packet: for a film
-- on a network mount that takes minutes, and it used to be repeated on the first playback after
-- every restart. One row per media file; file_size ties it to the file it was read from.
CREATE TABLE media_file_keyframe_grid (
    media_file_entity_id UUID NOT NULL PRIMARY KEY REFERENCES media_file_entity(id) ON DELETE CASCADE,
    file_size            BIGINT NOT NULL,
    cut_candidates       TEXT NOT NULL,
    last_keyframe        DOUBLE PRECISION NOT NULL,
    last_packet_end      DOUBLE PRECISION NOT NULL,
    date_created         TIMESTAMP(6) WITH TIME ZONE NOT NULL
);

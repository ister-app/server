-- What a video stream is made of beyond its codec and size: the profile and level it was
-- encoded with, its pixel format, how its colours are to be read (which is what makes a
-- stream HDR), its frame rate, and the Dolby Vision configuration it carries, if any. A
-- player needs these to know whether it can play a stream as it is, and the playlist of
-- a stream needs them to name its codecs truthfully.
--
-- pix_fmt NULL on a video stream = the file was analyzed before these columns existed
-- (the scanner's backfill then reads them from the file, without a full re-analysis). A
-- stream whose pixel format ffprobe cannot tell gets 'unknown', so the backfill never
-- re-fires. The Dolby Vision columns stay NULL for a stream without Dolby Vision.
ALTER TABLE media_file_stream_entity
    ADD COLUMN IF NOT EXISTS profile          VARCHAR(64),
    ADD COLUMN IF NOT EXISTS level            INT,
    ADD COLUMN IF NOT EXISTS pix_fmt          VARCHAR(32),
    ADD COLUMN IF NOT EXISTS color_transfer   VARCHAR(32),
    ADD COLUMN IF NOT EXISTS color_primaries  VARCHAR(32),
    ADD COLUMN IF NOT EXISTS frame_rate       DOUBLE PRECISION,
    ADD COLUMN IF NOT EXISTS dv_profile       INT,
    ADD COLUMN IF NOT EXISTS dv_level         INT,
    ADD COLUMN IF NOT EXISTS dv_compatibility INT;

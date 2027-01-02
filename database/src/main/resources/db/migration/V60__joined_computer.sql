-- Computers that somebody added to the cluster to help with transcoding: a desktop that runs
-- FFmpeg for a node, reached only by the requests it makes itself. A cluster nobody added a
-- computer to leaves the table empty.
CREATE TABLE joined_computer (
    id            UUID NOT NULL PRIMARY KEY,
    date_created  TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    name          VARCHAR(255) NOT NULL,
    -- What it runs on, as it described itself: for the administrator who decides.
    platform      VARCHAR(64),
    -- The external_id of the user who added it, and their name at that moment.
    added_by      VARCHAR(255) NOT NULL,
    added_by_name VARCHAR(255),
    -- Only an administrator lets a computer in; one they add themselves is in at once.
    approved      BOOLEAN NOT NULL,
    -- A SHA-256 of the token the computer presents, never the token.
    token_hash    VARCHAR(64) NOT NULL,
    last_seen_at  TIMESTAMP(6) WITH TIME ZONE,
    CONSTRAINT joined_computer_token_hash UNIQUE (token_hash)
);

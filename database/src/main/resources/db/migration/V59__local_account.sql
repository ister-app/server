-- Accounts of the server's own sign-in (app.ister.idp.enabled), for a server that runs without
-- an OIDC provider beside it: somebody who installed Ister on their own computer. A cluster
-- that signs in with its provider leaves both tables empty.
--
-- The id of an account is the "sub" of its tokens, and so the external_id of its user_entity.
CREATE TABLE local_account (
    id            UUID NOT NULL PRIMARY KEY,
    date_created  TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    date_updated  TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    -- Lower case: names are compared without regard to case.
    username      VARCHAR(255) NOT NULL,
    name          VARCHAR(255),
    email         VARCHAR(255),
    -- A PHC string (argon2id), never the password.
    password_hash TEXT NOT NULL,
    admin         BOOLEAN NOT NULL,
    CONSTRAINT local_account_username UNIQUE (username)
);

-- One row per device that is signed in: the refresh token it holds, as a SHA-256 of it.
CREATE TABLE local_session (
    id               UUID NOT NULL PRIMARY KEY,
    date_created     TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    local_account_id UUID NOT NULL REFERENCES local_account (id) ON DELETE CASCADE,
    token_hash       VARCHAR(64) NOT NULL,
    last_used_at     TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    expires_at       TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    CONSTRAINT local_session_token_hash UNIQUE (token_hash)
);
CREATE INDEX local_session_account ON local_session (local_account_id);

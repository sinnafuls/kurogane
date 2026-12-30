-- A person's picture, apart from their row so that no query of users loads it.
CREATE TABLE user_avatars (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    picture bytea NOT NULL,
    hash text NOT NULL
);

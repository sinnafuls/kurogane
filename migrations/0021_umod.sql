-- uMod as a source of plugins for the game Rust. Off until an admin turns it on.
ALTER TABLE integrations DROP CONSTRAINT integrations_source_check;
ALTER TABLE integrations ADD CONSTRAINT integrations_source_check
    CHECK (source IN ('modrinth', 'curseforge', 'ftb', 'hangar', 'umod'));

INSERT INTO integrations (source, enabled, id) VALUES ('umod', false, gen_random_uuid());

-- What is kept of a plugin's file beside its row in installed_content.
CREATE TABLE umod_files (
    content_id uuid PRIMARY KEY REFERENCES installed_content (id) ON DELETE CASCADE,
    -- Of the file as it was last seen.
    sha1       bytea NOT NULL CHECK (octet_length(sha1) = 20),
    -- From its [Info] line.
    title      text
);

-- Every SHA-1 that uMod published of a file that was seen here. A file of uMod's with none of
-- these may have been changed by hand. More than one is kept, so that a rollback to an older
-- release does not look like that.
CREATE TABLE umod_published (
    content_id uuid NOT NULL REFERENCES installed_content (id) ON DELETE CASCADE,
    sha1       bytea NOT NULL CHECK (octet_length(sha1) = 20),
    PRIMARY KEY (content_id, sha1)
);

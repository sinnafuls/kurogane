-- Wipes are a kind of change (docs/api/rust.md).
ALTER TABLE server_changes DROP CONSTRAINT server_changes_kind_check;
ALTER TABLE server_changes ADD CONSTRAINT server_changes_kind_check
    CHECK (kind IN ('software', 'update', 'modpack', 'wipe'));

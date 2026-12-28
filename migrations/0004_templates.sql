-- Templates made or imported by admins, and startup commands of single servers.

-- 'native' came with the panel, 'egg' was imported, 'custom' was written by an admin. The slug holds
-- the versions of one template together. For the last two it is a UUID, so that a template that comes
-- with a later release cannot take one of them over.
ALTER TABLE templates
    ADD COLUMN created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    DROP CONSTRAINT templates_source_check,
    ADD CONSTRAINT templates_source_check CHECK (source IN ('native', 'egg', 'custom'));

-- Null means the template's.
ALTER TABLE servers ADD COLUMN startup text CHECK (startup <> '');

-- Groups that templates are sorted into. `builtin` says which of the four the panel began with a
-- group is, however it has been renamed since; null for one that an admin made.
CREATE TABLE template_groups (
    id       uuid PRIMARY KEY,
    name     text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 40),
    position integer NOT NULL,
    builtin  text UNIQUE
);

CREATE UNIQUE INDEX template_groups_name_key ON template_groups (lower(name));

-- A group belongs to a template, which is every version under one slug, and not to a version.
-- A template without a row is in no group.
CREATE TABLE template_group_members (
    slug     text PRIMARY KEY,
    group_id uuid NOT NULL REFERENCES template_groups (id) ON DELETE CASCADE
);

CREATE INDEX template_group_members_group_id_idx ON template_group_members (group_id);

INSERT INTO template_groups (id, name, position, builtin) VALUES
    (gen_random_uuid(), 'Minecraft', 0, 'minecraft'),
    (gen_random_uuid(), 'Source engine', 1, 'source'),
    (gen_random_uuid(), 'Other games', 2, 'games'),
    (gen_random_uuid(), 'Applications', 3, 'apps');

-- The templates that are here already are sorted once, as the panel places a new one. The
-- catalogue IDs named are its Minecraft entries.
INSERT INTO template_group_members (slug, group_id)
SELECT t.slug, g.id
FROM templates t
JOIN template_groups g ON g.builtin = CASE
    WHEN t.definition->'capabilities' ? 'minecraft-java'
        OR t.catalogue_id IN ('vanilla', 'bungeecord', 'nanolimbo') THEN 'minecraft'
    WHEN t.definition->>'startup' ~ '(^|[[:space:]/"''])srcds' THEN 'source'
    WHEN t.catalogue_id IS NOT NULL THEN 'games'
END
WHERE t.version = (SELECT max(version) FROM templates u WHERE u.slug = t.slug);

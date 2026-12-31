-- What a person who is no admin may own in all, for self-service servers. Without a row a person
-- can make and resize nothing themselves; admins have none.
CREATE TABLE budgets (
    user_id       uuid PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    servers       bigint NOT NULL CHECK (servers BETWEEN 0 AND 100),
    -- Totals over all servers the person owns. Null for no limit.
    memory_bytes  bigint CHECK (memory_bytes >= 0),
    cpu_percent   bigint CHECK (cpu_percent >= 0),
    disk_bytes    bigint CHECK (disk_bytes >= 0),
    -- IDs of nodes and groups that were deleted since may stay, and allow nothing.
    node_ids      uuid[] NOT NULL CHECK (cardinality(node_ids) >= 1),
    -- Null for every group, and for templates in none.
    group_ids     uuid[],
    root_installs boolean NOT NULL DEFAULT false,
    may_delete    boolean NOT NULL DEFAULT false
);

-- Who made the server through their budget, as long as they still own it.
ALTER TABLE servers ADD COLUMN made_by uuid REFERENCES users (id) ON DELETE SET NULL;

-- What a new server may have unless an admin changes it. Servers that are there keep theirs.
ALTER TABLE servers
    ALTER COLUMN backup_limit SET DEFAULT 3,
    ALTER COLUMN database_limit SET DEFAULT 1;

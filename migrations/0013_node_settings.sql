-- What an admin sets for a node after it was added.

ALTER TABLE nodes
    -- What is shown as the address of its servers. Null shows public_address.
    ADD COLUMN public_ip          inet CHECK (masklen(public_ip) = CASE family(public_ip) WHEN 4 THEN 32 ELSE 128 END),
    -- How much its servers may be given in all. Null for no limit of its own.
    ADD COLUMN memory_limit_bytes bigint CHECK (memory_limit_bytes > 0),
    ADD COLUMN disk_limit_bytes   bigint CHECK (disk_limit_bytes > 0);

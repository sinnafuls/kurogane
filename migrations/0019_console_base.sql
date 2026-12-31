-- Added to the line numbers of a server's node, which begin anew when the server moves to another.
ALTER TABLE servers ADD COLUMN console_base bigint NOT NULL DEFAULT 0 CHECK (console_base >= 0);

-- Entries of the audit log may go once they are a year old, so that it does not grow without end.
-- The database still refuses to change any entry, and to remove a newer one.

DROP TRIGGER audit_log_append_only ON audit_log;

CREATE TRIGGER audit_log_append_only BEFORE UPDATE OR TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION audit_log_is_append_only();

CREATE FUNCTION audit_log_keeps_a_year() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.created_at > now() - interval '365 days' THEN
        RAISE EXCEPTION 'the audit log cannot be changed';
    END IF;
    RETURN OLD;
END
$$;

CREATE TRIGGER audit_log_keeps_a_year BEFORE DELETE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_keeps_a_year();

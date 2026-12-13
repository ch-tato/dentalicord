-- Runs as dentalicord_owner. The roles themselves are cluster-wide and created by
-- deploy/db-init.sql, not by migrations.

-- Deny by default: the runtime role gets only what each table grants it.
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO dentalicord_app;

-- Shared guard for insert-only tables (audit log now; identity versions,
-- documents and payments later).
CREATE FUNCTION forbid_modification() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% on % is not allowed: the table is insert-only', TG_OP, TG_TABLE_NAME
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TYPE audit_action AS ENUM (
    'create', 'view', 'update', 'correct', 'approve_correction', 'finalize', 'amend',
    'archive', 'restore', 'print', 'void', 'export', 'release_copy', 'data_request',
    'login', 'login_failed', 'logout', 'approve', 'reject', 'import', 'backup',
    'restore_test', 'key_rotate'
);

CREATE TABLE audit_log (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at             timestamptz NOT NULL DEFAULT now(),
    user_id        bigint,        -- references app_user once that table exists
    action         audit_action NOT NULL,
    entity_type    text,
    entity_id      bigint,
    patient_id     bigint,        -- references patient once that table exists
    changed_fields jsonb CHECK (changed_fields IS NULL OR jsonb_typeof(changed_fields) = 'array'),
    reason         text,
    ip             text,
    user_agent     text,
    prev_hash      text,
    hash           text NOT NULL
);

CREATE INDEX audit_log_patient_idx ON audit_log (patient_id, at) WHERE patient_id IS NOT NULL;
CREATE INDEX audit_log_at_idx ON audit_log (at);

CREATE TRIGGER audit_log_no_update_delete
    BEFORE UPDATE OR DELETE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER audit_log_no_truncate
    BEFORE TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

GRANT SELECT, INSERT ON audit_log TO dentalicord_app;

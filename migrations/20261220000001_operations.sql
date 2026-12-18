-- M6: backup and restore-test records (D-037, D-088), SOP settings, register import
-- (DATA_MIGRATION.md, D-006).

CREATE TYPE backup_kind AS ENUM ('backup', 'restore_test');
CREATE TYPE backup_target AS ENUM ('local', 'offsite');
CREATE TYPE backup_status AS ENUM ('ok', 'failed');

-- One row per backup or restore test, written by `ops record-backup` from the host's
-- backup scripts (owner role). Insert-only.
CREATE TABLE backup_run (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind        backup_kind NOT NULL,
    target      backup_target NOT NULL,
    status      backup_status NOT NULL,
    started_at  timestamptz NOT NULL,
    finished_at timestamptz NOT NULL,
    -- restic snapshot id (hex).
    snapshot_id text CHECK (snapshot_id ~ '^[0-9a-f]{8,64}$'),
    bytes       bigint CHECK (bytes >= 0),
    -- A fixed code such as `restic_backup`, never tool output.
    error_kind  text CHECK (error_kind ~ '^[a-z0-9_]{1,64}$'),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    CHECK (finished_at >= started_at),
    CHECK ((status = 'failed') = (error_kind IS NOT NULL))
);
CREATE INDEX backup_run_latest_idx ON backup_run (kind, target, status, finished_at DESC);
CREATE TRIGGER backup_run_no_update
    BEFORE UPDATE OR DELETE ON backup_run
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
GRANT SELECT ON backup_run TO dentalicord_app;

-- Printed on the backup SOP (OPS-06, D-088).
ALTER TABLE practice_settings
    ADD COLUMN backup_offsite_provider text NOT NULL DEFAULT '',
    ADD COLUMN key_holders text NOT NULL DEFAULT '';

-- Register import (Phase A). Rows and issues name sheet, row, field and rule: never a
-- source value (D-074).
CREATE TYPE import_mode AS ENUM ('dry_run', 'apply');

CREATE TABLE import_run (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- File name only (no directory) and the SHA-256 of the file.
    source_file text NOT NULL,
    source_hash text NOT NULL CHECK (source_hash ~ '^[0-9a-f]{64}$'),
    mode        import_mode NOT NULL,
    started_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    counts      jsonb NOT NULL DEFAULT '{}'
);

CREATE TABLE import_issue (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    import_run_id bigint NOT NULL REFERENCES import_run (id),
    sheet         text NOT NULL,
    row_no        int NOT NULL,
    field         text NOT NULL,
    rule          text NOT NULL,
    severity      text NOT NULL,
    code          text NOT NULL,
    patient_id    bigint REFERENCES patient (id)
);
CREATE INDEX import_issue_run_idx ON import_issue (import_run_id);

-- Which source row became which patient. A row is identified by the hash of its cells,
-- so re-running the import skips rows already imported and reports changed ones.
CREATE TABLE import_row (
    sheet         text NOT NULL,
    row_hash      text NOT NULL CHECK (row_hash ~ '^[0-9a-f]{64}$'),
    legacy_no     int,
    patient_id    bigint NOT NULL REFERENCES patient (id),
    import_run_id bigint NOT NULL REFERENCES import_run (id),
    PRIMARY KEY (sheet, row_hash)
);
CREATE INDEX import_row_legacy_idx ON import_row (sheet, legacy_no);

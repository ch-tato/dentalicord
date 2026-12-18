-- M5: issued documents (DATA_MODEL §2.9; D-033–D-035, D-059, DOC-01–05, DOC-11, D-087).
--
-- A document is issued once: its printed values are frozen in `snapshot` and its PDF is
-- stored. Reprints return the stored PDF. Only the void fields (and, for an updated
-- nota, the replaced fields) ever change.

CREATE TYPE document_type AS ENUM (
    'nota', 'resep', 'surat_sakit', 'consent', 'visit_summary',
    'surat_rekom', 'nota_bpjs', 'tt_protesa', 'surat_rujukan'
);
CREATE TYPE document_status AS ENUM ('issued', 'void');
CREATE TYPE sick_leave_purpose AS ENUM ('work', 'school');

CREATE TABLE document (
    id                   bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    type                 document_type NOT NULL,
    -- `<PREFIX>/<YYYY>/<NNNNN>` (D-035); none for a visit summary.
    number               text CHECK (number ~ '^[A-Z]+/[0-9]{4}/[0-9]{5}$'),
    year                 int CHECK (year BETWEEN 2000 AND 2999),
    seq                  int CHECK (seq >= 1),
    patient_id           bigint NOT NULL REFERENCES patient (id),
    visit_id             bigint REFERENCES visit (id),
    -- The revision the content came from (resep, consent, visit summary).
    revision_id          bigint REFERENCES visit_revision (id),
    invoice_id           bigint REFERENCES invoice (id),
    language             text NOT NULL DEFAULT 'id' CHECK (language IN ('id', 'en')),
    -- Every printed value, labels included.
    snapshot             jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    -- SHA-256 of the content part of the snapshot (no identity, no number, no date):
    -- a different hash means the record changed after printing.
    content_hash         text NOT NULL CHECK (content_hash ~ '^[0-9a-f]{64}$'),
    pdf_storage_key      text NOT NULL CHECK (pdf_storage_key ~ '^[0-9a-f]{64}$'),
    issued_at            timestamptz NOT NULL DEFAULT now(),
    issued_by            bigint NOT NULL REFERENCES app_user (id),
    status               document_status NOT NULL DEFAULT 'issued',
    -- An updated nota (same number) replaces the earlier one, which stays retrievable.
    replaced_at          timestamptz,
    replaced_by          bigint REFERENCES document (id),
    voided_at            timestamptz,
    voided_by            bigint REFERENCES app_user (id),
    -- Typed by Admin, or copied from the invoice's void reason.
    void_reason          text CHECK (char_length(void_reason) BETWEEN 1 AND 500),
    -- Voided by the app because the record changed after printing (D-087).
    void_auto            boolean NOT NULL DEFAULT false,
    -- The "BATAL" copy, rendered the first time it is asked for.
    void_pdf_storage_key text CHECK (void_pdf_storage_key ~ '^[0-9a-f]{64}$'),
    CHECK ((type = 'visit_summary') = (number IS NULL)),
    CHECK ((number IS NULL) = (year IS NULL) AND (year IS NULL) = (seq IS NULL)),
    CHECK (type <> 'nota' OR invoice_id IS NOT NULL),
    CHECK (type NOT IN ('resep', 'consent', 'visit_summary') OR revision_id IS NOT NULL),
    CHECK (replaced_by IS NULL OR replaced_at IS NOT NULL),
    CHECK (replaced_at IS NULL OR type = 'nota'),
    CHECK ((status = 'void') = (voided_at IS NOT NULL)),
    CHECK ((voided_at IS NULL) = (voided_by IS NULL)),
    CHECK (voided_at IS NULL OR void_auto OR void_reason IS NOT NULL),
    CHECK (voided_at IS NOT NULL OR (void_reason IS NULL AND NOT void_auto)),
    CHECK (void_pdf_storage_key IS NULL OR voided_at IS NOT NULL)
);
-- One current document per number; an updated nota's earlier copies are marked replaced.
CREATE UNIQUE INDEX document_number_idx ON document (type, year, seq)
    WHERE number IS NOT NULL AND replaced_at IS NULL;
-- One issued summary per revision.
CREATE UNIQUE INDEX document_summary_idx ON document (revision_id)
    WHERE type = 'visit_summary' AND status = 'issued';
CREATE INDEX document_patient_idx ON document (patient_id, issued_at DESC);
CREATE INDEX document_visit_idx ON document (visit_id, issued_at DESC);
CREATE INDEX document_invoice_idx ON document (invoice_id);

-- Insert-only except: void once, replace once, the BATAL copy's key once.
CREATE FUNCTION document_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    mutable text[] := ARRAY['status', 'voided_at', 'voided_by', 'void_reason', 'void_auto',
                            'void_pdf_storage_key', 'replaced_at', 'replaced_by'];
BEGIN
    IF (to_jsonb(NEW) - mutable) IS DISTINCT FROM (to_jsonb(OLD) - mutable) THEN
        RAISE EXCEPTION 'an issued document is immutable' USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.voided_at IS NOT NULL AND
       (NEW.status, NEW.voided_at, NEW.voided_by, NEW.void_reason, NEW.void_auto)
       IS DISTINCT FROM (OLD.status, OLD.voided_at, OLD.voided_by, OLD.void_reason, OLD.void_auto) THEN
        RAISE EXCEPTION 'document is void' USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.void_pdf_storage_key IS NOT NULL AND
       NEW.void_pdf_storage_key IS DISTINCT FROM OLD.void_pdf_storage_key THEN
        RAISE EXCEPTION 'void copy already stored' USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.replaced_at IS NOT NULL AND NEW.replaced_at IS DISTINCT FROM OLD.replaced_at THEN
        RAISE EXCEPTION 'document already replaced' USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.replaced_by IS NOT NULL AND NEW.replaced_by IS DISTINCT FROM OLD.replaced_by THEN
        RAISE EXCEPTION 'document already replaced' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER document_immutable BEFORE UPDATE ON document
    FOR EACH ROW EXECUTE FUNCTION document_guard();
CREATE TRIGGER document_no_delete BEFORE DELETE ON document
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER document_no_truncate BEFORE TRUNCATE ON document
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- The data of a sick-leave letter (D-059): the dates and days are printed.
CREATE TABLE sick_leave (
    document_id bigint PRIMARY KEY REFERENCES document (id),
    purpose     sick_leave_purpose NOT NULL,
    start_date  date NOT NULL,
    end_date    date NOT NULL,
    days        int NOT NULL CHECK (days BETWEEN 1 AND 30),
    -- Inclusive: 2 days from 10-12 end on 11-12.
    CHECK (end_date = start_date + days - 1)
);
CREATE TRIGGER sick_leave_insert_only BEFORE UPDATE OR DELETE ON sick_leave
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER sick_leave_no_truncate BEFORE TRUNCATE ON sick_leave
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- The documents table links to the revision instead (a finalized revision never changes,
-- so it could not take a link written after printing).
ALTER TABLE consent DROP COLUMN document_id;
ALTER TABLE prescription DROP COLUMN document_id;

GRANT SELECT, INSERT ON document, sick_leave TO dentalicord_app;
GRANT UPDATE (status, voided_at, voided_by, void_reason, void_auto, void_pdf_storage_key,
              replaced_at, replaced_by) ON document TO dentalicord_app;

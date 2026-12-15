-- M3: visit record steps 3.1–3.4, odontogram, attachments (DATA_MODEL §2.6, §2.7;
-- D-014, D-017, D-018, D-038, D-075–D-078).

-- FDI tooth numbers: permanent 11–18 … 41–48, primary 51–55 … 81–85 (D-017).
CREATE DOMAIN fdi_tooth AS smallint CHECK (
    (VALUE / 10 BETWEEN 1 AND 4 AND VALUE % 10 BETWEEN 1 AND 8)
    OR (VALUE / 10 BETWEEN 5 AND 8 AND VALUE % 10 BETWEEN 1 AND 5)
);
-- Surfaces in the fixed order M, O, D, V, L; never empty (no surfaces = NULL).
CREATE DOMAIN tooth_surfaces AS text CHECK (VALUE ~ '^M?O?D?V?L?$' AND VALUE <> '');

CREATE TYPE visit_status AS ENUM ('draft', 'finalized');
CREATE TYPE complaint_status AS ENUM ('new', 'old');
CREATE TYPE ohis_category AS ENUM ('good', 'fair', 'poor');
CREATE TYPE tooth_arrow AS ENUM ('left', 'right', 'rotate_left', 'rotate_right');
CREATE TYPE attachment_kind AS ENUM (
    'xray_periapical', 'xray_panoramic', 'lab_result', 'intraoral_photo',
    'extraoral_photo', 'signed_document_scan', 'other'
);

-- Visit header: immutable after creation except `current_revision_id`.
CREATE SEQUENCE visit_no_seq;
CREATE TABLE visit (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    visit_no            bigint NOT NULL UNIQUE DEFAULT nextval('visit_no_seq'),
    patient_id          bigint NOT NULL REFERENCES patient (id),
    queue_entry_id      bigint UNIQUE REFERENCES queue_entry (id),
    visit_at            timestamptz NOT NULL DEFAULT now(),
    is_late_entry       boolean NOT NULL DEFAULT false,
    insurance_status    insurance_status NOT NULL,
    current_revision_id bigint,
    legacy_source       text,
    legacy_data         jsonb,
    created_at          timestamptz NOT NULL DEFAULT now(),
    created_by          bigint REFERENCES app_user (id)
);
CREATE INDEX visit_patient_idx ON visit (patient_id, visit_at DESC);

CREATE TABLE visit_revision (
    id                     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    visit_id               bigint NOT NULL REFERENCES visit (id),
    revision_no            int NOT NULL CHECK (revision_no >= 1),
    status                 visit_status NOT NULL DEFAULT 'draft',
    amendment_reason       text CHECK (char_length(amendment_reason) BETWEEN 1 AND 1000),
    is_late_correction     boolean NOT NULL DEFAULT false,
    correction_approved_by bigint REFERENCES app_user (id),
    correction_approved_at timestamptz,
    finalized_at           timestamptz,
    -- NULL with finalized_at set = finalized by the system (auto-finalize, D-038).
    finalized_by           bigint REFERENCES app_user (id),
    next_visit_plan        text,
    next_visit_date        date,
    created_at             timestamptz NOT NULL DEFAULT now(),
    created_by             bigint REFERENCES app_user (id),
    updated_at             timestamptz NOT NULL DEFAULT now(),
    updated_by             bigint REFERENCES app_user (id),
    UNIQUE (visit_id, revision_no),
    CHECK (revision_no = 1 OR amendment_reason IS NOT NULL),
    CHECK ((status = 'finalized') = (finalized_at IS NOT NULL)),
    CHECK (NOT is_late_correction OR correction_approved_by IS NOT NULL),
    CHECK ((correction_approved_by IS NULL) = (correction_approved_at IS NULL))
);
-- Only one draft revision per visit (DATA_MODEL §5).
CREATE UNIQUE INDEX visit_revision_one_draft ON visit_revision (visit_id) WHERE status = 'draft';

ALTER TABLE visit ADD CONSTRAINT visit_current_revision_fk
    FOREIGN KEY (current_revision_id) REFERENCES visit_revision (id);

-- The header never changes except which revision is current.
CREATE FUNCTION visit_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.visit_no, NEW.patient_id, NEW.queue_entry_id, NEW.visit_at,
        NEW.is_late_entry, NEW.insurance_status, NEW.legacy_source, NEW.legacy_data,
        NEW.created_at, NEW.created_by)
       IS DISTINCT FROM
       (OLD.id, OLD.visit_no, OLD.patient_id, OLD.queue_entry_id, OLD.visit_at,
        OLD.is_late_entry, OLD.insurance_status, OLD.legacy_source, OLD.legacy_data,
        OLD.created_at, OLD.created_by) THEN
        RAISE EXCEPTION 'visit header is immutable' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER visit_immutable BEFORE UPDATE ON visit
    FOR EACH ROW EXECUTE FUNCTION visit_guard();

-- A finalized revision never changes; a draft may be edited or finalized.
CREATE FUNCTION visit_revision_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status = 'finalized' THEN
        RAISE EXCEPTION 'finalized revision is immutable' USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.visit_id <> OLD.visit_id OR NEW.revision_no <> OLD.revision_no THEN
        RAISE EXCEPTION 'revision identity is immutable' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER visit_revision_immutable BEFORE UPDATE ON visit_revision
    FOR EACH ROW EXECUTE FUNCTION visit_revision_guard();

-- Nothing clinical is deleted, not even by the owner role.
CREATE TRIGGER visit_no_delete BEFORE DELETE ON visit
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_no_truncate BEFORE TRUNCATE ON visit
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_revision_no_delete BEFORE DELETE ON visit_revision
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_revision_no_truncate BEFORE TRUNCATE ON visit_revision
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- Children of a revision may change only while it is a draft.
CREATE FUNCTION revision_is_draft(rev bigint) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT status = 'draft' FROM visit_revision WHERE id = rev
$$;

CREATE FUNCTION visit_child_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    rev bigint;
BEGIN
    IF TG_OP = 'DELETE' THEN
        rev := OLD.revision_id;
    ELSE
        rev := NEW.revision_id;
        IF TG_OP = 'UPDATE' AND NEW.revision_id <> OLD.revision_id THEN
            RAISE EXCEPTION 'row cannot move to another revision' USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF NOT coalesce(revision_is_draft(rev), false) THEN
        RAISE EXCEPTION 'revision is finalized' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END $$;

-- 3.1 Anamnesis.
CREATE TABLE anamnesis (
    revision_id              bigint PRIMARY KEY REFERENCES visit_revision (id),
    complaint                text NOT NULL DEFAULT '' CHECK (char_length(complaint) <= 2000),
    since_when               text NOT NULL DEFAULT '' CHECK (char_length(since_when) <= 200),
    cause                    text NOT NULL DEFAULT '' CHECK (char_length(cause) <= 500),
    frequency                text NOT NULL DEFAULT '' CHECK (char_length(frequency) <= 200),
    systemic_disease_history text NOT NULL DEFAULT '' CHECK (char_length(systemic_disease_history) <= 2000),
    complaint_status         complaint_status,
    allergy_confirmed        boolean NOT NULL DEFAULT false,
    allergy_confirmed_at     timestamptz,
    CHECK (allergy_confirmed = (allergy_confirmed_at IS NOT NULL))
);
CREATE TABLE anamnesis_tooth (
    revision_id bigint NOT NULL REFERENCES visit_revision (id),
    tooth_fdi   fdi_tooth NOT NULL,
    PRIMARY KEY (revision_id, tooth_fdi)
);

-- 3.2.1 Extra-oral examination (free text each).
CREATE TABLE extraoral_exam (
    revision_id         bigint PRIMARY KEY REFERENCES visit_revision (id),
    facial_asymmetry    text NOT NULL DEFAULT '' CHECK (char_length(facial_asymmetry) <= 500),
    facial_swelling     text NOT NULL DEFAULT '' CHECK (char_length(facial_swelling) <= 500),
    skin_colour         text NOT NULL DEFAULT '' CHECK (char_length(skin_colour) <= 500),
    temperature         text NOT NULL DEFAULT '' CHECK (char_length(temperature) <= 500),
    lymph_node_swelling text NOT NULL DEFAULT '' CHECK (char_length(lymph_node_swelling) <= 500)
);

-- 3.2.2 Intra-oral examination.
CREATE TABLE intraoral_exam (
    revision_id       bigint PRIMARY KEY REFERENCES visit_revision (id),
    gingiva           text NOT NULL DEFAULT '' CHECK (char_length(gingiva) <= 1000),
    tongue            text NOT NULL DEFAULT '' CHECK (char_length(tongue) <= 1000),
    palate            text NOT NULL DEFAULT '' CHECK (char_length(palate) <= 1000),
    pharynx           text NOT NULL DEFAULT '' CHECK (char_length(pharynx) <= 1000),
    last_scaling_date date
);

-- OHI-S (D-014, D-077): an index tooth is scored for both debris and calculus or neither.
CREATE TABLE ohis_score (
    revision_id  bigint PRIMARY KEY REFERENCES visit_revision (id),
    debris_16b   smallint CHECK (debris_16b BETWEEN 0 AND 3),
    debris_11la  smallint CHECK (debris_11la BETWEEN 0 AND 3),
    debris_26b   smallint CHECK (debris_26b BETWEEN 0 AND 3),
    debris_36l   smallint CHECK (debris_36l BETWEEN 0 AND 3),
    debris_31la  smallint CHECK (debris_31la BETWEEN 0 AND 3),
    debris_46l   smallint CHECK (debris_46l BETWEEN 0 AND 3),
    calculus_16b  smallint CHECK (calculus_16b BETWEEN 0 AND 3),
    calculus_11la smallint CHECK (calculus_11la BETWEEN 0 AND 3),
    calculus_26b  smallint CHECK (calculus_26b BETWEEN 0 AND 3),
    calculus_36l  smallint CHECK (calculus_36l BETWEEN 0 AND 3),
    calculus_31la smallint CHECK (calculus_31la BETWEEN 0 AND 3),
    calculus_46l  smallint CHECK (calculus_46l BETWEEN 0 AND 3),
    di           numeric(3, 2),
    ci           numeric(3, 2),
    ohis         numeric(3, 2),
    category     ohis_category,
    CHECK ((debris_16b IS NULL) = (calculus_16b IS NULL)),
    CHECK ((debris_11la IS NULL) = (calculus_11la IS NULL)),
    CHECK ((debris_26b IS NULL) = (calculus_26b IS NULL)),
    CHECK ((debris_36l IS NULL) = (calculus_36l IS NULL)),
    CHECK ((debris_31la IS NULL) = (calculus_31la IS NULL)),
    CHECK ((debris_46l IS NULL) = (calculus_46l IS NULL)),
    CHECK ((ohis IS NULL) = (category IS NULL))
);

-- Odontogram (D-017, D-075): only teeth changed in this revision, each with its full state.
CREATE TABLE odontogram_tooth (
    revision_id  bigint NOT NULL REFERENCES visit_revision (id),
    tooth_fdi    fdi_tooth NOT NULL,
    has_caries   boolean,
    has_calculus boolean,
    arrow        tooth_arrow,
    PRIMARY KEY (revision_id, tooth_fdi)
);
CREATE TABLE odontogram_entry (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision_id    bigint NOT NULL,
    tooth_fdi      fdi_tooth NOT NULL,
    seq            smallint NOT NULL CHECK (seq >= 1),
    surfaces       tooth_surfaces,
    condition_code text NOT NULL REFERENCES tooth_condition_code (code),
    note           text CHECK (char_length(note) BETWEEN 1 AND 200),
    UNIQUE (revision_id, tooth_fdi, seq),
    FOREIGN KEY (revision_id, tooth_fdi) REFERENCES odontogram_tooth (revision_id, tooth_fdi)
        ON DELETE CASCADE
);

-- Codes that take surfaces need them; the others cannot have any (book p. 13–14).
CREATE FUNCTION odontogram_entry_surfaces() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    takes boolean;
BEGIN
    SELECT takes_surfaces INTO takes FROM tooth_condition_code WHERE code = NEW.condition_code;
    IF takes AND NEW.surfaces IS NULL THEN
        RAISE EXCEPTION 'code needs surfaces' USING ERRCODE = 'check_violation';
    ELSIF NOT takes AND NEW.surfaces IS NOT NULL THEN
        RAISE EXCEPTION 'code takes no surfaces' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER odontogram_entry_surfaces BEFORE INSERT OR UPDATE ON odontogram_entry
    FOR EACH ROW EXECUTE FUNCTION odontogram_entry_surfaces();

-- 3.4 Diagnoses (D-018, D-076).
CREATE TABLE visit_diagnosis (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision_id bigint NOT NULL REFERENCES visit_revision (id),
    seq         smallint NOT NULL CHECK (seq >= 1),
    icd10_code  text REFERENCES icd10_code (code),
    legacy_text text,
    is_primary  boolean NOT NULL DEFAULT false,
    note        text CHECK (char_length(note) BETWEEN 1 AND 500),
    UNIQUE (revision_id, seq),
    -- A code, except on imported visits, which may carry only the legacy text.
    CHECK (icd10_code IS NOT NULL OR legacy_text IS NOT NULL)
);
CREATE UNIQUE INDEX visit_diagnosis_one_primary ON visit_diagnosis (revision_id) WHERE is_primary;
CREATE TABLE visit_diagnosis_tooth (
    diagnosis_id bigint NOT NULL REFERENCES visit_diagnosis (id) ON DELETE CASCADE,
    tooth_fdi    fdi_tooth NOT NULL,
    surfaces     tooth_surfaces,
    PRIMARY KEY (diagnosis_id, tooth_fdi)
);

CREATE FUNCTION visit_diagnosis_tooth_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    d bigint;
BEGIN
    d := CASE WHEN TG_OP = 'DELETE' THEN OLD.diagnosis_id ELSE NEW.diagnosis_id END;
    IF NOT coalesce(
        (SELECT revision_is_draft(revision_id) FROM visit_diagnosis WHERE id = d), true) THEN
        RAISE EXCEPTION 'revision is finalized' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END $$;

-- Draft-only guard on every child table.
CREATE TRIGGER anamnesis_draft_only BEFORE INSERT OR UPDATE OR DELETE ON anamnesis
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER anamnesis_tooth_draft_only BEFORE INSERT OR UPDATE OR DELETE ON anamnesis_tooth
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER extraoral_draft_only BEFORE INSERT OR UPDATE OR DELETE ON extraoral_exam
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER intraoral_draft_only BEFORE INSERT OR UPDATE OR DELETE ON intraoral_exam
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER ohis_draft_only BEFORE INSERT OR UPDATE OR DELETE ON ohis_score
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER odontogram_tooth_draft_only BEFORE INSERT OR UPDATE OR DELETE ON odontogram_tooth
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER odontogram_entry_draft_only BEFORE INSERT OR UPDATE OR DELETE ON odontogram_entry
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER visit_diagnosis_draft_only BEFORE INSERT OR UPDATE OR DELETE ON visit_diagnosis
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER visit_diagnosis_tooth_draft_only
    BEFORE INSERT OR UPDATE OR DELETE ON visit_diagnosis_tooth
    FOR EACH ROW EXECUTE FUNCTION visit_diagnosis_tooth_guard();

-- No TRUNCATE on any clinical table.
CREATE TRIGGER anamnesis_no_truncate BEFORE TRUNCATE ON anamnesis
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER anamnesis_tooth_no_truncate BEFORE TRUNCATE ON anamnesis_tooth
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER extraoral_no_truncate BEFORE TRUNCATE ON extraoral_exam
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER intraoral_no_truncate BEFORE TRUNCATE ON intraoral_exam
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER ohis_no_truncate BEFORE TRUNCATE ON ohis_score
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER odontogram_tooth_no_truncate BEFORE TRUNCATE ON odontogram_tooth
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER odontogram_entry_no_truncate BEFORE TRUNCATE ON odontogram_entry
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_diagnosis_no_truncate BEFORE TRUNCATE ON visit_diagnosis
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_diagnosis_tooth_no_truncate BEFORE TRUNCATE ON visit_diagnosis_tooth
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- Attachments (D-078): the file is immutable; only the archive fields change.
CREATE TABLE attachment (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id     bigint NOT NULL REFERENCES patient (id),
    visit_id       bigint REFERENCES visit (id),
    kind           attachment_kind NOT NULL,
    taken_at       date,
    caption        text CHECK (char_length(caption) BETWEEN 1 AND 500),
    storage_key    text NOT NULL CHECK (storage_key ~ '^[0-9a-f]{64}$'),
    mime           text NOT NULL CHECK (mime IN ('image/jpeg', 'image/png', 'application/pdf')),
    size_bytes     bigint NOT NULL CHECK (size_bytes > 0 AND size_bytes <= 20 * 1024 * 1024),
    width          int,
    height         int,
    created_at     timestamptz NOT NULL DEFAULT now(),
    created_by     bigint REFERENCES app_user (id),
    archived_at    timestamptz,
    archived_by    bigint REFERENCES app_user (id),
    archive_reason text CHECK (char_length(archive_reason) BETWEEN 1 AND 500),
    CHECK ((archived_at IS NULL) = (archived_by IS NULL)),
    CHECK ((archived_at IS NULL) = (archive_reason IS NULL)),
    CHECK ((mime = 'application/pdf') = (width IS NULL)),
    CHECK ((width IS NULL) = (height IS NULL))
);
CREATE INDEX attachment_patient_idx ON attachment (patient_id, created_at DESC);
CREATE INDEX attachment_visit_idx ON attachment (visit_id);
CREATE INDEX attachment_storage_key_idx ON attachment (storage_key);
CREATE TRIGGER attachment_no_delete BEFORE DELETE ON attachment
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER attachment_no_truncate BEFORE TRUNCATE ON attachment
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- Clinic logo (D-078), stored like attachments.
ALTER TABLE practice_settings
    ADD COLUMN logo_storage_key text CHECK (logo_storage_key ~ '^[0-9a-f]{64}$'),
    ADD COLUMN logo_mime text CHECK (logo_mime IN ('image/jpeg', 'image/png')),
    ADD CONSTRAINT practice_settings_logo CHECK ((logo_storage_key IS NULL) = (logo_mime IS NULL));

-- Runtime role.
GRANT SELECT, INSERT ON visit TO dentalicord_app;
GRANT UPDATE (current_revision_id) ON visit TO dentalicord_app;
GRANT USAGE ON SEQUENCE visit_no_seq TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE ON visit_revision TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON
    anamnesis, anamnesis_tooth, extraoral_exam, intraoral_exam, ohis_score,
    odontogram_tooth, odontogram_entry, visit_diagnosis, visit_diagnosis_tooth
    TO dentalicord_app;
GRANT SELECT, INSERT ON attachment TO dentalicord_app;
GRANT UPDATE (archived_at, archived_by, archive_reason) ON attachment TO dentalicord_app;
-- Admin edits Indonesian labels and the dental shortlists (D-016).
GRANT UPDATE (label_id, is_dental_shortlist) ON icd10_code, icd9cm_code TO dentalicord_app;

-- Reference data, practice settings, patients and the daily queue (M2).

-- Trusted extensions: the database owner may create them. Trigrams find a name with a
-- typo; edit distance ranks the closest spelling first (PAT-06).
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS fuzzystrmatch;

-- One row per loaded reference dataset; a reload of the same file (same hash) is a no-op.
CREATE TABLE ref_dataset (
    kind          text PRIMARY KEY,
    version       text NOT NULL,
    source_sha256 text NOT NULL,
    row_count     int NOT NULL,
    loaded_at     timestamptz NOT NULL DEFAULT now()
);

CREATE TYPE region_level AS ENUM ('province', 'regency', 'district', 'village');

-- Kemendagri region codes (D-011).
CREATE TABLE region (
    code            text PRIMARY KEY,
    name            text NOT NULL,
    level           region_level NOT NULL,
    parent_code     text REFERENCES region (code),
    dataset_version text NOT NULL
);
CREATE INDEX region_parent_idx ON region (parent_code, name);

-- WHO ICD-10 (D-016). Titles come from the official file; labels and the shortlist are
-- editable by Admin.
CREATE TABLE icd10_code (
    code                text PRIMARY KEY,
    title_en            text NOT NULL,
    label_id            text,
    chapter             text NOT NULL,
    is_dental_shortlist bool NOT NULL DEFAULT false,
    is_billable         bool NOT NULL,
    code_set_version    text NOT NULL
);
CREATE INDEX icd10_shortlist_idx ON icd10_code (code) WHERE is_dental_shortlist;

-- CMS ICD-9-CM procedures, final release (D-016).
CREATE TABLE icd9cm_code (
    code                text PRIMARY KEY,
    title_en            text NOT NULL,
    label_id            text,
    chapter             text NOT NULL,
    is_dental_shortlist bool NOT NULL DEFAULT false,
    code_set_version    text NOT NULL
);
CREATE INDEX icd9cm_shortlist_idx ON icd9cm_code (code) WHERE is_dental_shortlist;

CREATE TYPE tooth_code_group AS ENUM ('condition', 'material', 'restoration', 'prosthesis');

-- Odontogram codes from the Kemenkes 2014 book (D-017).
CREATE TABLE tooth_condition_code (
    code           text PRIMARY KEY,
    code_group     tooth_code_group NOT NULL,
    label_id       text NOT NULL,
    label_en       text NOT NULL,
    takes_surfaces bool NOT NULL,
    symbol         text NOT NULL,
    colour         text,
    version        text NOT NULL
);

-- Reference data is written by `ops load-ref` (owner role); the app reads it. Admin edits
-- of labels and shortlists come with the reference screens (M3).
GRANT SELECT ON ref_dataset, region, icd10_code, icd9cm_code, tooth_condition_code TO dentalicord_app;

-- Single row (D-034, D-044).
CREATE TABLE practice_settings (
    id                     int PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    dentist_name           text NOT NULL DEFAULT '',
    sip_number             text NOT NULL DEFAULT '',
    str_number             text NOT NULL DEFAULT '',
    bpjs_facility_code     text NOT NULL DEFAULT '',
    practice_name          text NOT NULL DEFAULT '',
    practice_address       text NOT NULL DEFAULT '',
    practice_city          text NOT NULL DEFAULT '',
    practice_mobile_phone  text NOT NULL DEFAULT '',
    email                  text NOT NULL DEFAULT '',
    office_name            text NOT NULL DEFAULT '',
    office_address         text NOT NULL DEFAULT '',
    office_city            text NOT NULL DEFAULT '',
    office_phone           text NOT NULL DEFAULT '',
    show_office_block      bool NOT NULL DEFAULT true,
    -- Next generated P_<n> (D-007); only ever raised.
    patient_no_next        int NOT NULL DEFAULT 1 CHECK (patient_no_next > 0),
    timezone               text NOT NULL DEFAULT 'Asia/Jakarta',
    privacy_notice_version text NOT NULL DEFAULT 'draft-1',
    updated_at             timestamptz NOT NULL DEFAULT now(),
    updated_by             bigint REFERENCES app_user (id)
);
INSERT INTO practice_settings (id) VALUES (1);
GRANT SELECT, UPDATE ON practice_settings TO dentalicord_app;

CREATE TYPE pronoun AS ENUM ('Tn.', 'Ny.', 'Sdr.', 'Nn.', 'An.', 'By.');
CREATE TYPE sex AS ENUM ('L', 'P');
CREATE TYPE insurance_status AS ENUM ('BPJS', 'UMUM');
CREATE TYPE identity_change AS ENUM ('create', 'update', 'correction');
CREATE TYPE parent_relationship AS ENUM ('mother', 'father');

CREATE TABLE patient (
    id                     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Also the No. RM (D-007); never reused.
    patient_no             text NOT NULL UNIQUE CHECK (patient_no ~ '^P_[0-9]+$'),
    legacy_patient_no      text,
    current_version_id     bigint,
    -- Imported with required fields missing (D-006); validation relaxed until completed.
    needs_completion       bool NOT NULL DEFAULT false,
    privacy_consent_at     timestamptz,
    privacy_consent_by     bigint REFERENCES app_user (id),
    privacy_notice_version text,
    archived_at            timestamptz,
    archived_by            bigint REFERENCES app_user (id),
    archive_reason         text,
    merged_into_id         bigint REFERENCES patient (id),
    created_at             timestamptz NOT NULL DEFAULT now(),
    created_by             bigint REFERENCES app_user (id),
    CHECK ((archived_at IS NULL) = (archived_by IS NULL)),
    CHECK (merged_into_id IS NULL OR archived_at IS NOT NULL),
    CHECK (merged_into_id IS DISTINCT FROM id)
);

-- Immutable identity history: every edit is a new row (D-047). Identifiers are encrypted
-- with a blind index (D-050).
CREATE TABLE patient_version (
    id                        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id                bigint NOT NULL REFERENCES patient (id),
    version_no                int NOT NULL,
    change_kind               identity_change NOT NULL,
    -- A correction more than 2×24 h after the identity's first save (D-049); it is
    -- written only once approved, so it always has an approver.
    is_late_correction        bool NOT NULL DEFAULT false,
    correction_approved_by    bigint REFERENCES app_user (id),
    correction_approved_at    timestamptz,
    nik_enc                   bytea,
    nik_bidx                  bytea,
    parent_nik_enc            bytea,
    parent_nik_bidx           bytea,
    parent_nik_relationship   parent_relationship,
    bpjs_no_enc               bytea,
    bpjs_no_bidx              bytea,
    bpjs_faskes_name          text,
    -- Nullable only for imported patients that need completion.
    pronoun                   pronoun,
    full_name                 text NOT NULL CHECK (length(full_name) BETWEEN 1 AND 200),
    sex                       sex,
    insurance_status          insurance_status,
    dob                       date,
    dob_is_estimated          bool NOT NULL DEFAULT false,
    occupation                text,
    addr_street               text,
    addr_rt                   text,
    addr_rw                   text,
    addr_village_code         text REFERENCES region (code),
    addr_postal_code          text,
    head_of_family_name       text,
    head_of_family_occupation text,
    phone_enc                 bytea,
    phone_bidx                bytea,
    emergency_name            text,
    emergency_relationship    text,
    emergency_phone_enc       bytea,
    emergency_phone_bidx      bytea,
    ihs_number                text,
    change_reason             text,
    created_at                timestamptz NOT NULL DEFAULT now(),
    created_by                bigint REFERENCES app_user (id),
    UNIQUE (patient_id, version_no),
    CHECK ((nik_enc IS NULL) = (nik_bidx IS NULL)),
    CHECK ((parent_nik_enc IS NULL) = (parent_nik_bidx IS NULL)),
    CHECK ((parent_nik_bidx IS NULL) = (parent_nik_relationship IS NULL)),
    CHECK ((bpjs_no_enc IS NULL) = (bpjs_no_bidx IS NULL)),
    CHECK ((phone_enc IS NULL) = (phone_bidx IS NULL)),
    CHECK ((emergency_phone_enc IS NULL) = (emergency_phone_bidx IS NULL)),
    CHECK (change_kind <> 'correction' OR change_reason IS NOT NULL),
    CHECK (NOT is_late_correction OR change_kind = 'correction'),
    CHECK (is_late_correction = (correction_approved_by IS NOT NULL)),
    CHECK ((correction_approved_by IS NULL) = (correction_approved_at IS NULL))
);
CREATE INDEX patient_version_patient_idx ON patient_version (patient_id, version_no);
CREATE INDEX patient_version_name_trgm ON patient_version USING gin (lower(full_name) gin_trgm_ops);
CREATE INDEX patient_version_dob_idx ON patient_version (dob);
CREATE INDEX patient_version_nik_idx ON patient_version (nik_bidx) WHERE nik_bidx IS NOT NULL;
CREATE INDEX patient_version_parent_nik_idx ON patient_version (parent_nik_bidx) WHERE parent_nik_bidx IS NOT NULL;
CREATE INDEX patient_version_bpjs_idx ON patient_version (bpjs_no_bidx) WHERE bpjs_no_bidx IS NOT NULL;
CREATE INDEX patient_version_phone_idx ON patient_version (phone_bidx) WHERE phone_bidx IS NOT NULL;
CREATE INDEX patient_version_em_phone_idx ON patient_version (emergency_phone_bidx) WHERE emergency_phone_bidx IS NOT NULL;

ALTER TABLE patient ADD CONSTRAINT patient_current_version_fk
    FOREIGN KEY (current_version_id) REFERENCES patient_version (id);
ALTER TABLE audit_log ADD CONSTRAINT audit_log_patient_fk
    FOREIGN KEY (patient_id) REFERENCES patient (id);
CREATE INDEX patient_no_trgm ON patient USING gin (lower(patient_no) gin_trgm_ops);

-- Own NIK or a parent's NIK (D-058), unless the patient is an import needing completion.
CREATE FUNCTION patient_version_requires_nik() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.nik_bidx IS NULL AND NEW.parent_nik_bidx IS NULL
       AND NOT (SELECT needs_completion FROM patient WHERE id = NEW.patient_id) THEN
        RAISE EXCEPTION 'patient % needs a NIK or a parent''s NIK', NEW.patient_id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER patient_version_nik_required
    BEFORE INSERT ON patient_version
    FOR EACH ROW EXECUTE FUNCTION patient_version_requires_nik();

-- Insert-only except the key rotation of encrypted columns (D-067, owner role).
CREATE FUNCTION patient_version_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    mutable text[] := ARRAY['nik_enc', 'nik_bidx', 'parent_nik_enc', 'parent_nik_bidx', 'bpjs_no_enc',
        'bpjs_no_bidx', 'phone_enc', 'phone_bidx', 'emergency_phone_enc',
        'emergency_phone_bidx'];
BEGIN
    IF (to_jsonb(NEW) - mutable) IS DISTINCT FROM (to_jsonb(OLD) - mutable) THEN
        RAISE EXCEPTION 'patient_version rows are immutable'
            USING ERRCODE = 'restrict_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER patient_version_immutable
    BEFORE UPDATE ON patient_version
    FOR EACH ROW EXECUTE FUNCTION patient_version_guard();
CREATE TRIGGER patient_version_no_delete
    BEFORE DELETE ON patient_version
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER patient_version_no_truncate
    BEFORE TRUNCATE ON patient_version
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

GRANT SELECT, INSERT ON patient TO dentalicord_app;
GRANT UPDATE (current_version_id, needs_completion, privacy_consent_at, privacy_consent_by,
              privacy_notice_version, archived_at, archived_by, archive_reason, merged_into_id)
    ON patient TO dentalicord_app;
GRANT SELECT, INSERT ON patient_version TO dentalicord_app;

CREATE TYPE correction_request_status AS ENUM ('pending', 'approved', 'rejected');

-- A late identity correction by Assistant waiting for Admin (facility head) approval
-- (D-049). The proposed identity is one encrypted JSON value: it holds identifiers.
CREATE TABLE patient_correction_request (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id          bigint NOT NULL REFERENCES patient (id),
    -- Approval applies only while this is still the current version.
    based_on_version_id bigint NOT NULL REFERENCES patient_version (id),
    proposed_enc        bytea NOT NULL,
    changed_fields      text[] NOT NULL,
    reason              text NOT NULL CHECK (length(reason) BETWEEN 1 AND 1000),
    status              correction_request_status NOT NULL DEFAULT 'pending',
    requested_at        timestamptz NOT NULL DEFAULT now(),
    requested_by        bigint NOT NULL REFERENCES app_user (id),
    reviewed_at         timestamptz,
    reviewed_by         bigint REFERENCES app_user (id),
    result_version_id   bigint REFERENCES patient_version (id),
    CHECK ((status = 'pending') = (reviewed_at IS NULL)),
    CHECK ((reviewed_at IS NULL) = (reviewed_by IS NULL)),
    CHECK ((status = 'approved') = (result_version_id IS NOT NULL))
);
-- One open request per patient.
CREATE UNIQUE INDEX patient_correction_pending_idx ON patient_correction_request (patient_id)
    WHERE status = 'pending';
GRANT SELECT, INSERT ON patient_correction_request TO dentalicord_app;
GRANT UPDATE (status, reviewed_at, reviewed_by, result_version_id)
    ON patient_correction_request TO dentalicord_app;

-- Allergies (D-013): a change is a new row; an ended allergy keeps its row.
CREATE TABLE patient_allergy (
    id                bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id        bigint NOT NULL REFERENCES patient (id),
    allergen          text NOT NULL CHECK (length(allergen) BETWEEN 1 AND 200),
    reaction          text,
    notes             text,
    recorded_visit_id bigint,
    ended_at          timestamptz,
    ended_by          bigint REFERENCES app_user (id),
    ended_reason      text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    created_by        bigint REFERENCES app_user (id)
);
CREATE INDEX patient_allergy_active_idx ON patient_allergy (patient_id) WHERE ended_at IS NULL;
GRANT SELECT, INSERT ON patient_allergy TO dentalicord_app;
GRANT UPDATE (ended_at, ended_by, ended_reason) ON patient_allergy TO dentalicord_app;

CREATE TYPE allergy_status AS ENUM ('unknown', 'none_known', 'has_allergies');

-- History of the explicit status; the latest row is current. No row = not asked.
CREATE TABLE patient_allergy_status (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id  bigint NOT NULL REFERENCES patient (id),
    status      allergy_status NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    recorded_by bigint REFERENCES app_user (id)
);
CREATE INDEX patient_allergy_status_idx ON patient_allergy_status (patient_id, id DESC);
GRANT SELECT, INSERT ON patient_allergy_status TO dentalicord_app;

CREATE TYPE queue_channel AS ENUM ('online', 'offline', 'self_registration');
CREATE TYPE queue_status AS ENUM ('waiting', 'called', 'in_treatment', 'done', 'skipped', 'cancelled');

CREATE TABLE queue_entry (
    id                     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Practice-local (WIB) date.
    queue_date             date NOT NULL,
    queue_no               int NOT NULL CHECK (queue_no > 0),
    patient_id             bigint NOT NULL REFERENCES patient (id),
    channel                queue_channel NOT NULL,
    status                 queue_status NOT NULL DEFAULT 'waiting',
    visit_insurance_status insurance_status NOT NULL,
    arrived_at             timestamptz,
    called_at              timestamptz,
    started_at             timestamptz,
    finished_at            timestamptz,
    appointment_id         bigint,
    created_at             timestamptz NOT NULL DEFAULT now(),
    created_by             bigint REFERENCES app_user (id),
    UNIQUE (queue_date, queue_no)
);
-- A patient is in a day's queue at most once until served or cancelled.
CREATE UNIQUE INDEX queue_entry_open_idx ON queue_entry (queue_date, patient_id)
    WHERE status NOT IN ('done', 'cancelled');
GRANT SELECT, INSERT, UPDATE ON queue_entry TO dentalicord_app;

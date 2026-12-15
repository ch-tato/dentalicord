-- M4: visit record steps 3.5–3.8, lifecycle, catalogue, drugs, templates, billing
-- (DATA_MODEL §2.2, §2.6, §2.8, §2.9; D-019–D-025, D-035, D-038, D-049, D-062, D-080–D-084).

CREATE TYPE dosage_form AS ENUM (
    'tablet', 'capsule', 'syrup', 'mouthwash', 'paste', 'spray', 'drops', 'ointment', 'other'
);
CREATE TYPE template_kind AS ENUM ('aftercare', 'tips', 'consent_info');
CREATE TYPE template_topic AS ENUM ('extraction', 'filling', 'scaling', 'ortho', 'prostho', 'other');
CREATE TYPE consent_reason AS ENUM ('flagged_procedure', 'bpjs_self_pay', 'dentist_choice');
CREATE TYPE consent_decision AS ENUM ('agreed', 'refused');
CREATE TYPE dispensing AS ENUM ('in_house', 'pharmacy');
CREATE TYPE invoice_status AS ENUM ('draft', 'issued', 'partially_paid', 'paid', 'void');
CREATE TYPE discount_type AS ENUM ('none', 'percent', 'amount');
CREATE TYPE coverage AS ENUM ('self_pay', 'bpjs');
CREATE TYPE payment_method AS ENUM ('cash', 'bank_transfer', 'qris');

-- --- Reference data maintained by Admin (SET-02) --------------------------------------

-- Procedure catalogue (BIL-01, D-025): prices are suggestions only.
CREATE TABLE price_item (
    id                       bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name                     text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 200),
    category                 text CHECK (char_length(category) BETWEEN 1 AND 100),
    default_icd9cm_code      text REFERENCES icd9cm_code (code),
    requires_written_consent boolean NOT NULL DEFAULT false,
    bpjs_covered             boolean NOT NULL DEFAULT false,
    is_active                boolean NOT NULL DEFAULT true,
    created_at               timestamptz NOT NULL DEFAULT now(),
    created_by               bigint REFERENCES app_user (id),
    updated_at               timestamptz NOT NULL DEFAULT now(),
    updated_by               bigint REFERENCES app_user (id)
);
CREATE UNIQUE INDEX price_item_name_idx ON price_item (lower(name));

-- Suggested-price history: insert-only; the latest row valid on a date applies.
-- A NULL price clears the suggestion.
CREATE TABLE price_item_price (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    price_item_id   bigint NOT NULL REFERENCES price_item (id),
    suggested_price bigint CHECK (suggested_price BETWEEN 0 AND 1000000000),
    valid_from      date NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      bigint REFERENCES app_user (id)
);
CREATE INDEX price_item_price_idx ON price_item_price (price_item_id, valid_from DESC, id DESC);
CREATE TRIGGER price_item_price_insert_only BEFORE UPDATE OR DELETE ON price_item_price
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();

-- Drug list (D-022).
CREATE TABLE drug (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name             text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 200),
    strength         text NOT NULL DEFAULT '' CHECK (char_length(strength) <= 100),
    dosage_form      dosage_form NOT NULL,
    default_signa    text CHECK (char_length(default_signa) BETWEEN 1 AND 200),
    default_quantity int CHECK (default_quantity BETWEEN 1 AND 999),
    kfa_code         text CHECK (char_length(kfa_code) BETWEEN 1 AND 50),
    is_active        boolean NOT NULL DEFAULT true,
    created_at       timestamptz NOT NULL DEFAULT now(),
    created_by       bigint REFERENCES app_user (id),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    updated_by       bigint REFERENCES app_user (id)
);
CREATE UNIQUE INDEX drug_name_idx ON drug (lower(name), lower(strength), dosage_form);

-- Aftercare and tips templates (D-021, D-062).
CREATE TABLE text_template (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind       template_kind NOT NULL,
    topic      template_topic NOT NULL,
    title      text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    body_id    text NOT NULL CHECK (char_length(body_id) BETWEEN 1 AND 2000),
    body_en    text CHECK (char_length(body_en) BETWEEN 1 AND 2000),
    is_active  boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by bigint REFERENCES app_user (id),
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by bigint REFERENCES app_user (id)
);

-- Developer drafts for the dentist's review before go-live (D-062).
INSERT INTO text_template (kind, topic, title, body_id, body_en) VALUES
('aftercare', 'extraction', 'Setelah pencabutan gigi',
 'Gigit kapas selama 30–60 menit. Jangan berkumur, meludah atau menghisap daerah bekas cabut selama 24 jam. Jangan makan atau minum panas selama 2 jam dan kunyah di sisi lain. Minum obat sesuai resep. Jika perdarahan tidak berhenti atau bengkak bertambah, segera hubungi dokter gigi.',
 'Bite on the gauze for 30–60 minutes. Do not rinse, spit or suck on the extraction site for 24 hours. Avoid hot food and drinks for 2 hours and chew on the other side. Take the medicine as prescribed. If bleeding does not stop or swelling increases, contact the dentist.'),
('aftercare', 'filling', 'Setelah penambalan gigi',
 'Jangan makan selama 1 jam setelah penambalan. Hindari menggigit makanan keras dengan gigi yang ditambal selama 24 jam. Gigi bisa sedikit ngilu selama beberapa hari. Jika gigitan terasa mengganjal atau nyeri berlanjut, kembali ke dokter gigi.',
 'Do not eat for 1 hour after the filling. Avoid biting hard food with the filled tooth for 24 hours. The tooth may be slightly sensitive for a few days. If the bite feels high or the pain continues, come back to the dentist.'),
('aftercare', 'scaling', 'Setelah pembersihan karang gigi',
 'Gusi bisa sedikit berdarah atau gigi terasa ngilu selama beberapa hari; ini normal. Sikat gigi dengan lembut dua kali sehari dan gunakan benang gigi. Hindari makanan dan minuman yang sangat panas atau dingin selama 1–2 hari.',
 'The gums may bleed a little or the teeth may feel sensitive for a few days; this is normal. Brush gently twice a day and floss. Avoid very hot or cold food and drinks for 1–2 days.'),
('aftercare', 'ortho', 'Setelah perawatan ortodonti',
 'Gigi bisa terasa nyeri atau longgar selama 3–5 hari setelah kawat dipasang atau diaktifkan. Hindari makanan keras dan lengket. Bersihkan gigi dan kawat setiap selesai makan. Jika kawat lepas atau melukai pipi, hubungi dokter gigi.',
 'The teeth may feel sore or loose for 3–5 days after the brace is placed or adjusted. Avoid hard and sticky food. Clean the teeth and the brace after every meal. If a wire comes loose or hurts the cheek, contact the dentist.'),
('aftercare', 'prostho', 'Setelah pemasangan gigi tiruan',
 'Pakai gigi tiruan sesuai petunjuk dokter gigi. Lepas dan bersihkan setelah makan dan sebelum tidur, lalu rendam dalam air bersih. Mulailah dengan makanan lunak. Jika ada bagian yang menekan atau melukai gusi, kembali ke dokter gigi untuk penyesuaian.',
 'Wear the denture as the dentist instructed. Take it out and clean it after meals and before sleeping, then keep it in clean water. Start with soft food. If any part presses on or hurts the gums, come back to the dentist for an adjustment.'),
('tips', 'other', 'Tips umum',
 'Sikat gigi dua kali sehari dengan pasta gigi berfluoride. Kontrol rutin ke dokter gigi setiap 6 bulan.',
 'Brush twice a day with a fluoride toothpaste. See the dentist for a check-up every 6 months.');

-- --- 3.5–3.7 Clinical content of a revision ---------------------------------------------

-- 3.5 Consent (MR-10; D-019, D-020, D-081): one per revision.
CREATE TABLE consent (
    id                      bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision_id             bigint NOT NULL UNIQUE REFERENCES visit_revision (id),
    procedure_text          text NOT NULL DEFAULT '' CHECK (char_length(procedure_text) <= 2000),
    -- [{item, content, given}] for the 14 items of D-019.
    info_items              jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(info_items) = 'array'),
    required_because        consent_reason NOT NULL,
    signer_name             text NOT NULL DEFAULT '' CHECK (char_length(signer_name) <= 200),
    signer_age              text NOT NULL DEFAULT '' CHECK (char_length(signer_age) <= 20),
    signer_address          text NOT NULL DEFAULT '' CHECK (char_length(signer_address) <= 500),
    signer_relationship     text NOT NULL DEFAULT '' CHECK (char_length(signer_relationship) <= 100),
    bpjs_not_covered        boolean NOT NULL DEFAULT false,
    bpjs_not_covered_reason text CHECK (char_length(bpjs_not_covered_reason) BETWEEN 1 AND 500),
    witness_names           text CHECK (char_length(witness_names) BETWEEN 1 AND 300),
    decision                consent_decision,
    signed_on_paper_at      timestamptz,
    scan_attachment_id      bigint REFERENCES attachment (id),
    -- The issued consent form (M5).
    document_id             bigint,
    CHECK (signed_on_paper_at IS NULL OR decision IS NOT NULL)
);

-- 3.6 Procedures (MR-11; D-016, D-021, D-062).
CREATE TABLE visit_procedure (
    id                     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision_id            bigint NOT NULL REFERENCES visit_revision (id),
    seq                    smallint NOT NULL CHECK (seq >= 1),
    icd9cm_code            text REFERENCES icd9cm_code (code),
    legacy_text            text,
    price_item_id          bigint REFERENCES price_item (id),
    quantity               smallint NOT NULL DEFAULT 1 CHECK (quantity BETWEEN 1 AND 99),
    note                   text CHECK (char_length(note) BETWEEN 1 AND 500),
    aftercare_instructions text CHECK (char_length(aftercare_instructions) BETWEEN 1 AND 2000),
    consent_id             bigint REFERENCES consent (id),
    UNIQUE (revision_id, seq),
    CHECK (icd9cm_code IS NOT NULL OR legacy_text IS NOT NULL)
);
CREATE INDEX visit_procedure_code_idx ON visit_procedure (icd9cm_code);
CREATE TABLE visit_procedure_tooth (
    procedure_id bigint NOT NULL REFERENCES visit_procedure (id) ON DELETE CASCADE,
    tooth_fdi    fdi_tooth NOT NULL,
    surfaces     tooth_surfaces,
    PRIMARY KEY (procedure_id, tooth_fdi)
);

CREATE FUNCTION visit_procedure_tooth_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    p bigint;
BEGIN
    p := CASE WHEN TG_OP = 'DELETE' THEN OLD.procedure_id ELSE NEW.procedure_id END;
    IF NOT coalesce(
        (SELECT revision_is_draft(revision_id) FROM visit_procedure WHERE id = p), true) THEN
        RAISE EXCEPTION 'revision is finalized' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END $$;

-- 3.7 Prescription (MR-12; D-022).
CREATE TABLE prescription (
    revision_id bigint PRIMARY KEY REFERENCES visit_revision (id),
    dispensing  dispensing,
    -- The issued resep (M5).
    document_id bigint
);
CREATE TABLE prescription_item (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision_id   bigint NOT NULL REFERENCES visit_revision (id),
    line_no       smallint NOT NULL CHECK (line_no >= 1),
    drug_id       bigint REFERENCES drug (id),
    drug_name     text NOT NULL CHECK (char_length(drug_name) BETWEEN 1 AND 200),
    strength      text NOT NULL DEFAULT '' CHECK (char_length(strength) <= 100),
    dosage_form   dosage_form NOT NULL,
    quantity      int NOT NULL CHECK (quantity BETWEEN 1 AND 999),
    quantity_unit text CHECK (char_length(quantity_unit) BETWEEN 1 AND 50),
    signa         text NOT NULL CHECK (char_length(signa) BETWEEN 1 AND 200),
    UNIQUE (revision_id, line_no)
);

CREATE TRIGGER consent_draft_only BEFORE INSERT OR UPDATE OR DELETE ON consent
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER visit_procedure_draft_only BEFORE INSERT OR UPDATE OR DELETE ON visit_procedure
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER visit_procedure_tooth_draft_only
    BEFORE INSERT OR UPDATE OR DELETE ON visit_procedure_tooth
    FOR EACH ROW EXECUTE FUNCTION visit_procedure_tooth_guard();
CREATE TRIGGER prescription_draft_only BEFORE INSERT OR UPDATE OR DELETE ON prescription
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();
CREATE TRIGGER prescription_item_draft_only BEFORE INSERT OR UPDATE OR DELETE ON prescription_item
    FOR EACH ROW EXECUTE FUNCTION visit_child_guard();

CREATE TRIGGER consent_no_truncate BEFORE TRUNCATE ON consent
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_procedure_no_truncate BEFORE TRUNCATE ON visit_procedure
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER visit_procedure_tooth_no_truncate BEFORE TRUNCATE ON visit_procedure_tooth
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER prescription_no_truncate BEFORE TRUNCATE ON prescription
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER prescription_item_no_truncate BEFORE TRUNCATE ON prescription_item
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- --- Billing (BIL-02–06; D-023–D-025, D-035, D-082) -----------------------------------------

-- Gapless numbers per document type per year (D-035): the row is locked while issuing.
CREATE TABLE document_sequence (
    type     text NOT NULL CHECK (type IN ('nota', 'resep', 'surat_sakit', 'consent', 'surat_rekom',
                                           'nota_bpjs', 'tt_protesa', 'surat_rujukan')),
    year     int NOT NULL CHECK (year BETWEEN 2000 AND 2999),
    last_seq int NOT NULL CHECK (last_seq >= 0),
    PRIMARY KEY (type, year)
);

CREATE TABLE invoice (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    number           text UNIQUE CHECK (number ~ '^NOTA/[0-9]{4}/[0-9]{5}$'),
    patient_id       bigint NOT NULL REFERENCES patient (id),
    visit_id         bigint REFERENCES visit (id),
    payer_patient_id bigint REFERENCES patient (id),
    status           invoice_status NOT NULL DEFAULT 'draft',
    subtotal         bigint NOT NULL DEFAULT 0 CHECK (subtotal >= 0),
    discount_type    discount_type NOT NULL DEFAULT 'none',
    -- Percent (0–100, two decimals) or amount in rupiah.
    discount_value   numeric(14, 2) NOT NULL DEFAULT 0 CHECK (discount_value >= 0),
    discount_amount  bigint NOT NULL DEFAULT 0,
    total            bigint NOT NULL DEFAULT 0,
    tips             text CHECK (char_length(tips) BETWEEN 1 AND 2000),
    issued_at        timestamptz,
    issued_by        bigint REFERENCES app_user (id),
    voided_at        timestamptz,
    voided_by        bigint REFERENCES app_user (id),
    void_reason      text CHECK (char_length(void_reason) BETWEEN 1 AND 500),
    created_at       timestamptz NOT NULL DEFAULT now(),
    created_by       bigint REFERENCES app_user (id),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    updated_by       bigint REFERENCES app_user (id),
    CHECK (discount_amount BETWEEN 0 AND subtotal),
    CHECK (total = subtotal - discount_amount),
    CHECK (discount_type <> 'percent' OR discount_value <= 100),
    CHECK (discount_type <> 'none' OR discount_value = 0),
    CHECK ((number IS NULL) = (issued_at IS NULL)),
    CHECK ((issued_at IS NULL) = (issued_by IS NULL)),
    -- A draft is never numbered; a void invoice may be a draft that was never issued.
    CHECK (status IN ('draft', 'void') OR issued_at IS NOT NULL),
    CHECK (status <> 'draft' OR issued_at IS NULL),
    CHECK ((status = 'void') = (voided_at IS NOT NULL)),
    CHECK ((voided_at IS NULL) = (voided_by IS NULL)),
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
);
CREATE INDEX invoice_patient_idx ON invoice (patient_id, created_at DESC);
-- One invoice per visit that is not void (D-082).
CREATE UNIQUE INDEX invoice_one_per_visit ON invoice (visit_id) WHERE status <> 'void';

-- Once issued, only the status and void fields change; a void invoice never changes.
CREATE FUNCTION invoice_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status = 'void' THEN
        RAISE EXCEPTION 'void invoice is immutable' USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.status <> 'draft' AND
       (NEW.id, NEW.number, NEW.patient_id, NEW.visit_id, NEW.payer_patient_id, NEW.subtotal,
        NEW.discount_type, NEW.discount_value, NEW.discount_amount, NEW.total, NEW.tips,
        NEW.issued_at, NEW.issued_by, NEW.created_at, NEW.created_by)
       IS DISTINCT FROM
       (OLD.id, OLD.number, OLD.patient_id, OLD.visit_id, OLD.payer_patient_id, OLD.subtotal,
        OLD.discount_type, OLD.discount_value, OLD.discount_amount, OLD.total, OLD.tips,
        OLD.issued_at, OLD.issued_by, OLD.created_at, OLD.created_by) THEN
        RAISE EXCEPTION 'issued invoice is immutable' USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.status = 'draft' AND OLD.status <> 'draft' THEN
        RAISE EXCEPTION 'an issued invoice cannot return to draft' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER invoice_immutable BEFORE UPDATE ON invoice
    FOR EACH ROW EXECUTE FUNCTION invoice_guard();

CREATE TABLE invoice_line (
    id                 bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    invoice_id         bigint NOT NULL REFERENCES invoice (id),
    line_no            smallint NOT NULL CHECK (line_no >= 1),
    description        text NOT NULL CHECK (char_length(description) BETWEEN 1 AND 300),
    -- The procedure the line was made from. No foreign key: a draft procedure can be
    -- removed while the line stays (the line keeps its own description and price).
    visit_procedure_id bigint,
    price_item_id      bigint REFERENCES price_item (id),
    quantity           smallint NOT NULL DEFAULT 1 CHECK (quantity BETWEEN 1 AND 99),
    unit_price         bigint NOT NULL CHECK (unit_price BETWEEN 0 AND 1000000000),
    line_total         bigint NOT NULL,
    coverage           coverage NOT NULL DEFAULT 'self_pay',
    UNIQUE (invoice_id, line_no),
    -- A BPJS-covered line is not charged (D-023, SR-24).
    CHECK (line_total = CASE WHEN coverage = 'bpjs' THEN 0 ELSE quantity * unit_price END)
);

-- Lines change only while their invoice is a draft.
CREATE FUNCTION invoice_line_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    inv bigint;
BEGIN
    inv := CASE WHEN TG_OP = 'DELETE' THEN OLD.invoice_id ELSE NEW.invoice_id END;
    IF TG_OP = 'UPDATE' AND NEW.invoice_id <> OLD.invoice_id THEN
        RAISE EXCEPTION 'line cannot move to another invoice' USING ERRCODE = 'check_violation';
    END IF;
    IF (SELECT status FROM invoice WHERE id = inv) <> 'draft' THEN
        RAISE EXCEPTION 'invoice is issued' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER invoice_line_draft_only BEFORE INSERT OR UPDATE OR DELETE ON invoice_line
    FOR EACH ROW EXECUTE FUNCTION invoice_line_guard();

-- Payments and allocations are insert-only except their void fields (DATA_MODEL §1.3).
CREATE TABLE payment (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    patient_id  bigint NOT NULL REFERENCES patient (id),
    amount      bigint NOT NULL CHECK (amount BETWEEN 1 AND 1000000000),
    method      payment_method NOT NULL,
    paid_on     date NOT NULL,
    reference   text CHECK (char_length(reference) BETWEEN 1 AND 100),
    received_by bigint NOT NULL REFERENCES app_user (id),
    -- Recorded as a deposit (DP) rather than against an invoice.
    is_deposit  boolean NOT NULL DEFAULT false,
    voided_at   timestamptz,
    voided_by   bigint REFERENCES app_user (id),
    void_reason text CHECK (char_length(void_reason) BETWEEN 1 AND 500),
    created_at  timestamptz NOT NULL DEFAULT now(),
    CHECK ((voided_at IS NULL) = (voided_by IS NULL)),
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
);
CREATE INDEX payment_patient_idx ON payment (patient_id, id);

CREATE TABLE payment_allocation (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    payment_id  bigint NOT NULL REFERENCES payment (id),
    invoice_id  bigint NOT NULL REFERENCES invoice (id),
    amount      bigint NOT NULL CHECK (amount > 0),
    -- Applied from the deposit balance when the invoice was issued (D-082).
    from_deposit boolean NOT NULL DEFAULT false,
    voided_at   timestamptz,
    voided_by   bigint REFERENCES app_user (id),
    void_reason text CHECK (char_length(void_reason) BETWEEN 1 AND 500),
    created_at  timestamptz NOT NULL DEFAULT now(),
    created_by  bigint REFERENCES app_user (id),
    CHECK ((voided_at IS NULL) = (voided_by IS NULL)),
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
);
CREATE INDEX payment_allocation_invoice_idx ON payment_allocation (invoice_id);
CREATE INDEX payment_allocation_payment_idx ON payment_allocation (payment_id);

-- Only the void fields change, once.
CREATE FUNCTION void_only_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.voided_at IS NOT NULL THEN
        RAISE EXCEPTION 'row is void' USING ERRCODE = 'check_violation';
    END IF;
    IF (to_jsonb(NEW) - 'voided_at' - 'voided_by' - 'void_reason')
       IS DISTINCT FROM (to_jsonb(OLD) - 'voided_at' - 'voided_by' - 'void_reason') THEN
        RAISE EXCEPTION 'only the void fields can change' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER payment_void_only BEFORE UPDATE ON payment
    FOR EACH ROW EXECUTE FUNCTION void_only_guard();
CREATE TRIGGER payment_allocation_void_only BEFORE UPDATE ON payment_allocation
    FOR EACH ROW EXECUTE FUNCTION void_only_guard();

-- Financial records are never deleted (DATA_MODEL §1.3).
CREATE TRIGGER invoice_no_delete BEFORE DELETE ON invoice
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER payment_no_delete BEFORE DELETE ON payment
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER payment_allocation_no_delete BEFORE DELETE ON payment_allocation
    FOR EACH ROW EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER invoice_no_truncate BEFORE TRUNCATE ON invoice
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER invoice_line_no_truncate BEFORE TRUNCATE ON invoice_line
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER payment_no_truncate BEFORE TRUNCATE ON payment
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();
CREATE TRIGGER payment_allocation_no_truncate BEFORE TRUNCATE ON payment_allocation
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_modification();

-- --- Runtime role -------------------------------------------------------------------------

GRANT SELECT, INSERT, UPDATE ON price_item, drug, text_template TO dentalicord_app;
GRANT SELECT, INSERT ON price_item_price TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON
    consent, visit_procedure, visit_procedure_tooth, prescription, prescription_item
    TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE ON document_sequence TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE ON invoice TO dentalicord_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON invoice_line TO dentalicord_app;
GRANT SELECT, INSERT ON payment, payment_allocation TO dentalicord_app;
GRANT UPDATE (voided_at, voided_by, void_reason) ON payment, payment_allocation TO dentalicord_app;

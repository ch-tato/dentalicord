# Data Model

Logical model for **PostgreSQL 18** (D-052). Types: `int` (`bigint`), `text`, `bool`, `date`, `timestamp` (`timestamptz`, shown in WIB), `money` (`bigint`, whole rupiah), `bytes` (`bytea`), `enum(...)` (PostgreSQL enum or checked text), `json` (`jsonb`, validated document). Every table has `id int PK` unless stated. `created_at`/`created_by` are present on every table and omitted below.

Release tags: tables without a tag are R1 (built). Tables tagged **R2** or **M16** are planned and do not exist in `migrations/` yet. This is the logical model; the SQL in `migrations/` is authoritative where they differ (for example encrypted columns carry an `_enc` suffix). Codes such as `D-052` or `OQ-30` refer to the project's internal decision log and open questions, which are not published.

## 1. Principles

| # | Principle | Source |
| --- | --- | --- |
| 1 | **Clinical records are append-only.** A visit's clinical content belongs to a `visit_revision`. A draft revision is editable (every edit audited); a finalized revision is immutable (enforced by database triggers). A correction creates a new revision with a reason. Nothing clinical is hard-deleted | D-038, D-047 |
| 2 | Patient identity is versioned: edits create a new `patient_version`; the `patient` row points to the current one | D-047 |
| 3 | Financial records are never deleted: invoices and payments are voided with a reason | D-035 |
| 4 | Issued documents store a frozen data snapshot so reprints are identical | D-035 |
| 5 | "Delete" = archive (`archived_at`, `archived_by`, `archive_reason`), Admin only, reversible | D-030 |
| 6 | Code sets (ICD-10, ICD-9-CM, odontogram codes, regions) are reference tables with a version, never hand-edited in code | D-016, D-017, D-011 |
| 11 | Events SATUSEHAT needs are written to `outbox_event` in the same transaction as the change; outbox rows hold ids only | D-054 |
| 12 | The runtime database role cannot UPDATE or DELETE insert-only tables (`audit_log`, `patient_version`, `document`, `payment`, `outbox_event` payload columns) | D-052 |
| 7 | No tenant/clinic key (single practice) | D-044 |
| 8 | Free-text clinical fields are stored as entered; no patient data is copied into logs | Brief |
| 9 | NIK, BPJS number and phone numbers are stored as AES-256-GCM ciphertext (`*_enc`, with key id) plus an HMAC blind index (`*_bidx`) for exact-match lookup; never in plaintext | D-050 |
| 10 | Corrections more than 2×24 h after input carry an approval (who, when, reason) | D-049 |

## 2. Entities

### 2.1 Users, settings, audit

**`app_user`**
| Field | Type | Notes |
| --- | --- | --- |
| username | text unique | |
| display_name | text | Printed on audit views, not on documents |
| role | enum(admin, assistant) | D-004 |
| password_hash | text | Argon2id (D-036) |
| totp_secret | text null | Encrypted with the app key |
| totp_enabled | bool | Mandatory for admin |
| recovery_codes | json null | Hashed one-time codes |
| locale | enum(id, en) | Default `id` (D-002) |
| failed_logins / locked_until | int / timestamp null | Lockout (D-036) |
| is_active | bool | Users are deactivated, never deleted |
| last_login_at | timestamp null | |

**`session`**: `token_hash text PK`, `user_id → app_user`, `created_at`, `last_seen_at`, `expires_at`, `user_agent`, `ip`.

**`practice_settings`** (single row): dentist_name, sip_number, str_number, bpjs_facility_code, practice_name, practice_address, practice_city, practice_mobile_phone, email, office_name, office_address, office_city, office_phone (the *puskesmas* "KANTOR" block), show_office_block bool (default true, D-034), logo_attachment_id null, patient_no_next int (D-007), timezone (`Asia/Jakarta`), privacy_notice_version text (D-040); M16: satusehat_org_id, satusehat_location_id, practitioner_ihs_id (D-054).

**`audit_log`** (insert-only; triggers block UPDATE/DELETE)
| Field | Type | Notes |
| --- | --- | --- |
| at | timestamp | |
| user_id | → app_user null | null for public self-registration |
| action | enum(create, view, update, correct, approve_correction, finalize, amend, archive, restore, print, void, export, release_copy, data_request, login, login_failed, logout, approve, reject, import, backup, restore_test, key_rotate, search) | `data_request` = a patient's access/correction/deletion request and its decision (D-040); `search` = a global search (field names of the query kind only, never the query text) or a patient shown in its results (D-099) |
| entity_type / entity_id | text / int | e.g. `visit_revision`, 812 |
| patient_id | → patient null | Enables "who saw this patient" |
| changed_fields | json null | Field **names** only, never values |
| reason | text null | Amendment/void/archive reason |
| ip / user_agent | text | |
| prev_hash / hash | text | Hash chain for tamper evidence |

### 2.2 Reference data

**`region`** (D-011): `code text PK` (Kemendagri), `name`, `level enum(province, regency, district, village)`, `parent_code`, `dataset_version` (decree number + dataset commit, e.g. `Kepmendagri 300.2.2-2430/2025 @ <commit>`).

**`icd10_code`** (D-016): `code text PK`, `title_en`, `label_id null` (Indonesian, dental shortlist only, editable by Admin), `chapter`, `is_dental_shortlist bool` (editable by Admin), `is_billable bool`, `code_set_version text` (`WHO ICD-10 2019`).

**`icd9cm_code`** (D-016): `code text PK` (e.g. `23.09`, `96.54`), `title_en`, `label_id null` (editable by Admin), `chapter`, `is_dental_shortlist bool` (editable by Admin), `code_set_version text` (`CMS ICD-9-CM v32 (FY2015)`, the final release ⚠️ VERIFY exact label at load).

**`tooth_condition_code`** (D-017): `code text PK`, `group enum(condition, material, restoration, prosthesis)`, `label_id` (the book's *arti*), `label_en`, `takes_surfaces bool` (written after `M`/`O`/`D`/`V`/`L`), `symbol text` (SVG id), `colour text null` (colour mode), `version` (`Kemenkes 2014`). See [§4](#4-odontogram-condition-codes).

**`drug`** (D-022): `name` (e.g. `Asam mefenamat`), `strength text` (e.g. `500 mg`), `dosage_form enum(tablet, capsule, syrup, mouthwash, paste, spray, drops, ointment, other)`, `default_signa text null` (e.g. `3 dd I`), `default_quantity int null`, `kfa_code text null` (SATUSEHAT, D-054), `is_active`, `stock_item_id null` (R2).

**`price_item`** (procedure catalogue, D-025): `name`, `category text null`, `default_icd9cm_code → icd9cm_code null`, `requires_written_consent bool` (D-019), `bpjs_covered bool` (default coverage on BPJS visits, D-023), `is_active`. **`price_item_price`**: `price_item_id`, `suggested_price money`, `valid_from date` (history kept; optional: an item may have no price).

**`text_template`** (D-021, D-062): `kind enum(aftercare, tips, consent_info)`, `topic enum(extraction, filling, scaling, ortho, prostho, other)`, `title`, `body_id`, `body_en null`, `is_active`.

**`referral_destination`** (R2, D-060): `facility` (hospital name, seeded from the workbook), `address null`, `is_active`. Doctor names are not stored in the list.

### 2.3 Patients

**`patient`**
| Field | Type | Notes |
| --- | --- | --- |
| patient_no | text unique | `P_<n>`, generated (D-007); also No. RM |
| legacy_patient_no | text null | Original workbook value (D-006) |
| current_version_id | → patient_version | |
| family_id | → family null | R2 (Q12) |
| needs_completion | bool | Imported with missing required fields (D-006) |
| privacy_consent_at | timestamp null | D-040 |
| privacy_consent_by | → app_user null | Staff who recorded it |
| archived_at / archived_by / archive_reason | | D-030 |
| merged_into_id | → patient null | Merge of duplicates |

**`patient_version`** (immutable; one row per identity edit)
| Field | Type | Notes | Source |
| --- | --- | --- | --- |
| patient_id | → patient | | |
| version_no | int | | |
| change_kind | enum(create, update, correction) | D-049 | |
| correction_approved_by / correction_approved_at | → app_user null / timestamp null | Required for corrections > 2×24 h after input | D-049 |
| nik_enc / nik_bidx | bytes null / bytes null | 16-digit NIK, encrypted + blind index. Null only for children without a NIK (then `parent_nik_*` required) or legacy imports | Note 2, D-050, D-058 |
| parent_nik_enc / parent_nik_bidx | bytes null / bytes null | A parent's NIK when the patient has none | D-058 |
| parent_nik_relationship | enum(mother, father) null | | D-058 |
| bpjs_no_enc / bpjs_no_bidx | bytes null / bytes null | 13 digits, nullable | Note 2, D-050 |
| bpjs_faskes_name | text null | Patient's BPJS facility when outside the area | D-061 |
| pronoun | enum(Tn., Ny., Sdr., Nn., An., By.) | | D-008 |
| full_name | text | Without pronoun | Note 2 |
| sex | enum(L, P) | | Note 2 |
| insurance_status | enum(BPJS, UMUM) | Patient default | Note 2, D-012 |
| dob | date | | Note 2 |
| dob_is_estimated | bool | | D-009 |
| occupation | text | | Note 2 |
| addr_street | text | Street, house no. | D-011 |
| addr_rt / addr_rw | text null | | D-011 |
| addr_village_code | → region | Province/regency/district derive from it | D-011 |
| addr_postal_code | text null | | D-011 |
| head_of_family_name | text | Per KK | Note 2 |
| head_of_family_occupation | text | Per KK | Note 2 |
| phone_enc / phone_bidx | bytes / bytes | Normalized `08…` before hashing | Note 2, D-050 |
| emergency_name | text | Also guardian for children | Note 2, D-010 |
| emergency_relationship | text | | D-010 |
| emergency_phone_enc / emergency_phone_bidx | bytes / bytes | | Note 2, D-010, D-050 |
| ihs_number | text null | SATUSEHAT patient ID (M16) | Q43, D-054 |
| change_reason | text null | | |

**`patient_allergy`** (append-only: a change = new row, old row `ended_at` set)
`patient_id`, `allergen text`, `reaction text null`, `notes text null`, `recorded_visit_id null`, `ended_at null`, `ended_reason null`.
**`patient_allergy_status`**: `patient_id`, `status enum(unknown, none_known, has_allergies)`, `recorded_at` (D-013).

**`family`** (R2): `label text`, `payer_patient_id → patient null`.

### 2.4 Self-registration (R2)

**`registration_submission`** (D-027): `submitted_at`, all `patient_version` identity fields (identifiers encrypted as there), `privacy_consent bool`, `requested_visit_date date` (today or later), `status enum(pending, approved, rejected)`, `reviewed_by`, `reviewed_at`, `rejection_reason null`, `approved_patient_id null`, `queue_entry_id null` (created on approval), `status_token_hash` (unguessable status link), `purge_after date null` (rejected + 30 days, D-040).

### 2.5 Queue and appointments

**`queue_entry`**: `date`, `queue_no int` (unique per date), `patient_id`, `channel enum(online, offline, self_registration)`, `status enum(waiting, called, in_treatment, done, skipped, cancelled)`, `visit_insurance_status enum(BPJS, UMUM)`, `arrived_at null`, `called_at null`, `appointment_id null`.

**`appointment`** (R2): `patient_id`, `start_at timestamp`, `duration_min int null` (Q14), `reason text`, `status enum(booked, arrived, no_show, cancelled, completed)`, `source_visit_id null` (*kontrol*).

### 2.6 Visits (append-only)

**`visit`** (header; immutable after creation except `current_revision_id`)
| Field | Type | Notes |
| --- | --- | --- |
| visit_no | int unique | Internal running number |
| patient_id | → patient | |
| queue_entry_id | → queue_entry null | |
| visit_at | timestamp | Real time of the visit |
| is_late_entry | bool | D-042 |
| insurance_status | enum(BPJS, UMUM) | Snapshot (D-012) |
| current_revision_id | → visit_revision | Latest finalized, or the first draft |
| legacy_source | text null | e.g. `workbook:MEDICAL RECORD:row 812` |
| legacy_data | json null | Imported values with no structured home (amount paid, raw teeth text, prescription flag); see the data migration notes (internal) |

**`visit_revision`**
| Field | Type | Notes |
| --- | --- | --- |
| visit_id | → visit | |
| revision_no | int | 1 = original |
| status | enum(draft, finalized) | Finalized rows and all their children are immutable (triggers) |
| amendment_reason | text null | Required for revision > 1 |
| is_late_correction | bool | Created more than 2×24 h after the visit's first save (D-049) |
| correction_approved_by / correction_approved_at | → app_user null / timestamp null | Facility-head approval for late corrections (⚠️ OPEN OQ-30) |
| finalized_at / finalized_by | | Auto-finalize at 23:59 WIB sets `finalized_by` = system |
| next_visit_plan | text null | D-039 |
| next_visit_date | date null | D-039 |

All tables below hang off `visit_revision_id`. An amendment copies every child row of the current revision into the new draft.

**`anamnesis`** (note 3.1): `complaint text`, `since_when text`, `cause text null`, `frequency text null`, `systemic_disease_history text null`, `complaint_status enum(new, old)`, `allergy_confirmed bool`. Affected teeth: **`anamnesis_tooth`** (`tooth_fdi`).

**`extraoral_exam`** (note 3.2.1): `facial_asymmetry text`, `facial_swelling text`, `skin_colour text`, `temperature text`, `lymph_node_swelling text`. (Free text each; ⚠️ structure not specified by the note.)

**`intraoral_exam`** (note 3.2.2): `gingiva text`, `tongue text`, `palate text`, `pharynx text`, `last_scaling_date date null`.

**`ohis_score`** (D-014): `debris_16b`, `debris_11la`, `debris_26b`, `debris_36l`, `debris_31la`, `debris_46l`, `calculus_16b` … `calculus_46l` (each `int 0–3 null`; null = not scored), computed `di`, `ci`, `ohis` (decimal 2), `category enum(good, fair, poor)`.

**`odontogram_entry`** (D-017): `tooth_fdi int` (11–18, 21–28, 31–38, 41–48, 51–55, 61–65, 71–75, 81–85), `seq int` (order within the tooth), `surfaces text null` (subset of `MODVL`, only for codes that take surfaces), `condition_code → tooth_condition_code`, `note text null` (printed in quotes). The tooth's text is generated by the book's notation, e.g. rows (`O`, `cof`), (–, `rct`) → `O cof-rct`.
**`odontogram_tooth`**: `tooth_fdi`, `has_caries bool null`, `has_calculus bool null` (note 3.2.2), `arrow enum(left, right, rotate_left, rotate_right) null` (migration/version/rotation, book p. 19). The current chart = per tooth the rows from the latest finalized revision that charted that tooth.
**`odontogram_exam`** (R2, D-064): `occlusion enum(normal, cross, steep) null`, `torus_palatinus enum(none, small, medium, large, multiple) null`, `torus_mandibularis enum(none, left, right, both) null`, `palate enum(deep, medium, low) null`, `diastema text null`, `anomalous_teeth text null`, `other text null`, `dmf_d / dmf_m / dmf_f int null`, `photos_count int null`, `xray_count int null`, `xray_kinds text null`.

**`visit_diagnosis`** (note 3.4): `icd10_code → icd10_code` (null only on imported visits), `legacy_text text null` (imported visits only), `is_primary bool`, `note text null`. Teeth: **`visit_diagnosis_tooth`** (`tooth_fdi`, `surfaces text null`, e.g. `MO`) (D-018).

**`visit_procedure`** (note 3.6): `icd9cm_code → icd9cm_code` (null only on imported visits), `legacy_text text null` (imported visits only), `price_item_id null`, `quantity int`, `note text null`, `aftercare_instructions text null` (D-021), `consent_id null`. Teeth: **`visit_procedure_tooth`** (`tooth_fdi`, `surfaces text null`).

**`consent`** (note 3.5, D-019, D-020)
| Field | Type | Notes |
| --- | --- | --- |
| procedure_text | text | Procedure(s) consented, as explained |
| info_items | json | `[{item, content, given: bool}]`, the 14 items of D-019 |
| required_because | enum(flagged_procedure, bpjs_self_pay, dentist_choice) | D-019 |
| signer_name / signer_age / signer_address | text | Patient or guardian |
| signer_relationship | text | `self`, parent, … |
| bpjs_not_covered | bool | D-019 |
| bpjs_not_covered_reason | text null | |
| witness_names | text null | |
| decision | enum(agreed, refused) | |
| signed_on_paper_at | timestamp null | D-020 |
| scan_attachment_id | → attachment null | |

**`prescription`** (note 3.7, D-022): `dispensing enum(in_house, pharmacy)`. **`prescription_item`**: `line_no`, `drug_id null`, `drug_name text` (snapshot), `strength text`, `dosage_form`, `quantity int`, `quantity_unit text null` (e.g. bottle), `signa text`.

**`special_form`** (R2, D-031): `form_type enum(ortho, denture, implant, root_canal, oral_surgery)`, `schema_version text`, `data json` (validated against the schema for that type).

### 2.7 Attachments

**`attachment`**: `patient_id`, `visit_id null`, `kind enum(xray_periapical, xray_panoramic, lab_result, intraoral_photo, extraoral_photo, signed_document_scan, other)`, `taken_at date null`, `caption text null`, `storage_key text` (content hash), `mime`, `size_bytes`, `width/height null`, `archived_at null`. Files are immutable.
**`attachment_annotation`** (R2): `attachment_id`, `version int`, `shapes json` (vector overlay), never modifies the image.

### 2.8 Billing

**`invoice`**: `number text null` (assigned at issue, D-035), `patient_id`, `visit_id null`, `payer_patient_id null` (R2 family payer), `status enum(draft, issued, partially_paid, paid, void)`, `subtotal money`, `discount_type enum(none, percent, amount)`, `discount_value decimal`, `discount_amount money`, `total money`, `tips text null`, `issued_at null`, `void_reason null`.
**`invoice_line`**: `line_no`, `description`, `visit_procedure_id null`, `price_item_id null`, `quantity`, `unit_price money`, `line_total money`, `coverage enum(self_pay, bpjs)` (a `bpjs` line has `line_total` 0 and prints "ditanggung BPJS", D-023). `unit_price` is typed or overridden freely by Admin (D-025).
**`payment`**: `patient_id`, `amount money`, `method enum(cash, bank_transfer, qris)`, `paid_at`, `reference text null`, `received_by → app_user`, `is_deposit bool`, `void_reason null`.
**`payment_allocation`**: `payment_id`, `invoice_id`, `amount money` (deposits and partial payments).
**`treatment_plan`** (R2, D-046): `patient_id`, `created_visit_id`, `title`, `status enum(proposed, accepted, in_progress, completed, cancelled)`, `accepted_at null`. **`treatment_plan_stage`**: `seq`, `description`, `estimated_fee money`, `price_item_id null`, `status enum(planned, done, cancelled)`, `done_visit_id null`.

### 2.9 Documents

**`document`**: `type enum(nota, resep, surat_sakit, consent, visit_summary, surat_rekom, nota_bpjs, tt_protesa, surat_rujukan)`, `number text` (`<PREFIX>/<YYYY>/<NNNNN>`, null for visit_summary), `year int`, `seq int`, `patient_id`, `visit_id null`, `issued_at`, `issued_by`, `language enum(id, en)`, `revision_id null` (resep, consent, visit summary), `invoice_id null` (nota), `snapshot json` (all printed values, labels included), `content_hash` (SHA-256 of the content part: no identity, number or date; D-087), `pdf_storage_key`, `status enum(issued, void)`, `void_reason null`, `void_auto bool` (voided because the content changed after printing), `void_pdf_storage_key null` (the "BATAL" copy), `replaced_at null`, `replaced_by null` (an updated nota keeps its number; D-087). Unique (`type`, `year`, `seq`) among documents not replaced; one issued summary per revision.
**`document_sequence`**: `type`, `year`, `last_seq` (locked row per issue).
**`record_release`** (Permenkes 24/2022 Pasal 26): `patient_id`, `released_at`, `recipient_name`, `recipient_relationship`, `basis enum(patient, minor_family, emergency_family, patient_consent)`, `document_id null`, `released_by`.
**`sick_leave`** (D-059): `document_id`, `purpose enum(work, school)`, `start_date date`, `end_date date`, `days int` (computed, inclusive); all three printed.
**`denture_case`** (R2): `patient_id`, `visit_id`, `upper_count int`, `lower_count int`, `upper_right/left int`, `lower_right/left int`, `teeth json` (FDI list), `amount money`, `bpjs_financing money`, `delivered_at null`, documents → `document` (rekom, nota_bpjs, tt_protesa).
**`referral`** (R2): `document_id`, `destination_id`, `destination_doctor text null` (D-060), `provisional_diagnosis text`, `therapy_given text`, `notes text null`.

### 2.10 Stock (R2, D-031)

**`stock_item`**: `name`, `kind enum(drug, material, consumable)`, `unit`, `min_level`, `is_active`. **`stock_movement`**: `stock_item_id`, `qty int` (+/−), `type enum(purchase, usage, dispense, adjustment)`, `batch text null`, `expiry_date date null`, `visit_procedure_id null`, `prescription_item_id null` (in-house dispensing creates the movement automatically), `note`. No consumable sets: procedures do not deduct stock automatically.

### 2.11 Operations

**`import_run`**: `source_file`, `source_hash`, `started_at`, `finished_at`, `mode enum(dry_run, apply)`, `counts json`, `report_storage_key`. **`import_issue`**: `import_run_id`, `sheet`, `row`, `field`, `rule`, `severity enum(info, fixed, needs_review, rejected)` (no patient values; row references only).
**`backup_run`**: `started_at`, `finished_at`, `target enum(local, offsite)`, `status`, `bytes`, `restore_tested_at null`.
**`job`** (D-054): `kind`, `payload json` (ids only), `run_at`, `attempts`, `status enum(pending, running, done, dead)`, `last_error_kind text null`.
**`outbox_event`** (D-054): `event enum(patient_upserted, visit_finalized, visit_amended)`, `entity_id`, `created_at`, `sent_at null`, `attempts`, `last_error_kind null`.
**`satusehat_resource`** (M16): `entity_type`, `entity_id`, `resource_type` (e.g. `Encounter`), `resource_id`, `version`, `synced_at`.

## 3. ERD

```mermaid
erDiagram
    app_user ||--o{ audit_log : writes
    patient ||--|{ patient_version : "identity versions"
    patient ||--o{ patient_allergy : has
    family |o--o{ patient : groups
    region ||--o{ patient_version : "address village"
    patient ||--o{ queue_entry : queued
    patient ||--o{ appointment : books
    patient ||--o{ visit : has
    queue_entry |o--o| visit : opens
    visit ||--|{ visit_revision : "revisions"
    visit_revision ||--o| anamnesis : ""
    visit_revision ||--o| extraoral_exam : ""
    visit_revision ||--o| intraoral_exam : ""
    visit_revision ||--o| ohis_score : ""
    visit_revision ||--o{ odontogram_entry : ""
    visit_revision ||--o{ odontogram_tooth : ""
    tooth_condition_code ||--o{ odontogram_entry : codes
    visit_revision ||--o{ visit_diagnosis : ""
    icd10_code ||--o{ visit_diagnosis : codes
    visit_revision ||--o{ visit_procedure : ""
    icd9cm_code ||--o{ visit_procedure : codes
    price_item ||--o{ visit_procedure : priced
    visit_revision ||--o{ consent : ""
    visit_revision ||--o{ prescription : ""
    prescription ||--|{ prescription_item : lines
    drug |o--o{ prescription_item : ""
    visit_revision ||--o{ special_form : ""
    patient ||--o{ attachment : ""
    visit |o--o{ attachment : ""
    attachment ||--o{ attachment_annotation : ""
    patient ||--o{ invoice : billed
    visit |o--o| invoice : ""
    invoice ||--|{ invoice_line : ""
    patient ||--o{ payment : pays
    payment ||--o{ payment_allocation : ""
    invoice ||--o{ payment_allocation : ""
    patient ||--o{ treatment_plan : ""
    treatment_plan ||--|{ treatment_plan_stage : ""
    patient ||--o{ document : ""
    visit |o--o{ document : ""
    document ||--o| sick_leave : ""
    patient ||--o{ denture_case : ""
    document ||--o| referral : ""
    stock_item ||--o{ stock_movement : ""
```

## 4. Odontogram condition codes

Source: *Panduan Rekam Medik Kedokteran Gigi*, Kemenkes 2014, pages 13–19 (verified 2026-12-13, D-017). Stored in `tooth_condition_code`, so later corrections are data changes.

**Notation (book p. 13–14):** FDI numbering. Surfaces `M` mesial, `O` occlusal, `D` distal, `V` vestibular/buccal/labial, `L` lingual/palatal, written in capitals **before** the code (`O car`, `MO amf`); codes in lower case; several codes on one tooth joined with `-` (`O cof-rct`; `mis-pon-pob`); extra information in quotes (`cfr "½ insisal"`).

**Colours (book p. 13):** black-and-white by default; metal or amalgam = solid black, tooth-coloured = hatched. In colour mode: gold metal = red, amalgam/ordinary metal = black, tooth-coloured restoration = green, fissure sealant = pink. Inlays are drawn like fillings and detailed in the table.

| Code | Group | Meaning (book) | English | Surfaces | Symbol (book p. 17–19) |
| --- | --- | --- | --- | --- | --- |
| `sou` | condition | Gigi sehat, normal, tanpa kelainan | Sound, normal | — | Plain outline |
| `non` | condition | Gigi tidak ada / tidak diketahui | Absent or unknown | — | "NON" above the tooth |
| `une` | condition | Un-erupted (needs X-ray support in adults) | Unerupted | — | "UNE" above |
| `pre` | condition | Partial erupted | Partially erupted | — | "PRE" above |
| `imv` | condition | Impacted visible (impaksi) | Impacted, visible | — | — (table only) |
| `ano` | condition | Anomali (peg shape, rudimentary, supernumerary, fusion …) | Anomaly | — | "ANO" above |
| `dia` | condition | Diastema (ada jarak antar gigi) | Diastema | — | — (table only) |
| `att` | condition | Atrisi | Attrition | — | — (table only) |
| `abr` | condition | Abrasi | Abrasion | — | — (table only) |
| `car` | condition | Caries / karies; same symbol = tambalan sementara | Caries; also temporary filling | required | Outline of the affected surface |
| `cfr` | condition | Crown fracture / fraktur mahkota | Crown fracture | — | `#` over the tooth |
| `nvt` | condition | Gigi non vital | Non-vital | — | Open triangle below the tooth |
| `rrx` | condition | Sisa akar | Retained root | — | `√` over the tooth |
| `mis` | condition | Gigi hilang | Missing | — | `X` over the tooth |
| `amf` | material | Amalgam filling | Amalgam filling | required | Surface filled black |
| `gif` | material | GIC / silika | Glass-ionomer filling | required | Surface hatched (tooth-coloured) |
| `cof` | material | Composite filling | Composite filling | required | Surface hatched / green |
| `fis` | material | Fissure sealant | Fissure sealant | required | Surface hatched / pink |
| `inl` | material | Inlay | Inlay | required | Drawn like a filling |
| `fmc` | restoration | Full metal crown (mahkota logam) | Full metal crown | — | Thick black border |
| `poc` | restoration | Porcelain crown (mahkota porselen) | Porcelain crown | — | Thick border, whole tooth hatched |
| `mpc` | restoration | Metal porcelain crown | Metal-porcelain crown | — | As `poc` |
| `gmc` | restoration | Gold metal crown | Gold crown | — | As `fmc`, red in colour mode |
| `rct` | restoration | Root canal treatment / perawatan saluran akar | Root canal treatment | — | Solid triangle below the tooth |
| `ipx` | restoration | Implan | Implant | — | "IPX" below (with `poc`: `ipx-poc`) |
| `meb` | restoration | Metal bridge (jembatan logam) | Metal bridge | — | Thick borders + connecting bar; also cantilever |
| `pob` | restoration | Porcelain bridge (jembatan porselen) | Porcelain bridge | — | As `meb`, hatched |
| `pon` | restoration | Pontic | Pontic | — | `X` inside the bridge (`mis-pon`) |
| `abu` | restoration | Gigi abutment (gigi penyangga) | Abutment | — | Bridge end tooth |
| `prd` | prosthesis | Partial denture (gigi tiruan sebagian) | Partial denture | — | `X` with "PRD" below |
| `fld` | prosthesis | Full denture (gigi tiruan lengkap) | Full denture | — | `X` with "FLD" below |
| `acr` | prosthesis | Acrylic (e.g. `prd-acr`) | Acrylic | — | Text only |
| `frm` | prosthesis | Frame | Metal frame | — | Text only |

Combined symbols are drawn from their parts: `amf-rct` (black surface + solid triangle), `cof-rct`, `fmc-rct`, `poc-rct`. Migration, version and rotation are arrows (`odontogram_tooth.arrow`), not codes. Per-tooth `has_caries` and `has_calculus` (note 3.2.2) are recorded alongside.

## 5. Integrity rules (enforced in the database)

| Rule | Mechanism |
| --- | --- |
| Finalized revisions and their children cannot change | Triggers reject UPDATE/DELETE where the revision is finalized |
| Only one draft revision per visit | Partial unique index |
| `audit_log`, `patient_version`, `document`, `payment` are insert-only except status/void fields | Triggers + no UPDATE/DELETE grant for the runtime role (D-052) |
| Patient has an own NIK or a parent's NIK (except legacy imports) | Trigger on `patient_version` insert: `nik_bidx` or `parent_nik_bidx` set, unless the patient is flagged `needs_completion` |
| Document numbers gapless per type/year | `document_sequence` row lock in the issuing transaction |
| `patient_no` unique, never reused | Unique index; archived patients keep their number |
| Late corrections have an approver | Check: `is_late_correction` ⇒ `correction_approved_by` not null |
| Money never negative except allocations of refunds | Check constraints |

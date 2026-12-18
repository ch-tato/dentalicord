# Dentalicord full export

**Bahasa Indonesia.** Berkas ini berisi seluruh rekam medis praktik: data pasien
(termasuk NIK, nomor BPJS dan nomor telepon yang sudah didekripsi), kunjungan, tagihan,
semua dokumen yang pernah dicetak, dan semua lampiran. Simpan dan kirimkan hanya dengan
cara yang aman, dan hapus salinan yang tidak diperlukan lagi.

**English.** This file holds the practice's complete records: patient identities (with
NIK, BPJS and phone numbers decrypted), visits, billing, every printed document and every
attachment. Store and transfer it only by secure means; delete copies no longer needed.

## Layout

| Path | Content |
| --- | --- |
| `manifest.json` | Export time, app version, row count per table, number of documents and attachments |
| `data/<table>.json` | Every row of the table as a JSON array of objects, column names as keys |
| `data/<table>.csv` | The same rows as CSV (UTF-8, comma, CRLF, RFC 4180 quoting); JSON values (lists, objects) are written as JSON text |
| `documents/<id>-<number>.pdf` | Every issued document as printed; a voided document also has `-BATAL.pdf`, the copy marked void |
| `attachments/<patient number>/<id>.<ext>` | Every uploaded file, unchanged; `<id>` is the `attachment.id` |
| `settings/logo.<ext>` | The clinic logo, when one is set |

## Notes on the data

- Every table of the database is included except login sessions (`session`), the job queue
  (`job`) and the migration log. Passwords, 2FA secrets and recovery codes are left out.
- Columns stored encrypted (`*_enc`) appear decrypted under the name without `_enc`
  (`nik`, `bpjs_no`, `phone`, …). The search indexes (`*_bidx`) are left out.
- Times are ISO 8601 with a time zone; dates are `YYYY-MM-DD`; money is whole rupiah.
- Records are never overwritten in the app: `patient_version` holds every version of a
  patient's identity (`patient.current_version_id` is the current one) and
  `visit_revision` every revision of a visit. `audit_log` lists who created, viewed,
  changed, printed or exported what and when.
- Codes: diagnoses are ICD-10 (WHO 2019), procedures ICD-9-CM, regions Kemendagri codes,
  odontogram codes from the Kemenkes book (2014); the versions are in `ref_dataset`.

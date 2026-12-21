# Dentalicord

**Dentalicord** is a bilingual (Bahasa Indonesia/English) web app for the electronic medical records (EMR) of one solo dental practice in Indonesia that treats both BPJS and general patients. It replaces the dentist's Excel/VBA workbook. The assistant registers and queues patients. The dentist records each visit step by step (anamnesis, examinations with an interactive FDI odontogram, uploads, ICD-10 diagnoses, consent, ICD-9-CM procedures with aftercare, prescription, fee) and prints the receipt, prescription, sick-leave letter and consent form. Records are append-only and audited. It is written in Rust and self-hosted on the dentist's home server.

Demo video: <https://youtu.be/_nb1sKlLllo> (also in `youtube.link`).

## Features

| Area | What it does |
| --- | --- |
| Sign-in and sessions | Username and password (Argon2id, at least 12 characters, checked against a common-password list), TOTP two-factor authentication for Admin with one-time recovery codes, lockout after 5 failures, server-side sessions in `HttpOnly`/`Secure`/`SameSite=Strict` cookies (15 min idle, 12 h maximum, revocable at once) |
| Roles | **Admin** (the dentist) and **Assistant** (practice staff). Every route declares its access level in one table; a `guard` middleware allows, redirects or answers 403. CSRF tokens on every form |
| Users | Admin creates accounts with a temporary password (changed at first sign-in), resets passwords and 2FA, deactivates users (never deletes them) |
| Patients | Search by name (typo-tolerant, `pg_trgm`), medical record number, date of birth, or full NIK / BPJS number / phone; registration with validation, duplicate check and chained region dropdowns (Kemendagri codes); identity history (every change is a new version); allergies |
| Queue | Daily queue (waiting, called, in treatment, done) with protection against two people changing the same row at once; "Start treatment" opens a visit |
| Visit record | Steps 3.1–3.8 of the practice's form: anamnesis, vital signs and examinations, interactive odontogram (TypeScript web component), OHI-S, attachments, ICD-10 diagnoses, informed consent, ICD-9-CM procedures, prescription with allergy warnings, invoice and payments |
| Attachments | JPG, PNG and PDF up to 20 MB; the type is checked from the file contents; thumbnails and previews are re-encoded without metadata; attachments are archived, never deleted |
| Documents | Receipt, prescription, sick-leave letter, consent form and visit summary rendered to PDF with Typst; numbered, stored, and voided automatically when the content changes after printing |
| Finalizing and amendments | A visit is finalized after checks (allergies asked, required consent signed, …), automatically at 23:59 if complete; corrections create a new revision with a reason; corrections after 2×24 hours need facility-head approval |
| Audit log | Every view, change, print and refused access is logged (who, when, IP, what). The app's database role can only insert and read, and each row stores the hash of the previous one. Filters and pagination |
| Global search | One box in the sidebar (`Ctrl+K` or `/`) for pages, patients, visits, documents and invoices, and for Admin also users, catalogue, drugs, templates, ICD codes and the audit log; grouped results with filters and paging. Clinical free text is not searched, and the query text is never stored in the audit log |
| Data protection | NIK, BPJS number and phone numbers are encrypted (AES-256-GCM) and searched through a blind index (HMAC-SHA256); key escrow and rotation; strict security headers and `Cache-Control: no-store` |
| Operations | Hourly encrypted backup (local disk and an append-only off-site server), monthly automated restore test, full export, job queue, status page, generated SOPs |
| Languages | Every UI string in Indonesian and English (Project Fluent); language chosen per account; a test fails if a message is missing in either language |

## Stack

| Part | Choice |
| --- | --- |
| Language and web framework | Rust, [Axum](https://github.com/tokio-rs/axum) on Tokio |
| Templates and interaction | [Askama](https://github.com/askama-rs/askama) (compiled templates) and [htmx](https://htmx.org) |
| Odontogram | One TypeScript web component (`web/odontogram`), no runtime dependencies, bundled with esbuild |
| Database | PostgreSQL 18 with [sqlx](https://github.com/launchbadge/sqlx) (queries checked at compile time) and `pg_trgm` |
| PDF | [Typst](https://typst.app) embedded as a library (`typst-as-lib`) |
| Files | `object_store` (local filesystem) |
| Translations | [Project Fluent](https://projectfluent.org) |
| Deployment | Podman containers with Quadlet under systemd; access through Tailscale with HTTPS |
| CI | GitHub Actions: format, clippy, tests against PostgreSQL, sqlx offline check, `cargo deny`, TypeScript type check |

## How a request is handled

1. Every route is declared once in `routes()` (`src/web/mod.rs`) with its method, path, access level and handler. The router is built only from that table.
2. The `guard` middleware (`src/web/guard.rs`) reads the session cookie, finds the session, works out the sign-in stage (2FA pending, 2FA enrolment, password change, full) and decides: allow, redirect or 403. It also checks the CSRF token on every change.
3. The handler calls a domain module (`src/patients`, `src/visits`, …). The module runs its queries in one transaction and writes the audit entry in the same transaction.
4. The handler renders an Askama template; for an htmx request it returns only the fragment.

## Project layout

| Path | Contents |
| --- | --- |
| `src/` | Application: domain modules (`patients`, `visits`, `billing`, `documents`, `search`, `audit`, `crypto`, …), web handlers in `src/web/`, CLI commands in `src/ops/` and `src/dev/` |
| `templates/` | Askama HTML templates and Typst document templates |
| `locales/` | Fluent message files (`id`, `en`) |
| `migrations/` | SQL migrations |
| `.sqlx/` | sqlx offline query cache (lets the project build without a database) |
| `web/` | Static files (CSS, JS, fonts, icons, htmx) and the odontogram component source |
| `tests/` | Integration tests, each against its own fresh PostgreSQL database |
| `deploy/` | Quadlet units, systemd timers and server scripts |
| `scripts/` | Development and local staging helpers |
| `docs/` | Development guide, data model and operations guides |

## Getting started

Requirements: Rust (the toolchain in `rust-toolchain.toml` is installed by `rustup`), Podman, and Node.js for the odontogram component only.

```sh
scripts/dev.sh
```

This creates `.env` from `.env.example` on the first run, starts PostgreSQL 18 in Podman on `127.0.0.1:55432`, applies the migrations and serves the app on <http://127.0.0.1:8080>.

Then create the first Admin and, if you like, synthetic data:

```sh
cargo run -- ops create-admin --username drg.demo --display-name "drg. Demo"
cargo run -- dev seed     # 10,000 synthetic patients and 30,000 visits
```

The ICD-10, ICD-9-CM and region lists are not in the repository (licences); see [Reference data](docs/development.md#reference-data) for where to get them and how to load them.

## Tests and checks

```sh
cargo test                                                 # needs the dev database
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo deny check
(cd web/odontogram && npm ci && npm run check)
```

Each integration test creates a database with a random name, runs every migration and drops it afterwards. HTTP tests send real requests through the full router and middleware with `tower::ServiceExt::oneshot`.

## Documentation

- [Development guide](docs/development.md): commands, local staging, reference data, database roles
- [Data model](docs/data-model.md)
- [Operations](docs/operations/README.md): server install, updates, backup and restore, outages

## Data

All data in the repository, the tests and the demo is synthetic. No real patient data is ever committed.

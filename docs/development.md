# Development

## Requirements

- Rust (the version in `rust-toolchain.toml` is installed automatically by `rustup`)
- Podman
- Node.js (only for the odontogram component)
- Optional: `cargo install sqlx-cli --no-default-features --features postgres,rustls` and `cargo install cargo-deny`

## Start

```sh
scripts/dev.sh
```

This copies `.env.example` to `.env` (first run only), starts PostgreSQL 18 in Podman on `127.0.0.1:55432`, applies the migrations and runs the server on `http://127.0.0.1:8080`. `GET /healthz` returns 200 when the server can reach the database.

The database container is managed with `scripts/dev-db.sh up | down | reset | psql`.

## Commands

| Task | Command |
| --- | --- |
| Run the server | `cargo run -- serve` |
| Apply migrations | `cargo run -- ops migrate` |
| Tests (needs the dev database) | `cargo test` |
| Format and lint | `cargo fmt --check && cargo clippy --all-targets -- -D warnings` |
| Refresh the offline query cache after changing a query | `cargo sqlx prepare -- --all-targets` |
| Dependency audit | `cargo deny check` |
| Odontogram type check / build | `npm ci && npm run check && npm run build` in `web/odontogram` (writes `web/static/dc-odontogram.js`, which is committed and embedded in the binary; commit it with the source) |
| Create an Admin account (asks for the password) | `cargo run -- ops create-admin --username drg.demo --display-name "drg. Demo"` |
| Turn off 2FA for a user who lost their phone and recovery codes | `cargo run -- ops reset-2fa drg.demo` |
| Synthetic test data | `cargo run -- dev synth` (writes `data/synthetic.json`); `cargo run -- dev seed` loads 10,000 patients and 30,000 finalized visits with invoices into the database (refuses a database with an applied register import) |
| 2FA code without an authenticator app | `cargo run -- dev totp USERNAME` (debug builds only; for a new Admin, open the 2FA setup page first) |
| Load reference data (see below) | `cargo run -- ops load-ref <icd10\|icd9cm\|regions\|odontogram\|icd-labels> --file data/ref/… [--version …]` |
| Check the old patient register without importing | `cargo run -- import workbook --dry-run <file.xlsm>` (report in `data/import/`) |
| Import the old patient register (after a dry run; again later imports only new rows) | `cargo run -- import workbook --apply <file.xlsm>` (needs `DATABASE_OWNER_URL` and `DENTALICORD_KEY_FILE`) |
| End sessions of one user / everyone | `cargo run -- ops revoke-sessions <username>` / `--all` |
| Full export (ZIP with every table, PDF and attachment; identifiers decrypted) | `cargo run -- ops export --out export.zip` |
| Backup manifest / record a backup / check a restored copy | `ops backup-manifest`, `ops record-backup …`, `ops verify-restore …` (used by `deploy/scripts`, see [operations](operations/README.md)) |
| Container image | `podman build -t dentalicord -f Containerfile .` |

## Staging on this machine

`scripts/staging.sh` runs the production setup rootless under your user's systemd: the release image (built from the working tree, pushed to a local registry), PostgreSQL, the Quadlet units from `deploy/quadlet` and the backup, restore-test and update timers from `deploy/systemd`. A local append-only restic rest-server stands in for the off-site backup server. The app listens on `127.0.0.1:18080`; keys, passwords and backup repositories stay in `~/.local/share/dentalicord-staging`. Use synthetic data only.

| Task | Command |
| --- | --- |
| Install (once; loads reference data from `data/ref`) | `scripts/staging.sh install` |
| Create an Admin | `scripts/staging.sh ops ops create-admin --username U --display-name N` |
| Load the synthetic dataset | `scripts/staging.sh seed` |
| New release from the working tree | `scripts/staging.sh release`, then `scripts/staging.sh update` (or wait for 01:00) |
| Backup / restore test now | `systemctl --user start dentalicord-backup` / `dentalicord-restore-test` |
| Status | `scripts/staging.sh status` |
| Remove | `scripts/staging.sh uninstall` |

HTTPS for a phone or a second laptop goes through Tailscale, as on the server: enable HTTPS certificates once in the Tailscale admin console (DNS page), allow your user to configure Tailscale (`sudo tailscale set --operator=$USER`), then `tailscale serve --bg http://127.0.0.1:18080`. Staging is then at `https://<this machine>.<tailnet>.ts.net` for your own tailnet devices only; `tailscale serve reset` removes it.

The units start when you log in. To start them at boot without a login, run `loginctl enable-linger`.

If the database unit fails with `netavark: create veth pair: … Operation not supported`, the kernel was updated but the machine not restarted (the running kernel's modules are gone): reboot, then run `scripts/staging.sh install` again (it skips what is already done).

## Files

Attachments and the clinic logo are stored under `DENTALICORD_FILES_DIR` (default `data/files`), each original once under `<aa>/<bb>/<sha-256>` with its thumbnail and preview next to it. Originals are never changed. A weekly job removes stored files that no attachment or logo refers to and that are older than a day.

## First login

Create an Admin with `ops create-admin`, then open `http://127.0.0.1:8080` and log in. An Admin must set up two-step verification (an authenticator app such as Aegis or Google Authenticator) before any other page opens, and gets 10 one-time recovery codes. The Admin creates Assistant accounts under **Users** with a temporary password, which the Assistant changes at first login.

Sessions end after 15 minutes without activity and after 12 hours in any case. Five wrong passwords or codes in a row lock the account for 15 minutes. The session cookie is marked `Secure`; browsers accept it on `http://127.0.0.1` and `http://localhost`, but over plain HTTP from another machine you need HTTPS.

## Reference data

The code lists are not in git. Put the source files in `data/ref/` and load each once; loading the same file again changes nothing, and the loaded versions are shown on **Settings**.

| Kind | Source file | Command |
| --- | --- | --- |
| ICD-10 | WHO ICD-10 2019 ClaML XML (download it yourself from WHO; it needs their licence acceptance) | `ops load-ref icd10 --file data/ref/icd102019en.xml` |
| ICD-9-CM | CMS ICD-9-CM v32 descriptions zip | `ops load-ref icd9cm --file data/ref/icd-9-cm-v32-master-descriptions.zip` |
| Regions | `db/wilayah.sql` from `cahyadsn/wilayah` (MIT) | `ops load-ref regions --file data/ref/wilayah.sql --version cahyadsn/wilayah@<commit>` |
| Odontogram codes | built in | `ops load-ref odontogram` |
| Indonesian ICD labels | CSV `code_set,code,label_id[,…]` kept outside git (the WHO licence restricts publishing translations); load after ICD-10 and ICD-9-CM. A label already set (e.g. edited in Settings) is never overwritten; listed codes join the dental list | `ops load-ref icd-labels --file data/ref/icd-labels-id.csv` |

A load fails, and writes nothing, if a code on the dental shortlist is missing from the file.

## Database roles

`deploy/db-init.sql` creates two roles. `dentalicord_owner` owns the schema and runs migrations. `dentalicord_app` is used by the running server and only has the privileges each migration grants; for example it can insert into and read the audit log but never change or delete it.

## Data

Only synthetic data is used in development and tests. Never commit real patient data; `.env`, `data/` and spreadsheet files are git-ignored.

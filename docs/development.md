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
| Odontogram type check / build | `npm ci && npm run check && npm run build` in `web/odontogram` |
| Synthetic test data | `cargo run -- dev synth` (writes `data/synthetic.json`) |
| Container image | `podman build -t dentalicord -f Containerfile .` |

## Database roles

`deploy/db-init.sql` creates two roles. `dentalicord_owner` owns the schema and runs migrations. `dentalicord_app` is used by the running server and only has the privileges each migration grants; for example it can insert into and read the audit log but never change or delete it.

## Data

Only synthetic data is used in development and tests. Never commit real patient data; `.env`, `data/` and spreadsheet files are git-ignored.

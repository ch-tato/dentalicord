#!/usr/bin/env bash
# One command for a fresh clone: start the dev database, migrate, run the server.
set -euo pipefail
cd "$(dirname "$0")/.."

[ -f .env ] || cp .env.example .env
scripts/dev-db.sh up
cargo run --quiet -- ops migrate
exec cargo run --quiet -- serve

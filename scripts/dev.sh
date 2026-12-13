#!/usr/bin/env bash
# One command for a fresh clone: start the dev database, migrate, run the server.
set -euo pipefail
cd "$(dirname "$0")/.."

[ -f .env ] || cp .env.example .env
# .env files made before the key file existed lack this line.
grep -q '^DENTALICORD_KEY_FILE=' .env || grep '^DENTALICORD_KEY_FILE=' .env.example >> .env
[ -f data/dev-field.keys ] || cargo run --quiet -- ops gen-keys --key-file data/dev-field.keys
scripts/dev-db.sh up
cargo run --quiet -- ops migrate
exec cargo run --quiet -- serve

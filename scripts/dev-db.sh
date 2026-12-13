#!/usr/bin/env bash
# Development PostgreSQL in Podman, listening on 127.0.0.1 only.
#   scripts/dev-db.sh up      start (and initialise on first run)
#   scripts/dev-db.sh down    stop
#   scripts/dev-db.sh reset   delete the container and its data volume
#   scripts/dev-db.sh psql    open psql as the owner role
set -euo pipefail

NAME=dentalicord-dev-db
VOLUME=dentalicord-dev-db
IMAGE=docker.io/library/postgres:18
PORT=${DEV_DB_PORT:-55432}
ROOT=$(cd "$(dirname "$0")/.." && pwd)

# Development-only credentials; they match .env.example.
SUPERUSER_PASSWORD=dev_superuser
OWNER_PASSWORD=dev_owner
APP_PASSWORD=dev_app

wait_ready() {
  for _ in $(seq 1 60); do
    if podman exec "$NAME" pg_isready -U postgres -q 2>/dev/null; then return 0; fi
    sleep 0.5
  done
  echo "database did not become ready" >&2
  exit 1
}

case "${1:-up}" in
  up)
    if podman container exists "$NAME"; then
      podman start "$NAME" >/dev/null
    else
      podman run -d --name "$NAME" \
        -e POSTGRES_PASSWORD="$SUPERUSER_PASSWORD" \
        -p "127.0.0.1:${PORT}:5432" \
        -v "${VOLUME}:/var/lib/postgresql" \
        "$IMAGE" >/dev/null
    fi
    wait_ready
    podman exec -i "$NAME" psql -q -U postgres \
      -v owner_password="$OWNER_PASSWORD" -v app_password="$APP_PASSWORD" \
      -f - < "$ROOT/deploy/db-init.sql"
    # Development and CI only: tests create one database per test.
    podman exec "$NAME" psql -q -U postgres -c "ALTER ROLE dentalicord_owner CREATEDB"
    echo "dev database ready on 127.0.0.1:${PORT}"
    ;;
  down)
    podman stop "$NAME" >/dev/null && echo "stopped"
    ;;
  reset)
    podman rm -f "$NAME" >/dev/null 2>&1 || true
    podman volume rm -f "$VOLUME" >/dev/null 2>&1 || true
    echo "dev database removed"
    ;;
  psql)
    exec podman exec -it "$NAME" psql -U dentalicord_owner dentalicord
    ;;
  *)
    echo "usage: $0 [up|down|reset|psql]" >&2
    exit 2
    ;;
esac

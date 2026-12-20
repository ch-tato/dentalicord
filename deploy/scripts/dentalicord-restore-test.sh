#!/usr/bin/env bash
# Restore test (OPS-02, D-037, D-088; ARCHITECTURE §8). Monthly from a timer, and by hand
# for the quarterly drill:
#   dentalicord-restore-test                       # server's field keys
#   KEY_FILE=/root/escrow.keys dentalicord-restore-test   # keys retyped from the escrow sheet
# Restores the latest off-site snapshot into a scratch directory, loads the dump into a
# scratch PostgreSQL (its own pod, no network), runs pg_amcheck, then `ops
# verify-restore` (row counts against the manifest, audit chain, identifiers, PDFs,
# attachments). The result is recorded as a restore test. Nothing touches the live
# database except that record.
set -euo pipefail
CONF=${DENTALICORD_CONF:-/etc/dentalicord/dentalicord.conf}
# shellcheck source=/dev/null
. "$CONF"
OPS=${DENTALICORD_OPS:-/usr/local/bin/dentalicord-ops}
DB_INIT=${DB_INIT:-/usr/local/share/dentalicord/db-init.sql}
REPO=${RESTORE_REPO:-$OFFSITE_REPO}
TARGET=${RESTORE_TARGET:-offsite}
POD=dentalicord-restore
export RESTIC_PASSWORD_FILE

now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
started=$(now)
snap=
fail() {
  echo "restore test failed: $1" >&2
  args=(ops record-backup --kind restore-test --target "$TARGET" --status failed
    --started "$started" --error-kind "$1")
  if [ -n "$snap" ]; then args+=(--snapshot "$snap"); fi
  "$OPS" "${args[@]}" || true
  exit 1
}
# shellcheck disable=SC2329 # used by the trap
cleanup() {
  podman pod rm -f "$POD" >/dev/null 2>&1 || true
  rm -rf "$RESTORE_DIR"
}
trap cleanup EXIT
cleanup
install -d -m 700 "$RESTORE_DIR"

if [ "$TARGET" = offsite ]; then
  export RESTIC_REST_USERNAME="$OFFSITE_USER"
  RESTIC_REST_PASSWORD=$(cat "$OFFSITE_PASSWORD_FILE")
  export RESTIC_REST_PASSWORD
fi
snap=$(restic -r "$REPO" snapshots --json --host dentalicord latest | jq -r '.[0].id // empty') ||
  fail restic_snapshots
[ -n "$snap" ] || fail no_snapshot
restic -r "$REPO" restore "$snap" --target "$RESTORE_DIR/data" --quiet || fail restic_restore
unset RESTIC_REST_USERNAME RESTIC_REST_PASSWORD

manifest=$(find "$RESTORE_DIR/data" -path '*/stage/manifest.json' -print -quit) || true
[ -n "$manifest" ] || fail manifest_missing
stage=$(dirname "$manifest")
files=$(find "$RESTORE_DIR/data" -type d -name _data -path '*dentalicord-files*' -print -quit) || true
[ -n "$files" ] || fail files_missing

# Scratch database with throwaway passwords; the pod has no network beyond loopback.
pw=$(head -c 18 /dev/urandom | base64 | tr -d '/+=')
podman pod create --name "$POD" --network none >/dev/null
podman run -d --pod "$POD" --name "$POD-db" -e POSTGRES_PASSWORD="$pw" \
  "$POSTGRES_IMAGE" >/dev/null || fail scratch_db
# The image first initialises with a socket-only server; TCP answers once the real
# server is up.
ready=
for _ in $(seq 1 90); do
  if podman exec "$POD-db" pg_isready -U postgres -h 127.0.0.1 -q 2>/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
[ -n "$ready" ] || fail scratch_db
podman exec -i "$POD-db" psql -q -U postgres -v owner_password="$pw" -v app_password="$pw" \
  -f - <"$DB_INIT" || fail db_init
podman exec -i "$POD-db" pg_restore -U postgres -d dentalicord --exit-on-error \
  <"$stage/db.dump" || fail pg_restore
podman exec "$POD-db" pg_amcheck -U postgres --install-missing --heapallindexed dentalicord >/dev/null ||
  fail amcheck

# shellcheck disable=SC2054 # commas belong to the --secret option
keys=(--secret dentalicord-field-keys,target=field.keys,mode=0400,uid=65532,gid=65532)
if [ -n "${KEY_FILE:-}" ]; then
  keys=(-v "$KEY_FILE:/run/secrets/field.keys:ro")
fi
# Runs as root in the container: the restored files and an escrow key file are root-only.
if ! podman run --rm --pull=never --pod "$POD" --read-only --user 0:0 "${keys[@]}" \
  -v "$stage:/stage:ro" -v "$files:/files:ro" \
  -e RESTORE_DATABASE_URL="postgres://dentalicord_owner:$pw@127.0.0.1:5432/dentalicord" \
  "$DENTALICORD_IMAGE" ops verify-restore --key-file /run/secrets/field.keys \
  --files-dir /files --manifest /stage/manifest.json; then
  fail verify
fi
"$OPS" ops record-backup --kind restore-test --target "$TARGET" --status ok \
  --started "$started" --snapshot "$snap"
echo "restore test passed (snapshot $snap)"

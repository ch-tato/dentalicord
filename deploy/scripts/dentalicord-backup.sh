#!/usr/bin/env bash
# Hourly backup (OPS-02, D-037; ARCHITECTURE §8).
#  1. Manifest (row counts) and pg_dump into the staging directory: the dump comes
#     first, so every file a dumped row refers to is in the file store already.
#  2. restic backup of the staging directory and the file store, to the off-site
#     rest-server (append-only: this server cannot delete there) and to the local USB
#     disk when it is mounted. The local repository is pruned here; the off-site one only
#     by the developer.
#  3. Each target's result goes to `ops record-backup` (shown on Operations; the
#     dashboard warns when the off-site copy is older than 3 hours).
# Exits non-zero when the off-site copy failed.
set -euo pipefail
CONF=${DENTALICORD_CONF:-/etc/dentalicord/dentalicord.conf}
# shellcheck source=/dev/null
. "$CONF"
OPS=${DENTALICORD_OPS:-/usr/local/bin/dentalicord-ops}
export RESTIC_PASSWORD_FILE

# One run at a time (the hourly timer and the nightly update both back up).
exec 9>"${LOCK_FILE:-/run/dentalicord-backup.lock}"
flock -w 3600 9

now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
started=$(now)

record() { # target status [snapshot bytes | error_kind]
  if [ "$2" = ok ]; then
    "$OPS" ops record-backup --target "$1" --status ok --started "$started" \
      --snapshot "$3" --bytes "$4"
  else
    "$OPS" ops record-backup --target "$1" --status failed --started "$started" \
      --error-kind "$3"
  fi
}

# shellcheck disable=SC2329 # used by the trap
cleanup() { rm -rf "$STAGE_DIR"; }
trap cleanup EXIT
rm -rf "$STAGE_DIR"
install -d -m 700 "$STAGE_DIR"

if ! "$OPS" ops backup-manifest >"$STAGE_DIR/manifest.json" ||
  ! podman exec dentalicord-db pg_dump -U postgres -Fc dentalicord >"$STAGE_DIR/db.dump"; then
  echo "database dump failed" >&2
  record offsite failed dump_failed || true
  record local failed dump_failed || true
  exit 1
fi
FILES_DIR=$(podman volume inspect dentalicord-files --format '{{.Mountpoint}}')

# restic backup to one repository; prints "<snapshot id> <bytes added>".
snapshot() {
  restic -r "$1" backup --json --quiet --host dentalicord --tag hourly \
    "$STAGE_DIR" "$FILES_DIR" |
    jq -r 'select(.message_type == "summary") | "\(.snapshot_id) \(.data_added)"'
}

status=0

# Off-site (required, Permenkes 24/2022 Pasal 20(5)).
export RESTIC_REST_USERNAME="$OFFSITE_USER"
RESTIC_REST_PASSWORD=$(cat "$OFFSITE_PASSWORD_FILE")
export RESTIC_REST_PASSWORD
if out=$(snapshot "$OFFSITE_REPO") && [ -n "$out" ]; then
  read -r snap bytes <<<"$out"
  record offsite ok "$snap" "$bytes"
else
  echo "off-site backup failed" >&2
  record offsite failed restic_backup || true
  status=1
fi
unset RESTIC_REST_USERNAME RESTIC_REST_PASSWORD

# Local USB disk (extra copy).
if ! mountpoint -q "$LOCAL_MOUNT"; then
  echo "local backup disk not mounted at $LOCAL_MOUNT" >&2
  record local failed usb_not_mounted || true
elif out=$(snapshot "$LOCAL_REPO") && [ -n "$out" ]; then
  read -r snap bytes <<<"$out"
  record local ok "$snap" "$bytes"
  # Retention (ARCHITECTURE §8): 48 hourly, 30 daily, 12 weekly, 24 monthly, yearly forever.
  restic -r "$LOCAL_REPO" forget --quiet --host dentalicord --prune \
    --keep-hourly 48 --keep-daily 30 --keep-weekly 12 --keep-monthly 24 \
    --keep-yearly unlimited || echo "local prune failed" >&2
else
  echo "local backup failed" >&2
  record local failed restic_backup || true
fi
exit "$status"

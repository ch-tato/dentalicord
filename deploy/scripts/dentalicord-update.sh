#!/usr/bin/env bash
# Nightly update (OPS-09, D-056): back up first, then let podman auto-update pull
# `:stable` for units labelled AutoUpdate=registry (the app only). A new image that does
# not become healthy makes its unit fail to start, and auto-update rolls back to the
# previous image; this unit then fails. The outcome goes to the journal
# (journalctl -u dentalicord-update).
set -euo pipefail
BACKUP=${DENTALICORD_BACKUP:-/usr/local/bin/dentalicord-backup}
if ! "$BACKUP"; then
  echo "pre-update backup failed: not updating tonight" >&2
  exit 1
fi
out=$(podman auto-update --format '{{.Unit}} {{.Image}} {{.Updated}}')
echo "$out"
# A rollback leaves the previous release running; the unit still fails so that
# `systemctl status dentalicord-update` shows it.
if grep -qE ' (rolled back|failed)$' <<<"$out"; then
  echo "update not applied: see the line above" >&2
  exit 1
fi

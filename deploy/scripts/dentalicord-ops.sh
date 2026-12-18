#!/usr/bin/env bash
# Runs a `dentalicord` command (ops …, import …) in a one-shot container of the installed
# app image, on the app network: owner role, field keys, file store read-only.
#   dentalicord-ops ops create-admin --username drg.x --display-name "drg. X"
#   DENTALICORD_OPS_DIR=/root/export dentalicord-ops ops export --out /work/export.zip
# DENTALICORD_OPS_DIR is mounted at /work (export output, workbook input); it must be
# writable by uid 65532 for an export.
set -euo pipefail
CONF=${DENTALICORD_CONF:-/etc/dentalicord/dentalicord.conf}
# shellcheck source=/dev/null
. "$CONF"

# shellcheck disable=SC2054 # commas belong to the --secret options
args=(run --rm --pull=never --network dentalicord --read-only
  --secret dentalicord-owner-url,type=env,target=DATABASE_OWNER_URL
  --secret dentalicord-field-keys,target=field.keys,mode=0400,uid=65532,gid=65532
  -e DENTALICORD_KEY_FILE=/run/secrets/field.keys
  -v dentalicord-files:/files:ro -e DENTALICORD_FILES_DIR=/files)
if [ -t 0 ] && [ -t 1 ]; then
  args+=(-it)
fi
if [ -n "${DENTALICORD_OPS_DIR:-}" ]; then
  args+=(-v "$DENTALICORD_OPS_DIR:/work" -w /work)
fi
exec podman "${args[@]}" "$DENTALICORD_IMAGE" "$@"

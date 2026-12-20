#!/usr/bin/env bash
# Production-like staging on this machine, rootless (user systemd + Podman Quadlet):
# the release image from a local registry, PostgreSQL, the backup / restore-test /
# nightly-update timers from deploy/, and a local append-only restic rest-server standing
# in for the off-site backup server. The units come from deploy/quadlet and deploy/systemd
# with only the image, the port and the paths changed.
#
# State (field keys, passwords, config, backup repositories) lives in $STAGING_DIR, never
# in the repository. Synthetic data only.
#
#   scripts/staging.sh install        first install: units, secrets, image, database,
#                                     reference data (needs data/ref, see docs/development.md)
#   scripts/staging.sh release        build the image from the working tree and push it as
#                                     :stable (the nightly update, or `update`, installs it)
#   scripts/staging.sh update         run the nightly update now (backup, auto-update)
#   scripts/staging.sh ops ARGS…      run a dentalicord command against staging
#   scripts/staging.sh seed [ARGS…]   load the synthetic dataset (`dev seed`)
#   scripts/staging.sh status
#   scripts/staging.sh uninstall      remove units, containers, volumes and secrets
#                                     ($STAGING_DIR is kept; delete it yourself)
set -euo pipefail
cd "$(dirname "$0")/.."
REPO=$PWD
STAGING_DIR=${STAGING_DIR:-$HOME/.local/share/dentalicord-staging}
PORT=${STAGING_PORT:-18080}
IMAGE=localhost:5000/dentalicord:stable
QUADLET=$HOME/.config/containers/systemd
UNITS=$HOME/.config/systemd/user
BIN=$STAGING_DIR/bin
CONF=$STAGING_DIR/dentalicord.conf

say() { printf '== %s\n' "$*"; }
secret() { head -c 24 /dev/urandom | base64 | tr -d '/+='; }
ops() { DENTALICORD_CONF=$CONF "$BIN/dentalicord-ops" "$@"; }
has_secret() { podman secret exists "$1"; }

write_state() {
  install -d -m 700 "$STAGING_DIR" "$BIN" "$STAGING_DIR/local-repo" "$STAGING_DIR/cache"
  for f in db-superuser owner-pw app-pw restic-password rest-password; do
    [ -s "$STAGING_DIR/$f" ] || (umask 077 && secret >"$STAGING_DIR/$f")
  done
  cat >"$CONF" <<EOF
# Staging config for deploy/scripts (written by scripts/staging.sh).
DENTALICORD_IMAGE=$IMAGE
POSTGRES_IMAGE=docker.io/library/postgres:18
RESTIC_PASSWORD_FILE=$STAGING_DIR/restic-password
# The local rest-server (append-only) stands in for the off-site server.
OFFSITE_REPO=rest:http://127.0.0.1:8000/dentalicord/
OFFSITE_USER=dentalicord
OFFSITE_PASSWORD_FILE=$STAGING_DIR/rest-password
# A directory on this disk stands in for the USB disk ("/" is always a mount point).
LOCAL_MOUNT=/
LOCAL_REPO=$STAGING_DIR/local-repo
STAGE_DIR=$STAGING_DIR/stage
RESTORE_DIR=$STAGING_DIR/restore
EOF
  chmod 600 "$CONF"
  # restic from its image (not installed on the host); the volumes are read-only.
  cat >"$BIN/restic" <<EOF
#!/usr/bin/env bash
exec podman run --rm -i --network host \\
  -e RESTIC_PASSWORD_FILE -e RESTIC_REST_USERNAME -e RESTIC_REST_PASSWORD \\
  -e RESTIC_CACHE_DIR=$STAGING_DIR/cache -v $STAGING_DIR:$STAGING_DIR \\
  -v $HOME/.local/share/containers/storage/volumes:$HOME/.local/share/containers/storage/volumes:ro \\
  docker.io/restic/restic:latest "\$@"
EOF
  for s in backup ops restore-test update; do
    install -m 755 "deploy/scripts/dentalicord-$s.sh" "$BIN/dentalicord-$s"
  done
  install -m 644 deploy/db-init.sql "$STAGING_DIR/db-init.sql"
  chmod 755 "$BIN/restic"
}

write_units() {
  install -d "$QUADLET" "$UNITS" "$HOME/.config/containers/registries.conf.d"
  printf '[[registry]]\nlocation = "localhost:5000"\ninsecure = true\n' \
    >"$HOME/.config/containers/registries.conf.d/50-dentalicord-staging.conf"
  for f in deploy/quadlet/*; do
    sed -e "s|ghcr.io/ch-tato/dentalicord:stable|$IMAGE|g" \
      -e "s|PublishPort=127.0.0.1:8080:8080|PublishPort=127.0.0.1:$PORT:8080|" \
      "$f" >"$QUADLET/$(basename "$f")"
  done
  cat >"$QUADLET/dentalicord-registry.container" <<'EOF'
# Staging only: local registry the nightly update pulls :stable from.
[Container]
ContainerName=dentalicord-registry
Image=docker.io/library/registry:2
PublishPort=127.0.0.1:5000:5000
Volume=dentalicord-registry:/var/lib/registry

[Service]
Restart=always

[Install]
WantedBy=default.target
EOF
  cat >"$QUADLET/dentalicord-restserver.container" <<'EOF'
# Staging only: append-only restic rest-server standing in for the off-site server.
[Container]
ContainerName=dentalicord-restserver
Image=docker.io/restic/rest-server:latest
PublishPort=127.0.0.1:8000:8000
Volume=dentalicord-restserver:/data
Environment=OPTIONS=--append-only --private-repos

[Service]
Restart=always

[Install]
WantedBy=default.target
EOF
  local env="Environment=PATH=$BIN:/usr/local/bin:/usr/bin:/bin
Environment=DENTALICORD_CONF=$CONF
Environment=DENTALICORD_OPS=$BIN/dentalicord-ops
Environment=DENTALICORD_BACKUP=$BIN/dentalicord-backup
Environment=LOCK_FILE=$STAGING_DIR/backup.lock
Environment=DB_INIT=$STAGING_DIR/db-init.sql"
  for f in deploy/systemd/*; do
    out="$UNITS/$(basename "$f")"
    sed -e "s|/usr/local/bin/|$BIN/|" -e "s|After=network-online.target dentalicord-app.service|After=dentalicord-app.service|" \
      -e '/^Wants=network-online.target/d' -e 's|^After=network-online.target$||' "$f" >"$out"
    if grep -q '^\[Service\]' "$out"; then
      printf '%s\n' "$env" >>"$out"
    fi
  done
  # Rootless only: restored files keep their container owners, which this user cannot
  # read; inside the containers' user namespace they can be (the server runs as root).
  sed -i "s|^ExecStart=$BIN/dentalicord-restore-test|ExecStart=/usr/bin/podman unshare $BIN/dentalicord-restore-test|" \
    "$UNITS/dentalicord-restore-test.service"
  systemctl --user daemon-reload
}

release() {
  say "building the release image"
  podman build -q -f Containerfile -t "$IMAGE" . >/dev/null
  podman push -q --tls-verify=false "$IMAGE"
  say "pushed $IMAGE"
}

# Creates a restic repository unless one is there already.
init_repo() {
  export RESTIC_REST_USERNAME RESTIC_REST_PASSWORD
  "$BIN/restic" -r "$1" cat config >/dev/null 2>&1 || "$BIN/restic" -r "$1" init >/dev/null
}

install_all() {
  for t in podman jq flock systemctl script; do
    command -v "$t" >/dev/null || { echo "missing: $t" >&2; exit 1; }
  done
  write_state
  write_units
  say "starting registry and rest-server"
  systemctl --user start dentalicord-registry dentalicord-restserver
  sleep 2
  if ! podman exec dentalicord-restserver test -s /data/.htpasswd; then
    podman exec -i dentalicord-restserver sh -c 'create_user dentalicord "$(cat)"' \
      <"$STAGING_DIR/rest-password" >/dev/null
  fi
  say "backup repositories"
  export RESTIC_PASSWORD_FILE=$STAGING_DIR/restic-password
  RESTIC_REST_USERNAME=dentalicord RESTIC_REST_PASSWORD=$(cat "$STAGING_DIR/rest-password") \
    init_repo rest:http://127.0.0.1:8000/dentalicord/
  init_repo "$STAGING_DIR/local-repo"
  release
  podman pull -q --tls-verify=false "$IMAGE" >/dev/null
  say "secrets"
  has_secret dentalicord-db-superuser ||
    podman secret create dentalicord-db-superuser "$STAGING_DIR/db-superuser" >/dev/null
  has_secret dentalicord-owner-url ||
    printf 'postgres://dentalicord_owner:%s@dentalicord-db:5432/dentalicord' \
      "$(cat "$STAGING_DIR/owner-pw")" | podman secret create dentalicord-owner-url - >/dev/null
  has_secret dentalicord-app-url ||
    printf 'postgres://dentalicord_app:%s@dentalicord-db:5432/dentalicord' \
      "$(cat "$STAGING_DIR/app-pw")" | podman secret create dentalicord-app-url - >/dev/null
  if ! has_secret dentalicord-field-keys; then
    # Generated inside the image, kept in $STAGING_DIR (the escrow copy for staging).
    podman run --rm --pull=never --user 0:0 -v "$STAGING_DIR:/keys" "$IMAGE" \
      ops gen-keys --key-file /keys/field.keys >/dev/null
    chmod 600 "$STAGING_DIR/field.keys"
    podman secret create dentalicord-field-keys "$STAGING_DIR/field.keys" >/dev/null
  fi
  say "database"
  systemctl --user start dentalicord-db
  db=$(podman exec dentalicord-db psql -U postgres -Atc "SELECT 1 FROM pg_database WHERE datname = 'dentalicord'")
  if [ "$db" != 1 ]; then
    podman exec -i dentalicord-db psql -q -U postgres \
      -v owner_password="$(cat "$STAGING_DIR/owner-pw")" \
      -v app_password="$(cat "$STAGING_DIR/app-pw")" -f - <deploy/db-init.sql
  fi
  say "app (migrations run first)"
  systemctl --user start dentalicord-app
  curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null
  say "reference data"
  ops ops load-ref odontogram
  local ref=$REPO/data/ref
  [ -f "$ref/icd102019en.xml" ] && DENTALICORD_OPS_DIR=$ref ops ops load-ref icd10 --file /work/icd102019en.xml
  [ -f "$ref/icd-9-cm-v32-master-descriptions.zip" ] &&
    DENTALICORD_OPS_DIR=$ref ops ops load-ref icd9cm --file /work/icd-9-cm-v32-master-descriptions.zip
  [ -f "$ref/wilayah.sql" ] &&
    DENTALICORD_OPS_DIR=$ref ops ops load-ref regions --file /work/wilayah.sql \
      --version "${REGIONS_VERSION:-cahyadsn/wilayah@bf8ba41}"
  [ -f "$ref/icd-labels-id.csv" ] &&
    DENTALICORD_OPS_DIR=$ref ops ops load-ref icd-labels --file /work/icd-labels-id.csv
  say "timers"
  systemctl --user enable --now dentalicord-backup.timer dentalicord-restore-test.timer \
    dentalicord-update.timer
  say "staging runs at http://127.0.0.1:$PORT (state in $STAGING_DIR)"
  echo "next: create an Admin with  scripts/staging.sh ops ops create-admin --username U --display-name N"
}

seed() {
  # Like dentalicord-ops, but the file store is writable: the seed prints documents.
  # shellcheck disable=SC2054 # commas belong to the --secret options
  podman run --rm --pull=never --network dentalicord --read-only \
    --secret dentalicord-owner-url,type=env,target=DATABASE_OWNER_URL \
    --secret dentalicord-field-keys,target=field.keys,mode=0400,uid=65532,gid=65532 \
    -e DENTALICORD_KEY_FILE=/run/secrets/field.keys \
    -v dentalicord-files:/files -e DENTALICORD_FILES_DIR=/files \
    "$IMAGE" dev seed "$@"
}

status() {
  systemctl --user --no-pager is-active dentalicord-registry dentalicord-restserver \
    dentalicord-db dentalicord-app | paste -sd' ' | sed 's/^/units: registry restserver db app = /'
  systemctl --user --no-pager list-timers 'dentalicord-*' | head -5
  curl -sS -o /dev/null -w "healthz %{http_code}\n" "http://127.0.0.1:$PORT/healthz" || true
}

uninstall() {
  read -r -p "Remove the staging units, containers, volumes and secrets? [y/N] " a
  [ "$a" = y ] || exit 1
  systemctl --user disable --now dentalicord-backup.timer dentalicord-restore-test.timer \
    dentalicord-update.timer 2>/dev/null || true
  systemctl --user stop dentalicord-app dentalicord-db dentalicord-restserver dentalicord-registry 2>/dev/null || true
  rm -f "$QUADLET"/dentalicord* "$UNITS"/dentalicord-* \
    "$HOME/.config/containers/registries.conf.d/50-dentalicord-staging.conf"
  systemctl --user daemon-reload
  podman rm -f dentalicord-app dentalicord-db dentalicord-registry dentalicord-restserver 2>/dev/null || true
  podman volume rm dentalicord-db dentalicord-files dentalicord-registry dentalicord-restserver 2>/dev/null || true
  podman network rm dentalicord 2>/dev/null || true
  podman secret rm dentalicord-db-superuser dentalicord-owner-url dentalicord-app-url dentalicord-field-keys 2>/dev/null || true
  say "removed; $STAGING_DIR is kept"
}

case "${1:-}" in
  install) install_all ;;
  release) release ;;
  update) systemctl --user start dentalicord-update ;;
  ops) shift; ops "$@" ;;
  seed) shift; seed "$@" ;;
  status) status ;;
  uninstall) uninstall ;;
  *) sed -n '2,20p' "$0"; exit 1 ;;
esac

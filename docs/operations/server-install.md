# Server install

The server runs at the practice (Permenkes 24/2022 Pasal 20(1)). Everything runs as root
with rootful Podman; staff reach the app only over Tailscale.

## 1. Host

1. Install Ubuntu Server LTS on an encrypted disk (installer: "Encrypt the LVM group with
   LUKS"). Escrow the recovery passphrase with the field keys.
2. Let the TPM unlock the disk at boot, so the server comes back by itself after a power
   cut: `systemd-cryptenroll --tpm2-device=auto --tpm2-pcrs=7 /dev/<luks-partition>`.
   Check: `lsblk -o NAME,TYPE,FSTYPE,MOUNTPOINTS` shows a `crypt` device.
3. Time zone and time: `timedatectl set-timezone Asia/Jakarta`; NTP on (default).
4. Unattended security updates: `apt install unattended-upgrades` (on by default).
5. Packages: `apt install podman restic jq`. Podman 5 or newer is needed (Quadlet
   `Notify=healthy`).
6. Tailscale: install, `tailscale up`, give the machine a neutral name (it appears in
   public certificate logs). No inbound ports are opened on the router.
7. Journal retention of 30 days: `/etc/systemd/journald.conf.d/retention.conf` with
   `[Journal]` / `MaxRetentionSec=30day`.

## 2. Files

Copy the files listed in [README.md](README.md) to their places, then:

```sh
chmod 755 /usr/local/bin/dentalicord-*
install -d -m 700 /etc/dentalicord /var/lib/dentalicord-backup
cp deploy/dentalicord.conf.example /etc/dentalicord/dentalicord.conf
chmod 600 /etc/dentalicord/dentalicord.conf
```

Edit `dentalicord.conf` (repository addresses, image name). Make sure `Image=` in
`dentalicord-app.container` matches `DENTALICORD_IMAGE`.

## 3. Registry login

The image is in a private GHCR repository. Create a fine-grained token with read access
to packages only, then: `podman login ghcr.io` (stored in `/run/containers/0/auth.json`;
to survive reboots, use `--authfile /etc/containers/auth.json` and set
`REGISTRY_AUTH_FILE=/etc/containers/auth.json` in `/etc/environment`).

## 4. Secrets

Generate passwords with `openssl rand -base64 24 | tr -d '/+='`. Never type them into a
shell history: use `read -rs`.

```sh
read -rs SUPER; read -rs OWNER; read -rs APP
printf %s "$SUPER" | podman secret create dentalicord-db-superuser -
printf 'postgres://dentalicord_owner:%s@dentalicord-db:5432/dentalicord' "$OWNER" |
  podman secret create dentalicord-owner-url -
printf 'postgres://dentalicord_app:%s@dentalicord-db:5432/dentalicord' "$APP" |
  podman secret create dentalicord-app-url -
```

Field keys (D-050). Generate them once, load the file as a secret, delete the file:

```sh
install -d -m 700 /root/keys
podman run --rm -v /root/keys:/keys --user 0:0 "$DENTALICORD_IMAGE" ops gen-keys --key-file /keys/field.keys
podman secret create dentalicord-field-keys /root/keys/field.keys
shred -u /root/keys/field.keys
```

The escrow sheet is printed after the first start (step 5), because the print is audited.

The restic repository password goes into `/etc/dentalicord/restic-password` (mode 600)
and onto the escrow sheet; the rest-server password into
`/etc/dentalicord/rest-server-password` (mode 600).

## 5. First start

```sh
systemctl daemon-reload
systemctl start dentalicord-db       # creates the network and the database volume
podman exec -i dentalicord-db psql -U postgres -v owner_password="$OWNER" \
  -v app_password="$APP" -f - < /usr/local/share/dentalicord/db-init.sql
unset SUPER OWNER APP
systemctl start dentalicord-app      # runs migrations first, then the app
curl -fsS http://127.0.0.1:8080/healthz
```

The units start at boot by themselves (Quadlet `[Install]`). Then:

```sh
dentalicord-ops ops escrow-print --key-file /run/secrets/field.keys | lp   # once; store it as the backup SOP says
dentalicord-ops ops load-ref odontogram
DENTALICORD_OPS_DIR=/root/ref dentalicord-ops ops load-ref icd10 --file /work/icd102019en.xml
# … icd9cm, regions, icd-labels, as in docs/development.md
dentalicord-ops ops create-admin --username <name> --display-name "<name>"
tailscale serve --bg 8080
```

Open `https://<machine>.<tailnet>.ts.net` from a staff device on the tailnet, log in, set
up two-step verification, fill in **Settings** (letterhead, SOP fields), create the
Assistant accounts.

## 6. Timers

```sh
systemctl disable --now podman-auto-update.timer   # updates must follow a backup
systemctl enable --now dentalicord-backup.timer dentalicord-update.timer dentalicord-restore-test.timer
```

Run one backup by hand and check **Operations** in the app shows it
([backup-restore.md](backup-restore.md)).

## Other commands

`dentalicord-ops` runs any `dentalicord` command in a one-shot container with the owner
role and the field keys:

| Task | Command |
| --- | --- |
| End all sessions of one user / everyone | `dentalicord-ops ops revoke-sessions <username>` / `--all` |
| Turn off 2FA for a user | `dentalicord-ops ops reset-2fa <username>` |
| Full export (ZIP, mode 600) | `DENTALICORD_OPS_DIR=/root/export dentalicord-ops ops export --out /work/export.zip` (the directory must be writable by uid 65532) |
| Old register: dry run / import | `DENTALICORD_OPS_DIR=/root/import dentalicord-ops import workbook --dry-run /work/<file>` / `--apply` |

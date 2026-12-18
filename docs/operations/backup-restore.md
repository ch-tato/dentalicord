# Backup and restore

## What runs

| When | Unit | What |
| --- | --- | --- |
| Hourly | `dentalicord-backup.timer` | Manifest (row counts) and `pg_dump -Fc`, then restic backup of the dump and the file store to the off-site repository and the local USB disk; local repository pruned (48 hourly, 30 daily, 12 weekly, 24 monthly, yearly kept) |
| Nightly 01:00 WIB | `dentalicord-update.timer` | A backup, then the update ([updates.md](updates.md)) |
| Monthly, 1st, 03:00 WIB | `dentalicord-restore-test.timer` | Restore of the latest off-site snapshot into a scratch database and checks |

Every result is recorded in the app (**Operations**). The Admin's home page warns when
the last successful off-site backup is more than 3 hours old. Logs:
`journalctl -u dentalicord-backup`.

The field-key file is never in a backup: it is escrowed on paper (D-050). Without it the
encrypted identifiers (NIK, BPJS number, phone) cannot be read.

## Repositories

**Off-site** (required): restic rest-server on a VPS, started with `--append-only
--private-repos`, reached over Tailscale. The practice server can add snapshots but
cannot delete or change them. Pruning is done by the developer from another machine with
a separate admin login, quarterly.

```sh
# on the VPS
podman run -d --name rest-server -p <tailscale-ip>:8000:8000 -v restic:/data \
  -e OPTIONS="--append-only --private-repos" docker.io/restic/rest-server
podman exec -it rest-server create_user dentalicord
```

**Local**: a LUKS-encrypted USB disk mounted at `LOCAL_MOUNT` (`/etc/crypttab` +
`/etc/fstab` with `nofail`). When it is not mounted, the backup records
`usb_not_mounted` and the off-site copy still runs.

Create both repositories once (on the server):

```sh
. /etc/dentalicord/dentalicord.conf
export RESTIC_PASSWORD_FILE RESTIC_REST_USERNAME="$OFFSITE_USER"
export RESTIC_REST_PASSWORD="$(cat "$OFFSITE_PASSWORD_FILE")"
restic -r "$OFFSITE_REPO" init
restic -r "$LOCAL_REPO" init
```

Check append-only works: `restic -r "$OFFSITE_REPO" forget --keep-last 1` must fail.

## Restore test

Monthly by the timer, with the server's key secret. It restores the latest off-site
snapshot, loads it into a scratch PostgreSQL (own pod, no network), runs `pg_amcheck`,
then `ops verify-restore`:

| Check | Passes when |
| --- | --- |
| `row_counts` | Every counted table has at least as many rows as the manifest taken with the dump |
| `audit_chain` | The audit log hash chain is unbroken |
| `identifiers` | Sampled NIK/BPJS/phone values decrypt and match their blind index |
| `pdfs` | Sampled issued PDFs are present and their SHA-256 matches their key |
| `attachments` | Sampled attachments are present and match their key |

The report also prints the fingerprints of the keys used.

**Quarterly drill (by hand)**: retype the key file from the escrow sheet (in the
format printed at the bottom of the sheet) into `/root/escrow.keys`, `chmod 600` it,
then:

```sh
KEY_FILE=/root/escrow.keys dentalicord-restore-test
shred -u /root/escrow.keys
```

It passes only if the escrowed keys are correct. Compare the printed fingerprints with
those on the sheet, and record the drill in the practice's log.

## Full restore onto new hardware

Target: within 4 hours, from the off-site copy and the escrow sheet.

1. Install the new server as in [server-install.md](server-install.md) up to and
   including the secrets, using the **escrowed** key file for `dentalicord-field-keys`
   and the escrowed restic password. Do not start the app yet.
2. Restore the latest snapshot: `restic -r "$OFFSITE_REPO" restore latest --target /root/restore`.
3. Start the database, run `db-init.sql`, then load the dump:
   `podman exec -i dentalicord-db pg_restore -U postgres -d dentalicord --exit-on-error < /root/restore/var/lib/dentalicord-backup/stage/db.dump`.
4. Copy the file store back:
   `cp -a /root/restore/var/lib/containers/storage/volumes/dentalicord-files/_data/. "$(podman volume inspect dentalicord-files --format '{{.Mountpoint}}')/"`.
5. Start the app, log in, open a few patients and documents, then run a backup by hand.

# Updates

## App

1. Bump `version` in `Cargo.toml`, commit, tag `v<version>`, push the tag. The
   **release** workflow builds the image and pushes `ghcr.io/<owner>/dentalicord:<version>`.
2. Try it (a test machine, or locally with the Quadlet units).
3. Run the **promote** workflow with the version. It waits for the developer's approval in
   the `production` environment, then retags the image as `:stable`.
4. At 01:00 WIB the practice server takes a backup, then `podman auto-update` pulls
   `:stable` and restarts the app. Migrations run before the app starts. If the new
   version does not report healthy, the unit fails to start and Podman puts the previous
   image back. Outcome: `journalctl -u dentalicord-update`.

Migrations must be additive (expand now, remove in a later release), so the previous
image still runs on the newer schema after a rollback. `ops migrate` accepts migrations
newer than the binary for this reason.

Update now instead of waiting for the night: `systemctl start dentalicord-update`.

## Rollback by hand

`podman auto-update --rollback` only undoes a failed update. To go back to an earlier
release that started fine, promote that version again and run the update.

## PostgreSQL

The database image follows the `postgres:18` tag but is not auto-updated. For a minor
update: run a backup, `podman pull docker.io/library/postgres:18`,
`systemctl restart dentalicord-db dentalicord-app`. A major version (19) needs a dump and
restore and its own plan.

## Host

Ubuntu security updates install by themselves. Reboot when `/var/run/reboot-required`
exists, outside practice hours; the disk unlocks with the TPM and the units start by
themselves.

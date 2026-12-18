# Operations

Guides for running Dentalicord on a practice server. They contain no practice-specific
names, addresses or keys: those live with the practice, not in this repository.

| Guide | What it covers |
| --- | --- |
| [Server install](server-install.md) | Host setup, Podman Quadlet units, secrets, first start, first Admin |
| [Backup and restore](backup-restore.md) | Hourly backup, off-site and local repositories, restore test, full restore onto new hardware |
| [Updates](updates.md) | Release, promote, nightly update with automatic rollback, PostgreSQL updates |
| [Outage](outage.md) | What to do when the app or the server is down: the paper form and entering it later |

Files referred to:

| File | Installed as |
| --- | --- |
| `deploy/quadlet/*` | `/etc/containers/systemd/` |
| `deploy/systemd/*` | `/etc/systemd/system/` |
| `deploy/scripts/dentalicord-ops.sh` | `/usr/local/bin/dentalicord-ops` |
| `deploy/scripts/dentalicord-backup.sh` | `/usr/local/bin/dentalicord-backup` |
| `deploy/scripts/dentalicord-restore-test.sh` | `/usr/local/bin/dentalicord-restore-test` |
| `deploy/scripts/dentalicord-update.sh` | `/usr/local/bin/dentalicord-update` |
| `deploy/db-init.sql` | `/usr/local/share/dentalicord/db-init.sql` |
| `deploy/dentalicord.conf.example` | `/etc/dentalicord/dentalicord.conf` (edit it) |

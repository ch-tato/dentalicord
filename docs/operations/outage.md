# Outage

## The app does not open

1. On a staff device: is Tailscale connected? Do other sites open?
2. On the server (or ask the developer): `systemctl status dentalicord-app dentalicord-db`,
   `journalctl -u dentalicord-app -n 100`, `curl -fsS http://127.0.0.1:8080/healthz`.
3. Restart: `systemctl restart dentalicord-db dentalicord-app`.
4. If an update last night is the cause, see [updates.md](updates.md) (promote the
   previous version).

## While the app is down

Use the paper visit form. An Admin prints a stack of it in advance from **Operations →
Paper visit form** and keeps it at the desk. Fill one per visit by hand, including the
date and time of the visit.

When the app is back, enter each paper form as a visit, with the real visit time, and
write on the form when and by whom it was entered. Keep the paper forms with the
practice's records.

## The server is lost

Follow "Full restore onto new hardware" in [backup-restore.md](backup-restore.md).

## Suspected breach

Follow the practice's breach runbook (kept with the practice, not in this repository).
First steps: end all sessions (`dentalicord-ops ops revoke-sessions --all`), reset
passwords, keep the logs and the audit log, contact the developer.

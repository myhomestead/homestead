# Backups and recovery

Homestead stores structured data in one SQLite database (`homestead.db`) and uploaded files beside it (`homestead.db.files/`). Built-in backups produce encrypted, deduplicated snapshots that you can store in any local folder, external drive, or cloud-synced directory (iCloud Drive, Dropbox, Google Drive, OneDrive, or S3 via `rclone`).

---

## The emergency recovery key

During first-run setup, or anytime in **Settings**, then **Backups** (`#/settings`), generate an emergency recovery key (`XXXX-XXXX-...`, 160 random bits). Homestead displays it once so you can save it in a password manager or print it.

Your recovery key has two uses:

1. **Decrypting backups.** It is the only key that decrypts and restores your `.hsbackup` snapshots.
2. **Emergency superuser recovery.** `POST /v1/sessions:recover` (`{ "recovery_key": "..." }`) lets a superuser regain access if every passkey and device is lost. Homestead rate-limits this endpoint to 5 attempts per hour and logs every attempt to `/v1/auth-events`.

Homestead stores only an Argon2id hash of the recovery key. Generating a new key (`POST /v1/homestead:createRecoveryKey`) rotates the active key for future backups. Keep the old key if you still need to restore older snapshots.

---

## Encrypted deduplicated snapshots

Every snapshot is encrypted with XChaCha20-Poly1305 in 1 MB authenticated chunks. Homestead wraps each snapshot's random data key with a key derived from your recovery key using Argon2id. Chunks are numbered and bound to the header via AAD, so truncated, reordered, or tampered archives fail verification instead of partially restoring.

### Storage modes (`blob_mode`)

- **`deduplicated` (default).** Each `.hsbackup` snapshot holds the encrypted SQLite database (`VACUUM INTO`) and a blob manifest. Each uploaded file is encrypted once into `<folder>/blobs/<2-hex>/<hmac>.hsblob`, using keyed HMAC filenames so cloud providers cannot see content hashes. Unchanged files are never re-encrypted or re-uploaded, and pruning old snapshots removes unreferenced `.hsblob` files automatically.
- **`db_only`.** Snapshots contain only the encrypted SQLite database (records, schemas, policies, users, apps, hooks, and settings) without file blobs. Use this mode when storage quotas are tight.

### Run and verify backups

Use **Settings**, then **Backups** (`#/settings`) in the Admin Console or run the CLI:

```sh
# Trigger an immediate encrypted backup
homestead backup now

# List snapshots and deduplicated repository storage stats
homestead backup list

# Verify snapshot header, or full DB PRAGMA integrity_check and every blob AEAD tag and SHA-256
homestead backup verify --recovery-key "XXXX-XXXX-..."
```

### Automatic schedule, retention, and location

- **Automatic schedule.** Runs every 24 hours while `homestead serve` is running, starting 1 hour after startup.
- **Retention.** Keeps the newest 14 snapshots by default (`keep` accepts `1` to `365`).
- **Location.** Defaults to `<db>.backups`. Change it in **Settings**, then **Backups**, or over HTTP:
  ```sh
  curl -X PATCH http://localhost:8787/v1/homestead/backup-settings \
    -H "Authorization: Bearer $SUPERUSER_TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"folder":"/mnt/backups/homestead","blob_mode":"deduplicated","keep":30}'
  ```

---

## Restore and move to a new machine

Restore always runs on a fresh Homestead instance before first-run setup so you cannot accidentally overwrite a live database.

<!-- tabs:start -->
#### First-run setup UI (recommended)
1. Install and start `homestead serve --open` on the new machine, pointing at an empty `--dir` or `--db`.
2. On the setup screen, select **Restore a backup**.
3. Choose your encrypted deduplicated backup folder (`POST /v1/homestead:restoreFromFolder`) or a portable `.hsbackup` file (`POST /v1/homestead:restore`), enter your recovery key, and submit.

#### Headless and scripted HTTP restore
> [!WARNING]
> Do not set `HOMESTEAD_SUPERUSER_EMAIL` or `HOMESTEAD_SUPERUSER_PASSWORD` before restoring. Those environment variables complete first-run setup automatically on startup and close the pre-setup `:restore` and `:restoreFromFolder` endpoints.

Start a fresh `homestead serve` pointing at an empty `--dir` or `--db`, note the one-time `Setup code` printed in the logs, and call one of the restore endpoints:

```sh
# Restore from a deduplicated backup folder on the server
curl -X POST http://127.0.0.1:8787/v1/homestead:restoreFromFolder \
  -H "X-Setup-Code: $SETUP_CODE" \
  -H "X-Recovery-Key: $RECOVERY_KEY" \
  -H "Content-Type: application/json" \
  -d '{"folder": "/mnt/backups/homestead"}'

# Or upload a portable .hsbackup file downloaded via GET /v1/backups/{name}:download
curl -X POST http://127.0.0.1:8787/v1/homestead:restore \
  -H "X-Setup-Code: $SETUP_CODE" \
  -H "X-Recovery-Key: $RECOVERY_KEY" \
  -H "Content-Type: application/octet-stream" \
  --data-binary @homestead-2026-12-29.hsbackup
```
<!-- tabs:end -->

Restore brings back collections, records, blobs, users, groups, grants, policies, hooks, actions, schedules, and settings.

> [!NOTE]
> WebAuthn passkeys are bound to the origin (domain) where they were registered. If your new server uses the same HTTPS `--origin`, existing passkeys keep working. If the domain changed, sign in with email and password or your recovery key, then register new passkeys.

---

## Backup API and audit logs

### Backup endpoints

| Method and path | Purpose |
| --- | --- |
| `POST /v1/homestead:backup` | Trigger a backup immediately |
| `GET /v1/backups` | List snapshots and deduplicated storage stats |
| `GET /v1/backups/{name}:download` | Download a self-contained portable `.hsbackup` (pass `?mode=snapshot` for the raw snapshot) |
| `POST /v1/homestead:verifyBackup` | Verify header, or decrypt and run `PRAGMA integrity_check` and blob verification with `recovery_key` |
| `GET /v1/homestead/backup-settings` and `PATCH /v1/homestead/backup-settings` | Read or update folder, `blob_mode`, `enabled`, and `keep` |
| `POST /v1/homestead:restore` | Restore from an uploaded `.hsbackup` archive (pre-setup only) |
| `POST /v1/homestead:restoreFromFolder` | Restore from a local deduplicated backup folder (pre-setup only) |

### Audit and activity logs

- **Change feed.** `GET /v1/changes` and `/v1/changes:stream` expose an ordered change log filtered to each caller's permissions.
- **Access log.** `GET /v1/access-log?days=7&principal=` returns daily per-collection read and write summaries for apps and agents, retained for 90 days.
- **Auth events.** `GET /v1/auth-events` records logins, failures, password resets, impersonations, revocations, and restores.
- **Agent activity.** The `#/activity` view in the Admin Console shows live MCP sessions, agent writes, and one-click undo.

---

## Next steps

<!-- cards:start -->
- [Going to production](production.md): Reverse proxies, Docker Compose, `systemd`, and the production security checklist.
- [Guardrails, kill switch, and undo](guardrails.md): Reverse single mistakes with one-click undo instead of restoring a full backup.
- [Troubleshooting and FAQ](troubleshooting.md): Recover from a lost device or forgotten recovery key.
<!-- cards:end -->

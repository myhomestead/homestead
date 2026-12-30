# Backups & Recovery

Homestead stores all structured data in one SQLite database (`homestead.db`) and uploaded files beside it (`homestead.db.files/`). Built-in backups produce **encrypted, deduplicated snapshots** safe to store in any local folder, external drive, or cloud-synced directory (iCloud Drive, Dropbox, Google Drive, OneDrive, or S3 via `rclone`).

---

## 1. The Emergency Recovery Key

During first-run setup—or anytime in **Settings → Backups** (`#/settings`)—generate an emergency recovery key (`XXXX-XXXX-...`, 160 random bits). It is displayed **once** so you can save it in a password manager or print it.

Your recovery key serves two roles:
1. **Decrypting backups:** It is the only key that can decrypt and restore your `.hsbackup` snapshots.
2. **Emergency superuser recovery:** `POST /v1/sessions:recover` (`{ "recovery_key": "..." }`) lets a superuser regain access if every passkey and device is lost (rate-limited to 5 attempts/hour and logged to `/v1/auth-events`).

Homestead stores only an Argon2id hash of the recovery key. Generating a new key (`POST /v1/homestead:createRecoveryKey`) rotates the active key for future backups—keep the old key if you may still need to restore older snapshots.

---

## 2. Encrypted Deduplicated Snapshots

Every snapshot is encrypted with **XChaCha20-Poly1305** in 1 MB authenticated chunks using a random data key wrapped with a key derived from your recovery key (Argon2id). Chunks are numbered and bound to the header via AAD, so truncated, reordered, or tampered archives fail verification instead of partially restoring.

### Storage Modes (`blob_mode`)

- **`deduplicated` (default):** Each `.hsbackup` snapshot holds the encrypted SQLite database (`VACUUM INTO`) and a blob manifest, while each uploaded file is encrypted **once** into `<folder>/blobs/<2-hex>/<hmac>.hsblob` (keyed HMAC filenames hide content hashes from cloud providers). Unchanged files are never re-encrypted or re-uploaded, and pruning old snapshots garbage-collects unreferenced `.hsblob` files automatically.
- **`db_only`:** Snapshots contain only the encrypted SQLite database (records, schemas, policies, users, apps, hooks, and settings) without file blobs—useful for tight storage quotas.

### Running & Verifying Backups

Use **Settings → Backups** (`#/settings`) in the Console or the CLI:

```sh
# Trigger an immediate encrypted backup
homestead backup now

# List snapshots and deduplicated repository storage stats
homestead backup list

# Verify snapshot header, or full DB PRAGMA integrity_check + every blob AEAD tag & SHA-256
homestead backup verify --recovery-key "XXXX-XXXX-..."
```

### Automatic Schedule, Retention & Location

- **Automatic schedule:** Runs every **24 hours** while `homestead serve` is running (first run 1 hour after startup).
- **Retention:** Keeps the newest **14** snapshots by default (`keep`: `1`–`365`).
- **Location:** `<db>.backups` by default. Change it in **Settings → Backups** or via HTTP:
  ```sh
  curl -X PATCH http://localhost:8787/v1/homestead/backup-settings \
    -H "Authorization: Bearer $SUPERUSER_TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"folder":"/mnt/backups/homestead","blob_mode":"deduplicated","keep":30}'
  ```

---

## 3. Restoring & Moving to a New Machine

Restore runs on a **fresh Homestead instance before first-run setup** (so you never accidentally overwrite a live database).

<!-- tabs:start -->
#### First-Run Setup UI (Recommended)
1. Install and start `homestead serve --open` on the new machine (pointing at an empty `--dir` / `--db`).
2. On the setup screen, choose **Restore a backup**.
3. Select either your encrypted deduplicated backup folder (`POST /v1/homestead:restoreFromFolder`) or a portable `.hsbackup` file (`POST /v1/homestead:restore`), enter your recovery key, and submit.

#### Headless / Scripted HTTP Restore
Start a fresh `homestead serve` pointing at an empty `--dir` / `--db` (note the printed one-time `Setup code`), then restore over HTTP:

> [!WARNING]
> **Do not** set `HOMESTEAD_SUPERUSER_EMAIL` / `HOMESTEAD_SUPERUSER_PASSWORD` before restoring. Those env vars auto-complete first-run setup on startup, which closes the pre-setup `:restore` / `:restoreFromFolder` endpoints.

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

Everything comes back intact: collections, records, blobs, users, groups, grants, policies, hooks, actions, schedules, and settings.

> [!NOTE]
> **Passkeys after moving:** WebAuthn passkeys are bound to the origin (domain) where they were registered. If your new server uses the same HTTPS `--origin`, existing passkeys keep working. If the domain changed, sign in with email + password or your recovery key and enroll new passkeys.

---

## 4. Backup API & Audit Logs

### Backup Endpoints

| Method & Path | Purpose |
| --- | --- |
| `POST /v1/homestead:backup` | Trigger a backup immediately |
| `GET /v1/backups` | List snapshots and deduplicated storage stats |
| `GET /v1/backups/{name}:download` | Download a self-contained portable `.hsbackup` (`?mode=snapshot` for raw snapshot) |
| `POST /v1/homestead:verifyBackup` | Verify header, or decrypt + run `PRAGMA integrity_check` and blob verification with `recovery_key` |
| `GET/PATCH /v1/homestead/backup-settings` | Configure folder, `blob_mode`, `enabled`, and `keep` |
| `POST /v1/homestead:restore` | Restore from an uploaded `.hsbackup` archive (pre-setup) |
| `POST /v1/homestead:restoreFromFolder` | Restore directly from a local deduplicated backup folder (pre-setup) |

### Audit & Activity Logs

- **Change feed (`GET /v1/changes`, `/v1/changes:stream`):** Ordered change log filtered to each caller's permissions.
- **Access log (`GET /v1/access-log?days=7&principal=`):** Daily per-collection read/write summaries by apps and agents (90-day retention).
- **Auth events (`GET /v1/auth-events`):** Full audit trail of logins, failures, resets, impersonations, revocations, and restores.
- **Agent Activity (`#/activity`):** Real-time dashboard of live MCP sessions, agent writes, and 1-click undo.

---

## Next Steps

<!-- cards:start -->
- [Going to Production](production.md) — Reverse proxies, Docker Compose, `systemd`, and security checklist.
- [Guardrails, Kill Switch & Undo](guardrails.md) — Reverse single mistakes with 1-click undo without restoring a full backup.
- [Troubleshooting & FAQ](troubleshooting.md) — Recover from a lost device or forgotten recovery key.
<!-- cards:end -->

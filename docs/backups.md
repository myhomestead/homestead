# Backups & Recovery

Homestead stores all of your structured data in one SQLite database (`homestead.db`) and uploaded files beside it (`homestead.db.files/`). Built-in backups produce **encrypted, deduplicated snapshots** that are safe to store in any local folder, external drive, or cloud-synced directory (iCloud Drive, Dropbox, Google Drive, OneDrive, S3/rclone).

---

## 1. The Emergency Recovery Key

During setup—or anytime in **Settings → Backups** (`#/settings`)—generate an emergency recovery key (`XXXX-XXXX-...`, 160 random bits). It is displayed **once** so you can save it in a password manager or print it.

Your recovery key serves two purposes:
1. **Decrypting backups:** It is the only key that can decrypt and restore your `.hsbackup` snapshots.
2. **Emergency account recovery:** `POST /v1/sessions:recover` (`{ "recovery_key": "..." }`) lets a superuser regain access if every passkey and device is lost (rate-limited to 5 attempts/hour and logged to `/v1/auth-events`).

Homestead stores only an Argon2id hash of the recovery key. Generating a new key (`POST /v1/homestead:createRecoveryKey`) replaces the active key for future backups—keep the old key if you may still need to open older snapshots.

---

## 2. Encrypted Deduplicated Backups

Every snapshot is encrypted with **XChaCha20-Poly1305** in 1 MB authenticated chunks using a random data key wrapped with a key derived from your recovery key (Argon2id). Chunks are numbered and bound to the header via AAD, so truncated, reordered, or tampered archives fail verification instead of partially restoring.

### Storage Modes

- **Deduplicated mode (`blob_mode: "deduplicated"`, default):** Each `.hsbackup` snapshot holds the encrypted SQLite database (`VACUUM INTO`) and a blob manifest, while each uploaded file is encrypted **once** into `<folder>/blobs/<2-hex>/<hmac>.hsblob` (keyed HMAC filenames hide content hashes from cloud storage providers). Unchanged files are never re-encrypted or re-uploaded, and pruning old snapshots garbage-collects unreferenced `.hsblob` files automatically.
- **Database-only mode (`blob_mode: "db_only"`):** Snapshots contain only the encrypted SQLite database (records, schemas, policies, users, apps, hooks, and settings) without copying file blobs—useful for tight storage quotas.

### Running & Verifying Backups

Use the Console (**Settings → Backups**) or the CLI:

```sh
# Trigger an immediate encrypted backup
homestead backup now

# List snapshots and deduplicated repository storage stats
homestead backup list

# Verify the latest snapshot header, or full DB integrity + every blob AEAD tag & SHA-256
homestead backup verify --recovery-key "XXXX-XXXX-..."
```

### Schedule, Retention & Location

- **Automatic schedule:** Runs once every 24 hours while `homestead serve` is running (first run 1 hour after startup).
- **Retention:** Keeps the newest **14** snapshots by default (`keep`: `1`–`365`).
- **Location:** `<db>.backups` by default. Change it in **Settings → Backups** or via:
  ```sh
  PATCH /v1/homestead/backup-settings
  { "folder": "/Volumes/Backups/Homestead", "blob_mode": "deduplicated", "keep": 30 }
  ```

### Backup API Endpoints

| Method & Path | Purpose |
| --- | --- |
| `POST /v1/homestead:backup` | Run a backup immediately |
| `GET /v1/backups` | List snapshots and deduplicated storage stats |
| `GET /v1/backups/{name}:download` | Stream a self-contained portable `.hsbackup` file (`?mode=snapshot` downloads the raw snapshot) |
| `POST /v1/homestead:verifyBackup` | Verify header, or decrypt & run `PRAGMA integrity_check` + blob verification when `recovery_key` is provided |
| `PATCH /v1/homestead/backup-settings` | Configure destination folder, `blob_mode`, and retention count |

---

## 3. Restoring & Moving to a New Machine

### Via CLI (Headless / Server / Docker)

Point `homestead serve` at a fresh database path with `--restore` (accepts either a deduplicated backup folder or a portable `.hsbackup` file):

```sh
HOMESTEAD_RECOVERY_KEY="XXXX-XXXX-..." \
homestead serve --db /path/to/new/homestead.db --restore /path/to/backup-folder
```

### Via First-Run Setup UI

1. Install and start Homestead on the new machine before completing first-run setup.
2. On the setup screen, choose **Restore a backup**.
3. Select either your encrypted backup folder (`POST /v1/homestead:restoreFromFolder`) or a portable `.hsbackup` file (`POST /v1/homestead:restore`), and enter your recovery key.

Everything comes back intact: collections, records, blobs, users, groups, grants, policies, hooks, actions, schedules, and settings.

> **Passkeys after moving:** WebAuthn passkeys are bound to the origin (domain) where they were created. If your new server uses the same HTTPS domain behind a reverse proxy, existing passkeys keep working. If the URL changed, sign in with email + password or your recovery key and register new passkeys.

---

## 4. Audit & Activity Logs

- **Change feed (`GET /v1/changes`, `GET /v1/changes:stream`):** Ordered change log filtered to each caller's permissions, powering real-time SSE and offline sync.
- **Access log (`GET /v1/access-log?days=7&principal=`):** Operator view summarizing daily per-collection reads and writes by apps and agents (retained for 90 days).
- **Auth events (`GET /v1/auth-events`):** Full audit trail of logins, failed attempts, password resets, impersonations, and session revocations.
- **Agent Activity (`#/activity`):** Real-time view of connected MCP sessions, agent mutations, and 1-click undo.

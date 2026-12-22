# Backups, recovery and moving

## The recovery key

The admin gets a recovery key when they set up (`XXXX-XXXX-…`, 160 random
bits). It's shown once, to write down. It does two jobs:

- **Getting back in.** `POST /v1/sessions:recover {recovery_key}` signs in
  the first admin when every device and passkey is gone. It allows 5 tries
  an hour, and every use is logged and shown to the admins.
- **Opening backups.** It's the only way to decrypt one.

The hub keeps only an Argon2id hash of the key. Making a new key
(`POST /v1/homestead:createRecoveryKey`) replaces the old one. Backups made
earlier still need the old key.

## Backups

Backups use an encrypted, deduplicated repository inside your backup folder
(Format 2, with full backward compatibility for Format 1 portable files).
Everything is encrypted with XChaCha20-Poly1305 in 1 MB chunks using a random
data key wrapped with a key derived from your recovery key (Argon2id). Chunks
are numbered and authenticated with the header as AAD, so a cut-off, reordered,
or tampered backup fails verification and restore instead of half-restoring.
See `crates/core/src/backup.rs` for the format.

- **Deduplicated mode (default, `blob_mode: "deduplicated"`):** each daily
  `.hsbackup` snapshot holds only the encrypted SQLite database (`VACUUM INTO`)
  and blob manifest, while every file is encrypted **once** into
  `<folder>/blobs/<2-hex>/<hmac>.hsblob` (keyed HMAC filenames prevent leaking
  content hashes to cloud folders). Unchanged files are never rewritten or
  re-uploaded, and pruning old snapshots automatically garbage-collects
  unreferenced `.hsblob` files once no retained snapshot needs them.
- **Database-only mode (`blob_mode: "db_only"`):** optional setting for tight
  cloud quotas — daily `.hsbackup` snapshots contain only the encrypted
  database (records, settings, apps, and people) without copying file blobs.
- **When:** once a day while the hub runs, starting an hour after it
  starts. `POST /v1/homestead:backup` backs up right away.
- **How many:** it keeps the newest 14 (`keep`, 1-365).
- **Where:** `<db>.backups` by default. `PATCH /v1/homestead/backup-settings
  {"folder": "/Volumes/Backup", "blob_mode": "deduplicated"}` changes it. Any
  folder works, including a cloud-synced one (iCloud Drive, Dropbox, Google
  Drive, OneDrive), since it only ever holds ciphertext.
- `GET /v1/backups` lists snapshots along with deduplicated repository storage
  stats (`repo`).
- `GET /v1/backups/{name}:download` streams a self-contained portable
  `.hsbackup` archive (assembling deduplicated blobs on the fly); add
  `?mode=snapshot` to download the raw snapshot file directly.
- `POST /v1/homestead:verifyBackup` checks the latest backup header, or with
  `recovery_key` decrypts the database (`PRAGMA integrity_check`) and verifies
  the AEAD tag and SHA-256 of every referenced deduplicated blob without
  writing files to temp disk.
- If a nightly backup fails, admins get a note.

## Moving to a new computer

1. Install the macOS desktop app (or `homestead-hub`) on the new computer and
   open it. It opens on the setup screen.
2. Choose **Restore a backup**, pick either your **Homestead Backups folder**
   (calls `POST /v1/homestead:restoreFromFolder`, local-only, restoring
   deduplicated files directly from disk) or a portable `.hsbackup` file
   (calls `POST /v1/homestead:restore`), and enter the recovery key. Both work
   only before setup.
3. Everything comes back: records, files, apps, shares, people and their
   sign-ins. Turn the old computer's Homestead off.

Without the desktop app:
`HOMESTEAD_RECOVERY_KEY=… homestead serve --db new.db --restore /path/to/Homestead\ Backups`
(accepts either a backup folder or a `.hsbackup` file).

Passkeys are tied to the address they were made at. If the new computer
serves the Homestead at a different address, sign in with the recovery key
or local sign-in and add new passkeys. Behind a reverse proxy, the address
stays the same.

## Change feed & offline sync

`GET /v1/changes` (and `GET /v1/changes:stream` for SSE) is a feed of changes since a cursor, filtered to what the
caller may see. `@myhomestead/sdk` uses it for live updates and
reconnecting offline edits. See [`docs/aep-client-sdk.md`](aep-client-sdk.md).

## The access log

`GET /v1/access-log?days=7&principal=` (admins) counts, per day, what each
app and guest read and changed in each collection. It doesn't track people
using their own Homestead. It keeps 90 days. Sign-ins and access changes
are in `GET /v1/auth-events`.

## Not done yet

- Copying backups off-site peer-to-peer to another family member's Homestead.
- Restoring one record or file from a backup. For now it's all or nothing;
  undo and revisions cover most mistakes.
- Choosing what time of day backups run.

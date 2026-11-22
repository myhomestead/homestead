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

A backup is one file: a database snapshot (`VACUUM INTO`) plus every file,
encrypted with XChaCha20-Poly1305 in 1 MB chunks. The hub keeps a random
data key, so it can back up on its own. Each backup carries that data key
wrapped with a key derived from the recovery key (Argon2id). Chunks are
numbered and the last one is marked, so a backup that's been cut off,
reordered or tampered with fails to restore instead of half-restoring. See
`crates/core/src/backup.rs` for the format.

- **When:** once a day while the hub runs, starting an hour after it
  starts. `POST /v1/homestead:backup` backs up right away.
- **How many:** it keeps the newest 14 (`keep`, 1-365).
- **Where:** `<db>.backups` by default. `PATCH /v1/homestead/backup-settings
  {"folder": "/Volumes/Backup"}` changes it. Any folder works, including a
  cloud-synced one, since it only ever holds ciphertext.
- `GET /v1/backups` lists backups, and `GET /v1/backups/{name}:download`
  downloads one.
- If a nightly backup fails, admins get a note.

## Moving to a new computer

1. Install the desktop app on the new computer and open it. It opens on the
   setup screen.
2. Choose **Restore a backup**, pick the file, and enter the recovery key.
   This calls `POST /v1/homestead:restore` with the backup as the body and
   the `X-Setup-Code` and `X-Recovery-Key` headers, and it works only
   before setup.
3. Everything comes back: records, files, apps, shares, people and their
   sign-ins. Turn the old computer's Homestead off.

Without the desktop app:
`HOMESTEAD_RECOVERY_KEY=… homestead-hub --db new.db --restore homestead-….hsbackup`.

Passkeys are tied to the address they were made at. If the new computer
serves the Homestead at a different address, sign in with the recovery key
or local sign-in and add new passkeys. Through the front door, the address
stays the same.

## Sync for native apps

`GET /v1/changes` is a feed of changes since a cursor, filtered to what the
caller may see. See `docs/apps.md`.

## The access log

`GET /v1/access-log?days=7&principal=` (admins) counts, per day, what each
app and guest read and changed in each collection. It doesn't track people
using their own Homestead. It keeps 90 days. Sign-ins and access changes
are in `GET /v1/auth-events`.

## Not done yet

- Copying backups off-site on their own, for example to a family member's
  Homestead.
- Restoring one record or file from a backup. For now it's all or nothing;
  undo and revisions cover most mistakes.
- Choosing what time of day backups run.

# Building Homestead apps

An app is a bundle: a `manifest.json` and the files it names. The hub
checks the bundle, shows an admin what it asks for, and runs it.

## Manifest

```json
{
  "manifest_version": 1,
  "id": "photo-digest",
  "display_name": "Photo Digest",
  "version": "1.0.0",
  "description": "A weekly pick of the kids' photos for the grandparents.",
  "permissions": ["photos:read", "blobs:read", "people:read"],
  "extensions": ["photo_digest"],
  "pages": {"entry": "index.html"},
  "handlers": [
    {"id": "send", "file": "send.js", "schedule": "0 9 * * SUN"},
    {"id": "tag", "file": "tag.js", "triggers": [{"collection": "photos", "on": ["create"]}]}
  ],
  "surfaces": [
    {"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}
  ]
}
```

| Field | Rules |
| --- | --- |
| `manifest_version` | Always `1` for now |
| `id` | Lowercase letters, digits and hyphens, starting with a letter (AEP-122) |
| `version` | `major.minor.patch` |
| `permissions` | Scopes: `<collection>:read`, `<collection>:write`, or `*:read`. `blobs` covers files |
| `extensions` | The `ext.<namespace>` keys the app may write. Defaults to the ID with `_` for `-` |
| `pages.entry` | The app's main page, for household members |
| `handlers` | JavaScript files run in the hub's sandbox: on a five-field cron `schedule`, on `triggers` when records are created, updated or deleted, or when called |
| `surfaces` | Pages the app can share with people by invite |

Unknown fields are rejected, so typos fail loudly.

## Rules the hub enforces

- **Core fields are shared.** A record's top level holds only its type's
  fields (see `crates/core/src/schema.rs`). Anything app-specific goes under
  `ext.<namespace>`.
- **Apps can't touch each other's fields.** An app may only write its own
  `ext` namespaces. Trying to change or remove another's is refused.
- **Apps see household data only**, in the collections their permissions
  name. Personal records stay with their owners.
- **A trigger needs a permission** for the collection it watches.
- **File paths** in a bundle are relative and limited to letters, digits,
  `-`, `_` and `.`, so a bundle can't write outside itself.

## The install screen

`Manifest::permission_summary` turns a manifest into the plain-language list
an admin approves, for example:

- Read photos
- Add its own fields to records (photo_digest)
- Run "send" on a schedule (0 9 * * SUN)
- Run "tag" when photos are created
- Share a page with people you invite: "This week's photos"

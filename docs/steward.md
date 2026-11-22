# The steward

The steward is the Homestead's own caretaker. It never changes anything by
itself. Everything it wants done arrives as a proposal (proposer
`steward`) that an admin approves, and that can be undone afterwards.

## Install reviews

Every install preview (`POST /v1/apps:previewInstall`, and `app_install`
proposals) carries a `review` list of notes, each `warning` or `info`:

- `*:read`: reads every kind of record.
- `people:write`: can change people, including roles.
- `<collection>:write` when the code never adds or removes records. The
  note suggests `<collection>:extend`.
- Messages and guest sharing.
- Schedules that run every minute.
- Other sites mentioned in the code, which it can't reach anyway.
- Handlers that build code at run time.

Separately, an install is refused if the app's `ext` namespace belongs to
another app, so one app can't write another's fields.

## Duplicates and merges

Every six hours, or on demand with `POST /v1/homestead:runSteward`
(admins), it pairs records that look like the same thing. Pairs must have
the same owner, and the older record is kept.

| Type | Same when |
| --- | --- |
| receipts | store, day and total |
| transactions | description, day, amount and account |
| events | title and start time |
| places | name (and address, if any) |
| photos, documents | the same file |
| tasks | an open task with the same title on the same list |

People are never merged, since that would merge sign-ins.

A merge proposal:
1. Fills in fields the kept record lacks.
2. Joins lists such as attendees.
3. Carries over apps' `ext` fields.
4. Records `ext.steward.merged_from`.
5. Points every record that referred to the other one at the kept one.
6. Soft-deletes the other one.

The same pair is never proposed twice, even after it's turned down. At most
20 merges are proposed per run, and admins get one note in their feed.

## Where its model runs

`GET/PATCH /v1/homestead/steward-settings`:

```json
{"enabled": true,
 "model": {"where": "off" | "this-computer" | "anthropic", "url": "...", "name": "...", "api_key": "..."}}
```

- **`off`** (the default): rules only.
- **`this-computer`:** an OpenAI-compatible server on this computer, such as
  Ollama (`http://localhost:11434`, model `llama3.2` by default). Only
  localhost addresses are accepted.
- **`anthropic`:** Claude through Anthropic's API (default model
  `claude-haiku-5-5`). The key is write-only.

The model only words a proposal's summary. The rules decide what's
proposed. It sees the two records' core fields, never apps' notes. If it
fails or is slow (20 seconds), the rules' own wording is used. Neither
model path has been tried against a live server yet.

# The Steward

The Steward is Homestead's built-in caretaker. It never changes your data on
its own—everything it suggests arrives as a plain-language **Proposal**
(proposer `steward`) that an admin reviews and can reverse with **1-click Undo**.

## Install reviews

Every install preview (`POST /v1/apps:previewInstall` and `app_install`
proposals) includes a `review` list of safety notes (`warning` or `info`):

- Broad scopes like `*:read` or `people:write`.
- Over-broad `<collection>:write` scopes when the app only extends records
  (suggesting `<collection>:extend`).
- Schema overlap notes and proposed field mappings / bidirectional lenses.
- Guest sharing surfaces, frequent schedules, or external URLs mentioned in app
  code (which remain blocked by the zero-network sandbox).

Separately, installs are refused if an app's `ext` namespace collides with
another app.

## Duplicate detection & merge proposals

Every six hours—or on demand via `POST /v1/homestead:runSteward` (admins)—the
Steward scans dynamic collections for likely duplicate records belonging to the
same owner (such as identical file blobs, matching title + date + amount, or
matching normalized names) and proposes keeping the older record.

`people` records are never merged, since that would merge sign-ins.

When approved, a merge proposal:
1. Fills in fields missing on the kept record.
2. Combines list fields and preserves apps' `ext` fields.
3. Records provenance under `ext.steward.merged_from`.
4. Repoints references from other records to the kept record.
5. Soft-deletes the duplicate record (fully reversible via Undo).

The same pair is never proposed twice, even after rejection.

## AI summary wording

The Steward uses Homestead's unified In-App AI configuration (`AiService`,
configured under **AI & Agents → In-App AI**, supporting local Ollama/LM Studio
or an optional Anthropic/OpenAI/Gemini API key; legacy `steward-settings`
configs using `claude-haiku-4-5` or localhost Ollama are automatically migrated).

Deterministic rules always decide *what* to propose—the optional model only
writes a clearer human summary of the proposal. If AI is off, slow, or
unavailable, Homestead falls back immediately to the deterministic summary.

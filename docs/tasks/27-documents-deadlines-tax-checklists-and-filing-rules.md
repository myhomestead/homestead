# Task 27: Deadline & Renewal Radar, Year-over-Year Expected Checklists & Household Filing Rules

Status: Todo
Depends on: [Task 25](./25-flagship-documents-app-intake-fts-and-packets.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Make `Documents` proactively useful throughout the year by adding **Deadline & Renewal Radar** (auto-extracted expiration/due dates + weekly digest notes), **Year-over-Year Expected Document Checklists** (e.g. automatic Tax Season checklists generated from prior years' documents), and **Household-Defined Filing Rules** so families can extend `Documents` to new categories without editing code.

## Why
Most important household documents carry either a ticking clock (insurance renewals, warranties, passports, unpaid bills) or an annual cadence (W-2s, 1099s, 1098s, property taxes, charity letters). Turning a passive archive into a system that warns you *before* a renewal lapses, tells you which tax forms haven't arrived yet compared to last year, and lets you teach it custom household categories in plain English makes `Documents` genuinely irreplaceable.

## Changes Required

### 1. Additive Schema Additions (`examples/documents/manifest.json`)
- **Extend `documents` collection (additive, backwards-compatible with `examples/receipts`):**
  - `action_date` (`timestamp`): extracted due date, renewal date, or expiration date.
  - `action_kind` (`enum: ["none", "due", "renewal", "expiration", "follow_up"]`).
  - `action_summary` (`string`): plain-language action (e.g., *"Auto insurance renews"*, *"Passport expires"*).
  - `action_status` (`enum: ["open", "done", "dismissed"]`).
  - `custom_type` (`string`): free-form category populated by household rules when a document doesn't fit the built-in `doc_type` list (e.g. `"vet-record"`, `"car-service"`, `"school-form"`).
  - `attributes` (`object` or structured key/value array): custom extracted fields defined by household filing rules (e.g. `{ pet_name: "Milo", next_vaccine: "2027-03-10" }`).
- **Add `document_rules` collection:**
  - `name` (`string`, required), `enabled` (`bool`, default `true`), `priority` (`number`)
  - Match criteria: `match_sender` (`string`), `match_text` (`string`), `match_source` (`string`)
  - Actions: `assign_doc_type` (`string`), `assign_custom_type` (`string`), `assign_tags` (`array<string>`), `assign_collection` (`reference` → `document_collections`), `extraction_prompt` (`string`), `extract_fields` (`array<string>`).
- **Add `expected_documents` collection:**
  - `label` (`string`, required — e.g. `"1099-DIV — Vanguard"`), `year` (`number`, required), `doc_type` (`string`), `merchant_or_org` (`string`), `person` (`reference` → `people`), `expected_month` (`number`, 1–12), `status` (`enum: ["waiting", "received", "skipped"]`), `matched_document` (`reference` → `documents`), `seeded_from` (`reference` → `documents`).

### 2. Classification Rules, Auto-Matching & Scheduled Radar (`examples/documents/handlers/`)
- **Rule-Aware Classifier (`handlers/classify.js`):**
  - Evaluate enabled `document_rules` (ordered by `priority`) against `source_sender`, `title`, `extracted_text`, and `source_label`.
  - Apply deterministic tags/folder/type immediately; when a matched rule specifies `extraction_prompt` / `extract_fields`, include them in `homestead.ai.extract` and store extracted results in `attributes`.
  - Always extract `action_date`, `action_kind`, and `action_summary` when a document contains a clear renewal, expiration, or payment due date (setting `action_status: "open"`).
  - After classifying a document with `tax_year` / `document_date` and `merchant_or_org`, automatically check open `expected_documents` for that year and mark any unambiguous match as `status: "received"` with `matched_document: doc.path`!
- **Weekly Radar & Checklist Seeder (`handlers/radar.js`, `schedule: "0 9 * * MON"` + `from_pages: true`):**
  - Scans `documents` with `action_status == "open"` and `action_date` within the next 60 days (or overdue) and computes a structured radar summary in `homestead.state` (surfaced cleanly in the UI and ready for future push notifications).
  - Supports a callable action `seedExpectedYear({ year })` that inspects the prior year's recurring documents (`tax-form`, `property-tax`, `insurance`, `charitable-donation-receipt`, or user-starred recurring docs) and idempotently generates `expected_documents` rows for `year` (linking `seeded_from` and inferring `expected_month` from the prior year's arrival date!).

### 3. Console / App UI (`examples/documents/App.tsx`)
- **Upcoming & Expiring View (Radar):** Shows overdue and next-60-day deadlines grouped by urgency with 1-click **Mark done**, **Snooze / Dismiss**, or jump directly to the source PDF.
- **Annual / Tax Checklist View:** Year selector (e.g. `2026`), **"Generate from 2025 documents"** button, progress bar (*"6 of 8 received"*), instant click-through to received docs, *"Arrived Feb 14 last year"* hint on waiting items, manual link/add/skip controls, and a 1-click **"Share Tax Packet"** button tying straight into Task 25's Guest Packet surface!
- **Filing Rules Manager:** Clean CRUD panel for household rules with a **"Test rule on recent docs"** dry-run preview showing which existing documents would match.

## Acceptance Criteria
- Classifying an insurance policy or warranty with a renewal/expiration date populates `action_date`, `action_kind`, `action_summary`, and `action_status = "open"`, and appears in the **Upcoming & Expiring** view.
- Running `seedExpectedYear({ year: 2026 })` on a vault containing 2025 W-2 / 1099 / property-tax docs creates matching `expected_documents` rows with `status: "waiting"` and `expected_month` set; ingesting the matching 2026 document automatically flips the item to `"received"` and links `matched_document`.
- Creating a `document_rules` entry (e.g. sender contains `oakwoodvet`) automatically assigns `custom_type`, tags, folder, and custom `attributes` on newly ingested matching documents—with zero code edits and zero breakage to `examples/receipts`.

## Tests
- Integration tests in `crates/hub/tests/api.rs` exercising:
  - `handlers/classify.js` with active `document_rules` (deterministic tag/folder/type assignment + custom attribute extraction + `action_date` extraction).
  - `handlers/radar.js` `seedExpectedYear` idempotency + automatic checklist fulfillment when a matching next-year document is classified.
  - Backwards compatibility check verifying `examples/receipts` still mirrors medical and charitable documents with zero Steward warnings.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

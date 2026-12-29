# Recipes & Cookbook

Five complete, copy-pasteable patterns combining `homestead.yaml`, Permissions v2 CEL, Brokered AI, and `@myhomestead/sdk`. Drop any YAML snippet into `homestead.yaml` and run `homestead dev --open`.

---

## 1. Multi-Tenant SaaS Workspace

Isolate customer workspaces using `groups/{tenant}`, give workspace managers approval rights over AI actions, and ensure users never see records belonging to another tenant.

```yaml
api_version: homestead/v1
blueprint:
  id: multi-tenant-saas
  name: Multi-Tenant SaaS

groups:
  acme:
    display_name: Acme Corp
  globex:
    display_name: Globex Inc

collections:
  projects:
    fields:
      - { name: name, kind: string, required: true }
      - { name: status, kind: enum, values: [active, archived], default: active }
      - { name: internal_billing_code, kind: string }
    policy:
      # Only members of the owning group (e.g. owner: "groups/acme") can read/write
      default_posture: owner_and_grants
      delete:
        require_proposal: "actor.is_agent"
      approve:
        # Any manager of the owning group can approve proposals automatically;
        # optionally allow any member of that group to approve:
        allow: "in_group(actor, record.owner)"
        deny: "proposal.acting_person == actor.path"
      fields:
        internal_billing_code:
          read: "!actor.is_agent"
          write: "!actor.is_agent"
```

When creating a record for Acme, set `owner: "groups/acme"`:

```ts
await hs.collection("projects").create({
  name: "Q1 Roadmap",
  owner: "groups/acme",
});
```

---

## 2. In-App React Agent Approval Queue (`canDecide: true`)

Embed a live "Pending My Approval" inbox directly inside your own frontend so team managers don't need Admin Console access to review agent proposals:

```tsx
import { useEffect, useState } from "react";
import { createClient, type Proposal } from "@myhomestead/sdk";

const hs = createClient();

export function ApprovalQueue() {
  const [items, setItems] = useState<Proposal[]>([]);

  async function refresh() {
    const pending = await hs.proposals.list({ status: "pending", canDecide: true });
    setItems(pending);
  }

  useEffect(() => {
    refresh();
    // Re-fetch whenever records or proposals update
    const stop = hs.records.watch("*", () => refresh());
    return stop;
  }, []);

  return (
    <section>
      <h2>Pending My Approval ({items.length})</h2>
      {items.map((p) => (
        <article key={p.id}>
          <h3>{p.title || p.id}</h3>
          <p>{p.reason || p.policy_reason}</p>
          <button onClick={async () => { await hs.proposals.approve(p); refresh(); }}>
            Approve
          </button>
          <button
            onClick={async () => {
              const note = window.prompt("What should the agent change?");
              if (note) {
                await hs.proposals.requestChanges(p, note);
                refresh();
              }
            }}
          >
            Request changes
          </button>
          <button onClick={async () => { await hs.proposals.reject(p, { reason: "Declined" }); refresh(); }}>
            Reject
          </button>
        </article>
      ))}
    </section>
  );
}
```

---

## 3. Receipt Upload & Zero-Worker Vision OCR Pipeline

Upload a receipt image or PDF as a `blobs/{id}`, attach it to an `expenses` record, and let a zero-worker AI `before_create` hook automatically extract the merchant, total, and category using the `vision` tier—no separate OCR service needed:

```yaml
api_version: homestead/v1
blueprint:
  id: receipt-ocr
  name: Receipt OCR Pipeline

collections:
  expenses:
    fields:
      - { name: receipt, kind: reference, collection: blobs, required: true }
      - { name: merchant, kind: string, default: "Pending OCR" }
      - { name: amount, kind: number, default: 0, minimum: 0 }
      - { name: category, kind: enum, values: [meals, travel, software, hardware, other], default: other }
    policy:
      default_posture: owner_and_grants

hooks:
  extract-receipt:
    collection: expenses
    event: before_create
    ai:
      tier: vision
      mode: mutate
      blob_fields: [receipt]
      prompt: "Read the attached receipt and extract the merchant name, total amount, and best category."
      output_schema:
        type: object
        required: [merchant, amount, category]
        properties:
          merchant: { type: string }
          amount: { type: number }
          category: { type: string, enum: [meals, travel, software, hardware, other] }
    mutates_fields: [merchant, amount, category]
```

```ts
const blob = await hs.blobs.upload(receiptFile);
const expense = await hs.collection("expenses").create({ receipt: blob.path });
// `expense.merchant`, `expense.amount`, and `expense.category` are already populated!
```

---

## 4. Public Blog with Private Drafts & Moderated Waitlist

Host your frontend directly from Homestead (`--public-dir ./dist`), allow anonymous visitors to read published posts and submit waitlist signups, and keep unpublished drafts + internal editor notes strictly authenticated:

```yaml
api_version: homestead/v1
blueprint:
  id: public-blog
  name: Public Blog & Waitlist

site:
  dir: ./dist
  mount: root
  spa_fallback: true

collections:
  posts:
    fields:
      - { name: slug, kind: string, required: true, pattern: "^[a-z0-9-]+$" }
      - { name: title, kind: string, required: true }
      - { name: body, kind: string, required: true }
      - { name: published, kind: bool, default: false }
      - { name: editor_notes, kind: string }
    policy:
      default_posture: owner_and_grants
      read:
        allow: "record.published == true || actor.is_authenticated"
      fields:
        editor_notes:
          read: "actor.is_authenticated"

  waitlist:
    fields:
      - { name: email, kind: string, required: true }
      - { name: note, kind: string }
    policy:
      default_posture: admin_only
      create:
        allow: "true"
        require_proposal: "true" # Optional: hold signups in Review Inbox before inserting
```

---

## 5. Nightly Proactive AI Digest (Propose-Only Cron Schedule)

Schedule a built-in AI job every weekday morning to summarize open issues and stage a **human-reviewed Proposal** in `digests`—so nothing publishes to your team before a human clicks **Approve**:

```yaml
api_version: homestead/v1
blueprint:
  id: daily-digest
  name: Proactive AI Digest

collections:
  digests:
    fields:
      - { name: title, kind: string, required: true }
      - { name: summary, kind: string, required: true }
      - { name: highlights, kind: array, of: { kind: string } }
    policy:
      default_posture: authenticated_read

schedules:
  morning-briefing:
    display_name: Weekday Morning Briefing
    cron: "0 8 * * 1-5"
    timezone: UTC
    ai:
      tier: smart
      mode: propose
      target_collection: digests
      prompt: "Draft a concise weekday briefing with title, summary, and top 3 highlights."
      output_schema:
        type: object
        required: [title, summary, highlights]
        properties:
          title: { type: string }
          summary: { type: string }
          highlights: { type: array, items: { type: string } }
```

Test-fire the schedule immediately without waiting for 08:00 UTC:

```sh
homestead schedule trigger morning-briefing
homestead proposal list --status pending
```

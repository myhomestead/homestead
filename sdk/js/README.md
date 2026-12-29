# Homestead SDK (`@myhomestead/sdk`)

An AEP-native, zero-dependency Client SDK for browsers, Node 22+, Bun, Deno, Vite, Next.js, CLIs, and Pull Workers. See the [JavaScript / TypeScript SDK Reference](https://myhomestead.dev/docs/reference/sdk/) and the runnable [Expense Approval Agent tutorial](https://myhomestead.dev/docs/tutorial/).

## Install

```sh
npm install @myhomestead/sdk
```

## 1. Client (`createClient`)

```ts
import { createClient } from "@myhomestead/sdk";
import type { CollectionRecordMap } from "./homestead.d.ts"; // from `homestead typegen`

// Zero-config inside a Homestead-hosted browser app (--public-dir or Blueprint):
// const hs = createClient<CollectionRecordMap>();

// Token mode (scripts, Node/Bun, server-side, agents, local dev):
const hs = createClient<CollectionRecordMap>({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

// Typed collection handle + AEP-160 CEL builder + AEP-158 async iterator
for await (const expense of hs.collection("expenses").iterate({
  where: (e) => e.status.eq("submitted").and(e.amount.gte(100)),
  orderBy: ["-create_time"],
})) {
  console.log(expense.path, expense.merchant, expense.amount);
}

// Nested sub-collections
const subtasks = hs.parent("projects/pr1").collection("tasks");

// AEP-134 Merge Patch + AEP-154 ETag optimistic concurrency retry loop
await hs.collection("expenses").mutate("expenses/exp-coffee", (e) => ({
  category: e.category || "meals",
}));

// AEP-231 batch get, normalized side-loaded expand (depth <= 2 + links:*), links, & blob thumbnails
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});
// page.results[0].author stays canonical "users/alex"; page.included["users/alex"] has the full record
const single = await hs.get("notes/nt-1", { expand: ["author"] });
await hs.links.create("notes/nt-1", "from_document", "documents/doc-1");
const thumbUrl = hs.blobs.url("blobs/bl-1", { variant: "thumb", format: "webp" });

// Real-time SSE watch + global hybrid (FTS5 + semantic) search
const stop = hs.collection("expenses").watch((ev) => console.log(ev.op, ev.record));
const hits = await hs.search("apple");
```

For external browser apps, pass `auth: { mode: "oauth", clientName: "My App" }` to use Homestead's built-in **OAuth 2.1 + PKCE S256** flow with automatic refresh-token rotation, or sign in end-users with `hs.auth.signInWithPassword(...)`.

## 2. Human-in-the-Loop Proposals, Revisions & Operations

When a Permissions v2 policy, `before_*` hook, or guardrail returns `RequireProposal`, mutating methods return an AEP-151 `Operation` (`done: false`):

```ts
const res = await hs.collection("expenses").update("exp-laptop", { status: "approved" });
if (hs.isOperation(res)) {
  console.log("Waiting for human approval:", res.metadata?.proposal);
  const done = await hs.operations.wait(res);
  console.log("Final result:", done.response);
}

// Reviewer helpers: "Pending My Approval" queue, revision loop, and 1-click undo
const pending = await hs.proposals.list({ status: "pending", canDecide: true });
await hs.proposals.requestChanges(pending[0], "Attach the receipt blob first");
await hs.proposals.approve(pending[0], { note: "Verified" });
await hs.proposals.undo(pending[0]);
```

## 3. Pull Workers (Lifecycle Hooks & Custom Actions)

Run `before_*` / `after_*` hooks and custom actions out-of-process with zero inbound ports:

```ts
const worker = hs.worker("payout-worker", { token: process.env.HOMESTEAD_WORKER_TOKEN });

worker.afterUpdate("expenses", async (ctx) => {
  // Deduplicate repeated deliveries using `ctx.invocation_id`
  await ctx.hs!.collection("payouts").create({
    invocation_id: ctx.invocation_id,
    expense: ctx.record.path,
    amount: ctx.record.amount,
    status: "paid",
  });
});

await worker.start();
```

See the [Pull Workers & Webhooks Guide](https://myhomestead.dev/docs/workers/) and [Hooks, Actions & Schedules](https://myhomestead.dev/docs/automation/) for zero-worker AI hooks, cron schedules, `recheck_on_approval`, lease heartbeats, and dead-letter replay.

Test: `npm --prefix sdk/js test` (Node 22+).

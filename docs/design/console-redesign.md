# Homestead console redesign

- **Status:** Proposed design, not an implementation plan approved for release
- **Audience:** Product, design, and engineering
- **Validation baseline:** Repository checkout at `8d065d5` (console refresh branch, including the website work); reviewed 2026-12-20
- **Scope:** The embedded Homestead web console, from first run through daily use and administration.

## Implementation note

PR #128 implements the navigation, review workflow, contextual collection tools, agent credential directory, backup verification, and record activity. Record activity uses paginated, superuser-only proposal and invocation queries plus the record revision API. It matches explicit record and operation identifiers; historical events that never recorded a usable identifier cannot be retrospectively linked. Restore remains a first-run flow for an unconfigured instance.

## Recommendation

Organize the console around **Review, Data, and Agents**, supported by an overview and focused areas for Activity, Build, Access, and Settings. Make proposals a first-class workflow: a reviewer should understand who requested a change, what will change, why it needs review, and what happened after the decision.

Keep Homestead's developer capabilities and precise resource models available in context. Start with the specific result a user needs; reveal CEL, JSON, paths, operation IDs, and transport details when they are useful. Avoid long introductory paragraphs.

The direction is broader than the incremental console refresh in PR #127. It does not assume that the current navigation, layout, or grouping of screens must remain.

### Goals

- Make the backend understandable to a new builder without requiring knowledge of internal protocols.
- Make an agent's access and proposed changes understandable to a person responsible for them.
- Let developers inspect and configure collections, APIs, hooks, actions, workers, permissions, and integrations efficiently.
- Preserve existing behavior and access boundaries during migration.
- Keep the console usable on mobile and with a keyboard or assistive technology.

### Non-goals

- Turn Homestead into a hosted service or assume multiple workspaces or tenants.
- Hardcode the expense example or family applications as product primitives.
- Claim that every historical event, hook result, or permission outcome is already available in a unified view.
- Replace server-side authorization with UI-only checks or introduce an AI-generated explanation as an authority.

## People and jobs

| Person | Job | Useful entry point |
| --- | --- | --- |
| Builder / administrator | Create a collection, connect an agent, configure access, operate the server | Data, Agents, Build, Access, Settings |
| Reviewer | Understand and decide a pending request | Review |
| Operator | Find failed work, inspect a worker or restore a backup | Overview, Activity, Build, Settings |

These are **jobs, not new built-in roles**. The current console and APIs have specific authentication and authorization requirements; a reviewer-only or non-admin experience must not be promised until its supported permissions have been verified end to end. Existing superuser boundaries, grants, and field redaction remain authoritative.

## Navigation and information architecture

```text
Overview       Attention, status, starting points
Review         Pending and decided proposals
Data           Collections, records, schema, contextual access and API
Agents         Agent connections, grants, requests, connection setup
Activity       Proposals, record changes, operations, invocations (as supported)
Build          Actions, hooks, workers, API and credentials
Access         Groups, grants, policies and policy simulator
Settings       Identity, appearance, backups, security, AI settings
```

Keep search / quick jump available globally. Keep links to technical identifiers and relevant documentation close to the task. On small screens, provide a labelled navigation drawer and stack split-pane content; the review decision must remain reachable without hiding its context.

Mapping from today's console:

| Existing | Proposed home |
| --- | --- |
| Data and collection / record views | Data |
| Review Inbox | Review |
| AI & MCP connection management | Agents; AI provider configuration remains in Settings or a Build subpage |
| Access & Policy | Access and contextual collection / agent views |
| Hooks & Actions | Build; invocation details also link from Activity |
| API Tokens and OAuth clients | Build → Credentials; agent-specific access also links from Agents |
| Users & Auth | Access → Users & authentication |
| Settings | Settings |

No controls should disappear during migration. Setup, sign-in, recovery, device approval, OAuth authorization, user management, backups, search, record links / revisions, token lifecycle, AI provider controls, and worker replay are part of the redesign even when not shown in the eight overview concepts.

## Screen designs and validation

The images below are **AI-generated visual concepts**, not screenshots of current software or authoritative specifications. The revised images address the validation findings; the original concepts remain in the same folder. Labels, names, counts, dates, URLs, workspace selectors, and statuses in them are illustrative. They show the direction and need revision against the requirements in this document.

### Overview

![Overview concept](console-mockups/overview.png)

**Job:** Find work that needs attention and reach data or agents quickly.

- Show pending reviews first, with requester, affected resource, time, and a **Review** link. Do not approve directly from the summary.
- Show collections and connections as navigation, not as vanity metrics. Distinguish loading, empty, and failed requests.
- Provide first-run next steps: create a collection; connect a client; choose access. Hide completed steps rather than leaving an onboarding checklist forever.
- Surface failures only where there is a reliable source and clear next action. A running page does not prove every worker, model, agent, backup, or downstream service is healthy.

**Validated:** `GET /v1/homestead/stats` returns collection counts, app count, a pending-proposal count, and a bounded file count, but requires admin access and currently converts a pending-count error to zero. `GET /v1/proposals` supplies the queue and `/v1/agent-connections` supplies permitted connections. See [stats](../../crates/server/src/auth.rs) and [proposal routes](../../crates/server/src/proposals.rs).

**Needs design / engineering:** Define trustworthy, permission-aware summary behavior and handle partial failures without showing a false zero. The overview, unified health summary, and setup checklist do not exist as shown. Do not present an OAuth connection as an actively online MCP session.

### Review

![Review concept](console-mockups/review-v2.png)

**Job:** Make an informed decision about one proposal without losing the queue.

- Queue: requester, title, affected resource, creation time, status, and change count. Support a readable list / detail layout on desktop and a list-to-detail flow on mobile.
- Detail: show the requester's identity as recorded; the resource; all proposed changes; relevant record context the reviewer may access; and a clear current / proposed comparison. Support create, update, delete, restore, links, blobs, schema changes, and unknown change types without dropping information. Do not infer a universally human-readable title from arbitrary JSON.
- Show a policy / hook reason only when supplied. Label raw expressions accurately; a plain-language explanation requires structured evidence. Keep source and operation identifiers available.
- One decision area offers approve, reject, optional note, and edit changes where supported. Explain that a decision applies to the proposal as a whole. Preserve the existing force-approval path only after an explicit conflict and a clear explanation of its consequences.
- Handle pending, approved, rejected, expired, canceled or already-decided states as actually returned; do not assume every state is a proposal status. Show an explicit loading, unavailable, or redacted state for snapshots and related records.
- On stale data, display the changed current record and require review. Handle recheck failures, rejected edits, permission loss, races with another reviewer, and network errors without claiming success. An approval may run configured recheck hooks and can still fail; a successful decision is not proof that later asynchronous work succeeded.

**Validated:** `GET /v1/proposals` supports `status` and `max_page_size`; `GET /v1/proposals/{id}` returns detail / snapshots; `:approve` and `:reject` exist, including edited changes, notes, and `force`. The UI already uses these in [InboxView](../../web/src/console/views/InboxView.tsx). See [proposal API](../../crates/server/src/proposals.rs) and [proposal implementation](../../crates/core/src/proposals.rs). A stale ETag maps to a failed precondition (HTTP 412); the older hooks design document also mentions 409, so implementation and tests take precedence.

**Needs design / engineering:** The queue's current list API has a limit but no page token or server-side actor / text search. A scalable searchable queue needs an API design or an explicitly bounded UI. Plain-language policy explanations and fully typed change renderers need work. Live operation notifications apply to subscribed MCP sessions; do not promise delivery to a disconnected agent.

### Data

![Data concept](console-mockups/data.png)

**Job:** Create and maintain collections and records; understand how a collection is used.

- Collection browser, create collection, schema / field editor, record list and detail, filtering, pagination, relations, revisions, delete / restore, and file handling.
- On a collection, group **Records**, **Fields**, **Access**, and **API & MCP**. Deep-link to the existing policy / API tools where a full contextual editor is not yet available.
- Identify whether a search covers the entire collection or just the currently loaded page; never imply a local filter searched all records. Expose advanced CEL filters without making them the only search path.
- Preserve schema validation, confirmation for destructive operations, and server-provided field visibility.

**Validated:** Dynamic collection and record APIs, paginated record lists, schemas, realtime, live OpenAPI, type generation, and existing console forms are present. See [architecture](../architecture.md), [CollectionView](../../web/src/console/views/CollectionView.tsx), and [RecordView](../../web/src/console/views/RecordView.tsx). The current collection view filters non-CEL text on the loaded page only.

**Needs design / engineering:** Contextual access / API tabs and a cohesive collection layout are new UI. Define full-collection search semantics and how schema / field rules are edited without changing their meaning. The mockup's sample category and dates are fictional.

### Agents

![Agents concept](console-mockups/agents-v2.png)

**Job:** Connect a client, understand its granted access, and change or revoke it.

- List authorized agent connections and relevant agent tokens with a clear distinction between connection, credential, and current session. Do not imply a connection is live merely because it exists.
- Connect flow: explain local vs remote URL; show client-specific configuration; use the existing authorization flow to select scopes; review the requested access before approving.
- Show collection scopes and available actions, with links to requests and policy inspection. Explain that scopes are an upper bound and policies, grants, field restrictions, and hooks can change a particular outcome.
- Allow an authorized owner / superuser to change a supported grant or revoke the connection. Describe the effect and preserve the current authorization checks.

**Validated:** MCP discovery and tools exist; `GET`, `PATCH`, and `DELETE /v1/agent-connections` support listing, changing permissions, and revocation for authorized users. Existing connections expose creation and last-used information in the console. See [agents guide](../agents.md), [OAuth handlers](../../crates/server/src/oauth.rs), and [AiAgentsView](../../web/src/console/views/AiAgentsView.tsx).

**Needs design / engineering:** A complete agent directory combining OAuth connections and static agent tokens, per-agent request history, session liveness, and effective-access summaries needs verification or new aggregation. The revised concept removes the workspace switcher and replaces online badges with an authorized-connection label. Its request history and scope summary still require the aggregation and checks above; sample labels are illustrative.

### Activity

![Activity concept](console-mockups/activity-v2.png)

**Job:** Trace what happened and identify what needs attention.

- Offer a chronological, filterable list with actor, event, resource, time, outcome, and a detail link when the underlying data is visible to the viewer.
- Link a proposal, its operation, a record revision, and an invocation only where a verified identifier or reliable relationship exists. Distinguish an attempted action, a decision, a committed change, and a downstream invocation.
- Show partial history and retention / pagination limits honestly. A failed data source must not appear as an empty history. Do not expose redacted values through summaries or search.
- Expose replay only when the relevant invocation and authorization support it; communicate retries and side effects accurately.

**Validated:** Proposals, operations, revisions, changes, auth events, and invocations exist as separate sources. The [expense example's activity helper](../../examples/expense-approval-agent/activity.mjs) correlates some sources for one record with bounded reads; it is not a general activity API or evidence of complete history.

**Needs design / engineering:** Define a durable, permission-aware event model or aggregation API, pagination, ordering, relationship identifiers, filters, retention, and partial failure behavior. The revised concept separates sources instead of asserting a causal chain; a general activity page still needs the aggregation, pagination, and authorization work above. `GET /v1/access-log` provides aggregated per-day access counts, not a complete event stream.

### Build

![Build concept](console-mockups/build-v3.png)

**Job:** Build or operate integrations without losing access to underlying technical detail.

- Organize Actions, Hooks, Workers, API, and Credentials as related developer tools. Support create / inspect / update / delete or disable where currently supported, plus invocation inspection and authorized replay.
- Show action scope, input / output schema, transport, MCP exposure, status where supported, and generated examples based on the actual live OpenAPI / action definition.
- Keep worker secret handling and token visibility explicit. Preserve distinctions between synchronous / asynchronous behavior, hook failure policy, and retry / dead-letter states.

**Validated:** Routes for workers, hooks, actions, invocations, replay, OpenAPI, and type generation exist; [AutomationView](../../web/src/console/views/AutomationView.tsx) exposes much of the workflow. See [routes](../../crates/server/src/lib.rs) and [hooks and actions](../hooks-and-actions.md).

**Needs design / engineering:** The revised concept uses the documented collection action pattern `POST /v1/{collection}:{action_name}`. Its concrete action and input are examples, not an installed action; generate real examples from the live definition and OpenAPI, and verify availability / meaning of each displayed status. API and credential consolidation is new UI.

### Access

![Access concept](console-mockups/access-v2.png)

**Job:** Understand and configure a specific actor's access, then test a concrete request.

- Preserve groups, membership, grants, collection / field policy, token scopes, and the existing simulator.
- Require the actor, verb, and concrete resource. For create, permit a collection and sample input; for read / update / delete / extend, require a record path. For updates, allow proposed input when rules depend on it.
- Present the returned decision and trace, field redaction, and matched hooks. State that hook behavior cannot be predicted solely from the policy result; do not turn one sample check into a blanket permission guarantee.
- Do not expose information that the viewer is not authorized to see. Reflect authorization errors separately from policy outcomes.

**Validated:** Admin-only `POST /v1/policies:explain` accepts `actor`, `verb`, `resource`, and optional `input`; non-create verbs require a record. It returns policy reasoning and matched before-hook summaries, not execution results for external hooks. See [policy endpoint](../../crates/server/src/permissions.rs) and [input / evaluator](../../crates/core/src/access.rs).

**Needs design / engineering:** The revised concept checks one actor, verb, record, and input and identifies hook outcomes as unsimulated. Actual results must come from the server and reflect the supplied context; do not present one result as universal effective access. Test custom-action authorization separately.

### Settings

![Settings concept](console-mockups/settings-v2.png)

**Job:** Maintain the instance safely and know what the setting affects.

- Group identity, browser appearance, backups / recovery, security, and AI configuration by task. Distinguish local browser preferences from server-wide settings.
- Keep backup destination, blob mode, recovery key, verify / restore paths, and security log reachable; preserve warnings and one-time secret handling.
- Display a connection address only when it is known and explain whether it is local or externally reachable. Never present localhost as a network address.

**Validated:** The existing [SettingsView](../../web/src/console/views/SettingsView.tsx) supports identity, backup configuration, recovery key, and auth events. The current console refresh adds browser-local theme selection. Backup and AI settings routes are in [server routes](../../crates/server/src/lib.rs).

**Needs design / engineering:** The revised concept includes backup mode and recovery entry points and labels the example address as local. The destination is sample data; restore, verification, backup status, and errors still need dedicated flows.

## Core workflows

### First run and connect

1. Start Homestead, complete superuser setup or choose restore, and reach an empty Overview.
2. Create a collection using the existing schema validation. Make sample data optional and removable.
3. Choose an agent client and follow its existing MCP / OAuth authorization flow. Explain when an HTTPS origin or tunnel is needed.
4. Review granted collections, scope, and expiration where applicable. Test a concrete permission before use.
5. Return to the agent detail with an honest connection / authorization state and links to the collection and Review.

Keep setup codes, recovery keys, client credentials, and tokens out of logs and screenshots. Do not introduce extra superuser accounts or permissions as a convenience.

### Agent request to decision

1. An agent attempts or proposes a supported change; server policy and hooks determine the outcome.
2. A permitted reviewer opens the pending proposal and sees all changes, the available context, and the source of the approval requirement where known.
3. The reviewer approves, optionally edits and approves, or rejects with a note. Present server errors and concurrency conflicts without implying the decision succeeded.
4. Refresh the proposal and operation from the server. Link to the resulting record or invocation when there is a trustworthy relationship. Do not equate an approved proposal with completion of later asynchronous side effects.

## Interaction and visual system

- **Layout:** Persistent desktop navigation, focused content area, and task-specific detail panels. On mobile, a labelled drawer and stacked list / detail flow. Avoid horizontal scrolling for primary actions; data tables may scroll within a clearly labelled region.
- **Style:** Warm neutral surfaces, soft sage navigation, deep green primary actions, legible sans-serif body and technical text, and restrained serif display headings. Maintain a fully considered dark theme and existing accent customization; never convey status by color alone.
- **Copy:** Short task labels and one-line context. Retain precise language for destructive actions, security, backup / restore, and errors. Avoid promising behavior that has not been verified.
- **Accessibility:** Semantic headings, accessible names, visible keyboard focus, native keyboard behavior for tabs / dialogs / lists, contrast in both themes, screen-reader announcements for async results, reduced-motion support, and no color-only decisions. Test zoom and narrow screens.
- **State:** Provide loading, empty, no-permission, offline / stale, partial failure, and retry states. Do not turn failed requests into zeros, empty lists, or healthy badges. Preserve unsaved edits through recoverable errors.
- **Evidence:** Show sample or inferred descriptions as such. Use actual server responses for authorization, decisions, and history.

## Delivery sequence

1. **Foundation and inventory:** map every existing console capability and route, document roles and error states, establish shared components / tokens, test light, dark, mobile, and keyboard. No functional regression.
2. **Review and record detail:** implement the queue, complete change renderers, conflict and decision states, plus links to actual records. Test the expense-approval example end to end.
3. **Agents and access:** improve connection setup and per-agent navigation; use the existing simulator for explicitly scoped examples. Preserve scopes, revocation, and admin / owner checks.
4. **Data and Build:** improve collection navigation, schema and API context, hooks, actions, workers, credentials, and operational errors. Make search scope explicit.
5. **Overview and Activity:** add summaries using reliable existing sources; design and build the aggregation / pagination needed for a general activity view. Keep partial or missing sources visible as such.
6. **Remaining journeys:** setup, sign-in, passkeys, device approval, OAuth consent, restore, users and auth, and AI settings. Migrate routes / deep links and retire old screens only after parity checks.

This order is a proposal, not a dependency guarantee. Backend changes should be specified separately before a screen depends on them.

## Acceptance criteria

- All existing console capabilities remain discoverable and functional, including setup / restore, auth, access administration, collections / records, agent connections, policies, hooks / actions / workers, backups, and credentials.
- A reviewer can inspect every change in a proposal, identify the requester and relevant context, approve / reject / edit when authorized, and understand conflicts, rechecks, and failed or already-completed decisions.
- An agent's displayed access never implies broader rights than the server verifies; a policy simulation identifies the exact actor, resource, verb, input, and any limitations.
- UI state cannot leak hidden fields or report a successful decision, complete audit trail, healthy service, or live connection without evidence.
- Navigation, review, table, setup, and error flows work at desktop and mobile widths with keyboard and screen reader; both themes meet contrast requirements.
- Automated component / integration tests cover decision and error paths. An end-to-end test runs the existing expense-approval example, checks the review flow and actual server outcomes, and includes stale-record and permission-denied cases. Test at least one multi-change and one non-record proposal.
- The existing embedded build remains reproducible (`npm --prefix web run typecheck`, `npm --prefix web run build:console`); backend and workspace checks follow [repository instructions](../../CLAUDE.md) when affected.

## Open decisions

1. Who are the initial console users, and which non-superuser review / administration workflows must be supported?
2. Is a single-instance console sufficient, or is multi-instance switching a separate product goal?
3. What event relationships and retention guarantees are required for Activity? Which events can be correlated today?
4. Should full-collection text search be backed by the existing search endpoint, and how should permission filtering and indexing limits be presented?
5. Which policy facts can be explained deterministically without executing a hook, and how should the UI present unknown outcomes?
6. What should happen when an approving reviewer encounters a stale record, unavailable recheck worker, or already-decided request? Which force actions are allowed for which principals?
7. Should credentials and AI provider configuration live under Build or Settings? How do we avoid duplicate, inconsistent controls?
8. What migration and compatibility guarantees apply to saved console URLs and deep links?

## Visual reference provenance

The original eight images were generated as exploratory desktop concepts from the shared brief: an open-source self-hosted backend for apps and agents; a light, warm-neutral and sage interface; and the navigation and task-specific content described in each screen section. They are design references, not UI assets, production copy, or evidence of implemented APIs. Before implementation, replace invented labels, sample facts, endpoint paths, and workspace assumptions with verified product behavior.


The revision prompts preserved each original layout while correcting the six findings: Review removes an invented policy explanation; Agents shows authorization and granted scopes instead of liveness; Activity separates source lists; Build uses the documented collection-action route pattern and hyphenated action names; Access simulates a specific request and labels hook outcomes; Settings distinguishes a local address and includes backup and recovery controls. The v2 images remain conceptual, and any displayed sample state or action must be verified at implementation time.

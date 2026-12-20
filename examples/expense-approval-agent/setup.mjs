// Repeatable, idempotent project setup for the Homestead Expense Approval Agent example.
//
// Creates (or updates) the collections, Permissions v2 CEL policies, finance group,
// scoped agent app, Pull Worker, lifecycle hooks (`before_update` with `recheck_on_approval`
// and `after_update` payout trigger), and sample expense records — with zero Console clicking.
//
// Usage:
//   HOMESTEAD_URL=http://127.0.0.1:8787 node examples/expense-approval-agent/setup.mjs
import { fileURLToPath } from "node:url";
import { createClient, HomesteadError } from "../../sdk/js/homestead.js";

export const DEFAULT_ADMIN_EMAIL = "finance-admin@example.com";
export const DEFAULT_ADMIN_PASSWORD = "homestead-demo-password-123";
export const DEFAULT_ADMIN_NAME = "Alex (Finance Admin)";

export const EXPENSES_SCHEMA = {
  name: "expenses",
  type_name: "expense",
  id_prefix: "ex",
  description: "Team expenses managed by agents under human-in-the-loop policy rules",
  fields: [
    { name: "merchant", kind: "string", required: true, description: "Vendor or merchant name" },
    { name: "amount", kind: "number", required: true, description: "Amount in USD" },
    { name: "category", kind: "string", required: false, description: "Expense category" },
    { name: "status", kind: "string", required: true, description: "submitted | approved | rejected" },
    { name: "payout_status", kind: "string", required: false, description: "unpaid | paid" },
    { name: "policy_check", kind: "string", required: false, description: "Stamped by recheck_on_approval hook" },
    { name: "internal_audit_note", kind: "string", required: false, description: "Finance-only note redacted from agents" },
  ],
  policy: {
    default_posture: "owner_and_grants",
    read: {
      allow: 'is_owner(actor, record) || has_grant(actor, record, "read") || actor.origin_hook == "hooks/expense-payout"',
    },
    update: {
      allow: 'is_owner(actor, record) || has_grant(actor, record, "update") || actor.origin_hook == "hooks/expense-payout"',
      require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)',
    },
    delete: {
      require_proposal: "actor.is_agent",
    },
    fields: {
      internal_audit_note: {
        read: "!actor.is_agent",
        write: "!actor.is_agent",
      },
    },
  },
};

export const PAYOUTS_SCHEMA = {
  name: "payouts",
  type_name: "payout",
  id_prefix: "po",
  description: "Idempotent payout ledger keyed by Homestead invocation_id",
  fields: [
    { name: "invocation_id", kind: "string", required: true, description: "Deduplication key from X-Homestead-Invocation-Id / invocation.id" },
    { name: "expense", kind: "reference", collection: "expenses", required: true, description: "Approved expense path" },
    { name: "amount", kind: "number", required: true, description: "Paid amount in USD" },
    { name: "status", kind: "string", required: true, description: "paid" },
    { name: "attempts_seen", kind: "number", required: false, description: "Delivery attempt that completed the payout" },
  ],
  policy: {
    default_posture: "owner_and_grants",
    read: {
      allow: 'is_owner(actor, record) || has_grant(actor, record, "read") || actor.origin_hook == "hooks/expense-payout"',
    },
    create: {
      allow: 'is_owner(actor, next) || actor.origin_hook == "hooks/expense-payout"',
    },
  },
};

export const SAMPLE_EXPENSES = [
  {
    id: "exp-coffee",
    body: {
      merchant: "Blue Bottle Coffee",
      amount: 18,
      category: "uncategorized",
      status: "submitted",
      payout_status: "unpaid",
      internal_audit_note: "Receipt verified against corporate card statement #904",
      owner: "groups/finance",
    },
  },
  {
    id: "exp-laptop",
    body: {
      merchant: "Apple Store",
      amount: 1850,
      category: "hardware",
      status: "submitted",
      payout_status: "unpaid",
      internal_audit_note: "Q4 engineering hardware allocation — requires Finance Manager approval",
      owner: "groups/finance",
    },
  },
];

async function jsonPost(url, path, body, token) {
  const headers = { "content-type": "application/json" };
  if (token) headers.authorization = `Bearer ${token}`;
  const res = await fetch(`${url.replace(/\/$/, "")}${path}`, {
    method: "POST",
    headers,
    body: JSON.stringify(body),
  });
  const text = await res.text();
  const data = text ? JSON.parse(text) : {};
  return { status: res.status, ok: res.ok, data };
}

async function ensureAdminSession({ url, email, password, displayName, setupCode }) {
  // Try bootstrapping first (fresh server); fall back to password sign-in if already initialized.
  const bootBody = {
    email,
    password,
    display_name: displayName,
    homestead_name: "Expense Approval Demo",
  };
  if (setupCode) bootBody.setup_code = setupCode;

  const boot = await jsonPost(url, "/v1/superusers:bootstrap", bootBody);
  if (boot.ok) {
    return {
      token: boot.data.token,
      superuserPath: boot.data.superuser?.path || "superusers/admin",
      bootstrapped: true,
    };
  }

  const signIn = await jsonPost(url, "/v1/superusers:signInWithPassword", { email, password });
  if (!signIn.ok) {
    throw new Error(
      `Could not bootstrap (${boot.status}: ${boot.data?.detail || "failed"}) or sign in (${signIn.status}: ${signIn.data?.detail || "failed"})`,
    );
  }
  return {
    token: signIn.data.token,
    superuserPath: signIn.data.superuser?.path || "superusers/admin",
    bootstrapped: false,
  };
}

async function ensureCollection(admin, schema) {
  try {
    await admin.schemas.get(schema.name);
    await admin.schemas.update(schema.name, {
      description: schema.description,
      fields: schema.fields,
      policy: schema.policy,
    });
  } catch (err) {
    if (!(err instanceof HomesteadError) || err.status !== 404) throw err;
    await admin.schemas.create(schema);
  }
}

async function ensureGroup(admin, id, displayName, description) {
  try {
    await admin.groups.get(id);
  } catch (err) {
    if (!(err instanceof HomesteadError) || err.status !== 404) throw err;
    await admin.groups.create({ id, display_name: displayName, description });
  }
}

async function ensureGroupMember(admin, groupId, member) {
  const members = await admin.groups.listMembers(groupId);
  if (!members.some((m) => m.member === member)) {
    await admin.groups.addMember(groupId, { member, role: "member" });
  }
}

async function ensureAgentApp(url, adminToken, id, displayName, scopes) {
  const created = await jsonPost(
    url,
    `/v1/apps?id=${encodeURIComponent(id)}`,
    { display_name: displayName, client_kind: "agent", scopes },
    adminToken,
  );
  if (!created.ok && created.status !== 409) {
    throw new Error(`Failed to create app ${id}: ${created.status} ${JSON.stringify(created.data)}`);
  }
  const tok = await jsonPost(url, `/v1/apps/${encodeURIComponent(id)}:issueToken`, {}, adminToken);
  if (!tok.ok) {
    throw new Error(`Failed to issue token for apps/${id}: ${tok.status} ${JSON.stringify(tok.data)}`);
  }
  return tok.data.token;
}

async function ensureWorker(admin, id, displayName, description) {
  try {
    await admin.workers.get(id);
    const rotated = await admin.workers.rotateToken(id);
    return rotated.token;
  } catch (err) {
    if (!(err instanceof HomesteadError) || err.status !== 404) throw err;
    const created = await admin.workers.create({ id, display_name: displayName, description });
    return created.token;
  }
}

async function ensureHook(admin, spec) {
  try {
    await admin.hooks.get(spec.id);
    const { id, ...patch } = spec;
    await admin.hooks.update(id, patch);
  } catch (err) {
    if (!(err instanceof HomesteadError) || err.status !== 404) throw err;
    await admin.hooks.create(spec);
  }
}

/**
 * Idempotently configures the complete Expense Approval Agent project on a running Homestead server.
 */
export async function setupProject({
  url = process.env.HOMESTEAD_URL || "http://127.0.0.1:8787",
  email = process.env.HOMESTEAD_ADMIN_EMAIL || DEFAULT_ADMIN_EMAIL,
  password = process.env.HOMESTEAD_ADMIN_PASSWORD || DEFAULT_ADMIN_PASSWORD,
  displayName = DEFAULT_ADMIN_NAME,
  setupCode = process.env.HOMESTEAD_SETUP_CODE || undefined,
} = {}) {
  const session = await ensureAdminSession({ url, email, password, displayName, setupCode });
  const admin = createClient({ url, token: session.token, offline: false });

  // 1. Groups & Collections (with Permissions v2 CEL policies)
  await ensureGroup(admin, "finance", "Finance Team", "Owns expenses and payout records");
  await ensureCollection(admin, EXPENSES_SCHEMA);
  await ensureCollection(admin, PAYOUTS_SCHEMA);

  // 2. Scoped AI agent (`apps/expense-agent`, client_kind: "agent")
  const agentToken = await ensureAgentApp(url, session.token, "expense-agent", "Expense Triage Agent", [
    "expenses:write",
    "payouts:read",
  ]);
  await ensureGroupMember(admin, "finance", "apps/expense-agent");

  // 3. Pull Worker (`workers/payout-worker`)
  const workerToken = await ensureWorker(
    admin,
    "payout-worker",
    "Expense Payout Worker",
    "Validates expense updates on approval and executes idempotent payouts",
  );

  // 4. Lifecycle Hooks:
  //    - `before_update` with `recheck_on_approval: true` (runs both initially and at human approval)
  //    - `after_update` transactional outbox trigger when `status` transitions to `"approved"`
  await ensureHook(admin, {
    id: "expense-approval-recheck",
    display_name: "Expense Policy Recheck",
    description: "Enforces $5,000 cap and rechecks policy invariants at human approval time",
    collection: "expenses",
    event: "before_update",
    priority: 10,
    enabled: true,
    filter_cel: '"status" in changed_fields || "amount" in changed_fields',
    transport: "pull",
    worker_id: "payout-worker",
    timeout_ms: 10_000,
    failure_policy: "fail_closed",
    recheck_on_approval: true,
    token_mode: "none",
  });

  await ensureHook(admin, {
    id: "expense-payout",
    display_name: "Trigger Expense Payout",
    description: "Executes an idempotent payout whenever an expense transitions to approved",
    collection: "expenses",
    event: "after_update",
    priority: 20,
    enabled: true,
    filter_cel: 'next.status == "approved" && record.status != "approved"',
    transport: "pull",
    worker_id: "payout-worker",
    timeout_ms: 15_000,
    max_attempts: 3,
    token_mode: "scoped",
    token_scopes: ["expenses:write", "payouts:write"],
    allow_self_trigger: false,
  });

  // 5. Seed sample expenses idempotently
  for (const sample of SAMPLE_EXPENSES) {
    try {
      await admin.get(`expenses/${sample.id}`);
    } catch (err) {
      if (!(err instanceof HomesteadError) || err.status !== 404) throw err;
      await admin.collection("expenses").create(sample.body, { id: sample.id });
    }
  }

  return {
    url,
    adminToken: session.token,
    superuserPath: session.superuserPath,
    agentToken,
    workerToken,
    bootstrapped: session.bootstrapped,
  };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  setupProject()
    .then((res) => {
      console.log("Homestead Expense Approval project is ready.");
      console.log(JSON.stringify({
        url: res.url,
        superuser: res.superuserPath,
        bootstrapped: res.bootstrapped,
        collections: ["expenses", "payouts"],
        group: "groups/finance",
        agent: "apps/expense-agent",
        worker: "workers/payout-worker",
        hooks: ["hooks/expense-approval-recheck", "hooks/expense-payout"],
        tokens: {
          admin: res.adminToken,
          agent: res.agentToken,
          worker: res.workerToken,
        },
      }, null, 2));
    })
    .catch((err) => {
      console.error(err);
      process.exit(1);
    });
}

//! Generic tri-state access & proposal policy engine (v2) for Homestead.
//!
//! Authorization returns a three-way [`Decision`]:
//! - [`Decision::Allow`] — execute immediately (`200 OK`)
//! - [`Decision::RequireProposal`] — must be staged as a Proposal + AEP-151 Operation (`202 Accepted`)
//! - [`Decision::Deny`] — rejected (`403 Forbidden`, or `404` on reads)
//!
//! Capabilities (scopes + token attenuation), explicit resource grants, and
//! per-collection / per-field CEL rules compose via a lattice where the most
//! restrictive decision wins (`Deny < RequireProposal < Allow`).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::access::RecordVerb;
use crate::auth::{Access, Principal};
use crate::groups::canonical_group_path;
use crate::schema::owners_match;
use crate::{timefmt, Error, Result};

const MAX_TOKENS: usize = 512;
const MAX_DEPTH: usize = 32;
const MAX_REF_TRAVERSAL_DEPTH: usize = 2;

/// Server-verified caller classification (never derived from spoofable headers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// Unauthenticated public caller (`anonymous`).
    Anonymous,
    /// Isolated server/Console operator (`superusers/{id}`).
    Superuser,
    /// Built-in application end-user (`users/{id}`).
    User,
    /// Direct human session (Passkey WebAuthn, desktop local-key, or claimed invite device).
    Person,
    /// Installed UI app page or external application token.
    App,
    /// AI assistant / autonomous agent (MCP, OAuth `agent_connections`, or `--kind agent` token).
    Agent,
    /// Guest viewing a single published Guest Share surface.
    Share,
}

impl ActorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anonymous => "anonymous",
            Self::Superuser => "superuser",
            Self::User => "user",
            Self::Person => "person",
            Self::App => "app",
            Self::Agent => "agent",
            Self::Share => "share",
        }
    }
}

fn default_true() -> bool {
    true
}

/// Client kind stored on the `apps` table for tokens/clients.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    #[default]
    App,
    Agent,
}

impl ClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Agent => "agent",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "app" => Ok(Self::App),
            "agent" => Ok(Self::Agent),
            other => Err(Error::invalid(format!(
                "client_kind must be \"app\" or \"agent\" (got \"{other}\")"
            ))),
        }
    }
}

/// Resolved caller context exposed to CEL policy rules as `actor.*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorContext {
    pub kind: ActorKind,
    pub id: String,
    pub path: String,
    /// Human user acting directly or via a delegated client (`people/{id}`), or `None` if headless.
    pub user: Option<String>,
    /// Client app/agent making the call (`apps/{id}`), or `None` if direct human session.
    pub client: Option<String>,
    /// Effective subject for ownership, groups, and allow grants (`user` if present, else `path`).
    pub principal: String,
    /// Backwards-compatible alias for `user` (`actor.person`).
    pub person: Option<String>,
    pub role: Option<String>,
    /// Transitive groups containing `principal` (`groups/{id}`).
    pub groups: Vec<String>,
    /// Transitive groups containing `client` (kept strictly separate from `groups`).
    pub client_groups: Vec<String>,
    pub scopes: Vec<String>,
    /// Optional CEL attenuation constraint carried on the caller's token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_constraint: Option<String>,
    #[serde(default = "default_true")]
    pub is_authenticated: bool,
    pub is_human: bool,
    pub is_agent: bool,
    #[serde(default)]
    pub is_superuser: bool,
    /// Origin hook path (`hooks/{id}`) when authenticated via a hook invocation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_hook: Option<String>,
    /// Current recursive hook trigger depth (`0` for direct external callers).
    #[serde(default)]
    pub trigger_depth: u8,
}

impl ActorContext {
    /// Builds an [`ActorContext`] from a [`Principal`] and server-side agent classification.
    pub fn from_principal(who: &Principal, client_is_agent: bool) -> Self {
        match who {
            Principal::Anonymous => Self {
                kind: ActorKind::Anonymous,
                id: String::new(),
                path: "anonymous".into(),
                user: None,
                client: None,
                principal: "anonymous".into(),
                person: None,
                role: None,
                groups: Vec::new(),
                client_groups: Vec::new(),
                scopes: Vec::new(),
                token_constraint: None,
                is_authenticated: false,
                is_human: false,
                is_agent: false,
                is_superuser: false,
                origin_hook: None,
                trigger_depth: 0,
            },
            Principal::Superuser { id, .. } => {
                let p = format!("superusers/{id}");
                Self {
                    kind: ActorKind::Superuser,
                    id: id.clone(),
                    path: p.clone(),
                    user: Some(p.clone()),
                    client: None,
                    principal: p.clone(),
                    person: Some(p),
                    role: Some("admin".into()),
                    groups: vec![
                        "groups/admins".into(),
                        "groups/members".into(),
                        "groups/household".into(),
                    ],
                    client_groups: Vec::new(),
                    scopes: Vec::new(),
                    token_constraint: None,
                    is_authenticated: true,
                    is_human: true,
                    is_agent: false,
                    is_superuser: true,
                    origin_hook: None,
                    trigger_depth: 0,
                }
            }
            Principal::User { id, .. } => {
                let p = format!("users/{id}");
                Self {
                    kind: ActorKind::User,
                    id: id.clone(),
                    path: p.clone(),
                    user: Some(p.clone()),
                    client: None,
                    principal: p.clone(),
                    person: Some(p),
                    role: None,
                    groups: Vec::new(),
                    client_groups: Vec::new(),
                    scopes: Vec::new(),
                    token_constraint: None,
                    is_authenticated: true,
                    is_human: true,
                    is_agent: false,
                    is_superuser: false,
                    origin_hook: None,
                    trigger_depth: 0,
                }
            }
            Principal::App {
                id,
                scopes,
                user,
                cel_constraint,
                ..
            } => {
                let kind = if client_is_agent {
                    ActorKind::Agent
                } else {
                    ActorKind::App
                };
                let app_path = format!("apps/{id}");
                let user_path = user.as_ref().map(|u| u.path.clone());
                let principal = user_path.clone().unwrap_or_else(|| app_path.clone());
                let default_groups = match user {
                    Some(u) if u.is_superuser => vec!["groups/admins".into()],
                    _ => Vec::new(),
                };
                let role = user.as_ref().map(|u| {
                    if u.is_superuser {
                        "admin".into()
                    } else {
                        "user".into()
                    }
                });
                Self {
                    kind,
                    id: id.clone(),
                    path: app_path.clone(),
                    user: user_path.clone(),
                    client: Some(app_path),
                    principal,
                    person: user_path,
                    role,
                    groups: default_groups,
                    client_groups: Vec::new(),
                    scopes: scopes.clone(),
                    token_constraint: cel_constraint.clone(),
                    is_authenticated: true,
                    is_human: false,
                    is_agent: client_is_agent,
                    is_superuser: false,
                    origin_hook: None,
                    trigger_depth: 0,
                }
            }
        }
    }

    /// Populates resolved transitive `groups` and `client_groups` from SQLite.
    pub fn with_resolved_groups(
        mut self,
        principal_groups: Vec<String>,
        client_groups: Vec<String>,
    ) -> Self {
        // Merge resolved DB groups with legacy role-derived household groups (for
        // unmigrated/in-memory stores where people were created without setup).
        let mut merged: Vec<String> = principal_groups;
        if let Some(role) = self.role.as_deref() {
            let fallback = match role {
                "admin" => vec![
                    "groups/admins".to_string(),
                    "groups/members".to_string(),
                    "groups/household".to_string(),
                ],
                "member" => vec![
                    "groups/members".to_string(),
                    "groups/household".to_string(),
                ],
                "guest" => vec!["groups/guests".to_string()],
                _ => Vec::new(),
            };
            for g in fallback {
                if !merged.contains(&g) {
                    merged.push(g);
                }
            }
        } else if self.user.is_none()
            && self.client.is_some()
            && !merged.iter().any(|g| g == "groups/household")
        {
            // Headless app/agent tokens keep household visibility unless explicitly restricted.
            merged.push("groups/household".into());
        }
        merged.sort();
        merged.dedup();
        self.groups = merged;
        self.client_groups = client_groups;
        self
    }

    /// Marks this request as coming from an agent channel (e.g. `POST /mcp`).
    /// Never retains `is_superuser = true` on an agent channel.
    pub fn as_agent_channel(mut self) -> Self {
        self.is_agent = true;
        self.is_superuser = false;
        if matches!(
            self.kind,
            ActorKind::Person | ActorKind::User | ActorKind::Superuser
        ) {
            self.is_human = false;
            self.kind = ActorKind::Agent;
        } else if self.kind == ActorKind::App {
            self.kind = ActorKind::Agent;
        }
        self
    }

    pub fn is_admin_group(&self) -> bool {
        self.is_superuser
            || self.role.as_deref() == Some("admin")
            || self.groups.iter().any(|g| g == "groups/admins")
    }

    pub fn is_direct_admin(&self) -> bool {
        self.is_human && self.is_admin_group()
    }

    pub fn in_group(&self, group_ref: &str) -> bool {
        let canon = canonical_group_path(group_ref);
        self.groups.iter().any(|g| g == &canon || g == group_ref)
    }

    /// Attaches hook recursion tracking metadata (`origin_hook`, `trigger_depth`).
    pub fn with_hook_meta(mut self, origin_hook: Option<String>, trigger_depth: u8) -> Self {
        self.origin_hook = origin_hook;
        self.trigger_depth = trigger_depth;
        self
    }

    pub fn to_cel_value(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "id": self.id,
            "path": self.path,
            "user": self.user,
            "client": self.client,
            "principal": self.principal,
            "person": self.person,
            "role": self.role,
            "groups": self.groups,
            "client_groups": self.client_groups,
            "is_authenticated": self.is_authenticated,
            "is_human": self.is_human,
            "is_agent": self.is_agent,
            "is_superuser": self.is_superuser,
            "origin_hook": self.origin_hook,
            "trigger_depth": self.trigger_depth,
        })
    }
}

/// Three-way authorization decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Allow,
    RequireProposal { reason: String },
    Deny { reason: String },
}

impl Decision {
    pub fn allow() -> Self {
        Self::Allow
    }

    pub fn require_proposal(reason: impl Into<String>) -> Self {
        Self::RequireProposal {
            reason: reason.into(),
        }
    }

    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }

    pub fn is_deny(&self) -> bool {
        matches!(self, Self::Deny { .. })
    }

    pub fn requires_proposal(&self) -> bool {
        matches!(self, Self::RequireProposal { .. })
    }

    /// Lattice meet: `Deny < RequireProposal < Allow`.
    pub fn combine(self, other: Decision) -> Decision {
        match (self, other) {
            (d @ Decision::Deny { .. }, _) | (_, d @ Decision::Deny { .. }) => d,
            (p @ Decision::RequireProposal { .. }, _)
            | (_, p @ Decision::RequireProposal { .. }) => p,
            (Decision::Allow, Decision::Allow) => Decision::Allow,
        }
    }
}

/// Shorthand baseline posture for a collection when custom `allow` rules are omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultPosture {
    /// `is_owner(actor, record) || has_grant(actor, record, <verb>)` (+ `is_owner(actor, next)` on writes).
    OwnerAndGrants,
    /// `in_group(actor, "groups/admins") || has_grant(actor, record, <verb>)`.
    AdminOnly,
    /// Any signed-in principal can read; writes follow `owner_and_grants`.
    AuthenticatedRead,
    /// Strict deny unless explicit `allow` CEL rules or `grants` match.
    Custom,
}

/// Per-verb CEL policy rules on a collection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerbPolicy {
    /// Optional CEL boolean expression: if `false`, action is denied (`Deny`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    /// Optional CEL boolean expression: if `true`, action is explicitly denied (`Deny`), overriding allow/grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<String>,
    /// Optional CEL boolean expression (mutating verbs): if `true`, downgrades `Allow` -> `RequireProposal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_proposal: Option<String>,
}

impl VerbPolicy {
    pub fn is_empty(&self) -> bool {
        self.allow.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.deny.as_deref().is_none_or(|s| s.trim().is_empty())
            && self
                .require_proposal
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

/// Per-field CEL access & proposal rules.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FieldPolicy {
    /// When `false`, this field is silently redacted from reads/search/changes for the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<String>,
    /// When `false`, creating or updating this field is denied (`Deny`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<String>,
    /// When `true`, creating or updating this field routes to `RequireProposal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_proposal: Option<String>,
}

impl FieldPolicy {
    pub fn is_empty(&self) -> bool {
        self.read.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.write.as_deref().is_none_or(|s| s.trim().is_empty())
            && self
                .require_proposal
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

/// Per-collection CEL approval rules governing who may approve, reject,
/// request changes on, or undo proposals touching this collection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ApprovePolicy {
    /// Optional CEL boolean expression: if `true`, a non-agent human caller is allowed to decide the proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    /// Optional CEL boolean expression: if `true`, explicitly denies approval (overrides allow, group managers, and superuser break-glass).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<String>,
}

impl ApprovePolicy {
    pub fn is_empty(&self) -> bool {
        self.allow.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.deny.as_deref().is_none_or(|s| s.trim().is_empty())
    }
}

/// Per-collection CEL access and proposal rules stored on `collections.policy`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CollectionPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_posture: Option<DefaultPosture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve: Option<ApprovePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldPolicy>,
}

impl CollectionPolicy {
    /// Agent-safe default guardrail preset: agents cannot silently delete records.
    pub fn agent_safe_default() -> Self {
        Self {
            delete: Some(VerbPolicy {
                allow: None,
                deny: None,
                require_proposal: Some("actor.is_agent".into()),
            }),
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.default_posture.is_none()
            && self.read.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.create.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.update.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.delete.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.approve.as_ref().is_none_or(ApprovePolicy::is_empty)
            && self.fields.values().all(FieldPolicy::is_empty)
    }

    pub fn for_verb(&self, verb: RecordVerb) -> Option<&VerbPolicy> {
        match verb {
            RecordVerb::Read => self.read.as_ref(),
            RecordVerb::Create => self.create.as_ref(),
            RecordVerb::Update | RecordVerb::Extend => self.update.as_ref(),
            RecordVerb::Delete => self.delete.as_ref(),
        }
    }

    pub fn has_custom_read_allow(&self) -> bool {
        self.default_posture.is_some()
            || self
                .read
                .as_ref()
                .and_then(|v| v.allow.as_deref())
                .is_some_and(|s| !s.trim().is_empty())
            || self
                .read
                .as_ref()
                .and_then(|v| v.deny.as_deref())
                .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn has_field_read_policies(&self) -> bool {
        self.fields
            .values()
            .any(|fp| fp.read.as_deref().is_some_and(|s| !s.trim().is_empty()))
    }

    /// Validates every CEL expression in this policy.
    pub fn validate(&self) -> Result<()> {
        for (verb_name, vp, is_read) in [
            ("read", &self.read, true),
            ("create", &self.create, false),
            ("update", &self.update, false),
            ("delete", &self.delete, false),
        ] {
            let Some(vp) = vp else { continue };
            if let Some(allow) = vp.allow.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(allow).map_err(|e| {
                    Error::invalid(format!("invalid policy {verb_name}.allow rule: {e}"))
                })?;
            }
            if let Some(deny) = vp.deny.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(deny).map_err(|e| {
                    Error::invalid(format!("invalid policy {verb_name}.deny rule: {e}"))
                })?;
            }
            if let Some(prop) = vp
                .require_proposal
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if is_read {
                    return Err(Error::invalid(
                        "policy read.require_proposal is not supported (only mutating verbs can require proposals)",
                    ));
                }
                parse_policy_expr(prop).map_err(|e| {
                    Error::invalid(format!(
                        "invalid policy {verb_name}.require_proposal rule: {e}"
                    ))
                })?;
            }
        }
        if let Some(ap) = &self.approve {
            if let Some(allow) = ap.allow.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(allow).map_err(|e| {
                    Error::invalid(format!("invalid policy approve.allow rule: {e}"))
                })?;
            }
            if let Some(deny) = ap.deny.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(deny).map_err(|e| {
                    Error::invalid(format!("invalid policy approve.deny rule: {e}"))
                })?;
            }
        }
        for (field, fp) in &self.fields {
            crate::filter::check_path(field)?;
            if let Some(r) = fp.read.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(r).map_err(|e| {
                    Error::invalid(format!("invalid policy fields.{field}.read rule: {e}"))
                })?;
            }
            if let Some(w) = fp.write.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                parse_policy_expr(w).map_err(|e| {
                    Error::invalid(format!("invalid policy fields.{field}.write rule: {e}"))
                })?;
            }
            if let Some(p) = fp
                .require_proposal
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parse_policy_expr(p).map_err(|e| {
                    Error::invalid(format!(
                        "invalid policy fields.{field}.require_proposal rule: {e}"
                    ))
                })?;
            }
        }
        Ok(())
    }

    pub(crate) fn compile(&self) -> Result<CompiledCollectionPolicy> {
        let compile_verb = |vp: Option<&VerbPolicy>| -> Result<CompiledVerbPolicy> {
            let Some(vp) = vp else {
                return Ok(CompiledVerbPolicy::default());
            };
            Ok(CompiledVerbPolicy {
                allow: compile_opt(vp.allow.as_deref())?,
                deny: compile_opt(vp.deny.as_deref())?,
                require_proposal: compile_opt(vp.require_proposal.as_deref())?,
            })
        };
        let approve = match self.approve.as_ref() {
            Some(ap) => CompiledApprovePolicy {
                allow: compile_opt(ap.allow.as_deref())?,
                deny: compile_opt(ap.deny.as_deref())?,
            },
            None => CompiledApprovePolicy::default(),
        };
        let mut fields = BTreeMap::new();
        for (name, fp) in &self.fields {
            if fp.is_empty() {
                continue;
            }
            fields.insert(
                name.clone(),
                CompiledFieldPolicy {
                    read: compile_opt(fp.read.as_deref())?,
                    write: compile_opt(fp.write.as_deref())?,
                    require_proposal: compile_opt(fp.require_proposal.as_deref())?,
                },
            );
        }
        Ok(CompiledCollectionPolicy {
            default_posture: self.default_posture,
            read: compile_verb(self.read.as_ref())?,
            create: compile_verb(self.create.as_ref())?,
            update: compile_verb(self.update.as_ref())?,
            delete: compile_verb(self.delete.as_ref())?,
            approve,
            fields,
        })
    }
}

fn compile_opt(raw: Option<&str>) -> Result<Option<(String, PolicyExpr)>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => Ok(Some((src.to_string(), parse_policy_expr(src)?))),
        None => Ok(None),
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CompiledVerbPolicy {
    pub allow: Option<(String, PolicyExpr)>,
    pub deny: Option<(String, PolicyExpr)>,
    pub require_proposal: Option<(String, PolicyExpr)>,
}

impl CompiledVerbPolicy {
    pub fn has_any(&self) -> bool {
        self.allow.is_some() || self.deny.is_some() || self.require_proposal.is_some()
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub(crate) struct CompiledApprovePolicy {
    pub allow: Option<(String, PolicyExpr)>,
    pub deny: Option<(String, PolicyExpr)>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CompiledFieldPolicy {
    pub read: Option<(String, PolicyExpr)>,
    pub write: Option<(String, PolicyExpr)>,
    pub require_proposal: Option<(String, PolicyExpr)>,
}

/// Pre-parsed collection policy ASTs cached on [`crate::Store`].
#[derive(Debug, Clone, Default)]
pub(crate) struct CompiledCollectionPolicy {
    pub default_posture: Option<DefaultPosture>,
    pub read: CompiledVerbPolicy,
    pub create: CompiledVerbPolicy,
    pub update: CompiledVerbPolicy,
    pub delete: CompiledVerbPolicy,
    #[allow(dead_code)]
    pub approve: CompiledApprovePolicy,
    pub fields: BTreeMap<String, CompiledFieldPolicy>,
}

impl CompiledCollectionPolicy {
    pub fn for_verb(&self, verb: RecordVerb) -> &CompiledVerbPolicy {
        match verb {
            RecordVerb::Read => &self.read,
            RecordVerb::Create => &self.create,
            RecordVerb::Update | RecordVerb::Extend => &self.update,
            RecordVerb::Delete => &self.delete,
        }
    }
}

/// Validates a standalone CEL policy expression (e.g. grant `condition` or token `cel_constraint`).
pub fn validate_policy_expr(src: &str, _verb: RecordVerb) -> Result<()> {
    parse_policy_expr(src)?;
    Ok(())
}

/// Evaluates a standalone CEL boolean expression against `ctx`.
pub fn eval_policy_condition(src: &str, ctx: &PolicyEvalContext<'_>) -> Result<bool> {
    let expr = parse_policy_expr(src)?;
    Ok(eval_expr(&expr, ctx))
}

/// One step in the `POST /v1/policies:explain` decision trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyExplainStep {
    pub layer: String,
    pub rule: String,
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// Dry-run simulator output returned by `POST /v1/policies:explain`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyExplainResult {
    #[serde(flatten)]
    pub decision: Decision,
    pub sql_pushdown: bool,
    pub redacted_fields: Vec<String>,
    pub trace: Vec<PolicyExplainStep>,
}

/// Evaluates scope capability level for a collection verb (`Deny | RequireProposal | Allow`).
pub fn scope_decision_for_record(
    scopes: &[String],
    app_collection: &str,
    verb: RecordVerb,
) -> Decision {
    let needed = verb.required_app_access();
    let mut best = Decision::deny(format!(
        "missing scope for {} on \"{app_collection}\"",
        verb_word(verb)
    ));
    for s in scopes {
        let Some((coll, level)) = s.split_once(':') else {
            continue;
        };
        let matches_coll = coll == "*"
            || coll == app_collection
            || coll.strip_suffix("/*").is_some_and(|prefix| {
                app_collection == prefix
                    || app_collection
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
        if !matches_coll {
            continue;
        }
        let d = match (level, needed) {
            ("write", _) => Decision::Allow,
            ("extend", Access::Read | Access::Extend) => Decision::Allow,
            ("read", Access::Read) => Decision::Allow,
            ("propose", Access::Read) => Decision::Allow,
            ("propose", Access::Write | Access::Extend) => {
                Decision::require_proposal(format!("scope \"{s}\" requires proposal"))
            }
            _ => continue,
        };
        best = match (best, d) {
            (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
            (p @ Decision::RequireProposal { .. }, _)
            | (_, p @ Decision::RequireProposal { .. }) => p,
            (deny, _) => deny,
        };
        if best.is_allow() {
            return best;
        }
    }
    best
}

/// Evaluates scope capability level for blob access (`Deny | RequireProposal | Allow`).
pub fn scope_decision_for_blob(scopes: &[String], access: Access) -> Decision {
    let mut best = Decision::deny("missing blob scope");
    for s in scopes {
        let Some((coll, level)) = s.split_once(':') else {
            continue;
        };
        if coll != "*" && coll != "blobs" {
            continue;
        }
        let d = match (level, access) {
            ("write", _) => Decision::Allow,
            ("read", Access::Read) => Decision::Allow,
            ("propose", Access::Read) => Decision::Allow,
            ("propose", Access::Write | Access::Extend) => {
                Decision::require_proposal(format!("scope \"{s}\" requires proposal"))
            }
            _ => continue,
        };
        best = match (best, d) {
            (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
            (p @ Decision::RequireProposal { .. }, _)
            | (_, p @ Decision::RequireProposal { .. }) => p,
            (deny, _) => deny,
        };
        if best.is_allow() {
            return best;
        }
    }
    best
}

/// Evaluates scope capability level for schema operations (`schema:read|propose|write`).
pub fn scope_decision_for_schema(scopes: &[String], write: bool) -> Decision {
    let mut best = Decision::deny(if write {
        "missing schema:write or schema:propose scope"
    } else {
        "missing schema:read scope"
    });
    for s in scopes {
        let Some((coll, level)) = s.split_once(':') else {
            continue;
        };
        if coll != "*" && coll != "schema" {
            continue;
        }
        let d = match (level, write) {
            ("write", _) => Decision::Allow,
            ("read", false) => Decision::Allow,
            ("propose", false) => Decision::Allow,
            ("propose", true) => {
                Decision::require_proposal(format!("scope \"{s}\" requires proposal"))
            }
            _ => continue,
        };
        best = match (best, d) {
            (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
            (p @ Decision::RequireProposal { .. }, _)
            | (_, p @ Decision::RequireProposal { .. }) => p,
            (deny, _) => deny,
        };
        if best.is_allow() {
            return best;
        }
    }
    best
}

pub(crate) fn verb_word(v: RecordVerb) -> &'static str {
    match v {
        RecordVerb::Read => "read",
        RecordVerb::Create => "create",
        RecordVerb::Extend => "extend",
        RecordVerb::Update => "update",
        RecordVerb::Delete => "delete",
    }
}

/// Bounded reference resolver callback (`"projects/p1"` -> record JSON).
pub type RefResolverFn<'a> = &'a dyn Fn(&str) -> Option<Value>;
/// Grant lookup callback (`(resource_path, verb_str)` -> has allow/propose grant).
pub type GrantCheckerFn<'a> = &'a dyn Fn(&str, &str) -> bool;

/// Evaluation inputs passed to per-collection and per-field CEL rules.
#[derive(Clone)]
pub struct PolicyEvalContext<'a> {
    pub actor: &'a ActorContext,
    pub record: Option<&'a Value>,
    pub next: Option<&'a Value>,
    pub input: Option<&'a Value>,
    pub changed_fields: &'a [String],
    /// Optional bounded reference resolver (`"projects/p1"` -> record JSON) for `record.project.owner`.
    pub ref_resolver: Option<RefResolverFn<'a>>,
    /// Optional grant lookup (`(resource_path, verb_str)` -> has allow/propose grant).
    pub grant_checker: Option<GrantCheckerFn<'a>>,
}

impl<'a> PolicyEvalContext<'a> {
    pub fn simple(
        actor: &'a ActorContext,
        record: Option<&'a Value>,
        input: Option<&'a Value>,
        changed_fields: &'a [String],
    ) -> Self {
        Self {
            actor,
            record,
            next: None,
            input,
            changed_fields,
            ref_resolver: None,
            grant_checker: None,
        }
    }
}

/// Evaluates a collection's custom [`VerbPolicy`] rules (if any).
pub fn evaluate_verb_policy(
    policy: Option<&CollectionPolicy>,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
) -> Result<Decision> {
    let Some(policy) = policy else {
        return Ok(Decision::Allow);
    };
    let compiled = policy.compile()?;
    Ok(evaluate_compiled_verb_policy(&compiled, verb, ctx, None))
}

pub(crate) fn evaluate_compiled_verb_policy(
    compiled: &CompiledCollectionPolicy,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
    mut trace: Option<&mut Vec<PolicyExplainStep>>,
) -> Decision {
    let vp = compiled.for_verb(verb);

    // 1. Explicit `deny` always wins!
    if let Some((deny_src, expr)) = &vp.deny {
        if eval_expr(expr, ctx) {
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: format!("row_{}_deny", verb_word(verb)),
                    rule: deny_src.clone(),
                    result: "deny".into(),
                    field: None,
                });
            }
            return Decision::deny(format!(
                "denied by collection policy {}.deny",
                verb_word(verb)
            ));
        }
    }

    // 2. Explicit `allow`, OR `default_posture` shorthand expansion.
    if let Some((allow_src, expr)) = &vp.allow {
        let ok = eval_expr(expr, ctx);
        if let Some(t) = trace.as_deref_mut() {
            t.push(PolicyExplainStep {
                layer: format!("row_{}_allow", verb_word(verb)),
                rule: allow_src.clone(),
                result: if ok { "allow" } else { "deny" }.into(),
                field: None,
            });
        }
        if !ok {
            return Decision::deny(format!(
                "denied by collection policy {}.allow",
                verb_word(verb)
            ));
        }
    } else if let Some(posture) = compiled.default_posture {
        let ok = eval_default_posture(posture, verb, ctx);
        if let Some(t) = trace.as_deref_mut() {
            t.push(PolicyExplainStep {
                layer: format!("default_posture_{}", verb_word(verb)),
                rule: format!("{posture:?}"),
                result: if ok { "allow" } else { "deny" }.into(),
                field: None,
            });
        }
        if !ok {
            return Decision::deny(format!(
                "denied by collection default_posture ({posture:?}) on {}",
                verb_word(verb)
            ));
        }
    }

    // 3. `require_proposal` (mutating verbs only).
    if verb != RecordVerb::Read {
        if let Some((prop_src, expr)) = &vp.require_proposal {
            let bypass = ctx.actor.is_direct_admin() && !expr_references_actor_role_or_groups(expr);
            if !bypass && eval_expr(expr, ctx) {
                if let Some(t) = trace {
                    t.push(PolicyExplainStep {
                        layer: format!("row_{}_require_proposal", verb_word(verb)),
                        rule: prop_src.clone(),
                        result: "require_proposal".into(),
                        field: None,
                    });
                }
                return Decision::require_proposal(format!("policy rule: {prop_src}"));
            }
        }
    }

    Decision::Allow
}

fn eval_default_posture(
    posture: DefaultPosture,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
) -> bool {
    if !ctx.actor.is_authenticated {
        return false;
    }
    let check_owner_or_grant = |target: Option<&Value>| -> bool {
        let Some(obj) = target else {
            return false;
        };
        if let Some(owner) = obj.get("owner").and_then(Value::as_str) {
            if owners_match(owner, &ctx.actor.principal, &ctx.actor.groups) {
                return true;
            }
        }
        if let (Some(path), Some(checker)) =
            (obj.get("path").and_then(Value::as_str), ctx.grant_checker)
        {
            if checker(path, verb_word(verb)) {
                return true;
            }
        }
        false
    };
    match posture {
        DefaultPosture::OwnerAndGrants => match verb {
            RecordVerb::Create => check_owner_or_grant(ctx.next.or(ctx.input)),
            RecordVerb::Update | RecordVerb::Extend => {
                check_owner_or_grant(ctx.record)
                    && ctx
                        .next
                        .is_none_or(|n| check_owner_or_grant(Some(n)))
            }
            RecordVerb::Read | RecordVerb::Delete => check_owner_or_grant(ctx.record),
        },
        DefaultPosture::AdminOnly => {
            if ctx.actor.is_admin_group() {
                return true;
            }
            if let (Some(path), Some(checker)) = (
                ctx.record.and_then(|r| r.get("path")).and_then(Value::as_str),
                ctx.grant_checker,
            ) {
                return checker(path, verb_word(verb));
            }
            false
        }
        DefaultPosture::AuthenticatedRead => {
            if verb == RecordVerb::Read {
                true
            } else {
                eval_default_posture(DefaultPosture::OwnerAndGrants, verb, ctx)
            }
        }
        DefaultPosture::Custom => {
            // Strict deny unless an explicit grant allows it.
            if let (Some(path), Some(checker)) = (
                ctx.record.and_then(|r| r.get("path")).and_then(Value::as_str),
                ctx.grant_checker,
            ) {
                return checker(path, verb_word(verb));
            }
            false
        }
    }
}

/// Evaluates field-level `write` and `require_proposal` rules on all touched fields.
pub(crate) fn evaluate_compiled_field_writes(
    compiled: &CompiledCollectionPolicy,
    touched_fields: &[String],
    ctx: &PolicyEvalContext<'_>,
    mut trace: Option<&mut Vec<PolicyExplainStep>>,
) -> Decision {
    if compiled.fields.is_empty() {
        return Decision::Allow;
    }
    let mut decision = Decision::Allow;
    for field in touched_fields {
        let Some(fp) = compiled.fields.get(field) else {
            continue;
        };
        if let Some((write_src, expr)) = &fp.write {
            if !eval_expr(expr, ctx) {
                if let Some(t) = trace.as_deref_mut() {
                    t.push(PolicyExplainStep {
                        layer: "field_write".into(),
                        rule: write_src.clone(),
                        result: "deny".into(),
                        field: Some(field.clone()),
                    });
                }
                return Decision::deny(format!(
                    "denied by field policy fields.{field}.write"
                ));
            }
        }
        if let Some((prop_src, expr)) = &fp.require_proposal {
            let bypass = ctx.actor.is_direct_admin() && !expr_references_actor_role_or_groups(expr);
            if !bypass && eval_expr(expr, ctx) {
                if let Some(t) = trace.as_deref_mut() {
                    t.push(PolicyExplainStep {
                        layer: "field_require_proposal".into(),
                        rule: prop_src.clone(),
                        result: "require_proposal".into(),
                        field: Some(field.clone()),
                    });
                }
                decision = decision.combine(Decision::require_proposal(format!(
                    "field policy fields.{field}.require_proposal: {prop_src}"
                )));
            }
        }
    }
    decision
}

/// Computes the set of fields that are statically redacted for `actor` (independent of `record.*`).
/// Evaluated once per request for fast-path redaction and `?filter=` side-channel blocking.
pub(crate) fn static_redacted_fields(
    compiled: &CompiledCollectionPolicy,
    actor: &ActorContext,
) -> HashSet<String> {
    let mut out = HashSet::new();
    let empty_ctx = PolicyEvalContext::simple(actor, None, None, &[]);
    for (field, fp) in &compiled.fields {
        if let Some((_, expr)) = &fp.read {
            if !eval_expr(expr, &empty_ctx) {
                out.insert(field.clone());
            }
        }
    }
    out
}

/// Returns the set of all fields that have ANY `fields.<f>.read` policy defined.
#[allow(dead_code)]
pub(crate) fn all_read_guarded_fields(compiled: &CompiledCollectionPolicy) -> HashSet<String> {
    compiled
        .fields
        .iter()
        .filter(|(_, fp)| fp.read.is_some())
        .map(|(k, _)| k.clone())
        .collect()
}

/// Redacts any fields on `record_json` where `fields.<f>.read == false` or where
/// `grant_allowed_fields` (`Some(set)`) omits `f`. Envelope keys (`path`, `id`, `owner`,
/// `create_time`, `update_time`, `delete_time`, `etag`) are always preserved.
pub(crate) fn redact_record_json(
    compiled: &CompiledCollectionPolicy,
    record_json: &mut Value,
    ctx: &PolicyEvalContext<'_>,
    grant_allowed_fields: Option<&HashSet<String>>,
) -> Vec<String> {
    const ENVELOPE: &[&str] = &[
        "path",
        "id",
        "owner",
        "create_time",
        "update_time",
        "delete_time",
        "etag",
    ];
    let mut redacted = Vec::new();
    let Some(obj) = record_json.as_object_mut() else {
        return redacted;
    };

    // 1. Field policies (`fields.<f>.read`)
    for (field, fp) in &compiled.fields {
        if let Some((_, expr)) = &fp.read {
            if !eval_expr(expr, ctx) && obj.remove(field).is_some() {
                redacted.push(field.clone());
            }
        }
    }

    // 2. Grant field mask (if access came solely from field-scoped grant(s))
    if let Some(allowed) = grant_allowed_fields {
        let keys: Vec<String> = obj.keys().cloned().collect();
        for k in keys {
            if ENVELOPE.contains(&k.as_str()) || allowed.contains(&k) {
                continue;
            }
            obj.remove(&k);
            if !redacted.contains(&k) {
                redacted.push(k);
            }
        }
    }

    redacted.sort();
    redacted
}

/// Checks if a CEL `?filter=` expression references any field in `blocked_fields`
/// (prevents side-channel binary searching of redacted fields!).
pub fn filter_references_any_field(filter_str: &str, blocked_fields: &HashSet<String>) -> Option<String> {
    if blocked_fields.is_empty() || filter_str.trim().is_empty() {
        return None;
    }
    if let Ok(Some(expr)) = crate::filter::parse(filter_str) {
        for field in crate::filter::referenced_fields(&expr) {
            let root = field.split('.').next().unwrap_or("");
            if blocked_fields.contains(root) {
                return Some(root.to_string());
            }
        }
        return None;
    }
    let Ok(tokens) = tokenize(filter_str) else {
        return None;
    };
    for tok in tokens {
        if let Tok::Ident(ident) = tok {
            let root = ident.split('.').next().unwrap_or("");
            if blocked_fields.contains(root) {
                return Some(root.to_string());
            }
        }
    }
    None
}

/// Extracts top-level changed field names from a JSON Merge Patch or create body object.
pub fn changed_fields_from_patch(patch: &Value) -> Vec<String> {
    match patch.as_object() {
        Some(obj) => obj.keys().cloned().collect(),
        None => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Policy CEL Parser & Evaluator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Op(&'static str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
}

fn tokenize(input: &str) -> Result<Vec<Tok>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if out.len() >= MAX_TOKENS {
            return Err(Error::invalid("policy expression is too long"));
        }
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if c == '[' {
            out.push(Tok::LBracket);
            i += 1;
        } else if c == ']' {
            out.push(Tok::RBracket);
            i += 1;
        } else if c == ',' {
            out.push(Tok::Comma);
            i += 1;
        } else if c == '"' || c == '\'' {
            let quote = c;
            let mut s = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(Error::invalid("unterminated string in policy rule")),
                    Some(&ch) if ch == quote => break,
                    Some('\\') => {
                        match chars.get(i + 1) {
                            Some(e @ ('"' | '\'' | '\\')) => s.push(*e),
                            _ => return Err(Error::invalid("unsupported escape in policy rule")),
                        }
                        i += 2;
                        continue;
                    }
                    Some(&ch) => s.push(ch),
                }
                i += 1;
            }
            out.push(Tok::Str(s));
            i += 1;
        } else if c.is_ascii_digit()
            || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit()))
        {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            let n = text
                .parse()
                .map_err(|_| Error::invalid(format!("invalid number \"{text}\" in policy rule")))?;
            out.push(Tok::Num(n));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect()));
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let op = ["==", "!=", "<=", ">=", "&&", "||"]
                .into_iter()
                .find(|o| *o == two);
            if let Some(op) = op {
                out.push(Tok::Op(op));
                i += 2;
            } else if let Some(op) = ["<", ">", "!"].into_iter().find(|o| o.starts_with(c)) {
                out.push(Tok::Op(op));
                i += 1;
            } else {
                return Err(Error::invalid(format!(
                    "unexpected character '{c}' in policy rule"
                )));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Atom {
    Path(Vec<String>),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Timestamp(String),
    List(Vec<Atom>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PolicyExpr {
    Or(Box<PolicyExpr>, Box<PolicyExpr>),
    And(Box<PolicyExpr>, Box<PolicyExpr>),
    Not(Box<PolicyExpr>),
    Cmp { op: CmpOp, left: Atom, right: Atom },
    In { item: Atom, list: Atom },
    Method { target: Vec<String>, name: String, arg: Atom },
    Func { name: String, args: Vec<Atom> },
    BoolAtom(Atom),
}

const ALLOWED_ROOTS: &[&str] = &[
    "actor",
    "record",
    "parent",
    "next",
    "input",
    "changed_fields",
    "proposal",
];

fn validate_path(raw: &str) -> Result<Vec<String>> {
    let segs: Vec<String> = raw.split('.').map(str::to_string).collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(Error::invalid(format!("invalid path \"{raw}\"")));
    }
    if !ALLOWED_ROOTS.contains(&segs[0].as_str()) {
        return Err(Error::invalid(format!(
            "unknown policy root \"{}\"; expected one of actor, record, parent, next, input, changed_fields",
            segs[0]
        )));
    }
    Ok(segs)
}

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::invalid("policy rule is nested too deeply"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_or(&mut self) -> Result<PolicyExpr> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Tok::Op("||"))) {
            self.next();
            let right = self.parse_and()?;
            left = PolicyExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<PolicyExpr> {
        let mut left = self.parse_unary()?;
        while matches!(self.peek(), Some(Tok::Op("&&"))) {
            self.next();
            let right = self.parse_unary()?;
            left = PolicyExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<PolicyExpr> {
        if matches!(self.peek(), Some(Tok::Op("!"))) {
            self.next();
            self.enter()?;
            let inner = self.parse_unary()?;
            self.leave();
            return Ok(PolicyExpr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    fn parse_call_args(&mut self) -> Result<Vec<Atom>> {
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(Tok::RParen)) {
            loop {
                args.push(self.parse_atom()?);
                match self.peek() {
                    Some(Tok::Comma) => {
                        self.next();
                        if matches!(self.peek(), Some(Tok::RParen)) {
                            break;
                        }
                    }
                    Some(Tok::RParen) => break,
                    _ => return Err(Error::invalid("expected ',' or ')' in function arguments")),
                }
            }
        }
        if !matches!(self.next(), Some(Tok::RParen)) {
            return Err(Error::invalid("missing closing ')' in function call"));
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<PolicyExpr> {
        if matches!(self.peek(), Some(Tok::LParen)) {
            self.next();
            self.enter()?;
            let inner = self.parse_or()?;
            self.leave();
            if !matches!(self.next(), Some(Tok::RParen)) {
                return Err(Error::invalid("missing closing ')' in policy rule"));
            }
            return Ok(inner);
        }

        // Function calls (`is_owner(...)`, `in_group(...)`, `has_grant(...)`)
        // or method calls (`changed_fields.contains(...)`, `record.path.startsWith(...)`).
        if let Some(Tok::Ident(ident)) = self.peek().cloned() {
            if matches!(self.tokens.get(self.pos + 1), Some(Tok::LParen))
                && ident != "timestamp"
            {
                if matches!(ident.as_str(), "is_owner" | "in_group" | "has_grant") {
                    self.next(); // ident
                    self.next(); // '('
                    let args = self.parse_call_args()?;
                    let expected = match ident.as_str() {
                        "is_owner" | "in_group" => 2,
                        "has_grant" => 3,
                        _ => unreachable!(),
                    };
                    if args.len() != expected {
                        return Err(Error::invalid(format!(
                            "{ident}(...) expects {expected} arguments (got {})",
                            args.len()
                        )));
                    }
                    return Ok(PolicyExpr::Func { name: ident, args });
                }
                let Some((prefix, method)) = ident.rsplit_once('.') else {
                    return Err(Error::invalid(format!(
                        "unsupported function \"{ident}\" in policy rule (supported: is_owner, in_group, has_grant, timestamp)"
                    )));
                };
                if !matches!(method, "contains" | "startsWith" | "endsWith") {
                    return Err(Error::invalid(format!(
                        "unsupported method \"{method}\" in policy rule (supported: contains, startsWith, endsWith)"
                    )));
                }
                let target = validate_path(prefix)?;
                self.next(); // ident
                self.next(); // '('
                let arg = self.parse_atom()?;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    return Err(Error::invalid("missing ')' after method argument"));
                }
                return Ok(PolicyExpr::Method {
                    target,
                    name: method.to_string(),
                    arg,
                });
            }
        }

        let left = self.parse_atom()?;

        // `in` operator: `actor.role in ["admin", "member"]`
        if matches!(self.peek(), Some(Tok::Ident(s)) if s == "in") {
            self.next();
            let list = self.parse_atom()?;
            return Ok(PolicyExpr::In { item: left, list });
        }

        // Comparison operator
        if let Some(Tok::Op(op_str)) = self.peek().copied_or_ref() {
            let op = match *op_str {
                "==" => Some(CmpOp::Eq),
                "!=" => Some(CmpOp::Ne),
                "<" => Some(CmpOp::Lt),
                "<=" => Some(CmpOp::Le),
                ">" => Some(CmpOp::Gt),
                ">=" => Some(CmpOp::Ge),
                _ => None,
            };
            if let Some(op) = op {
                self.next();
                let right = self.parse_atom()?;
                return Ok(PolicyExpr::Cmp { op, left, right });
            }
        }

        match left {
            Atom::Bool(_) | Atom::Path(_) => Ok(PolicyExpr::BoolAtom(left)),
            _ => Err(Error::invalid(
                "expected boolean expression or comparison in policy rule",
            )),
        }
    }

    fn parse_atom(&mut self) -> Result<Atom> {
        match self.next() {
            Some(Tok::Str(s)) => Ok(Atom::Str(s)),
            Some(Tok::Num(n)) => Ok(Atom::Num(n)),
            Some(Tok::LBracket) => {
                let mut items = Vec::new();
                if !matches!(self.peek(), Some(Tok::RBracket)) {
                    loop {
                        items.push(self.parse_atom()?);
                        match self.peek() {
                            Some(Tok::Comma) => {
                                self.next();
                                if matches!(self.peek(), Some(Tok::RBracket)) {
                                    break;
                                }
                            }
                            Some(Tok::RBracket) => break,
                            _ => return Err(Error::invalid("expected ',' or ']' in list literal")),
                        }
                    }
                }
                if !matches!(self.next(), Some(Tok::RBracket)) {
                    return Err(Error::invalid("missing closing ']' in list literal"));
                }
                Ok(Atom::List(items))
            }
            Some(Tok::Ident(s)) => match s.as_str() {
                "true" => Ok(Atom::Bool(true)),
                "false" => Ok(Atom::Bool(false)),
                "null" => Ok(Atom::Null),
                "timestamp" => {
                    if !matches!(self.next(), Some(Tok::LParen)) {
                        return Err(Error::invalid("timestamp(...) needs '('"));
                    }
                    let Some(Tok::Str(raw)) = self.next() else {
                        return Err(Error::invalid("timestamp(...) needs a string literal"));
                    };
                    if !matches!(self.next(), Some(Tok::RParen)) {
                        return Err(Error::invalid("timestamp(...) missing ')'"));
                    }
                    let canonical = timefmt::normalize(&raw)?;
                    Ok(Atom::Timestamp(canonical))
                }
                _ => Ok(Atom::Path(validate_path(&s)?)),
            },
            _ => Err(Error::invalid("unexpected token in policy rule")),
        }
    }
}

trait TokExt {
    fn copied_or_ref(&self) -> Option<&Tok>;
}
impl TokExt for Option<&Tok> {
    fn copied_or_ref(&self) -> Option<&Tok> {
        *self
    }
}

pub(crate) fn parse_policy_expr(src: &str) -> Result<PolicyExpr> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid("policy expression cannot be empty"));
    }
    let tokens = tokenize(trimmed)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let expr = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(Error::invalid("unexpected trailing tokens in policy rule"));
    }
    Ok(expr)
}

fn expr_references_actor_role_or_groups(expr: &PolicyExpr) -> bool {
    let atom_has = |a: &Atom| {
        matches!(a, Atom::Path(p) if p.len() == 2 && p[0] == "actor" && (p[1] == "role" || p[1] == "groups"))
    };
    match expr {
        PolicyExpr::Or(a, b) | PolicyExpr::And(a, b) => {
            expr_references_actor_role_or_groups(a) || expr_references_actor_role_or_groups(b)
        }
        PolicyExpr::Not(a) => expr_references_actor_role_or_groups(a),
        PolicyExpr::Cmp { left, right, .. } => atom_has(left) || atom_has(right),
        PolicyExpr::In { item, list } => atom_has(item) || atom_has(list),
        PolicyExpr::Method { target, arg, .. } => {
            (target.len() == 2 && target[0] == "actor" && (target[1] == "role" || target[1] == "groups"))
                || atom_has(arg)
        }
        PolicyExpr::Func { name, args } => name == "in_group" || args.iter().any(atom_has),
        PolicyExpr::BoolAtom(a) => atom_has(a),
    }
}

#[allow(dead_code)]
fn expr_references_record_or_next(expr: &PolicyExpr) -> bool {
    let atom_has = |a: &Atom| match a {
        Atom::Path(p) => matches!(
            p.first().map(String::as_str),
            Some("record" | "parent" | "next" | "input" | "changed_fields" | "proposal")
        ),
        Atom::List(items) => items.iter().any(|x| {
            matches!(
                x,
                Atom::Path(p)
                    if matches!(
                        p.first().map(String::as_str),
                        Some("record" | "parent" | "next" | "input" | "changed_fields" | "proposal")
                    )
            )
        }),
        _ => false,
    };
    match expr {
        PolicyExpr::Or(a, b) | PolicyExpr::And(a, b) => {
            expr_references_record_or_next(a) || expr_references_record_or_next(b)
        }
        PolicyExpr::Not(a) => expr_references_record_or_next(a),
        PolicyExpr::Cmp { left, right, .. } => atom_has(left) || atom_has(right),
        PolicyExpr::In { item, list } => atom_has(item) || atom_has(list),
        PolicyExpr::Method { target, arg, .. } => {
            matches!(
                target.first().map(String::as_str),
                Some("record" | "parent" | "next" | "input" | "changed_fields" | "proposal")
            ) || atom_has(arg)
        }
        PolicyExpr::Func { name, args } => {
            matches!(name.as_str(), "is_owner" | "has_grant") || args.iter().any(atom_has)
        }
        PolicyExpr::BoolAtom(a) => atom_has(a),
    }
}

fn looks_like_resource_path(s: &str) -> bool {
    crate::paths::parse_resource_path(s).is_ok()
}

fn resolve_path(
    segs: &[String],
    ctx: &PolicyEvalContext<'_>,
    actor_val: &Value,
    proposal_val: Option<&Value>,
) -> Value {
    if segs.is_empty() {
        return Value::Null;
    }
    if segs[0] == "changed_fields" {
        if segs.len() == 1 {
            return Value::Array(
                ctx.changed_fields
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            );
        }
        return Value::Null;
    }
    let mut cur = if segs[0] == "parent" {
        let parent_path = ctx
            .record
            .and_then(|v| v.get("parent"))
            .and_then(Value::as_str)
            .or_else(|| {
                ctx.next
                    .and_then(|v| v.get("parent"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                ctx.input
                    .and_then(|v| v.get("parent"))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.is_empty());
        let Some(pp) = parent_path else {
            return Value::Null;
        };
        match ctx.ref_resolver.and_then(|r| r(pp)) {
            Some(doc) => doc,
            None => serde_json::json!({ "path": pp }),
        }
    } else {
        let root: Option<&Value> = match segs[0].as_str() {
            "actor" => Some(actor_val),
            "record" => ctx.record,
            "next" => ctx.next.or(ctx.record),
            "input" => ctx.input,
            "proposal" => proposal_val.or(ctx.input),
            _ => None,
        };
        match root {
            Some(v) => v.clone(),
            None => return Value::Null,
        }
    };
    let mut ref_hops = 0usize;
    for seg in &segs[1..] {
        if let Some(next_val) = cur.get(seg.as_str()) {
            cur = next_val.clone();
            continue;
        }
        // Bounded reference traversal: if `cur` is a resource path string
        // (e.g., `record.project` == `"projects/p1"` or `"projects/p1/tasks/t1"`), dereference it!
        if let (Value::String(ref_path), Some(resolver)) = (&cur, ctx.ref_resolver) {
            if ref_hops < MAX_REF_TRAVERSAL_DEPTH && looks_like_resource_path(ref_path) {
                ref_hops += 1;
                if let Some(target_doc) = resolver(ref_path) {
                    if let Some(next_val) = target_doc.get(seg.as_str()) {
                        cur = next_val.clone();
                        continue;
                    }
                }
            }
        }
        return Value::Null;
    }
    cur
}

fn resolve_atom(
    atom: &Atom,
    ctx: &PolicyEvalContext<'_>,
    actor_val: &Value,
    proposal_val: Option<&Value>,
) -> Value {
    match atom {
        Atom::Path(p) => resolve_path(p, ctx, actor_val, proposal_val),
        Atom::Str(s) | Atom::Timestamp(s) => Value::String(s.clone()),
        Atom::Num(n) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Atom::Bool(b) => Value::Bool(*b),
        Atom::Null => Value::Null,
        Atom::List(items) => Value::Array(
            items
                .iter()
                .map(|a| resolve_atom(a, ctx, actor_val, proposal_val))
                .collect(),
        ),
    }
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x.as_f64().is_some() && x.as_f64() == y.as_f64()
        }
        _ => a == b,
    }
}

fn compare_values(op: CmpOp, a: &Value, b: &Value) -> bool {
    match op {
        CmpOp::Eq => values_equal(a, b),
        CmpOp::Ne => !values_equal(a, b),
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
            let ord = match (a, b) {
                (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
                    (Some(xf), Some(yf)) => xf.partial_cmp(&yf),
                    _ => None,
                },
                (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
                _ => None,
            };
            let Some(ord) = ord else { return false };
            match op {
                CmpOp::Lt => ord.is_lt(),
                CmpOp::Le => ord.is_le(),
                CmpOp::Gt => ord.is_gt(),
                CmpOp::Ge => ord.is_ge(),
                _ => unreachable!(),
            }
        }
    }
}

pub(crate) fn eval_expr(expr: &PolicyExpr, ctx: &PolicyEvalContext<'_>) -> bool {
    eval_expr_with_proposal(expr, ctx, None)
}

pub(crate) fn eval_expr_with_proposal(
    expr: &PolicyExpr,
    ctx: &PolicyEvalContext<'_>,
    proposal_val: Option<&Value>,
) -> bool {
    let actor_val = ctx.actor.to_cel_value();
    eval_expr_inner(expr, ctx, &actor_val, proposal_val)
}

/// Result of evaluating a collection's `policy.approve` rules against a deciding actor and proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApprovePolicyOutcome {
    /// An explicit `approve.deny` rule matched; overrides everything including superusers.
    Denied(String),
    /// An explicit `approve.allow` rule matched.
    Allowed,
    /// An explicit `approve.allow` rule was defined and evaluated to `false`.
    NotAllowed,
    /// No `approve.allow` rule is configured (fall back to default authority).
    NoRule,
}

/// Evaluates `ApprovePolicy` against `ctx` and `proposal`.
pub(crate) fn evaluate_approve_policy(
    policy: &ApprovePolicy,
    ctx: &PolicyEvalContext<'_>,
    proposal: &Value,
) -> Result<ApprovePolicyOutcome> {
    if let Some(deny_src) = policy.deny.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let deny_expr = parse_policy_expr(deny_src)?;
        if eval_expr_with_proposal(&deny_expr, ctx, Some(proposal)) {
            return Ok(ApprovePolicyOutcome::Denied(deny_src.to_string()));
        }
    }
    if let Some(allow_src) = policy
        .allow
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let allow_expr = parse_policy_expr(allow_src)?;
        if eval_expr_with_proposal(&allow_expr, ctx, Some(proposal)) {
            return Ok(ApprovePolicyOutcome::Allowed);
        }
        return Ok(ApprovePolicyOutcome::NotAllowed);
    }
    Ok(ApprovePolicyOutcome::NoRule)
}

fn eval_expr_inner(
    expr: &PolicyExpr,
    ctx: &PolicyEvalContext<'_>,
    actor_val: &Value,
    proposal_val: Option<&Value>,
) -> bool {
    match expr {
        PolicyExpr::Or(a, b) => {
            eval_expr_inner(a, ctx, actor_val, proposal_val)
                || eval_expr_inner(b, ctx, actor_val, proposal_val)
        }
        PolicyExpr::And(a, b) => {
            eval_expr_inner(a, ctx, actor_val, proposal_val)
                && eval_expr_inner(b, ctx, actor_val, proposal_val)
        }
        PolicyExpr::Not(a) => !eval_expr_inner(a, ctx, actor_val, proposal_val),
        PolicyExpr::Cmp { op, left, right } => {
            let l = resolve_atom(left, ctx, actor_val, proposal_val);
            let r = resolve_atom(right, ctx, actor_val, proposal_val);
            compare_values(*op, &l, &r)
        }
        PolicyExpr::In { item, list } => {
            let needle = resolve_atom(item, ctx, actor_val, proposal_val);
            let haystack = resolve_atom(list, ctx, actor_val, proposal_val);
            match haystack {
                Value::Array(arr) => arr.iter().any(|v| values_equal(v, &needle)),
                _ => false,
            }
        }
        PolicyExpr::Method { target, name, arg } => {
            let lhs = resolve_path(target, ctx, actor_val, proposal_val);
            let rhs = resolve_atom(arg, ctx, actor_val, proposal_val);
            match name.as_str() {
                "contains" => match (&lhs, &rhs) {
                    (Value::Array(arr), v) => arr.iter().any(|x| values_equal(x, v)),
                    (Value::String(s), Value::String(sub)) => s.contains(sub.as_str()),
                    _ => false,
                },
                "startsWith" => match (&lhs, &rhs) {
                    (Value::String(s), Value::String(pre)) => s.starts_with(pre.as_str()),
                    _ => false,
                },
                "endsWith" => match (&lhs, &rhs) {
                    (Value::String(s), Value::String(suf)) => s.ends_with(suf.as_str()),
                    _ => false,
                },
                _ => false,
            }
        }
        PolicyExpr::Func { name, args } => match name.as_str() {
            "in_group" => {
                let Some(group_name) = resolve_atom(&args[1], ctx, actor_val, proposal_val)
                    .as_str()
                    .map(str::to_string)
                else {
                    return false;
                };
                ctx.actor.in_group(&group_name)
            }
            "is_owner" => {
                let target = resolve_atom(&args[1], ctx, actor_val, proposal_val);
                let resolved_owner: Option<String> = match &target {
                    Value::Object(obj) => obj.get("owner").and_then(Value::as_str).map(str::to_string),
                    Value::String(path) if looks_like_resource_path(path) => ctx
                        .ref_resolver
                        .and_then(|r| r(path))
                        .and_then(|doc| doc.get("owner").and_then(Value::as_str).map(str::to_string)),
                    _ => None,
                };
                resolved_owner
                    .as_deref()
                    .is_some_and(|o| owners_match(o, &ctx.actor.principal, &ctx.actor.groups))
            }
            "has_grant" => {
                let Some(checker) = ctx.grant_checker else {
                    return false;
                };
                let target = resolve_atom(&args[1], ctx, actor_val, proposal_val);
                let verb = resolve_atom(&args[2], ctx, actor_val, proposal_val);
                let Some(verb_str) = verb.as_str() else {
                    return false;
                };
                let path: Option<&str> = match &target {
                    Value::Object(obj) => obj.get("path").and_then(Value::as_str),
                    Value::String(s) => Some(s.as_str()),
                    _ => None,
                };
                path.is_some_and(|p| checker(p, verb_str))
            }
            _ => false,
        },
        PolicyExpr::BoolAtom(a) => resolve_atom(a, ctx, actor_val, proposal_val)
            .as_bool()
            .unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_actor() -> ActorContext {
        ActorContext {
            kind: ActorKind::Agent,
            id: "claude".into(),
            path: "apps/claude".into(),
            user: Some("people/alex".into()),
            client: Some("apps/claude".into()),
            principal: "people/alex".into(),
            person: Some("people/alex".into()),
            role: Some("admin".into()),
            groups: vec!["groups/admins".into(), "groups/household".into()],
            client_groups: vec!["groups/mcp-bots".into()],
            scopes: vec!["receipts:write".into()],
            token_constraint: None,
            is_authenticated: true,
            is_human: false,
            is_agent: true,
            is_superuser: false,
            origin_hook: None,
            trigger_depth: 0,
        }
    }

    fn human_admin() -> ActorContext {
        ActorContext {
            kind: ActorKind::Person,
            id: "alex".into(),
            path: "people/alex".into(),
            user: Some("people/alex".into()),
            client: None,
            principal: "people/alex".into(),
            person: Some("people/alex".into()),
            role: Some("admin".into()),
            groups: vec!["groups/admins".into(), "groups/household".into()],
            client_groups: vec![],
            scopes: vec![],
            token_constraint: None,
            is_authenticated: true,
            is_human: true,
            is_agent: false,
            is_superuser: false,
            origin_hook: None,
            trigger_depth: 0,
        }
    }

    #[test]
    fn scope_decision_lattice_handles_propose_read_write() {
        let scopes = vec!["receipts:propose".into(), "notes:read".into()];
        assert!(scope_decision_for_record(&scopes, "receipts", RecordVerb::Read).is_allow());
        assert!(
            scope_decision_for_record(&scopes, "receipts", RecordVerb::Create).requires_proposal()
        );
        assert!(
            scope_decision_for_record(&scopes, "receipts", RecordVerb::Delete).requires_proposal()
        );
        assert!(scope_decision_for_record(&scopes, "notes", RecordVerb::Read).is_allow());
        assert!(scope_decision_for_record(&scopes, "notes", RecordVerb::Create).is_deny());

        assert!(Decision::Allow
            .combine(Decision::require_proposal("p"))
            .requires_proposal());
        assert!(Decision::require_proposal("p")
            .combine(Decision::deny("d"))
            .is_deny());
    }

    #[test]
    fn evaluates_cel_allow_deny_next_refs_and_field_policies() {
        let policy = CollectionPolicy {
            default_posture: Some(DefaultPosture::OwnerAndGrants),
            read: Some(VerbPolicy {
                allow: Some("is_owner(actor, record) || is_owner(actor, record.project)".into()),
                deny: Some("actor.is_agent && record.confidential == true".into()),
                require_proposal: None,
            }),
            create: Some(VerbPolicy {
                allow: None,
                deny: None,
                require_proposal: Some("actor.is_agent && next.total.amount > 100".into()),
            }),
            update: Some(VerbPolicy {
                allow: Some("is_owner(actor, record) && is_owner(actor, next)".into()),
                deny: None,
                require_proposal: None,
            }),
            delete: Some(VerbPolicy {
                allow: None,
                deny: None,
                require_proposal: Some("actor.is_agent".into()),
            }),
            approve: None,
            fields: BTreeMap::from([
                (
                    "ssn".into(),
                    FieldPolicy {
                        read: Some("actor.is_human".into()),
                        write: Some("actor.is_human".into()),
                        require_proposal: None,
                    },
                ),
                (
                    "status".into(),
                    FieldPolicy {
                        read: None,
                        write: None,
                        require_proposal: Some("actor.is_agent".into()),
                    },
                ),
            ]),
        };
        policy.validate().unwrap();
        let compiled = policy.compile().unwrap();

        let agent = agent_actor();
        let admin = human_admin();

        // Reference traversal: record owned by sam, but its `project` is owned by alex!
        let rec = json!({
            "path": "tasks/t1",
            "owner": "people/sam",
            "project": "projects/p1",
            "confidential": false,
            "ssn": "123-45-6789",
            "status": "draft"
        });
        let resolver = |path: &str| -> Option<Value> {
            if path == "projects/p1" {
                Some(json!({ "path": "projects/p1", "owner": "people/alex" }))
            } else {
                None
            }
        };
        let ctx_agent = PolicyEvalContext {
            actor: &agent,
            record: Some(&rec),
            next: None,
            input: None,
            changed_fields: &[],
            ref_resolver: Some(&resolver),
            grant_checker: None,
        };
        assert!(evaluate_compiled_verb_policy(&compiled, RecordVerb::Read, &ctx_agent, None).is_allow());

        // Explicit `deny` overrides `allow`!
        let conf_rec = json!({
            "path": "tasks/t2",
            "owner": "people/alex",
            "confidential": true
        });
        let ctx_conf = PolicyEvalContext::simple(&agent, Some(&conf_rec), None, &[]);
        assert!(evaluate_compiled_verb_policy(&compiled, RecordVerb::Read, &ctx_conf, None).is_deny());

        // Field redaction strips `ssn` for agent, preserves for human!
        let mut agent_view = rec.clone();
        let redacted = redact_record_json(&compiled, &mut agent_view, &ctx_agent, None);
        assert_eq!(redacted, vec!["ssn".to_string()]);
        assert!(agent_view.get("ssn").is_none());

        let ctx_admin = PolicyEvalContext::simple(&admin, Some(&rec), None, &[]);
        let mut admin_view = rec.clone();
        let redacted_admin = redact_record_json(&compiled, &mut admin_view, &ctx_admin, None);
        assert!(redacted_admin.is_empty());
        assert_eq!(admin_view["ssn"], "123-45-6789");

        // Field write deny (`ssn`) & field require_proposal (`status`)
        assert!(evaluate_compiled_field_writes(&compiled, &["ssn".into()], &ctx_agent, None).is_deny());
        assert!(
            evaluate_compiled_field_writes(&compiled, &["status".into()], &ctx_agent, None)
                .requires_proposal()
        );
        assert!(evaluate_compiled_field_writes(&compiled, &["status".into()], &ctx_admin, None).is_allow());

        // `next.*` catches owner reassignment on update!
        let owned = json!({ "path": "tasks/t3", "owner": "people/alex" });
        let reassigned = json!({ "path": "tasks/t3", "owner": "people/sam" });
        let ctx_upd = PolicyEvalContext {
            actor: &agent,
            record: Some(&owned),
            next: Some(&reassigned),
            input: None,
            changed_fields: &["owner".into()],
            ref_resolver: None,
            grant_checker: None,
        };
        assert!(evaluate_compiled_verb_policy(&compiled, RecordVerb::Update, &ctx_upd, None).is_deny());
    }

    #[test]
    fn rejects_invalid_roots_and_read_require_proposal() {
        let bad_root = CollectionPolicy {
            read: Some(VerbPolicy {
                allow: Some("env.secret == \"x\"".into()),
                deny: None,
                require_proposal: None,
            }),
            ..Default::default()
        };
        assert!(bad_root.validate().is_err());

        let bad_read_prop = CollectionPolicy {
            read: Some(VerbPolicy {
                allow: None,
                deny: None,
                require_proposal: Some("true".into()),
            }),
            ..Default::default()
        };
        assert!(bad_read_prop.validate().is_err());
    }

    #[test]
    fn evaluates_approve_policy_allow_deny_and_proposal_root() {
        let mut alice = human_admin();
        alice.kind = ActorKind::User;
        alice.path = "users/alice".into();
        alice.user = Some("users/alice".into());
        alice.principal = "users/alice".into();
        alice.person = Some("users/alice".into());
        alice.role = None;
        alice.groups = vec!["groups/finance".into()];

        let proposal = json!({
            "id": "prop_1",
            "path": "proposals/prop_1",
            "status": "pending",
            "proposed_by": "apps/agent",
            "acting_person": "users/alice",
            "target_owner": "groups/acme",
            "approvers": ["users/bob"],
        });
        let next = json!({
            "amount": 500,
            "department": "departments/eng",
        });
        let resolver = |p: &str| -> Option<Value> {
            if p == "departments/eng" {
                Some(json!({ "path": "departments/eng", "manager": "users/alice" }))
            } else {
                None
            }
        };
        let ctx = PolicyEvalContext {
            actor: &alice,
            record: None,
            next: Some(&next),
            input: None,
            changed_fields: &[],
            ref_resolver: Some(&resolver),
            grant_checker: None,
        };

        // `allow` with ref traversal succeeds
        let ap_allow = ApprovePolicy {
            allow: Some("actor.principal == next.department.manager".into()),
            deny: None,
        };
        assert_eq!(
            evaluate_approve_policy(&ap_allow, &ctx, &proposal).unwrap(),
            ApprovePolicyOutcome::Allowed
        );

        // `deny` referencing `proposal.acting_person` overrides `allow`
        let ap_four_eyes = ApprovePolicy {
            allow: Some("'groups/finance' in actor.groups".into()),
            deny: Some("actor.principal == proposal.acting_person".into()),
        };
        assert!(matches!(
            evaluate_approve_policy(&ap_four_eyes, &ctx, &proposal).unwrap(),
            ApprovePolicyOutcome::Denied(_)
        ));

        // No `allow` rule returns NoRule when `deny` does not match
        let ap_only_deny = ApprovePolicy {
            allow: None,
            deny: Some("actor.principal == proposal.proposed_by".into()),
        };
        assert_eq!(
            evaluate_approve_policy(&ap_only_deny, &ctx, &proposal).unwrap(),
            ApprovePolicyOutcome::NoRule
        );
    }
}

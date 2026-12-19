//! Generic tri-state access & proposal policy engine for Homebase (and Homestead).
//!
//! Authorization returns a three-way [`Decision`]:
//! - [`Decision::Allow`] — execute immediately (`200 OK`)
//! - [`Decision::RequireProposal`] — must be staged as a Proposal + AEP-151 Operation (`202 Accepted`)
//! - [`Decision::Deny`] — rejected (`403 Forbidden`)
//!
//! Capabilities (scopes) and per-collection CEL rules compose via a lattice where the
//! most restrictive decision wins (`Deny < RequireProposal < Allow`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::access::RecordVerb;
use crate::auth::{Access, Principal, Role};
use crate::{timefmt, Error, Result};

const MAX_TOKENS: usize = 512;
const MAX_DEPTH: usize = 32;

/// Server-verified caller classification (never derived from spoofable headers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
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
            Self::Person => "person",
            Self::App => "app",
            Self::Agent => "agent",
            Self::Share => "share",
        }
    }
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
    pub person: Option<String>,
    pub role: Option<String>,
    pub scopes: Vec<String>,
    pub is_human: bool,
    pub is_agent: bool,
}

impl ActorContext {
    /// Builds an [`ActorContext`] from a [`Principal`] and server-side agent classification.
    pub fn from_principal(who: &Principal, client_is_agent: bool) -> Self {
        match who {
            Principal::Person { id, role } => Self {
                kind: ActorKind::Person,
                id: id.clone(),
                path: format!("people/{id}"),
                person: Some(format!("people/{id}")),
                role: Some(role_str(*role).into()),
                scopes: Vec::new(),
                is_human: true,
                is_agent: false,
            },
            Principal::App {
                id, scopes, person, ..
            } => {
                let kind = if client_is_agent {
                    ActorKind::Agent
                } else {
                    ActorKind::App
                };
                Self {
                    kind,
                    id: id.clone(),
                    path: format!("apps/{id}"),
                    person: person.as_ref().map(|(p, _)| format!("people/{p}")),
                    role: person.as_ref().map(|(_, r)| role_str(*r).into()),
                    scopes: scopes.clone(),
                    is_human: false,
                    is_agent: client_is_agent,
                }
            }
            Principal::Share { share, person } => Self {
                kind: ActorKind::Share,
                id: share.clone(),
                path: format!("people/{person}"),
                person: Some(format!("people/{person}")),
                role: Some("guest".into()),
                scopes: Vec::new(),
                is_human: false,
                is_agent: false,
            },
        }
    }

    /// Marks this request as coming from an agent channel (e.g. `POST /mcp`).
    pub fn as_agent_channel(mut self) -> Self {
        self.is_agent = true;
        if self.kind == ActorKind::Person {
            self.is_human = false;
            self.kind = ActorKind::Agent;
        } else if self.kind == ActorKind::App {
            self.kind = ActorKind::Agent;
        }
        self
    }

    pub fn is_direct_admin(&self) -> bool {
        self.is_human && self.role.as_deref() == Some("admin")
    }

    pub fn to_cel_value(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "id": self.id,
            "path": self.path,
            "person": self.person,
            "role": self.role,
            "is_human": self.is_human,
            "is_agent": self.is_agent,
        })
    }
}

fn role_str(r: Role) -> &'static str {
    match r {
        Role::Admin => "admin",
        Role::Member => "member",
        Role::Guest => "guest",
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

/// Per-verb CEL policy rules on a collection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerbPolicy {
    /// Optional CEL boolean expression: if `false`, action is denied (`Deny`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    /// Optional CEL boolean expression (mutating verbs): if `true`, downgrades `Allow` -> `RequireProposal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_proposal: Option<String>,
}

impl VerbPolicy {
    pub fn is_empty(&self) -> bool {
        self.allow.as_deref().is_none_or(|s| s.trim().is_empty())
            && self
                .require_proposal
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

/// Per-collection CEL access and proposal rules stored on `collections.policy`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CollectionPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<VerbPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<VerbPolicy>,
}

impl CollectionPolicy {
    /// Agent-safe default guardrail preset: agents cannot silently delete records.
    pub fn agent_safe_default() -> Self {
        Self {
            delete: Some(VerbPolicy {
                allow: None,
                require_proposal: Some("actor.is_agent".into()),
            }),
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.read.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.create.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.update.as_ref().is_none_or(VerbPolicy::is_empty)
            && self.delete.as_ref().is_none_or(VerbPolicy::is_empty)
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
        self.read
            .as_ref()
            .and_then(|v| v.allow.as_deref())
            .is_some_and(|s| !s.trim().is_empty())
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
        Ok(())
    }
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
        if coll != "*" && coll != app_collection {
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

fn verb_word(v: RecordVerb) -> &'static str {
    match v {
        RecordVerb::Read => "read",
        RecordVerb::Create => "create",
        RecordVerb::Extend => "extend",
        RecordVerb::Update => "update",
        RecordVerb::Delete => "delete",
    }
}

/// Evaluation inputs passed to per-collection CEL rules.
#[derive(Debug, Clone)]
pub struct PolicyEvalContext<'a> {
    pub actor: &'a ActorContext,
    pub record: Option<&'a Value>,
    pub input: Option<&'a Value>,
    pub changed_fields: &'a [String],
}

/// Evaluates a collection's custom [`VerbPolicy`] rules (if any).
pub fn evaluate_verb_policy(
    policy: Option<&CollectionPolicy>,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
) -> Result<Decision> {
    let Some(vp) = policy.and_then(|p| p.for_verb(verb)) else {
        return Ok(Decision::Allow);
    };
    if let Some(allow_src) = vp.allow.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let expr = parse_policy_expr(allow_src)?;
        if !eval_expr(&expr, ctx) {
            return Ok(Decision::deny(format!(
                "denied by collection policy {}.allow",
                verb_word(verb)
            )));
        }
    }
    if verb != RecordVerb::Read {
        if let Some(prop_src) = vp
            .require_proposal
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let expr = parse_policy_expr(prop_src)?;
            // Direct human admins bypass `require_proposal` unless the rule explicitly checks `actor.role`.
            if (!ctx.actor.is_direct_admin() || expr_references_actor_role(&expr))
                && eval_expr(&expr, ctx)
            {
                return Ok(Decision::require_proposal(format!(
                    "policy rule: {prop_src}"
                )));
            }
        }
    }
    Ok(Decision::Allow)
}

/// Extracts top-level changed field names from a JSON Merge Patch object.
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
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
enum Atom {
    Path(Vec<String>),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Timestamp(String),
    List(Vec<Atom>),
}

#[derive(Debug, Clone, PartialEq)]
enum PolicyExpr {
    Or(Box<PolicyExpr>, Box<PolicyExpr>),
    And(Box<PolicyExpr>, Box<PolicyExpr>),
    Not(Box<PolicyExpr>),
    Cmp { op: CmpOp, left: Atom, right: Atom },
    In { item: Atom, list: Atom },
    Method { target: Vec<String>, name: String, arg: Atom },
    BoolAtom(Atom),
}

const ALLOWED_ROOTS: &[&str] = &["actor", "record", "input", "changed_fields"];

fn validate_path(raw: &str) -> Result<Vec<String>> {
    let segs: Vec<String> = raw.split('.').map(str::to_string).collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(Error::invalid(format!("invalid path \"{raw}\"")));
    }
    if !ALLOWED_ROOTS.contains(&segs[0].as_str()) {
        return Err(Error::invalid(format!(
            "unknown policy root \"{}\"; expected one of actor, record, input, changed_fields",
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

        // Check for method call like `changed_fields.contains("email")` or `record.path.startsWith("people/")`
        if let Some(Tok::Ident(ident)) = self.peek().cloned() {
            if matches!(self.tokens.get(self.pos + 1), Some(Tok::LParen))
                && ident != "timestamp"
            {
                let Some((prefix, method)) = ident.rsplit_once('.') else {
                    return Err(Error::invalid(format!(
                        "unsupported function \"{ident}\" in policy rule"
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

        // Check for `in` operator: `actor.role in ["admin", "member"]`
        if matches!(self.peek(), Some(Tok::Ident(s)) if s == "in") {
            self.next();
            let list = self.parse_atom()?;
            return Ok(PolicyExpr::In { item: left, list });
        }

        // Check for comparison operator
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

fn parse_policy_expr(src: &str) -> Result<PolicyExpr> {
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

fn expr_references_actor_role(expr: &PolicyExpr) -> bool {
    let atom_has = |a: &Atom| matches!(a, Atom::Path(p) if p.len() == 2 && p[0] == "actor" && p[1] == "role");
    match expr {
        PolicyExpr::Or(a, b) | PolicyExpr::And(a, b) => {
            expr_references_actor_role(a) || expr_references_actor_role(b)
        }
        PolicyExpr::Not(a) => expr_references_actor_role(a),
        PolicyExpr::Cmp { left, right, .. } => atom_has(left) || atom_has(right),
        PolicyExpr::In { item, list } => atom_has(item) || atom_has(list),
        PolicyExpr::Method { target, arg, .. } => {
            (target.len() == 2 && target[0] == "actor" && target[1] == "role") || atom_has(arg)
        }
        PolicyExpr::BoolAtom(a) => atom_has(a),
    }
}

fn resolve_path(segs: &[String], ctx: &PolicyEvalContext<'_>, actor_val: &Value) -> Value {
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
    let root: Option<&Value> = match segs[0].as_str() {
        "actor" => Some(actor_val),
        "record" => ctx.record,
        "input" => ctx.input,
        _ => None,
    };
    let mut cur = match root {
        Some(v) => v,
        None => return Value::Null,
    };
    for seg in &segs[1..] {
        match cur.get(seg.as_str()) {
            Some(next) => cur = next,
            None => return Value::Null,
        }
    }
    cur.clone()
}

fn resolve_atom(atom: &Atom, ctx: &PolicyEvalContext<'_>, actor_val: &Value) -> Value {
    match atom {
        Atom::Path(p) => resolve_path(p, ctx, actor_val),
        Atom::Str(s) | Atom::Timestamp(s) => Value::String(s.clone()),
        Atom::Num(n) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Atom::Bool(b) => Value::Bool(*b),
        Atom::Null => Value::Null,
        Atom::List(items) => Value::Array(
            items
                .iter()
                .map(|a| resolve_atom(a, ctx, actor_val))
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

fn eval_expr(expr: &PolicyExpr, ctx: &PolicyEvalContext<'_>) -> bool {
    let actor_val = ctx.actor.to_cel_value();
    eval_expr_inner(expr, ctx, &actor_val)
}

fn eval_expr_inner(expr: &PolicyExpr, ctx: &PolicyEvalContext<'_>, actor_val: &Value) -> bool {
    match expr {
        PolicyExpr::Or(a, b) => {
            eval_expr_inner(a, ctx, actor_val) || eval_expr_inner(b, ctx, actor_val)
        }
        PolicyExpr::And(a, b) => {
            eval_expr_inner(a, ctx, actor_val) && eval_expr_inner(b, ctx, actor_val)
        }
        PolicyExpr::Not(a) => !eval_expr_inner(a, ctx, actor_val),
        PolicyExpr::Cmp { op, left, right } => {
            let l = resolve_atom(left, ctx, actor_val);
            let r = resolve_atom(right, ctx, actor_val);
            compare_values(*op, &l, &r)
        }
        PolicyExpr::In { item, list } => {
            let needle = resolve_atom(item, ctx, actor_val);
            let haystack = resolve_atom(list, ctx, actor_val);
            match haystack {
                Value::Array(arr) => arr.iter().any(|v| values_equal(v, &needle)),
                _ => false,
            }
        }
        PolicyExpr::Method { target, name, arg } => {
            let lhs = resolve_path(target, ctx, actor_val);
            let rhs = resolve_atom(arg, ctx, actor_val);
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
        PolicyExpr::BoolAtom(a) => resolve_atom(a, ctx, actor_val).as_bool().unwrap_or(false),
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
            person: Some("people/alex".into()),
            role: Some("admin".into()),
            scopes: vec!["receipts:write".into()],
            is_human: false,
            is_agent: true,
        }
    }

    fn human_admin() -> ActorContext {
        ActorContext {
            kind: ActorKind::Person,
            id: "alex".into(),
            path: "people/alex".into(),
            person: Some("people/alex".into()),
            role: Some("admin".into()),
            scopes: vec![],
            is_human: true,
            is_agent: false,
        }
    }

    fn human_member() -> ActorContext {
        ActorContext {
            kind: ActorKind::Person,
            id: "sam".into(),
            path: "people/sam".into(),
            person: Some("people/sam".into()),
            role: Some("member".into()),
            scopes: vec![],
            is_human: true,
            is_agent: false,
        }
    }

    #[test]
    fn evaluates_cel_allow_and_require_proposal_rules() {
        let policy = CollectionPolicy {
            read: Some(VerbPolicy {
                allow: Some("actor.role == 'admin' || record.owner == actor.person || record.visibility == 'public'".into()),
                require_proposal: None,
            }),
            create: Some(VerbPolicy {
                allow: Some("actor.role in ['admin', 'member']".into()),
                require_proposal: Some("actor.is_agent && input.total.amount > 100".into()),
            }),
            update: Some(VerbPolicy {
                allow: None,
                require_proposal: Some("actor.is_agent && changed_fields.contains('total')".into()),
            }),
            delete: Some(VerbPolicy {
                allow: None,
                require_proposal: Some("actor.is_agent".into()),
            }),
        };
        policy.validate().unwrap();

        let agent = agent_actor();
        let admin = human_admin();
        let member = human_member();

        // Small receipt by agent -> Allow
        let small = json!({"merchant": "Cafe", "total": {"amount": 12.50, "currency_code": "USD"}});
        let d = evaluate_verb_policy(
            Some(&policy),
            RecordVerb::Create,
            &PolicyEvalContext {
                actor: &agent,
                record: None,
                input: Some(&small),
                changed_fields: &[],
            },
        )
        .unwrap();
        assert_eq!(d, Decision::Allow);

        // Large receipt by agent -> RequireProposal
        let big = json!({"merchant": "Costco", "total": {"amount": 250.0, "currency_code": "USD"}});
        let d = evaluate_verb_policy(
            Some(&policy),
            RecordVerb::Create,
            &PolicyEvalContext {
                actor: &agent,
                record: None,
                input: Some(&big),
                changed_fields: &[],
            },
        )
        .unwrap();
        assert!(d.requires_proposal(), "{d:?}");

        // Large receipt by direct human admin -> Allow (bypasses require_proposal)
        let d = evaluate_verb_policy(
            Some(&policy),
            RecordVerb::Create,
            &PolicyEvalContext {
                actor: &admin,
                record: None,
                input: Some(&big),
                changed_fields: &[],
            },
        )
        .unwrap();
        assert_eq!(d, Decision::Allow);

        // Update touching `total` by agent -> RequireProposal; touching `notes` -> Allow
        let changed_total = vec!["total".to_string()];
        let changed_notes = vec!["notes".to_string()];
        assert!(evaluate_verb_policy(
            Some(&policy),
            RecordVerb::Update,
            &PolicyEvalContext {
                actor: &agent,
                record: Some(&big),
                input: Some(&json!({"total": {"amount": 10}})),
                changed_fields: &changed_total,
            },
        )
        .unwrap()
        .requires_proposal());
        assert_eq!(
            evaluate_verb_policy(
                Some(&policy),
                RecordVerb::Update,
                &PolicyEvalContext {
                    actor: &agent,
                    record: Some(&big),
                    input: Some(&json!({"notes": "ok"})),
                    changed_fields: &changed_notes,
                },
            )
            .unwrap(),
            Decision::Allow
        );

        // Read rule: member cannot see Alex's private record, can see public record
        let private_rec = json!({"owner": "people/alex", "visibility": "private"});
        let public_rec = json!({"owner": "people/alex", "visibility": "public"});
        assert!(evaluate_verb_policy(
            Some(&policy),
            RecordVerb::Read,
            &PolicyEvalContext {
                actor: &member,
                record: Some(&private_rec),
                input: None,
                changed_fields: &[],
            },
        )
        .unwrap()
        .is_deny());
        assert_eq!(
            evaluate_verb_policy(
                Some(&policy),
                RecordVerb::Read,
                &PolicyEvalContext {
                    actor: &member,
                    record: Some(&public_rec),
                    input: None,
                    changed_fields: &[],
                },
            )
            .unwrap(),
            Decision::Allow
        );
    }

    #[test]
    fn scope_decision_lattice_handles_propose_read_write() {
        let propose_scopes = vec!["receipts:propose".to_string()];
        assert_eq!(
            scope_decision_for_record(&propose_scopes, "receipts", RecordVerb::Read),
            Decision::Allow
        );
        assert!(scope_decision_for_record(&propose_scopes, "receipts", RecordVerb::Create)
            .requires_proposal());
        assert!(scope_decision_for_record(&propose_scopes, "notes", RecordVerb::Read).is_deny());

        // Combine: Deny < RequireProposal < Allow
        assert!(Decision::Allow
            .combine(Decision::require_proposal("rule"))
            .requires_proposal());
        assert!(Decision::require_proposal("rule")
            .combine(Decision::deny("no"))
            .is_deny());
    }

    #[test]
    fn rejects_invalid_roots_and_read_require_proposal() {
        let bad_root = CollectionPolicy {
            read: Some(VerbPolicy {
                allow: Some("evil.field == 1".into()),
                require_proposal: None,
            }),
            ..Default::default()
        };
        assert!(bad_root.validate().is_err());

        let bad_read_prop = CollectionPolicy {
            read: Some(VerbPolicy {
                allow: None,
                require_proposal: Some("actor.is_agent".into()),
            }),
            ..Default::default()
        };
        assert!(bad_read_prop.validate().is_err());
    }
}

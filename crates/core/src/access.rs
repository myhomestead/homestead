//! Fine-grained access control: groups, resource/app grants, app-declared
//! access policies (inheritance + roles + capabilities), and the unified
//! `record_refs` index.
//!
//! Design invariants:
//! - Homestead core never hardcodes domain types (no "albums" or "photos").
//!   Apps declare `AccessPolicy` alongside their `collections` schema.
//! - Effective access for an app acting on behalf of a person is always
//!   `App Household Ceiling ∩ Person Access`.
//! - `admin` always retains full access; `member` follows each collection's
//!   `member_default` (`"write"` by default for backward compatibility, or
//!   `"read"` / `"none"` when restricted) plus explicit grants; `guest` is
//!   strictly default-deny and sees only what is explicitly granted.
//! - Capabilities (e.g. `save_photo`, `screenshot`) use sparse override maps
//!   resolved by specificity:
//!     1. Direct person grant on container
//!     2. Group grant(s) on container (explicit conflict → `false`)
//!     3. Direct person default on app
//!     4. Group default(s) on app (explicit conflict → `false`)
//!     5. Effective role(s) `default_capabilities`
//!     6. Capability schema `default`

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::auth::{Access, Principal, Role};
use crate::bindings::{Binding, EvolutionTier, SchemaChange};
use crate::blob::Blob;
use crate::schema::{self, Collection, Field, Kind};
use crate::store::{Resource, Store};
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS groups (
    id           TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL,
    delete_time  TEXT
);
CREATE TABLE IF NOT EXISTS group_members (
    group_id    TEXT NOT NULL,
    person      TEXT NOT NULL,
    create_time TEXT NOT NULL,
    PRIMARY KEY (group_id, person)
);
CREATE INDEX IF NOT EXISTS group_members_by_person ON group_members (person);

CREATE TABLE IF NOT EXISTS grants (
    id           TEXT PRIMARY KEY,
    grantee      TEXT NOT NULL,
    target       TEXT NOT NULL,
    app_id       TEXT,
    role         TEXT NOT NULL,
    capabilities TEXT NOT NULL DEFAULT '{}',
    granted_by   TEXT NOT NULL,
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL,
    expire_time  TEXT,
    revoke_time  TEXT
);
CREATE INDEX IF NOT EXISTS grants_by_grantee ON grants (grantee) WHERE revoke_time IS NULL;
CREATE INDEX IF NOT EXISTS grants_by_target  ON grants (target)  WHERE revoke_time IS NULL;
CREATE INDEX IF NOT EXISTS grants_by_app     ON grants (app_id)  WHERE revoke_time IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS grants_active_unique
    ON grants (grantee, target, COALESCE(app_id, ''))
    WHERE revoke_time IS NULL;

CREATE TABLE IF NOT EXISTS app_access_policies (
    app_id         TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    policy         TEXT NOT NULL,
    create_time    TEXT NOT NULL,
    update_time    TEXT NOT NULL,
    PRIMARY KEY (app_id, schema_version)
);

CREATE TABLE IF NOT EXISTS record_refs (
    from_collection TEXT NOT NULL,
    from_id         TEXT NOT NULL,
    field_name      TEXT NOT NULL,
    to_collection   TEXT NOT NULL,
    to_id           TEXT NOT NULL,
    PRIMARY KEY (from_collection, from_id, field_name, to_collection, to_id)
);
CREATE INDEX IF NOT EXISTS record_refs_by_target
    ON record_refs (to_collection, to_id, from_collection);
"#;

/// Maximum depth of inheritance chains (`comments -> photos -> albums`, etc.).
pub const MAX_INHERITANCE_DEPTH: usize = 4;

/// Special `changes.collection` marker for ACL invalidation events.
pub const ACL_CHANGE_COLLECTION: &str = "_access";

/// Built-in role name for pure app-level connection / default capability grants
/// that do not grant blanket record access.
pub const ROLE_APP_ACCESS: &str = "app_access";

/// Baseline access for household `member`s on a collection without explicit grants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberDefault {
    #[default]
    Write,
    Read,
    None,
}

impl MemberDefault {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Read => "read",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "write" => Ok(Self::Write),
            "read" => Ok(Self::Read),
            "none" => Ok(Self::None),
            other => Err(Error::invalid(format!(
                "member_default must be \"write\", \"read\", or \"none\" (got \"{other}\")"
            ))),
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Read => 1,
            Self::Write => 2,
        }
    }
}

/// Fine-grained record-level verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordVerb {
    Read,
    Create,
    UpdateOwn,
    DeleteOwn,
    Extend,
    Update,
    Delete,
    Share,
}

impl RecordVerb {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "create" => Some(Self::Create),
            "update_own" => Some(Self::UpdateOwn),
            "delete_own" => Some(Self::DeleteOwn),
            "extend" => Some(Self::Extend),
            "update" => Some(Self::Update),
            "delete" => Some(Self::Delete),
            "share" => Some(Self::Share),
            _ => None,
        }
    }

    /// The minimum coarse app scope level required for this verb.
    pub fn required_app_access(self) -> Option<Access> {
        match self {
            Self::Read => Some(Access::Read),
            Self::Extend => Some(Access::Extend),
            Self::Create | Self::UpdateOwn | Self::DeleteOwn | Self::Update | Self::Delete => {
                Some(Access::Write)
            }
            Self::Share => None,
        }
    }
}

/// Whether `granted` verbs satisfy `needed`, accounting for creator ownership
/// (`is_creator`) and verb subsumption (`Update` covers `UpdateOwn` & `Extend`;
/// `Delete` covers `DeleteOwn`).
pub fn verbs_allow(granted: &BTreeSet<RecordVerb>, needed: RecordVerb, is_creator: bool) -> bool {
    match needed {
        RecordVerb::Read => granted.contains(&RecordVerb::Read),
        RecordVerb::Create => granted.contains(&RecordVerb::Create),
        RecordVerb::Extend => {
            granted.contains(&RecordVerb::Extend)
                || granted.contains(&RecordVerb::Update)
                || (is_creator && granted.contains(&RecordVerb::UpdateOwn))
        }
        RecordVerb::Update => {
            granted.contains(&RecordVerb::Update)
                || (is_creator && granted.contains(&RecordVerb::UpdateOwn))
        }
        RecordVerb::UpdateOwn => {
            granted.contains(&RecordVerb::Update)
                || (is_creator && granted.contains(&RecordVerb::UpdateOwn))
        }
        RecordVerb::Delete => {
            granted.contains(&RecordVerb::Delete)
                || (is_creator && granted.contains(&RecordVerb::DeleteOwn))
        }
        RecordVerb::DeleteOwn => {
            granted.contains(&RecordVerb::Delete)
                || (is_creator && granted.contains(&RecordVerb::DeleteOwn))
        }
        RecordVerb::Share => granted.contains(&RecordVerb::Share),
    }
}

/// True if every verb in `child` is covered by `parent` (for no-privilege-escalation checks).
pub fn verb_set_subset(child: &BTreeSet<RecordVerb>, parent: &BTreeSet<RecordVerb>) -> bool {
    child.iter().all(|v| match v {
        RecordVerb::UpdateOwn => {
            parent.contains(&RecordVerb::UpdateOwn) || parent.contains(&RecordVerb::Update)
        }
        RecordVerb::DeleteOwn => {
            parent.contains(&RecordVerb::DeleteOwn) || parent.contains(&RecordVerb::Delete)
        }
        RecordVerb::Extend => {
            parent.contains(&RecordVerb::Extend) || parent.contains(&RecordVerb::Update)
        }
        other => parent.contains(other),
    })
}

/// Blob access mode for a role or app ceiling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobMode {
    #[default]
    None,
    /// Read only blobs referenced by records the caller can read (or created by caller).
    ReadReferenced,
    /// Read referenced blobs + upload new blobs (and delete own unreferenced blobs).
    WriteReferenced,
    /// Read any visible-owner household blob.
    Read,
    /// Read and write any visible-owner household blob.
    Write,
}

impl BlobMode {
    pub fn allows_read_any(self) -> bool {
        matches!(self, Self::Read | Self::Write)
    }

    pub fn allows_read_referenced(self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn allows_write_referenced(self) -> bool {
        matches!(self, Self::WriteReferenced | Self::Write)
    }

    pub fn allows_write_any(self) -> bool {
        matches!(self, Self::Write)
    }

    /// Combines two blob modes additively (union of granted powers).
    pub fn union(self, other: Self) -> Self {
        let read_any = self.allows_read_any() || other.allows_read_any();
        let read_ref = self.allows_read_referenced() || other.allows_read_referenced();
        let write_any = self.allows_write_any() || other.allows_write_any();
        let write_ref = self.allows_write_referenced() || other.allows_write_referenced();
        if write_any || (read_any && write_ref) {
            Self::Write
        } else if read_any {
            Self::Read
        } else if write_ref {
            Self::WriteReferenced
        } else if read_ref {
            Self::ReadReferenced
        } else {
            Self::None
        }
    }

    /// Intersects an app ceiling with a person's granted blob mode.
    pub fn intersect(self, other: Self) -> Self {
        let read_any = self.allows_read_any() && other.allows_read_any();
        let read_ref = self.allows_read_referenced() && other.allows_read_referenced();
        let write_any = self.allows_write_any() && other.allows_write_any();
        let write_ref = self.allows_write_referenced() && other.allows_write_referenced();
        if write_any {
            Self::Write
        } else if read_any && write_ref {
            Self::WriteReferenced
        } else if read_any {
            Self::Read
        } else if write_ref {
            Self::WriteReferenced
        } else if read_ref {
            Self::ReadReferenced
        } else {
            Self::None
        }
    }

    /// True if `self` grants no more blob power than `parent`.
    pub fn is_subset_of(self, parent: Self) -> bool {
        (!self.allows_read_any() || parent.allows_read_any())
            && (!self.allows_read_referenced() || parent.allows_read_referenced())
            && (!self.allows_write_any() || parent.allows_write_any())
            && (!self.allows_write_referenced() || parent.allows_write_referenced())
    }
}

/// Declares that records in `collection` inherit container grants from `target`
/// via reference field `via_field`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InheritanceEdge {
    pub collection: String,
    pub via_field: String,
    pub target: String,
}

/// App-declared custom policy flag (e.g. `save_photo`, `screenshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySpec {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// App-declared named role mapping to collection verbs, blob mode, and capability defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolePolicy {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub records: BTreeMap<String, Vec<RecordVerb>>,
    #[serde(default)]
    pub blobs: BlobMode,
    #[serde(default)]
    pub default_capabilities: BTreeMap<String, bool>,
}

impl RolePolicy {
    pub fn verbs_for(&self, collection: &str) -> BTreeSet<RecordVerb> {
        let mut out = BTreeSet::new();
        if let Some(v) = self.records.get(collection) {
            out.extend(v.iter().copied());
        }
        if let Some(v) = self.records.get("*") {
            out.extend(v.iter().copied());
        }
        out
    }
}

/// Optional media/blob delivery policy declared in an app's `AccessPolicy`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobPolicy {
    /// Capability ID required to download raw original files (`?variant=original`
    /// or unstripped image originals). Non-admin callers who can read a blob only
    /// via governed records and do not hold this capability are capped at the
    /// EXIF-stripped `view` rendition and denied `?variant=original`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_capability: Option<String>,
}

/// Effective blob download level returned by [`Store::authorize_blob_download`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobDownloadAccess {
    /// Caller cannot access this blob at all.
    Denied,
    /// Caller may read view-only renditions (`thumb`, `view`, video `poster` /
    /// inline stream) but cannot download raw originals (`?variant=original`).
    ViewOnly,
    /// Caller may download raw original bytes as well as derived variants.
    Original,
}

/// App-declared access policy attached alongside `collections`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessPolicy {
    #[serde(default)]
    pub member_default: MemberDefault,
    #[serde(default)]
    pub inheritance: Vec<InheritanceEdge>,
    #[serde(default)]
    pub capabilities: Vec<CapabilitySpec>,
    #[serde(default)]
    pub roles: BTreeMap<String, RolePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_policy: Option<BlobPolicy>,
}

fn find_ref_target_for_field(fields: &[Field], field_path: &str) -> Option<String> {
    let mut parts = field_path.split('.');
    let first = parts.next()?;
    let field = fields.iter().find(|f| f.name == first)?;
    let rest: Vec<&str> = parts.collect();
    let mut current_kind = &field.kind;
    for seg in rest {
        match current_kind {
            Kind::Object { fields } => {
                let sub = fields.iter().find(|f| f.name == seg)?;
                current_kind = &sub.kind;
            }
            _ => return None,
        }
    }
    match current_kind {
        Kind::Reference { collection } => Some(collection.clone()),
        Kind::Array { of } => match of.as_ref() {
            Kind::Reference { collection } => Some(collection.clone()),
            _ => None,
        },
        _ => None,
    }
}

impl AccessPolicy {
    pub fn is_empty(&self) -> bool {
        self.member_default == MemberDefault::Write
            && self.inheritance.is_empty()
            && self.capabilities.is_empty()
            && self.roles.is_empty()
            && self
                .blob_policy
                .as_ref()
                .is_none_or(|b| b.original_capability.is_none())
    }

    /// Validates inheritance edges (field existence, ref target match, acyclic, max depth),
    /// capability definitions, and role definitions.
    pub fn validate(&self, known_collections: &[Collection]) -> Result<()> {
        let by_name: HashMap<&str, &Collection> = known_collections
            .iter()
            .map(|c| (c.name.as_str(), c))
            .collect();

        // Validate capabilities
        let mut cap_ids = HashSet::new();
        for cap in &self.capabilities {
            if !schema::is_identifier(&cap.id) {
                return Err(Error::invalid(format!(
                    "capability id \"{}\" must be lowercase snake_case",
                    cap.id
                )));
            }
            if !cap_ids.insert(cap.id.as_str()) {
                return Err(Error::invalid(format!(
                    "capability \"{}\" is declared more than once",
                    cap.id
                )));
            }
            let dn = cap.display_name.trim();
            if dn.is_empty() || dn.chars().count() > 80 {
                return Err(Error::invalid(format!(
                    "capability \"{}\" display_name must be 1-80 characters",
                    cap.id
                )));
            }
            if cap.description.chars().count() > 240 {
                return Err(Error::invalid(format!(
                    "capability \"{}\" description must be at most 240 characters",
                    cap.id
                )));
            }
        }

        // Validate inheritance edges
        let mut seen_edges = HashSet::new();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.inheritance {
            if edge.collection == edge.target {
                return Err(Error::invalid(format!(
                    "inheritance edge on \"{}\" cannot reference itself",
                    edge.collection
                )));
            }
            if !seen_edges.insert((
                edge.collection.as_str(),
                edge.via_field.as_str(),
                edge.target.as_str(),
            )) {
                return Err(Error::invalid(format!(
                    "duplicate inheritance edge {}.{} -> {}",
                    edge.collection, edge.via_field, edge.target
                )));
            }
            if let Some(coll) = by_name.get(edge.collection.as_str()) {
                let ref_target = find_ref_target_for_field(&coll.fields, &edge.via_field);
                if ref_target.as_deref() != Some(edge.target.as_str()) {
                    return Err(Error::invalid(format!(
                        "inheritance edge {}.{} must point to a reference field targeting \"{}\"",
                        edge.collection, edge.via_field, edge.target
                    )));
                }
            } else if !schema::is_valid_collection_ref(&edge.collection) {
                return Err(Error::invalid(format!(
                    "inheritance collection \"{}\" is not valid",
                    edge.collection
                )));
            }
            if !schema::is_valid_collection_ref(&edge.target) {
                return Err(Error::invalid(format!(
                    "inheritance target \"{}\" is not valid",
                    edge.target
                )));
            }
            adj.entry(edge.collection.as_str())
                .or_default()
                .push(edge.target.as_str());
        }

        // Cycle & max-depth check
        fn dfs<'a>(
            node: &'a str,
            adj: &HashMap<&'a str, Vec<&'a str>>,
            stack: &mut Vec<&'a str>,
        ) -> Result<()> {
            if stack.len() > MAX_INHERITANCE_DEPTH {
                return Err(Error::invalid(format!(
                    "inheritance chain exceeds maximum depth of {MAX_INHERITANCE_DEPTH}"
                )));
            }
            if let Some(neighbors) = adj.get(node) {
                for &next in neighbors {
                    if stack.contains(&next) {
                        return Err(Error::invalid(format!(
                            "inheritance cycle detected involving \"{next}\""
                        )));
                    }
                    stack.push(next);
                    dfs(next, adj, stack)?;
                    stack.pop();
                }
            }
            Ok(())
        }
        for &start in adj.keys() {
            let mut stack = vec![start];
            dfs(start, &adj, &mut stack)?;
        }

        // Validate roles
        for (role_name, role) in &self.roles {
            if !schema::is_identifier(role_name) {
                return Err(Error::invalid(format!(
                    "access role \"{role_name}\" must be lowercase snake_case"
                )));
            }
            if role_name == ROLE_APP_ACCESS {
                return Err(Error::invalid(format!(
                    "access role name \"{ROLE_APP_ACCESS}\" is reserved"
                )));
            }
            for coll in role.records.keys() {
                if coll != "*" && !schema::is_valid_collection_ref(coll) {
                    return Err(Error::invalid(format!(
                        "role \"{role_name}\" references invalid collection \"{coll}\""
                    )));
                }
            }
            for cap_id in role.default_capabilities.keys() {
                if !cap_ids.contains(cap_id.as_str()) {
                    return Err(Error::invalid(format!(
                        "role \"{role_name}\" sets unknown capability \"{cap_id}\""
                    )));
                }
            }
        }

        if let Some(bp) = &self.blob_policy {
            if let Some(cap_id) = &bp.original_capability {
                if !cap_ids.contains(cap_id.as_str()) {
                    return Err(Error::invalid(format!(
                        "blob_policy.original_capability \"{cap_id}\" is not declared in capabilities"
                    )));
                }
            }
        }

        Ok(())
    }

    /// Translates app-local collection & field names in this policy onto
    /// canonical household collection & field names using active bindings.
    pub fn translate_for_bindings(&self, bindings: &[Binding]) -> AccessPolicy {
        if bindings.is_empty() {
            return self.clone();
        }
        let by_app_coll: HashMap<&str, &Binding> = bindings
            .iter()
            .map(|b| (b.app_collection.as_str(), b))
            .collect();
        let map_coll = |c: &str| -> String {
            by_app_coll
                .get(c)
                .map(|b| b.target_collection.clone())
                .unwrap_or_else(|| c.to_string())
        };
        let map_field = |app_coll: &str, field: &str| -> String {
            if let Some(b) = by_app_coll.get(app_coll) {
                if let Some(mapped) = b.field_map.get(field) {
                    return mapped.clone();
                }
            }
            field.to_string()
        };

        let inheritance = self
            .inheritance
            .iter()
            .map(|e| InheritanceEdge {
                collection: map_coll(&e.collection),
                via_field: map_field(&e.collection, &e.via_field),
                target: map_coll(&e.target),
            })
            .collect();

        let roles = self
            .roles
            .iter()
            .map(|(rname, r)| {
                let mut records: BTreeMap<String, Vec<RecordVerb>> = BTreeMap::new();
                for (coll, verbs) in &r.records {
                    let target = if coll == "*" {
                        "*".to_string()
                    } else {
                        map_coll(coll)
                    };
                    let entry = records.entry(target).or_default();
                    for v in verbs {
                        if !entry.contains(v) {
                            entry.push(*v);
                        }
                    }
                }
                (
                    rname.clone(),
                    RolePolicy {
                        display_name: r.display_name.clone(),
                        records,
                        blobs: r.blobs,
                        default_capabilities: r.default_capabilities.clone(),
                    },
                )
            })
            .collect();

        AccessPolicy {
            member_default: self.member_default,
            inheritance,
            capabilities: self.capabilities.clone(),
            roles,
            blob_policy: self.blob_policy.clone(),
        }
    }

    /// Classifies a change between an old and new `AccessPolicy` for two-tier
    /// schema evolution (`Unchanged` / `Additive` / `Breaking`).
    pub fn classify_diff(
        old: Option<&AccessPolicy>,
        new: Option<&AccessPolicy>,
    ) -> (EvolutionTier, Vec<SchemaChange>) {
        if old == new {
            return (EvolutionTier::Unchanged, Vec::new());
        }
        let mut changes = Vec::new();
        let mut breaking = false;

        let empty = AccessPolicy::default();
        let o = old.unwrap_or(&empty);
        let n = new.unwrap_or(&empty);

        if o.member_default != n.member_default {
            let wider = n.member_default.rank() > o.member_default.rank();
            if wider {
                breaking = true;
            }
            changes.push(SchemaChange {
                collection: "_access".into(),
                field: Some("member_default".into()),
                kind: if wider {
                    "access_widened".into()
                } else {
                    "access_tightened".into()
                },
                tier: if wider {
                    EvolutionTier::Breaking
                } else {
                    EvolutionTier::Additive
                },
                summary: format!(
                    "member_default changed from {} to {}",
                    o.member_default.as_str(),
                    n.member_default.as_str()
                ),
            });
        }

        if o.inheritance != n.inheritance {
            breaking = true;
            changes.push(SchemaChange {
                collection: "_access".into(),
                field: Some("inheritance".into()),
                kind: "access_inheritance_changed".into(),
                tier: EvolutionTier::Breaking,
                summary: "access inheritance graph changed".into(),
            });
        }

        let old_caps: HashMap<&str, &CapabilitySpec> =
            o.capabilities.iter().map(|c| (c.id.as_str(), c)).collect();
        for cap in &n.capabilities {
            match old_caps.get(cap.id.as_str()) {
                None => {
                    let is_breaking = cap.default;
                    if is_breaking {
                        breaking = true;
                    }
                    changes.push(SchemaChange {
                        collection: "_access".into(),
                        field: Some(cap.id.clone()),
                        kind: "capability_added".into(),
                        tier: if is_breaking {
                            EvolutionTier::Breaking
                        } else {
                            EvolutionTier::Additive
                        },
                        summary: format!(
                            "added capability \"{}\" (default: {})",
                            cap.id, cap.default
                        ),
                    });
                }
                Some(prev) if prev.default != cap.default => {
                    let wider = cap.default && !prev.default;
                    if wider {
                        breaking = true;
                    }
                    changes.push(SchemaChange {
                        collection: "_access".into(),
                        field: Some(cap.id.clone()),
                        kind: "capability_default_changed".into(),
                        tier: if wider {
                            EvolutionTier::Breaking
                        } else {
                            EvolutionTier::Additive
                        },
                        summary: format!(
                            "capability \"{}\" default changed from {} to {}",
                            cap.id, prev.default, cap.default
                        ),
                    });
                }
                _ => {}
            }
        }

        for (rname, new_role) in &n.roles {
            match o.roles.get(rname) {
                None => {
                    changes.push(SchemaChange {
                        collection: "_access".into(),
                        field: Some(rname.clone()),
                        kind: "access_role_added".into(),
                        tier: EvolutionTier::Additive,
                        summary: format!("added access role \"{rname}\""),
                    });
                }
                Some(old_role) if old_role != new_role => {
                    let blobs_wider = !new_role.blobs.is_subset_of(old_role.blobs);
                    let mut verbs_wider = false;
                    for (coll, new_verbs) in &new_role.records {
                        let new_set: BTreeSet<_> = new_verbs.iter().copied().collect();
                        let old_set = old_role.verbs_for(coll);
                        if !verb_set_subset(&new_set, &old_set) {
                            verbs_wider = true;
                        }
                    }
                    let caps_wider = new_role.default_capabilities.iter().any(|(k, &v)| {
                        v && !old_role.default_capabilities.get(k).copied().unwrap_or(false)
                    });
                    let is_breaking = blobs_wider || verbs_wider || caps_wider;
                    if is_breaking {
                        breaking = true;
                    }
                    changes.push(SchemaChange {
                        collection: "_access".into(),
                        field: Some(rname.clone()),
                        kind: if is_breaking {
                            "access_role_widened".into()
                        } else {
                            "access_role_updated".into()
                        },
                        tier: if is_breaking {
                            EvolutionTier::Breaking
                        } else {
                            EvolutionTier::Additive
                        },
                        summary: format!("updated access role \"{rname}\""),
                    });
                }
                _ => {}
            }
        }
        for rname in o.roles.keys() {
            if !n.roles.contains_key(rname) {
                breaking = true;
                changes.push(SchemaChange {
                    collection: "_access".into(),
                    field: Some(rname.clone()),
                    kind: "access_role_removed".into(),
                    tier: EvolutionTier::Breaking,
                    summary: format!("removed access role \"{rname}\""),
                });
            }
        }

        let old_orig_cap = o
            .blob_policy
            .as_ref()
            .and_then(|b| b.original_capability.as_deref());
        let new_orig_cap = n
            .blob_policy
            .as_ref()
            .and_then(|b| b.original_capability.as_deref());
        if old_orig_cap != new_orig_cap {
            let is_tightening = old_orig_cap.is_none() && new_orig_cap.is_some();
            if !is_tightening {
                breaking = true;
            }
            changes.push(SchemaChange {
                collection: "_access".into(),
                field: Some("blob_policy.original_capability".into()),
                kind: if is_tightening {
                    "access_tightened".into()
                } else {
                    "access_widened".into()
                },
                tier: if is_tightening {
                    EvolutionTier::Additive
                } else {
                    EvolutionTier::Breaking
                },
                summary: format!(
                    "blob_policy.original_capability changed from {} to {}",
                    old_orig_cap.unwrap_or("none"),
                    new_orig_cap.unwrap_or("none")
                ),
            });
        }

        let tier = if changes.is_empty() {
            EvolutionTier::Unchanged
        } else if breaking {
            EvolutionTier::Breaking
        } else {
            EvolutionTier::Additive
        };
        (tier, changes)
    }
}

/// Built-in fallback role policies when a grant has no app policy or uses a
/// standard role (`app_access`, `read`, `write`).
pub fn builtin_role_policy(role: &str, collection_hint: Option<&str>) -> Option<RolePolicy> {
    match role {
        ROLE_APP_ACCESS => Some(RolePolicy {
            display_name: "App access".into(),
            records: BTreeMap::new(),
            blobs: BlobMode::None,
            default_capabilities: BTreeMap::new(),
        }),
        "read" | "viewer" => {
            let mut records = BTreeMap::new();
            records.insert(
                collection_hint.unwrap_or("*").to_string(),
                vec![RecordVerb::Read],
            );
            Some(RolePolicy {
                display_name: "View only".into(),
                records,
                blobs: BlobMode::ReadReferenced,
                default_capabilities: BTreeMap::new(),
            })
        }
        "write" | "editor" => {
            let mut records = BTreeMap::new();
            records.insert(
                collection_hint.unwrap_or("*").to_string(),
                vec![
                    RecordVerb::Read,
                    RecordVerb::Create,
                    RecordVerb::UpdateOwn,
                    RecordVerb::DeleteOwn,
                    RecordVerb::Extend,
                    RecordVerb::Update,
                    RecordVerb::Delete,
                ],
            );
            Some(RolePolicy {
                display_name: "Full access".into(),
                records,
                blobs: BlobMode::WriteReferenced,
                default_capabilities: BTreeMap::new(),
            })
        }
        _ => None,
    }
}

/// A family group / circle (`groups/gp...`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub path: String,
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub members: Vec<String>,
    pub create_time: String,
    pub update_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_time: Option<String>,
}

/// An access grant (`grants/gt...`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub path: String,
    pub id: String,
    pub grantee: String,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub role: String,
    #[serde(default)]
    pub capabilities: BTreeMap<String, bool>,
    pub granted_by: String,
    pub create_time: String,
    pub update_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoke_time: Option<String>,
}

impl Grant {
    pub fn is_active(&self) -> bool {
        self.revoke_time.is_none()
            && self
                .expire_time
                .as_deref()
                .is_none_or(|t| t > timefmt::now().as_str())
    }

    pub fn app_id(&self) -> Option<&str> {
        self.app
            .as_deref()
            .map(|a| a.strip_prefix("apps/").unwrap_or(a))
    }
}

/// Input for creating or upserting a grant.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewGrant {
    pub grantee: String,
    pub target: String,
    #[serde(default)]
    pub app: Option<String>,
    pub role: String,
    #[serde(default)]
    pub capabilities: BTreeMap<String, bool>,
    #[serde(default)]
    pub expire_time: Option<String>,
}

/// Input for patching an existing grant.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GrantPatch {
    pub role: Option<String>,
    /// Keys with `Some(bool)` set an explicit override; `None` clears the override (inherit).
    pub capabilities: Option<BTreeMap<String, Option<bool>>>,
    /// `Some(Some(ts))` sets expiry, `Some(None)` clears expiry, `None` leaves unchanged.
    pub expire_time: Option<Option<String>>,
}

/// Query filter for listing grants.
#[derive(Debug, Clone, Default)]
pub struct GrantFilter {
    pub grantee: Option<String>,
    pub target: Option<String>,
    pub app_id: Option<String>,
    pub include_revoked: bool,
}

/// One unrolled inheritance path used by `Store::list_with_js` for SQL-pushed visibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibilityChain {
    /// Ordered edges from the queried collection up toward the granted ancestor collection.
    pub edges: Vec<InheritanceEdge>,
    /// Granted record IDs in the final edge's `target` collection.
    pub target_ids: Vec<String>,
}

/// SQL-level row visibility filter passed in [`crate::ListParams`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VisibilityFilter {
    #[default]
    All,
    None,
    Reachable {
        direct_ids: Vec<String>,
        chains: Vec<VisibilityChain>,
    },
}

/// Effective permissions snapshot returned by `GET /v1/permissions`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EffectivePermissions {
    pub person: EffectivePerson,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub groups: Vec<GroupRef>,
    pub app_capabilities: BTreeMap<String, bool>,
    pub collections: BTreeMap<String, CollectionAccess>,
    pub blobs: BlobMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_capability: Option<String>,
    pub targets: BTreeMap<String, TargetAccess>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EffectivePerson {
    pub path: String,
    pub display_name: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupRef {
    pub path: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectionAccess {
    pub verbs: Vec<RecordVerb>,
    pub member_default: MemberDefault,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_blobs_allowed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetAccess {
    pub roles: Vec<String>,
    pub verbs: BTreeMap<String, Vec<RecordVerb>>,
    pub blobs: BlobMode,
    pub capabilities: BTreeMap<String, bool>,
}

// ---------------------------------------------------------------------------
// Record reference extraction & index maintenance
// ---------------------------------------------------------------------------

/// Extracts all `(field_name, to_collection, to_id)` references from `data`
/// according to `coll`'s declared `Kind::Reference` fields.
pub fn extract_record_refs(
    coll: &Collection,
    data: &Map<String, Value>,
) -> Vec<(String, String, String)> {
    fn walk(
        field_name: &str,
        kind: &Kind,
        val: &Value,
        out: &mut BTreeSet<(String, String, String)>,
    ) {
        match (kind, val) {
            (Kind::Reference { collection }, Value::String(s)) => {
                if let Some(id) = s
                    .strip_prefix(collection.as_str())
                    .and_then(|r| r.strip_prefix('/'))
                {
                    if !id.is_empty() && !id.contains('/') {
                        out.insert((field_name.to_string(), collection.clone(), id.to_string()));
                    }
                }
            }
            (Kind::Array { of }, Value::Array(items)) => {
                for item in items {
                    walk(field_name, of, item, out);
                }
            }
            (Kind::Object { fields }, Value::Object(map)) => {
                for f in fields {
                    if let Some(sub) = map.get(&f.name) {
                        let sub_name = format!("{field_name}.{}", f.name);
                        walk(&sub_name, &f.kind, sub, out);
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = BTreeSet::new();
    for field in &coll.fields {
        if let Some(val) = data.get(&field.name) {
            walk(&field.name, &field.kind, val, &mut out);
        }
    }
    out.into_iter().collect()
}

pub(crate) fn sync_record_refs_conn(
    conn: &Connection,
    coll: &Collection,
    id: &str,
    data: &Map<String, Value>,
) -> Result<()> {
    delete_record_refs_conn(conn, &coll.name, id)?;
    let refs = extract_record_refs(coll, data);
    if refs.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO record_refs (from_collection, from_id, field_name, to_collection, to_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (field_name, to_coll, to_id) in refs {
        stmt.execute(params![coll.name, id, field_name, to_coll, to_id])?;
    }
    Ok(())
}

pub(crate) fn delete_record_refs_conn(
    conn: &Connection,
    collection: &str,
    id: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM record_refs WHERE from_collection = ?1 AND from_id = ?2",
        params![collection, id],
    )?;
    Ok(())
}

pub(crate) fn delete_collection_refs_conn(conn: &Connection, collection: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM record_refs WHERE from_collection = ?1 OR to_collection = ?1",
        params![collection],
    )?;
    Ok(())
}

/// Populates `record_refs` once for databases upgraded from before `record_refs` existed.
pub(crate) fn backfill_record_refs_conn(conn: &Connection) -> Result<()> {
    let ref_count: i64 = conn.query_row("SELECT COUNT(*) FROM record_refs", [], |r| r.get(0))?;
    if ref_count > 0 {
        return Ok(());
    }
    let live_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM records WHERE delete_time IS NULL",
        [],
        |r| r.get(0),
    )?;
    if live_count == 0 {
        return Ok(());
    }
    let mut colls: HashMap<String, Collection> = HashMap::new();
    colls.insert("people".into(), schema::people_collection());
    {
        let mut stmt = conn.prepare(
            "SELECT name, type_name, id_prefix, description, fields FROM collections WHERE name != 'people'",
        )?;
        let rows = stmt.query_map([], |r| {
            let fields_raw: String = r.get(4)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                fields_raw,
            ))
        })?;
        for row in rows {
            let (name, type_name, id_prefix, description, fields_raw) = row?;
            if let Ok(fields) = serde_json::from_str(&fields_raw) {
                colls.insert(
                    name.clone(),
                    Collection {
                        name,
                        type_name,
                        id_prefix,
                        description,
                        fields,
                    },
                );
            }
        }
    }
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT collection, id, data FROM records WHERE delete_time IS NULL",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        iter.collect::<std::result::Result<_, _>>()?
    };
    for (coll_name, id, data_raw) in rows {
        let Some(coll) = colls.get(&coll_name) else {
            continue;
        };
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&data_raw) {
            sync_record_refs_conn(conn, coll, &id, &map)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Internal helpers for validation & ACL change logging
// ---------------------------------------------------------------------------

fn validate_person_path(conn: &Connection, person: &str) -> Result<String> {
    let pid = person
        .strip_prefix("people/")
        .filter(|id| ids::validate(id).is_ok())
        .ok_or_else(|| Error::invalid(format!("\"{person}\" must look like people/<id>")))?;
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM records WHERE collection = 'people' AND id = ?1 AND delete_time IS NULL",
            params![pid],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound(format!("{person} not found")));
    }
    Ok(format!("people/{pid}"))
}

fn validate_grantee_conn(conn: &Connection, grantee: &str) -> Result<String> {
    if grantee.starts_with("people/") {
        return validate_person_path(conn, grantee);
    }
    if let Some(gid) = grantee.strip_prefix("groups/") {
        ids::validate(gid)?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM groups WHERE id = ?1 AND delete_time IS NULL",
                params![gid],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(Error::NotFound(format!("groups/{gid} not found")));
        }
        return Ok(format!("groups/{gid}"));
    }
    Err(Error::invalid(format!(
        "grantee \"{grantee}\" must look like people/<id> or groups/<id>"
    )))
}

fn validate_target_conn(conn: &Connection, target: &str) -> Result<(String, Option<String>)> {
    let Some((prefix, id)) = target.split_once('/') else {
        return Err(Error::invalid(format!(
            "target \"{target}\" must look like apps/<id>, collections/<name>, or <collection>/<id>"
        )));
    };
    if id.is_empty() || id.contains('/') {
        return Err(Error::invalid(format!(
            "target \"{target}\" is not a valid resource path"
        )));
    }
    if prefix == "apps" {
        ids::validate(id)?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM apps WHERE id = ?1 AND delete_time IS NULL",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(Error::NotFound(format!("apps/{id} not found")));
        }
        return Ok((format!("apps/{id}"), Some(id.to_string())));
    }
    if prefix == "collections" {
        if id != "people" && !crate::store::collection_exists_conn(conn, id)? {
            return Err(Error::NotFound(format!("no collection named \"{id}\"")));
        }
        return Ok((format!("collections/{id}"), None));
    }
    if prefix != "people" && !crate::store::collection_exists_conn(conn, prefix)? {
        return Err(Error::NotFound(format!(
            "no collection named \"{prefix}\""
        )));
    }
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM records WHERE collection = ?1 AND id = ?2 AND delete_time IS NULL",
            params![prefix, id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound(format!("{prefix}/{id} not found")));
    }
    Ok((format!("{prefix}/{id}"), None))
}

fn group_members_conn(conn: &Connection, group_id: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT person FROM group_members WHERE group_id = ?1 ORDER BY person ASC")?;
    let rows = stmt.query_map(params![group_id], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn affected_people_for_grantee_conn(conn: &Connection, grantee: &str) -> Result<Vec<String>> {
    if grantee.starts_with("people/") {
        return Ok(vec![grantee.to_string()]);
    }
    if let Some(gid) = grantee.strip_prefix("groups/") {
        return group_members_conn(conn, gid);
    }
    Ok(Vec::new())
}

fn collections_for_app_or_target_conn(
    conn: &Connection,
    target: &str,
    app_id: Option<&str>,
) -> Result<Vec<String>> {
    let mut out = BTreeSet::new();
    if let Some((prefix, rest)) = target.split_once('/') {
        if prefix == "collections" {
            out.insert(rest.to_string());
        } else if prefix != "apps" {
            out.insert(prefix.to_string());
        }
    }
    if let Some(aid) = app_id {
        if let Some(policy) = load_app_policy_conn(conn, aid, None)? {
            let bindings = load_app_bindings_conn(conn, aid, None)?;
            let translated = policy.translate_for_bindings(&bindings);
            for e in &translated.inheritance {
                out.insert(e.collection.clone());
                out.insert(e.target.clone());
            }
            for r in translated.roles.values() {
                for c in r.records.keys() {
                    if c != "*" {
                        out.insert(c.clone());
                    }
                }
            }
        }
        let bindings = load_app_bindings_conn(conn, aid, None)?;
        for b in bindings {
            out.insert(b.target_collection);
            out.insert(b.app_collection);
        }
    }
    if out.is_empty() {
        out.insert("*".to_string());
    }
    Ok(out.into_iter().collect())
}

pub(crate) fn log_acl_change_conn(
    conn: &Connection,
    event_id: &str,
    affected_people: &[String],
    collections: &[String],
    actor: &str,
    person: Option<&str>,
) -> Result<()> {
    let now = timefmt::now();
    let snap = json!({
        "affected_people": affected_people,
        "collections": collections,
    });
    conn.execute(
        "INSERT INTO changes (collection, id, revision, op, actor, person, patch, snapshot, time)
         VALUES (?1, ?2, 1, 'acl_change', ?3, ?4, NULL, ?5, ?6)",
        params![
            ACL_CHANGE_COLLECTION,
            event_id,
            actor,
            person,
            snap.to_string(),
            now
        ],
    )?;
    Ok(())
}

fn load_app_policy_conn(
    conn: &Connection,
    app_id: &str,
    schema_version: Option<u32>,
) -> Result<Option<AccessPolicy>> {
    let raw: Option<String> = match schema_version {
        Some(ver) => conn
            .query_row(
                "SELECT policy FROM app_access_policies WHERE app_id = ?1 AND schema_version = ?2",
                params![app_id, ver],
                |r| r.get(0),
            )
            .optional()?
            .or_else(|| {
                conn.query_row(
                    "SELECT policy FROM app_access_policies WHERE app_id = ?1
                     ORDER BY schema_version DESC LIMIT 1",
                    params![app_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
            }),
        None => conn
            .query_row(
                "SELECT policy FROM app_access_policies WHERE app_id = ?1
                 ORDER BY schema_version DESC LIMIT 1",
                params![app_id],
                |r| r.get(0),
            )
            .optional()?,
    };
    match raw {
        Some(s) => Ok(Some(serde_json::from_str(&s).map_err(|e| {
            Error::Internal(format!("invalid stored access policy for apps/{app_id}: {e}"))
        })?)),
        None => Ok(None),
    }
}

fn load_app_bindings_conn(
    conn: &Connection,
    app_id: &str,
    schema_version: Option<u32>,
) -> Result<Vec<Binding>> {
    let mut stmt = conn.prepare(
        "SELECT id, app_id, app_collection, schema_version, target_collection, filter, defaults, field_map, create_time, update_time
         FROM app_collection_bindings
         WHERE app_id = ?1 AND (?2 IS NULL OR schema_version = ?2)
         ORDER BY schema_version DESC, app_collection ASC",
    )?;
    let rows = stmt.query_map(params![app_id, schema_version], |r| {
        let id: String = r.get(0)?;
        let defaults_raw: String = r.get(6)?;
        let field_map_raw: String = r.get(7)?;
        Ok(Binding {
            path: format!("bindings/{id}"),
            id,
            app_id: r.get(1)?,
            app_collection: r.get(2)?,
            schema_version: r.get::<_, u32>(3)?.max(1),
            target_collection: r.get(4)?,
            filter: r.get(5)?,
            defaults: serde_json::from_str(&defaults_raw).unwrap_or_default(),
            field_map: serde_json::from_str(&field_map_raw).unwrap_or_default(),
            create_time: r.get(8)?,
            update_time: r.get(9)?,
        })
    })?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let b = row?;
        if seen.insert(b.app_collection.clone()) {
            out.push(b);
        }
    }
    Ok(out)
}

fn row_to_grant(r: &rusqlite::Row<'_>) -> rusqlite::Result<Grant> {
    let id: String = r.get(0)?;
    let app_id: Option<String> = r.get(3)?;
    let caps_raw: String = r.get(5)?;
    Ok(Grant {
        path: format!("grants/{id}"),
        id,
        grantee: r.get(1)?,
        target: r.get(2)?,
        app: app_id.map(|a| format!("apps/{a}")),
        role: r.get(4)?,
        capabilities: serde_json::from_str(&caps_raw).unwrap_or_default(),
        granted_by: r.get(6)?,
        create_time: r.get(7)?,
        update_time: r.get(8)?,
        expire_time: r.get(9)?,
        revoke_time: r.get(10)?,
    })
}

fn validate_role_and_caps_conn(
    conn: &Connection,
    app_id: Option<&str>,
    target: &str,
    role: &str,
    caps: &BTreeMap<String, bool>,
) -> Result<()> {
    if !schema::is_identifier(role) {
        return Err(Error::invalid(format!(
            "grant role \"{role}\" must be lowercase snake_case"
        )));
    }
    let policy = match app_id {
        Some(aid) => load_app_policy_conn(conn, aid, None)?,
        None => None,
    };
    if let Some(p) = &policy {
        let role_ok = role == ROLE_APP_ACCESS
            || p.roles.contains_key(role)
            || builtin_role_policy(role, None).is_some();
        if !role_ok {
            return Err(Error::invalid(format!(
                "role \"{role}\" is not declared by apps/{}",
                app_id.unwrap_or("")
            )));
        }
        let known_caps: HashSet<&str> = p.capabilities.iter().map(|c| c.id.as_str()).collect();
        for k in caps.keys() {
            if !known_caps.contains(k.as_str()) {
                return Err(Error::invalid(format!(
                    "capability \"{k}\" is not declared by apps/{}",
                    app_id.unwrap_or("")
                )));
            }
        }
    } else {
        if role != ROLE_APP_ACCESS && builtin_role_policy(role, None).is_none() {
            return Err(Error::invalid(format!(
                "unknown built-in grant role \"{role}\" (use read, write, or app_access)"
            )));
        }
        for k in caps.keys() {
            if !schema::is_identifier(k) {
                return Err(Error::invalid(format!(
                    "capability \"{k}\" must be lowercase snake_case"
                )));
            }
        }
    }
    if target.starts_with("apps/") && role != ROLE_APP_ACCESS {
        // App-level grant may use app_access OR a valid declared/built-in role.
        let _ = target;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Store methods: AccessPolicy, MemberDefault, Groups, Grants
// ---------------------------------------------------------------------------

impl Store {
    /// Saves an app's declared `AccessPolicy` for `schema_version` inside an
    /// active SQLite transaction, initializing `member_default` on newly
    /// provisioned target collections when specified.
    pub(crate) fn save_app_access_policy_conn(
        conn: &Connection,
        app_id: &str,
        schema_version: u32,
        policy: &AccessPolicy,
    ) -> Result<()> {
        let now = timefmt::now();
        let raw = serde_json::to_string(policy)
            .map_err(|e| Error::Internal(format!("can't serialize access policy: {e}")))?;
        conn.execute(
            "INSERT INTO app_access_policies (app_id, schema_version, policy, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT (app_id, schema_version) DO UPDATE SET policy = excluded.policy, update_time = excluded.update_time",
            params![app_id, schema_version.max(1), raw, now],
        )?;
        Ok(())
    }

    /// Initializes `collections.member_default` from an app's `AccessPolicy`
    /// for newly bound collections belonging to `app_id`.
    pub(crate) fn apply_app_member_default_conn(
        conn: &Connection,
        app_id: &str,
        policy: &AccessPolicy,
    ) -> Result<()> {
        if policy.member_default == MemberDefault::Write {
            return Ok(());
        }
        let bindings = load_app_bindings_conn(conn, app_id, None)?;
        for b in bindings {
            if b.target_collection != "people" {
                conn.execute(
                    "UPDATE collections SET member_default = ?2 WHERE name = ?1",
                    params![b.target_collection, policy.member_default.as_str()],
                )?;
            }
        }
        Ok(())
    }

    pub fn app_access_policy(
        &self,
        app_id: &str,
        schema_version: Option<u32>,
    ) -> Result<Option<AccessPolicy>> {
        load_app_policy_conn(&self.conn(), app_id, schema_version)
    }

    pub fn collection_member_default(&self, collection: &str) -> Result<MemberDefault> {
        if collection == "people" {
            return Ok(MemberDefault::Read);
        }
        let conn = self.conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT member_default FROM collections WHERE name = ?1",
                params![collection],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => MemberDefault::parse(&s),
            None => Err(Error::NotFound(format!(
                "no collection named \"{collection}\""
            ))),
        }
    }

    pub fn set_collection_member_default(
        &self,
        collection: &str,
        default: MemberDefault,
        actor: &str,
        person: Option<&str>,
    ) -> Result<MemberDefault> {
        if collection == "people" {
            return Err(Error::FailedPrecondition(
                "the built-in \"people\" collection member_default cannot be changed".into(),
            ));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE collections SET member_default = ?2, update_time = ?3 WHERE name = ?1",
            params![collection, default.as_str(), timefmt::now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!(
                "no collection named \"{collection}\""
            )));
        }
        log_acl_change_conn(
            &tx,
            &format!("md_{}", ids::random(8)),
            &["*".to_string()],
            &[collection.to_string()],
            actor,
            person,
        )?;
        tx.commit()?;
        Ok(default)
    }

    // -- Groups --

    pub fn create_group(
        &self,
        id: Option<&str>,
        display_name: &str,
        description: &str,
        members: &[String],
        actor: &str,
        person: Option<&str>,
    ) -> Result<Group> {
        let name = display_name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(Error::invalid("display_name must be 1-80 characters"));
        }
        let desc = description.trim();
        if desc.chars().count() > 240 {
            return Err(Error::invalid("description must be at most 240 characters"));
        }
        let gid = match id {
            Some(raw) => {
                ids::validate(raw)?;
                raw.to_string()
            }
            None => ids::generate("gp"),
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row("SELECT 1 FROM groups WHERE id = ?1", params![gid], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!("groups/{gid} already exists")));
        }
        let mut validated = BTreeSet::new();
        for m in members {
            validated.insert(validate_person_path(&tx, m)?);
        }
        let now = timefmt::now();
        tx.execute(
            "INSERT INTO groups (id, display_name, description, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![gid, name, desc, now],
        )?;
        for m in &validated {
            tx.execute(
                "INSERT INTO group_members (group_id, person, create_time) VALUES (?1, ?2, ?3)",
                params![gid, m, now],
            )?;
        }
        if !validated.is_empty() {
            let affected: Vec<String> = validated.iter().cloned().collect();
            log_acl_change_conn(&tx, &gid, &affected, &["*".into()], actor, person)?;
        }
        tx.commit()?;
        drop(conn);
        self.group(&gid)
    }

    pub fn group(&self, id: &str) -> Result<Group> {
        let conn = self.conn();
        let row: Option<(String, String, String, String, Option<String>)> = conn
            .query_row(
                "SELECT display_name, description, create_time, update_time, delete_time
                 FROM groups WHERE id = ?1 AND delete_time IS NULL",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let (display_name, description, create_time, update_time, delete_time) =
            row.ok_or_else(|| Error::NotFound(format!("groups/{id} not found")))?;
        let members = group_members_conn(&conn, id)?;
        Ok(Group {
            path: format!("groups/{id}"),
            id: id.to_string(),
            display_name,
            description,
            members,
            create_time,
            update_time,
            delete_time,
        })
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, description, create_time, update_time, delete_time
             FROM groups WHERE delete_time IS NULL ORDER BY display_name ASC, id ASC",
        )?;
        let rows: Vec<(String, String, String, String, String, Option<String>)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, display_name, description, create_time, update_time, delete_time) in rows {
            let members = group_members_conn(&conn, &id)?;
            out.push(Group {
                path: format!("groups/{id}"),
                id,
                display_name,
                description,
                members,
                create_time,
                update_time,
                delete_time,
            });
        }
        Ok(out)
    }

    pub fn person_groups(&self, person: &str) -> Result<Vec<Group>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT g.id, g.display_name, g.description, g.create_time, g.update_time, g.delete_time
             FROM groups g
             JOIN group_members gm ON gm.group_id = g.id
             WHERE gm.person = ?1 AND g.delete_time IS NULL
             ORDER BY g.display_name ASC, g.id ASC",
        )?;
        let rows: Vec<(String, String, String, String, String, Option<String>)> = stmt
            .query_map(params![person], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, display_name, description, create_time, update_time, delete_time) in rows {
            let members = group_members_conn(&conn, &id)?;
            out.push(Group {
                path: format!("groups/{id}"),
                id,
                display_name,
                description,
                members,
                create_time,
                update_time,
                delete_time,
            });
        }
        Ok(out)
    }

    pub fn update_group(
        &self,
        id: &str,
        display_name: Option<&str>,
        description: Option<&str>,
        members: Option<&[String]>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Group> {
        let current = self.group(id)?;
        let next_name = match display_name {
            Some(n) => {
                let t = n.trim();
                if t.is_empty() || t.chars().count() > 80 {
                    return Err(Error::invalid("display_name must be 1-80 characters"));
                }
                t.to_string()
            }
            None => current.display_name.clone(),
        };
        let next_desc = match description {
            Some(d) => {
                let t = d.trim();
                if t.chars().count() > 240 {
                    return Err(Error::invalid("description must be at most 240 characters"));
                }
                t.to_string()
            }
            None => current.description.clone(),
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = timefmt::now();
        tx.execute(
            "UPDATE groups SET display_name = ?2, description = ?3, update_time = ?4 WHERE id = ?1",
            params![id, next_name, next_desc, now],
        )?;
        if let Some(next_members) = members {
            let mut validated = BTreeSet::new();
            for m in next_members {
                validated.insert(validate_person_path(&tx, m)?);
            }
            let old_set: BTreeSet<String> = current.members.iter().cloned().collect();
            let changed: Vec<String> = old_set
                .symmetric_difference(&validated)
                .cloned()
                .collect();
            tx.execute("DELETE FROM group_members WHERE group_id = ?1", params![id])?;
            for m in &validated {
                tx.execute(
                    "INSERT INTO group_members (group_id, person, create_time) VALUES (?1, ?2, ?3)",
                    params![id, m, now],
                )?;
            }
            if !changed.is_empty() {
                log_acl_change_conn(&tx, id, &changed, &["*".into()], actor, person)?;
            }
        }
        tx.commit()?;
        drop(conn);
        self.group(id)
    }

    pub fn add_group_member(
        &self,
        group_id: &str,
        person_path: &str,
        actor: &str,
        actor_person: Option<&str>,
    ) -> Result<Group> {
        self.group(group_id)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let normalized = validate_person_path(&tx, person_path)?;
        let now = timefmt::now();
        let n = tx.execute(
            "INSERT OR IGNORE INTO group_members (group_id, person, create_time) VALUES (?1, ?2, ?3)",
            params![group_id, normalized, now],
        )?;
        if n > 0 {
            tx.execute(
                "UPDATE groups SET update_time = ?2 WHERE id = ?1",
                params![group_id, now],
            )?;
            log_acl_change_conn(
                &tx,
                group_id,
                std::slice::from_ref(&normalized),
                &["*".into()],
                actor,
                actor_person,
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.group(group_id)
    }

    pub fn remove_group_member(
        &self,
        group_id: &str,
        person_path: &str,
        actor: &str,
        actor_person: Option<&str>,
    ) -> Result<Group> {
        self.group(group_id)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = timefmt::now();
        let n = tx.execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND person = ?2",
            params![group_id, person_path],
        )?;
        if n > 0 {
            tx.execute(
                "UPDATE groups SET update_time = ?2 WHERE id = ?1",
                params![group_id, now],
            )?;
            log_acl_change_conn(
                &tx,
                group_id,
                &[person_path.to_string()],
                &["*".into()],
                actor,
                actor_person,
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.group(group_id)
    }

    pub fn delete_group(
        &self,
        id: &str,
        actor: &str,
        actor_person: Option<&str>,
    ) -> Result<()> {
        let g = self.group(id)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = timefmt::now();
        tx.execute(
            "UPDATE groups SET delete_time = ?2, update_time = ?2 WHERE id = ?1 AND delete_time IS NULL",
            params![id, now],
        )?;
        tx.execute(
            "UPDATE grants SET revoke_time = ?2, update_time = ?2
             WHERE grantee = ?1 AND revoke_time IS NULL",
            params![format!("groups/{id}"), now],
        )?;
        tx.execute("DELETE FROM group_members WHERE group_id = ?1", params![id])?;
        if !g.members.is_empty() {
            log_acl_change_conn(&tx, id, &g.members, &["*".into()], actor, actor_person)?;
        }
        tx.commit()?;
        Ok(())
    }

    // -- Grants --

    pub fn create_grant(
        &self,
        input: NewGrant,
        granted_by: &str,
        actor: &str,
    ) -> Result<Grant> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let grant = create_or_upsert_grant_conn(&tx, input, granted_by, actor, false)?;
        tx.commit()?;
        Ok(grant)
    }

    pub fn upsert_grant(
        &self,
        input: NewGrant,
        granted_by: &str,
        actor: &str,
    ) -> Result<Grant> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let grant = create_or_upsert_grant_conn(&tx, input, granted_by, actor, true)?;
        tx.commit()?;
        Ok(grant)
    }

    pub fn grant(&self, id: &str) -> Result<Grant> {
        self.conn()
            .query_row(
                "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                        create_time, update_time, expire_time, revoke_time
                 FROM grants WHERE id = ?1",
                params![id],
                row_to_grant,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("grants/{id} not found")))
    }

    pub fn grants(&self, filter: &GrantFilter) -> Result<Vec<Grant>> {
        let conn = self.conn();
        let app_id = filter
            .app_id
            .as_deref()
            .map(|a| a.strip_prefix("apps/").unwrap_or(a));
        let mut stmt = conn.prepare(
            "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                    create_time, update_time, expire_time, revoke_time
             FROM grants
             WHERE (?1 IS NULL OR grantee = ?1)
               AND (?2 IS NULL OR target = ?2)
               AND (?3 IS NULL OR app_id = ?3)
               AND (?4 != 0 OR revoke_time IS NULL)
             ORDER BY create_time DESC, id ASC",
        )?;
        let rows = stmt.query_map(
            params![
                filter.grantee.as_deref(),
                filter.target.as_deref(),
                app_id,
                filter.include_revoked as i64
            ],
            row_to_grant,
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn update_grant(
        &self,
        id: &str,
        patch: GrantPatch,
        actor: &str,
        actor_person: Option<&str>,
    ) -> Result<Grant> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = tx
            .query_row(
                "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                        create_time, update_time, expire_time, revoke_time
                 FROM grants WHERE id = ?1",
                params![id],
                row_to_grant,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("grants/{id} not found")))?;
        if current.revoke_time.is_some() {
            return Err(Error::FailedPrecondition(format!(
                "grants/{id} has been revoked"
            )));
        }
        let next_role = patch.role.unwrap_or_else(|| current.role.clone());
        let mut next_caps = current.capabilities.clone();
        if let Some(cap_patch) = patch.capabilities {
            for (k, v) in cap_patch {
                match v {
                    Some(b) => {
                        next_caps.insert(k, b);
                    }
                    None => {
                        next_caps.remove(&k);
                    }
                }
            }
        }
        let next_expire = match patch.expire_time {
            None => current.expire_time.clone(),
            Some(None) => None,
            Some(Some(ts)) => Some(timefmt::normalize(&ts)?),
        };
        let app_id = current.app_id().map(str::to_string);
        validate_role_and_caps_conn(&tx, app_id.as_deref(), &current.target, &next_role, &next_caps)?;
        let now = timefmt::now();
        let caps_json = serde_json::to_string(&next_caps).expect("json");
        tx.execute(
            "UPDATE grants SET role = ?2, capabilities = ?3, expire_time = ?4, update_time = ?5
             WHERE id = ?1",
            params![id, next_role, caps_json, next_expire, now],
        )?;
        let affected = affected_people_for_grantee_conn(&tx, &current.grantee)?;
        let colls = collections_for_app_or_target_conn(&tx, &current.target, app_id.as_deref())?;
        log_acl_change_conn(&tx, id, &affected, &colls, actor, actor_person)?;
        tx.commit()?;
        drop(conn);
        self.grant(id)
    }

    pub fn revoke_grant(
        &self,
        id: &str,
        actor: &str,
        actor_person: Option<&str>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = tx
            .query_row(
                "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                        create_time, update_time, expire_time, revoke_time
                 FROM grants WHERE id = ?1",
                params![id],
                row_to_grant,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("grants/{id} not found")))?;
        if current.revoke_time.is_some() {
            return Err(Error::NotFound(format!(
                "grants/{id} not found or already revoked"
            )));
        }
        let now = timefmt::now();
        tx.execute(
            "UPDATE grants SET revoke_time = ?2, update_time = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        let affected = affected_people_for_grantee_conn(&tx, &current.grantee)?;
        let colls = collections_for_app_or_target_conn(&tx, &current.target, current.app_id())?;
        log_acl_change_conn(&tx, id, &affected, &colls, actor, actor_person)?;
        tx.commit()?;
        Ok(())
    }
}

pub(crate) fn create_or_upsert_grant_conn(
    tx: &Connection,
    input: NewGrant,
    granted_by: &str,
    actor: &str,
    upsert: bool,
) -> Result<Grant> {
    let grantee = validate_grantee_conn(tx, &input.grantee)?;
    let (target, target_app_id) = validate_target_conn(tx, &input.target)?;
    let app_id = match (input.app.as_deref(), target_app_id) {
        (Some(raw), Some(ta)) => {
            let stripped = raw.strip_prefix("apps/").unwrap_or(raw);
            if stripped != ta {
                return Err(Error::invalid(format!(
                    "grant app \"apps/{stripped}\" does not match target \"{target}\""
                )));
            }
            Some(ta)
        }
        (Some(raw), None) => {
            let stripped = raw.strip_prefix("apps/").unwrap_or(raw);
            ids::validate(stripped)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM apps WHERE id = ?1 AND delete_time IS NULL",
                    params![stripped],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("apps/{stripped} not found")));
            }
            Some(stripped.to_string())
        }
        (None, Some(ta)) => Some(ta),
        (None, None) => None,
    };
    validate_role_and_caps_conn(tx, app_id.as_deref(), &target, &input.role, &input.capabilities)?;
    let expire_time = input
        .expire_time
        .as_deref()
        .map(timefmt::normalize)
        .transpose()?;
    let now = timefmt::now();
    let caps_json = serde_json::to_string(&input.capabilities).expect("json");

    let existing_id: Option<String> = tx
        .query_row(
            "SELECT id FROM grants
             WHERE grantee = ?1 AND target = ?2 AND COALESCE(app_id, '') = COALESCE(?3, '')
               AND revoke_time IS NULL",
            params![grantee, target, app_id.as_deref()],
            |r| r.get(0),
        )
        .optional()?;

    let id = match existing_id {
        Some(eid) if upsert => {
            tx.execute(
                "UPDATE grants SET role = ?2, capabilities = ?3, expire_time = ?4, update_time = ?5, granted_by = ?6
                 WHERE id = ?1",
                params![eid, input.role, caps_json, expire_time, now, granted_by],
            )?;
            eid
        }
        Some(_) => {
            return Err(Error::AlreadyExists(format!(
                "an active grant for {grantee} on {target} already exists; update it instead"
            )));
        }
        None => {
            let id = ids::generate("gt");
            tx.execute(
                "INSERT INTO grants (id, grantee, target, app_id, role, capabilities, granted_by, create_time, update_time, expire_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
                params![
                    id,
                    grantee,
                    target,
                    app_id.as_deref(),
                    input.role,
                    caps_json,
                    granted_by,
                    now,
                    expire_time
                ],
            )?;
            id
        }
    };

    let affected = affected_people_for_grantee_conn(tx, &grantee)?;
    let colls = collections_for_app_or_target_conn(tx, &target, app_id.as_deref())?;
    log_acl_change_conn(tx, &id, &affected, &colls, actor, Some(granted_by))?;

    tx.query_row(
        "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                create_time, update_time, expire_time, revoke_time
         FROM grants WHERE id = ?1",
        params![id],
        row_to_grant,
    )
    .map_err(Into::into)
}

// ---------------------------------------------------------------------------
// Phase 2: Access Evaluator
// ---------------------------------------------------------------------------

/// Loaded authorization context for one `(person, optional app)` call.
struct EvalContext {
    person_path: String,
    person_role: Role,
    app_id: Option<String>,
    /// Active grantee keys: `people/{pid}` + `groups/{gid}` for every group they belong to.
    grantees: HashSet<String>,
    /// Active (non-revoked, non-expired) grants applicable to this caller.
    grants: Vec<Grant>,
    /// Translated `AccessPolicy` keyed by `app_id`.
    policies: HashMap<String, AccessPolicy>,
    /// Combined inheritance edges across applicable policies (canonical household names).
    inheritance: Vec<InheritanceEdge>,
}

impl EvalContext {
    fn load(
        conn: &Connection,
        person_id: &str,
        person_role: Role,
        app_id: Option<&str>,
        schema_version: Option<u32>,
    ) -> Result<Self> {
        let person_path = format!("people/{person_id}");
        let mut grantees = HashSet::new();
        grantees.insert(person_path.clone());
        {
            let mut stmt = conn.prepare(
                "SELECT gm.group_id FROM group_members gm
                 JOIN groups g ON g.id = gm.group_id AND g.delete_time IS NULL
                 WHERE gm.person = ?1",
            )?;
            let rows = stmt.query_map(params![person_path], |r| r.get::<_, String>(0))?;
            for row in rows {
                grantees.insert(format!("groups/{}", row?));
            }
        }

        let now = timefmt::now();
        let all_active: Vec<Grant> = {
            let mut stmt = conn.prepare(
                "SELECT id, grantee, target, app_id, role, capabilities, granted_by,
                        create_time, update_time, expire_time, revoke_time
                 FROM grants
                 WHERE revoke_time IS NULL AND (expire_time IS NULL OR expire_time > ?1)",
            )?;
            let rows = stmt.query_map(params![now], row_to_grant)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let grants: Vec<Grant> = all_active
            .into_iter()
            .filter(|g| {
                if !grantees.contains(&g.grantee) {
                    return false;
                }
                match app_id {
                    // When calling via an app, accept grants scoped to this app or unscoped household grants.
                    Some(aid) => g.app_id().is_none() || g.app_id() == Some(aid),
                    None => true,
                }
            })
            .collect();

        let mut policy_app_ids: BTreeSet<String> = BTreeSet::new();
        if let Some(aid) = app_id {
            policy_app_ids.insert(aid.to_string());
        }
        for g in &grants {
            if let Some(aid) = g.app_id() {
                policy_app_ids.insert(aid.to_string());
            }
        }
        // When calling directly as a person (no app), also inspect installed app policies
        // so inheritance edges work cleanly even outside an app context.
        if app_id.is_none() {
            let mut stmt = conn.prepare("SELECT DISTINCT app_id FROM app_access_policies")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                policy_app_ids.insert(row?);
            }
        }

        let mut policies = HashMap::new();
        let mut edge_set = HashSet::new();
        let mut inheritance = Vec::new();
        for aid in policy_app_ids {
            let ver = if Some(aid.as_str()) == app_id {
                schema_version
            } else {
                None
            };
            if let Some(raw_policy) = load_app_policy_conn(conn, &aid, ver)? {
                let bindings = load_app_bindings_conn(conn, &aid, ver)?;
                let translated = raw_policy.translate_for_bindings(&bindings);
                for edge in &translated.inheritance {
                    let key = (
                        edge.collection.clone(),
                        edge.via_field.clone(),
                        edge.target.clone(),
                    );
                    if edge_set.insert(key) {
                        inheritance.push(edge.clone());
                    }
                }
                policies.insert(aid, translated);
            }
        }

        Ok(Self {
            person_path,
            person_role,
            app_id: app_id.map(str::to_string),
            grantees,
            grants,
            policies,
            inheritance,
        })
    }

    fn resolve_grant_role(&self, grant: &Grant, collection_hint: Option<&str>) -> Option<RolePolicy> {
        if let Some(aid) = grant.app_id() {
            if let Some(policy) = self.policies.get(aid) {
                if let Some(rp) = policy.roles.get(&grant.role) {
                    return Some(rp.clone());
                }
            }
        }
        let hint = collection_hint.or_else(|| {
            let (p, rest) = grant.target.split_once('/')?;
            if p == "collections" {
                Some(rest)
            } else if p == "apps" {
                None
            } else {
                Some(p)
            }
        });
        builtin_role_policy(&grant.role, hint)
    }

    /// Walks up `record_refs` from `(start_coll, start_id)` along `self.inheritance`
    /// up to `MAX_INHERITANCE_DEPTH` hops, returning all reachable `(collection, id)`
    /// container paths including `(start_coll, start_id)` itself.
    fn ancestors_from_db(
        &self,
        conn: &Connection,
        start_coll: &str,
        start_id: &str,
    ) -> Result<BTreeSet<(String, String)>> {
        let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
        let mut queue: VecDeque<(String, String, usize)> = VecDeque::new();
        visited.insert((start_coll.to_string(), start_id.to_string()));
        queue.push_back((start_coll.to_string(), start_id.to_string(), 0));

        while let Some((coll, id, depth)) = queue.pop_front() {
            if depth >= MAX_INHERITANCE_DEPTH {
                continue;
            }
            let matching_edges: Vec<&InheritanceEdge> = self
                .inheritance
                .iter()
                .filter(|e| e.collection == coll)
                .collect();
            if matching_edges.is_empty() {
                continue;
            }
            let mut stmt = conn.prepare(
                "SELECT field_name, to_collection, to_id FROM record_refs
                 WHERE from_collection = ?1 AND from_id = ?2",
            )?;
            let rows: Vec<(String, String, String)> = stmt
                .query_map(params![coll, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<std::result::Result<_, _>>()?;
            for (field, to_coll, to_id) in rows {
                if matching_edges
                    .iter()
                    .any(|e| e.via_field == field && e.target == to_coll)
                    && visited.insert((to_coll.clone(), to_id.clone()))
                {
                    queue.push_back((to_coll, to_id, depth + 1));
                }
            }
        }
        Ok(visited)
    }

    /// Walks up ancestors starting from an in-memory record's extracted refs
    /// (used for `POST` creation checks and historical `/v1/changes` snapshots).
    fn ancestors_from_refs(
        &self,
        conn: &Connection,
        start_coll: &str,
        start_id: Option<&str>,
        direct_refs: &[(String, String, String)],
    ) -> Result<BTreeSet<(String, String)>> {
        let mut out: BTreeSet<(String, String)> = BTreeSet::new();
        if let Some(id) = start_id {
            out.insert((start_coll.to_string(), id.to_string()));
        }
        let matching_edges: Vec<&InheritanceEdge> = self
            .inheritance
            .iter()
            .filter(|e| e.collection == start_coll)
            .collect();
        for (field, to_coll, to_id) in direct_refs {
            if matching_edges
                .iter()
                .any(|e| e.via_field == *field && e.target == *to_coll)
            {
                let higher = self.ancestors_from_db(conn, to_coll, to_id)?;
                out.extend(higher);
            }
        }
        Ok(out)
    }

    fn member_baseline_verbs(&self, conn: &Connection, target_collection: &str) -> Result<BTreeSet<RecordVerb>> {
        let mut out = BTreeSet::new();
        if self.person_role == Role::Admin {
            out.extend([
                RecordVerb::Read,
                RecordVerb::Create,
                RecordVerb::UpdateOwn,
                RecordVerb::DeleteOwn,
                RecordVerb::Extend,
                RecordVerb::Update,
                RecordVerb::Delete,
                RecordVerb::Share,
            ]);
            return Ok(out);
        }
        if self.person_role != Role::Member {
            return Ok(out);
        }
        if target_collection == "people" {
            out.insert(RecordVerb::Read);
            return Ok(out);
        }
        let md: Option<String> = conn
            .query_row(
                "SELECT member_default FROM collections WHERE name = ?1",
                params![target_collection],
                |r| r.get(0),
            )
            .optional()?;
        let default = md
            .as_deref()
            .map(MemberDefault::parse)
            .transpose()?
            .unwrap_or(MemberDefault::Write);
        match default {
            MemberDefault::Write => {
                out.extend([
                    RecordVerb::Read,
                    RecordVerb::Create,
                    RecordVerb::UpdateOwn,
                    RecordVerb::DeleteOwn,
                    RecordVerb::Extend,
                    RecordVerb::Update,
                    RecordVerb::Delete,
                ]);
            }
            MemberDefault::Read => {
                out.insert(RecordVerb::Read);
            }
            MemberDefault::None => {}
        }
        Ok(out)
    }

    /// Computes effective verbs on `target_collection` for a record whose
    /// ancestor set (including itself if present) is `ancestors`.
    fn verbs_for_ancestors(
        &self,
        conn: &Connection,
        target_collection: &str,
        ancestors: &BTreeSet<(String, String)>,
    ) -> Result<BTreeSet<RecordVerb>> {
        let mut verbs = self.member_baseline_verbs(conn, target_collection)?;
        let ancestor_paths: HashSet<String> = ancestors
            .iter()
            .map(|(c, id)| format!("{c}/{id}"))
            .collect();
        let coll_target = format!("collections/{target_collection}");
        let app_target = self.app_id.as_deref().map(|a| format!("apps/{a}"));

        for grant in &self.grants {
            let matches = ancestor_paths.contains(&grant.target)
                || grant.target == coll_target
                || app_target.as_deref() == Some(grant.target.as_str());
            if !matches {
                continue;
            }
            if let Some(rp) = self.resolve_grant_role(grant, Some(target_collection)) {
                verbs.extend(rp.verbs_for(target_collection));
            }
        }
        Ok(verbs)
    }

    /// Resolves a capability map for `(app_id, container_path)` following the
    /// exact 6-tier specificity precedence:
    ///   1. Direct person grant on container
    ///   2. Group grant(s) on container (conflict → false)
    ///   3. Direct person default on app
    ///   4. Group default(s) on app (conflict → false)
    ///   5. Effective role(s) `default_capabilities`
    ///   6. Capability schema `default`
    fn resolve_capabilities_for_target(
        &self,
        app_id: &str,
        container_path: Option<&str>,
        effective_roles: &[RolePolicy],
    ) -> BTreeMap<String, bool> {
        let mut out = BTreeMap::new();
        let Some(policy) = self.policies.get(app_id) else {
            return out;
        };
        if self.person_role == Role::Admin {
            for cap in &policy.capabilities {
                out.insert(cap.id.clone(), true);
            }
            return out;
        }
        let app_target = format!("apps/{app_id}");
        let pick_tier = |cap_id: &str, matches_tier: &dyn Fn(&Grant) -> bool| -> Option<bool> {
            let mut found: Option<bool> = None;
            for g in &self.grants {
                if !matches_tier(g) {
                    continue;
                }
                if let Some(&val) = g.capabilities.get(cap_id) {
                    found = match found {
                        None => Some(val),
                        // Fail-closed: explicit `false` overrides `true` on same-tier conflict.
                        Some(prev) => Some(prev && val),
                    };
                }
            }
            found
        };

        for cap in &policy.capabilities {
            let cid = cap.id.as_str();
            let resolved = container_path
                .and_then(|ct| {
                    pick_tier(cid, &|g| g.target == ct && g.grantee == self.person_path)
                })
                .or_else(|| {
                    container_path.and_then(|ct| {
                        pick_tier(cid, &|g| {
                            g.target == ct
                                && g.grantee.starts_with("groups/")
                                && self.grantees.contains(&g.grantee)
                        })
                    })
                })
                .or_else(|| {
                    pick_tier(cid, &|g| {
                        g.target == app_target && g.grantee == self.person_path
                    })
                })
                .or_else(|| {
                    pick_tier(cid, &|g| {
                        g.target == app_target
                            && g.grantee.starts_with("groups/")
                            && self.grantees.contains(&g.grantee)
                    })
                })
                .or_else(|| {
                    let any_role_set = effective_roles
                        .iter()
                        .any(|r| r.default_capabilities.contains_key(cid));
                    if any_role_set {
                        Some(
                            effective_roles
                                .iter()
                                .any(|r| r.default_capabilities.get(cid).copied().unwrap_or(false)),
                        )
                    } else {
                        None
                    }
                })
                .unwrap_or(cap.default);
            out.insert(cap.id.clone(), resolved);
        }
        out
    }

    /// Evaluates whether a single capability `cap_id` is granted for `app_id`
    /// on a visible record in `target_collection` with ancestor set `ancestors`.
    fn capability_granted_for_ancestors(
        &self,
        conn: &Connection,
        app_id: &str,
        target_collection: &str,
        ancestors: &BTreeSet<(String, String)>,
        cap_id: &str,
    ) -> Result<bool> {
        if self.person_role == Role::Admin {
            return Ok(true);
        }
        let ancestor_paths: HashSet<String> = ancestors
            .iter()
            .map(|(c, id)| format!("{c}/{id}"))
            .collect();
        let coll_target = format!("collections/{target_collection}");
        let app_target = format!("apps/{app_id}");

        let mut container_targets: BTreeSet<String> = BTreeSet::new();
        let mut fallback_roles: Vec<RolePolicy> = Vec::new();
        let mut explicit_override_found = false;

        for g in &self.grants {
            if let Some(ga) = g.app_id() {
                if ga != app_id {
                    continue;
                }
            }
            if g.target == app_target && g.capabilities.contains_key(cap_id) {
                explicit_override_found = true;
            }
            if ancestor_paths.contains(&g.target) {
                container_targets.insert(g.target.clone());
                if g.capabilities.contains_key(cap_id) {
                    explicit_override_found = true;
                }
            } else if g.target == coll_target || g.target == app_target {
                if let Some(rp) = self.resolve_grant_role(g, Some(target_collection)) {
                    fallback_roles.push(rp);
                }
            }
        }

        // Household members with full `write` baseline on this collection get
        // the capability by default unless an explicit grant overrides it.
        if !explicit_override_found
            && self
                .member_baseline_verbs(conn, target_collection)?
                .contains(&RecordVerb::Update)
        {
            return Ok(true);
        }

        if !container_targets.is_empty() {
            for ct in &container_targets {
                let mut roles_for_ct = fallback_roles.clone();
                for g in &self.grants {
                    if let Some(ga) = g.app_id() {
                        if ga != app_id {
                            continue;
                        }
                    }
                    if g.target == *ct {
                        if let Some(rp) = self.resolve_grant_role(g, Some(target_collection)) {
                            roles_for_ct.push(rp);
                        }
                    }
                }
                let resolved =
                    self.resolve_capabilities_for_target(app_id, Some(ct), &roles_for_ct);
                if resolved.get(cap_id).copied().unwrap_or(false) {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        let resolved = self.resolve_capabilities_for_target(app_id, None, &fallback_roles);
        Ok(resolved.get(cap_id).copied().unwrap_or(false))
    }
    fn visibility_filter(&self, conn: &Connection, target_collection: &str) -> Result<VisibilityFilter> {
        let baseline = self.member_baseline_verbs(conn, target_collection)?;
        if baseline.contains(&RecordVerb::Read) {
            return Ok(VisibilityFilter::All);
        }
        let coll_target = format!("collections/{target_collection}");
        let app_target = self.app_id.as_deref().map(|a| format!("apps/{a}"));

        let mut granted_by_coll: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for grant in &self.grants {
            let Some(rp) = self.resolve_grant_role(grant, Some(target_collection)) else {
                continue;
            };
            if !rp.verbs_for(target_collection).contains(&RecordVerb::Read) {
                continue;
            }
            if grant.target == coll_target || app_target.as_deref() == Some(grant.target.as_str()) {
                return Ok(VisibilityFilter::All);
            }
            if let Some((c, id)) = grant.target.split_once('/') {
                if c != "apps" && c != "collections" {
                    granted_by_coll
                        .entry(c.to_string())
                        .or_default()
                        .insert(id.to_string());
                }
            }
        }

        let direct_ids: Vec<String> = granted_by_coll
            .get(target_collection)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();

        // Enumerate all inheritance paths (depth 1..=MAX_INHERITANCE_DEPTH) from
        // `target_collection` to any collection present in `granted_by_coll`.
        let mut chains = Vec::new();
        fn build_chains(
            current: &str,
            edges: &[InheritanceEdge],
            granted_by_coll: &BTreeMap<String, BTreeSet<String>>,
            path: &mut Vec<InheritanceEdge>,
            visited: &mut Vec<String>,
            out: &mut Vec<VisibilityChain>,
        ) {
            if path.len() >= MAX_INHERITANCE_DEPTH {
                return;
            }
            for edge in edges {
                if edge.collection != current {
                    continue;
                }
                if visited.iter().any(|v| v == &edge.target) {
                    continue;
                }
                path.push(edge.clone());
                if let Some(ids) = granted_by_coll.get(&edge.target) {
                    if !ids.is_empty() {
                        out.push(VisibilityChain {
                            edges: path.clone(),
                            target_ids: ids.iter().cloned().collect(),
                        });
                    }
                }
                visited.push(edge.target.clone());
                build_chains(&edge.target, edges, granted_by_coll, path, visited, out);
                visited.pop();
                path.pop();
            }
        }
        let mut path = Vec::new();
        let mut visited = vec![target_collection.to_string()];
        build_chains(
            target_collection,
            &self.inheritance,
            &granted_by_coll,
            &mut path,
            &mut visited,
            &mut chains,
        );

        if direct_ids.is_empty() && chains.is_empty() {
            Ok(VisibilityFilter::None)
        } else {
            Ok(VisibilityFilter::Reachable { direct_ids, chains })
        }
    }

    fn effective_blob_mode(&self, conn: &Connection) -> Result<BlobMode> {
        if self.person_role == Role::Admin {
            return Ok(BlobMode::Write);
        }
        let mut mode = BlobMode::None;
        if self.person_role == Role::Member {
            // If every collection in the caller's app has member_default != Write,
            // fall back to referenced/grant blob access; otherwise preserve household member write.
            let any_restricted_app = self
                .app_id
                .as_deref()
                .and_then(|aid| self.policies.get(aid))
                .is_some_and(|p| p.member_default != MemberDefault::Write);
            if !any_restricted_app {
                mode = BlobMode::Write;
            } else if let Some(aid) = self.app_id.as_deref() {
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT c.member_default
                     FROM app_collection_bindings b
                     JOIN collections c ON c.name = b.target_collection
                     WHERE b.app_id = ?1",
                )?;
                let live_defaults: Vec<String> = stmt
                    .query_map(params![aid], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                if live_defaults.is_empty() {
                    if let Some(p) = self.policies.get(aid) {
                        match p.member_default {
                            MemberDefault::Write => mode = mode.union(BlobMode::WriteReferenced),
                            MemberDefault::Read => mode = mode.union(BlobMode::ReadReferenced),
                            MemberDefault::None => {}
                        }
                    }
                } else {
                    for raw in live_defaults {
                        match MemberDefault::parse(&raw)? {
                            MemberDefault::Write => mode = mode.union(BlobMode::WriteReferenced),
                            MemberDefault::Read => mode = mode.union(BlobMode::ReadReferenced),
                            MemberDefault::None => {}
                        }
                    }
                }
            }
        }
        for g in &self.grants {
            if let Some(rp) = self.resolve_grant_role(g, None) {
                mode = mode.union(rp.blobs);
            }
        }
        // Check if caller has any collection with member_default == Write when calling directly
        if self.person_role == Role::Member && self.app_id.is_none() {
            let has_write_coll: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM collections WHERE member_default = 'write')",
                [],
                |r| r.get(0),
            )?;
            if has_write_coll != 0 {
                mode = BlobMode::Write;
            }
        }
        Ok(mode)
    }
}

/// Computes the app's blob ceiling from its approved scopes.
pub fn app_blob_ceiling(scopes: &[String]) -> BlobMode {
    let mut mode = BlobMode::None;
    for s in scopes {
        let Some((coll, level)) = s.split_once(':') else {
            continue;
        };
        let next = match (coll, level) {
            ("*" | "blobs", "write") => BlobMode::Write,
            ("*" | "blobs", "read") => BlobMode::Read,
            ("blobs", "write_referenced") => BlobMode::WriteReferenced,
            ("blobs", "read_referenced") => BlobMode::ReadReferenced,
            _ => BlobMode::None,
        };
        mode = mode.union(next);
    }
    mode
}

pub fn app_allows_record_verb(scopes: &[String], app_collection: &str, verb: RecordVerb) -> bool {
    if verb == RecordVerb::Share {
        return scopes.iter().any(|s| {
            s == "grants:manage"
                || s == &format!("{app_collection}:share")
                || s == &format!("{app_collection}:write")
        });
    }
    let Some(access) = verb.required_app_access() else {
        return false;
    };
    scopes.iter().any(|s| {
        let Some((coll, level)) = s.split_once(':') else {
            return false;
        };
        let coll_ok = coll == "*" || coll == app_collection;
        let level_ok = match level {
            "write" => true,
            "extend" => access != Access::Write,
            "read" => access == Access::Read,
            _ => false,
        };
        coll_ok && level_ok
    })
}

type PrincipalIdentity<'a> = (&'a str, Role, Option<&'a str>, Option<&'a [String]>);

fn extract_principal_identity(who: &Principal) -> Option<PrincipalIdentity<'_>> {
    match who {
        Principal::Person { id, role } => Some((id.as_str(), *role, None, None)),
        Principal::App {
            id: app_id,
            scopes,
            person: Some((pid, role)),
            ..
        } => Some((pid.as_str(), *role, Some(app_id.as_str()), Some(scopes.as_slice()))),
        _ => None,
    }
}

impl Store {
    /// Checks whether `who` can perform `verb` on an existing `record` in `target_collection`.
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_record(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
        schema_version: Option<u32>,
    ) -> Result<bool> {
        if !who.can_see_owner(&record.owner) {
            return Ok(false);
        }
        // Background app token (no acting person): relies strictly on household app scopes.
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            return Ok(app_allows_record_verb(scopes, app_scope_collection, verb));
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        if let Some(scopes) = app_scopes {
            if !app_allows_record_verb(scopes, app_scope_collection, verb) {
                return Ok(false);
            }
        }
        if role == Role::Admin {
            return Ok(true);
        }
        if target_collection == "people" {
            return Ok(verb == RecordVerb::Read
                && (role == Role::Member
                    || self.is_person_visible_to_guest(who, &record.id, schema_version)?));
        }
        let deleted_refs = if record.delete_time.is_some() {
            self.collection(target_collection)
                .ok()
                .map(|c| extract_record_refs(&c, &record.data))
        } else {
            None
        };
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        let ancestors = match deleted_refs {
            Some(refs) => ctx.ancestors_from_refs(&conn, target_collection, Some(&record.id), &refs)?,
            None => ctx.ancestors_from_db(&conn, target_collection, &record.id)?,
        };
        let verbs = ctx.verbs_for_ancestors(&conn, target_collection, &ancestors)?;
        let is_creator = record.created_by.as_deref() == Some(ctx.person_path.as_str());
        Ok(verbs_allow(&verbs, verb, is_creator))
    }

    /// Checks whether `who` can create a record with `candidate_data` in `target_collection`.
    pub fn authorize_create(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        candidate_data: &Map<String, Value>,
        owner: &str,
        schema_version: Option<u32>,
    ) -> Result<bool> {
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            return Ok(app_allows_record_verb(
                scopes,
                app_scope_collection,
                RecordVerb::Create,
            ));
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        if let Some(scopes) = app_scopes {
            if !app_allows_record_verb(scopes, app_scope_collection, RecordVerb::Create) {
                return Ok(false);
            }
        }
        if role == Role::Admin {
            return Ok(true);
        }
        if target_collection == "people" {
            return Ok(false);
        }
        let coll = self.collection(target_collection)?;
        let direct_refs = extract_record_refs(&coll, candidate_data);
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        let ancestors = ctx.ancestors_from_refs(&conn, target_collection, None, &direct_refs)?;
        let verbs = ctx.verbs_for_ancestors(&conn, target_collection, &ancestors)?;
        Ok(verbs_allow(&verbs, RecordVerb::Create, true))
    }

    /// Reparenting guard: if a `PATCH` changes any inheritance `via_field` on
    /// `target_collection`, verifies that `who` holds `Create` on the new parent(s).
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_reparent(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        old_record: &Resource,
        new_data: &Map<String, Value>,
        schema_version: Option<u32>,
    ) -> Result<bool> {
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(true);
        };
        if role == Role::Admin {
            return Ok(true);
        }
        let coll = self.collection(target_collection)?;
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        let relevant_fields: HashSet<&str> = ctx
            .inheritance
            .iter()
            .filter(|e| e.collection == target_collection)
            .map(|e| e.via_field.as_str())
            .collect();
        if relevant_fields.is_empty() {
            return Ok(true);
        }
        let old_refs: BTreeSet<(String, String, String)> = extract_record_refs(&coll, &old_record.data)
            .into_iter()
            .filter(|(f, _, _)| relevant_fields.contains(f.as_str()))
            .collect();
        let new_refs: BTreeSet<(String, String, String)> = extract_record_refs(&coll, new_data)
            .into_iter()
            .filter(|(f, _, _)| relevant_fields.contains(f.as_str()))
            .collect();
        if old_refs == new_refs {
            return Ok(true);
        }
        if let Some(scopes) = app_scopes {
            if !app_allows_record_verb(scopes, app_scope_collection, RecordVerb::Update) {
                return Ok(false);
            }
        }
        // Every newly added parent reference requires `Create` on that destination container.
        for added in new_refs.difference(&old_refs) {
            let dest_ancestors = ctx.ancestors_from_db(&conn, &added.1, &added.2)?;
            let dest_verbs = ctx.verbs_for_ancestors(&conn, target_collection, &dest_ancestors)?;
            if !verbs_allow(&dest_verbs, RecordVerb::Create, true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Computes the SQL `VisibilityFilter` for `GET /v1/{collection}` listing.
    pub fn list_visibility_filter(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        schema_version: Option<u32>,
    ) -> Result<VisibilityFilter> {
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            return Ok(if app_allows_record_verb(scopes, app_scope_collection, RecordVerb::Read) {
                VisibilityFilter::All
            } else {
                VisibilityFilter::None
            });
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(VisibilityFilter::None);
        };
        if let Some(scopes) = app_scopes {
            if !app_allows_record_verb(scopes, app_scope_collection, RecordVerb::Read) {
                return Ok(VisibilityFilter::None);
            }
        }
        if role == Role::Admin {
            return Ok(VisibilityFilter::All);
        }
        if target_collection == "people" {
            if role == Role::Member {
                return Ok(VisibilityFilter::All);
            }
            let visible = self.visible_people_for_guest(who, schema_version)?;
            if visible.is_empty() {
                return Ok(VisibilityFilter::None);
            }
            return Ok(VisibilityFilter::Reachable {
                direct_ids: visible.into_iter().collect(),
                chains: Vec::new(),
            });
        }
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        ctx.visibility_filter(&conn, target_collection)
    }

    /// Checks whether a caller can read a historical/change-feed JSON snapshot.
    pub fn can_read_snapshot(
        &self,
        who: &Principal,
        target_collection: &str,
        id: &str,
        app_scope_collection: &str,
        snapshot: &Value,
        schema_version: Option<u32>,
    ) -> Result<bool> {
        let owner = snapshot
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or("household");
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            return Ok(app_allows_record_verb(
                scopes,
                app_scope_collection,
                RecordVerb::Read,
            ));
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        if let Some(scopes) = app_scopes {
            if !app_allows_record_verb(scopes, app_scope_collection, RecordVerb::Read) {
                return Ok(false);
            }
        }
        if role == Role::Admin {
            return Ok(true);
        }
        if target_collection == "people" {
            return Ok(role == Role::Member
                || self.is_person_visible_to_guest(who, id, schema_version)?);
        }
        let (ctx, baseline_read) = {
            let conn = self.conn();
            let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
            let baseline = ctx.member_baseline_verbs(&conn, target_collection)?;
            (ctx, baseline.contains(&RecordVerb::Read))
        };
        if baseline_read {
            return Ok(true);
        }
        let Ok(coll) = self.collection(target_collection) else {
            return Ok(false);
        };
        let conn = self.conn();
        let data_map = snapshot.as_object().cloned().unwrap_or_default();
        let direct_refs = extract_record_refs(&coll, &data_map);
        let ancestors = ctx.ancestors_from_refs(&conn, target_collection, Some(id), &direct_refs)?;
        let verbs = ctx.verbs_for_ancestors(&conn, target_collection, &ancestors)?;
        Ok(verbs.contains(&RecordVerb::Read))
    }

    /// True if `who` is allowed to read or write `blob` under scoped blob rules.
    pub fn authorize_blob(&self, who: &Principal, blob: &Blob, access: Access) -> Result<bool> {
        if !who.can_see_owner(&blob.owner) {
            return Ok(false);
        }
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            let ceil = app_blob_ceiling(scopes);
            return Ok(if access == Access::Read {
                ceil.allows_read_any()
            } else {
                ceil.allows_write_any()
            });
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        let app_ceil = app_scopes.map(app_blob_ceiling).unwrap_or(BlobMode::Write);
        if role == Role::Admin {
            return Ok(if access == Access::Read {
                app_ceil.allows_read_referenced()
            } else {
                app_ceil.allows_write_referenced()
            });
        }
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, None)?;
        let effective = app_ceil.intersect(ctx.effective_blob_mode(&conn)?);

        let is_creator = blob.creator == ctx.person_path;

        if access == Access::Write {
            if effective.allows_write_any() {
                return Ok(true);
            }
            if !effective.allows_write_referenced() || !is_creator {
                return Ok(false);
            }
            // Creator can delete their own blob only if no live record they cannot delete references it.
            let refs = blob_referencers_conn(&conn, &blob.id)?;
            for (coll, rec_id) in refs {
                let ancestors = ctx.ancestors_from_db(&conn, &coll, &rec_id)?;
                let verbs = ctx.verbs_for_ancestors(&conn, &coll, &ancestors)?;
                let rec_creator: Option<String> = conn
                    .query_row(
                        "SELECT created_by FROM records WHERE collection = ?1 AND id = ?2",
                        params![coll, rec_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                let owns_rec = rec_creator.as_deref() == Some(ctx.person_path.as_str());
                if !verbs_allow(&verbs, RecordVerb::Delete, owns_rec) {
                    return Ok(false);
                }
            }
            return Ok(true);
        }

        // Access::Read
        if effective.allows_read_any() {
            return Ok(true);
        }
        if !effective.allows_read_referenced() {
            return Ok(false);
        }
        if is_creator {
            return Ok(true);
        }
        let refs = blob_referencers_conn(&conn, &blob.id)?;
        for (coll, rec_id) in refs {
            let ancestors = ctx.ancestors_from_db(&conn, &coll, &rec_id)?;
            let verbs = ctx.verbs_for_ancestors(&conn, &coll, &ancestors)?;
            if verbs.contains(&RecordVerb::Read) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Resolves effective download level for `blob` (`Denied`, `ViewOnly`, or
    /// `Original`), honoring any governing `AccessPolicy.blob_policy.original_capability`.
    pub fn authorize_blob_download(
        &self,
        who: &Principal,
        blob: &Blob,
    ) -> Result<BlobDownloadAccess> {
        if !self.authorize_blob(who, blob, Access::Read)? {
            return Ok(BlobDownloadAccess::Denied);
        }
        match who {
            Principal::App { person: None, .. } | Principal::Share { .. } => {
                return Ok(BlobDownloadAccess::Original);
            }
            _ => {}
        }
        let Some((pid, role, app_id, _)) = extract_principal_identity(who) else {
            return Ok(BlobDownloadAccess::Denied);
        };
        if role == Role::Admin {
            return Ok(BlobDownloadAccess::Original);
        }
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, None)?;
        if blob.creator == ctx.person_path {
            return Ok(BlobDownloadAccess::Original);
        }

        let refs = blob_referencers_conn(&conn, &blob.id)?;

        // Case 1: Caller is acting through a specific app.
        if let Some(aid) = app_id {
            let Some(cap_id) = ctx
                .policies
                .get(aid)
                .and_then(|p| p.blob_policy.as_ref())
                .and_then(|bp| bp.original_capability.as_deref())
            else {
                return Ok(BlobDownloadAccess::Original);
            };
            let mut saw_visible_ref = false;
            for (coll, rec_id) in &refs {
                let ancestors = ctx.ancestors_from_db(&conn, coll, rec_id)?;
                let verbs = ctx.verbs_for_ancestors(&conn, coll, &ancestors)?;
                if !verbs.contains(&RecordVerb::Read) {
                    continue;
                }
                saw_visible_ref = true;
                if ctx.capability_granted_for_ancestors(&conn, aid, coll, &ancestors, cap_id)? {
                    return Ok(BlobDownloadAccess::Original);
                }
            }
            if !saw_visible_ref {
                let resolved = ctx.resolve_capabilities_for_target(aid, None, &[]);
                return Ok(if resolved.get(cap_id).copied().unwrap_or(false) {
                    BlobDownloadAccess::Original
                } else {
                    BlobDownloadAccess::ViewOnly
                });
            }
            return Ok(BlobDownloadAccess::ViewOnly);
        }

        // Case 2: Direct person session (not via an app) — enforce any governing
        // app policy bound to referencing collections so cookies cannot bypass
        // view-only delivery.
        let restricting_apps: HashMap<&str, &str> = ctx
            .policies
            .iter()
            .filter_map(|(aid, p)| {
                p.blob_policy
                    .as_ref()
                    .and_then(|bp| bp.original_capability.as_deref())
                    .map(|cap| (aid.as_str(), cap))
            })
            .collect();
        if restricting_apps.is_empty() || refs.is_empty() {
            return Ok(BlobDownloadAccess::Original);
        }

        let mut saw_visible_ref = false;
        for (coll, rec_id) in &refs {
            let ancestors = ctx.ancestors_from_db(&conn, coll, rec_id)?;
            let verbs = ctx.verbs_for_ancestors(&conn, coll, &ancestors)?;
            if !verbs.contains(&RecordVerb::Read) {
                continue;
            }
            saw_visible_ref = true;
            let mut stmt = conn.prepare(
                "SELECT DISTINCT app_id FROM app_collection_bindings WHERE target_collection = ?1",
            )?;
            let bound_apps: Vec<String> = stmt
                .query_map(params![coll], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            let governing: Vec<(&str, &str)> = bound_apps
                .iter()
                .filter_map(|aid| {
                    restricting_apps
                        .get(aid.as_str())
                        .map(|&cap| (aid.as_str(), cap))
                })
                .collect();
            if governing.is_empty() {
                return Ok(BlobDownloadAccess::Original);
            }
            for (aid, cap_id) in governing {
                if ctx.capability_granted_for_ancestors(&conn, aid, coll, &ancestors, cap_id)? {
                    return Ok(BlobDownloadAccess::Original);
                }
            }
        }
        if !saw_visible_ref {
            return Ok(BlobDownloadAccess::Original);
        }
        Ok(BlobDownloadAccess::ViewOnly)
    }

    /// True if `who` is allowed to upload a new blob (`POST /v1/blobs`).
    pub fn authorize_blob_upload(&self, who: &Principal, owner: &str) -> Result<bool> {
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        if let Principal::App {
            scopes,
            person: None,
            ..
        } = who
        {
            return Ok(app_blob_ceiling(scopes).allows_write_referenced());
        }
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        let app_ceil = app_scopes.map(app_blob_ceiling).unwrap_or(BlobMode::Write);
        if role == Role::Admin {
            return Ok(app_ceil.allows_write_referenced());
        }
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, None)?;
        let effective = app_ceil.intersect(ctx.effective_blob_mode(&conn)?);
        Ok(effective.allows_write_referenced())
    }

    /// Lists blobs visible to `who`, respecting record-linked blob authorization.
    pub fn visible_blobs(&self, who: &Principal, limit: i64) -> Result<Vec<Blob>> {
        let owners = who.visible_owners();
        let all = self.blobs(owners.as_deref(), limit.clamp(1, 1000))?;
        let mut out = Vec::with_capacity(all.len());
        for b in all {
            if self.authorize_blob(who, &b, Access::Read)? {
                out.push(b);
            }
        }
        Ok(out)
    }

    /// Computes the set of `people/{id}` IDs (without the `people/` prefix)
    /// visible to a `guest` caller: themselves + creators (`created_by`) and
    /// `record_refs` targets of any records they can read.
    pub fn visible_people_for_guest(
        &self,
        who: &Principal,
        schema_version: Option<u32>,
    ) -> Result<BTreeSet<String>> {
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Ok(BTreeSet::new());
        };
        let mut out = BTreeSet::new();
        out.insert(pid.to_string());
        if role != Role::Guest {
            return Ok(out);
        }
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        let mut readable_colls: BTreeSet<String> = BTreeSet::new();
        for g in &ctx.grants {
            if let Some(rp) = ctx.resolve_grant_role(g, None) {
                for (c, verbs) in &rp.records {
                    if c != "*" && verbs.contains(&RecordVerb::Read) {
                        readable_colls.insert(c.clone());
                    }
                }
            }
            if let Some((c, _)) = g.target.split_once('/') {
                if c != "apps" && c != "collections" && c != "people" {
                    readable_colls.insert(c.to_string());
                }
            }
        }
        for e in &ctx.inheritance {
            readable_colls.insert(e.collection.clone());
            readable_colls.insert(e.target.clone());
        }
        drop(conn);

        for coll in readable_colls {
            if coll == "people" || self.collection(&coll).is_err() {
                continue;
            }
            if let Some(scopes) = app_scopes {
                // Check either direct collection name or any app binding targeting `coll`.
                let allowed = app_allows_record_verb(scopes, &coll, RecordVerb::Read)
                    || app_id.is_some_and(|aid| {
                        self.bindings(Some(aid), Some(&coll))
                            .ok()
                            .is_some_and(|bs| {
                                bs.iter().any(|b| {
                                    app_allows_record_verb(scopes, &b.app_collection, RecordVerb::Read)
                                })
                            })
                    });
                if !allowed {
                    continue;
                }
            }
            let vis = {
                let conn = self.conn();
                ctx.visibility_filter(&conn, &coll)?
            };
            if vis == VisibilityFilter::None {
                continue;
            }
            let recs = self.list(
                &coll,
                &crate::ListParams {
                    max_page_size: Some(1000),
                    visibility: vis,
                    ..Default::default()
                },
            )?;
            let conn = self.conn();
            for rec in &recs.results {
                if let Some(creator) = rec
                    .created_by
                    .as_deref()
                    .and_then(|c| c.strip_prefix("people/"))
                {
                    out.insert(creator.to_string());
                }
                let mut stmt = conn.prepare(
                    "SELECT to_id FROM record_refs
                     WHERE from_collection = ?1 AND from_id = ?2 AND to_collection = 'people'",
                )?;
                let rows = stmt.query_map(params![coll, rec.id], |r| r.get::<_, String>(0))?;
                for row in rows {
                    out.insert(row?);
                }
            }
        }
        Ok(out)
    }

    fn is_person_visible_to_guest(
        &self,
        who: &Principal,
        target_person_id: &str,
        schema_version: Option<u32>,
    ) -> Result<bool> {
        Ok(self
            .visible_people_for_guest(who, schema_version)?
            .contains(target_person_id))
    }

    /// Computes the full `EffectivePermissions` snapshot for `GET /v1/permissions`.
    pub fn effective_permissions(
        &self,
        who: &Principal,
        schema_version: Option<u32>,
    ) -> Result<EffectivePermissions> {
        let Some((pid, role, app_id, app_scopes)) = extract_principal_identity(who) else {
            return Err(Error::PermissionDenied(
                "effective permissions require a signed-in person or connected app".into(),
            ));
        };
        let person_rec = self.get("people", pid)?;
        let display_name = person_rec
            .data
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or(pid)
            .to_string();
        let person_path = format!("people/{pid}");
        let groups: Vec<GroupRef> = self
            .person_groups(&person_path)?
            .into_iter()
            .map(|g| GroupRef {
                path: g.path,
                display_name: g.display_name,
            })
            .collect();

        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, role, app_id, schema_version)?;
        let app_ceil = app_scopes.map(app_blob_ceiling).unwrap_or(BlobMode::Write);
        let effective_blobs = app_ceil.intersect(ctx.effective_blob_mode(&conn)?);

        // App-level capabilities
        let app_capabilities = if let Some(aid) = app_id {
            let app_target = format!("apps/{aid}");
            let app_roles: Vec<RolePolicy> = ctx
                .grants
                .iter()
                .filter(|g| g.target == app_target)
                .filter_map(|g| ctx.resolve_grant_role(g, None))
                .collect();
            ctx.resolve_capabilities_for_target(aid, None, &app_roles)
        } else {
            BTreeMap::new()
        };

        // Collection baselines & effective verbs
        let mut collections = BTreeMap::new();
        let mut coll_names: BTreeSet<String> = BTreeSet::new();
        if let Some(aid) = app_id {
            for b in load_app_bindings_conn(&conn, aid, schema_version)? {
                coll_names.insert(b.target_collection);
            }
            if let Some(policy) = ctx.policies.get(aid) {
                for r in policy.roles.values() {
                    for c in r.records.keys() {
                        if c != "*" {
                            coll_names.insert(c.clone());
                        }
                    }
                }
            }
            if let Some(scopes) = app_scopes {
                for s in scopes {
                    if let Some((c, _)) = s.split_once(':') {
                        if !matches!(c, "*" | "blobs" | "ai" | "grants" | "groups" | "invites" | "sandboxes" | "proposals" | "schema") {
                            coll_names.insert(c.to_string());
                        }
                    }
                }
            }
        } else {
            let mut stmt = conn.prepare("SELECT name FROM collections")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                coll_names.insert(row?);
            }
        }

        let bindings_for_app = app_id
            .map(|aid| load_app_bindings_conn(&conn, aid, schema_version))
            .transpose()?
            .unwrap_or_default();

        let app_scope_name = |target_coll: &str| -> String {
            bindings_for_app
                .iter()
                .find(|b| b.target_collection == target_coll)
                .map(|b| b.app_collection.clone())
                .unwrap_or_else(|| target_coll.to_string())
        };

        let original_capability = app_id.and_then(|aid| {
            ctx.policies
                .get(aid)
                .and_then(|p| p.blob_policy.as_ref())
                .and_then(|bp| bp.original_capability.clone())
        });

        for cname in &coll_names {
            if cname == "people" {
                continue;
            }
            if !crate::store::collection_exists_conn(&conn, cname)? {
                continue;
            }
            let md: String = conn.query_row(
                "SELECT member_default FROM collections WHERE name = ?1",
                params![cname],
                |r| r.get(0),
            )?;
            let member_default = MemberDefault::parse(&md)?;
            let empty_anc = BTreeSet::new();
            let mut verbs = ctx.verbs_for_ancestors(&conn, cname, &empty_anc)?;
            let projected_name = app_scope_name(cname);
            if let Some(scopes) = app_scopes {
                verbs.retain(|v| app_allows_record_verb(scopes, &projected_name, *v));
            }
            let original_blobs_allowed = match (app_id, original_capability.as_deref()) {
                (Some(aid), Some(cap_id)) => Some(ctx.capability_granted_for_ancestors(
                    &conn,
                    aid,
                    cname,
                    &empty_anc,
                    cap_id,
                )?),
                _ => None,
            };
            collections.insert(
                projected_name,
                CollectionAccess {
                    verbs: verbs.into_iter().collect(),
                    member_default,
                    original_blobs_allowed,
                },
            );
        }

        // Per-container targets
        let mut target_paths: BTreeSet<String> = BTreeSet::new();
        for g in &ctx.grants {
            if !g.target.starts_with("apps/") && !g.target.starts_with("collections/") {
                target_paths.insert(g.target.clone());
            }
        }
        let mut targets = BTreeMap::new();
        for tpath in target_paths {
            let matching_grants: Vec<&Grant> =
                ctx.grants.iter().filter(|g| g.target == tpath).collect();
            let mut role_names = BTreeSet::new();
            let mut role_policies = Vec::new();
            let mut t_verbs: BTreeMap<String, BTreeSet<RecordVerb>> = BTreeMap::new();
            let mut t_blobs = BlobMode::None;

            for g in &matching_grants {
                role_names.insert(g.role.clone());
                if let Some(rp) = ctx.resolve_grant_role(g, None) {
                    t_blobs = t_blobs.union(rp.blobs);
                    for (c, vs) in &rp.records {
                        let projected_c = if c == "*" {
                            c.clone()
                        } else {
                            app_scope_name(c)
                        };
                        let entry = t_verbs.entry(projected_c.clone()).or_default();
                        for &v in vs {
                            if app_scopes.is_none_or(|scopes| {
                                app_allows_record_verb(scopes, &projected_c, v)
                            }) {
                                entry.insert(v);
                            }
                        }
                    }
                    role_policies.push(rp);
                }
            }
            let cap_app = app_id.or_else(|| matching_grants.iter().find_map(|g| g.app_id()));
            let capabilities = cap_app
                .map(|aid| ctx.resolve_capabilities_for_target(aid, Some(&tpath), &role_policies))
                .unwrap_or_default();
            let projected_tpath = match tpath.split_once('/') {
                Some((tc, rid)) if app_id.is_some() => format!("{}/{rid}", app_scope_name(tc)),
                _ => tpath,
            };
            targets.insert(
                projected_tpath,
                TargetAccess {
                    roles: role_names.into_iter().collect(),
                    verbs: t_verbs
                        .into_iter()
                        .map(|(k, v)| (k, v.into_iter().collect()))
                        .collect(),
                    blobs: app_ceil.intersect(t_blobs),
                    capabilities,
                },
            );
        }

        Ok(EffectivePermissions {
            person: EffectivePerson {
                path: person_path,
                display_name,
                role: match role {
                    Role::Admin => "admin".into(),
                    Role::Member => "member".into(),
                    Role::Guest => "guest".into(),
                },
            },
            app: app_id.map(|a| format!("apps/{a}")),
            groups,
            app_capabilities,
            collections,
            blobs: effective_blobs,
            original_capability,
            targets,
        })
    }

    /// Authorizes creating, updating, or revoking a grant on `target` (1a).
    ///
    /// - `Principal::Person { role: Admin }` may manage any grant.
    /// - `Principal::App` acting for a person must hold `grants:manage` or
    ///   `<collection>:share`, target must belong to that app's own bound
    ///   collections (or `apps/{app_id}`), and:
    ///   - If `acting_for` is `Admin`: allowed.
    ///   - Otherwise: `acting_for` must hold `RecordVerb::Share` on `target`,
    ///     cannot grant `apps/{app_id}` access, and cannot escalate verbs,
    ///     blob mode, or capabilities beyond their own.
    pub fn authorize_grant_management(
        &self,
        who: &Principal,
        target: &str,
        app_id_opt: Option<&str>,
        proposed_role: Option<&str>,
        proposed_caps: Option<&BTreeMap<String, bool>>,
    ) -> Result<()> {
        if who.is_admin() {
            return Ok(());
        }
        let Principal::App {
            id: app_id,
            scopes,
            person: Some((pid, role)),
            ..
        } = who
        else {
            return Err(Error::PermissionDenied(
                "only admins or authorized sharing apps can manage grants".into(),
            ));
        };
        if let Some(requested_app) = app_id_opt {
            let stripped = requested_app.strip_prefix("apps/").unwrap_or(requested_app);
            if stripped != app_id {
                return Err(Error::PermissionDenied(format!(
                    "apps/{app_id} cannot manage grants for apps/{stripped}"
                )));
            }
        }
        let conn = self.conn();
        let bindings = load_app_bindings_conn(&conn, app_id, None)?;
        let bound_targets: HashSet<String> =
            bindings.iter().map(|b| b.target_collection.clone()).collect();

        let (target_coll_opt, app_scope_coll) = if target == format!("apps/{app_id}") {
            (None, None)
        } else if let Some((prefix, rest)) = target.split_once('/') {
            let canonical_coll = if prefix == "collections" { rest } else { prefix };
            let app_coll = bindings
                .iter()
                .find(|b| b.target_collection == canonical_coll)
                .map(|b| b.app_collection.clone())
                .unwrap_or_else(|| canonical_coll.to_string());
            let owned_by_app = bound_targets.contains(canonical_coll)
                || scopes
                    .iter()
                    .any(|s| s.split_once(':').is_some_and(|(c, _)| c == app_coll));
            if !owned_by_app {
                return Err(Error::PermissionDenied(format!(
                    "apps/{app_id} cannot manage grants outside its own collections ({target})"
                )));
            }
            (Some(canonical_coll.to_string()), Some(app_coll))
        } else {
            return Err(Error::invalid(format!("invalid grant target \"{target}\"")));
        };

        let has_manage_scope = scopes.iter().any(|s| s == "grants:manage")
            || app_scope_coll
                .as_deref()
                .is_some_and(|c| scopes.iter().any(|s| s == &format!("{c}:share")));
        if !has_manage_scope {
            return Err(Error::PermissionDenied(format!(
                "apps/{app_id} needs grants:manage or <collection>:share to manage grants"
            )));
        }

        if *role == Role::Admin {
            return Ok(());
        }

        // Non-admin caller: cannot manage app-level or collection-level grants; must hold Share on target.
        let Some(target_coll) = target_coll_opt else {
            return Err(Error::PermissionDenied(
                "only admins can manage app-level access grants".into(),
            ));
        };
        if target.starts_with("collections/") {
            return Err(Error::PermissionDenied(
                "only admins can manage collection-wide grants".into(),
            ));
        }
        let target_id = target.split_once('/').map(|(_, id)| id).unwrap_or("");
        let ctx = EvalContext::load(&conn, pid, *role, Some(app_id), None)?;
        let ancestors = ctx.ancestors_from_db(&conn, &target_coll, target_id)?;
        let my_verbs = ctx.verbs_for_ancestors(&conn, &target_coll, &ancestors)?;
        if !my_verbs.contains(&RecordVerb::Share) {
            return Err(Error::PermissionDenied(format!(
                "you do not have permission to share {target}"
            )));
        }

        // No-privilege-escalation guard
        if let Some(p_role_name) = proposed_role {
            let my_grants: Vec<&Grant> = ctx
                .grants
                .iter()
                .filter(|g| {
                    g.target == target
                        || ancestors.iter().any(|(c, id)| g.target == format!("{c}/{id}"))
                })
                .collect();
            let my_role_policies: Vec<RolePolicy> = my_grants
                .iter()
                .filter_map(|g| ctx.resolve_grant_role(g, None))
                .collect();
            let my_blobs = my_role_policies
                .iter()
                .fold(BlobMode::None, |acc, rp| acc.union(rp.blobs));
            let my_caps = ctx.resolve_capabilities_for_target(app_id, Some(target), &my_role_policies);

            let proposed_policy = ctx
                .policies
                .get(app_id.as_str())
                .and_then(|p| p.roles.get(p_role_name).cloned())
                .or_else(|| builtin_role_policy(p_role_name, Some(&target_coll)));
            if let Some(prp) = proposed_policy {
                if !prp.blobs.is_subset_of(my_blobs) {
                    return Err(Error::PermissionDenied(
                        "you cannot grant broader file access than you hold".into(),
                    ));
                }
                for (c, vs) in &prp.records {
                    let want: BTreeSet<_> = vs.iter().copied().collect();
                    let mine = ctx.verbs_for_ancestors(&conn, c, &ancestors)?;
                    if !verb_set_subset(&want, &mine) {
                        return Err(Error::PermissionDenied(format!(
                            "you cannot grant broader permissions on {c} than you hold"
                        )));
                    }
                }
            }
            if let Some(pcaps) = proposed_caps {
                for (cap_id, &val) in pcaps {
                    if val && !my_caps.get(cap_id).copied().unwrap_or(false) {
                        return Err(Error::PermissionDenied(format!(
                            "you cannot grant capability \"{cap_id}\" that you do not hold"
                        )));
                    }
                }
            }
        }

        Ok(())
    }

    /// Checks whether a caller may list grants for a given filter (returns an
    /// optional forced `app_id` scope restriction when called by an app).
    pub fn authorize_grant_list(
        &self,
        who: &Principal,
        filter: &GrantFilter,
    ) -> Result<GrantFilter> {
        if who.is_admin() {
            return Ok(filter.clone());
        }
        match who {
            Principal::App {
                id: app_id,
                scopes,
                person: Some((pid, role)),
                ..
            } => {
                if let Some(req_app) = filter.app_id.as_deref() {
                    let stripped = req_app.strip_prefix("apps/").unwrap_or(req_app);
                    if stripped != app_id {
                        return Err(Error::PermissionDenied(format!(
                            "apps/{app_id} cannot list grants for apps/{stripped}"
                        )));
                    }
                }
                let has_manage = scopes.iter().any(|s| s == "grants:manage" || s.ends_with(":share"));
                if *role == Role::Admin && has_manage {
                    let mut scoped = filter.clone();
                    scoped.app_id = Some(app_id.clone());
                    return Ok(scoped);
                }
                if let Some(target) = filter.target.as_deref() {
                    if has_manage
                        && self
                            .authorize_grant_management(who, target, Some(app_id), None, None)
                            .is_ok()
                    {
                        let mut scoped = filter.clone();
                        scoped.app_id = Some(app_id.clone());
                        return Ok(scoped);
                    }
                }
                // Otherwise only allow listing own grants
                let me = format!("people/{pid}");
                if let Some(g) = filter.grantee.as_deref() {
                    if g != me {
                        return Err(Error::PermissionDenied(
                            "you can only list your own grants".into(),
                        ));
                    }
                }
                let mut scoped = filter.clone();
                scoped.grantee = Some(me);
                scoped.app_id = Some(app_id.clone());
                Ok(scoped)
            }
            Principal::Person { id: pid, .. } => {
                let me = format!("people/{pid}");
                if let Some(g) = filter.grantee.as_deref() {
                    if g != me {
                        return Err(Error::PermissionDenied(
                            "you can only list your own grants".into(),
                        ));
                    }
                }
                let mut scoped = filter.clone();
                scoped.grantee = Some(me);
                Ok(scoped)
            }
            _ => Err(Error::PermissionDenied("cannot list grants".into())),
        }
    }

    /// Checks whether `who` can read or write `groups`.
    pub fn authorize_groups(&self, who: &Principal, write: bool) -> Result<()> {
        if who.is_admin() {
            return Ok(());
        }
        match who {
            Principal::Person {
                role: Role::Member, ..
            } if !write => Ok(()),
            Principal::App {
                scopes,
                person: Some((_, role)),
                ..
            } => {
                if write {
                    if *role == Role::Admin && scopes.iter().any(|s| s == "groups:write") {
                        Ok(())
                    } else {
                        Err(Error::PermissionDenied(
                            "only admins with groups:write can modify groups".into(),
                        ))
                    }
                } else if (*role == Role::Admin || *role == Role::Member)
                    && scopes
                        .iter()
                        .any(|s| s == "groups:read" || s == "groups:write")
                {
                    Ok(())
                } else {
                    Err(Error::PermissionDenied(
                        "not allowed to list household groups".into(),
                    ))
                }
            }
            _ => Err(Error::PermissionDenied(
                "only household admins can manage groups".into(),
            )),
        }
    }

    /// Returns `true` if the acting person has at least one active grant for
    /// their current app (used to distinguish "guest with empty gallery" from
    /// "ungranted guest" on `GET /v1/{collection}`).
    pub fn has_any_app_grant(&self, who: &Principal) -> Result<bool> {
        let Some((pid, _, Some(app_id), _)) = extract_principal_identity(who) else {
            return Ok(false);
        };
        let conn = self.conn();
        let ctx = EvalContext::load(&conn, pid, Role::Guest, Some(app_id), None)?;
        Ok(!ctx.grants.is_empty())
    }

    /// Saves an app's declared `AccessPolicy` for `schema_version` directly
    /// (used by `:syncSchema` additive policy updates).
    pub fn save_app_access_policy(
        &self,
        app_id: &str,
        schema_version: u32,
        policy: &AccessPolicy,
    ) -> Result<()> {
        let conn = self.conn();
        Self::save_app_access_policy_conn(&conn, app_id, schema_version, policy)
    }

    /// Checks whether an `_access` change row in `changes` affects `who` and
    /// returns the list of affected collections (or `None` if unaffected).
    pub fn acl_change_affects(
        &self,
        who: &Principal,
        snapshot: &Value,
    ) -> Result<Option<Vec<String>>> {
        let Some((pid, _, _, _)) = extract_principal_identity(who) else {
            return Ok(None);
        };
        let me = format!("people/{pid}");
        let affected = snapshot
            .get("affected_people")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .any(|p| p == "*" || p == me)
            })
            .unwrap_or(false);
        if !affected {
            return Ok(None);
        }
        let colls: Vec<String> = snapshot
            .get("collections")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(|| vec!["*".into()]);
        Ok(Some(colls))
    }
}

fn blob_referencers_conn(conn: &Connection, blob_id: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT from_collection, from_id FROM record_refs
         WHERE to_collection = 'blobs' AND to_id = ?1",
    )?;
    let rows = stmt.query_map(params![blob_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Collection, Field, Kind};
    use serde_json::json;

    fn photo_app_collections() -> Vec<Collection> {
        let f = |name: &str, kind: Kind, required: bool| Field {
            name: name.into(),
            kind,
            required,
            description: String::new(),
        };
        vec![
            Collection {
                name: "albums".into(),
                type_name: "album".into(),
                id_prefix: "al".into(),
                description: String::new(),
                fields: vec![f("title", Kind::String, true)],
            },
            Collection {
                name: "photos".into(),
                type_name: "photo".into(),
                id_prefix: "ph".into(),
                description: String::new(),
                fields: vec![
                    f(
                        "album",
                        Kind::Reference {
                            collection: "albums".into(),
                        },
                        true,
                    ),
                    f(
                        "blob",
                        Kind::Reference {
                            collection: "blobs".into(),
                        },
                        true,
                    ),
                    f("caption", Kind::String, false),
                ],
            },
            Collection {
                name: "comments".into(),
                type_name: "comment".into(),
                id_prefix: "cm".into(),
                description: String::new(),
                fields: vec![
                    f(
                        "photo",
                        Kind::Reference {
                            collection: "photos".into(),
                        },
                        true,
                    ),
                    f("body", Kind::String, true),
                ],
            },
        ]
    }

    fn photo_access_policy() -> AccessPolicy {
        serde_json::from_value(json!({
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" },
                { "collection": "comments", "via_field": "photo", "target": "photos" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save photos", "default": false },
                { "id": "screenshot", "display_name": "Allow screenshots", "default": false }
            ],
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read"],
                        "comments": ["read"]
                    },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false, "screenshot": false }
                },
                "commenter": {
                    "display_name": "View & comment",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read"],
                        "comments": ["read", "create", "update_own", "delete_own"]
                    },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false, "screenshot": false }
                },
                "contributor": {
                    "display_name": "Add photos",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read", "create", "update_own", "delete_own"],
                        "comments": ["read", "create", "update_own", "delete_own"]
                    },
                    "blobs": "write_referenced",
                    "default_capabilities": { "save_photo": true, "screenshot": true }
                },
                "editor": {
                    "display_name": "Manage album",
                    "records": {
                        "albums": ["read", "update", "share"],
                        "photos": ["read", "create", "update", "delete"],
                        "comments": ["read", "create", "update", "delete"]
                    },
                    "blobs": "write_referenced",
                    "default_capabilities": { "save_photo": true, "screenshot": true }
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn validates_policy_and_rejects_cycles_and_bad_fields() {
        let colls = photo_app_collections();
        let policy = photo_access_policy();
        policy.validate(&colls).unwrap();

        let mut bad_field = policy.clone();
        bad_field.inheritance[0].via_field = "caption".into();
        assert!(bad_field.validate(&colls).is_err());

        let cycle: AccessPolicy = serde_json::from_value(json!({
            "inheritance": [
                { "collection": "a", "via_field": "b", "target": "b" },
                { "collection": "b", "via_field": "a", "target": "a" }
            ]
        }))
        .unwrap();
        assert!(cycle.validate(&[]).is_err());
    }

    #[test]
    fn groups_grants_inheritance_capabilities_and_blobs() {
        let store = Store::open_in_memory().unwrap();
        store.complete_setup("Ellis", "mom", "Mom").unwrap();
        store
            .create(
                "people",
                Some("grandma"),
                json!({"display_name": "Grandma", "role": "guest"}),
                "people/mom",
            )
            .unwrap();
        store
            .create(
                "people",
                Some("grandpa"),
                json!({"display_name": "Grandpa", "role": "guest"}),
                "people/mom",
            )
            .unwrap();
        store
            .create(
                "people",
                Some("kid"),
                json!({"display_name": "Kid", "role": "member"}),
                "people/mom",
            )
            .unwrap();

        let colls = photo_app_collections();
        store.register_collections(&colls, "people/mom").unwrap();
        let app = store
            .create_app(
                Some("family-photos"),
                "Family Photos",
                vec![
                    "albums:write".into(),
                    "photos:write".into(),
                    "comments:write".into(),
                    "blobs:write".into(),
                    "grants:manage".into(),
                ],
            )
            .unwrap();
        let policy = photo_access_policy();
        {
            let conn = store.conn();
            Store::save_app_access_policy_conn(&conn, &app.id, 1, &policy).unwrap();
        }
        store
            .set_collection_member_default("albums", MemberDefault::None, "people/mom", Some("people/mom"))
            .unwrap();
        store
            .set_collection_member_default("photos", MemberDefault::None, "people/mom", Some("people/mom"))
            .unwrap();
        store
            .set_collection_member_default("comments", MemberDefault::None, "people/mom", Some("people/mom"))
            .unwrap();

        let al_summer = store
            .create_as("albums", Some("al-summer"), json!({"title": "Summer"}), "apps/family-photos", Some("people/mom"))
            .unwrap();
        let al_bath = store
            .create_as("albums", Some("al-bath"), json!({"title": "Bath"}), "apps/family-photos", Some("people/mom"))
            .unwrap();
        let al_private = store
            .create_as("albums", Some("al-priv"), json!({"title": "Private"}), "apps/family-photos", Some("people/mom"))
            .unwrap();

        let b_summer = store.put_blob(b"summer-jpg", "image/jpeg", "household", "people/mom").unwrap();
        let b_private = store.put_blob(b"private-jpg", "image/jpeg", "household", "people/mom").unwrap();
        let b_tax = store.put_blob(b"tax-pdf", "application/pdf", "household", "people/mom").unwrap();

        let ph_summer = store
            .create_as(
                "photos",
                Some("ph-summer"),
                json!({"album": al_summer.path(), "blob": b_summer.path, "caption": "Beach"}),
                "apps/family-photos",
                Some("people/mom"),
            )
            .unwrap();
        let ph_private = store
            .create_as(
                "photos",
                Some("ph-priv"),
                json!({"album": al_private.path(), "blob": b_private.path}),
                "apps/family-photos",
                Some("people/mom"),
            )
            .unwrap();

        // Create grandparents group
        let gp = store
            .create_group(
                Some("gp-grandparents"),
                "Grandparents",
                "",
                &["people/grandma".into(), "people/grandpa".into()],
                "people/mom",
                Some("people/mom"),
            )
            .unwrap();

        // App-level person default: Grandma can save photos, cannot screenshot.
        let mut grandma_caps = BTreeMap::new();
        grandma_caps.insert("save_photo".into(), true);
        grandma_caps.insert("screenshot".into(), false);
        store
            .create_grant(
                NewGrant {
                    grantee: "people/grandma".into(),
                    target: "apps/family-photos".into(),
                    app: Some("apps/family-photos".into()),
                    role: ROLE_APP_ACCESS.into(),
                    capabilities: grandma_caps,
                    expire_time: None,
                },
                "people/mom",
                "people/mom",
            )
            .unwrap();

        // Share Summer with grandparents as commenter (capabilities unset -> inherit!)
        store
            .create_grant(
                NewGrant {
                    grantee: gp.path.clone(),
                    target: al_summer.path(),
                    app: Some("apps/family-photos".into()),
                    role: "commenter".into(),
                    capabilities: BTreeMap::new(),
                    expire_time: None,
                },
                "people/mom",
                "people/mom",
            )
            .unwrap();

        // Share Bath with grandparents as viewer with explicit save_photo: false override!
        let mut bath_caps = BTreeMap::new();
        bath_caps.insert("save_photo".into(), false);
        store
            .create_grant(
                NewGrant {
                    grantee: gp.path.clone(),
                    target: al_bath.path(),
                    app: Some("apps/family-photos".into()),
                    role: "viewer".into(),
                    capabilities: bath_caps,
                    expire_time: None,
                },
                "people/mom",
                "people/mom",
            )
            .unwrap();

        let grandma_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec!["family_photos".into()],
            person: Some(("grandma".into(), Role::Guest)),
            granted: vec![],
        };
        let grandpa_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec!["family_photos".into()],
            person: Some(("grandpa".into(), Role::Guest)),
            granted: vec![],
        };
        let kid_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec!["family_photos".into()],
            person: Some(("kid".into(), Role::Member)),
            granted: vec![],
        };

        // Grandma sees Summer photo, NOT Private photo, and cannot delete Summer photo.
        assert!(store.authorize_record(&grandma_app, "photos", "photos", &ph_summer, RecordVerb::Read, None).unwrap());
        assert!(!store.authorize_record(&grandma_app, "photos", "photos", &ph_summer, RecordVerb::Delete, None).unwrap());
        assert!(!store.authorize_record(&grandma_app, "photos", "photos", &ph_private, RecordVerb::Read, None).unwrap());

        // Kid (member) sees NOTHING because member_default is "none"!
        assert!(!store.authorize_record(&kid_app, "photos", "photos", &ph_summer, RecordVerb::Read, None).unwrap());

        // Grandma can comment on Summer photo (2-hop inheritance: comment -> photo -> album)
        let comment_data = json!({"photo": ph_summer.path(), "body": "So cute!"}).as_object().unwrap().clone();
        assert!(store.authorize_create(&grandma_app, "comments", "comments", &comment_data, "household", None).unwrap());
        let cm = store
            .create_as("comments", Some("cm1"), Value::Object(comment_data), "apps/family-photos", Some("people/grandma"))
            .unwrap();
        assert_eq!(cm.created_by.as_deref(), Some("people/grandma"));
        // Grandma can update/delete her own comment; Grandpa can read it but NOT update/delete it!
        assert!(store.authorize_record(&grandma_app, "comments", "comments", &cm, RecordVerb::Update, None).unwrap());
        assert!(store.authorize_record(&grandma_app, "comments", "comments", &cm, RecordVerb::Delete, None).unwrap());
        assert!(store.authorize_record(&grandpa_app, "comments", "comments", &cm, RecordVerb::Read, None).unwrap());
        assert!(!store.authorize_record(&grandpa_app, "comments", "comments", &cm, RecordVerb::Update, None).unwrap());
        assert!(!store.authorize_record(&grandpa_app, "comments", "comments", &cm, RecordVerb::Delete, None).unwrap());

        // Blob isolation: Grandma can read b_summer, NOT b_private, NOT b_tax!
        assert!(store.authorize_blob(&grandma_app, &b_summer, Access::Read).unwrap());
        assert!(!store.authorize_blob(&grandma_app, &b_private, Access::Read).unwrap());
        assert!(!store.authorize_blob(&grandma_app, &b_tax, Access::Read).unwrap());

        // Capability precedence check:
        // Grandma on Summer: inherits person app-default -> save_photo: true, screenshot: false!
        // Grandma on Bath: explicit group-on-container override -> save_photo: false!
        // Grandpa on Summer: falls back to role default -> save_photo: false, screenshot: false!
        let gp_perms = store.effective_permissions(&grandpa_app, None).unwrap();
        assert!(!gp_perms.targets["albums/al-summer"].capabilities["save_photo"]);
        assert!(!gp_perms.targets["albums/al-summer"].capabilities["screenshot"]);

        let gm_perms = store.effective_permissions(&grandma_app, None).unwrap();
        assert!(gm_perms.app_capabilities["save_photo"]);
        assert!(gm_perms.targets["albums/al-summer"].capabilities["save_photo"]);
        assert!(!gm_perms.targets["albums/al-summer"].capabilities["screenshot"]);
        assert!(!gm_perms.targets["albums/al-bath"].capabilities["save_photo"]);

        // SQL list visibility filter returns ONLY visible photos & comments!
        let vis_photos = store.list_visibility_filter(&grandma_app, "photos", "photos", None).unwrap();
        let listed_photos = store
            .list("photos", &crate::ListParams { visibility: vis_photos, ..Default::default() })
            .unwrap();
        assert_eq!(listed_photos.results.len(), 1);
        assert_eq!(listed_photos.results[0].id, "ph-summer");

        let vis_comments = store.list_visibility_filter(&grandma_app, "comments", "comments", None).unwrap();
        let listed_comments = store
            .list("comments", &crate::ListParams { visibility: vis_comments, ..Default::default() })
            .unwrap();
        assert_eq!(listed_comments.results.len(), 1);
        assert_eq!(listed_comments.results[0].id, "cm1");

        // Backup & restore round-trip preserves groups, grants, policies, and record_refs!
        let key = store.create_recovery_key().unwrap();
        let mut buf = Vec::new();
        store.write_backup(&mut buf).unwrap();
        let restored = Store::open_in_memory().unwrap();
        restored.restore_backup(&mut buf.as_slice(), &key).unwrap();
        assert_eq!(restored.groups().unwrap().len(), 1);
        assert_eq!(restored.grants(&GrantFilter::default()).unwrap().len(), 3);
        let restored_perms = restored.effective_permissions(&grandma_app, None).unwrap();
        assert!(restored_perms.targets["albums/al-summer"].capabilities["save_photo"]);
        assert!(!restored_perms.targets["albums/al-bath"].capabilities["save_photo"]);
    }

    #[test]
    fn reparenting_guard_and_grant_escalation_and_policy_diff() {
        let store = Store::open_in_memory().unwrap();
        store.complete_setup("Ellis", "mom", "Mom").unwrap();
        store
            .create("people", Some("aunt"), json!({"display_name": "Aunt", "role": "guest"}), "people/mom")
            .unwrap();
        store
            .create("people", Some("uncle"), json!({"display_name": "Uncle", "role": "guest"}), "people/mom")
            .unwrap();
        let colls = photo_app_collections();
        store.register_collections(&colls, "people/mom").unwrap();
        let app = store
            .create_app(
                Some("family-photos"),
                "Family Photos",
                vec![
                    "albums:write".into(),
                    "photos:write".into(),
                    "comments:write".into(),
                    "blobs:write".into(),
                    "grants:manage".into(),
                ],
            )
            .unwrap();
        let policy = photo_access_policy();
        {
            let conn = store.conn();
            Store::save_app_access_policy_conn(&conn, &app.id, 1, &policy).unwrap();
        }
        for c in ["albums", "photos", "comments"] {
            store.set_collection_member_default(c, MemberDefault::None, "people/mom", Some("people/mom")).unwrap();
        }
        let al1 = store.create_as("albums", Some("al-1"), json!({"title": "A1"}), "apps/family-photos", Some("people/mom")).unwrap();
        let al2 = store.create_as("albums", Some("al-2"), json!({"title": "A2"}), "apps/family-photos", Some("people/mom")).unwrap();
        let b = store.put_blob(b"pic", "image/jpeg", "household", "people/aunt").unwrap();

        // Aunt is editor on al-1 (save_photo=false override), viewer only on al-2.
        let mut aunt_caps = BTreeMap::new();
        aunt_caps.insert("save_photo".into(), false);
        store
            .create_grant(
                NewGrant {
                    grantee: "people/aunt".into(),
                    target: al1.path(),
                    app: Some("apps/family-photos".into()),
                    role: "editor".into(),
                    capabilities: aunt_caps,
                    expire_time: None,
                },
                "people/mom",
                "people/mom",
            )
            .unwrap();
        store
            .create_grant(
                NewGrant {
                    grantee: "people/aunt".into(),
                    target: al2.path(),
                    app: Some("apps/family-photos".into()),
                    role: "viewer".into(),
                    capabilities: BTreeMap::new(),
                    expire_time: None,
                },
                "people/mom",
                "people/mom",
            )
            .unwrap();

        let aunt_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec!["family_photos".into()],
            person: Some(("aunt".into(), Role::Guest)),
            granted: vec![],
        };
        let ph = store
            .create_as(
                "photos",
                Some("ph-1"),
                json!({"album": al1.path(), "blob": b.path}),
                "apps/family-photos",
                Some("people/aunt"),
            )
            .unwrap();

        // Reparenting ph-1 into al-2 (where Aunt is viewer only) must be denied!
        let moved_data = json!({"album": al2.path(), "blob": b.path}).as_object().unwrap().clone();
        assert!(!store.authorize_reparent(&aunt_app, "photos", "photos", &ph, &moved_data, None).unwrap());

        // Aunt (editor on al-1, save_photo=false) can share al-1 as viewer (save_photo=false)
        // but CANNOT escalate save_photo=true or grant app-level access!
        let mut allow_save = BTreeMap::new();
        allow_save.insert("save_photo".into(), true);
        assert!(store.authorize_grant_management(&aunt_app, &al1.path(), Some("apps/family-photos"), Some("viewer"), Some(&BTreeMap::new())).is_ok());
        assert!(store.authorize_grant_management(&aunt_app, &al1.path(), Some("apps/family-photos"), Some("viewer"), Some(&allow_save)).is_err());
        assert!(store.authorize_grant_management(&aunt_app, "apps/family-photos", Some("apps/family-photos"), Some("app_access"), None).is_err());

        // Policy diff: adding a default=false capability is Additive; widening member_default is Breaking.
        let mut additive = policy.clone();
        additive.capabilities.push(CapabilitySpec {
            id: "print_photo".into(),
            display_name: "Print".into(),
            default: false,
            description: String::new(),
        });
        assert_eq!(AccessPolicy::classify_diff(Some(&policy), Some(&additive)).0, EvolutionTier::Additive);
        let mut breaking = policy.clone();
        breaking.member_default = MemberDefault::Write;
        assert_eq!(AccessPolicy::classify_diff(Some(&policy), Some(&breaking)).0, EvolutionTier::Breaking);
    }

    #[test]
    fn blob_policy_view_only_and_original_download_authorization() {
        let store = Store::open_in_memory().unwrap();
        let _alex = store
            .create("people", Some("alex"), json!({"display_name": "Alex", "role": "admin"}), "system")
            .unwrap();
        let _maya = store
            .create("people", Some("maya"), json!({"display_name": "Maya", "role": "member"}), "people/alex")
            .unwrap();
        let _grandma = store
            .create("people", Some("grandma"), json!({"display_name": "Grandma", "role": "guest"}), "people/alex")
            .unwrap();

        let mut policy = photo_access_policy();
        policy.blob_policy = Some(BlobPolicy {
            original_capability: Some("save_photo".into()),
        });
        let cols = photo_app_collections();
        policy.validate(&cols).unwrap();

        // Unknown original_capability must fail validation
        let mut bad = policy.clone();
        bad.blob_policy = Some(BlobPolicy {
            original_capability: Some("nonexistent_cap".into()),
        });
        assert!(bad.validate(&cols).is_err());

        store.register_collections(&cols, "people/alex").unwrap();
        store
            .set_collection_member_default("albums", MemberDefault::Read, "people/alex", Some("people/alex"))
            .unwrap();
        store
            .set_collection_member_default("photos", MemberDefault::Read, "people/alex", Some("people/alex"))
            .unwrap();

        let app = store
            .create_app(
                Some("family-photos"),
                "Family Photos",
                vec![
                    "albums:write".into(),
                    "photos:write".into(),
                    "comments:write".into(),
                    "blobs:write_referenced".into(),
                ],
            )
            .unwrap();
        store.save_app_schema(&app.id, 1, &cols).unwrap();
        for c in &cols {
            store
                .upsert_binding(crate::bindings::NewBinding {
                    app_id: app.id.clone(),
                    app_collection: c.name.clone(),
                    schema_version: 1,
                    target_collection: c.name.clone(),
                    filter: None,
                    defaults: Map::new(),
                    field_map: BTreeMap::new(),
                })
                .unwrap();
        }
        {
            let conn = store.conn();
            Store::save_app_access_policy_conn(&conn, &app.id, 1, &policy).unwrap();
        }

        let al1 = store
            .create_as("albums", Some("al-1"), json!({"title": "Summer"}), "people/alex", Some("people/alex"))
            .unwrap();
        let blob = store
            .put_blob(b"raw-image-bytes", "image/jpeg", "household", "people/alex")
            .unwrap();
        let _ph = store
            .create_as(
                "photos",
                Some("ph-1"),
                json!({"album": al1.path(), "blob": blob.path}),
                "people/alex",
                Some("people/alex"),
            )
            .unwrap();

        // Grant Grandma viewer access on al-1 (save_photo defaults to false)
        let g = store
            .create_grant(
                NewGrant {
                    grantee: "people/grandma".into(),
                    target: al1.path(),
                    app: Some("apps/family-photos".into()),
                    role: "viewer".into(),
                    capabilities: BTreeMap::new(),
                    expire_time: None,
                },
                "people/alex",
                "people/alex",
            )
            .unwrap();

        let admin = Principal::Person { id: "alex".into(), role: Role::Admin };
        let grandma_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec![],
            person: Some(("grandma".into(), Role::Guest)),
            granted: vec![],
        };
        let grandma_direct = Principal::Person { id: "grandma".into(), role: Role::Guest };
        let maya_direct = Principal::Person { id: "maya".into(), role: Role::Member };
        let maya_app = Principal::App {
            id: "family-photos".into(),
            scopes: app.scopes.clone(),
            extensions: vec![],
            person: Some(("maya".into(), Role::Member)),
            granted: vec![],
        };

        assert_eq!(store.authorize_blob_download(&admin, &blob).unwrap(), BlobDownloadAccess::Original);
        // Grandma gets ViewOnly via the app and Denied via direct person session (no bypass!)
        assert_eq!(store.authorize_blob_download(&grandma_app, &blob).unwrap(), BlobDownloadAccess::ViewOnly);
        assert_eq!(store.authorize_blob_download(&grandma_direct, &blob).unwrap(), BlobDownloadAccess::Denied);
        // Maya (member_default = read, no save_photo override) gets ViewOnly via BOTH app and direct session
        assert_eq!(store.authorize_blob_download(&maya_app, &blob).unwrap(), BlobDownloadAccess::ViewOnly);
        assert_eq!(store.authorize_blob_download(&maya_direct, &blob).unwrap(), BlobDownloadAccess::ViewOnly);

        let gm_perms = store.effective_permissions(&grandma_app, None).unwrap();
        assert_eq!(gm_perms.original_capability.as_deref(), Some("save_photo"));
        assert_eq!(gm_perms.collections["photos"].original_blobs_allowed, Some(false));
        let maya_perms = store.effective_permissions(&maya_app, None).unwrap();
        assert_eq!(maya_perms.original_capability.as_deref(), Some("save_photo"));
        assert_eq!(maya_perms.collections["photos"].original_blobs_allowed, Some(false));

        // Switching photos member_default to Write gives Maya Original (unless explicitly overridden)
        store
            .set_collection_member_default("photos", MemberDefault::Write, "people/alex", Some("people/alex"))
            .unwrap();
        assert_eq!(store.authorize_blob_download(&maya_app, &blob).unwrap(), BlobDownloadAccess::Original);
        assert_eq!(store.authorize_blob_download(&maya_direct, &blob).unwrap(), BlobDownloadAccess::Original);
        let maya_perms_w = store.effective_permissions(&maya_app, None).unwrap();
        assert_eq!(maya_perms_w.collections["photos"].original_blobs_allowed, Some(true));

        // Granting Grandma save_photo=true on al-1 promotes her to Original!
        let mut caps = BTreeMap::new();
        caps.insert("save_photo".into(), Some(true));
        store
            .update_grant(
                &g.id,
                GrantPatch {
                    role: None,
                    capabilities: Some(caps),
                    expire_time: None,
                },
                "people/alex",
                Some("people/alex"),
            )
            .unwrap();
        assert_eq!(store.authorize_blob_download(&grandma_app, &blob).unwrap(), BlobDownloadAccess::Original);

        // Revoking Grandma's grant denies access completely
        store
            .revoke_grant(&g.id, "people/alex", Some("people/alex"))
            .unwrap();
        assert_eq!(store.authorize_blob_download(&grandma_app, &blob).unwrap(), BlobDownloadAccess::Denied);
    }
}

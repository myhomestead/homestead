//! Hierarchical AEP-122 resource & collection path parsing and AEP-159 wildcard helpers.
//!
//! AEP-122 resource paths alternate between collection segments and resource IDs
//! without a leading slash:
//! - Top-level: `projects/pr8f3k2m9q`
//! - 1-level nested: `projects/pr8f3k2m9q/tasks/ta2k9m4x1a`
//! - 2-level nested: `projects/pr8f3k2m9q/milestones/mi1/tasks/ta2k9m4x1a`
//!
//! Parent-qualified collection keys join the collection segments with `/`:
//! - `projects`
//! - `projects/tasks`
//! - `projects/milestones/tasks`

use crate::schema::is_collection_segment;
use crate::{ids, Error, Result};

/// Maximum nesting depth of collections (1 = top-level, 5 = 4 parent levels).
pub const MAX_COLLECTION_DEPTH: usize = 5;

/// A validated canonical AEP-122 resource path (even number of segments, no wildcards).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedResourcePath {
    /// Canonical parent-qualified collection key, e.g. `"projects/tasks"`.
    pub collection: String,
    /// Parent resource path, e.g. `"projects/pr1"`, or `""` for top-level resources.
    pub parent: String,
    /// Leaf collection segment, e.g. `"tasks"`.
    pub segment: String,
    /// Leaf resource ID, e.g. `"ta1"`.
    pub id: String,
    /// Alternating `(segment, id)` pairs from root to leaf.
    pub pairs: Vec<(String, String)>,
}

impl ParsedResourcePath {
    /// Reconstructs the canonical path string.
    pub fn full_path(&self) -> String {
        join_resource_path(&self.parent, &self.segment, &self.id)
    }

    /// Returns the nesting depth (`1` for top-level, `2` for 1-level nested, etc.).
    pub fn depth(&self) -> usize {
        self.pairs.len()
    }
}

/// A validated AEP-122 collection path (odd number of segments; optionally containing AEP-159 `-` wildcards).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCollectionPath {
    /// Canonical parent-qualified collection key, e.g. `"projects/tasks"`.
    pub collection: String,
    /// Parent path string (e.g. `"projects/pr1"`, `"projects/-"`, or `""` for top-level).
    pub parent: String,
    /// Leaf collection segment, e.g. `"tasks"`.
    pub segment: String,
    /// Ancestor `(segment, Option<id>)` pairs where `None` represents an AEP-159 `-` wildcard.
    pub parent_pairs: Vec<(String, Option<String>)>,
    /// True when any ancestor ID segment is the `-` wildcard.
    pub has_wildcard: bool,
}

impl ParsedCollectionPath {
    /// Converts this parsed collection path into a [`ParentQuery`] for `Store::list`.
    pub fn to_parent_query(&self) -> ParentQuery {
        if self.has_wildcard {
            ParentQuery::Wildcard {
                pairs: self.parent_pairs.clone(),
            }
        } else {
            ParentQuery::Exact(self.parent.clone())
        }
    }
}

/// Filter on `records.parent` for `Store::list` (supporting both exact parent and AEP-159 `-` wildcards).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentQuery {
    /// Exact parent path (`""` for top-level, `"projects/pr1"` for scoped nested list).
    Exact(String),
    /// AEP-159 wildcard parent filter (at least one ancestor ID is `None` / `"-"`).
    Wildcard {
        pairs: Vec<(String, Option<String>)>,
    },
}

impl ParentQuery {
    /// Builds a SQLite `GLOB` pattern for `records.parent` if at least one ancestor ID is concrete.
    /// Returns `None` when every ancestor ID is `-` (meaning all rows in the collection match).
    pub fn sql_glob(&self) -> Option<String> {
        match self {
            ParentQuery::Exact(_) => None,
            ParentQuery::Wildcard { pairs } => {
                if pairs.iter().all(|(_, id)| id.is_none()) {
                    return None;
                }
                let mut parts = Vec::with_capacity(pairs.len() * 2);
                for (seg, id) in pairs {
                    parts.push(seg.as_str());
                    parts.push(id.as_deref().unwrap_or("*"));
                }
                Some(parts.join("/"))
            }
        }
    }

    /// Returns `true` if `parent` satisfies this parent query.
    pub fn matches_parent(&self, parent: &str) -> bool {
        match self {
            ParentQuery::Exact(expected) => parent == expected,
            ParentQuery::Wildcard { pairs } => {
                if pairs.is_empty() {
                    return parent.is_empty();
                }
                let segs: Vec<&str> = parent.split('/').collect();
                if segs.len() != pairs.len() * 2 {
                    return false;
                }
                for (i, (expected_seg, expected_id)) in pairs.iter().enumerate() {
                    if segs[i * 2] != expected_seg {
                        return false;
                    }
                    if let Some(id) = expected_id {
                        if segs[i * 2 + 1] != id {
                            return false;
                        }
                    }
                }
                true
            }
        }
    }
}

/// Joins `(parent, segment, id)` into a canonical AEP-122 resource path.
pub fn join_resource_path(parent: &str, segment: &str, id: &str) -> String {
    if parent.is_empty() {
        format!("{segment}/{id}")
    } else {
        format!("{parent}/{segment}/{id}")
    }
}

/// Returns the leaf segment of a parent-qualified collection key.
/// E.g. `"projects/tasks"` → `"tasks"`, `"projects"` → `"projects"`.
pub fn collection_segment(collection: &str) -> &str {
    collection.rsplit_once('/').map(|(_, s)| s).unwrap_or(collection)
}

/// Returns the immediate parent collection key of a collection key, if nested.
/// E.g. `"projects/milestones/tasks"` → `Some("projects/milestones")`, `"projects"` → `None`.
pub fn collection_parent_key(collection: &str) -> Option<&str> {
    collection.rsplit_once('/').map(|(p, _)| p)
}

/// Returns ancestor collection keys from nearest parent up to the root.
/// E.g. `"projects/milestones/tasks"` → `["projects/milestones", "projects"]`.
pub fn collection_key_ancestors(collection: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut cur = collection;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        out.push(parent);
        cur = parent;
    }
    out
}

/// Parses a canonical AEP-122 resource path (even number of segments, no `-` wildcards).
pub fn parse_resource_path(raw: &str) -> Result<ParsedResourcePath> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return Err(Error::invalid(format!(
            "resource path \"{raw}\" must not be empty or have leading/trailing slashes"
        )));
    }
    let segs: Vec<&str> = trimmed.split('/').collect();
    if segs.len() < 2 || !segs.len().is_multiple_of(2) {
        return Err(Error::invalid(format!(
            "resource path \"{raw}\" must alternate collection segments and resource IDs"
        )));
    }
    let depth = segs.len() / 2;
    if depth > MAX_COLLECTION_DEPTH {
        return Err(Error::invalid(format!(
            "resource path \"{raw}\" exceeds maximum nesting depth of {MAX_COLLECTION_DEPTH}"
        )));
    }
    let mut pairs = Vec::with_capacity(depth);
    let mut coll_parts = Vec::with_capacity(depth);
    for i in 0..depth {
        let seg = segs[i * 2];
        let id = segs[i * 2 + 1];
        if !is_collection_segment(seg) {
            return Err(Error::invalid(format!(
                "invalid collection segment \"{seg}\" in resource path \"{raw}\""
            )));
        }
        ids::validate(id)?;
        coll_parts.push(seg);
        pairs.push((seg.to_string(), id.to_string()));
    }
    let collection = coll_parts.join("/");
    let segment = segs[segs.len() - 2].to_string();
    let id = segs[segs.len() - 1].to_string();
    let parent = if depth == 1 {
        String::new()
    } else {
        segs[..segs.len() - 2].join("/")
    };
    Ok(ParsedResourcePath {
        collection,
        parent,
        segment,
        id,
        pairs,
    })
}

/// Parses an AEP-122 collection path (odd number of segments).
/// When `allow_wildcard` is `true`, ancestor ID segments may be `"-"` (AEP-159).
pub fn parse_collection_path(raw: &str, allow_wildcard: bool) -> Result<ParsedCollectionPath> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return Err(Error::invalid(format!(
            "collection path \"{raw}\" must not be empty or have leading/trailing slashes"
        )));
    }
    let segs: Vec<&str> = trimmed.split('/').collect();
    if segs.len().is_multiple_of(2) {
        return Err(Error::invalid(format!(
            "collection path \"{raw}\" must have an odd number of segments"
        )));
    }
    let depth = segs.len().div_ceil(2);
    if depth > MAX_COLLECTION_DEPTH {
        return Err(Error::invalid(format!(
            "collection path \"{raw}\" exceeds maximum nesting depth of {MAX_COLLECTION_DEPTH}"
        )));
    }
    let mut parent_pairs = Vec::with_capacity(depth - 1);
    let mut coll_parts = Vec::with_capacity(depth);
    let mut has_wildcard = false;

    for i in 0..(depth - 1) {
        let seg = segs[i * 2];
        let id = segs[i * 2 + 1];
        if !is_collection_segment(seg) {
            return Err(Error::invalid(format!(
                "invalid collection segment \"{seg}\" in collection path \"{raw}\""
            )));
        }
        if id == "-" {
            if !allow_wildcard {
                return Err(Error::invalid(format!(
                    "wildcard \"-\" is not allowed in \"{raw}\""
                )));
            }
            has_wildcard = true;
            parent_pairs.push((seg.to_string(), None));
        } else {
            ids::validate(id)?;
            parent_pairs.push((seg.to_string(), Some(id.to_string())));
        }
        coll_parts.push(seg);
    }

    let leaf_seg = segs[segs.len() - 1];
    if !is_collection_segment(leaf_seg) {
        return Err(Error::invalid(format!(
            "invalid collection segment \"{leaf_seg}\" in collection path \"{raw}\""
        )));
    }
    coll_parts.push(leaf_seg);

    let parent = if depth == 1 {
        String::new()
    } else {
        segs[..segs.len() - 1].join("/")
    };

    Ok(ParsedCollectionPath {
        collection: coll_parts.join("/"),
        parent,
        segment: leaf_seg.to_string(),
        parent_pairs,
        has_wildcard,
    })
}

/// Returns `true` if `path` is a valid canonical resource path belonging to `collection_key`.
/// For example:
/// - `matches_collection_pattern("projects/p1", "projects")` → `true`
/// - `matches_collection_pattern("projects/p1/tasks/t1", "projects/tasks")` → `true`
/// - `matches_collection_pattern("blobs/bl1", "blobs")` → `true`
pub fn matches_collection_pattern(path: &str, collection_key: &str) -> bool {
    let Ok(parsed) = parse_resource_path(path) else {
        return false;
    };
    parsed.collection == collection_key
}

/// Validates a non-empty parent resource path against a child collection's expected parent key.
pub fn validate_parent_for_collection(
    parent: &str,
    expected_parent_collection: Option<&str>,
) -> Result<String> {
    match expected_parent_collection {
        None => {
            if !parent.is_empty() {
                return Err(Error::invalid(format!(
                    "top-level collection cannot have parent \"{parent}\""
                )));
            }
            Ok(String::new())
        }
        Some(expected_parent_coll) => {
            if parent.is_empty() {
                return Err(Error::invalid(format!(
                    "parent path under \"{expected_parent_coll}\" is required"
                )));
            }
            let parsed = parse_resource_path(parent)?;
            if parsed.collection != expected_parent_coll {
                return Err(Error::invalid(format!(
                    "parent \"{parent}\" belongs to \"{}\" but expected \"{expected_parent_coll}\"",
                    parsed.collection
                )));
            }
            Ok(parsed.full_path())
        }
    }
}

/// Computes the ordered specificity tiers for cascading grant evaluation on an existing
/// resource path, from **most specific** to **least specific**.
///
/// For `resource_path = "projects/p1/milestones/m1/tasks/t1"`, `collection_key = "projects/milestones/tasks"`:
/// 1. `"projects/p1/milestones/m1/tasks/t1"` (exact record)
/// 2. `"projects/p1/milestones/m1/tasks"`    (parent-scoped subcollection)
/// 3. `"projects/p1/milestones/m1"`          (parent record)
/// 4. `"projects/p1/milestones"`             (grandparent-scoped subcollection)
/// 5. `"projects/p1"`                        (grandparent record)
/// 6. `"projects/milestones/tasks"`          (collection-wide)
/// 7. `"projects/milestones"`                (parent collection-wide)
/// 8. `"projects"`                           (root collection-wide)
/// 9. `"*"`                                  (global wildcard)
pub fn grant_specificity_tiers(resource_path: &str, collection_key: &str) -> Vec<String> {
    let mut tiers = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !tiers.contains(&s) {
            tiers.push(s);
        }
    };

    // Walk up from exact resource path removing one segment at a time until depth 1 (root record).
    let segs: Vec<&str> = resource_path.split('/').collect();
    if segs.len() >= 2 {
        // Include exact path down to 2 segments (`root_coll/root_id`), stepping by 1 segment
        // so both scoped subcollections (`parent/child_seg`) and ancestor records (`parent`)
        // appear in exact specificity order.
        for len in (2..=segs.len()).rev() {
            push_unique(segs[..len].join("/"));
        }
    } else if !resource_path.is_empty() {
        push_unique(resource_path.to_string());
    }

    // Collection-wide key and its ancestor collection keys.
    push_unique(collection_key.to_string());
    for anc in collection_key_ancestors(collection_key) {
        push_unique(anc.to_string());
    }

    // Global wildcard.
    push_unique("*".to_string());
    tiers
}

/// Computes specificity tiers for a `Create` check (before the leaf record ID exists).
///
/// For `parent_path = "projects/p1"`, `collection_key = "projects/tasks"`:
/// 1. `"projects/p1/tasks"` (parent-scoped subcollection)
/// 2. `"projects/p1"`       (parent record)
/// 3. `"projects/tasks"`    (collection-wide)
/// 4. `"projects"`          (parent collection-wide)
/// 5. `"*"`                 (global wildcard)
pub fn grant_specificity_tiers_for_create(
    parent_path: &str,
    collection_key: &str,
) -> Vec<String> {
    let mut tiers = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !tiers.contains(&s) {
            tiers.push(s);
        }
    };

    if !parent_path.is_empty() {
        let leaf_seg = collection_segment(collection_key);
        let scoped_coll = format!("{parent_path}/{leaf_seg}");
        let segs: Vec<&str> = scoped_coll.split('/').collect();
        for len in (2..=segs.len()).rev() {
            push_unique(segs[..len].join("/"));
        }
    }

    push_unique(collection_key.to_string());
    for anc in collection_key_ancestors(collection_key) {
        push_unique(anc.to_string());
    }
    push_unique("*".to_string());
    tiers
}

/// Checks if a record path `candidate_path` falls under `parent_prefix` (either equal or descendant).
pub fn is_descendant_of(candidate_path: &str, parent_prefix: &str) -> bool {
    candidate_path
        .strip_prefix(parent_prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_top_level_and_nested_resource_paths() {
        let p = parse_resource_path("projects/pr1").unwrap();
        assert_eq!(p.collection, "projects");
        assert_eq!(p.parent, "");
        assert_eq!(p.segment, "projects");
        assert_eq!(p.id, "pr1");
        assert_eq!(p.full_path(), "projects/pr1");

        let nested = parse_resource_path("projects/pr1/work-items/wi-42").unwrap();
        assert_eq!(nested.collection, "projects/work-items");
        assert_eq!(nested.parent, "projects/pr1");
        assert_eq!(nested.segment, "work-items");
        assert_eq!(nested.id, "wi-42");
        assert_eq!(nested.full_path(), "projects/pr1/work-items/wi-42");

        let deep = parse_resource_path("users/sam/events/ev1/guests/g1").unwrap();
        assert_eq!(deep.collection, "users/events/guests");
        assert_eq!(deep.parent, "users/sam/events/ev1");
        assert_eq!(deep.id, "g1");
        assert_eq!(deep.depth(), 3);

        // Rejects wildcards, odd segments, leading slash, bad IDs
        assert!(parse_resource_path("projects/-/tasks/t1").is_err());
        assert!(parse_resource_path("projects/p1/tasks").is_err());
        assert!(parse_resource_path("/projects/p1").is_err());
        assert!(parse_resource_path("projects/BadId").is_err());
    }

    #[test]
    fn parses_collection_paths_and_wildcards() {
        let top = parse_collection_path("projects", true).unwrap();
        assert_eq!(top.collection, "projects");
        assert_eq!(top.parent, "");
        assert!(!top.has_wildcard);

        let scoped = parse_collection_path("projects/pr1/tasks", false).unwrap();
        assert_eq!(scoped.collection, "projects/tasks");
        assert_eq!(scoped.parent, "projects/pr1");
        assert!(!scoped.has_wildcard);

        assert!(parse_collection_path("projects/-/tasks", false).is_err());

        let wild = parse_collection_path("projects/-/tasks", true).unwrap();
        assert_eq!(wild.collection, "projects/tasks");
        assert_eq!(wild.parent, "projects/-");
        assert!(wild.has_wildcard);
        let pq = wild.to_parent_query();
        assert_eq!(pq.sql_glob(), None);
        assert!(pq.matches_parent("projects/p1"));
        assert!(!pq.matches_parent("other/p1"));

        let mixed = parse_collection_path("projects/-/milestones/m1/tasks", true).unwrap();
        let mpq = mixed.to_parent_query();
        assert_eq!(mpq.sql_glob().as_deref(), Some("projects/*/milestones/m1"));
        assert!(mpq.matches_parent("projects/p1/milestones/m1"));
        assert!(!mpq.matches_parent("projects/p1/milestones/m2"));
    }

    #[test]
    fn computes_grant_specificity_tiers() {
        assert_eq!(
            grant_specificity_tiers("projects/p1/tasks/t1", "projects/tasks"),
            vec![
                "projects/p1/tasks/t1",
                "projects/p1/tasks",
                "projects/p1",
                "projects/tasks",
                "projects",
                "*",
            ]
        );
        assert_eq!(
            grant_specificity_tiers("projects/p1", "projects"),
            vec!["projects/p1", "projects", "*"]
        );
        assert_eq!(
            grant_specificity_tiers_for_create("projects/p1", "projects/tasks"),
            vec![
                "projects/p1/tasks",
                "projects/p1",
                "projects/tasks",
                "projects",
                "*",
            ]
        );
    }
}

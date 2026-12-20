//! Generic nestable subject groups (`groups/{id}`) for Homebase permissions.
//!
//! A Group is strictly a set of **subjects** (`people/{id}`, `apps/{id}`, or
//! nested `groups/{id}`, depth <= 4, cycle-checked). Groups are never folders
//! of data records.
//!
//! Transitive group membership is cached in memory on [`Store`] and invalidated
//! on any group/membership mutation, making per-request `actor.groups` lookup
//! effectively zero-cost.

use std::collections::{HashSet, VecDeque};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub const MAX_GROUP_DEPTH: usize = 4;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS groups (
    id           TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS group_members (
    group_id    TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    member      TEXT NOT NULL,
    role        TEXT NOT NULL DEFAULT 'member',
    expire_time TEXT,
    create_time TEXT NOT NULL,
    PRIMARY KEY (group_id, member)
);
CREATE INDEX IF NOT EXISTS group_members_by_member ON group_members (member);
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupMember {
    pub group: String,
    pub group_id: String,
    pub member: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
    pub create_time: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateGroupInput {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddGroupMemberInput {
    pub member: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub expire_time: Option<String>,
}

/// Normalizes a group identifier (`"groups/admins"` or `"admins"`) into bare ID.
pub fn bare_group_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("groups/").unwrap_or(trimmed)
}

/// Canonicalizes a group path (`"admins"` -> `"groups/admins"`).
pub fn canonical_group_path(raw: &str) -> String {
    format!("groups/{}", bare_group_id(raw))
}

/// Validates a subject path allowed inside a group: `users/{id}`, `people/{id}`, `apps/{id}`, or `groups/{id}`.
pub fn validate_group_member_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let Some((prefix, id)) = trimmed.split_once('/') else {
        return Err(Error::invalid(format!(
            "group member \"{raw}\" must be users/{{id}}, people/{{id}}, apps/{{id}}, or groups/{{id}}"
        )));
    };
    if !matches!(prefix, "users" | "people" | "apps" | "groups") {
        return Err(Error::invalid(format!(
            "group member \"{raw}\" must start with users/, people/, apps/, or groups/"
        )));
    }
    ids::validate(id)?;
    Ok(format!("{prefix}/{id}"))
}

fn validate_member_role(raw: Option<&str>) -> Result<String> {
    match raw.map(str::trim).unwrap_or("member") {
        "" | "member" => Ok("member".into()),
        "manager" => Ok("manager".into()),
        other => Err(Error::invalid(format!(
            "group member role must be \"member\" or \"manager\" (got \"{other}\")"
        ))),
    }
}

fn row_to_group(r: &rusqlite::Row<'_>) -> rusqlite::Result<Group> {
    let id: String = r.get(0)?;
    Ok(Group {
        path: format!("groups/{id}"),
        id,
        display_name: r.get(1)?,
        description: r.get(2)?,
        create_time: r.get(3)?,
        update_time: r.get(4)?,
    })
}

fn row_to_member(r: &rusqlite::Row<'_>) -> rusqlite::Result<GroupMember> {
    let group_id: String = r.get(0)?;
    Ok(GroupMember {
        group: format!("groups/{group_id}"),
        group_id,
        member: r.get(1)?,
        role: r.get(2)?,
        expire_time: r.get(3)?,
        create_time: r.get(4)?,
    })
}

/// Computes the transitive closure of non-expired `groups/{id}` containing `subject`.
pub(crate) fn resolve_groups_conn(conn: &Connection, subject: &str) -> Result<Vec<String>> {
    let now = timefmt::now();
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((subject.to_string(), 0));

    let mut stmt = conn.prepare(
        "SELECT group_id FROM group_members
         WHERE member = ?1 AND (expire_time IS NULL OR expire_time > ?2)",
    )?;

    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= MAX_GROUP_DEPTH {
            continue;
        }
        let parents: Vec<String> = stmt
            .query_map(params![cur, now], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for gid in parents {
            let gpath = format!("groups/{gid}");
            if visited.insert(gpath.clone()) {
                queue.push_back((gpath, depth + 1));
            }
        }
    }

    let mut out: Vec<String> = visited.into_iter().collect();
    out.sort();
    Ok(out)
}

/// Checks if adding `child_group_path` (`groups/X`) into `parent_group_id` (`Y`)
/// would create a cycle or exceed `MAX_GROUP_DEPTH`.
fn check_nesting_conn(
    conn: &Connection,
    parent_group_id: &str,
    child_group_path: &str,
) -> Result<()> {
    let parent_path = format!("groups/{parent_group_id}");
    if child_group_path == parent_path {
        return Err(Error::invalid("a group cannot contain itself"));
    }
    // Check ancestors of `parent_path`: if `child_group_path` is an ancestor of `parent_path`,
    // inserting child -> parent creates a cycle!
    let now = timefmt::now();
    let mut stmt = conn.prepare(
        "SELECT group_id FROM group_members
         WHERE member = ?1 AND (expire_time IS NULL OR expire_time > ?2)",
    )?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((parent_path.clone(), 1));
    let mut max_up = 1usize;
    while let Some((cur, depth)) = queue.pop_front() {
        max_up = max_up.max(depth);
        let parents: Vec<String> = stmt
            .query_map(params![cur, now], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for gid in parents {
            let gp = format!("groups/{gid}");
            if gp == child_group_path {
                return Err(Error::invalid(format!(
                    "adding {child_group_path} to {parent_path} would create a group cycle"
                )));
            }
            if seen.insert(gp.clone()) {
                queue.push_back((gp, depth + 1));
            }
        }
    }
    // Also check downward depth of `child_group_path`.
    let child_id = bare_group_id(child_group_path);
    let mut down_stmt = conn.prepare(
        "SELECT member FROM group_members
         WHERE group_id = ?1 AND member LIKE 'groups/%' AND (expire_time IS NULL OR expire_time > ?2)",
    )?;
    let mut dseen: HashSet<String> = HashSet::new();
    let mut dqueue: VecDeque<(String, usize)> = VecDeque::new();
    dqueue.push_back((child_id.to_string(), 0));
    let mut max_down = 0usize;
    while let Some((cur_id, depth)) = dqueue.pop_front() {
        max_down = max_down.max(depth);
        let children: Vec<String> = down_stmt
            .query_map(params![cur_id, now], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for ch in children {
            let cid = bare_group_id(&ch).to_string();
            if dseen.insert(cid.clone()) {
                dqueue.push_back((cid, depth + 1));
            }
        }
    }
    if max_up + max_down > MAX_GROUP_DEPTH {
        return Err(Error::invalid(format!(
            "group nesting depth cannot exceed {MAX_GROUP_DEPTH}"
        )));
    }
    Ok(())
}

/// Ensures the default household groups (`admins ⊂ members ⊂ household`, `guests`) exist.
pub(crate) fn ensure_household_groups_conn(conn: &Connection) -> Result<()> {
    let now = timefmt::now();
    for (id, name, desc) in [
        ("admins", "Admins", "Administrators with full control"),
        ("members", "Members", "Standard household members"),
        ("household", "Household", "Everyone in the household"),
        ("guests", "Guests", "Invited guests with shared access only"),
    ] {
        conn.execute(
            "INSERT OR IGNORE INTO groups (id, display_name, description, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, name, desc, now],
        )?;
    }
    // Nest admins -> members -> household
    conn.execute(
        "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
         VALUES ('members', 'groups/admins', 'manager', NULL, ?1)",
        params![now],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
         VALUES ('household', 'groups/members', 'member', NULL, ?1)",
        params![now],
    )?;
    Ok(())
}

/// Keeps a person's membership in `groups/admins`, `groups/members`, and `groups/guests`
/// synchronized with their `people.role` field.
pub(crate) fn sync_person_role_groups_conn(
    conn: &Connection,
    person_id: &str,
    role: Option<&str>,
) -> Result<()> {
    ensure_household_groups_conn(conn)?;
    let member = format!("people/{person_id}");
    for gid in ["admins", "members", "guests"] {
        conn.execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND member = ?2",
            params![gid, member],
        )?;
    }
    let Some(role) = role else {
        return Ok(());
    };
    let target = match role {
        "admin" => Some("admins"),
        "member" => Some("members"),
        "guest" => Some("guests"),
        _ => None,
    };
    if let Some(gid) = target {
        let now = timefmt::now();
        conn.execute(
            "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![gid, member, if gid == "admins" { "manager" } else { "member" }, now],
        )?;
    }
    Ok(())
}

/// Backfills existing live `people` rows into the default household groups once.
pub(crate) fn backfill_people_groups_conn(conn: &Connection) -> Result<()> {
    ensure_household_groups_conn(conn)?;
    let people: Vec<(String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, json_extract(data, '$.role') FROM records
             WHERE collection = 'people' AND delete_time IS NULL",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let role: Option<String> = r.get(1)?;
                Ok((id, role.unwrap_or_else(|| "member".into())))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    for (pid, role) in people {
        let member = format!("people/{pid}");
        let gid = match role.as_str() {
            "admin" => "admins",
            "guest" => "guests",
            _ => "members",
        };
        let now = timefmt::now();
        conn.execute(
            "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![gid, member, if gid == "admins" { "manager" } else { "member" }, now],
        )?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn invalidate_group_cache(&self) {
        self.group_cache.lock().expect("group_cache lock").clear();
    }

    /// Resolves transitive non-expired `groups/{id}` containing `subject` (cached).
    pub fn resolve_groups(&self, subject: &str) -> Result<Vec<String>> {
        if let Some(cached) = self
            .group_cache
            .lock()
            .expect("group_cache lock")
            .get(subject)
            .cloned()
        {
            return Ok(cached);
        }
        let resolved = {
            let conn = self.conn();
            resolve_groups_conn(&conn, subject)?
        };
        self.group_cache
            .lock()
            .expect("group_cache lock")
            .insert(subject.to_string(), resolved.clone());
        Ok(resolved)
    }

    /// Returns true if `subject` (or any of its transitive groups) is a `manager` of `group_id`.
    pub fn is_group_manager(&self, subject: &str, group_id: &str) -> Result<bool> {
        let gid = bare_group_id(group_id);
        let mut subjects = self.resolve_groups(subject)?;
        subjects.push(subject.to_string());
        if subjects.iter().any(|g| g == "groups/admins") {
            return Ok(true);
        }
        let now = timefmt::now();
        let conn = self.conn();
        for s in &subjects {
            let found: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM group_members
                     WHERE group_id = ?1 AND member = ?2 AND role = 'manager'
                       AND (expire_time IS NULL OR expire_time > ?3)",
                    params![gid, s, now],
                    |r| r.get(0),
                )
                .optional()?;
            if found.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn create_group(&self, input: CreateGroupInput) -> Result<Group> {
        let id = bare_group_id(&input.id).to_string();
        ids::validate(&id)?;
        let display_name = if input.display_name.trim().is_empty() {
            id.clone()
        } else {
            input.display_name.trim().to_string()
        };
        let description = input.description.trim().to_string();
        let now = timefmt::now();
        {
            let conn = self.conn();
            let exists: Option<i64> = conn
                .query_row("SELECT 1 FROM groups WHERE id = ?1", params![id], |r| {
                    r.get(0)
                })
                .optional()?;
            if exists.is_some() {
                return Err(Error::AlreadyExists(format!("groups/{id} already exists")));
            }
            conn.execute(
                "INSERT INTO groups (id, display_name, description, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, display_name, description, now],
            )?;
        }
        self.invalidate_group_cache();
        Ok(Group {
            path: format!("groups/{id}"),
            id,
            display_name,
            description,
            create_time: now.clone(),
            update_time: now,
        })
    }

    pub fn list_groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, description, create_time, update_time
             FROM groups ORDER BY id ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_group)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_group(&self, raw_id: &str) -> Result<Group> {
        let id = bare_group_id(raw_id);
        let conn = self.conn();
        conn.query_row(
            "SELECT id, display_name, description, create_time, update_time
             FROM groups WHERE id = ?1",
            params![id],
            row_to_group,
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("groups/{id} not found")))
    }

    pub fn update_group(
        &self,
        raw_id: &str,
        display_name: Option<&str>,
        description: Option<&str>,
    ) -> Result<Group> {
        let id = bare_group_id(raw_id);
        let mut cur = self.get_group(id)?;
        if let Some(dn) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
            cur.display_name = dn.to_string();
        }
        if let Some(desc) = description {
            cur.description = desc.trim().to_string();
        }
        cur.update_time = timefmt::now();
        self.conn().execute(
            "UPDATE groups SET display_name = ?2, description = ?3, update_time = ?4 WHERE id = ?1",
            params![id, cur.display_name, cur.description, cur.update_time],
        )?;
        Ok(cur)
    }

    pub fn delete_group(&self, raw_id: &str) -> Result<()> {
        let id = bare_group_id(raw_id);
        if matches!(id, "admins" | "members" | "household" | "guests") {
            return Err(Error::FailedPrecondition(format!(
                "built-in group \"groups/{id}\" cannot be deleted"
            )));
        }
        let gpath = format!("groups/{id}");
        {
            let conn = self.conn();
            let changed = conn.execute("DELETE FROM groups WHERE id = ?1", params![id])?;
            if changed == 0 {
                return Err(Error::NotFound(format!("groups/{id} not found")));
            }
            conn.execute(
                "DELETE FROM group_members WHERE member = ?1",
                params![gpath],
            )?;
            conn.execute("DELETE FROM grants WHERE subject = ?1", params![gpath])?;
        }
        self.invalidate_group_cache();
        Ok(())
    }

    pub fn list_group_members(&self, raw_id: &str) -> Result<Vec<GroupMember>> {
        let id = bare_group_id(raw_id);
        let _ = self.get_group(id)?;
        let now = timefmt::now();
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT group_id, member, role, expire_time, create_time
             FROM group_members
             WHERE group_id = ?1 AND (expire_time IS NULL OR expire_time > ?2)
             ORDER BY member ASC",
        )?;
        let rows = stmt
            .query_map(params![id, now], row_to_member)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_group_member(
        &self,
        raw_group_id: &str,
        input: AddGroupMemberInput,
    ) -> Result<GroupMember> {
        let gid = bare_group_id(raw_group_id);
        let _ = self.get_group(gid)?;
        let member = validate_group_member_path(&input.member)?;
        let role = validate_member_role(input.role.as_deref())?;
        let expire_time = match input.expire_time.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(timefmt::normalize(raw)?),
            None => None,
        };
        let now = timefmt::now();
        {
            let conn = self.conn();
            if member.starts_with("groups/") {
                let child_id = bare_group_id(&member);
                let exists: Option<i64> = conn
                    .query_row("SELECT 1 FROM groups WHERE id = ?1", params![child_id], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if exists.is_none() {
                    return Err(Error::NotFound(format!("{member} not found")));
                }
                check_nesting_conn(&conn, gid, &member)?;
            }
            conn.execute(
                "INSERT INTO group_members (group_id, member, role, expire_time, create_time)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (group_id, member) DO UPDATE SET
                   role = excluded.role, expire_time = excluded.expire_time",
                params![gid, member, role, expire_time, now],
            )?;
        }
        self.invalidate_group_cache();
        Ok(GroupMember {
            group: format!("groups/{gid}"),
            group_id: gid.to_string(),
            member,
            role,
            expire_time,
            create_time: now,
        })
    }

    pub fn remove_group_member(&self, raw_group_id: &str, raw_member: &str) -> Result<()> {
        let gid = bare_group_id(raw_group_id);
        let member = validate_group_member_path(raw_member)?;
        let changed = self.conn().execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND member = ?2",
            params![gid, member],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!(
                "{member} is not a member of groups/{gid}"
            )));
        }
        self.invalidate_group_cache();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_groups_closure_cycle_rejection_and_expiry() {
        let store = Store::open_in_memory().unwrap();
        store
            .create_group(CreateGroupInput {
                id: "eng".into(),
                display_name: "Engineering".into(),
                description: String::new(),
            })
            .unwrap();
        store
            .create_group(CreateGroupInput {
                id: "backend".into(),
                display_name: "Backend".into(),
                description: String::new(),
            })
            .unwrap();
        store
            .add_group_member(
                "eng",
                AddGroupMemberInput {
                    member: "groups/backend".into(),
                    role: None,
                    expire_time: None,
                },
            )
            .unwrap();
        store
            .add_group_member(
                "backend",
                AddGroupMemberInput {
                    member: "people/alex".into(),
                    role: Some("manager".into()),
                    expire_time: None,
                },
            )
            .unwrap();

        let groups = store.resolve_groups("people/alex").unwrap();
        assert!(groups.contains(&"groups/backend".to_string()));
        assert!(groups.contains(&"groups/eng".to_string()));
        assert!(store.is_group_manager("people/alex", "backend").unwrap());

        // Cycle rejected
        let cyc = store.add_group_member(
            "backend",
            AddGroupMemberInput {
                member: "groups/eng".into(),
                role: None,
                expire_time: None,
            },
        );
        assert!(matches!(cyc, Err(Error::InvalidArgument(_))));

        // Expired membership ignored
        store
            .add_group_member(
                "eng",
                AddGroupMemberInput {
                    member: "apps/temp-bot".into(),
                    role: None,
                    expire_time: Some("2000-01-01T00:00:00Z".into()),
                },
            )
            .unwrap();
        assert!(store.resolve_groups("apps/temp-bot").unwrap().is_empty());
    }
}

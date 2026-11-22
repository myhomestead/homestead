//! Shares: an app's surface, shown to chosen people.
//!
//! An app publishes a share with the data its page needs (a snapshot) and
//! the files the page may show. Guests never touch records; they only see a
//! share's snapshot, its files, and can leave a response (a heart, an RSVP).

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS shares (
    id          TEXT PRIMARY KEY,
    app_id      TEXT NOT NULL,
    surface     TEXT NOT NULL,
    people      TEXT NOT NULL,
    data        TEXT NOT NULL,
    files       TEXT NOT NULL,
    create_time TEXT NOT NULL,
    update_time TEXT NOT NULL,
    expire_time TEXT,
    revoke_time TEXT
);
CREATE TABLE IF NOT EXISTS share_responses (
    share_id    TEXT NOT NULL,
    person      TEXT NOT NULL,
    response    TEXT NOT NULL,
    update_time TEXT NOT NULL,
    PRIMARY KEY (share_id, person)
);
"#;

pub const MAX_SHARE_DATA_BYTES: usize = 256 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Share {
    pub path: String,
    pub id: String,
    pub app: String,
    pub surface: String,
    pub people: Vec<String>,
    pub data: Value,
    pub files: Vec<String>,
    pub create_time: String,
    pub update_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoke_time: Option<String>,
}

impl Share {
    /// Whether `person` may open it right now.
    pub fn open_to(&self, person: &str) -> bool {
        self.revoke_time.is_none()
            && self
                .expire_time
                .as_deref()
                .is_none_or(|t| t > timefmt::now().as_str())
            && self.people.iter().any(|p| p == person)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Response {
    pub person: String,
    pub response: Value,
    pub update_time: String,
}

/// What an app sends to publish or update a share.
pub struct Publish<'a> {
    pub app_id: &'a str,
    pub surface: &'a str,
    pub id: Option<&'a str>,
    pub people: Vec<String>,
    pub data: Value,
    pub files: Vec<String>,
    pub expire_time: Option<String>,
}

fn row_to_share(r: &rusqlite::Row<'_>) -> rusqlite::Result<Share> {
    let id: String = r.get(0)?;
    let app: String = r.get(1)?;
    let people: String = r.get(3)?;
    let data: String = r.get(4)?;
    let files: String = r.get(5)?;
    Ok(Share {
        path: format!("shares/{id}"),
        id,
        app: format!("apps/{app}"),
        surface: r.get(2)?,
        people: serde_json::from_str(&people).unwrap_or_default(),
        data: serde_json::from_str(&data).unwrap_or(Value::Null),
        files: serde_json::from_str(&files).unwrap_or_default(),
        create_time: r.get(6)?,
        update_time: r.get(7)?,
        expire_time: r.get(8)?,
        revoke_time: r.get(9)?,
    })
}

const COLUMNS: &str =
    "id, app_id, surface, people, data, files, create_time, update_time, expire_time, revoke_time";

impl Store {
    /// Creates a share, or replaces the content of one this app owns.
    pub fn publish_share(&self, p: Publish<'_>) -> Result<Share> {
        let manifest = self.manifest(p.app_id)?.ok_or_else(|| {
            Error::FailedPrecondition(format!("apps/{} isn't installed", p.app_id))
        })?;
        if !manifest.surfaces.iter().any(|s| s.id == p.surface) {
            return Err(Error::invalid(format!(
                "apps/{} has no surface \"{}\" in its manifest",
                p.app_id, p.surface
            )));
        }
        if p.people.is_empty() {
            return Err(Error::invalid("a share needs at least one person"));
        }
        for person in &p.people {
            let pid = person
                .strip_prefix("people/")
                .ok_or_else(|| Error::invalid(format!("\"{person}\" isn't a person path")))?;
            self.get("people", pid)
                .ok()
                .filter(|r| r.delete_time.is_none())
                .ok_or_else(|| Error::NotFound(format!("{person} not found")))?;
        }
        for file in &p.files {
            let id = file
                .strip_prefix("blobs/")
                .ok_or_else(|| Error::invalid(format!("\"{file}\" isn't a file path")))?;
            self.blob(id)?;
        }
        let data = p.data.to_string();
        if data.len() > MAX_SHARE_DATA_BYTES {
            return Err(Error::invalid("share data can be at most 256 KB"));
        }
        let expire_time = p
            .expire_time
            .as_deref()
            .map(timefmt::normalize)
            .transpose()?;
        let now = timefmt::now();
        let people = serde_json::to_string(&p.people).expect("json");
        let files = serde_json::to_string(&p.files).expect("json");

        match p.id {
            Some(id) => {
                let existing = self.share(id)?;
                if existing.app != format!("apps/{}", p.app_id) {
                    return Err(Error::PermissionDenied(format!(
                        "shares/{id} belongs to another app"
                    )));
                }
                self.conn().execute(
                    "UPDATE shares SET surface = ?2, people = ?3, data = ?4, files = ?5,
                       update_time = ?6, expire_time = ?7 WHERE id = ?1",
                    params![id, p.surface, people, data, files, now, expire_time],
                )?;
                self.share(id)
            }
            None => {
                let id = ids::generate("sh");
                self.conn().execute(
                    &format!("INSERT INTO shares ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, NULL)"),
                    params![id, p.app_id, p.surface, people, data, files, now, expire_time],
                )?;
                self.share(&id)
            }
        }
    }

    pub fn share(&self, id: &str) -> Result<Share> {
        self.conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM shares WHERE id = ?1"),
                params![id],
                row_to_share,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("shares/{id} not found")))
    }

    /// Shares, optionally only one app's or only those including a person.
    pub fn shares(&self, app_id: Option<&str>, person: Option<&str>) -> Result<Vec<Share>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM shares WHERE (?1 IS NULL OR app_id = ?1) ORDER BY update_time DESC"
        ))?;
        let rows = stmt.query_map(params![app_id], row_to_share)?;
        let all: Vec<Share> = rows.collect::<std::result::Result<_, _>>()?;
        Ok(all
            .into_iter()
            .filter(|s| person.is_none_or(|p| s.people.iter().any(|x| x == p)))
            .collect())
    }

    pub fn revoke_share(&self, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE shares SET revoke_time = ?2 WHERE id = ?1 AND revoke_time IS NULL",
            params![id, timefmt::now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!(
                "shares/{id} not found or already revoked"
            )));
        }
        Ok(())
    }

    /// A person's response to a share, such as a heart or an RSVP. Each
    /// person has one response; a new one replaces it.
    pub fn respond_to_share(&self, id: &str, person: &str, response: &Value) -> Result<Response> {
        let share = self.share(id)?;
        if !share.open_to(person) {
            return Err(Error::PermissionDenied(
                "this page isn't shared with you".into(),
            ));
        }
        let text = response.to_string();
        if text.len() > MAX_RESPONSE_BYTES {
            return Err(Error::invalid("a response can be at most 4 KB"));
        }
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO share_responses (share_id, person, response, update_time) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (share_id, person) DO UPDATE SET response = excluded.response,
               update_time = excluded.update_time",
            params![id, person, text, now],
        )?;
        Ok(Response {
            person: person.into(),
            response: response.clone(),
            update_time: now,
        })
    }

    pub fn share_responses(&self, id: &str) -> Result<Vec<Response>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT person, response, update_time FROM share_responses WHERE share_id = ?1 ORDER BY update_time",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            let response: String = r.get(1)?;
            Ok(Response {
                person: r.get(0)?,
                response: serde_json::from_str(&response).unwrap_or(Value::Null),
                update_time: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

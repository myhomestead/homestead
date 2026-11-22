//! Notifications: the outbox of messages apps want people to get.
//!
//! The default channel is `link`: the message waits in the outbox, and a
//! family member copies it into whatever they already use to message that
//! person. Email goes out on its own when the Homestead has SMTP settings
//! and the person has an email address. Push and SMS will come with the
//! front door; until then those people fall back to `link`.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS notifications (
    id          TEXT PRIMARY KEY,
    person      TEXT NOT NULL,
    app_id      TEXT NOT NULL,
    message     TEXT NOT NULL,
    link        TEXT,
    channel     TEXT NOT NULL,
    state       TEXT NOT NULL,
    create_time TEXT NOT NULL,
    sent_time   TEXT,
    error       TEXT
);
CREATE INDEX IF NOT EXISTS notifications_by_state ON notifications (state, create_time);
"#;

/// Messages one app may send one person in 24 hours.
pub const DAILY_LIMIT: i64 = 20;
pub const MAX_MESSAGE_CHARS: usize = 500;

#[derive(Debug, Clone, Serialize)]
pub struct Notification {
    pub path: String,
    pub id: String,
    pub person: String,
    pub app: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// `link` or `email`.
    pub channel: String,
    /// `pending` (waiting to be copied or sent), `sent` or `failed`.
    pub state: String,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// SMTP settings. The password is never returned once saved.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EmailSettings {
    pub smtp_host: String,
    #[serde(default = "default_port")]
    pub smtp_port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default, skip_serializing)]
    pub password: String,
    pub from_address: String,
}

fn default_port() -> u16 {
    587
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Notification> {
    let id: String = r.get(0)?;
    let app: String = r.get(2)?;
    Ok(Notification {
        path: format!("notifications/{id}"),
        id,
        person: r.get(1)?,
        app: format!("apps/{app}"),
        message: r.get(3)?,
        link: r.get(4)?,
        channel: r.get(5)?,
        state: r.get(6)?,
        create_time: r.get(7)?,
        sent_time: r.get(8)?,
        error: r.get(9)?,
    })
}

const COLUMNS: &str =
    "id, person, app_id, message, link, channel, state, create_time, sent_time, error";

impl Store {
    pub fn email_settings(&self) -> Result<Option<EmailSettings>> {
        self.setting("email_settings")?
            .map(|s| serde_json::from_str(&s).map_err(|e| Error::Internal(e.to_string())))
            .transpose()
    }

    /// Saves SMTP settings. An empty password keeps the saved one.
    pub fn set_email_settings(&self, mut s: EmailSettings) -> Result<EmailSettings> {
        if s.smtp_host.trim().is_empty() || !s.from_address.contains('@') {
            return Err(Error::invalid("smtp_host and a from_address are required"));
        }
        if s.password.is_empty() {
            if let Some(old) = self.email_settings()? {
                s.password = old.password;
            }
        }
        #[derive(Serialize)]
        struct Stored<'a> {
            #[serde(flatten)]
            s: &'a EmailSettings,
            password: &'a str,
        }
        let json = serde_json::to_string(&Stored {
            s: &s,
            password: &s.password,
        })
        .expect("json");
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES ('email_settings', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![json],
        )?;
        Ok(s)
    }

    pub fn clear_email_settings(&self) -> Result<()> {
        self.conn()
            .execute("DELETE FROM settings WHERE key = 'email_settings'", [])?;
        Ok(())
    }

    /// Queues a message for a person, choosing the channel.
    pub fn queue_notification(
        &self,
        app_id: &str,
        person: &str,
        message: &str,
        link: Option<&str>,
    ) -> Result<Notification> {
        let message = message.trim();
        if message.is_empty() || message.chars().count() > MAX_MESSAGE_CHARS {
            return Err(Error::invalid("a message must be 1-500 characters"));
        }
        let pid = person
            .strip_prefix("people/")
            .ok_or_else(|| Error::invalid(format!("\"{person}\" isn't a person path")))?;
        let record = self
            .get("people", pid)
            .ok()
            .filter(|r| r.delete_time.is_none())
            .ok_or_else(|| Error::NotFound(format!("{person} not found")))?;
        let since = timefmt::after(-24 * 3600);
        let recent: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM notifications WHERE app_id = ?1 AND person = ?2 AND create_time > ?3",
            params![app_id, person, since],
            |r| r.get(0),
        )?;
        if recent >= DAILY_LIMIT {
            return Err(Error::ResourceExhausted(format!(
                "apps/{app_id} has sent {person} {DAILY_LIMIT} messages today"
            )));
        }
        let has_email = record
            .data
            .get("email")
            .and_then(|v| v.as_str())
            .is_some_and(|e| e.contains('@'));
        let channel = if has_email && self.email_settings()?.is_some() {
            "email"
        } else {
            "link"
        };
        let id = ids::generate("nt");
        let now = timefmt::now();
        self.conn().execute(
            &format!("INSERT INTO notifications ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, NULL, NULL)"),
            params![id, person, app_id, message, link, channel, now],
        )?;
        self.notification(&id)
    }

    pub fn notification(&self, id: &str) -> Result<Notification> {
        self.conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM notifications WHERE id = ?1"),
                params![id],
                row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("notifications/{id} not found")))
    }

    /// Newest first, optionally only one person's or one state.
    pub fn notifications(
        &self,
        person: Option<&str>,
        state: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Notification>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM notifications
             WHERE (?1 IS NULL OR person = ?1) AND (?2 IS NULL OR state = ?2)
             ORDER BY create_time DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![person, state, limit.clamp(1, 500)], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn mark_notification(
        &self,
        id: &str,
        sent: bool,
        error: Option<&str>,
    ) -> Result<Notification> {
        self.notification(id)?;
        self.conn().execute(
            "UPDATE notifications SET state = ?2, sent_time = ?3, error = ?4 WHERE id = ?1",
            params![
                id,
                if sent { "sent" } else { "failed" },
                timefmt::now(),
                error
            ],
        )?;
        self.notification(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn queues_by_link_until_email_is_set_up_and_limits_volume() {
        let store = Store::open_in_memory().unwrap();
        store
            .create(
                "people",
                Some("june"),
                json!({"display_name": "June", "role": "guest", "email": "june@example.com"}),
                "a",
            )
            .unwrap();
        let n = store
            .queue_notification("digest", "people/june", "New photos", Some("http://x"))
            .unwrap();
        assert_eq!(n.channel, "link");
        assert_eq!(n.state, "pending");

        store
            .set_email_settings(EmailSettings {
                smtp_host: "smtp.example.com".into(),
                smtp_port: 587,
                username: "u".into(),
                password: "secret".into(),
                from_address: "home@example.com".into(),
            })
            .unwrap();
        let n = store
            .queue_notification("digest", "people/june", "More photos", None)
            .unwrap();
        assert_eq!(n.channel, "email");
        let shown = serde_json::to_value(store.email_settings().unwrap().unwrap()).unwrap();
        assert!(shown.get("password").is_none());
        assert_eq!(store.email_settings().unwrap().unwrap().password, "secret");

        for _ in 0..(DAILY_LIMIT - 2) {
            store
                .queue_notification("digest", "people/june", "x", None)
                .unwrap();
        }
        assert!(matches!(
            store.queue_notification("digest", "people/june", "x", None),
            Err(Error::ResourceExhausted(_))
        ));
        assert!(store
            .queue_notification("digest", "people/nobody", "x", None)
            .is_err());
        store.mark_notification(&n.id, true, None).unwrap();
        assert_eq!(
            store.notifications(None, Some("sent"), 10).unwrap().len(),
            1
        );
    }
}

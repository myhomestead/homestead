//! The front door: a relay that lets people reach a Homestead from anywhere
//! without being able to read what passes through it.
//!
//! - A hub keeps one **control connection** open to the relay. It proves it
//!   holds the key for its name by signing a challenge, so a name can't be
//!   taken over.
//! - Browsers connect to the relay's **public TLS port** with a name like
//!   `ellis.front.example` (or `chores.apps.ellis.front.example`). The relay
//!   reads only the server name from the TLS ClientHello, asks the hub over
//!   the control connection to dial back a **data connection**, and splices
//!   the two. TLS ends at the hub, which holds the certificates, so the relay
//!   sees only encrypted bytes.
//! - The **plain HTTP port** is routed the same way by `Host`, so the hub can
//!   answer ACME HTTP-01 challenges for its own certificates and redirect
//!   everything else to HTTPS.
//!
//! The hub-facing protocol is newline-delimited JSON:
//!
//! ```text
//! hub → relay  {"hello": 1}
//! relay → hub  {"challenge": "…", "domain": "front.example"}
//! hub → relay  {"name": "ellis", "public_key": "<b64>", "signature": "<b64>"}
//! relay → hub  {"ok": true, "host": "ellis.front.example"}   or {"error": "…"}
//! relay → hub  {"open": "<id>"}            per visitor; {"ping": 1} every 30 s
//! hub → relay  {"pong": 1}
//!
//! data connection, hub → relay: {"data": "<id>"}
//! relay → hub: {"client": "203.0.113.9:51000", "port": 443}, then raw bytes
//! ```
//!
//! The signature covers `homestead-relay-v1:{challenge}:{name}`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

/// How long a visitor waits for the hub to dial back.
const DIAL_BACK: Duration = Duration::from_secs(10);
/// How long a visitor has to send its ClientHello or request head.
const FIRST_BYTES: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(30);
/// Visitors waiting on one hub at once.
const MAX_PENDING_PER_HUB: usize = 256;
const MAX_LINE: usize = 4096;

/// Names nobody can claim.
const RESERVED: &[&str] = &[
    "www",
    "relay",
    "api",
    "admin",
    "apps",
    "mail",
    "front",
    "door",
    "homestead",
    "status",
    "help",
    "support",
];

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// What the hub signs to prove it holds the key for `name`.
pub fn signed_message(challenge: &str, name: &str) -> String {
    format!("homestead-relay-v1:{challenge}:{name}")
}

pub fn valid_name(name: &str) -> bool {
    (3..=30).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !RESERVED.contains(&name)
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The domain hubs get names under, such as `front.example`.
    pub domain: String,
    /// Where names and their keys are kept (JSON).
    pub registry: PathBuf,
    /// If set, only this public key (base64) may claim names: a relay made
    /// for one Homestead.
    pub owner_key: Option<String>,
}

struct Pending {
    visitor: TcpStream,
    first: Vec<u8>,
    client: SocketAddr,
    port: u16,
}

struct HubLink {
    opens: mpsc::Sender<String>,
}

#[derive(Default)]
struct Inner {
    /// Connected hubs by name.
    hubs: HashMap<String, HubLink>,
    /// Visitors waiting for their hub to dial back, by connection ID.
    pending: HashMap<String, (String, Pending)>,
}

/// A running relay. Cheap to clone.
#[derive(Clone)]
pub struct Relay {
    config: Arc<Config>,
    inner: Arc<Mutex<Inner>>,
    registry: Arc<Mutex<HashMap<String, String>>>,
}

impl Relay {
    pub fn new(config: Config) -> std::io::Result<Relay> {
        let registry = match std::fs::read_to_string(&config.registry) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Relay {
            config: Arc::new(config),
            inner: Arc::default(),
            registry: Arc::new(Mutex::new(registry)),
        })
    }

    /// Names of hubs connected now.
    pub fn connected(&self) -> Vec<String> {
        let mut v: Vec<_> = self
            .inner
            .lock()
            .expect("relay lock")
            .hubs
            .keys()
            .cloned()
            .collect();
        v.sort();
        v
    }

    /// Serves hubs (control and data connections) on `listener`.
    pub async fn serve_hubs(self, listener: TcpListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let _ = relay.hub_connection(stream).await;
            });
        }
    }

    /// Serves visitors' TLS connections on `listener` (port 443 in production).
    pub async fn serve_tls(self, listener: TcpListener) {
        self.serve_public(listener, 443).await
    }

    /// Serves visitors' plain HTTP on `listener` (port 80): ACME challenges
    /// and redirects, answered by the hub.
    pub async fn serve_http(self, listener: TcpListener) {
        self.serve_public(listener, 80).await
    }

    async fn serve_public(self, listener: TcpListener, port: u16) {
        loop {
            let Ok((stream, client)) = listener.accept().await else {
                continue;
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let _ = relay.visitor(stream, client, port).await;
            });
        }
    }

    async fn visitor(
        &self,
        mut stream: TcpStream,
        client: SocketAddr,
        port: u16,
    ) -> std::io::Result<()> {
        let mut first = Vec::with_capacity(2048);
        let host = tokio::time::timeout(FIRST_BYTES, async {
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).await?;
                if n == 0 {
                    return Ok::<_, std::io::Error>(None);
                }
                first.extend_from_slice(&buf[..n]);
                let found = if port == 443 {
                    sni(&first)
                } else {
                    http_host(&first)
                };
                match found {
                    Parsed::Host(h) => return Ok(Some(h)),
                    Parsed::Invalid => return Ok(None),
                    Parsed::NeedMore if first.len() > 16 * 1024 => return Ok(None),
                    Parsed::NeedMore => {}
                }
            }
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "slow visitor"))??;
        let Some(host) = host else { return Ok(()) };
        let Some(name) = self.name_for(&host) else {
            if port == 80 {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
            }
            return Ok(());
        };
        let id = random_id();
        let opens = {
            let mut inner = self.inner.lock().expect("relay lock");
            let waiting = inner.pending.values().filter(|(n, _)| n == &name).count();
            match inner.hubs.get(&name).map(|l| l.opens.clone()) {
                Some(opens) if waiting < MAX_PENDING_PER_HUB => {
                    inner.pending.insert(
                        id.clone(),
                        (
                            name.clone(),
                            Pending {
                                visitor: stream,
                                first,
                                client,
                                port,
                            },
                        ),
                    );
                    Ok(opens)
                }
                Some(_) => return Ok(()),
                None => Err(stream),
            }
        };
        let opens = match opens {
            Ok(o) => o,
            Err(mut stream) => {
                if port == 80 {
                    let _ = stream
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\nThis Homestead isn't connected right now.\n")
                        .await;
                }
                return Ok(());
            }
        };
        if opens.send(id.clone()).await.is_err() {
            self.inner.lock().expect("relay lock").pending.remove(&id);
            return Ok(());
        }
        // Drop the visitor if the hub doesn't dial back in time.
        let inner = self.inner.clone();
        tokio::spawn(async move {
            tokio::time::sleep(DIAL_BACK).await;
            inner.lock().expect("relay lock").pending.remove(&id);
        });
        Ok(())
    }

    /// `ellis.front.example` and `x.apps.ellis.front.example` both belong
    /// to `ellis`.
    fn name_for(&self, host: &str) -> Option<String> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let host = host.split(':').next().unwrap_or("");
        let rest = host.strip_suffix(&format!(".{}", self.config.domain))?;
        let name = rest.rsplit('.').next()?;
        valid_name(name).then(|| name.to_string())
    }

    async fn hub_connection(&self, stream: TcpStream) -> std::io::Result<()> {
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read);
        let first = read_line(&mut lines).await?;
        if let Some(id) = first.get("data").and_then(Value::as_str) {
            let pending = self.inner.lock().expect("relay lock").pending.remove(id);
            let Some((_, mut p)) = pending else {
                return Ok(());
            };
            let header = json!({"client": p.client.to_string(), "port": p.port});
            write.write_all(format!("{header}\n").as_bytes()).await?;
            write.write_all(&p.first).await?;
            // Anything the hub sent after its first line was already buffered.
            let buffered = lines.buffer().to_vec();
            if !buffered.is_empty() {
                p.visitor.write_all(&buffered).await?;
            }
            let mut hub = lines
                .into_inner()
                .reunite(write)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let _ = tokio::io::copy_bidirectional(&mut p.visitor, &mut hub).await;
            return Ok(());
        }
        if first.get("hello").is_none() {
            return Ok(());
        }
        let challenge = random_id();
        send(
            &mut write,
            &json!({"challenge": challenge, "domain": self.config.domain}),
        )
        .await?;
        let claim = read_line(&mut lines).await?;
        let name = match self.check_claim(&challenge, &claim) {
            Ok(name) => name,
            Err(why) => {
                send(&mut write, &json!({"error": why})).await?;
                return Ok(());
            }
        };
        let (tx, mut rx) = mpsc::channel::<String>(MAX_PENDING_PER_HUB);
        let (gone_tx, mut gone_rx) = oneshot::channel::<()>();
        {
            let mut inner = self.inner.lock().expect("relay lock");
            // A newer connection for the same name replaces the old one.
            inner
                .hubs
                .insert(name.clone(), HubLink { opens: tx.clone() });
        }
        send(
            &mut write,
            &json!({"ok": true, "host": format!("{name}.{}", self.config.domain)}),
        )
        .await?;

        // Read pongs; notice when the hub goes away.
        tokio::spawn(async move {
            while read_line(&mut lines).await.is_ok() {}
            let _ = gone_tx.send(());
        });
        let mut ping = tokio::time::interval(PING_EVERY);
        let result = loop {
            tokio::select! {
                id = rx.recv() => match id {
                    Some(id) => if let Err(e) = send(&mut write, &json!({"open": id})).await { break Err(e) },
                    None => break Ok(()),
                },
                _ = ping.tick() => if let Err(e) = send(&mut write, &json!({"ping": 1})).await { break Err(e) },
                _ = &mut gone_rx => break Ok(()),
            }
        };
        let mut inner = self.inner.lock().expect("relay lock");
        if inner
            .hubs
            .get(&name)
            .is_some_and(|l| l.opens.same_channel(&tx))
        {
            inner.hubs.remove(&name);
        }
        result
    }

    fn check_claim(&self, challenge: &str, claim: &Value) -> Result<String, String> {
        let s = |k: &str| {
            claim
                .get(k)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{k} is required"))
        };
        let name = s("name")?.to_string();
        if !valid_name(&name) {
            return Err("names are 3-30 lowercase letters, digits and single hyphens".into());
        }
        let decode = |v: &str| {
            base64::engine::general_purpose::STANDARD
                .decode(v)
                .map_err(|_| "bad base64".to_string())
        };
        let key_bytes: [u8; 32] = decode(s("public_key")?)?
            .try_into()
            .map_err(|_| "bad public key")?;
        let sig_bytes: [u8; 64] = decode(s("signature")?)?
            .try_into()
            .map_err(|_| "bad signature")?;
        let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| "bad public key")?;
        key.verify(
            signed_message(challenge, &name).as_bytes(),
            &Signature::from_bytes(&sig_bytes),
        )
        .map_err(|_| "the signature doesn't match")?;
        let public = b64(&key_bytes);
        if self
            .config
            .owner_key
            .as_ref()
            .is_some_and(|owner| *owner != public)
        {
            return Err("this front door belongs to another Homestead".into());
        }
        let mut registry = self.registry.lock().expect("registry lock");
        match registry.get(&name) {
            Some(owner) if *owner != public => {
                return Err(format!("{name} belongs to another Homestead"))
            }
            Some(_) => {}
            None => {
                registry.insert(name.clone(), public);
                let text = serde_json::to_string_pretty(&*registry).expect("json");
                std::fs::write(&self.config.registry, text)
                    .map_err(|e| format!("couldn't save the name: {e}"))?;
            }
        }
        Ok(name)
    }
}

async fn send(w: &mut (impl AsyncWrite + Unpin), v: &Value) -> std::io::Result<()> {
    w.write_all(format!("{v}\n").as_bytes()).await
}

/// Reads one JSON line, refusing long ones.
pub async fn read_line<R: AsyncRead + Unpin>(r: &mut BufReader<R>) -> std::io::Result<Value> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                line.extend_from_slice(&buf[..i]);
                r.consume(i + 1);
                break;
            }
            None => {
                let n = buf.len();
                line.extend_from_slice(buf);
                r.consume(n);
            }
        }
        if line.len() > MAX_LINE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "line too long",
            ));
        }
    }
    serde_json::from_slice(&line)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn random_id() -> String {
    use rand::Rng;
    let bytes: [u8; 16] = rand::thread_rng().gen();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Host(String),
    NeedMore,
    Invalid,
}

/// The server name from a TLS ClientHello, which is all the relay reads.
pub fn sni(data: &[u8]) -> Parsed {
    // TLS record: type 22 (handshake), version, length.
    if data.len() < 5 {
        return Parsed::NeedMore;
    }
    if data[0] != 22 {
        return Parsed::Invalid;
    }
    let record_len = u16::from_be_bytes([data[3], data[4]]) as usize;
    if data.len() < 5 + record_len {
        return Parsed::NeedMore;
    }
    let mut p = Reader {
        data: &data[5..5 + record_len],
        at: 0,
    };
    let mut parse = || -> Option<Option<String>> {
        if p.u8()? != 1 {
            return None; // not a ClientHello
        }
        let len = p.u24()?;
        let mut h = Reader {
            data: p.take(len)?,
            at: 0,
        };
        h.take(2 + 32)?; // version, random
        let sid = h.u8()? as usize;
        h.take(sid)?;
        let suites = h.u16()? as usize;
        h.take(suites)?;
        let comp = h.u8()? as usize;
        h.take(comp)?;
        if h.at == h.data.len() {
            return Some(None);
        }
        let ext_len = h.u16()? as usize;
        let mut e = Reader {
            data: h.take(ext_len)?,
            at: 0,
        };
        while e.at < e.data.len() {
            let kind = e.u16()?;
            let len = e.u16()? as usize;
            let body = e.take(len)?;
            if kind == 0 {
                let mut s = Reader { data: body, at: 0 };
                let list = s.u16()? as usize;
                let mut l = Reader {
                    data: s.take(list)?,
                    at: 0,
                };
                while l.at < l.data.len() {
                    let t = l.u8()?;
                    let n = l.u16()? as usize;
                    let name = l.take(n)?;
                    if t == 0 {
                        return Some(std::str::from_utf8(name).ok().map(str::to_string));
                    }
                }
            }
        }
        Some(None)
    };
    match parse() {
        Some(Some(host)) => Parsed::Host(host),
        _ => Parsed::Invalid,
    }
}

/// The `Host` header from an HTTP/1 request head.
pub fn http_host(data: &[u8]) -> Parsed {
    let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if data.len() > 8192 {
            Parsed::Invalid
        } else {
            Parsed::NeedMore
        };
    };
    let Ok(head) = std::str::from_utf8(&data[..end]) else {
        return Parsed::Invalid;
    };
    head.lines()
        .skip(1)
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("host")
                .then(|| v.trim().to_string())
        })
        .map_or(Parsed::Invalid, Parsed::Host)
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(out)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u24(&mut self) -> Option<usize> {
        let b = self.take(3)?;
        Some(((b[0] as usize) << 16) | ((b[1] as usize) << 8) | b[2] as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_name("ellis"));
        assert!(valid_name("the-ellis-family"));
        assert!(!valid_name("ab"));
        assert!(!valid_name("Ellis"));
        assert!(!valid_name("www"));
        assert!(!valid_name("a--b"));
        assert!(!valid_name("ellis-"));
        assert!(!valid_name("1ellis"));
    }

    #[test]
    fn http_host_header() {
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nHost: ellis.front.example\r\n\r\n"),
            Parsed::Host("ellis.front.example".into())
        );
        assert_eq!(http_host(b"GET / HTTP/1.1\r\nHost: x"), Parsed::NeedMore);
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nUser-Agent: x\r\n\r\n"),
            Parsed::Invalid
        );
    }

    #[test]
    fn sni_from_a_real_client_hello() {
        // A minimal ClientHello with server_name "ellis.front.example".
        let host = b"ellis.front.example";
        let mut sni_ext = vec![];
        sni_ext.extend_from_slice(&((host.len() + 3) as u16).to_be_bytes());
        sni_ext.push(0);
        sni_ext.extend_from_slice(&(host.len() as u16).to_be_bytes());
        sni_ext.extend_from_slice(host);
        let mut exts = vec![0, 0];
        exts.extend_from_slice(&(sni_ext.len() as u16).to_be_bytes());
        exts.extend_from_slice(&sni_ext);
        let mut hello = vec![3, 3];
        hello.extend_from_slice(&[0; 32]);
        hello.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
        hello.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        hello.extend_from_slice(&exts);
        let mut hs = vec![1];
        hs.extend_from_slice(&(hello.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&hello);
        let mut rec = vec![22, 3, 1];
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        assert_eq!(sni(&rec), Parsed::Host("ellis.front.example".into()));
        assert_eq!(sni(&rec[..10]), Parsed::NeedMore);
        assert_eq!(sni(b"GET / HTTP/1.1"), Parsed::Invalid);
    }

    #[test]
    fn hosts_map_to_names() {
        let r = Relay::new(Config {
            domain: "front.example".into(),
            registry: "/nonexistent/x.json".into(),
            owner_key: None,
        })
        .unwrap();
        assert_eq!(r.name_for("ellis.front.example"), Some("ellis".into()));
        assert_eq!(
            r.name_for("chores.apps.ellis.front.example"),
            Some("ellis".into())
        );
        assert_eq!(r.name_for("Ellis.Front.Example:443"), Some("ellis".into()));
        assert_eq!(r.name_for("front.example"), None);
        assert_eq!(r.name_for("ellis.elsewhere.example"), None);
    }
}

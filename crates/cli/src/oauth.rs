//! `homestead login`: sign in through your Homestead in a browser, the same
//! way agents connect (OAuth with PKCE and a loopback redirect).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use base64::Engine;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::Digest;

use crate::{Config, Result};

const CLIENT_NAME: &str = "Homestead command line";

fn random() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                Ok(b) => {
                    out.push(b);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .build()
}

fn post_form(hub: &str, path: &str, body: &str) -> Result<Value> {
    match agent()
        .post(&format!("{hub}{path}"))
        .set("content-type", "application/x-www-form-urlencoded")
        .send_string(body)
    {
        Ok(r) => r.into_json().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = r.into_json().unwrap_or(Value::Null);
            Err(format!(
                "{code}: {}",
                v["error_description"]
                    .as_str()
                    .or(v["error"].as_str())
                    .unwrap_or("sign-in failed")
            ))
        }
        Err(e) => Err(format!("can't reach {hub}: {e}")),
    }
}

fn tokens_into(config: &mut Config, v: &Value) -> Result<()> {
    config.token = v["access_token"]
        .as_str()
        .ok_or("no access token came back")?
        .to_string();
    config.refresh_token = v["refresh_token"].as_str().map(str::to_string);
    Ok(())
}

/// Signs in through the browser. `open` is given the address to visit; the
/// CLI tries to open a browser and prints it either way.
pub fn login(hub: &str, open: impl FnOnce(&str)) -> Result<Config> {
    let hub = hub.trim_end_matches('/').to_string();
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("can't listen locally: {e}"))?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr().map_err(|e| e.to_string())?.port()
    );

    let client = match agent()
        .post(&format!("{hub}/oauth/register"))
        .send_json(json!({
            "client_name": CLIENT_NAME,
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_method": "none",
        })) {
        Ok(r) => r.into_json::<Value>().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!(
            "{code}: this Homestead doesn't support signing in from the command line; use --token"
        ))
        }
        Err(e) => return Err(format!("can't reach {hub}: {e}")),
    };
    let client_id = client["client_id"]
        .as_str()
        .ok_or("registration returned no client id")?
        .to_string();

    let verifier = random();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let state = random();
    let resource = format!("{hub}/mcp");
    let url = format!(
        "{hub}/oauth/authorize?{}",
        form(&[
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("scope", "build"),
            ("resource", &resource),
        ])
    );
    open(&url);

    let params = wait_for_redirect(&listener)?;
    let get = |k: &str| {
        params
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    if get("state") != Some(state.as_str()) {
        return Err("sign-in came back for a different request; try again".into());
    }
    if let Some(err) = get("error") {
        return Err(match err {
            "access_denied" => "you chose not to connect".to_string(),
            other => format!("sign-in failed: {other}"),
        });
    }
    if get("iss").is_some_and(|iss| iss != hub) {
        return Err("sign-in came back from a different Homestead".into());
    }
    let code = get("code").ok_or("sign-in came back without a code")?;
    let v = post_form(
        &hub,
        "/oauth/token",
        &form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &client_id),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("resource", &resource),
        ]),
    )?;
    let mut config = Config {
        hub,
        client_id: Some(client_id),
        ..Config::default()
    };
    tokens_into(&mut config, &v)?;
    Ok(config)
}

/// Waits for the browser to land on the loopback redirect, answers it, and
/// returns its query parameters.
fn wait_for_redirect(listener: &TcpListener) -> Result<Vec<(String, String)>> {
    loop {
        let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).is_err() {
            continue;
        }
        let target = line.split_whitespace().nth(1).unwrap_or("");
        let Some(query) = target.strip_prefix("/callback?") else {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            continue;
        };
        let params: Vec<(String, String)> = query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .map(|(k, v)| (decode(k), decode(v)))
            .collect();
        let ok = params.iter().any(|(k, _)| k == "code");
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>Homestead</title><body style=\"font-family:system-ui;margin:4rem auto;max-width:28rem\"><h1>{}</h1><p>You can close this tab and go back to the terminal.</p>",
            if ok { "Signed in" } else { "Not signed in" }
        );
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                page.len()
            )
            .as_bytes(),
        );
        return Ok(params);
    }
}

/// Trades the saved refresh token for fresh tokens.
pub fn refresh(config: &mut Config) -> Result<()> {
    let (Some(client_id), Some(refresh)) = (config.client_id.clone(), config.refresh_token.clone())
    else {
        return Err("signed out; run `homestead login` again".into());
    };
    let v = post_form(
        &config.hub,
        "/oauth/token",
        &form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ]),
    )
    .map_err(|_| "your sign-in has ended; run `homestead login` again".to_string())?;
    tokens_into(config, &v)
}

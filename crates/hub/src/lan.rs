//! Home Wi-Fi discovery: LAN IP detection and a minimal RFC 6762 mDNS
//! responder so phones on the same Wi-Fi can open `<name>.local:<port>` and
//! `<app>--<name>.local:<port>` with zero router or DNS setup.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;

use crate::Hub;

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

/// Best-effort detection of this computer's primary LAN IPv4 address without
/// sending any network traffic.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Connecting a UDP socket only consults the local routing table; no packets are sent.
    for target in ["192.0.2.1:80", "10.255.255.254:80", "8.8.8.8:80"] {
        if sock.connect(target).is_ok() {
            if let Ok(std::net::SocketAddr::V4(v4)) = sock.local_addr() {
                let ip = *v4.ip();
                if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() {
                    return Some(ip);
                }
            }
        }
    }
    None
}

/// Converts a Homestead display name (e.g. `"Ellis Homestead"`) into a clean
/// single-label mDNS host (`"ellis-homestead"`). Guarantees no `--` appears
/// so `<app>--<slug>.local` never collides with the hub name.
pub fn mdns_slug(display_name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in display_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() || !trimmed.starts_with(|c: char| c.is_ascii_alphabetic()) {
        "homestead".to_string()
    } else {
        trimmed
    }
}

/// Returns the `.local` host (e.g. `"ellis-homestead.local"`) for a hub.
pub fn mdns_host(hub: &Hub) -> String {
    let name = hub
        .store
        .setting("homestead_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "homestead".into());
    format!("{}.local", mdns_slug(&name))
}

/// Spawns a best-effort IPv4 mDNS responder answering `A` queries for
/// `<slug>.local` and `<app>--<slug>.local` (for installed apps with pages).
/// Silently exits if port 5353 cannot be bound on this OS/container.
pub fn spawn_mdns_responder(hub: Arc<Hub>, ip: Ipv4Addr) {
    tokio::task::spawn_blocking(move || {
        let Ok(sock) = bind_mdns_socket() else {
            return;
        };
        let mut buf = [0u8; 1500];
        let dest = SocketAddrV4::new(MDNS_ADDR, MDNS_PORT);
        loop {
            let Ok((n, _peer)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let packet = &buf[..n];
            let host = mdns_host(&hub);
            let apps = hub.store.apps().unwrap_or_default();
            let valid_names: Vec<String> = std::iter::once(host.clone())
                .chain(apps.into_iter().filter_map(|a| {
                    let has_pages = hub
                        .store
                        .manifest(&a.id)
                        .ok()
                        .flatten()
                        .and_then(|m| m.pages)
                        .is_some();
                    has_pages.then(|| format!("{}--{host}", a.id))
                }))
                .collect();
            for qname in extract_a_queries(packet) {
                let lower = qname.to_ascii_lowercase();
                if let Some(matched) = valid_names.iter().find(|v| v.as_str() == lower) {
                    if let Some(resp) = build_a_response(matched, ip) {
                        let _ = sock.send_to(&resp, dest);
                    }
                }
            }
        }
    });
}

fn bind_mdns_socket() -> std::io::Result<UdpSocket> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT))?;
    sock.join_multicast_v4(&MDNS_ADDR, &Ipv4Addr::UNSPECIFIED)?;
    Ok(sock)
}

/// Extracts queried hostnames for `A` (type 1) or `ANY` (type 255) records
/// from an mDNS query packet (`QR == 0`).
pub(crate) fn extract_a_queries(packet: &[u8]) -> Vec<String> {
    if packet.len() < 12 {
        return Vec::new();
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    // Ignore responses (QR bit 15 == 1).
    if flags & 0x8000 != 0 {
        return Vec::new();
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let mut offset = 12;
    let mut out = Vec::new();
    for _ in 0..qdcount.min(32) {
        let Some((name, next)) = read_dns_name(packet, offset) else {
            break;
        };
        if next + 4 > packet.len() {
            break;
        }
        let qtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let qclass = u16::from_be_bytes([packet[next + 2], packet[next + 3]]) & 0x7FFF;
        offset = next + 4;
        if qclass == 1 && (qtype == 1 || qtype == 255) && !name.is_empty() {
            out.push(name);
        }
    }
    out
}

fn read_dns_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut steps = 0;
    loop {
        steps += 1;
        if steps > 64 || pos >= packet.len() {
            return None;
        }
        let len = packet[pos];
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= packet.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (packet[pos + 1] as usize);
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            continue;
        }
        let label_len = len as usize;
        pos += 1;
        if pos + label_len > packet.len() {
            return None;
        }
        let label = std::str::from_utf8(&packet[pos..pos + label_len]).ok()?;
        labels.push(label);
        pos += label_len;
    }
    Some((labels.join("."), end_pos))
}

/// Builds an RFC 6762 authoritative mDNS response with a single `A` record.
pub(crate) fn build_a_response(host: &str, ip: Ipv4Addr) -> Option<Vec<u8>> {
    let mut pkt = Vec::with_capacity(64);
    // Header: ID=0, Flags=0x8400 (QR=1, AA=1), QD=0, AN=1, NS=0, AR=0
    pkt.extend_from_slice(&[0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]);
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&1u16.to_be_bytes()); // TYPE A
    pkt.extend_from_slice(&0x8001u16.to_be_bytes()); // CLASS IN + cache-flush bit
    pkt.extend_from_slice(&120u32.to_be_bytes()); // TTL 120s
    pkt.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH 4
    pkt.extend_from_slice(&ip.octets());
    Some(pkt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_slug_sanitizes_and_avoids_double_dash() {
        assert_eq!(mdns_slug("Ellis Homestead"), "ellis-homestead");
        assert_eq!(mdns_slug("Mom's -- Home!"), "mom-s-home");
        assert_eq!(mdns_slug("1234"), "homestead");
        assert_eq!(mdns_slug("   "), "homestead");
        assert!(!mdns_slug("A---B   C").contains("--"));
    }

    #[test]
    fn mdns_query_parse_and_response_build() {
        // Build a minimal A query for chores--ellis-homestead.local
        let mut q = vec![
            0x00, 0x00, // ID
            0x00, 0x00, // Standard query (QR=0)
            0x00, 0x01, // QDCOUNT=1
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        for label in ["chores--ellis-homestead", "local"] {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&1u16.to_be_bytes()); // QTYPE A
        q.extend_from_slice(&1u16.to_be_bytes()); // QCLASS IN

        let names = extract_a_queries(&q);
        assert_eq!(names, vec!["chores--ellis-homestead.local"]);

        let ip = Ipv4Addr::new(192, 168, 1, 42);
        let resp = build_a_response("chores--ellis-homestead.local", ip).unwrap();
        // Response has QR=1, AA=1 and ends with the 4 IPv4 octets.
        assert_eq!(&resp[2..4], &[0x84, 0x00]);
        assert_eq!(&resp[resp.len() - 4..], &[192, 168, 1, 42]);
        // extract_a_queries ignores responses.
        assert!(extract_a_queries(&resp).is_empty());
    }
}

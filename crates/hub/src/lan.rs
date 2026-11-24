//! Home Wi-Fi discovery: LAN IP detection and a minimal RFC 6762/6763 mDNS /
//! DNS-SD responder so phones on the same Wi-Fi can discover `_homestead._tcp.local.`
//! automatically and open `<name>.local:<port>` or `<app>--<name>.local:<port>`
//! with zero router or DNS setup.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;

use crate::Hub;

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

/// DNS-SD service type advertised on the local Wi-Fi network.
pub const SERVICE_TYPE: &str = "_homestead._tcp.local";

pub const TYPE_A: u16 = 1;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_SRV: u16 = 33;
pub const TYPE_ANY: u16 = 255;

const CLASS_IN: u16 = 1;
const CLASS_IN_FLUSH: u16 = 0x8001;
const DEFAULT_TTL: u32 = 120;

/// Live Homestead metadata advertised over mDNS / DNS-SD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    pub slug: String,
    pub display_name: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    pub lan_origin: String,
    pub front_door: Option<String>,
}

impl ServiceInfo {
    /// Captures live Homestead info directly from `hub` so renaming the
    /// Homestead or enabling/disabling a front door takes effect immediately.
    pub fn from_hub(hub: &Hub, ip: Ipv4Addr) -> Self {
        let display_name = hub
            .store
            .setting("homestead_name")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Homestead".into());
        let slug = mdns_slug(&display_name);
        let port = hub.local_port().unwrap_or(8787);
        let lan_origin = hub.lan_origin().unwrap_or_else(|| {
            if port == 80 {
                format!("http://{slug}.local")
            } else {
                format!("http://{slug}.local:{port}")
            }
        });
        let origin = hub.origin();
        let front_door = if origin.starts_with("https://") {
            Some(origin)
        } else {
            hub.lan_https_origin()
        };
        Self {
            slug,
            display_name,
            ip,
            port,
            lan_origin,
            front_door,
        }
    }

    /// `<slug>.local`
    pub fn host(&self) -> String {
        format!("{}.local", self.slug)
    }

    /// `<slug>._homestead._tcp.local`
    pub fn instance_name(&self) -> String {
        format!("{}.{SERVICE_TYPE}", self.slug)
    }
}

/// A parsed DNS question from an incoming mDNS query packet (`QR == 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsQuestion {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
    pub unicast_response: bool,
}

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

/// Spawns a best-effort IPv4 mDNS / DNS-SD responder answering:
/// - `PTR` queries for `_homestead._tcp.local.` (with `SRV`, `TXT`, and `A` additionals)
/// - `SRV` and `TXT` queries for `<slug>._homestead._tcp.local.`
/// - `A` queries for `<slug>.local` and `<app>--<slug>.local` (for installed apps with pages)
///
/// Silently exits if port 5353 cannot be bound or multicast join fails.
pub fn spawn_mdns_responder(hub: Arc<Hub>, ip: Ipv4Addr) {
    tokio::task::spawn_blocking(move || {
        let Ok(sock) = bind_mdns_socket(ip) else {
            return;
        };
        let mut buf = [0u8; 1500];
        let multicast_dest = SocketAddrV4::new(MDNS_ADDR, MDNS_PORT);
        loop {
            let Ok((n, peer)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let packet = &buf[..n];
            let questions = extract_queries(packet);
            if questions.is_empty() {
                continue;
            }
            let info = ServiceInfo::from_hub(&hub, ip);
            let host = info.host();
            let apps = hub.store.apps().unwrap_or_default();
            let app_hosts: Vec<String> = apps
                .into_iter()
                .filter_map(|a| {
                    let has_pages = hub
                        .store
                        .manifest(&a.id)
                        .ok()
                        .flatten()
                        .and_then(|m| m.pages)
                        .is_some();
                    has_pages.then(|| format!("{}--{host}", a.id))
                })
                .collect();
            let responses = handle_questions(&questions, &info, &app_hosts);
            let legacy_unicast = peer.port() != MDNS_PORT;
            let requested_qu = questions.iter().any(|q| q.unicast_response);
            for resp in responses {
                if !requested_qu {
                    let _ = sock.send_to(&resp, multicast_dest);
                }
                if legacy_unicast || requested_qu {
                    let mut uni = resp;
                    if legacy_unicast && packet.len() >= 2 && uni.len() >= 2 {
                        // RFC 6762 §6.7: echo transaction ID on legacy unicast responses.
                        uni[0] = packet[0];
                        uni[1] = packet[1];
                    }
                    let _ = sock.send_to(&uni, peer);
                }
            }
        }
    });
}

fn bind_mdns_socket(ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    // RFC 6762 §15.1: cooperating mDNS responders must share UDP port 5353.
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = socket.set_reuse_port(true);
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT);
    socket.bind(&addr.into())?;
    let sock: UdpSocket = socket.into();
    let _ = sock.set_multicast_loop_v4(true);
    if sock.join_multicast_v4(&MDNS_ADDR, &ip).is_err() {
        sock.join_multicast_v4(&MDNS_ADDR, &Ipv4Addr::UNSPECIFIED)?;
    }
    Ok(sock)
}

/// Extracts all class-IN (or ANY) DNS questions from an mDNS query packet
/// (`QR == 0`). Silently returns an empty list for responses or malformed packets.
pub fn extract_queries(packet: &[u8]) -> Vec<DnsQuestion> {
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
        let raw_class = u16::from_be_bytes([packet[next + 2], packet[next + 3]]);
        let unicast_response = raw_class & 0x8000 != 0;
        let qclass = raw_class & 0x7FFF;
        offset = next + 4;
        if (qclass == CLASS_IN || qclass == TYPE_ANY) && !name.is_empty() {
            out.push(DnsQuestion {
                name,
                qtype,
                qclass,
                unicast_response,
            });
        }
    }
    out
}

/// Extracts queried hostnames for `A` (type 1) or `ANY` (type 255) records
/// from an mDNS query packet (`QR == 0`).
pub fn extract_a_queries(packet: &[u8]) -> Vec<String> {
    extract_queries(packet)
        .into_iter()
        .filter(|q| q.qclass == CLASS_IN && (q.qtype == TYPE_A || q.qtype == TYPE_ANY))
        .map(|q| q.name)
        .collect()
}

/// Processes a raw incoming mDNS packet against `info` and `app_hosts`, returning
/// zero or more RFC 6762/6763 response packets to transmit.
pub fn handle_query(packet: &[u8], info: &ServiceInfo, app_hosts: &[String]) -> Vec<Vec<u8>> {
    let questions = extract_queries(packet);
    handle_questions(&questions, info, app_hosts)
}

fn handle_questions(
    questions: &[DnsQuestion],
    info: &ServiceInfo,
    app_hosts: &[String],
) -> Vec<Vec<u8>> {
    let host_lower = info.host().to_ascii_lowercase();
    let instance_lower = info.instance_name().to_ascii_lowercase();
    let app_hosts_lower: Vec<String> = app_hosts.iter().map(|h| h.to_ascii_lowercase()).collect();

    let mut responses = Vec::new();
    let mut sent_ptr = false;
    let mut sent_srv = false;
    let mut sent_txt = false;
    let mut sent_a: Vec<String> = Vec::new();

    for q in questions {
        let qname = q.name.trim_end_matches('.').to_ascii_lowercase();
        if qname == SERVICE_TYPE && (q.qtype == TYPE_PTR || q.qtype == TYPE_ANY) {
            if !sent_ptr {
                if let Some(resp) = build_ptr_response(info) {
                    responses.push(resp);
                    sent_ptr = true;
                }
            }
            continue;
        }

        if qname == instance_lower {
            if (q.qtype == TYPE_SRV || q.qtype == TYPE_ANY) && !sent_srv {
                if let Some(resp) = build_srv_response(info) {
                    responses.push(resp);
                    sent_srv = true;
                }
            }
            if (q.qtype == TYPE_TXT || q.qtype == TYPE_ANY) && !sent_txt {
                if let Some(resp) = build_txt_response(info) {
                    responses.push(resp);
                    sent_txt = true;
                }
            }
            continue;
        }

        if q.qtype == TYPE_A || q.qtype == TYPE_ANY {
            let matched = if qname == host_lower {
                Some(host_lower.as_str())
            } else {
                app_hosts_lower
                    .iter()
                    .find(|h| h.as_str() == qname)
                    .map(String::as_str)
            };
            if let Some(name) = matched {
                if !sent_a.iter().any(|s| s == name) {
                    if let Some(resp) = build_a_response(name, info.ip) {
                        responses.push(resp);
                        sent_a.push(name.to_string());
                    }
                }
            }
        }
    }

    responses
}

fn read_dns_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut steps = 0usize;
    let mut visited_ptrs = Vec::new();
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
            if ptr >= packet.len() || visited_ptrs.contains(&ptr) {
                return None;
            }
            visited_ptrs.push(ptr);
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            continue;
        }
        if len & 0xC0 != 0 {
            return None;
        }
        let label_len = len as usize;
        pos += 1;
        if pos.checked_add(label_len)? > packet.len() {
            return None;
        }
        let label = std::str::from_utf8(&packet[pos..pos + label_len]).ok()?;
        labels.push(label);
        pos += label_len;
    }
    Some((labels.join("."), end_pos))
}

fn encode_dns_name(buf: &mut Vec<u8>, name: &str) -> Option<()> {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let start_len = buf.len();
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        buf.push(label.len() as u8);
        buf.extend_from_slice(label.as_bytes());
    }
    buf.push(0); // root label
    if buf.len() - start_len > 255 {
        return None;
    }
    Some(())
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &[u8] {
    let bytes = s.as_bytes();
    if bytes.len() <= max_bytes {
        return bytes;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &bytes[..end]
}

fn encode_txt_rdata(info: &ServiceInfo) -> Vec<u8> {
    let mut entries: Vec<String> = Vec::with_capacity(3);
    entries.push(format!("name={}", info.display_name));
    entries.push(format!("origin={}", info.lan_origin));
    if let Some(fd) = info
        .front_door
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("https://"))
    {
        entries.push(format!("front_door={fd}"));
    }

    let mut rdata = Vec::new();
    for entry in entries {
        let slice = truncate_utf8_bytes(&entry, 255);
        rdata.push(slice.len() as u8);
        rdata.extend_from_slice(slice);
    }
    if rdata.is_empty() {
        rdata.push(0);
    }
    rdata
}

fn encode_ptr_rdata(target: &str) -> Option<Vec<u8>> {
    let mut rdata = Vec::with_capacity(target.len() + 2);
    encode_dns_name(&mut rdata, target)?;
    Some(rdata)
}

fn encode_srv_rdata(port: u16, target: &str) -> Option<Vec<u8>> {
    let mut rdata = Vec::with_capacity(6 + target.len() + 2);
    rdata.extend_from_slice(&0u16.to_be_bytes()); // priority 0
    rdata.extend_from_slice(&0u16.to_be_bytes()); // weight 0
    rdata.extend_from_slice(&port.to_be_bytes()); // port
    encode_dns_name(&mut rdata, target)?;
    Some(rdata)
}

fn append_rr(
    pkt: &mut Vec<u8>,
    name: &str,
    rtype: u16,
    rclass: u16,
    ttl: u32,
    rdata: &[u8],
) -> Option<()> {
    let rdlen = u16::try_from(rdata.len()).ok()?;
    encode_dns_name(pkt, name)?;
    pkt.extend_from_slice(&rtype.to_be_bytes());
    pkt.extend_from_slice(&rclass.to_be_bytes());
    pkt.extend_from_slice(&ttl.to_be_bytes());
    pkt.extend_from_slice(&rdlen.to_be_bytes());
    pkt.extend_from_slice(rdata);
    Some(())
}

fn write_response_header(pkt: &mut Vec<u8>, ancount: u16, arcount: u16) {
    // ID=0, Flags=0x8400 (QR=1, AA=1), QD=0, AN=ancount, NS=0, AR=arcount
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0x8400u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&ancount.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&arcount.to_be_bytes());
}

/// Builds an RFC 6762 authoritative mDNS response with a single `A` record.
pub fn build_a_response(host: &str, ip: Ipv4Addr) -> Option<Vec<u8>> {
    let mut pkt = Vec::with_capacity(64);
    write_response_header(&mut pkt, 1, 0);
    append_rr(&mut pkt, host, TYPE_A, CLASS_IN_FLUSH, DEFAULT_TTL, &ip.octets())?;
    Some(pkt)
}

/// Builds an RFC 6763 DNS-SD `PTR` response for `_homestead._tcp.local.` with:
/// - Answer: `PTR` `_homestead._tcp.local.` -> `<slug>._homestead._tcp.local.`
/// - Additional: `SRV`, `TXT`, and `A` records for immediate zero-roundtrip resolution.
pub fn build_ptr_response(info: &ServiceInfo) -> Option<Vec<u8>> {
    let instance = info.instance_name();
    let host = info.host();
    let ptr_rdata = encode_ptr_rdata(&instance)?;
    let srv_rdata = encode_srv_rdata(info.port, &host)?;
    let txt_rdata = encode_txt_rdata(info);

    let mut pkt = Vec::with_capacity(256);
    write_response_header(&mut pkt, 1, 3);
    // PTR is a shared record so it does NOT set the cache-flush bit (RFC 6762 §10.2).
    append_rr(&mut pkt, SERVICE_TYPE, TYPE_PTR, CLASS_IN, DEFAULT_TTL, &ptr_rdata)?;
    append_rr(&mut pkt, &instance, TYPE_SRV, CLASS_IN_FLUSH, DEFAULT_TTL, &srv_rdata)?;
    append_rr(&mut pkt, &instance, TYPE_TXT, CLASS_IN_FLUSH, DEFAULT_TTL, &txt_rdata)?;
    append_rr(&mut pkt, &host, TYPE_A, CLASS_IN_FLUSH, DEFAULT_TTL, &info.ip.octets())?;
    Some(pkt)
}

/// Alias for [`build_ptr_response`].
pub fn build_service_response(info: &ServiceInfo) -> Option<Vec<u8>> {
    build_ptr_response(info)
}

/// Builds an RFC 6763 response for a direct `SRV` query on `<slug>._homestead._tcp.local.`
/// with Answer `SRV` and Additional `A` for `<slug>.local.`.
pub fn build_srv_response(info: &ServiceInfo) -> Option<Vec<u8>> {
    let instance = info.instance_name();
    let host = info.host();
    let srv_rdata = encode_srv_rdata(info.port, &host)?;

    let mut pkt = Vec::with_capacity(128);
    write_response_header(&mut pkt, 1, 1);
    append_rr(&mut pkt, &instance, TYPE_SRV, CLASS_IN_FLUSH, DEFAULT_TTL, &srv_rdata)?;
    append_rr(&mut pkt, &host, TYPE_A, CLASS_IN_FLUSH, DEFAULT_TTL, &info.ip.octets())?;
    Some(pkt)
}

/// Builds an RFC 6763 response for a direct `TXT` query on `<slug>._homestead._tcp.local.`.
pub fn build_txt_response(info: &ServiceInfo) -> Option<Vec<u8>> {
    let instance = info.instance_name();
    let txt_rdata = encode_txt_rdata(info);

    let mut pkt = Vec::with_capacity(160);
    write_response_header(&mut pkt, 1, 0);
    append_rr(&mut pkt, &instance, TYPE_TXT, CLASS_IN_FLUSH, DEFAULT_TTL, &txt_rdata)?;
    Some(pkt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_query(name: &str, qtype: u16, qclass: u16) -> Vec<u8> {
        let mut q = vec![
            0x00, 0x00, // ID
            0x00, 0x00, // Standard query (QR=0)
            0x00, 0x01, // QDCOUNT=1
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        encode_dns_name(&mut q, name).unwrap();
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&qclass.to_be_bytes());
        q
    }

    #[derive(Debug)]
    struct ParsedRr {
        name: String,
        rtype: u16,
        rclass: u16,
        ttl: u32,
        rdata: Vec<u8>,
    }

    fn parse_response_rrs(pkt: &[u8]) -> (u16, u16, Vec<ParsedRr>) {
        assert!(pkt.len() >= 12);
        let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
        assert_eq!(flags, 0x8400);
        let ancount = u16::from_be_bytes([pkt[6], pkt[7]]);
        let arcount = u16::from_be_bytes([pkt[10], pkt[11]]);
        let mut offset = 12;
        let mut rrs = Vec::new();
        for _ in 0..(ancount + arcount) {
            let (name, next) = read_dns_name(pkt, offset).expect("rr name");
            let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
            let rclass = u16::from_be_bytes([pkt[next + 2], pkt[next + 3]]);
            let ttl = u32::from_be_bytes([pkt[next + 4], pkt[next + 5], pkt[next + 6], pkt[next + 7]]);
            let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
            let rdata = pkt[next + 10..next + 10 + rdlen].to_vec();
            offset = next + 10 + rdlen;
            rrs.push(ParsedRr {
                name,
                rtype,
                rclass,
                ttl,
                rdata,
            });
        }
        assert_eq!(offset, pkt.len());
        (ancount, arcount, rrs)
    }

    fn decode_txt(rdata: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < rdata.len() {
            let len = rdata[i] as usize;
            i += 1;
            out.push(std::str::from_utf8(&rdata[i..i + len]).unwrap().to_string());
            i += len;
        }
        out
    }

    fn sample_info(front_door: Option<&str>) -> ServiceInfo {
        ServiceInfo {
            slug: "ellis-homestead".into(),
            display_name: "Ellis Homestead".into(),
            ip: Ipv4Addr::new(192, 168, 1, 42),
            port: 8787,
            lan_origin: "http://ellis-homestead.local:8787".into(),
            front_door: front_door.map(str::to_string),
        }
    }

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
        let q = build_query("chores--ellis-homestead.local", TYPE_A, CLASS_IN);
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

    #[test]
    fn ptr_query_returns_ptr_srv_txt_and_a_lan_only() {
        let info = sample_info(None);
        let q = build_query("_Homestead._TCP.local.", TYPE_PTR, CLASS_IN);
        let resps = handle_query(&q, &info, &[]);
        assert_eq!(resps.len(), 1);

        let (an, ar, rrs) = parse_response_rrs(&resps[0]);
        assert_eq!((an, ar), (1, 3));

        // Answer: PTR
        assert_eq!(rrs[0].name, "_homestead._tcp.local");
        assert_eq!(rrs[0].rtype, TYPE_PTR);
        assert_eq!(rrs[0].rclass, CLASS_IN);
        assert_eq!(rrs[0].ttl, DEFAULT_TTL);
        let (ptr_target, _) = read_dns_name(&rrs[0].rdata, 0).unwrap();
        assert_eq!(ptr_target, "ellis-homestead._homestead._tcp.local");

        // Additional 1: SRV
        assert_eq!(rrs[1].name, "ellis-homestead._homestead._tcp.local");
        assert_eq!(rrs[1].rtype, TYPE_SRV);
        assert_eq!(rrs[1].rclass, CLASS_IN_FLUSH);
        assert_eq!(u16::from_be_bytes([rrs[1].rdata[0], rrs[1].rdata[1]]), 0);
        assert_eq!(u16::from_be_bytes([rrs[1].rdata[2], rrs[1].rdata[3]]), 0);
        assert_eq!(u16::from_be_bytes([rrs[1].rdata[4], rrs[1].rdata[5]]), 8787);
        let (srv_target, _) = read_dns_name(&rrs[1].rdata, 6).unwrap();
        assert_eq!(srv_target, "ellis-homestead.local");

        // Additional 2: TXT (without front_door)
        assert_eq!(rrs[2].name, "ellis-homestead._homestead._tcp.local");
        assert_eq!(rrs[2].rtype, TYPE_TXT);
        let txt = decode_txt(&rrs[2].rdata);
        assert_eq!(
            txt,
            vec![
                "name=Ellis Homestead",
                "origin=http://ellis-homestead.local:8787",
            ]
        );

        // Additional 3: A
        assert_eq!(rrs[3].name, "ellis-homestead.local");
        assert_eq!(rrs[3].rtype, TYPE_A);
        assert_eq!(rrs[3].rdata, vec![192, 168, 1, 42]);
    }

    #[test]
    fn ptr_query_includes_front_door_when_active() {
        let info = sample_info(Some("https://ellis.home.example"));
        let q = build_query("_homestead._tcp.local", TYPE_PTR, 0x8001);
        let resps = handle_query(&q, &info, &[]);
        assert_eq!(resps.len(), 1);

        let (an, ar, rrs) = parse_response_rrs(&resps[0]);
        assert_eq!((an, ar), (1, 3));
        let txt = decode_txt(&rrs[2].rdata);
        assert_eq!(
            txt,
            vec![
                "name=Ellis Homestead",
                "origin=http://ellis-homestead.local:8787",
                "front_door=https://ellis.home.example",
            ]
        );
    }

    #[test]
    fn direct_srv_and_txt_queries_are_answered() {
        let info = sample_info(Some("https://ellis.home.example"));

        let srv_q = build_query("Ellis-Homestead._homestead._tcp.local", TYPE_SRV, CLASS_IN);
        let srv_resps = handle_query(&srv_q, &info, &[]);
        assert_eq!(srv_resps.len(), 1);
        let (an, ar, rrs) = parse_response_rrs(&srv_resps[0]);
        assert_eq!((an, ar), (1, 1));
        assert_eq!(rrs[0].rtype, TYPE_SRV);
        assert_eq!(rrs[1].rtype, TYPE_A);
        assert_eq!(rrs[1].name, "ellis-homestead.local");
        assert_eq!(rrs[1].rdata, vec![192, 168, 1, 42]);

        let txt_q = build_query("ellis-homestead._homestead._tcp.local.", TYPE_TXT, CLASS_IN);
        let txt_resps = handle_query(&txt_q, &info, &[]);
        assert_eq!(txt_resps.len(), 1);
        let (an, ar, rrs) = parse_response_rrs(&txt_resps[0]);
        assert_eq!((an, ar), (1, 0));
        assert_eq!(rrs[0].rtype, TYPE_TXT);
        let txt = decode_txt(&rrs[0].rdata);
        assert!(txt.contains(&"name=Ellis Homestead".to_string()));
        assert!(txt.contains(&"front_door=https://ellis.home.example".to_string()));
    }

    #[test]
    fn a_queries_match_hub_and_app_hosts_only() {
        let info = sample_info(None);
        let app_hosts = vec!["grocery-list--ellis-homestead.local".to_string()];

        let q_hub = build_query("ellis-homestead.local", TYPE_A, CLASS_IN);
        let r_hub = handle_query(&q_hub, &info, &app_hosts);
        assert_eq!(r_hub.len(), 1);
        let (_, _, rrs) = parse_response_rrs(&r_hub[0]);
        assert_eq!(rrs[0].name, "ellis-homestead.local");

        let q_app = build_query("grocery-list--ellis-homestead.local", TYPE_A, CLASS_IN);
        let r_app = handle_query(&q_app, &info, &app_hosts);
        assert_eq!(r_app.len(), 1);
        let (_, _, rrs) = parse_response_rrs(&r_app[0]);
        assert_eq!(rrs[0].name, "grocery-list--ellis-homestead.local");

        let q_other = build_query("unknown.local", TYPE_A, CLASS_IN);
        assert!(handle_query(&q_other, &info, &app_hosts).is_empty());
    }

    #[test]
    fn malformed_truncated_and_response_packets_are_ignored() {
        let info = sample_info(None);
        // Empty and short packets
        assert!(handle_query(&[], &info, &[]).is_empty());
        assert!(handle_query(&[0; 11], &info, &[]).is_empty());
        // Truncated question after header
        assert!(handle_query(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 10, b'a'], &info, &[]).is_empty());
        // Cyclic compression pointer in question
        let cyclic = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x0C, 0x00, 0x0C, 0x00, 0x01,
        ];
        assert!(handle_query(&cyclic, &info, &[]).is_empty());
        // Response packet (QR == 1) is ignored
        let resp = build_ptr_response(&info).unwrap();
        assert!(handle_query(&resp, &info, &[]).is_empty());
    }

    #[test]
    fn txt_truncation_is_utf8_safe_for_long_display_names() {
        let mut info = sample_info(None);
        // 100 4-byte emoji characters = 400 bytes -> safely truncated to <= 255 bytes
        info.display_name = "🏡".repeat(100);
        let rdata = encode_txt_rdata(&info);
        let entries = decode_txt(&rdata);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].len() <= 255);
        assert!(entries[0].starts_with("name=🏡"));
    }

    #[test]
    fn service_info_from_hub_tracks_live_name_and_front_door_changes() {
        let store = homestead_core::Store::open_in_memory().unwrap();
        store.put_setting("homestead_name", "Ellis Homestead").unwrap();
        let hub = Hub::new(
            store,
            crate::Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap();
        let ip = Ipv4Addr::new(192, 168, 1, 55);
        hub.set_lan_info(ip, 8787);

        let initial = ServiceInfo::from_hub(&hub, ip);
        assert_eq!(initial.slug, "ellis-homestead");
        assert_eq!(initial.display_name, "Ellis Homestead");
        assert_eq!(initial.port, 8787);
        assert_eq!(initial.lan_origin, "http://ellis-homestead.local:8787");
        assert_eq!(initial.front_door, None);

        // Live rename + front door enable takes effect immediately.
        hub.store
            .put_setting("homestead_name", "River Cabin")
            .unwrap();
        hub.set_origin("https://cabin.home.example").unwrap();

        let updated = ServiceInfo::from_hub(&hub, ip);
        assert_eq!(updated.slug, "river-cabin");
        assert_eq!(updated.display_name, "River Cabin");
        assert_eq!(updated.lan_origin, "http://river-cabin.local:8787");
        assert_eq!(
            updated.front_door.as_deref(),
            Some("https://cabin.home.example")
        );
    }
}


//! Zero-typing Home Wi-Fi discovery (`_homestead._tcp.local.`) via a minimal
//! RFC 6762 / RFC 6763 mDNS browser with zero external crate dependencies.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const SERVICE_TYPE: &str = "_homestead._tcp.local";

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;

const CLASS_IN: u16 = 1;
/// IN class with RFC 6762 §5.4 QU (unicast-response) bit so responders reply
/// directly to our ephemeral UDP socket without conflicting with port 5353.
const QCLASS_IN_QU: u16 = 0x8001;

const MIN_TIMEOUT_MS: u32 = 200;
const MAX_TIMEOUT_MS: u32 = 5000;

/// A Homestead discovered on the local Wi-Fi network via `_homestead._tcp.local.`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DiscoveredHomestead {
    pub display_name: String,
    /// Preferred address: `front_door` (`https://...`) if advertised, else `lan_address`.
    pub address: String,
    /// Home Wi-Fi `.local` address (`http://<slug>.local:<port>`).
    pub lan_address: String,
    /// Active public front door (`https://...`), if configured on the Homestead.
    pub front_door: Option<String>,
}

pub(crate) fn clamp_timeout_ms(timeout_ms: u32) -> u32 {
    timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

/// Builds an RFC 1035 / RFC 6762 `PTR` query for `_homestead._tcp.local.`.
pub fn build_ptr_query() -> Vec<u8> {
    let mut pkt = Vec::with_capacity(40);
    // Header: ID=0, Flags=0 (standard query, QR=0), QD=1, AN=0, NS=0, AR=0
    pkt.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    for label in SERVICE_TYPE.split('.') {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&TYPE_PTR.to_be_bytes());
    pkt.extend_from_slice(&QCLASS_IN_QU.to_be_bytes());
    pkt
}

/// Discovers Homesteads on the same home Wi-Fi network by sending a single
/// `_homestead._tcp.local.` `PTR` mDNS multicast query and collecting responses
/// until `timeout_ms` (clamped to `200..=5000` ms) elapses.
///
/// Fails gracefully with an empty list if networking or multicast is unavailable.
#[uniffi::export]
pub fn discover_local_homesteads(timeout_ms: u32) -> Vec<DiscoveredHomestead> {
    let clamped = clamp_timeout_ms(timeout_ms);
    let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) else {
        return Vec::new();
    };
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.set_multicast_loop_v4(true);

    let query = build_ptr_query();
    let dest = SocketAddrV4::new(MDNS_ADDR, MDNS_PORT);
    if sock.send_to(&query, dest).is_err() {
        return Vec::new();
    }

    let deadline = Instant::now() + Duration::from_millis(u64::from(clamped));
    let mut buf = [0u8; 4096];
    let mut found = Vec::new();

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        if sock.set_read_timeout(Some(remaining)).is_err() {
            break;
        }
        match sock.recv_from(&mut buf) {
            Ok((n, _peer)) => {
                let parsed = parse_mdns_response(&buf[..n]);
                merge_discovered(&mut found, parsed);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    found
}

/// Merges newly parsed Homesteads into `acc`, deduplicating by `lan_address`
/// and enriching existing entries when a later packet carries `front_door` or
/// a richer `display_name`.
pub(crate) fn merge_discovered(
    acc: &mut Vec<DiscoveredHomestead>,
    incoming: Vec<DiscoveredHomestead>,
) {
    for item in incoming {
        if let Some(existing) = acc
            .iter_mut()
            .find(|e| e.lan_address.eq_ignore_ascii_case(&item.lan_address))
        {
            if existing.front_door.is_none() {
                if let Some(fd) = item.front_door {
                    existing.address = fd.clone();
                    existing.front_door = Some(fd);
                }
            }
            if !item.display_name.is_empty()
                && (existing.display_name.is_empty()
                    || (existing.display_name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-' || b.is_ascii_digit())
                        && !item.display_name.eq_ignore_ascii_case(&existing.display_name)))
            {
                existing.display_name = item.display_name;
            }
        } else {
            acc.push(item);
        }
    }
}

/// Safely parses an RFC 1035 / RFC 6762 / RFC 6763 mDNS response packet into
/// zero or more [`DiscoveredHomestead`] entries.
///
/// Silently ignores queries (`QR == 0`), malformed/truncated packets, invalid
/// or cyclic `0xC0` name-compression pointers, and oversized TXT lengths.
pub fn parse_mdns_response(packet: &[u8]) -> Vec<DiscoveredHomestead> {
    if packet.len() < 12 {
        return Vec::new();
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    // Must be a DNS response (QR bit 15 == 1).
    if flags & 0x8000 == 0 {
        return Vec::new();
    }

    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let nscount = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let arcount = u16::from_be_bytes([packet[10], packet[11]]) as usize;

    let mut offset = 12usize;
    for _ in 0..qdcount {
        let Some((_name, next)) = read_dns_name(packet, offset) else {
            return Vec::new();
        };
        let Some(after_q) = next.checked_add(4) else {
            return Vec::new();
        };
        if after_q > packet.len() {
            return Vec::new();
        }
        offset = after_q;
    }

    let total_rrs = ancount.saturating_add(nscount).saturating_add(arcount);
    let mut ptr_instances: Vec<String> = Vec::new();
    let mut srv_by_instance: HashMap<String, (u16, String)> = HashMap::new();
    let mut txt_by_instance: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut a_by_host: HashMap<String, Ipv4Addr> = HashMap::new();

    for _ in 0..total_rrs {
        if offset >= packet.len() {
            return Vec::new();
        }
        let Some((owner, next)) = read_dns_name(packet, offset) else {
            return Vec::new();
        };
        let Some(rdata_start) = next.checked_add(10) else {
            return Vec::new();
        };
        if rdata_start > packet.len() {
            return Vec::new();
        }
        let rtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let raw_rclass = u16::from_be_bytes([packet[next + 2], packet[next + 3]]);
        let rclass = raw_rclass & 0x7FFF;
        let rdlength = u16::from_be_bytes([packet[next + 8], packet[next + 9]]) as usize;
        let Some(rdata_end) = rdata_start.checked_add(rdlength) else {
            return Vec::new();
        };
        if rdata_end > packet.len() {
            return Vec::new();
        }
        offset = rdata_end;

        if rclass != CLASS_IN {
            continue;
        }
        let owner_norm = owner.trim_end_matches('.').to_ascii_lowercase();

        match rtype {
            TYPE_PTR => {
                let Some((target, name_end)) = read_dns_name(packet, rdata_start) else {
                    return Vec::new();
                };
                if name_end > rdata_end {
                    return Vec::new();
                }
                if owner_norm == SERVICE_TYPE {
                    let inst = target.trim_end_matches('.').to_string();
                    if !inst.is_empty()
                        && !ptr_instances.iter().any(|p| p.eq_ignore_ascii_case(&inst))
                    {
                        ptr_instances.push(inst);
                    }
                }
            }
            TYPE_SRV => {
                if rdlength < 6 {
                    return Vec::new();
                }
                let port = u16::from_be_bytes([packet[rdata_start + 4], packet[rdata_start + 5]]);
                let Some((target, name_end)) = read_dns_name(packet, rdata_start + 6) else {
                    return Vec::new();
                };
                if name_end > rdata_end {
                    return Vec::new();
                }
                let target_norm = target.trim_end_matches('.').to_string();
                if !target_norm.is_empty() {
                    srv_by_instance.insert(owner_norm, (port, target_norm));
                }
            }
            TYPE_TXT => {
                let Some(entries) = parse_txt_rdata(&packet[rdata_start..rdata_end]) else {
                    return Vec::new();
                };
                let map = txt_by_instance.entry(owner_norm).or_default();
                for (k, v) in entries {
                    map.insert(k, v);
                }
            }
            TYPE_A if rdlength == 4 => {
                let ip = Ipv4Addr::new(
                    packet[rdata_start],
                    packet[rdata_start + 1],
                    packet[rdata_start + 2],
                    packet[rdata_start + 3],
                );
                a_by_host.insert(owner_norm, ip);
            }
            _ => {}
        }
    }

    // If no PTR was present, still correlate direct SRV/TXT responses for `_homestead._tcp.local`.
    let suffix = format!(".{SERVICE_TYPE}");
    if ptr_instances.is_empty() {
        for key in srv_by_instance.keys().chain(txt_by_instance.keys()) {
            if key.ends_with(&suffix)
                && !ptr_instances.iter().any(|p| p.eq_ignore_ascii_case(key))
            {
                ptr_instances.push(key.clone());
            }
        }
        ptr_instances.sort();
    }

    let mut discovered = Vec::new();
    for inst_raw in ptr_instances {
        let inst_key = inst_raw.trim_end_matches('.').to_ascii_lowercase();
        let srv = srv_by_instance.get(&inst_key);
        let txt = txt_by_instance.get(&inst_key);

        let lan_address = txt
            .and_then(|m| m.get("origin"))
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("http://") && s.len() > "http://".len())
            .or_else(|| {
                let (port, target) = srv?;
                let host = target.to_ascii_lowercase();
                if *port == 0 {
                    return None;
                }
                if *port == 80 {
                    Some(format!("http://{host}"))
                } else {
                    Some(format!("http://{host}:{port}"))
                }
            })
            .or_else(|| {
                let (port, target) = srv?;
                let ip = a_by_host.get(&target.to_ascii_lowercase())?;
                if *port == 0 {
                    return None;
                }
                Some(format!("http://{ip}:{port}"))
            });

        let Some(lan_address) = lan_address else {
            continue;
        };

        let front_door = txt
            .and_then(|m| m.get("front_door"))
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("https://") && s.len() > "https://".len());

        let address = front_door.clone().unwrap_or_else(|| lan_address.clone());

        let display_name = txt
            .and_then(|m| m.get("name"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                inst_raw
                    .split('.')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Homestead")
                    .to_string()
            });

        merge_discovered(
            &mut discovered,
            vec![DiscoveredHomestead {
                display_name,
                address,
                lan_address,
                front_door,
            }],
        );
    }

    discovered
}

/// Decodes an RFC 1035 domain name with `0xC0` compression pointer support and
/// strict bounds + cycle detection so malformed packets never panic or loop.
fn read_dns_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut steps = 0usize;
    let mut visited_ptrs: Vec<usize> = Vec::new();

    loop {
        steps += 1;
        if steps > 128 || pos >= packet.len() {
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
            let next_byte_idx = pos.checked_add(1)?;
            if next_byte_idx >= packet.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (packet[next_byte_idx] as usize);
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
            // Reserved label bits (0x40 / 0x80) are invalid in RFC 1035.
            return None;
        }
        let label_len = len as usize;
        let label_start = pos.checked_add(1)?;
        let label_end = label_start.checked_add(label_len)?;
        if label_end > packet.len() {
            return None;
        }
        let label = std::str::from_utf8(&packet[label_start..label_end]).ok()?;
        labels.push(label);
        pos = label_end;
    }

    Some((labels.join("."), end_pos))
}

/// Parses RFC 6763 length-prefixed `key=value` byte strings from TXT RDATA.
/// Returns `None` if a length byte overflows the RDATA slice.
fn parse_txt_rdata(rdata: &[u8]) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < rdata.len() {
        let len = rdata[pos] as usize;
        pos += 1;
        let end = pos.checked_add(len)?;
        if end > rdata.len() {
            return None;
        }
        if len > 0 {
            if let Ok(entry) = std::str::from_utf8(&rdata[pos..end]) {
                if let Some((k, v)) = entry.split_once('=') {
                    let key = k.trim().to_ascii_lowercase();
                    if !key.is_empty() {
                        out.push((key, v.to_string()));
                    }
                }
            }
        }
        pos = end;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use homestead_hub::lan::{build_ptr_response, handle_query, ServiceInfo};

    fn sample_service(
        slug: &str,
        display_name: &str,
        ip: Ipv4Addr,
        port: u16,
        front_door: Option<&str>,
    ) -> ServiceInfo {
        ServiceInfo {
            slug: slug.into(),
            display_name: display_name.into(),
            ip,
            port,
            lan_origin: format!("http://{slug}.local:{port}"),
            front_door: front_door.map(str::to_string),
        }
    }

    #[test]
    fn timeout_clamping_stays_within_200_to_5000_ms() {
        assert_eq!(clamp_timeout_ms(0), 200);
        assert_eq!(clamp_timeout_ms(50), 200);
        assert_eq!(clamp_timeout_ms(200), 200);
        assert_eq!(clamp_timeout_ms(1500), 1500);
        assert_eq!(clamp_timeout_ms(5000), 5000);
        assert_eq!(clamp_timeout_ms(30_000), 5000);
    }

    #[test]
    fn round_trip_with_hub_lan_response_lan_only() {
        let info = sample_service(
            "ellis-homestead",
            "Ellis Homestead",
            Ipv4Addr::new(192, 168, 1, 42),
            8787,
            None,
        );
        let query = build_ptr_query();
        let responses = handle_query(&query, &info, &[]);
        assert_eq!(responses.len(), 1);

        let discovered = parse_mdns_response(&responses[0]);
        assert_eq!(
            discovered,
            vec![DiscoveredHomestead {
                display_name: "Ellis Homestead".into(),
                address: "http://ellis-homestead.local:8787".into(),
                lan_address: "http://ellis-homestead.local:8787".into(),
                front_door: None,
            }]
        );
    }

    #[test]
    fn round_trip_with_hub_lan_response_prefers_front_door() {
        let info = sample_service(
            "ellis-homestead",
            "Ellis Homestead",
            Ipv4Addr::new(192, 168, 1, 42),
            8787,
            Some("https://ellis.home.example"),
        );
        let query = build_ptr_query();
        let responses = handle_query(&query, &info, &[]);
        assert_eq!(responses.len(), 1);

        let discovered = parse_mdns_response(&responses[0]);
        assert_eq!(
            discovered,
            vec![DiscoveredHomestead {
                display_name: "Ellis Homestead".into(),
                address: "https://ellis.home.example".into(),
                lan_address: "http://ellis-homestead.local:8787".into(),
                front_door: Some("https://ellis.home.example".into()),
            }]
        );
    }

    #[test]
    fn parses_rfc1035_compressed_mdns_response() {
        // Construct a packet using 0xC0 name compression pointers:
        // Offset 12: "_homestead._tcp.local." (service name)
        // PTR rdata: "cabin" + pointer to offset 12 (0xC00C)
        // SRV owner: pointer to PTR rdata offset
        // SRV target: "cabin" + pointer to "local." inside offset 12
        // TXT owner: pointer to PTR rdata offset
        // A owner: pointer to SRV target offset
        let mut pkt = vec![
            0x00, 0x00, // ID
            0x84, 0x00, // Flags: QR=1, AA=1
            0x00, 0x00, // QD=0
            0x00, 0x01, // AN=1
            0x00, 0x00, // NS=0
            0x00, 0x03, // AR=3
        ];

        // Offset 12: _homestead._tcp.local\0
        let service_off = pkt.len();
        assert_eq!(service_off, 12);
        pkt.push(10);
        pkt.extend_from_slice(b"_homestead");
        pkt.push(4);
        pkt.extend_from_slice(b"_tcp");
        let local_off = pkt.len();
        pkt.push(5);
        pkt.extend_from_slice(b"local");
        pkt.push(0);

        // PTR header
        pkt.extend_from_slice(&TYPE_PTR.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        // PTR rdata: \x05cabin + 0xC0 0x0C (8 bytes)
        pkt.extend_from_slice(&8u16.to_be_bytes());
        let instance_off = pkt.len();
        pkt.push(5);
        pkt.extend_from_slice(b"cabin");
        pkt.push(0xC0);
        pkt.push(service_off as u8);

        // Additional 1: SRV with compressed owner + compressed target
        pkt.push(0xC0);
        pkt.push(instance_off as u8);
        pkt.extend_from_slice(&TYPE_SRV.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        // SRV rdata: 6 bytes header + \x05cabin + 0xC0 <local_off> (14 bytes)
        pkt.extend_from_slice(&14u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes()); // priority
        pkt.extend_from_slice(&0u16.to_be_bytes()); // weight
        pkt.extend_from_slice(&8787u16.to_be_bytes()); // port
        let host_off = pkt.len();
        pkt.push(5);
        pkt.extend_from_slice(b"cabin");
        pkt.push(0xC0);
        pkt.push(local_off as u8);

        // Additional 2: TXT with compressed owner (no origin key -> falls back to SRV!)
        pkt.push(0xC0);
        pkt.push(instance_off as u8);
        pkt.extend_from_slice(&TYPE_TXT.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let txt_entry = b"name=Lake Cabin";
        let txt_rdlen = (1 + txt_entry.len()) as u16;
        pkt.extend_from_slice(&txt_rdlen.to_be_bytes());
        pkt.push(txt_entry.len() as u8);
        pkt.extend_from_slice(txt_entry);

        // Additional 3: A with compressed owner
        pkt.push(0xC0);
        pkt.push(host_off as u8);
        pkt.extend_from_slice(&TYPE_A.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        pkt.extend_from_slice(&4u16.to_be_bytes());
        pkt.extend_from_slice(&[10, 0, 0, 9]);

        let discovered = parse_mdns_response(&pkt);
        assert_eq!(
            discovered,
            vec![DiscoveredHomestead {
                display_name: "Lake Cabin".into(),
                address: "http://cabin.local:8787".into(),
                lan_address: "http://cabin.local:8787".into(),
                front_door: None,
            }]
        );
    }

    #[test]
    fn deduplicates_multiple_hubs_and_enriches_metadata() {
        let hub1_lan = sample_service(
            "ellis-homestead",
            "Ellis Homestead",
            Ipv4Addr::new(192, 168, 1, 10),
            8787,
            None,
        );
        let hub1_fd = sample_service(
            "ellis-homestead",
            "Ellis Homestead",
            Ipv4Addr::new(192, 168, 1, 10),
            8787,
            Some("https://ellis.home.example"),
        );
        let hub2 = sample_service(
            "guest-house",
            "Guest House",
            Ipv4Addr::new(192, 168, 1, 20),
            8788,
            None,
        );

        let mut acc = Vec::new();
        merge_discovered(
            &mut acc,
            parse_mdns_response(&build_ptr_response(&hub1_lan).unwrap()),
        );
        merge_discovered(
            &mut acc,
            parse_mdns_response(&build_ptr_response(&hub2).unwrap()),
        );
        merge_discovered(
            &mut acc,
            parse_mdns_response(&build_ptr_response(&hub1_fd).unwrap()),
        );

        assert_eq!(acc.len(), 2);
        assert_eq!(acc[0].display_name, "Ellis Homestead");
        assert_eq!(acc[0].lan_address, "http://ellis-homestead.local:8787");
        assert_eq!(acc[0].address, "https://ellis.home.example");
        assert_eq!(
            acc[0].front_door.as_deref(),
            Some("https://ellis.home.example")
        );
        assert_eq!(acc[1].display_name, "Guest House");
        assert_eq!(acc[1].address, "http://guest-house.local:8788");
        assert_eq!(acc[1].front_door, None);
    }

    #[test]
    fn rejects_cyclic_oob_truncated_query_and_oversized_txt_safely() {
        // Empty & short
        assert!(parse_mdns_response(&[]).is_empty());
        assert!(parse_mdns_response(&[0; 11]).is_empty());

        // Query packet (QR == 0) must be ignored
        let query = build_ptr_query();
        assert!(parse_mdns_response(&query).is_empty());

        // Cyclic 0xC0 compression pointer pointing directly to itself (offset 12 -> 12)
        let cyclic = [
            0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x0C,
            0x00, 0x0C, 0x00, 0x01, 0x00, 0x00, 0x00, 0x78, 0x00, 0x02, 0xC0, 0x0C,
        ];
        assert!(parse_mdns_response(&cyclic).is_empty());

        // Two-node mutual compression cycle (offset 12 -> 14, offset 14 -> 12)
        let mutual_cycle = [
            0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x0E,
            0xC0, 0x0C,
        ];
        assert!(parse_mdns_response(&mutual_cycle).is_empty());

        // Out-of-bounds compression pointer (points to offset 0x3FFF)
        let oob_ptr = [
            0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        ];
        assert!(parse_mdns_response(&oob_ptr).is_empty());

        // Truncated valid response
        let valid = build_ptr_response(&sample_service(
            "ellis-homestead",
            "Ellis Homestead",
            Ipv4Addr::new(192, 168, 1, 42),
            8787,
            None,
        ))
        .unwrap();
        for cut in 1..valid.len() {
            // Must never panic on any truncation point
            let _ = parse_mdns_response(&valid[..cut]);
        }

        // Oversized TXT character-string length byte exceeding RDLENGTH
        let mut bad_txt = vec![
            0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        for label in ["ellis", "_homestead", "_tcp", "local"] {
            bad_txt.push(label.len() as u8);
            bad_txt.extend_from_slice(label.as_bytes());
        }
        bad_txt.push(0);
        bad_txt.extend_from_slice(&TYPE_TXT.to_be_bytes());
        bad_txt.extend_from_slice(&CLASS_IN.to_be_bytes());
        bad_txt.extend_from_slice(&120u32.to_be_bytes());
        bad_txt.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH = 4
        bad_txt.extend_from_slice(&[200, b'a', b'=', b'b']); // length 200 > remaining 3
        assert!(parse_mdns_response(&bad_txt).is_empty());
    }
}

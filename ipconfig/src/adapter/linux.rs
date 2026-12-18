//! Linux implementation of `get_adapters`.
//!
//! Gathers the same information windows' `GetAdaptersAddresses` provides from:
//! - `getifaddrs(3)`: interface names, flags, unicast addresses + netmasks
//! - `/sys/class/net/<if>/...`: MAC, operational state, type, link speed, driver
//! - `/proc/net/route` and `/proc/net/ipv6_route`: default gateways and metrics
//! - `resolv.conf`: dns servers

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use super::{Adapter, IfType, OperStatus};
use crate::error::*;

// ARPHRD_* values from <linux/if_arp.h>, as found in /sys/class/net/<if>/type
const ARPHRD_ETHER: u32 = 1;
const ARPHRD_IEEE1394: u32 = 24;
const ARPHRD_PPP: u32 = 512;
const ARPHRD_TUNNEL: u32 = 768;
const ARPHRD_TUNNEL6: u32 = 769;
const ARPHRD_LOOPBACK: u32 = 772;
const ARPHRD_SIT: u32 = 776;
const ARPHRD_IPGRE: u32 = 778;
const ARPHRD_IEEE80211: u32 = 801;
const ARPHRD_NONE: u32 = 65534; // tun devices, wireguard

/// Per-interface data collected while walking `getifaddrs`
#[derive(Default)]
struct IfData {
    flags: u32,
    ip_addresses: Vec<IpAddr>,
    prefixes: Vec<(IpAddr, u32)>,
}

/// Get all the network adapters on this machine.
pub fn get_adapters() -> Result<Vec<Adapter>> {
    // BTreeMap so the order is stable between calls
    let mut interfaces: BTreeMap<String, IfData> = BTreeMap::new();

    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }

        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;

            if ifa.ifa_name.is_null() {
                continue;
            }
            let name = match CStr::from_ptr(ifa.ifa_name).to_str() {
                Ok(n) => n.to_owned(),
                Err(_) => continue,
            };

            let entry = interfaces.entry(name).or_default();
            entry.flags |= ifa.ifa_flags;

            let (Some(addr), Some(mask)) = (sockaddr_to_ip(ifa.ifa_addr), sockaddr_to_ip(ifa.ifa_netmask)) else {
                continue;
            };

            let prefix_len = mask_to_prefix_len(mask);
            entry.ip_addresses.push(addr);
            // Mirror windows, which lists the subnet as well as the host prefix
            let host_len = if addr.is_ipv4() { 32 } else { 128 };
            entry.prefixes.push((network_address(addr, prefix_len), prefix_len));
            if prefix_len != host_len {
                entry.prefixes.push((addr, host_len));
            }
        }

        libc::freeifaddrs(ifap);
    }

    let gateways_v4 = read_ipv4_default_routes();
    let gateways_v6 = read_ipv6_default_routes();
    let dns_servers = read_dns_servers();

    let adapters = interfaces
        .into_iter()
        .map(|(name, data)| {
            let sys = Path::new("/sys/class/net").join(&name);

            let gateways: Vec<IpAddr> = gateways_v4
                .iter()
                .chain(gateways_v6.iter())
                .filter(|r| r.iface == name)
                .map(|r| r.gateway)
                .collect();

            let ipv4_metric = metric_for(&gateways_v4, &name);
            let ipv6_metric = metric_for(&gateways_v6, &name);

            let is_loopback = data.flags & libc::IFF_LOOPBACK as u32 != 0;

            // Linux has no per-adapter dns list in a world-readable place, so hand the
            // system resolvers to the adapters that actually route traffic.
            let dns_servers = if gateways.is_empty() || is_loopback {
                Vec::new()
            } else {
                dns_servers.clone()
            };

            let if_type = if_type(&sys, is_loopback);

            let speed = read_trimmed(sys.join("speed"))
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&mbps| mbps > 0)
                .map(|mbps| mbps as u64 * 1_000_000)
                .unwrap_or(0);

            let physical_address = read_trimmed(sys.join("address"))
                .and_then(|s| parse_mac(&s))
                .filter(|mac| mac.iter().any(|&b| b != 0));

            Adapter {
                description: description(&sys, if_type),
                friendly_name: name.clone(),
                ipv6_if_index: if_index(&name),
                adapter_name: name,
                ip_addresses: data.ip_addresses,
                prefixes: data.prefixes,
                gateways,
                dns_servers,
                physical_address,
                receive_link_speed: speed,
                transmit_link_speed: speed,
                oper_status: oper_status(&sys, data.flags),
                if_type,
                ipv4_metric,
                ipv6_metric,
            }
        })
        .collect();

    Ok(adapters)
}

unsafe fn sockaddr_to_ip(sa: *const libc::sockaddr) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match (*sa).sa_family as i32 {
        libc::AF_INET => {
            let sin = &*(sa as *const libc::sockaddr_in);
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr))))
        }
        libc::AF_INET6 => {
            let sin6 = &*(sa as *const libc::sockaddr_in6);
            Some(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr)))
        }
        _ => None,
    }
}

fn mask_to_prefix_len(mask: IpAddr) -> u32 {
    match mask {
        IpAddr::V4(m) => u32::from(m).count_ones(),
        IpAddr::V6(m) => u128::from(m).count_ones(),
    }
}

fn network_address(addr: IpAddr, prefix_len: u32) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let mask = u32::MAX.checked_shl(32 - prefix_len).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(u32::from(a) & mask))
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX.checked_shl(128 - prefix_len).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(u128::from(a) & mask))
        }
    }
}

fn read_trimmed<P: AsRef<Path>>(path: P) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn parse_mac(s: &str) -> Option<Vec<u8>> {
    let bytes: Option<Vec<u8>> = s
        .split(':')
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect();
    bytes.filter(|b| !b.is_empty())
}

fn if_index(name: &str) -> u32 {
    CString::new(name)
        .map(|c| unsafe { libc::if_nametoindex(c.as_ptr()) })
        .unwrap_or(0)
}

fn oper_status(sys: &Path, flags: u32) -> OperStatus {
    match read_trimmed(sys.join("operstate")).as_deref() {
        Some("up") => OperStatus::IfOperStatusUp,
        Some("down") => OperStatus::IfOperStatusDown,
        Some("testing") => OperStatus::IfOperStatusTesting,
        Some("dormant") => OperStatus::IfOperStatusDormant,
        Some("notpresent") => OperStatus::IfOperStatusNotPresent,
        Some("lowerlayerdown") => OperStatus::IfOperStatusLowerLayerDown,
        // loopback, tun and wireguard devices report "unknown" even when working,
        // so fall back to the interface flags.
        _ => {
            let up = libc::IFF_UP as u32 | libc::IFF_RUNNING as u32;
            if flags & up == up {
                OperStatus::IfOperStatusUp
            } else if flags & libc::IFF_UP as u32 == 0 {
                OperStatus::IfOperStatusDown
            } else {
                OperStatus::IfOperStatusUnknown
            }
        }
    }
}

fn if_type(sys: &Path, is_loopback: bool) -> IfType {
    if is_loopback {
        return IfType::SoftwareLoopback;
    }
    // wifi adapters report ARPHRD_ETHER, so check for the wireless directory first
    if sys.join("wireless").exists() || sys.join("phy80211").exists() {
        return IfType::Ieee80211;
    }

    let arphrd = read_trimmed(sys.join("type")).and_then(|s| s.parse::<u32>().ok());
    match arphrd {
        Some(ARPHRD_ETHER) => IfType::EthernetCsmacd,
        Some(ARPHRD_LOOPBACK) => IfType::SoftwareLoopback,
        Some(ARPHRD_PPP) => IfType::Ppp,
        Some(ARPHRD_IEEE80211) => IfType::Ieee80211,
        Some(ARPHRD_IEEE1394) => IfType::Ieee1394,
        Some(ARPHRD_TUNNEL | ARPHRD_TUNNEL6 | ARPHRD_SIT | ARPHRD_IPGRE | ARPHRD_NONE) => {
            IfType::Tunnel
        }
        Some(_) => IfType::Other,
        None => IfType::Unsupported,
    }
}

/// Something comparable to the windows description (which is the hardware name).
/// Uses the PCI device name when available, otherwise the kernel driver name.
fn description(sys: &Path, if_type: IfType) -> String {
    let device = sys.join("device");

    if let Some(name) = pci_device_name(&device) {
        return name;
    }

    let driver = fs::read_link(device.join("driver"))
        .ok()
        .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()));

    match driver {
        Some(driver) => format!("{} ({driver})", if_type.description()),
        None if sys.exists() && !device.exists() => {
            format!("Virtual {}", if_type.description().to_lowercase())
        }
        None => if_type.description().to_owned(),
    }
}

/// Look up "<vendor> <device>" for a PCI device directory in the pci.ids database.
fn pci_device_name(device: &Path) -> Option<String> {
    let parse_id = |file: &str| {
        let s = read_trimmed(device.join(file))?;
        u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()
    };
    let vendor_id = parse_id("vendor")?;
    let device_id = parse_id("device")?;

    let db = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]
        .iter()
        .find_map(|p| fs::read_to_string(p).ok())?;

    let vendor_prefix = format!("{vendor_id:04x}  ");
    let device_prefix = format!("\t{device_id:04x}  ");

    let mut vendor_name = None;
    for line in db.lines() {
        match vendor_name {
            None => {
                if let Some(name) = line.strip_prefix(&vendor_prefix) {
                    vendor_name = Some(name);
                }
            }
            Some(vendor) => {
                if let Some(name) = line.strip_prefix(&device_prefix) {
                    return Some(format!("{vendor} {name}"));
                }
                // next vendor reached without finding the device
                if !line.starts_with('\t') && !line.starts_with('#') && !line.is_empty() {
                    return None;
                }
            }
        }
    }
    None
}

struct DefaultRoute {
    iface: String,
    gateway: IpAddr,
    metric: u32,
}

fn metric_for(routes: &[DefaultRoute], iface: &str) -> u32 {
    routes
        .iter()
        .filter(|r| r.iface == iface)
        .map(|r| r.metric)
        .min()
        .unwrap_or(0)
}

/// Parse default IPv4 routes from /proc/net/route
fn read_ipv4_default_routes() -> Vec<DefaultRoute> {
    const RTF_GATEWAY: u32 = 0x2;

    let Ok(content) = fs::read_to_string("/proc/net/route") else {
        return Vec::new();
    };

    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            // Iface Destination Gateway Flags RefCnt Use Metric Mask ...
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 8 {
                return None;
            }
            let dest = u32::from_str_radix(cols[1], 16).ok()?;
            let gateway = u32::from_str_radix(cols[2], 16).ok()?;
            let flags = u32::from_str_radix(cols[3], 16).ok()?;
            let metric = cols[6].parse().ok()?;
            let mask = u32::from_str_radix(cols[7], 16).ok()?;

            if dest != 0 || mask != 0 || flags & RTF_GATEWAY == 0 {
                return None;
            }
            Some(DefaultRoute {
                iface: cols[0].to_owned(),
                // the kernel prints the raw (network order) address as a native u32
                gateway: IpAddr::V4(Ipv4Addr::from(gateway.to_ne_bytes())),
                metric,
            })
        })
        .collect()
}

/// Parse default IPv6 routes from /proc/net/ipv6_route
fn read_ipv6_default_routes() -> Vec<DefaultRoute> {
    let Ok(content) = fs::read_to_string("/proc/net/ipv6_route") else {
        return Vec::new();
    };

    content
        .lines()
        .filter_map(|line| {
            // dest dest_len src src_len next_hop metric refcnt use flags iface
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 {
                return None;
            }
            let dest = u128::from_str_radix(cols[0], 16).ok()?;
            let dest_len = u8::from_str_radix(cols[1], 16).ok()?;
            let next_hop = u128::from_str_radix(cols[4], 16).ok()?;
            let metric = u32::from_str_radix(cols[5], 16).ok()?;

            if dest != 0 || dest_len != 0 || next_hop == 0 {
                return None;
            }
            Some(DefaultRoute {
                iface: cols[9].to_owned(),
                gateway: IpAddr::V6(Ipv6Addr::from(next_hop)),
                metric,
            })
        })
        .collect()
}

/// Read the system's dns servers. Prefers the upstream servers of systemd-resolved
/// over /etc/resolv.conf, which then usually only contains the local stub resolver.
fn read_dns_servers() -> Vec<IpAddr> {
    let parse = |path: &str| -> Vec<IpAddr> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                if parts.next() != Some("nameserver") {
                    return None;
                }
                // strip a possible zone index, e.g. fe80::1%eth0
                parts.next()?.split('%').next()?.parse().ok()
            })
            .collect()
    };

    let resolved = parse("/run/systemd/resolve/resolv.conf");
    if !resolved.is_empty() {
        return resolved;
    }
    parse("/etc/resolv.conf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_math() {
        let mask: IpAddr = "255.255.240.0".parse().unwrap();
        assert_eq!(mask_to_prefix_len(mask), 20);
        let addr: IpAddr = "145.76.64.200".parse().unwrap();
        assert_eq!(network_address(addr, 20), "145.76.64.0".parse::<IpAddr>().unwrap());
        assert_eq!(network_address(addr, 0), "0.0.0.0".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn mac() {
        assert_eq!(
            parse_mac("aa:bb:cc:00:11:22"),
            Some(vec![0xaa, 0xbb, 0xcc, 0x00, 0x11, 0x22])
        );
        assert_eq!(parse_mac("zz"), None);
    }

    #[test]
    fn adapters_smoke() {
        let adapters = get_adapters().unwrap();
        assert!(adapters.iter().any(|a| a.if_type() == IfType::SoftwareLoopback));
        for a in &adapters {
            println!("{a:#?}");
        }
    }
}

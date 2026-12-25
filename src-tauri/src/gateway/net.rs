//! Who may reach API Relay: this PC, or also the user's own networks.

use serde::Serialize;
#[cfg(windows)]
use std::net::ToSocketAddrs;
use std::net::{IpAddr, Ipv4Addr};

/// IPv4 only: that is what `addresses` hands out.
pub fn listen_on(lan: bool) -> Ipv4Addr {
    if lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST }
}

/// Tailscale's range, 100.64.0.0/10.
fn is_tailscale(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// A home or office network, or Tailscale; never the internet at large.
fn is_own_network(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || is_tailscale(ip)
}

pub fn may_connect(peer: IpAddr, lan: bool) -> bool {
    match peer {
        IpAddr::V4(ip) => ip.is_loopback() || (lan && is_own_network(ip)),
        IpAddr::V6(ip) => ip.is_loopback(),
    }
}

/// Whether the address the app used is one of this PC's. A web page can point
/// its own domain name at any address, so public names are turned away.
pub fn is_our_name(host: &str, port: u16, lan: bool) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, p)) if p == port.to_string() => name,
        Some(_) => return false,
        None => host,
    };
    if ["127.0.0.1", "localhost"].contains(&name) {
        return true;
    }
    if !lan || name.is_empty() {
        return false;
    }
    if let Ok(ip) = name.parse::<Ipv4Addr>() {
        return is_own_network(ip);
    }
    // A bare PC name, or one only a home network or Tailscale can give out.
    let name = name.to_ascii_lowercase();
    !name.contains('.') || [".local", ".lan", ".ts.net"].iter().any(|end| name.ends_with(end))
}

#[derive(Debug, Serialize)]
pub struct Address {
    url: String,
    tailscale: bool,
}

/// This PC's addresses on the user's networks, Tailscale last.
pub fn addresses(port: u16) -> Vec<Address> {
    let mut ips = own_ips();
    ips.retain(|ip| is_own_network(*ip) && !ip.is_link_local());
    ips.sort_by_key(|ip| is_tailscale(*ip));
    ips.dedup();
    ips.into_iter().map(|ip| Address { url: format!("http://{ip}:{port}/v1"), tailscale: is_tailscale(ip) }).collect()
}

#[cfg(windows)]
fn own_ips() -> Vec<Ipv4Addr> {
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    // Windows answers for its own name itself, without asking the network.
    let found = (name.as_str(), 0).to_socket_addrs().into_iter().flatten();
    found.filter_map(|a| if let IpAddr::V4(ip) = a.ip() { Some(ip) } else { None }).collect()
}

#[cfg(not(windows))]
fn own_ips() -> Vec<Ipv4Addr> {
    // Networks for containers and virtual machines inside this PC lead nowhere from outside.
    let inside = |name: &str| ["docker", "br-", "veth", "virbr", "vmnet", "bridge"].iter().any(|p| name.starts_with(p));
    let found = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|i| !inside(&i.name));
    found.filter_map(|i| if let IpAddr::V4(ip) = i.ip() { Some(ip) } else { None }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_means_this_pc_only() {
        assert_eq!((listen_on(false), listen_on(true)), (Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED));
        for (peer, off, on) in [
            ("127.0.0.1", true, true),
            ("192.168.1.20", false, true),
            ("10.0.0.7", false, true),
            ("172.16.4.4", false, true),
            ("100.101.102.103", false, true),
            ("100.128.0.1", false, false),
            ("172.32.0.1", false, false),
            ("8.8.8.8", false, false),
            ("2001:db8::1", false, false),
        ] {
            let ip = peer.parse().unwrap();
            assert_eq!((may_connect(ip, false), may_connect(ip, true)), (off, on), "{peer}");
        }
    }

    #[test]
    fn public_names_are_turned_away() {
        for (host, off, on) in [
            ("127.0.0.1:7325", true, true),
            ("localhost", true, true),
            ("localhost:80", false, false),
            ("192.168.1.5:7325", false, true),
            ("somepc:7325", false, true),
            ("SomePC.local:7325", false, true),
            ("somepc.tail1234.ts.net:7325", false, true),
            ("evil.example:7325", false, false),
            ("192.168.1.5.evil.example:7325", false, false),
            ("fakets.net:7325", false, false),
            ("8.8.8.8:7325", false, false),
            ("", false, false),
            (":7325", false, false),
        ] {
            assert_eq!((is_our_name(host, 7325, false), is_our_name(host, 7325, true)), (off, on), "{host}");
        }
    }

    #[test]
    fn hands_out_only_own_addresses() {
        for a in addresses(7325) {
            let ip: Ipv4Addr = a.url.strip_prefix("http://").unwrap().strip_suffix(":7325/v1").unwrap().parse().unwrap();
            assert!(may_connect(ip.into(), true) && !ip.is_loopback());
        }
    }
}

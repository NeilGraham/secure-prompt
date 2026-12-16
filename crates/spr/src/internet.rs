//! Internet inside the sandbox: the sandbox has no network, so programs in it ask spr's
//! proxy to connect them (HTTP's CONNECT, which git, curl, npm, pip and the agents all
//! know). It connects to public addresses only. The home network, other devices on the
//! VPN and services on this computer stay out of reach.

use fleet_common::http::{self, Request, Response};
use std::{
    net::{IpAddr, Ipv6Addr},
    time::Duration,
};
use tokio::{net::TcpStream, time::timeout};

const PORTS: [u16; 2] = [443, 80];

pub async fn connect(req: Request) -> Response {
    let refuse =
        |status, why: &str| http::reply(status, "text/plain; charset=utf-8", format!("spr's sandbox: {why}\n"));
    let Some((host, port)) = req.uri().authority().and_then(|a| Some((a.host().to_string(), a.port_u16()?))) else {
        return refuse(400, "no host and port");
    };
    if !PORTS.contains(&port) {
        return refuse(403, "only web addresses (ports 443 and 80) can be reached");
    }
    let host = host.trim_matches(['[', ']']);
    // Looked up once, and these very addresses are used: a name that changes its mind
    // between the check and the connection gains nothing.
    let found = timeout(Duration::from_secs(10), tokio::net::lookup_host((host, port))).await;
    let Ok(Ok(found)) = found else { return refuse(502, "there is no such host") };
    let found: Vec<_> = found.collect();
    let near = near();
    if found.iter().any(|a| !is_public(a.ip(), &near)) {
        return refuse(403, "that is not a public address");
    }
    match timeout(Duration::from_secs(20), TcpStream::connect(&found[..])).await {
        Ok(Ok(to)) => http::tunnel(req, to),
        _ => refuse(502, "it does not answer"),
    }
}

/// The networks this computer is on, as address and number of leading bits. Devices at
/// home have public IPv6 addresses, and some networks have public IPv4 ones.
fn near() -> Vec<(IpAddr, u32)> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.into_iter()
        .map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) => (a.ip.into(), u32::from(a.netmask).leading_ones()),
            if_addrs::IfAddr::V6(a) => (a.ip.into(), 56), // what a home is usually given
        })
        .collect()
}

fn is_public(ip: IpAddr, near: &[(IpAddr, u32)]) -> bool {
    let ip = ip.to_canonical();
    let same = |(net, bits): &(IpAddr, u32)| match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (u32::from(a) ^ u32::from(*b)).leading_zeros() >= *bits,
        (IpAddr::V6(a), IpAddr::V6(b)) => (u128::from(a) ^ u128::from(*b)).leading_zeros() >= *bits,
        _ => false,
    };
    if near.iter().any(same) {
        return false;
    }
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            let special =
                matches!((x, y, z), (0, ..) | (100, 64..=127, _) | (192, 0, 0) | (198, 18 | 19, _) | (240.., ..));
            !(special
                || a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_documentation()
                || a.is_multicast())
        }
        // Only ordinary addresses, without the kinds that have an IPv4 one inside.
        IpAddr::V6(a) => {
            let [x, y, ..] = a.segments();
            (0x2000..0x4000).contains(&x)
                && x != 0x2002
                && !(x == 0x2001 && (y == 0 || y == 0xdb8))
                && a != Ipv6Addr::UNSPECIFIED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses() {
        let near = [("203.1.2.3".parse().unwrap(), 24), ("2600:1:2:300::5".parse().unwrap(), 56)];
        let public = |ip: &str| is_public(ip.parse().unwrap(), &near);
        for yes in ["1.1.1.1", "140.82.112.3", "100.63.0.1", "100.128.0.1", "2606:4700:4700::1111", "203.1.3.3"] {
            assert!(public(yes), "{yes}");
        }
        for no in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.5",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd7a:115c::1",
            "::ffff:192.168.1.1",
            "64:ff9b::a00:1",
            "2002:c0a8:101::1",
            "2001:db8::1",
            "203.1.2.99",
            "2600:1:2:3ff::9",
        ] {
            assert!(!public(no), "{no}");
        }
    }
}

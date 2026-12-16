//! Wake-on-LAN magic packets.

use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
};

/// Whether this is a MAC address.
pub fn is_mac(mac: &str) -> bool {
    packet(mac).is_ok()
}

/// The magic packet: six 0xff bytes, then the MAC address sixteen times.
fn packet(mac: &str) -> io::Result<Vec<u8>> {
    let bytes: Option<Vec<u8>> = mac
        .split([':', '-'])
        .map(|x| if x.len() == 2 && !x.starts_with('+') { u8::from_str_radix(x, 16).ok() } else { None })
        .collect();
    match bytes {
        Some(b) if b.len() == 6 => Ok([vec![0xff; 6], b.repeat(16)].concat()),
        _ => Err(io::Error::other(format!("{mac:?} is not a MAC address"))),
    }
}

/// Broadcasts a magic packet to `addr`, for example "192.0.2.255:9".
pub fn send(mac: &str, addr: &str) -> io::Result<()> {
    let packet = packet(mac)?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    for _ in 0..3 {
        socket.send_to(&packet, addr)?; // UDP gives no answer, so send a few
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packet() {
        let p = packet("02:00:00:00:00:01").unwrap();
        assert_eq!((p.len(), p[5], p[6], p[101]), (102, 0xff, 2, 1));
        assert!(
            packet("nonsense").is_err() && packet("02:00:00:00:00").is_err() && packet("02:00:00:00:00:+1").is_err()
        );
    }

    #[test]
    fn arrives() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        send("02:00:00:00:00:01", &receiver.local_addr().unwrap().to_string()).unwrap();
        assert_eq!(receiver.recv(&mut [0; 200]).unwrap(), 102);
    }
}

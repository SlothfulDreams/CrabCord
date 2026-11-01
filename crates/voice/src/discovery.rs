//! UDP IP discovery: ask the voice server which public address and port it
//! sees our socket on, so it can send media back to us.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::UdpSocket;

const PACKET_LEN: usize = 74;
const REQUEST: u16 = 0x1;
const RESPONSE: u16 = 0x2;

pub fn request(ssrc: u32) -> [u8; PACKET_LEN] {
    let mut packet = [0u8; PACKET_LEN];
    packet[0..2].copy_from_slice(&REQUEST.to_be_bytes());
    // Length excludes the type and length fields.
    packet[2..4].copy_from_slice(&70u16.to_be_bytes());
    packet[4..8].copy_from_slice(&ssrc.to_be_bytes());
    packet
}

pub fn parse_response(packet: &[u8]) -> Option<(String, u16)> {
    if packet.len() < PACKET_LEN || u16::from_be_bytes([packet[0], packet[1]]) != RESPONSE {
        return None;
    }
    let address = &packet[8..72];
    let end = address
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(address.len());
    let ip = std::str::from_utf8(&address[..end]).ok()?.to_owned();
    let port = u16::from_be_bytes([packet[72], packet[73]]);
    Some((ip, port))
}

/// Runs discovery, retrying a few times since UDP may drop packets.
pub async fn discover(
    socket: &UdpSocket,
    server: SocketAddr,
    ssrc: u32,
) -> std::io::Result<(String, u16)> {
    let mut buffer = [0u8; 128];
    for _ in 0..5 {
        socket.send_to(&request(ssrc), server).await?;
        match tokio::time::timeout(Duration::from_secs(1), socket.recv_from(&mut buffer)).await {
            Ok(Ok((len, _))) => {
                if let Some(result) = parse_response(&buffer[..len]) {
                    return Ok(result);
                }
            }
            Ok(Err(err)) => return Err(err),
            Err(_) => continue,
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "IP discovery timed out",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses() {
        let request = request(0xdead_beef);
        assert_eq!(&request[0..4], &[0, 1, 0, 70]);
        assert_eq!(&request[4..8], &0xdead_beefu32.to_be_bytes());

        let mut response = [0u8; PACKET_LEN];
        response[0..2].copy_from_slice(&RESPONSE.to_be_bytes());
        response[8..8 + 11].copy_from_slice(b"203.0.113.9");
        response[72..74].copy_from_slice(&50_000u16.to_be_bytes());
        assert_eq!(
            parse_response(&response),
            Some(("203.0.113.9".to_owned(), 50_000))
        );
        assert_eq!(parse_response(&request), None);
    }
}

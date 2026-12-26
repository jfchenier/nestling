//! A TURN relay built into Nestling, for the baby monitor away from home.
//!
//! Two phones on different networks (one on mobile data, say) often can't reach each other
//! directly; then the picture and sound go through this relay on the home server. It is reached
//! through the WebSocket `GET /api/v1/monitor/relay` on the app's own address (TURN over TCP in
//! binary messages), so it passes any reverse proxy with nothing to set up. The Android app
//! bridges libwebrtc's `turn:127.0.0.1:<port>?transport=tcp` to it
//! (`app/lib/monitor/relay_bridge.dart`); browsers can't, so the web app has no baby monitor.
//!
//! The phones get short-lived passwords from `GET /families/{id}/monitor` (the usual "TURN REST"
//! scheme: user name = expiry time, password = HMAC of it with a secret made at start), so only
//! signed-in family members can use it. Relays live inside the server, at its own address
//! (`NESTLING_TURN_RELAY_IP`, else found out), which the phone at home can reach and the far phone
//! never needs to. `NESTLING_TURN=off` turns the relay off.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use tokio::sync::mpsc;
use turn::{
    auth::{generate_long_term_credentials, LongTermAuthHandler},
    relay::relay_range::RelayAddressGeneratorRanges,
    server::{
        config::{ConnConfig, ServerConfig},
        Server,
    },
};
use webrtc_util::{vnet::net::Net, Conn};

/// How long a password handed to a phone works (a night of watching, and then some).
const CREDENTIAL_LIFETIME: Duration = Duration::from_secs(24 * 3600);
#[derive(Debug, Clone)]
pub struct TurnConfig {
    pub relay_ports: (u16, u16),
    /// The address relays are announced at (else this server's own).
    pub relay_ip: Option<IpAddr>,
}

impl TurnConfig {
    /// The relay is on unless `NESTLING_TURN=off`; `NESTLING_TURN_RELAY_PORTS` (default
    /// 49160-49200), `NESTLING_TURN_RELAY_IP`.
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if var("NESTLING_TURN").is_some_and(|v| matches!(v.to_lowercase().as_str(), "off" | "false" | "0" | "no")) {
            return Ok(None);
        }
        let relay_ports = parse_range(&var("NESTLING_TURN_RELAY_PORTS").unwrap_or_else(|| "49160-49200".into()))?;
        let relay_ip = match var("NESTLING_TURN_RELAY_IP") {
            Some(ip) => Some(ip.parse().context("NESTLING_TURN_RELAY_IP must be an IP address")?),
            None => None,
        };
        Ok(Some(TurnConfig { relay_ports, relay_ip }))
    }
}

fn parse_range(s: &str) -> anyhow::Result<(u16, u16)> {
    let (a, b) = s.trim().split_once('-').ok_or_else(|| anyhow!("NESTLING_TURN_RELAY_PORTS is like 49160-49200"))?;
    let (a, b): (u16, u16) = (a.trim().parse()?, b.trim().parse()?);
    if a == 0 || b < a {
        bail!("NESTLING_TURN_RELAY_PORTS: the first port must be 1 or more and not above the last");
    }
    Ok((a, b))
}

/// The running TURN server; hands out passwords for it.
pub struct Turn {
    pub config: TurnConfig,
    secret: String,
    /// TURN over TCP: the WebSocket's connections (and the TCP port's).
    streams: Arc<StreamConn>,
    _server: Server,
}

impl Turn {
    /// Starts the relay, reached through [Turn::serve_websocket].
    pub async fn start(config: TurnConfig) -> anyhow::Result<Arc<Turn>> {
        let ip = match config.relay_ip {
            Some(ip) => ip,
            None => own_ip()?,
        };
        let streams = StreamConn::new(SocketAddr::new(ip, 0));
        let secret = crate::util::random_token();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn: streams.clone(),
                relay_addr_generator: Box::new(RelayAddressGeneratorRanges {
                    relay_address: ip,
                    min_port: config.relay_ports.0,
                    max_port: config.relay_ports.1,
                    max_retries: 20,
                    address: "0.0.0.0".into(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: "nestling".into(),
            auth_handler: Arc::new(LongTermAuthHandler::new(secret.clone())),
            channel_bind_timeout: Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await
        .map_err(|e| anyhow!("TURN: {e}"))?;
        tracing::info!(
            "baby monitor relay (TURN) through /api/v1/monitor/relay, relays at {ip} on UDP {}-{}",
            config.relay_ports.0,
            config.relay_ports.1,
        );
        Ok(Arc::new(Turn { config, secret, streams, _server: server }))
    }

    /// A fresh user name and password for the relay.
    pub fn credentials(&self) -> (String, String) {
        generate_long_term_credentials(&self.secret, CREDENTIAL_LIFETIME).unwrap_or_default()
    }

    /// Serves one WebSocket connection: TURN over TCP, in binary messages both ways.
    pub async fn serve_websocket(self: Arc<Self>, ws: axum::extract::ws::WebSocket) {
        use axum::extract::ws::Message;
        use futures::{SinkExt, StreamExt};
        let (mut sink, mut stream) = ws.split();
        let (peer, inbox, mut outbox) = self.streams.open();
        tokio::spawn(async move {
            while let Some(frame) = outbox.recv().await {
                if sink.send(Message::Binary(frame.into())).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let mut buf = Vec::new();
        while let Some(Ok(msg)) = stream.next().await {
            match msg {
                Message::Binary(bytes) => buf.extend_from_slice(&bytes),
                Message::Close(_) => break,
                _ => continue,
            }
            if !forward_frames(&mut buf, peer, &inbox).await {
                break;
            }
        }
        self.streams.close(peer);
    }
}

/// Passes on every whole frame in `buf`; false when the stream isn't TURN or the server is gone.
async fn forward_frames(buf: &mut Vec<u8>, peer: SocketAddr, inbox: &Inbox) -> bool {
    loop {
        match take_frame(buf) {
            Ok(Some(frame)) => {
                if inbox.send((frame, peer)).await.is_err() {
                    return false;
                }
            }
            Ok(None) => return true,
            Err(()) => return false,
        }
    }
}

/// This server's own address on its network (where the phone at home can reach the relays).
fn own_ip() -> anyhow::Result<IpAddr> {
    // Connecting a UDP socket sends nothing; it only picks the outgoing interface.
    let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
    s.connect("192.0.2.1:9").context("TURN: can't find this server's address; set NESTLING_TURN_RELAY_IP")?;
    Ok(s.local_addr()?.ip())
}

/// Where a connection's frames go: to the TURN server, with the connection's address.
type Inbox = mpsc::Sender<(Vec<u8>, SocketAddr)>;

/// TURN over TCP (RFC 8656 §11.5): STUN messages and ChannelData (padded to 4 bytes) one after
/// the other on each connection. The TURN server wants one packet socket, so this presents every
/// connection (TCP or WebSocket) as packets from an address of its own.
struct StreamConn {
    local: SocketAddr,
    inbox_tx: Inbox,
    inbox: tokio::sync::Mutex<mpsc::Receiver<(Vec<u8>, SocketAddr)>>,
    peers: std::sync::Mutex<HashMap<SocketAddr, mpsc::UnboundedSender<Vec<u8>>>>,
    next: std::sync::atomic::AtomicU32,
}

impl StreamConn {
    fn new(local: SocketAddr) -> Arc<StreamConn> {
        let (inbox_tx, rx) = mpsc::channel(1024);
        Arc::new(StreamConn { local, inbox_tx, inbox: tokio::sync::Mutex::new(rx), peers: Default::default(), next: 1.into() })
    }

    /// A new connection: its own address (in 100.64.0.0/10, never a real peer), where to pass
    /// what it sends, and what the server sends it.
    fn open(&self) -> (SocketAddr, Inbox, mpsc::UnboundedReceiver<Vec<u8>>) {
        let n = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ip = std::net::Ipv4Addr::from(0x6440_0000 | (n & 0x3f_ffff));
        let peer = SocketAddr::new(IpAddr::V4(ip), 1);
        let (tx, rx) = mpsc::unbounded_channel();
        self.peers.lock().unwrap().insert(peer, tx);
        (peer, self.inbox_tx.clone(), rx)
    }

    fn close(&self, peer: SocketAddr) {
        self.peers.lock().unwrap().remove(&peer);
    }
}

/// Takes one STUN message or ChannelData message (without its padding) off the front of `buf`;
/// `Ok(None)` while it is still incomplete, `Err` when the stream isn't TURN.
fn take_frame(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>, ()> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let (total, padded) = match buf[0] >> 6 {
        0 => (20 + len, 20 + len),                 // STUN: 20-byte header, body a multiple of 4
        1 => (4 + len, (4 + len).div_ceil(4) * 4), // ChannelData, padded over TCP
        _ => return Err(()),
    };
    if buf.len() < padded {
        return Ok(None);
    }
    let mut frame: Vec<u8> = buf.drain(..padded).collect();
    frame.truncate(total);
    Ok(Some(frame))
}

#[async_trait]
impl Conn for StreamConn {
    async fn connect(&self, _addr: SocketAddr) -> webrtc_util::Result<()> {
        Err(webrtc_util::Error::Other("not supported".into()))
    }
    async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
        Ok(self.recv_from(buf).await?.0)
    }
    async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
        let mut inbox = self.inbox.lock().await;
        loop {
            let (frame, peer) = inbox.recv().await.ok_or(webrtc_util::Error::ErrClosedListener)?;
            // Bigger than the server's buffer: drop it (TURN traffic stays well under).
            if frame.len() <= buf.len() {
                buf[..frame.len()].copy_from_slice(&frame);
                return Ok((frame.len(), peer));
            }
        }
    }
    async fn send(&self, _buf: &[u8]) -> webrtc_util::Result<usize> {
        Err(webrtc_util::Error::Other("not supported".into()))
    }
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
        let mut frame = buf.to_vec();
        if buf.first().is_some_and(|b| b >> 6 == 1) {
            frame.resize(buf.len().div_ceil(4) * 4, 0);
        }
        // A peer that has gone away: the packet is lost, as it would be over UDP.
        if let Some(peer) = self.peers.lock().unwrap().get(&target) {
            let _ = peer.send(frame);
        }
        Ok(buf.len())
    }
    fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
        Ok(self.local)
    }
    fn remote_addr(&self) -> Option<SocketAddr> {
        None
    }
    async fn close(&self) -> webrtc_util::Result<()> {
        Ok(())
    }
    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_ports() {
        assert_eq!(parse_range("49160-49200").unwrap(), (49160, 49200));
        assert!(parse_range("50-10").is_err());
        assert!(parse_range("0-10").is_err());
        assert!(parse_range("abc").is_err());
    }

    #[test]
    fn frames_over_tcp() {
        // A STUN binding request (20-byte header, no body), then ChannelData of 5 bytes padded to 8.
        let mut bytes = vec![0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xa4, 0x42];
        bytes.extend([7u8; 12]);
        bytes.extend([0x40, 0x00, 0x00, 0x05, 1, 2, 3, 4, 5, 0, 0]);
        assert_eq!(take_frame(&mut bytes).unwrap().unwrap().len(), 20);
        assert_eq!(take_frame(&mut bytes).unwrap(), None, "the padding isn't all there yet");
        bytes.push(0);
        assert_eq!(take_frame(&mut bytes).unwrap().unwrap(), vec![0x40, 0x00, 0x00, 0x05, 1, 2, 3, 4, 5]);
        assert!(bytes.is_empty());
        assert!(take_frame(&mut vec![0xff, 0, 0, 0]).is_err());
    }
}

//! A TURN relay built into Nestling, for the baby monitor away from home.
//!
//! Two phones on different networks (one on mobile data, say) often can't reach each other
//! directly; then the picture and sound go through this relay on the home server. The phones get
//! short-lived passwords from `GET /families/{id}/monitor` (the usual "TURN REST" scheme: user
//! name = expiry time, password = HMAC of it with a secret made at start), so only signed-in
//! family members can use it. Relays live inside the server, at its own address
//! (`NESTLING_TURN_RELAY_IP`, else found out), which the phone at home can reach and the far
//! phone never needs to.
//!
//! Ways in:
//! - **The WebSocket** `GET /api/v1/monitor/relay` (on by default; `NESTLING_TURN=off` turns the
//!   relay off): TURN over TCP carried in binary messages, on the app's own address, so it passes
//!   any reverse proxy. The Android app bridges libwebrtc's `turn:127.0.0.1:<port>?transport=tcp`
//!   to it (`app/lib/monitor/relay_bridge.dart`). Browsers can't, so the web app needs one of:
//! - **TURN over TLS through the proxy** (`NESTLING_TURN_PORT` + `NESTLING_TURN_URL`, e.g.
//!   `turns:turn.example.com:443`): Traefik's TCP router ends TLS and passes the stream on.
//! - **Straight over UDP** (`NESTLING_TURN_PORT` + `NESTLING_TURN_HOST`): phones reach the UDP port
//!   at the home's public address and relays are announced there, so the port and
//!   `NESTLING_TURN_RELAY_PORTS` are forwarded on the router.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    sync::mpsc,
};
use turn::{
    auth::{generate_long_term_credentials, LongTermAuthHandler},
    relay::{relay_range::RelayAddressGeneratorRanges, RelayAddressGenerator},
    server::{
        config::{ConnConfig, ServerConfig},
        Server,
    },
};
use webrtc_util::{vnet::net::Net, Conn};

/// How long a password handed to a phone works (a night of watching, and then some).
const CREDENTIAL_LIFETIME: Duration = Duration::from_secs(24 * 3600);
/// How often the public address is looked up again (home connections change address).
const RESOLVE_EVERY: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct TurnConfig {
    /// Where TURN also listens (TCP and UDP), for `urls` and `host`.
    pub port: Option<u16>,
    /// What the phones are told to use through the reverse proxy (`turns:host:443`, …).
    pub urls: Vec<String>,
    /// The name (or IP) phones use to reach the UDP port from outside (port-forwarding way).
    pub host: Option<String>,
    pub relay_ports: (u16, u16),
    /// The address relays are announced at: the public one (with `host`), else this server's own.
    pub relay_ip: Option<IpAddr>,
}

impl TurnConfig {
    /// The relay is on unless `NESTLING_TURN=off`. `NESTLING_TURN_PORT` with `NESTLING_TURN_URL`
    /// (through the reverse proxy) and/or `NESTLING_TURN_HOST` (UDP, forwarded on the router);
    /// `NESTLING_TURN_RELAY_PORTS` (default 49160-49200), `NESTLING_TURN_RELAY_IP` (alias
    /// `NESTLING_TURN_PUBLIC_IP`).
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if var("NESTLING_TURN").is_some_and(|v| matches!(v.to_lowercase().as_str(), "off" | "false" | "0" | "no")) {
            return Ok(None);
        }
        let port = var("NESTLING_TURN_PORT").map(|p| p.parse::<u16>().context("NESTLING_TURN_PORT must be a port number")).transpose()?;
        let urls: Vec<String> = var("NESTLING_TURN_URL")
            .map(|u| u.split(',').map(|u| ice_url(u.trim())).collect::<anyhow::Result<_>>())
            .transpose()?
            .unwrap_or_default();
        let host = var("NESTLING_TURN_HOST");
        if port.is_none() && (!urls.is_empty() || host.is_some()) {
            bail!("NESTLING_TURN_URL and NESTLING_TURN_HOST need NESTLING_TURN_PORT (where TURN listens)");
        }
        let relay_ports = parse_range(&var("NESTLING_TURN_RELAY_PORTS").unwrap_or_else(|| "49160-49200".into()))?;
        let relay_ip = match var("NESTLING_TURN_RELAY_IP").or_else(|| var("NESTLING_TURN_PUBLIC_IP")) {
            Some(ip) => Some(ip.parse().context("NESTLING_TURN_RELAY_IP must be an IP address")?),
            None => None,
        };
        Ok(Some(TurnConfig { port, urls, host, relay_ports, relay_ip }))
    }
}

/// `turns:turn.example.com:443` → `turns:turn.example.com:443?transport=tcp` (TLS is over TCP).
fn ice_url(u: &str) -> anyhow::Result<String> {
    let scheme = u.split(':').next().unwrap_or_default();
    if !matches!(scheme, "turn" | "turns") || u.len() <= scheme.len() + 1 {
        bail!("NESTLING_TURN_URL: `{u}` should look like turns:turn.example.com:443");
    }
    Ok(if u.contains('?') || scheme == "turn" { u.to_string() } else { format!("{u}?transport=tcp") })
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
    /// Starts the relay: always reachable through [Turn::attach] (the WebSocket), and on
    /// `config.port` (TCP and UDP) when set.
    pub async fn start(config: TurnConfig) -> anyhow::Result<Arc<Turn>> {
        let ip = match (config.relay_ip, &config.host) {
            (Some(ip), _) => ip,
            (None, Some(host)) => resolve(host).await?,
            (None, None) => own_ip()?,
        };
        let relay = Arc::new(RwLock::new(ip));
        if let (None, Some(host)) = (config.relay_ip, config.host.clone()) {
            let relay = relay.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(RESOLVE_EVERY).await;
                    if let Ok(ip) = resolve(&host).await {
                        let mut cur = relay.write().unwrap();
                        if *cur != ip {
                            tracing::info!("baby monitor relay: public address is now {ip}");
                            *cur = ip;
                        }
                    }
                }
            });
        }
        let generator = || {
            Box::new(PublicRelay {
                public: relay.clone(),
                inner: RelayAddressGeneratorRanges {
                    relay_address: IpAddr::from([0, 0, 0, 0]),
                    min_port: config.relay_ports.0,
                    max_port: config.relay_ports.1,
                    max_retries: 20,
                    address: "0.0.0.0".into(),
                    net: Arc::new(Net::new(None)),
                },
            })
        };
        let streams = StreamConn::new(SocketAddr::new(ip, config.port.unwrap_or(0)));
        let mut conn_configs = vec![ConnConfig { conn: streams.clone(), relay_addr_generator: generator() }];
        if let Some(port) = config.port {
            let udp = UdpSocket::bind(("0.0.0.0", port)).await.with_context(|| format!("TURN: can't listen on UDP port {port}"))?;
            let tcp = TcpListener::bind(("0.0.0.0", port)).await.with_context(|| format!("TURN: can't listen on TCP port {port}"))?;
            conn_configs.push(ConnConfig { conn: Arc::new(udp), relay_addr_generator: generator() });
            let streams = streams.clone();
            tokio::spawn(async move {
                while let Ok((stream, peer)) = tcp.accept().await {
                    let _ = stream.set_nodelay(true);
                    let (read, write) = stream.into_split();
                    tokio::spawn(streams.clone().serve_tcp(peer, read, write));
                }
            });
        }
        let secret = crate::util::random_token();
        let server = Server::new(ServerConfig {
            conn_configs,
            realm: "nestling".into(),
            auth_handler: Arc::new(LongTermAuthHandler::new(secret.clone())),
            channel_bind_timeout: Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await
        .map_err(|e| anyhow!("TURN: {e}"))?;
        let extra = match config.port {
            Some(port) => format!("; also on TCP and UDP {port} for {}", Turn::urls(&config).join(", ")),
            None => String::new(),
        };
        tracing::info!(
            "baby monitor relay (TURN) through /api/v1/monitor/relay, relays at {ip} on UDP {}-{}{extra}",
            config.relay_ports.0,
            config.relay_ports.1,
        );
        Ok(Arc::new(Turn { config, secret, streams, _server: server }))
    }

    /// What the phones are told besides the WebSocket: the proxy's address(es), then the UDP way.
    fn urls(config: &TurnConfig) -> Vec<String> {
        let mut urls = config.urls.clone();
        if let (Some(host), Some(port)) = (&config.host, config.port) {
            let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
            urls.push(format!("stun:{host}:{port}"));
            urls.push(format!("turn:{host}:{port}?transport=udp"));
        }
        urls
    }

    /// A fresh user name and password for the relay.
    pub fn credentials(&self) -> (String, String) {
        generate_long_term_credentials(&self.secret, CREDENTIAL_LIFETIME).unwrap_or_default()
    }

    /// The ICE server entry for the proxy or UDP way, with a fresh password (none without them).
    pub fn ice_server(&self) -> Option<Value> {
        let urls = Turn::urls(&self.config);
        if urls.is_empty() {
            return None;
        }
        let (username, credential) = self.credentials();
        Some(json!({ "urls": urls, "username": username, "credential": credential }))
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

async fn resolve(host: &str) -> anyhow::Result<IpAddr> {
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Ok(ip);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 0)).await.with_context(|| format!("TURN: can't look up {host}"))?.collect();
    addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).map(|a| a.ip()).ok_or_else(|| anyhow!("TURN: {host} has no address"))
}

/// Relays from the port range, announced at the (current) public address.
struct PublicRelay {
    public: Arc<RwLock<IpAddr>>,
    inner: RelayAddressGeneratorRanges,
}

#[async_trait]
impl RelayAddressGenerator for PublicRelay {
    fn validate(&self) -> Result<(), turn::Error> {
        self.inner.validate()
    }

    fn supports_family(&self, use_ipv4: bool) -> bool {
        self.public.read().unwrap().is_ipv4() == use_ipv4
    }

    async fn allocate_conn(&self, use_ipv4: bool, requested_port: u16) -> Result<(Arc<dyn Conn + Send + Sync>, SocketAddr), turn::Error> {
        if !self.supports_family(use_ipv4) {
            return Err(turn::Error::ErrInvalidRequestedFamilyValue);
        }
        // The inner generator checks the family of its own (placeholder) address: always IPv4.
        let (conn, mut addr) = self.inner.allocate_conn(true, requested_port).await?;
        addr.set_ip(*self.public.read().unwrap());
        Ok((conn, addr))
    }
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

    async fn serve_tcp(self: Arc<Self>, _from: SocketAddr, mut read: impl AsyncReadExt + Unpin, mut write: impl AsyncWriteExt + Unpin + Send + 'static) {
        let (peer, inbox, mut outbox) = self.open();
        tokio::spawn(async move {
            while let Some(frame) = outbox.recv().await {
                if write.write_all(&frame).await.is_err() {
                    break;
                }
            }
        });
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 16 * 1024];
        while let Ok(n) = read.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if !forward_frames(&mut buf, peer, &inbox).await {
                break;
            }
        }
        self.close(peer);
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

    #[test]
    fn proxy_urls() {
        assert_eq!(ice_url("turns:turn.example.com:443").unwrap(), "turns:turn.example.com:443?transport=tcp");
        assert_eq!(ice_url("turn:turn.example.com:3478?transport=tcp").unwrap(), "turn:turn.example.com:3478?transport=tcp");
        assert!(ice_url("https://turn.example.com").is_err());
    }

    /// A phone with the handed-out password gets a relay at the public address; a wrong one doesn't.
    #[tokio::test]
    async fn relays_with_the_handed_out_password() {
        use turn::client::{Client, ClientConfig};
        let cfg = TurnConfig { port: Some(34780), urls: vec![], host: Some("127.0.0.1".into()), relay_ports: (34800, 34810), relay_ip: None };
        let turn = Turn::start(cfg).await.unwrap();
        let ice = turn.ice_server().unwrap();
        assert_eq!(ice["urls"][1], "turn:127.0.0.1:34780?transport=udp");
        let allocate = |user: String, pass: String| async move {
            let conn = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let client = Client::new(ClientConfig {
                stun_serv_addr: "127.0.0.1:34780".into(),
                turn_serv_addr: "127.0.0.1:34780".into(),
                username: user,
                password: pass,
                realm: "nestling".into(),
                software: String::new(),
                rto_in_ms: 0,
                conn: Arc::new(conn),
                vnet: None,
            })
            .await
            .unwrap();
            client.listen().await.unwrap();
            let relay = tokio::time::timeout(Duration::from_secs(10), client.allocate()).await.unwrap();
            let addr = relay.as_ref().ok().map(|r| r.local_addr().unwrap());
            client.close().await.ok();
            addr
        };
        let user = ice["username"].as_str().unwrap().to_string();
        let addr = allocate(user.clone(), ice["credential"].as_str().unwrap().to_string()).await.expect("relay");
        assert_eq!(addr.ip(), IpAddr::from([127, 0, 0, 1]));
        assert!((34800..=34810).contains(&addr.port()), "{addr}");
        assert!(allocate(user, "wrong".into()).await.is_none());
    }
}

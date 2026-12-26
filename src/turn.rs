//! A TURN server built into Nestling, for the baby monitor away from home.
//!
//! Two phones on different networks (one on mobile data, say) often can't reach each other
//! directly. With `NESTLING_TURN_PORT` set, Nestling also listens for TURN on that port (TCP and
//! UDP) and relays the monitor's picture and sound through the home server. The phones get
//! short-lived passwords from `GET /families/{id}/monitor` (the usual "TURN REST" scheme: user
//! name = expiry time, password = HMAC of it with a secret made at start), so only signed-in
//! family members can use the relay.
//!
//! Two ways in:
//! - **Through the reverse proxy** (`NESTLING_TURN_URL`, e.g. `turns:turn.example.com:443`): the
//!   proxy (Traefik's TCP router) ends TLS on 443 and passes the stream to the TCP port. No port to
//!   open: the relays themselves live inside the server, at its own address
//!   (`NESTLING_TURN_RELAY_IP`, else found out), which the phone at home can reach and the far
//!   phone never needs to.
//! - **Straight over UDP** (`NESTLING_TURN_HOST`): phones reach the UDP port at the home's public
//!   address, and relays are announced there too, so the port and `NESTLING_TURN_RELAY_PORTS` have
//!   to be forwarded on the router. Lower latency, more setup.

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
    /// Where the TURN server listens (TCP and UDP).
    pub port: u16,
    /// What the phones are told to use through the reverse proxy (`turns:host:443`, …).
    pub urls: Vec<String>,
    /// The name (or IP) phones use to reach the UDP port from outside (port-forwarding way).
    pub host: Option<String>,
    pub relay_ports: (u16, u16),
    /// The address relays are announced at: the public one (with `host`), else this server's own.
    pub relay_ip: Option<IpAddr>,
}

impl TurnConfig {
    /// `NESTLING_TURN_PORT` turns it on, with `NESTLING_TURN_URL` (through the reverse proxy) and/or
    /// `NESTLING_TURN_HOST` (UDP, forwarded on the router); `NESTLING_TURN_RELAY_PORTS` (default
    /// 49160-49200), `NESTLING_TURN_RELAY_IP` (alias `NESTLING_TURN_PUBLIC_IP`).
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(port) = var("NESTLING_TURN_PORT") else { return Ok(None) };
        let port: u16 = port.parse().context("NESTLING_TURN_PORT must be a port number")?;
        let urls: Vec<String> = var("NESTLING_TURN_URL")
            .map(|u| u.split(',').map(|u| ice_url(u.trim())).collect::<anyhow::Result<_>>())
            .transpose()?
            .unwrap_or_default();
        let host = var("NESTLING_TURN_HOST");
        if urls.is_empty() && host.is_none() {
            bail!("NESTLING_TURN_PORT needs NESTLING_TURN_URL (through the reverse proxy, e.g. turns:turn.example.com:443) or NESTLING_TURN_HOST");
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
    _server: Server,
}

impl Turn {
    /// Starts listening on `config.port` (TCP and UDP).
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
        let udp = Arc::new(UdpSocket::bind(("0.0.0.0", config.port)).await.with_context(|| format!("TURN: can't listen on UDP port {}", config.port))?);
        let tcp = TcpListener::bind(("0.0.0.0", config.port)).await.with_context(|| format!("TURN: can't listen on TCP port {}", config.port))?;
        let secret = crate::util::random_token();
        let server = Server::new(ServerConfig {
            conn_configs: vec![
                ConnConfig { conn: udp, relay_addr_generator: generator() },
                ConnConfig { conn: TcpConn::spawn(tcp)?, relay_addr_generator: generator() },
            ],
            realm: "nestling".into(),
            auth_handler: Arc::new(LongTermAuthHandler::new(secret.clone())),
            channel_bind_timeout: Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await
        .map_err(|e| anyhow!("TURN: {e}"))?;
        tracing::info!(
            "baby monitor relay (TURN) on TCP and UDP {}, relays at {ip} on UDP {}-{}; phones use {}",
            config.port,
            config.relay_ports.0,
            config.relay_ports.1,
            Turn::urls(&config).join(", ")
        );
        Ok(Arc::new(Turn { config, secret, _server: server }))
    }

    /// What the phones are told: the proxy's address(es), then the UDP way.
    fn urls(config: &TurnConfig) -> Vec<String> {
        let mut urls = config.urls.clone();
        if let Some(host) = &config.host {
            let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
            let port = config.port;
            urls.push(format!("stun:{host}:{port}"));
            urls.push(format!("turn:{host}:{port}?transport=udp"));
        }
        urls
    }

    /// The ICE server entry a phone uses, with a fresh password.
    pub fn ice_server(&self) -> Value {
        let (username, credential) = generate_long_term_credentials(&self.secret, CREDENTIAL_LIFETIME).unwrap_or_default();
        json!({ "urls": Turn::urls(&self.config), "username": username, "credential": credential })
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

/// TURN over TCP (RFC 8656 §11.5): STUN messages and ChannelData (padded to 4 bytes) one after
/// the other on each connection. The TURN server wants one packet socket, so this presents every
/// connection as packets from its peer address.
struct TcpConn {
    local: SocketAddr,
    inbox: tokio::sync::Mutex<mpsc::Receiver<(Vec<u8>, SocketAddr)>>,
    peers: Arc<std::sync::Mutex<HashMap<SocketAddr, mpsc::UnboundedSender<Vec<u8>>>>>,
}

impl TcpConn {
    fn spawn(listener: TcpListener) -> anyhow::Result<Arc<TcpConn>> {
        let local = listener.local_addr()?;
        let (tx, rx) = mpsc::channel(1024);
        let peers: Arc<std::sync::Mutex<HashMap<SocketAddr, mpsc::UnboundedSender<Vec<u8>>>>> = Arc::default();
        let conn = Arc::new(TcpConn { local, inbox: tokio::sync::Mutex::new(rx), peers: peers.clone() });
        tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                tracing::debug!("TURN over TCP: {peer} connected");
                let _ = stream.set_nodelay(true);
                let (mut read, mut write) = stream.into_split();
                let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
                peers.lock().unwrap().insert(peer, out_tx);
                tokio::spawn(async move {
                    while let Some(frame) = out_rx.recv().await {
                        if write.write_all(&frame).await.is_err() {
                            break;
                        }
                    }
                });
                let (tx, peers) = (tx.clone(), peers.clone());
                tokio::spawn(async move {
                    loop {
                        let frame = match read_frame(&mut read).await {
                            Ok(f) => f,
                            Err(e) => {
                                tracing::debug!("TURN over TCP: {peer} closed ({e})");
                                break;
                            }
                        };
                        if tx.send((frame, peer)).await.is_err() {
                            break;
                        }
                    }
                    peers.lock().unwrap().remove(&peer);
                });
            }
        });
        Ok(conn)
    }
}

/// One STUN message or ChannelData message (without its padding).
async fn read_frame(r: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Vec<u8>> {
    let mut head = [0u8; 4];
    r.read_exact(&mut head).await?;
    let len = u16::from_be_bytes([head[2], head[3]]) as usize;
    let (total, padded) = match head[0] >> 6 {
        0 => (20 + len, 20 + len),                     // STUN: 20-byte header, body a multiple of 4
        1 => (4 + len, (4 + len).div_ceil(4) * 4),     // ChannelData, padded over TCP
        _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not TURN")),
    };
    let mut frame = vec![0u8; padded];
    frame[..4].copy_from_slice(&head);
    r.read_exact(&mut frame[4..]).await?;
    frame.truncate(total);
    Ok(frame)
}

#[async_trait]
impl Conn for TcpConn {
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

    #[tokio::test]
    async fn frames_over_tcp() {
        // A STUN binding request (20-byte header, no body), then ChannelData of 5 bytes padded to 8.
        let mut bytes = vec![0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xa4, 0x42];
        bytes.extend([7u8; 12]);
        bytes.extend([0x40, 0x00, 0x00, 0x05, 1, 2, 3, 4, 5, 0, 0, 0]);
        let mut r = &bytes[..];
        assert_eq!(read_frame(&mut r).await.unwrap().len(), 20);
        assert_eq!(read_frame(&mut r).await.unwrap(), vec![0x40, 0x00, 0x00, 0x05, 1, 2, 3, 4, 5]);
        assert!(read_frame(&mut r).await.is_err());
        let mut junk = &[0xffu8, 0, 0, 0][..];
        assert!(read_frame(&mut junk).await.is_err());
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
        let cfg = TurnConfig { port: 34780, urls: vec![], host: Some("127.0.0.1".into()), relay_ports: (34800, 34810), relay_ip: None };
        let turn = Turn::start(cfg).await.unwrap();
        let ice = turn.ice_server();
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

//! A TURN server built into Nestling, for the baby monitor away from home.
//!
//! Two phones on different networks (one on mobile data, say) often can't reach each other
//! directly. With `NESTLING_TURN_PORT` set, Nestling also listens for TURN on that UDP port and
//! relays the monitor's picture and sound through the home server (from the relay ports
//! `NESTLING_TURN_RELAY_PORTS`). The phones get short-lived passwords from
//! `GET /families/{id}/monitor` (the usual "TURN REST" scheme: user name = expiry time,
//! password = HMAC of it with a secret made at start), so only signed-in family members can
//! use the relay. It also answers STUN, so phones learn their public address from it.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::net::UdpSocket;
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
    /// The name (or IP) phones use to reach this server from outside.
    pub host: String,
    pub port: u16,
    pub relay_ports: (u16, u16),
    /// The public IP given out for relays; looked up from `host` when not set.
    pub public_ip: Option<IpAddr>,
}

impl TurnConfig {
    /// `NESTLING_TURN_PORT` turns it on; `NESTLING_TURN_HOST` (else `NESTLING_PUBLIC_URL`'s host),
    /// `NESTLING_TURN_RELAY_PORTS` (default 49160-49200), `NESTLING_TURN_PUBLIC_IP`.
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let Some(port) = std::env::var("NESTLING_TURN_PORT").ok().filter(|p| !p.trim().is_empty()) else {
            return Ok(None);
        };
        let port: u16 = port.trim().parse().context("NESTLING_TURN_PORT must be a port number")?;
        let host = match std::env::var("NESTLING_TURN_HOST").ok().filter(|h| !h.trim().is_empty()) {
            Some(h) => h.trim().to_string(),
            None => std::env::var("NESTLING_PUBLIC_URL")
                .ok()
                .and_then(|u| reqwest::Url::parse(&u).ok()?.host_str().map(str::to_string))
                .ok_or_else(|| anyhow!("NESTLING_TURN_PORT needs NESTLING_TURN_HOST (or NESTLING_PUBLIC_URL)"))?,
        };
        let relay_ports = parse_range(&std::env::var("NESTLING_TURN_RELAY_PORTS").unwrap_or_else(|_| "49160-49200".into()))?;
        let public_ip = match std::env::var("NESTLING_TURN_PUBLIC_IP").ok().filter(|v| !v.trim().is_empty()) {
            Some(ip) => Some(ip.trim().parse().context("NESTLING_TURN_PUBLIC_IP must be an IP address")?),
            None => None,
        };
        Ok(Some(TurnConfig { host, port, relay_ports, public_ip }))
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
    _server: Server,
}

impl Turn {
    /// Starts listening on UDP `config.port`.
    pub async fn start(config: TurnConfig) -> anyhow::Result<Arc<Turn>> {
        let ip = match config.public_ip {
            Some(ip) => ip,
            None => resolve(&config.host).await?,
        };
        let public = Arc::new(RwLock::new(ip));
        if config.public_ip.is_none() {
            let (host, public) = (config.host.clone(), public.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(RESOLVE_EVERY).await;
                    if let Ok(ip) = resolve(&host).await {
                        let mut cur = public.write().unwrap();
                        if *cur != ip {
                            tracing::info!("baby monitor relay: public address is now {ip}");
                            *cur = ip;
                        }
                    }
                }
            });
        }
        let conn = Arc::new(UdpSocket::bind(("0.0.0.0", config.port)).await.with_context(|| format!("TURN: can't listen on UDP port {}", config.port))?);
        let secret = crate::util::random_token();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn,
                relay_addr_generator: Box::new(PublicRelay {
                    public,
                    inner: RelayAddressGeneratorRanges {
                        relay_address: IpAddr::from([0, 0, 0, 0]),
                        min_port: config.relay_ports.0,
                        max_port: config.relay_ports.1,
                        max_retries: 20,
                        address: "0.0.0.0".into(),
                        net: Arc::new(Net::new(None)),
                    },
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
            "baby monitor relay (TURN) on UDP {}, relays on UDP {}-{}, public address {ip} ({})",
            config.port,
            config.relay_ports.0,
            config.relay_ports.1,
            config.host
        );
        Ok(Arc::new(Turn { config, secret, _server: server }))
    }

    /// The ICE server entry a phone uses, with a fresh password.
    pub fn ice_server(&self) -> Value {
        let (username, credential) = generate_long_term_credentials(&self.secret, CREDENTIAL_LIFETIME).unwrap_or_default();
        let host = if self.config.host.contains(':') && !self.config.host.starts_with('[') {
            format!("[{}]", self.config.host)
        } else {
            self.config.host.clone()
        };
        let port = self.config.port;
        json!({
            "urls": [format!("stun:{host}:{port}"), format!("turn:{host}:{port}?transport=udp")],
            "username": username,
            "credential": credential,
        })
    }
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

    /// A phone with the handed-out password gets a relay at the public address; a wrong one doesn't.
    #[tokio::test]
    async fn relays_with_the_handed_out_password() {
        use turn::client::{Client, ClientConfig};
        let cfg = TurnConfig { host: "127.0.0.1".into(), port: 34780, relay_ports: (34800, 34810), public_ip: None };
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

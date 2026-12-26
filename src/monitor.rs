//! Baby monitor: one phone of a family is the camera, another watches it.
//!
//! The video and sound go straight from phone to phone (WebRTC); the server only passes the
//! few messages the two phones need to find each other (offer, answer, ICE candidates). Nothing
//! is stored: each phone keeps an *inbox* open (an SSE stream) while its monitor screen is
//! open, and a camera is listed while its inbox is open.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
};

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderName, HeaderValue, StatusCode},
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        IntoResponse,
    },
    Json,
};
use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::{
    auth::{require_member, AuthUser},
    error::{bad, AppError, AppResult},
    routes::insights::KEEP_ALIVE,
    state::AppState,
    util::{fmt_utc, now_ms},
};

/// Open inboxes per family (cameras and monitors together).
const MAX_PEERS: usize = 32;
/// A signalling message (an SDP offer is a few KB).
pub const MAX_MESSAGE: usize = 64 * 1024;

/// The open inboxes, by family and then by the phone's own id.
#[derive(Default)]
pub struct Hub {
    families: Mutex<HashMap<String, HashMap<String, Inbox>>>,
    /// STUN/TURN servers handed to the phones (`NESTLING_ICE_SERVERS`, a JSON list of
    /// `{"urls": …, "username"?, "credential"?}`). Empty: phones only reach each other on the
    /// same network.
    pub ice_servers: Vec<Value>,
    /// The built-in relay (`NESTLING_TURN_PORT`), handed out with a fresh password each time.
    pub turn: Option<Arc<crate::turn::Turn>>,
}

struct Inbox {
    tx: mpsc::UnboundedSender<Value>,
    user_id: String,
    /// Set for a camera: what it is called and who opened it.
    camera: Option<Camera>,
    /// Told apart from a newer inbox with the same id (a reconnect), so the old one's end
    /// doesn't remove the new one.
    serial: u64,
}

#[derive(Clone, Serialize)]
pub struct Camera {
    pub id: String,
    pub name: String,
    pub user_name: String,
    pub since: String,
    /// Sound only (no picture).
    pub audio_only: bool,
}

impl Hub {
    pub fn new(ice_servers: Vec<Value>, turn: Option<Arc<crate::turn::Turn>>) -> Self {
        Hub { ice_servers, turn, ..Default::default() }
    }

    /// What the phones use to reach each other: the built-in relay first, then the configured ones.
    pub fn ice_servers(&self) -> Vec<Value> {
        self.turn.iter().filter_map(|t| t.ice_server()).chain(self.ice_servers.iter().cloned()).collect()
    }

    fn cameras(&self, family_id: &str) -> Vec<Camera> {
        let families = self.families.lock().unwrap();
        let mut cams: Vec<Camera> =
            families.get(family_id).map(|f| f.values().filter_map(|i| i.camera.clone()).collect()).unwrap_or_default();
        cams.sort_by(|a, b| a.since.cmp(&b.since));
        cams
    }

    fn open(&self, family_id: &str, peer: &str, user_id: &str, camera: Option<Camera>, serial: u64) -> AppResult<mpsc::UnboundedReceiver<Value>> {
        let mut families = self.families.lock().unwrap();
        let family = families.entry(family_id.to_string()).or_default();
        if let Some(old) = family.get(peer) {
            if old.user_id != user_id {
                return Err(AppError::Conflict("this id is in use".into()));
            }
        } else if family.len() >= MAX_PEERS {
            return Err(AppError::TooManyRequests("too many monitors open in this family".into()));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        // Replacing an older inbox ends its stream (its sender is dropped).
        family.insert(peer.to_string(), Inbox { tx, user_id: user_id.to_string(), camera, serial });
        Ok(rx)
    }

    fn close(&self, family_id: &str, peer: &str, serial: u64) {
        let mut families = self.families.lock().unwrap();
        if let Some(family) = families.get_mut(family_id) {
            if family.get(peer).is_some_and(|i| i.serial == serial) {
                family.remove(peer);
            }
            if family.is_empty() {
                families.remove(family_id);
            }
        }
    }

    fn send(&self, family_id: &str, from: &str, user_id: &str, to: &str, data: Value) -> AppResult<()> {
        let families = self.families.lock().unwrap();
        let family = families.get(family_id).ok_or(AppError::NotFound("peer"))?;
        // Only from an inbox of the caller's own, so the other phone knows where to answer.
        if !family.get(from).is_some_and(|i| i.user_id == user_id) {
            return bad("`from` must be an inbox this account has open");
        }
        let inbox = family.get(to).ok_or(AppError::NotFound("peer"))?;
        inbox.tx.send(json!({ "from": from, "data": data })).map_err(|_| AppError::NotFound("peer"))
    }
}

/// Removes the inbox when its stream ends (the phone left or lost the connection).
struct Leave {
    hub: Arc<Hub>,
    family_id: String,
    peer: String,
    serial: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.hub.close(&self.family_id, &self.peer, self.serial);
    }
}

fn check_peer(id: &str) -> AppResult<()> {
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return bad("a peer id is 1 to 64 letters, digits, `-` or `_`");
    }
    Ok(())
}

/// `GET /families/{id}/monitor`: the cameras open now and the STUN/TURN servers to use.
pub async fn status(State(state): State<AppState>, user: AuthUser, Path(family_id): Path<String>) -> AppResult<Json<Value>> {
    require_member(&state.db, &family_id, &user.id).await?;
    Ok(Json(json!({
        "cameras": state.monitor.cameras(&family_id),
        "ice_servers": state.monitor.ice_servers(),
        // The built-in relay through `/monitor/relay` (TURN over a WebSocket), for the Android app.
        "relay": state.monitor.turn.as_ref().map(|t| {
            let (username, credential) = t.credentials();
            json!({ "path": "/api/v1/monitor/relay", "username": username, "credential": credential })
        }),
    })))
}

#[derive(Deserialize)]
pub struct InboxQuery {
    /// Set by a camera: the name the monitors see (e.g. "Nursery").
    pub camera: Option<String>,
    #[serde(default)]
    pub audio_only: bool,
}

/// `GET /families/{id}/monitor/peers/{peer}`: this phone's inbox, as Server-Sent Events
/// (`ready`, then `signal` with `{"from", "data"}` for each message, `ping` every 15 s).
/// With `?camera=<name>` the phone is listed as a camera while the stream is open.
pub async fn inbox(
    State(state): State<AppState>,
    user: AuthUser,
    Path((family_id, peer)): Path<(String, String)>,
    Query(q): Query<InboxQuery>,
) -> AppResult<impl IntoResponse> {
    require_member(&state.db, &family_id, &user.id).await?;
    check_peer(&peer)?;
    let camera = match q.camera {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 60 {
                return bad("a camera name is 1 to 60 characters");
            }
            Some(Camera { id: peer.clone(), name: name.to_string(), user_name: user.name.clone(), since: fmt_utc(now_ms()), audio_only: q.audio_only })
        }
        None => None,
    };
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let rx = state.monitor.open(&family_id, &peer, &user.id, camera, serial)?;
    let leave = Leave { hub: state.monitor.clone(), family_id, peer, serial };
    let hello = stream::once(async { Ok::<_, Infallible>(SseEvent::default().event("ready").data("{}")) });
    let messages = UnboundedReceiverStream::new(rx).map(move |msg| {
        let _keep = &leave;
        Ok(SseEvent::default().event("signal").data(msg.to_string()))
    });
    let sse = Sse::new(hello.chain(messages)).keep_alive(KeepAlive::new().interval(KEEP_ALIVE).event(SseEvent::default().event("ping").data("{}")));
    Ok(([(HeaderName::from_static("x-accel-buffering"), HeaderValue::from_static("no"))], sse))
}

#[derive(Deserialize)]
struct Message {
    from: String,
    data: Value,
}

/// `POST /families/{id}/monitor/peers/{peer}`: passes `{"from", "data"}` to that phone's inbox.
/// `from` must be an inbox the caller has open. 404 when the phone isn't listening.
pub async fn send(
    State(state): State<AppState>,
    user: AuthUser,
    Path((family_id, peer)): Path<(String, String)>,
    body: Bytes,
) -> AppResult<StatusCode> {
    require_member(&state.db, &family_id, &user.id).await?;
    check_peer(&peer)?;
    let msg: Message = serde_json::from_slice(&body).map_err(|e| AppError::BadRequest(format!("invalid body: {e}")))?;
    check_peer(&msg.from)?;
    state.monitor.send(&family_id, &msg.from, &user.id, &peer, msg.data)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `NESTLING_ICE_SERVERS`: a JSON list of ICE servers, or a comma-separated list of URLs.
pub fn ice_servers_from_env() -> anyhow::Result<Vec<Value>> {
    let Ok(raw) = std::env::var("NESTLING_ICE_SERVERS") else { return Ok(vec![]) };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(vec![]);
    }
    if raw.starts_with('[') {
        let list: Vec<Value> = serde_json::from_str(raw).map_err(|e| anyhow::anyhow!("NESTLING_ICE_SERVERS: {e}"))?;
        return Ok(list);
    }
    Ok(raw.split(',').map(str::trim).filter(|u| !u.is_empty()).map(|u| json!({ "urls": u })).collect())
}

/// `GET /monitor/relay`: the built-in TURN relay over a WebSocket (TURN over TCP in binary
/// messages), so it goes through any reverse proxy on the app's own address. The relay still asks
/// for the password from `GET /families/{id}/monitor`; this only needs a signed-in account.
pub async fn relay(State(state): State<AppState>, _user: AuthUser, ws: axum::extract::ws::WebSocketUpgrade) -> AppResult<axum::response::Response> {
    let turn = state.monitor.turn.clone().ok_or(AppError::NotFound("relay"))?;
    Ok(ws.max_message_size(MAX_MESSAGE).on_upgrade(move |socket| turn.serve_websocket(socket)))
}

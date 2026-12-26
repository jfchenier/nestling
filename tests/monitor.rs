//! Baby monitor signalling: a camera's and a monitor's inboxes, end to end.

use std::time::Duration;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use nestling::{app, connect, AppState, Config, NaraConfig};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &Router, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(format!("/api/v1{path}"));
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req.header("content-type", "application/json").body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn register(app: &Router, email: &str, name: &str) -> String {
    let (s, b) = call(app, Method::POST, "/auth/register", None, Some(json!({ "email": email, "password": "correct horse", "name": name }))).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["token"].as_str().unwrap().to_string()
}

/// An open inbox: reads its Server-Sent Events.
struct Inbox {
    body: Body,
    buf: String,
}

impl Inbox {
    async fn open(app: &Router, path: &str, token: &str) -> Result<Inbox, StatusCode> {
        let req = Request::builder().uri(format!("/api/v1{path}")).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        if res.status() != StatusCode::OK {
            return Err(res.status());
        }
        let mut inbox = Inbox { body: res.into_body(), buf: String::new() };
        assert_eq!(inbox.next().await.0, "ready");
        Ok(inbox)
    }

    /// The next event's name and data.
    async fn next(&mut self) -> (String, Value) {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let msg: String = self.buf.drain(..end + 2).collect();
                let mut event = String::new();
                let mut data = String::new();
                for line in msg.lines() {
                    if let Some(v) = line.strip_prefix("event:") {
                        event = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("data:") {
                        data.push_str(v.trim());
                    }
                }
                return (event, serde_json::from_str(&data).unwrap_or(Value::Null));
            }
            let frame = tokio::time::timeout(Duration::from_secs(5), self.body.frame()).await.expect("no event").unwrap().unwrap();
            if let Ok(bytes) = frame.into_data() {
                self.buf.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
    }
}

#[tokio::test]
async fn camera_and_monitor_find_each_other() {
    let db = connect("sqlite::memory:", 1).await.unwrap();
    let state = AppState::new(db, Config { open_registration: true, nara: NaraConfig::default() })
        .with_ice_servers(vec![json!({ "urls": "stun:stun.example.com:3478" })]);
    let app = app(state, None);
    let mom = register(&app, "mom@example.com", "Mom").await;
    let dad = register(&app, "dad@example.com", "Dad").await;
    let stranger = register(&app, "x@example.com", "X").await;
    let (_, fam) = call(&app, Method::POST, "/families", Some(&mom), Some(json!({ "name": "Home", "timezone": "UTC" }))).await;
    let fid = fam["id"].as_str().unwrap().to_string();
    let (_, inv) = call(&app, Method::POST, &format!("/families/{fid}/invites"), Some(&mom), None).await;
    let code = inv["code"].as_str().unwrap();
    call(&app, Method::POST, &format!("/invites/{code}/accept"), Some(&dad), None).await;

    // No camera yet; the STUN server is handed out.
    let (s, st) = call(&app, Method::GET, &format!("/families/{fid}/monitor"), Some(&dad), None).await;
    assert_eq!(s, StatusCode::OK, "{st}");
    assert_eq!(st["cameras"], json!([]));
    assert_eq!(st["ice_servers"][0]["urls"], "stun:stun.example.com:3478");

    // Mom's phone becomes the camera.
    let mut camera = Inbox::open(&app, &format!("/families/{fid}/monitor/peers/cam-1?camera=Nursery"), &mom).await.unwrap();
    let (_, st) = call(&app, Method::GET, &format!("/families/{fid}/monitor"), Some(&dad), None).await;
    assert_eq!(st["cameras"].as_array().unwrap().len(), 1, "{st}");
    assert_eq!(st["cameras"][0]["id"], "cam-1");
    assert_eq!(st["cameras"][0]["name"], "Nursery");
    assert_eq!(st["cameras"][0]["user_name"], "Mom");
    assert_eq!(st["cameras"][0]["audio_only"], false);

    // Outsiders see nothing and can't take the id.
    let (s, _) = call(&app, Method::GET, &format!("/families/{fid}/monitor"), Some(&stranger), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(Inbox::open(&app, &format!("/families/{fid}/monitor/peers/x?camera=Spy"), &stranger).await.err(), Some(StatusCode::NOT_FOUND));
    assert_eq!(Inbox::open(&app, &format!("/families/{fid}/monitor/peers/cam-1"), &dad).await.err(), Some(StatusCode::CONFLICT));
    assert_eq!(Inbox::open(&app, &format!("/families/{fid}/monitor/peers/bad%20id"), &dad).await.err(), Some(StatusCode::BAD_REQUEST));

    // Dad's phone watches: says hello, the camera offers, dad answers.
    let mut monitor = Inbox::open(&app, &format!("/families/{fid}/monitor/peers/mon-1"), &dad).await.unwrap();
    let (s, _) = call(&app, Method::POST, &format!("/families/{fid}/monitor/peers/cam-1"), Some(&dad), Some(json!({ "from": "mon-1", "data": { "type": "hello" } }))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (event, msg) = camera.next().await;
    assert_eq!((event.as_str(), &msg), ("signal", &json!({ "from": "mon-1", "data": { "type": "hello" } })));
    let offer = json!({ "type": "offer", "sdp": "v=0..." });
    let (s, _) = call(&app, Method::POST, &format!("/families/{fid}/monitor/peers/mon-1"), Some(&mom), Some(json!({ "from": "cam-1", "data": offer }))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, msg) = monitor.next().await;
    assert_eq!(msg["from"], "cam-1");
    assert_eq!(msg["data"], offer);

    // `from` must be one of the caller's own inboxes.
    let (s, _) = call(&app, Method::POST, &format!("/families/{fid}/monitor/peers/mon-1"), Some(&dad), Some(json!({ "from": "cam-1", "data": {} }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A phone that isn't listening.
    let (s, _) = call(&app, Method::POST, &format!("/families/{fid}/monitor/peers/nobody"), Some(&dad), Some(json!({ "from": "mon-1", "data": {} }))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // The camera closes: it is no longer listed.
    drop(camera);
    let (_, st) = call(&app, Method::GET, &format!("/families/{fid}/monitor"), Some(&dad), None).await;
    assert_eq!(st["cameras"], json!([]), "{st}");
    let (s, _) = call(&app, Method::POST, &format!("/families/{fid}/monitor/peers/cam-1"), Some(&dad), Some(json!({ "from": "mon-1", "data": {} }))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// The relay through the WebSocket: a TURN allocation over `/api/v1/monitor/relay` with the
/// password from `/monitor`, the way the Android app's bridge carries libwebrtc's TURN over TCP.
#[tokio::test]
async fn relay_through_the_websocket() {
    use futures::{SinkExt, StreamExt};
    use stun::{agent::TransactionId, attributes::*, fingerprint::FINGERPRINT, integrity::MessageIntegrity, message::{Message, MessageType, Getter, CLASS_ERROR_RESPONSE, CLASS_REQUEST, CLASS_SUCCESS_RESPONSE, METHOD_ALLOCATE}, textattrs::*};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as Ws};
    use turn::proto::{relayaddr::RelayedAddress, reqtrans::RequestedTransport, PROTO_UDP};

    let db = connect("sqlite::memory:", 1).await.unwrap();
    let cfg = nestling::turn::TurnConfig { port: None, urls: vec![], host: None, relay_ports: (34900, 34910), relay_ip: Some([127, 0, 0, 1].into()) };
    let turn = nestling::turn::Turn::start(cfg).await.unwrap();
    let state = AppState::new(db, Config { open_registration: true, nara: NaraConfig::default() }).with_monitor(vec![], Some(turn));
    let app = app(state, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await });

    let mom = register(&app, "mom@example.com", "Mom").await;
    let (_, fam) = call(&app, Method::POST, "/families", Some(&mom), Some(json!({ "name": "Home", "timezone": "UTC" }))).await;
    let fid = fam["id"].as_str().unwrap();
    let (_, st) = call(&app, Method::GET, &format!("/families/{fid}/monitor"), Some(&mom), None).await;
    assert_eq!(st["ice_servers"], json!([]), "{st}");
    let relay = &st["relay"];
    assert_eq!(relay["path"], "/api/v1/monitor/relay");

    // Not signed in: refused.
    let req = format!("ws://{addr}/api/v1/monitor/relay").into_client_request().unwrap();
    assert!(tokio_tungstenite::connect_async(req).await.is_err());

    let mut req = format!("ws://{addr}/api/v1/monitor/relay").into_client_request().unwrap();
    req.headers_mut().insert("authorization", format!("Bearer {mom}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let mut roundtrip = async |msg: &Message| -> Message {
        // Split in two, as a TCP stream may be.
        let (a, b) = msg.raw.split_at(7);
        ws.send(Ws::Binary(a.to_vec().into())).await.unwrap();
        ws.send(Ws::Binary(b.to_vec().into())).await.unwrap();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("no answer").unwrap().unwrap();
            if let Ws::Binary(bytes) = frame {
                let mut res = Message::new();
                res.raw = bytes.to_vec();
                res.decode().unwrap();
                return res;
            }
        }
    };

    let mut msg = Message::new();
    msg.build(&[
        Box::new(TransactionId::new()),
        Box::new(MessageType::new(METHOD_ALLOCATE, CLASS_REQUEST)),
        Box::new(RequestedTransport { protocol: PROTO_UDP }),
        Box::new(FINGERPRINT),
    ])
    .unwrap();
    let res = roundtrip(&msg).await;
    assert_eq!(res.typ.class, CLASS_ERROR_RESPONSE, "asks for the password first");
    let nonce = Nonce::get_from_as(&res, ATTR_NONCE).unwrap();
    let realm = Realm::get_from_as(&res, ATTR_REALM).unwrap();

    let allocate = |password: &str| {
        let user = relay["username"].as_str().unwrap().to_string();
        let mut msg = Message::new();
        msg.build(&[
            Box::new(TransactionId::new()),
            Box::new(MessageType::new(METHOD_ALLOCATE, CLASS_REQUEST)),
            Box::new(RequestedTransport { protocol: PROTO_UDP }),
            Box::new(TextAttribute::new(ATTR_USERNAME, user.clone())),
            Box::new(realm.clone()),
            Box::new(nonce.clone()),
            Box::new(MessageIntegrity::new_long_term_integrity(user, realm.text.clone(), password.to_string())),
            Box::new(FINGERPRINT),
        ])
        .unwrap();
        msg
    };
    let res = roundtrip(&allocate("wrong")).await;
    assert_eq!(res.typ.class, CLASS_ERROR_RESPONSE, "a wrong password is refused");
    let res = roundtrip(&allocate(relay["credential"].as_str().unwrap())).await;
    assert_eq!(res.typ.class, CLASS_SUCCESS_RESPONSE, "{}", res.typ);
    let mut relayed = RelayedAddress::default();
    relayed.get_from(&res).unwrap();
    assert_eq!(relayed.ip, std::net::IpAddr::from([127, 0, 0, 1]));
    assert!((34900..=34910).contains(&relayed.port), "{}", relayed.port);
}

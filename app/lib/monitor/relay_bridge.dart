/// The phone's side of the server's relay through a WebSocket (`/api/v1/monitor/relay`, see
/// `src/turn.rs`): libwebrtc only speaks TURN over UDP, TCP or TLS, so on Android a small local
/// TCP server takes its TURN-over-TCP connections and carries each one in a WebSocket on the
/// app's own address, which passes any reverse proxy. Browsers can't open a local server, so on
/// the web there is no bridge ([RelayBridge.start] gives null).
library;

export 'relay_bridge_io.dart' if (dart.library.js_interop) 'relay_bridge_web.dart';

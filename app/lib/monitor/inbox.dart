/// A phone's baby-monitor inbox on the server (`/families/{id}/monitor/peers/{peer}`), as
/// Server-Sent Events: `(event, data)` pairs (`ready`, `signal`, `ping`).
///
/// The browser `http` client buffers whole responses, so the web build uses `EventSource`
/// (token in the query string) and other platforms read a streamed HTTP response.
library;

export 'inbox_io.dart' if (dart.library.js_interop) 'inbox_web.dart';
